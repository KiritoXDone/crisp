//! Capture directly into a reusable mapping in the disposable process. Only
//! progress and control traffic reach the coordinator, even on a long job.
use crisp_core::{Availability, PixelFormat, RectI32};
use crisp_ipc::{self as ipc, ErrorCode, Frame, Message};
use crisp_platform::{CaptureError, Native, Platform, RegionFrameCapturer};
use std::{
    io,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

fn access(a: Availability) -> io::Error {
    match a {
        Availability::NeedsPermission | Availability::NeedsUserGesture => {
            io::ErrorKind::PermissionDenied.into()
        }
        _ => io::ErrorKind::Unsupported.into(),
    }
}

fn capture_error(e: CaptureError) -> io::Error {
    match e {
        CaptureError::Acquisition(e) => e,
        CaptureError::Unavailable(a) => access(a),
    }
}

struct Source {
    display: crisp_platform::DisplayInfo,
    region: RectI32,
    pixels: memmap2::MmapMut,
    stride: u32,
}
impl Source {
    fn new(region: RectI32) -> io::Result<Self> {
        let capability = Native.capabilities().screen_capture;
        if capability != Availability::Available {
            return Err(access(capability));
        }
        let display = Native
            .displays()?
            .into_iter()
            .find(|d| d.bounds.intersection(region) == Some(region))
            .ok_or(io::ErrorKind::InvalidInput)?;
        let len = region
            .size
            .byte_len(PixelFormat::Bgra8)
            .filter(|n| *n <= 60 << 20)
            .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(Self {
            display,
            region,
            stride: region.size.width * 4,
            pixels: memmap2::MmapMut::map_anon(len)?,
        })
    }
    fn grab(&mut self) -> io::Result<()> {
        RegionFrameCapturer::new()
            .capture_region(&self.display, self.region, &mut self.pixels, self.stride)
            .map_err(capture_error)
    }
    fn frame(&self) -> io::Result<crisp_capture::BgraFrame<'_>> {
        crisp_capture::BgraFrame::new(self.region.size, self.stride as usize, &self.pixels)
            .ok_or(io::ErrorKind::InvalidInput.into())
    }
}

pub fn run() -> io::Result<()> {
    let Some((mut channel, session, _)) = super::negotiate()? else {
        return Ok(());
    };
    let request = Frame::read(&mut channel)?;
    if request.session_id != session {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if matches!(request.message, Message::Shutdown | Message::MemoryPressure) {
        return Ok(());
    }
    if request.request_id == 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let result = match &request.message {
        #[cfg(feature = "media")]
        Message::ExportMedia { .. } | Message::ExportApng { .. } => {
            super::media::sequence(&request.message).map(|_| Message::Pong)
        }
        _ => stream(&request, &channel),
    };
    let reply = result.unwrap_or_else(|e| {
        eprintln!("capture worker: {e}");
        Message::Error(match e.kind() {
            io::ErrorKind::Unsupported => ErrorCode::Unsupported,
            io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
            io::ErrorKind::InvalidInput => ErrorCode::InvalidRequest,
            _ => ErrorCode::CaptureFailed,
        })
    });
    request.reply(reply).write(&mut channel)
}

fn stream(request: &Frame, channel: &ipc::Channel) -> io::Result<Message> {
    let mut reader = ipc::reply_reader(channel)?;
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("live-stop".into())
        .spawn(move || {
            if let Ok(frame) = Frame::read(&mut reader) {
                let _ = tx.send(frame);
            }
        })?;
    let wait = |deadline: Instant| -> io::Result<Option<Message>> {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(f) if f.session_id == request.session_id && f.request_id == request.request_id => {
                Ok(Some(f.message))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            _ => Err(io::ErrorKind::Interrupted.into()),
        }
    };
    let progress = |message| request.reply(message).write(channel);
    match &request.message {
        Message::ScrollCaptureStart {
            region,
            auto_scroll,
        } => {
            let mut source = Source::new(*region)?;
            source.grab()?;
            let mut stitch =
                crisp_capture::ScrollStitcher::new(source.frame()?).map_err(io::Error::other)?;
            let point = crisp_core::PointI32 {
                x: region.origin.x + (region.size.width / 2) as i32,
                y: region.origin.y + (region.size.height / 2) as i32,
            };
            let mut automatic = *auto_scroll;
            if automatic {
                crisp_platform::scroll_wheel(point, 0).map_err(capture_error)?;
            }
            let mut frames = 1u32;
            let mut misses = 0;
            loop {
                progress(Message::ScrollCaptureStatus {
                    active: true,
                    frames,
                    height: stitch.size().height,
                    output_path: None,
                })?;
                if automatic {
                    let delta = if cfg!(windows) {
                        -120
                    } else {
                        -((region.size.height / 3).clamp(1, 1024) as i32)
                    };
                    if let Err(e) = crisp_platform::scroll_wheel(point, delta) {
                        eprintln!("wheel unavailable, scroll manually: {e:?}");
                        automatic = false;
                    }
                }
                match wait(Instant::now() + Duration::from_millis(250))? {
                    Some(Message::ScrollCaptureStop) => break,
                    Some(_) => return Err(io::ErrorKind::Interrupted.into()),
                    None => {}
                }
                source.grab()?;
                match stitch.push(source.frame()?) {
                    Ok(crisp_capture::StitchUpdate::Moved { .. }) => {
                        frames = frames.saturating_add(1);
                        misses = 0;
                    }
                    Ok(crisp_capture::StitchUpdate::Duplicate) => misses += 1,
                    Err(crisp_capture::StitchError::Alignment(_)) => {
                        automatic = false;
                    }
                    Err(e) => return Err(io::Error::other(e)),
                }
                if misses >= 3 {
                    automatic = false;
                }
            }
            let root = std::path::PathBuf::from(
                std::env::var_os("CRISP_SCROLL_DIR").ok_or(io::ErrorKind::InvalidInput)?,
            );
            let output = root.join(format!("scroll-{:016x}.png", request.session_id.0));
            let mut file = tempfile::NamedTempFile::new_in(&root)?;
            stitch.write_png(&mut file).map_err(io::Error::other)?;
            file.persist_noclobber(&output).map_err(|e| e.error)?;
            Ok(Message::ScrollCaptureStatus {
                active: false,
                frames,
                height: stitch.size().height,
                output_path: Some(output.to_string_lossy().into_owned()),
            })
        }
        #[cfg(feature = "media")]
        Message::RecordStart {
            region,
            fps,
            format,
            output_path,
        } => {
            if let Some(codec) = super::media::codec(*format)
                && codec.availability(region.size) != Availability::Available
            {
                return Err(io::ErrorKind::Unsupported.into());
            }
            let path = std::path::Path::new(output_path);
            if path.try_exists()? || !path.parent().is_some_and(std::path::Path::is_dir) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let mut source = Source::new(*region)?;
            let mut spool = crisp_media::FrameSpool::new(region.size.width, region.size.height)
                .map_err(io::Error::other)?;
            let interval = Duration::from_secs_f64(1. / f64::from(*fps));
            let start = Instant::now();
            let mut update = start;
            let mut last = 0;
            loop {
                let now = Instant::now();
                let timestamp = if spool.frame_count() == 0 {
                    0
                } else {
                    (now.duration_since(start).as_millis() as u64).max(last + 1)
                };
                source.grab()?;
                spool
                    .push(timestamp, &source.pixels, source.stride)
                    .map_err(io::Error::other)?;
                last = timestamp;
                let frames = spool.frame_count() as u32;
                if now >= update {
                    progress(Message::RecordStatus {
                        frames,
                        duration_ms: last + 1,
                        active: true,
                        output_path: None,
                    })?;
                    update = now + Duration::from_millis(250);
                }
                match wait(now + interval)? {
                    Some(Message::RecordStop {
                        trim_start_ms,
                        trim_end_ms,
                    }) => {
                        let duration_ms = (start.elapsed().as_millis() as u64).max(last + 1);
                        spool.set_end_ms(duration_ms).map_err(io::Error::other)?;
                        super::media::save(
                            &mut spool,
                            output_path,
                            *format,
                            trim_start_ms,
                            trim_end_ms,
                        )?;
                        return Ok(Message::RecordStatus {
                            active: false,
                            frames,
                            duration_ms,
                            output_path: Some(output_path.clone()),
                        });
                    }
                    Some(_) => return Err(io::ErrorKind::Interrupted.into()),
                    None => {}
                }
            }
        }
        _ => Err(io::ErrorKind::Unsupported.into()),
    }
}
