//! Capture directly into a reusable mapping in the disposable process. Only
//! progress and control traffic reach the coordinator until a preview seek.
#[cfg(feature = "media")]
mod audio;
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
    #[cfg(test)]
    viewports: Option<std::fs::File>,
}
impl Source {
    fn new(region: RectI32) -> io::Result<Self> {
        #[cfg(test)]
        if std::env::var_os("CRISP_TEST_LIVE_SOURCE").is_some() {
            return Ok(Self {
                display: crisp_platform::DisplayInfo {
                    id: 0,
                    bounds: region,
                    scale: crisp_core::Rational::ONE,
                    color_space: crisp_core::ColorSpaceRef::Srgb,
                    is_primary: true,
                    refresh_hz: None,
                },
                region,
                viewports: std::env::var_os("CRISP_TEST_VIEWPORTS")
                    .map(std::fs::File::open)
                    .transpose()?,
                stride: region.size.width * 4,
                pixels: memmap2::MmapMut::map_anon(
                    region.size.byte_len(PixelFormat::Bgra8).unwrap(),
                )?,
            });
        }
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
            #[cfg(test)]
            viewports: None,
        })
    }
    fn grab(&mut self) -> io::Result<()> {
        #[cfg(test)]
        if self.display.id == 0 {
            if let Some(file) = &mut self.viewports {
                return std::io::Read::read_exact(file, &mut self.pixels);
            }
            for pixel in self.pixels.as_chunks_mut::<4>().0 {
                *pixel = [pixel[0].wrapping_add(1), 77, 31, 255];
            }
            return Ok(());
        }
        RegionFrameCapturer::new()
            .capture_region(&self.display, self.region, &mut self.pixels, self.stride)
            .map_err(capture_error)
    }
    fn frame(&self) -> io::Result<crisp_capture::BgraFrame<'_>> {
        crisp_capture::BgraFrame::new(self.region.size, self.stride as usize, &self.pixels)
            .ok_or(io::ErrorKind::InvalidInput.into())
    }

    fn scroll(&self, point: crisp_core::PointI32, delta: i32) -> Result<(), CaptureError> {
        #[cfg(test)]
        if self.display.id == 0 {
            // A synthetic capture must never inject input into the real desktop.
            return Err(CaptureError::Unavailable(Availability::NeedsPermission));
        }
        crisp_platform::scroll_wheel(point, delta)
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
    request
        .reply(result.unwrap_or_else(error))
        .write(&mut channel)
}

fn error(e: io::Error) -> Message {
    eprintln!("capture worker: {e}");
    Message::Error(match e.kind() {
        io::ErrorKind::Unsupported => ErrorCode::Unsupported,
        io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
        io::ErrorKind::InvalidInput => ErrorCode::InvalidRequest,
        _ => ErrorCode::CaptureFailed,
    })
}

fn stream(request: &Frame, channel: &ipc::Channel) -> io::Result<Message> {
    let mut reader = ipc::reply_reader(channel)?;
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("live-stop".into())
        .spawn(move || {
            while let Ok(frame) = Frame::read(&mut reader) {
                if tx.send(frame).is_err() {
                    break;
                }
            }
        })?;
    let control = Control {
        request,
        channel,
        rx,
    };
    match &request.message {
        #[cfg(feature = "media")]
        Message::RecordStart {
            region,
            fps,
            format,
            output_path,
        } => record(
            &control,
            &ipc::RecordStartOptionsDto {
                region: *region,
                fps: *fps,
                format: *format,
                output_path: Some(output_path.clone()),
                countdown_secs: 0,
                preview_before_save: false,
                capture_audio: false,
            },
        ),
        #[cfg(feature = "media")]
        Message::RecordStartOptions(opts) => record(&control, opts),
        Message::ScrollCaptureStart {
            region,
            auto_scroll,
        } => scroll(&control, *region, *auto_scroll),
        _ => Err(io::ErrorKind::Unsupported.into()),
    }
}

struct Control<'a> {
    request: &'a Frame,
    channel: &'a ipc::Channel,
    rx: mpsc::Receiver<Frame>,
}

impl Control<'_> {
    fn send(&self, message: Message) -> io::Result<()> {
        self.request.reply(message).write(self.channel)
    }

    fn wait(&self, deadline: Instant) -> io::Result<Option<Message>> {
        match self
            .rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(f)
                if f.session_id == self.request.session_id
                    && (f.request_id == self.request.request_id
                        || (f.request_id == 0
                            && matches!(
                                f.message,
                                Message::Shutdown | Message::Cancel | Message::MemoryPressure
                            ))) =>
            {
                Ok(Some(f.message))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            _ => Err(io::ErrorKind::Interrupted.into()),
        }
    }
}

fn scroll(control: &Control<'_>, region: RectI32, auto_scroll: bool) -> io::Result<Message> {
    let mut source = Source::new(region)?;
    source.grab()?;
    let mut stitch =
        crisp_capture::ScrollStitcher::new(source.frame()?).map_err(io::Error::other)?;
    let point = crisp_core::PointI32 {
        x: region.origin.x + (region.size.width / 2) as i32,
        y: region.origin.y + (region.size.height / 2) as i32,
    };
    let mut automatic = auto_scroll;
    let mut reported_mode = None;
    let mut frames = 1u32;
    let mut misses = 0;
    loop {
        control.send(Message::ScrollCaptureStatus {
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
            if let Err(e) = source.scroll(point, delta) {
                eprintln!("wheel unavailable, scroll manually: {e:?}");
                automatic = false;
            }
        }
        if reported_mode != Some(automatic) {
            control.send(Message::ScrollMode {
                auto_scroll: automatic,
            })?;
            reported_mode = Some(automatic);
        }
        let finishing = match control.wait(Instant::now() + Duration::from_millis(250))? {
            Some(Message::ScrollCaptureStop) => true,
            Some(Message::Cancel | Message::Shutdown | Message::MemoryPressure) => {
                return Ok(Message::ScrollCaptureStatus {
                    active: false,
                    frames,
                    height: stitch.size().height,
                    output_path: None,
                });
            }
            Some(_) => return Err(io::ErrorKind::Interrupted.into()),
            None => false,
        };
        // Stop may arrive between the user's final movement and the next
        // sampling tick. Take one last view without sending another wheel
        // event. Only newly exposed rows can increase the stitched height.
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
        if finishing {
            break;
        }
        if misses >= 3 {
            automatic = false;
        }
    }
    let root = std::path::PathBuf::from(
        std::env::var_os("CRISP_SCROLL_DIR").ok_or(io::ErrorKind::InvalidInput)?,
    );
    let output = root.join(format!("scroll-{:016x}.png", control.request.session_id.0));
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
fn stopped(frames: u32, duration_ms: u64, output_path: Option<String>) -> Message {
    Message::RecordStatus {
        active: false,
        frames,
        duration_ms,
        output_path,
    }
}

#[cfg(feature = "media")]
fn record(control: &Control<'_>, opts: &ipc::RecordStartOptionsDto) -> io::Result<Message> {
    let output = opts
        .output_path
        .as_ref()
        .ok_or(io::ErrorKind::InvalidInput)?;
    let size = opts.region.size;
    if (opts.capture_audio
        && (!crisp_media::system_audio_encoding_available() || !opts.format.is_mp4()))
        || (opts.format.is_mp4() && !super::media::mp4_available(opts.format, size))
    {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let path = std::path::absolute(output)?;
    if path.try_exists()? || !path.parent().is_some_and(std::path::Path::is_dir) {
        return Err(io::ErrorKind::InvalidInput.into());
    }

    let mut source = Source::new(opts.region)?;
    let mut spool =
        crisp_media::FrameSpool::new(size.width, size.height).map_err(io::Error::other)?;
    let mut tick = Instant::now();
    for remaining in (1..=opts.countdown_secs).rev() {
        tick += Duration::from_secs(1);
        control.send(Message::RecordPausedState {
            paused: false,
            countdown_secs: remaining,
            duration_ms: 0,
        })?;
        loop {
            match control.wait(tick)? {
                None => break,
                Some(
                    Message::RecordStop { .. }
                    | Message::Cancel
                    | Message::Shutdown
                    | Message::MemoryPressure,
                ) => return Ok(stopped(0, 0, None)),
                _ => control.send(Message::Error(ErrorCode::InvalidRequest))?,
            }
        }
    }
    if opts.countdown_secs != 0 {
        control.send(Message::RecordPausedState {
            paused: false,
            countdown_secs: 0,
            duration_ms: 0,
        })?;
    }

    // Do not open a system output stream while counting down. Stream startup
    // may take time, so only start the recording clock after it succeeds.
    let mut audio = opts
        .capture_audio
        .then(|| audio::Recording::start(source.display.id))
        .transpose()?;
    let interval = Duration::from_secs_f64(1. / f64::from(opts.fps));
    let mut running_since = Some(Instant::now());
    let mut elapsed = Duration::ZERO;
    let mut next = Instant::now();
    let mut update = next;
    let mut last = 0;
    let (trim_start, trim_end, duration_ms) = loop {
        let now = Instant::now();
        if let Some(start) = running_since
            && now >= next
        {
            let stamp = if spool.frame_count() == 0 {
                0
            } else {
                ((elapsed + now.duration_since(start)).as_millis() as u64).max(last + 1)
            };
            source.grab()?;
            spool
                .push(stamp, &source.pixels, source.stride)
                .map_err(io::Error::other)?;
            last = stamp;
            next = now + interval;
            if now >= update {
                if let Some(audio) = &audio {
                    audio.check()?;
                }
                control.send(Message::RecordStatus {
                    active: true,
                    frames: spool.frame_count() as u32,
                    duration_ms: last + 1,
                    output_path: None,
                })?;
                update = now + Duration::from_millis(250);
            }
            if opts.preview_before_save && spool.frame_count() >= ipc::MAX_PREVIEW_FRAMES as u64 {
                break (None, None, last + interval.as_millis() as u64);
            }
        }
        let deadline = if running_since.is_some() {
            next
        } else {
            now + Duration::from_secs(3600)
        };
        let Some(command) = control.wait(deadline)? else {
            continue;
        };
        let now = Instant::now();
        let active =
            elapsed + running_since.map_or(Duration::ZERO, |start| now.duration_since(start));
        let duration_ms = (active.as_millis() as u64).max(last + 1);
        match command {
            Message::RecordPause | Message::RecordResume => {
                if command == Message::RecordPause {
                    if running_since.is_some()
                        && let Some(audio) = &mut audio
                    {
                        audio.pause(active)?;
                    }
                    running_since = None;
                    elapsed = active;
                } else if running_since.is_none() {
                    if let Some(audio) = &mut audio {
                        audio.resume(source.display.id, elapsed)?;
                    }
                    let now = Instant::now();
                    running_since = Some(now);
                    next = now;
                    update = now;
                }
                control.send(Message::RecordPausedState {
                    paused: running_since.is_none(),
                    countdown_secs: 0,
                    duration_ms,
                })?;
            }
            Message::RecordStop {
                trim_start_ms,
                trim_end_ms,
            } => break (trim_start_ms, trim_end_ms, duration_ms),
            Message::Cancel | Message::MemoryPressure | Message::Shutdown => {
                return Ok(stopped(spool.frame_count() as u32, duration_ms, None));
            }
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
    };
    drop(source);
    let mut track = audio.map(|a| a.finish(duration_ms)).transpose()?;
    spool.set_end_ms(duration_ms).map_err(io::Error::other)?;
    if opts.preview_before_save {
        return preview(control, &mut spool, track.as_mut(), opts, output);
    }
    super::media::save(
        &mut spool,
        track.as_mut(),
        output,
        opts.format,
        trim_start,
        trim_end,
    )?;
    Ok(stopped(
        spool.frame_count() as u32,
        duration_ms,
        Some(output.clone()),
    ))
}

#[cfg(feature = "media")]
fn preview(
    control: &Control<'_>,
    spool: &mut crisp_media::FrameSpool,
    mut track: Option<&mut crisp_media::AudioSpool>,
    opts: &ipc::RecordStartOptionsDto,
    output: &str,
) -> io::Result<Message> {
    use crisp_core::{ColorSpaceRef, Generation, Rational};
    let size = spool.size();
    let frames = spool.frame_count() as u32;
    let duration_ms = spool.duration_ms();
    let mut times = Vec::with_capacity(frames as usize);
    for index in 0..spool.frame_count() {
        times.push(
            spool
                .frame_info(index)
                .map_err(io::Error::other)?
                .timestamp_ms,
        );
    }
    let meta = ipc::RecordPreviewDto {
        total_frames: frames,
        duration_ms,
        width: size.width,
        height: size.height,
        fps: opts.fps,
        format: opts.format,
        default_output_path: output.to_owned(),
        timestamps_ms: times,
    };
    control.send(if track.is_some() {
        Message::RecordPreviewWithAudio(meta)
    } else {
        Message::RecordPreviewReady(meta)
    })?;
    // Only one worker lease is outstanding. A new immutable handle is
    // published from the spool's reusable decode buffer on each seek.
    let mut lease = None;
    let mut serial = 0u64;
    loop {
        let command = control.wait(Instant::now() + Duration::from_secs(300))?;
        match command {
            Some(Message::RecordPreviewSeek(index)) if index < frames && lease.is_none() => {
                serial = serial.checked_add(1).ok_or(io::ErrorKind::InvalidData)?;
                let desc = crisp_platform::DisplayInfo {
                    id: serial,
                    bounds: RectI32 {
                        origin: Default::default(),
                        size,
                    },
                    scale: Rational::ONE,
                    color_space: ColorSpaceRef::Srgb,
                    refresh_hz: None,
                    is_primary: false,
                }
                .descriptor(Generation(serial))?;
                let image = spool.read(index.into()).map_err(io::Error::other)?;
                let snapshot = crisp_platform::PreviewSnapshot::new(image.bgra)?;
                control.send(Message::SnapshotReady(desc))?;
                snapshot.send(control.channel)?;
                lease = Some((desc.key(), snapshot, false));
            }
            Some(Message::SnapshotMapped(key))
                if lease.as_ref().is_some_and(|l| l.0 == key && !l.2) =>
            {
                lease.as_mut().unwrap().2 = true;
            }
            Some(Message::SnapshotReleased(key))
                if lease.as_ref().is_some_and(|l| l.0 == key && l.2) =>
            {
                lease = None;
            }
            Some(Message::RecordPreviewExport(req)) => {
                match super::media::export_preview(
                    spool,
                    track.as_deref_mut(),
                    output,
                    opts.format,
                    &req,
                ) {
                    Ok((count, duration, path)) => return Ok(stopped(count, duration, Some(path))),
                    Err(e) => control.send(error(e))?,
                }
            }
            None
            | Some(
                Message::RecordPreviewDiscard
                | Message::Cancel
                | Message::MemoryPressure
                | Message::Shutdown,
            ) => {
                return Ok(stopped(frames, duration_ms, None));
            }
            _ => control.send(Message::Error(ErrorCode::InvalidRequest))?,
        }
    }
}
