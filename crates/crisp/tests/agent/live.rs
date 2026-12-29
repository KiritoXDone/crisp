//! Re-enter this test binary as a real disposable worker. Only screen input
//! is synthetic. Framing, timers, child handles, spool and encoders are real.
use crisp_core::{RectI32, SizeU32};
use crisp_ipc::{
    self as ipc, CaptureCommitAction as Action, Frame, Message, RecordFormat,
    RecordPreviewExportDto, RecordStartOptionsDto,
};
use std::{
    io,
    process::{Child, Command},
    time::{Duration, Instant},
};

const WORKER: &str = "agent::live::tests::worker";
const ROLE: &str = "CRISP_TEST_LIVE_SOURCE";

#[test]
fn worker() -> io::Result<()> {
    if std::env::var_os(ROLE).is_some() {
        return crate::workers::run("media", &[]);
    }
    Ok(())
}

struct Stream {
    child: Child,
    channel: ipc::Channel,
    start: Frame,
    _dir: tempfile::TempDir,
}
impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Stream {
    fn open(countdown_secs: u8) -> io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.args(["--exact", WORKER]).env(ROLE, "1");
        let (child, channel) = ipc::spawn_worker(&mut cmd)?;
        let session_id = ipc::new_session()?;
        let start = Frame {
            request_id: 1,
            session_id,
            message: Message::RecordStartOptions(RecordStartOptionsDto {
                region: RectI32 {
                    origin: Default::default(),
                    size: SizeU32 {
                        width: 32,
                        height: 24,
                    },
                },
                fps: 20,
                format: RecordFormat::Gif,
                output_path: Some(dir.path().join("out.gif").to_str().unwrap().into()),
                countdown_secs,
                preview_before_save: true,
                capture_audio: false,
            }),
        };
        let worker = Self {
            child,
            channel,
            start,
            _dir: dir,
        };
        assert_eq!(worker.frame()?.message, Message::Hello(worker.child.id()));
        Frame {
            request_id: 0,
            session_id,
            message: Message::Negotiated(25000),
        }
        .write(&worker.channel)?;
        worker.start.write(&worker.channel)?;
        Ok(worker)
    }
    fn frame(&self) -> io::Result<Frame> {
        ipc::read_until(&self.channel, Instant::now() + Duration::from_secs(5))
    }
    fn send(&self, message: Message) -> io::Result<()> {
        self.start.reply(message).write(&self.channel)
    }
    fn next(&self) -> io::Result<Message> {
        let frame = self.frame()?;
        assert_eq!(frame.session_id, self.start.session_id);
        assert_eq!(frame.request_id, self.start.request_id);
        Ok(frame.message)
    }
    fn transition(&self) -> io::Result<Message> {
        loop {
            let m = self.next()?;
            if !matches!(m, Message::RecordStatus { active: true, .. }) {
                return Ok(m);
            }
        }
    }
    fn exited(&mut self) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = self.child.try_wait()? {
                assert!(status.success());
                return Ok(());
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

const STOP: Message = Message::RecordStop {
    trim_start_ms: None,
    trim_end_ms: None,
};

#[test]
fn countdown_can_be_cancelled_before_any_frame_is_grabbed() -> io::Result<()> {
    let mut worker = Stream::open(3)?;
    assert!(matches!(
        worker.next()?,
        Message::RecordPausedState {
            countdown_secs: 3,
            duration_ms: 0,
            paused: false
        }
    ));
    worker.send(STOP)?;
    assert!(matches!(
        worker.next()?,
        Message::RecordStatus {
            active: false,
            frames: 0,
            duration_ms: 0,
            output_path: None
        }
    ));
    worker.exited()
}

#[test]
fn pause_excludes_wall_time_and_preview_seeks_real_shm_before_sparse_gif_export() -> io::Result<()>
{
    let mut worker = Stream::open(0)?;
    assert!(matches!(
        worker.next()?,
        Message::RecordStatus {
            active: true,
            frames: 1,
            ..
        }
    ));
    worker.send(Message::RecordPause)?;
    let Message::RecordPausedState {
        paused: true,
        duration_ms: paused,
        ..
    } = worker.transition()?
    else {
        panic!("expected pause")
    };
    std::thread::sleep(Duration::from_millis(350));
    worker.send(Message::RecordResume)?;
    let Message::RecordPausedState {
        paused: false,
        duration_ms: resumed,
        ..
    } = worker.next()?
    else {
        panic!("expected resume without interim frames")
    };
    assert_eq!(paused, resumed);
    assert!(matches!(
        worker.next()?,
        Message::RecordStatus { active: true, .. }
    ));
    worker.send(STOP)?;
    let Message::RecordPreviewReady(preview) = worker.transition()? else {
        panic!("expected preview")
    };
    assert!(preview.total_frames >= 2);
    assert!(preview.timestamps_ms.windows(2).all(|w| w[1] > w[0]));
    assert!(preview.duration_ms < paused + 300);
    assert!(!std::path::Path::new(&preview.default_output_path).exists());
    for index in [1, 0] {
        worker.send(Message::RecordPreviewSeek(index))?;
        let Message::SnapshotReady(desc) = worker.next()? else {
            panic!("expected frame")
        };
        assert_eq!((desc.width, desc.height), (32, 24));
        #[cfg(unix)]
        {
            let view = ipc::ReadOnlySnapshot::receive(&worker.channel, &desc)?;
            assert!(
                view.pixels()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| *p == [index as u8 + 1, 77, 31, 255])
            );
        }
        #[cfg(windows)]
        {
            let frame = crisp_platform::receive_preview(&worker.channel, &worker.child, desc)?;
            assert_eq!(frame.desc(), desc);
        }
        worker.send(Message::SnapshotMapped(desc.key()))?;
        worker.send(Message::SnapshotReleased(desc.key()))?;
    }
    let export = |end| {
        Message::RecordPreviewExport(RecordPreviewExportDto {
            trim_start_ms: 0,
            trim_end_ms: end,
            format: RecordFormat::Gif,
            action: Action::SavePng(None),
            output_path: None,
        })
    };
    worker.send(export(preview.duration_ms + 1))?;
    assert_eq!(
        worker.next()?,
        Message::Error(ipc::ErrorCode::InvalidRequest)
    );
    worker.send(export(preview.duration_ms))?;
    let Message::RecordStatus {
        active: false,
        frames,
        output_path: Some(path),
        ..
    } = worker.next()?
    else {
        panic!("expected export")
    };
    assert_eq!(frames, preview.total_frames);
    assert_eq!(path, preview.default_output_path);
    worker.exited()?;
    assert!(std::fs::read(path)?.starts_with(b"GIF89a"));
    Ok(())
}

#[test]
fn discard_while_paused_exits_without_output() -> io::Result<()> {
    let mut worker = Stream::open(0)?;
    worker.next()?;
    worker.send(Message::RecordPause)?;
    let Message::RecordPausedState {
        paused: true,
        duration_ms,
        ..
    } = worker.transition()?
    else {
        panic!("expected pause")
    };
    worker.send(STOP)?;
    let Message::RecordPreviewReady(preview) = worker.next()? else {
        panic!("expected preview")
    };
    assert_eq!(preview.duration_ms, duration_ms);
    worker.send(Message::RecordPreviewDiscard)?;
    assert!(matches!(
        worker.next()?,
        Message::RecordStatus {
            active: false,
            output_path: None,
            ..
        }
    ));
    worker.exited()?;
    assert!(!std::path::Path::new(&preview.default_output_path).exists());
    Ok(())
}
