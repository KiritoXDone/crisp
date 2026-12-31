//! Re-enter this test binary as a real disposable worker. Only the display and
//! system audio inputs are synthetic. IPC, timers, spools and encoders are real.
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
const AFTER_CACHE_RELEASE: Duration = Duration::from_millis(2200);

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
        Self::record(countdown_secs, RecordFormat::Gif, false, true)
    }
    fn record(
        countdown_secs: u8,
        format: RecordFormat,
        capture_audio: bool,
        preview: bool,
    ) -> io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.args(["--exact", WORKER]).env(ROLE, "1");
        let session_id = ipc::new_session()?;
        let start = Frame {
            request_id: 1,
            session_id,
            message: Message::RecordStartOptions(RecordStartOptionsDto {
                region: RectI32 {
                    origin: Default::default(),
                    size: if format.is_mp4() {
                        SizeU32 {
                            width: 320,
                            height: 240,
                        }
                    } else {
                        SizeU32 {
                            width: 32,
                            height: 24,
                        }
                    },
                },
                fps: 20,
                format,
                output_path: Some(
                    dir.path()
                        .join(if format.is_mp4() {
                            "out.mp4"
                        } else {
                            "out.gif"
                        })
                        .to_str()
                        .unwrap()
                        .into(),
                ),
                countdown_secs,
                preview_before_save: preview,
                capture_audio,
            }),
        };
        Self::start(dir, cmd, start)
    }
    fn start(dir: tempfile::TempDir, mut cmd: Command, start: Frame) -> io::Result<Self> {
        let (child, channel) = ipc::spawn_worker(&mut cmd)?;
        let session_id = start.session_id;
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
    fn expect_idle(&self, idle: Duration) {
        let result = ipc::read_until(&self.channel, Instant::now() + idle);
        assert!(
            matches!(&result, Err(e) if e.kind() == io::ErrorKind::TimedOut),
            "an idle preview must not finish on its own: {result:?}"
        );
    }
    fn idle_preview(&self, idle: Duration) -> io::Result<ipc::RecordPreviewDto> {
        assert!(matches!(
            self.next()?,
            Message::RecordStatus { active: true, .. }
        ));
        self.send(STOP)?;
        let Message::RecordPreviewReady(preview) = self.transition()? else {
            panic!("expected preview")
        };
        self.expect_idle(idle);
        Ok(preview)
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

/// Queue Stop immediately after Start, before the 250 ms timer. A release
/// that drops the last viewport will save the original height instead.
/// For desktop QA pass a pair of real captures and an independently captured
/// full-height reference. CI uses small, deterministic rows for the same path.
#[test]
fn scroll_stop_includes_the_last_fractional_viewport() -> io::Result<()> {
    use std::{
        fs::File,
        io::{BufReader, Write},
    };
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("frames.bgra");
    let mut frames = File::create(&path)?;
    let (size, expected) = if let Some(samples) = std::env::var_os("CRISP_QA_SCROLL_SAMPLES") {
        let samples = std::path::PathBuf::from(samples);
        let read = |name: &str| {
            crate::image::Image::decode(BufReader::new(File::open(samples.join(name))?))
        };
        let start = read("start.png")?;
        let end = read("third.png")?;
        assert_eq!(start.size, end.size);
        frames.write_all(&start.pixels)?;
        frames.write_all(&end.pixels)?;
        (start.size, read("full-third.png")?)
    } else {
        let size = SizeU32 {
            width: 128,
            height: 96,
        };
        let full = SizeU32 {
            height: size.height + size.height / 3,
            ..size
        };
        let mut pixels =
            memmap2::MmapMut::map_anon(full.byte_len(crisp_core::PixelFormat::Bgra8).unwrap())?;
        for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % 128, i / 128);
            *pixel = [(y * 31) as u8, (x * y) as u8, (x + 7 * y) as u8, 255];
        }
        let len = size.byte_len(crisp_core::PixelFormat::Bgra8).unwrap();
        frames.write_all(&pixels[..len])?;
        frames.write_all(&pixels[pixels.len() - len..])?;
        (size, crate::image::Image { size: full, pixels })
    };
    drop(frames);
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(["--exact", WORKER])
        .env(ROLE, "1")
        .env("CRISP_TEST_VIEWPORTS", path)
        .env("CRISP_SCROLL_DIR", dir.path());
    let start = Frame {
        request_id: 1,
        session_id: ipc::new_session()?,
        message: Message::ScrollCaptureStart(RectI32 {
            origin: Default::default(),
            size,
        }),
    };
    let mut worker = Stream::start(dir, cmd, start)?;
    worker.send(Message::ScrollCaptureStop)?;
    assert_eq!(
        worker.next()?,
        Message::ScrollCaptureStatus {
            active: true,
            height: size.height,
            frames: 1,
            output_path: None
        }
    );
    let Message::ScrollCaptureStatus {
        active: false,
        height,
        frames: 2,
        output_path: Some(png),
    } = worker.next()?
    else {
        panic!("stop must take the last viewport before writing the PNG")
    };
    assert_eq!(height, size.height + size.height / 3);
    let actual = crate::image::Image::decode(BufReader::new(File::open(png)?))?;
    assert_eq!(actual.size, expected.size);
    let wrong = actual
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(expected.pixels.as_chunks::<4>().0)
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(wrong, 0);
    eprintln!(
        "verified {}x{} PNG pixel for pixel, after scrolling {} px",
        actual.size.width,
        height,
        height - size.height
    );
    worker.exited()
}

const STOP: Message = Message::RecordStop {
    trim_start_ms: None,
    trim_end_ms: None,
};

#[cfg(not(any(
    all(any(target_os = "macos", windows), feature = "hardware-mp4"),
    all(target_os = "linux", feature = "linux-ffmpeg")
)))]
#[test]
fn system_audio_cannot_fall_back_to_a_silent_file() -> io::Result<()> {
    let mut worker = Stream::record(0, RecordFormat::Mp4H264, true, false)?;
    assert_eq!(worker.next()?, Message::Error(ipc::ErrorCode::Unsupported));
    worker.exited()?;
    assert!(!worker._dir.path().join("out.mp4").exists());
    Ok(())
}

#[cfg(any(
    all(any(target_os = "macos", windows), feature = "hardware-mp4"),
    all(target_os = "linux", feature = "linux-ffmpeg")
))]
#[test]
fn system_audio_survives_pause_trim_and_retry_without_changing_silent_mp4() -> io::Result<()> {
    let size = SizeU32 {
        width: 320,
        height: 240,
    };
    if !crisp_media::system_audio_encoding_available()
        || !crate::workers::mp4_available(RecordFormat::Mp4H264, size)
    {
        eprintln!("AAC or H.264 encoder unavailable");
        return Ok(());
    }
    let mut worker = Stream::record(0, RecordFormat::Mp4H264, true, true)?;
    let wait_for = |worker: &Stream, ms| -> io::Result<u64> {
        loop {
            let Message::RecordStatus {
                active: true,
                duration_ms,
                ..
            } = worker.next()?
            else {
                panic!("recording failed before reaching {ms} ms");
            };
            if duration_ms >= ms {
                return Ok(duration_ms);
            }
        }
    };
    // Even under load the snapped first retained frame must be well before
    // the channel transition, regardless of how long the first grab takes.
    let second_frame = wait_for(&worker, 250)?;
    wait_for(&worker, second_frame + 180)?;
    worker.send(Message::RecordPause)?;
    let Message::RecordPausedState {
        paused: true,
        duration_ms: paused,
        ..
    } = worker.transition()?
    else {
        panic!("expected pause");
    };
    std::thread::sleep(Duration::from_millis(300));
    worker.send(Message::RecordResume)?;
    let Message::RecordPausedState {
        paused: false,
        duration_ms: resumed,
        ..
    } = worker.next()?
    else {
        panic!("expected resume");
    };
    assert_eq!(paused, resumed);
    wait_for(&worker, paused + 240)?;
    worker.send(STOP)?;
    let Message::RecordPreviewWithAudio(meta) = worker.transition()? else {
        panic!("audio was lost before preview");
    };
    let end = meta.duration_ms - 30;
    let export = |format| {
        Message::RecordPreviewExport(RecordPreviewExportDto {
            trim_start_ms: 1,
            trim_end_ms: end,
            format,
            action: Action::SavePng(None),
            output_path: None,
        })
    };
    worker.send(export(RecordFormat::Gif))?;
    assert_eq!(worker.next()?, Message::Error(ipc::ErrorCode::Unsupported));
    assert!(!worker._dir.path().join("out.gif").exists());
    worker.expect_idle(AFTER_CACHE_RELEASE);
    worker.send(export(RecordFormat::Mp4H264))?;
    let Message::RecordStatus {
        active: false,
        duration_ms,
        output_path: Some(path),
        ..
    } = worker.next()?
    else {
        panic!("expected MP4 export");
    };
    worker.exited()?;
    let origin = meta.timestamps_ms[1];
    assert_eq!(duration_ms, end - origin);
    let bytes = std::fs::read(&path)?;
    for tag in [b"avc1", b"mp4a", b"soun", b"vide"] {
        assert!(bytes.windows(4).any(|w| w == tag));
    }
    if let Some(decode) = std::env::var_os("CRISP_TEST_FFMPEG") {
        let result = Command::new(decode)
            .args([
                "-v", "error", "-i", &path, "-map", "0:a:0", "-f", "s16le", "-",
            ])
            .output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let samples = result.stdout.as_chunks::<4>().0;
        // One AAC packet of rounding may be present. The channel must switch
        // at the original pause boundary after rebasing the video trim.
        assert!((samples.len() as u64).abs_diff(duration_ms * 48) <= 1024);
        let switch = (paused - origin) as usize * 48;
        let energy = |range: std::ops::Range<usize>, channel| {
            samples[range]
                .iter()
                .map(|f| u64::from(i16::from_le_bytes([f[channel], f[channel + 1]]).unsigned_abs()))
                .sum::<u64>()
        };
        for (range, channel) in [
            (switch - 4800..switch - 1440, 0),
            (switch + 1440..switch + 4800, 2),
        ] {
            let signal = energy(range.clone(), channel);
            let bleed = energy(range, 2 - channel);
            assert!(
                signal > 1_000_000 && signal > bleed * 5,
                "signal={signal}, bleed={bleed}"
            );
        }
    }

    let mut silent = Stream::record(0, RecordFormat::Mp4H264, false, false)?;
    wait_for(&silent, 50)?;
    silent.send(STOP)?;
    let Message::RecordStatus {
        output_path: Some(path),
        ..
    } = silent.transition()?
    else {
        panic!("expected silent MP4");
    };
    silent.exited()?;
    let bytes = std::fs::read(path)?;
    assert!(!bytes.windows(4).any(|w| w == b"mp4a" || w == b"soun"));
    Ok(())
}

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

fn export_after_idle(idle: Duration) -> io::Result<()> {
    let mut worker = Stream::open(0)?;
    let preview = worker.idle_preview(idle)?;
    let export = |output_path| {
        Message::RecordPreviewExport(RecordPreviewExportDto {
            trim_start_ms: 0,
            trim_end_ms: preview.duration_ms,
            format: RecordFormat::Gif,
            action: Action::SavePng(None),
            output_path,
        })
    };
    // A destination may appear while the user is away. Keep both it and
    // the recording when the first export cannot publish its encoded GIF.
    let occupied = worker._dir.path().join("occupied.gif");
    std::fs::write(&occupied, b"existing file")?;
    worker.send(export(Some(occupied.to_str().unwrap().into())))?;
    assert!(matches!(worker.next()?, Message::Error(_)));
    assert_eq!(std::fs::read(occupied)?, b"existing file");
    worker.send(export(None))?;
    let Message::RecordStatus {
        active: false,
        output_path: Some(path),
        ..
    } = worker.next()?
    else {
        panic!("expected saved recording")
    };
    worker.exited()?;
    assert_eq!(path, preview.default_output_path);
    assert!(std::fs::read(path)?.starts_with(b"GIF89a"));
    Ok(())
}

#[test]
fn export_rebuilds_the_idle_preview_cache() -> io::Result<()> {
    export_after_idle(AFTER_CACHE_RELEASE)
}

#[test]
#[ignore = "waits across the original five-minute preview expiry"]
fn idle_preview_keeps_the_unexported_recording() -> io::Result<()> {
    export_after_idle(Duration::from_secs(301))
}

#[test]
fn idle_preview_still_validates_the_session_on_wake() -> io::Result<()> {
    let mut worker = Stream::open(0)?;
    worker.idle_preview(AFTER_CACHE_RELEASE)?;
    let mut wrong = worker.start.reply(Message::RecordPreviewDiscard);
    wrong.session_id = crisp_core::SessionId(wrong.session_id.0 ^ 1);
    wrong.write(&worker.channel)?;
    assert_eq!(
        worker.next()?,
        Message::Error(ipc::ErrorCode::CaptureFailed)
    );
    worker.exited()
}

#[cfg(unix)]
#[test]
fn closing_the_command_pipe_releases_an_idle_preview() -> io::Result<()> {
    let mut worker = Stream::open(0)?;
    let preview = worker.idle_preview(AFTER_CACHE_RELEASE)?;
    // Keep the read end so we can observe the worker's final reply on EOF.
    worker.channel.shutdown(std::net::Shutdown::Write)?;
    assert_eq!(
        worker.next()?,
        Message::Error(ipc::ErrorCode::CaptureFailed)
    );
    worker.exited()?;
    assert!(!std::path::Path::new(&preview.default_output_path).exists());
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

#[test]
fn interactive_live_roundtrip() -> io::Result<()> {
    use super::super::{Agent, Event, Peer};
    use std::{path::Path, sync::mpsc};
    const HOST: &str = "CRISP_TEST_LIVE_HOST";
    if let Ok(scenario) = std::env::var(HOST) {
        return host(&scenario);
    }
    for scenario in [
        "record",
        "seek-error",
        "disconnect",
        "scroll",
        "paused-scroll",
    ] {
        let dir = tempfile::tempdir()?;
        let (tx, rx) = mpsc::sync_channel(32);
        let mut agent = Agent::new(Default::default(), tx, dir.path().join("data"));
        agent.paused = scenario == "paused-scroll";
        let mut ui = Peer::spawn_with(
            ["--exact", "agent::live::tests::interactive_live_roundtrip"],
            Some((HOST, Path::new(scenario))),
        )?;
        ui.negotiate(agent.config, agent.events.clone())?;
        let session = ui.session;
        agent.desktop.host = Some(ui);
        loop {
            match rx
                .recv_timeout(Duration::from_secs(10))
                .expect("live session stalled")
            {
                Event::Reply(id, f) if id == session => {
                    if scenario == "seek-error"
                        && matches!(f.message, Message::RecordPreviewExport(_))
                    {
                        // Force a worker-side failure while export waits behind a seek.
                        // No read of the worker's reply can occur until the export is queued.
                        let job = agent.media.as_mut().unwrap();
                        let preview = job.preview.as_mut().unwrap();
                        preview.seeking = true;
                        job.peer
                            .send(job.id, Message::RecordPreviewSeek(preview.frames))?;
                    }
                    agent.desktop_reply(f)?;
                }
                Event::Reply(_, f) => agent.media_reply(f),
                Event::Preview(_, f, resume) => {
                    agent.preview_frame(f)?;
                    resume.send(()).unwrap();
                }
                Event::Disconnected(id) if id == session => break,
                Event::Disconnected(_) => assert!(agent.media.is_none()),
                _ => panic!("unexpected live session event"),
            }
        }
        assert_eq!(agent.desktop.host.as_ref().unwrap().leases.count(), 0);
        if scenario == "disconnect" {
            assert!(agent.media.as_ref().unwrap().preview.is_some());
        }
        agent.stop_desktop(None);
        assert_eq!(agent.stats.clean_exits, 1, "{scenario}");
        assert!(agent.media.is_none());
        if scenario.ends_with("scroll") {
            assert_eq!(
                agent.history()?.count().unwrap(),
                u64::from(scenario != "paused-scroll")
            );
        } else {
            let output = agent.data.join("recordings");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(output.metadata()?.permissions().mode() & 0o777, 0o700);
            }
            assert_eq!(
                output.read_dir()?.count(),
                usize::from(matches!(scenario, "record" | "seek-error"))
            );
        }
    }
    Ok(())
}

fn host(scenario: &str) -> io::Result<()> {
    let channel = ipc::inherited()?;
    ipc::set_timeout(&channel, Some(Duration::from_secs(5)))?;
    Frame {
        request_id: 0,
        session_id: crisp_core::SessionId(0),
        message: Message::Hello(std::process::id()),
    }
    .write(&channel)?;
    let hello = Frame::read(&channel)?;
    let id = 100;
    let send = |message| {
        Frame {
            request_id: id,
            session_id: hello.session_id,
            message,
        }
        .write(&channel)
    };
    let next = || -> io::Result<Frame> {
        loop {
            let frame = Frame::read(&channel)?;
            assert_eq!(frame.session_id, hello.session_id);
            assert!(
                !matches!(frame.message, Message::Error(_)),
                "{:?}",
                frame.message
            );
            if frame.message != Message::HistoryChanged {
                return Ok(frame);
            }
        }
    };
    send(Message::HotkeysRequest)?;
    let Message::HotkeysState(mut state) = next()?.message else {
        panic!("missing shortcuts")
    };
    state.bindings[5].shortcut = Some("Alt+F9".to_owned());
    send(Message::HotkeysUpdate(state.bindings.clone()))?;
    assert_eq!(next()?.message, Message::HotkeysState(state));

    let region = RectI32 {
        origin: Default::default(),
        size: SizeU32 {
            width: 128,
            height: 96,
        },
    };
    let live = |kind, active, paused| {
        Message::LiveRegionFrame(ipc::LiveRegionFrameDto {
            region,
            kind,
            active,
            paused,
            countdown_secs: 0,
        })
    };
    let snapshot = |f: Frame| -> io::Result<()> {
        let Message::SnapshotReady(desc) = f.message else {
            panic!("missing frame {:?}", f.message)
        };
        let view = ipc::ReadOnlySnapshot::receive(&channel, &desc)?;
        f.reply(Message::SnapshotMapped(desc.key()))
            .write(&channel)?;
        assert_eq!(&view.pixels()[..4], &[1, 77, 31, 255]);
        drop(view);
        f.reply(Message::SnapshotReleased(desc.key()))
            .write(&channel)
    };
    if scenario.ends_with("scroll") {
        use ipc::LiveRegionKind::Scroll;
        send(Message::ScrollCaptureStart(region))?;
        assert_eq!(next()?.message, live(Scroll, true, false));
        assert!(matches!(
            next()?.message,
            Message::ScrollCaptureStatus { active: true, .. }
        ));
        send(Message::ScrollCaptureStop)?;
        assert_eq!(next()?.message, live(Scroll, false, false));
        assert!(matches!(
            next()?.message,
            Message::ScrollCaptureStatus {
                active: false,
                output_path: Some(_),
                ..
            }
        ));
        let open = next()?;
        assert!(matches!(
            open.message,
            Message::OverlayOpen {
                display_count: 1,
                ..
            }
        ));
        let intent = next()?;
        assert_eq!(intent, open.reply(Message::CaptureRecall { offset: 0 }));
        let image = next()?;
        assert_eq!(image.request_id, open.request_id);
        snapshot(image)?;
        open.reply(Message::OverlayClosed).write(&channel)?;
        return Ok(());
    }
    use ipc::LiveRegionKind::Recording;
    send(Message::RecordStartOptions(RecordStartOptionsDto {
        region,
        fps: 15,
        format: RecordFormat::Gif,
        output_path: None,
        countdown_secs: 0,
        preview_before_save: true,
        capture_audio: false,
    }))?;
    assert_eq!(next()?.message, live(Recording, true, false));
    assert!(matches!(
        next()?.message,
        Message::RecordStatus { active: true, .. }
    ));
    send(Message::RecordPause)?;
    assert_eq!(next()?.message, live(Recording, true, true));
    assert!(matches!(
        next()?.message,
        Message::RecordPausedState { paused: true, .. }
    ));
    send(Message::RecordResume)?;
    assert_eq!(next()?.message, live(Recording, true, false));
    assert!(matches!(
        next()?.message,
        Message::RecordPausedState { paused: false, .. }
    ));
    assert!(matches!(
        next()?.message,
        Message::RecordStatus { active: true, .. }
    ));
    send(STOP)?;
    assert_eq!(next()?.message, live(Recording, false, false));
    assert!(matches!(
        next()?.message,
        Message::RecordStatus { active: false, .. }
    ));
    let Message::RecordPreviewReady(meta) = next()?.message else {
        panic!("missing preview")
    };
    assert!(meta.default_output_path.ends_with(".gif"));
    if scenario == "disconnect" {
        return Ok(());
    }
    send(Message::RecordPreviewSeek(0))?;
    let image = next()?;
    assert_eq!(image.request_id, id);
    snapshot(image)?;
    send(Message::RecordPreviewExport(RecordPreviewExportDto {
        trim_start_ms: 0,
        trim_end_ms: meta.duration_ms,
        format: RecordFormat::Gif,
        action: Action::Pin,
        output_path: None,
    }))?;
    let Message::RecordStatus {
        active: false,
        output_path: Some(path),
        ..
    } = next()?.message
    else {
        panic!("missing output")
    };
    assert_eq!(path, meta.default_output_path);
    let Message::PinOpenFile(pin) = next()?.message else {
        panic!("missing pin")
    };
    assert_eq!(pin.path, path);
    Ok(())
}
