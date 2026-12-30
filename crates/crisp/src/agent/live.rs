//! The coordinator owns one acquisition session. The worker owns the spool
//! until export/discard. Preview handles never cross the public CLI socket.
use super::{Agent, Client, Peer, failure};
use crisp_core::{SessionId, SnapshotId};
use crisp_ipc::{
    self as ipc, CaptureCommitAction as Action, ErrorCode, Frame, LiveRegionFrameDto,
    LiveRegionKind as Kind, Message,
};
use std::{
    io,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const START_TIMEOUT: Duration = Duration::from_secs(15);
const EXPORT_TIMEOUT: Duration = Duration::from_secs(300);

struct Preview {
    frames: u32,
    duration_ms: u64,
    generations: ipc::Generations,
    seeking: bool,
    queued: Option<Message>,
    outstanding: Vec<ipc::LeaseKey>,
    action: Option<Action>,
}

pub(super) struct Job {
    pub peer: Peer,
    id: u64,
    region: Option<LiveRegionFrameDto>,
    audio: bool,
    client: Option<Client>,
    stopping: bool,
    pub deadline: Option<Instant>,
    hud: Option<SessionId>,
    gui: bool,
    source: crisp_clipboard::ForegroundAppIdentity,
    preview: Option<Preview>,
}

impl Job {
    fn kind(&self) -> Option<Kind> {
        self.region.map(|r| r.kind)
    }

    fn tell(&self, agent: &Agent, message: &Message) {
        if self.hud.is_some() && self.hud == agent.desktop.session() {
            let _ = agent.desktop.send(self.id, message.clone());
        }
    }

    fn hide(&mut self, agent: &Agent) {
        if let Some(r) = &mut self.region
            && r.active
        {
            r.active = false;
            r.paused = false;
            r.countdown_secs = 0;
            let frame = Message::LiveRegionFrame(*r);
            self.tell(agent, &frame);
        }
    }

    fn answer(&mut self, message: &Message) {
        if let Some(client) = self.client.take() {
            client.reply(message.clone());
        }
    }

    // Coalesce scrubbing to the newest index. Let the UI retain its current
    // frame while mapping the next one, but never queue full-size images.
    fn drain_preview(&mut self) -> io::Result<()> {
        let Some(preview) = &mut self.preview else {
            return Ok(());
        };
        if preview.seeking
            || (preview.outstanding.len() >= 2
                && matches!(preview.queued, Some(Message::RecordPreviewSeek(_))))
        {
            return Ok(());
        }
        if let Some(command) = preview.queued.take() {
            preview.seeking = matches!(command, Message::RecordPreviewSeek(_));
            self.peer.send(self.id, command)?;
            self.deadline = Some(
                Instant::now()
                    + if preview.seeking {
                        START_TIMEOUT
                    } else {
                        EXPORT_TIMEOUT
                    },
            );
        }
        Ok(())
    }

    fn command(&mut self, message: Message, gui: bool) -> io::Result<()> {
        if self.stopping || self.client.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if let Some(p) = &mut self.preview {
            match &message {
                Message::RecordPreviewSeek(index) if gui && *index < p.frames => {}
                Message::RecordPreviewDiscard | Message::Cancel => self.stopping = true,
                Message::RecordPreviewExport(req) if self.audio && !req.format.is_mp4() => {
                    return Err(io::ErrorKind::Unsupported.into());
                }
                Message::RecordPreviewExport(req) if req.trim_end_ms <= p.duration_ms => {
                    p.action = Some(req.action.clone());
                    self.stopping = true;
                }
                _ => return Err(io::ErrorKind::InvalidInput.into()),
            }
            p.queued = Some(message);
            return self.drain_preview();
        }
        let region = self.region.ok_or(io::ErrorKind::InvalidInput)?;
        let stop = match (region.kind, &message) {
            (Kind::Scroll, Message::ScrollCaptureStop)
            | (Kind::Recording, Message::RecordStop { .. })
            | (_, Message::Cancel) => true,
            (Kind::Recording, Message::RecordPause | Message::RecordResume)
                if region.countdown_secs == 0 =>
            {
                false
            }
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        self.peer.send(self.id, message)?;
        self.stopping = stop;
        self.deadline = Some(Instant::now() + if stop { EXPORT_TIMEOUT } else { START_TIMEOUT });
        Ok(())
    }
}

impl Agent {
    /// Both local CLI connections and the authenticated interactive host
    /// enter here. UI replies stay bound to the original live request.
    pub(super) fn media_request(&mut self, id: u64, message: Message, client: Option<Client>) {
        let gui = client.is_none();
        let result = match message {
            Message::ScrollCaptureStart { .. } if self.capture_disabled => {
                Err(io::ErrorKind::Unsupported.into())
            }
            Message::ExportApng { .. }
            | Message::ExportMedia { .. }
            | Message::ScrollCaptureStart { .. }
            | Message::RecordStart { .. }
            | Message::RecordStartOptions(_) => self.start_media(id, message, gui),
            _ => match self.media.as_mut() {
                Some(job) if !gui || (job.id == id && job.hud == self.desktop.session()) => {
                    job.command(message, gui)
                }
                _ => Err(io::ErrorKind::InvalidInput.into()),
            },
        };
        match result {
            Ok(()) => self.media.as_mut().unwrap().client = client,
            Err(e) => {
                let reply = failure(e);
                if let Some(c) = client {
                    c.reply(reply)
                } else {
                    let _ = self.desktop.send(id, reply);
                }
            }
        }
    }

    fn start_media(&mut self, id: u64, mut message: Message, gui: bool) -> io::Result<()> {
        if self.media.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let id = if gui && id != 0 { id } else { self.next()?.0 };
        let frame = |region, kind, countdown_secs| {
            Some(LiveRegionFrameDto {
                region,
                kind,
                active: true,
                paused: false,
                countdown_secs,
            })
        };
        let region = match &mut message {
            Message::ScrollCaptureStart {
                region,
                auto_scroll,
            } => {
                // The CLI's explicit --auto request must fail its preflight. GUI
                // sessions can keep stitching manually even if access changes.
                if !gui && *auto_scroll {
                    crisp_platform::scroll_wheel(region.origin, 0).map_err(|e| match e {
                        crisp_platform::CaptureError::Acquisition(err) => err,
                        crisp_platform::CaptureError::Unavailable(
                            crisp_core::Availability::NeedsPermission
                            | crisp_core::Availability::NeedsUserGesture,
                        ) => io::ErrorKind::PermissionDenied.into(),
                        _ => io::ErrorKind::Unsupported.into(),
                    })?;
                }
                frame(*region, Kind::Scroll, 0)
            }
            _ if !cfg!(feature = "media") => return Err(io::ErrorKind::Unsupported.into()),
            Message::RecordStart { region, .. } => frame(*region, Kind::Recording, 0),
            Message::RecordStartOptions(opts) => {
                if opts.capture_audio
                    && (!cfg!(any(
                        all(any(target_os = "macos", windows), feature = "hardware-mp4"),
                        all(target_os = "linux", feature = "linux-ffmpeg")
                    )) || !opts.format.is_mp4())
                {
                    return Err(io::ErrorKind::Unsupported.into());
                }
                if opts.output_path.is_none() {
                    super::private_dir(&self.data)?;
                    let dir = self.data.join("recordings");
                    super::private_dir(&dir)?;
                    let time = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_err(io::Error::other)?
                        .as_nanos();
                    let name = format!(
                        "crisp-rec-{time}-{id}.{}",
                        crate::record_extension(opts.format)
                    );
                    opts.output_path = Some(
                        dir.join(name)
                            .to_str()
                            .ok_or(io::ErrorKind::InvalidInput)?
                            .to_owned(),
                    );
                }
                frame(opts.region, Kind::Recording, opts.countdown_secs)
            }
            _ => None,
        };
        let scroll = region.is_some_and(|r| r.kind == Kind::Scroll);
        let audio = matches!(&message, Message::RecordStartOptions(opts) if opts.capture_audio);
        let mut source = Default::default();
        let mut peer = if scroll {
            source = self.scroll_source(id);
            super::private_dir(&self.data)?;
            let dir = self.data.join("captures");
            super::private_dir(&dir)?;
            Peer::spawn_with(["worker", "scroll"], Some(("CRISP_SCROLL_DIR", &dir)))?
        } else {
            Peer::spawn(["worker", "media"])?
        };
        if let Err(e) = peer
            .negotiate(self.config, self.events.clone())
            .and_then(|_| peer.send(id, message))
        {
            peer.reap(Some(Message::Shutdown), self.config.pressure_eviction);
            return Err(e);
        }
        let hud = region.and_then(|frame| {
            let result = self.interactive().and_then(|host| {
                host.send(id, Message::LiveRegionFrame(frame))?;
                Ok(host.session)
            });
            result
                .map_err(|e| eprintln!("capture HUD unavailable: {e}"))
                .ok()
        });
        if gui && hud.is_none() {
            peer.reap(Some(Message::Shutdown), self.config.pressure_eviction);
            return Err(io::ErrorKind::NotConnected.into());
        }
        if scroll {
            self.scrolling = None;
        } else if region.is_some() {
            self.recording = None;
        }
        self.media = Some(Job {
            peer,
            id,
            region,
            audio,
            hud,
            client: None,
            stopping: false,
            gui,
            source,
            preview: None,
            deadline: Some(
                Instant::now()
                    + if region.is_some() {
                        START_TIMEOUT
                    } else {
                        EXPORT_TIMEOUT
                    },
            ),
        });
        Ok(())
    }

    pub(super) fn media_disconnected(&mut self, session: SessionId) {
        if self
            .media
            .as_ref()
            .is_some_and(|job| job.hud == Some(session) && (job.gui || job.preview.is_some()))
        {
            self.stop_media(Some(Message::Cancel));
        }
    }

    pub(super) fn stop_media(&mut self, reason: Option<Message>) {
        if let Some(mut job) = self.media.take() {
            let code = if reason.is_some() {
                ErrorCode::Cancelled
            } else {
                ErrorCode::CaptureFailed
            };
            job.hide(self);
            self.live_failed(&mut job, code);
            job.peer.reap(reason, Duration::from_millis(100));
        }
    }

    fn live_failed(&mut self, job: &mut Job, code: ErrorCode) {
        job.answer(&Message::Error(code));
        if let Some(status) = self.clear_live_status(job.kind()) {
            job.tell(self, &status);
        }
        job.tell(self, &Message::Error(code));
    }

    fn clear_live_status(&mut self, kind: Option<Kind>) -> Option<Message> {
        let mut status = match kind? {
            Kind::Scroll => self.scrolling.take()?,
            Kind::Recording => self.recording.take()?,
        };
        if let Message::ScrollCaptureStatus { active, .. } | Message::RecordStatus { active, .. } =
            &mut status
        {
            *active = false;
        }
        Some(status)
    }

    pub(super) fn preview_released(&mut self, key: ipc::LeaseKey) -> io::Result<()> {
        if let Some(job) = &mut self.media
            && let Some(p) = &mut job.preview
        {
            p.outstanding.retain(|k| *k != key);
            job.drain_preview()?;
        }
        Ok(())
    }

    pub(super) fn preview_frame(&mut self, frame: Frame) -> io::Result<()> {
        let generation = self.next()?;
        let job = self.media.as_mut().ok_or(io::ErrorKind::NotConnected)?;
        let preview = job.preview.as_mut().ok_or(io::ErrorKind::InvalidData)?;
        let Message::SnapshotReady(desc) = frame.message else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let size = job.region.ok_or(io::ErrorKind::InvalidData)?.region.size;
        if !preview.seeking
            || job.hud != self.desktop.session()
            || job.peer.session != frame.session_id
            || job.id != frame.request_id
            || desc.width != size.width
            || desc.height != size.height
            || desc.format != crisp_core::PixelFormat::Bgra8
            || desc.byte_len > 60 << 20
            || size.width.checked_mul(4) != Some(desc.stride)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        preview.generations.accept(&desc)?;
        let ui_desc = ipc::SnapshotDesc {
            id: SnapshotId(generation.0 | (1 << 63)),
            generation,
            ..desc
        };
        // The reader is at a barrier until this marker has been consumed.
        #[cfg(unix)]
        job.peer
            .channel
            .set_read_timeout(Some(Duration::from_millis(250)))?;
        let snapshot =
            crisp_platform::receive_preview(&job.peer.channel, &job.peer.child, ui_desc)?;
        #[cfg(unix)]
        job.peer.channel.set_read_timeout(None)?;
        job.peer.send(job.id, Message::SnapshotMapped(desc.key()))?;
        job.peer
            .send(job.id, Message::SnapshotReleased(desc.key()))?;
        preview.seeking = false;
        job.deadline = None;
        if !job.stopping {
            if let Err(e) = self.desktop.preview(job.id, snapshot) {
                // A partial write leaves the UI stream and lease book out of sync.
                self.stop_desktop(Some(Message::Shutdown));
                return Err(e);
            }
            preview.outstanding.push(ui_desc.key());
        }
        job.drain_preview()
    }

    pub(super) fn media_reply(&mut self, frame: Frame) {
        let Some(mut job) = self.media.take() else {
            return;
        };
        if frame.session_id != job.peer.session || frame.request_id != job.id {
            self.media = Some(job);
            return self.stop_media(None);
        }
        let message = frame.message;
        match (job.kind(), &message) {
            (
                Some(Kind::Recording),
                Message::RecordPausedState {
                    paused,
                    countdown_secs,
                    duration_ms,
                },
            ) if job.preview.is_none() => {
                let region = job.region.as_mut().unwrap();
                region.paused = *paused;
                region.countdown_secs = *countdown_secs;
                let view = Message::LiveRegionFrame(*region);
                job.tell(self, &view);
                if let Some(Message::RecordStatus {
                    duration_ms: value, ..
                }) = &mut self.recording
                {
                    *value = *duration_ms;
                } else {
                    self.recording = Some(Message::RecordStatus {
                        active: true,
                        frames: 0,
                        duration_ms: *duration_ms,
                        output_path: None,
                    });
                }
                job.tell(self, &message);
                if !job.stopping {
                    job.answer(&message);
                    job.deadline = None;
                }
            }
            (
                Some(Kind::Recording),
                Message::RecordPreviewReady(meta) | Message::RecordPreviewWithAudio(meta),
            ) if job.preview.is_none()
                && job.audio == matches!(&message, Message::RecordPreviewWithAudio(_))
                && job.region.is_some_and(|r| {
                    r.region.size.width == meta.width && r.region.size.height == meta.height
                }) =>
            {
                job.hide(self);
                job.stopping = false;
                job.deadline = None;
                job.preview = Some(Preview {
                    frames: meta.total_frames,
                    duration_ms: meta.duration_ms,
                    generations: Default::default(),
                    seeking: false,
                    queued: None,
                    outstanding: Vec::new(),
                    action: None,
                });
                let inactive = Message::RecordStatus {
                    active: false,
                    frames: meta.total_frames,
                    duration_ms: meta.duration_ms,
                    output_path: None,
                };
                job.tell(self, &inactive);
                self.recording = Some(inactive);
                job.tell(self, &message);
                job.answer(&message);
                if job.hud.is_some() && job.hud != self.desktop.session() {
                    self.media = Some(job);
                    return self.stop_media(Some(Message::Cancel));
                }
            }
            (_, Message::Error(_)) if job.preview.is_some() => {
                job.stopping = false;
                job.deadline = None;
                let p = job.preview.as_mut().unwrap();
                p.action = None;
                p.seeking = false;
                p.queued = None;
                job.tell(self, &message);
                job.answer(&message);
            }
            (Some(Kind::Scroll), Message::ScrollMode { .. }) => job.tell(self, &message),
            (Some(Kind::Recording), Message::RecordStatus { active: true, .. })
            | (Some(Kind::Scroll), Message::ScrollCaptureStatus { active: true, .. })
                if job.preview.is_none() =>
            {
                if job.kind() == Some(Kind::Scroll) {
                    self.scrolling = Some(message.clone());
                } else {
                    self.recording = Some(message.clone());
                }
                job.tell(self, &message);
                if !job.stopping
                    && job.client.as_ref().is_none_or(|c| {
                        !matches!(
                            c.request.message,
                            Message::RecordPause | Message::RecordResume
                        )
                    })
                {
                    job.answer(&message);
                    job.deadline = None;
                }
            }
            (None, Message::Pong)
            | (_, Message::Error(_))
            | (Some(Kind::Recording), Message::RecordStatus { active: false, .. })
            | (Some(Kind::Scroll), Message::ScrollCaptureStatus { active: false, .. }) => {
                return self.complete_media(job, message);
            }
            _ => {
                self.media = Some(job);
                return self.stop_media(None);
            }
        }
        self.media = Some(job);
    }

    fn complete_media(&mut self, mut job: Job, message: Message) {
        job.hide(self);
        if let Message::Error(code) = message {
            self.live_failed(&mut job, code);
            job.peer.reap(None, self.config.pressure_eviction);
            return;
        }
        let session = job.peer.session;
        let action = job.preview.as_ref().and_then(|p| p.action.as_ref());
        let edit = job.gui && job.hud == self.desktop.session();
        let id = job.id;
        let hud = job.hud;
        let kind = job.kind();
        let client = job.client.take();
        let clean = job.peer.reap(None, self.config.pressure_eviction);
        let message = if clean {
            message
        } else {
            if let Some(status) = self.clear_live_status(kind)
                && hud.is_some()
                && hud == self.desktop.session()
            {
                let _ = self.desktop.send(id, status);
            }
            Message::Error(ErrorCode::CaptureFailed)
        };
        if hud.is_some() && hud == self.desktop.session() {
            let _ = self.desktop.send(id, message.clone());
        }
        let post = match &message {
            Message::ScrollCaptureStatus { output_path, .. } => {
                self.scrolling = Some(message.clone());
                if let Some(path) = output_path {
                    self.stitched(session, Path::new(path), job.source, edit)
                } else {
                    Ok(())
                }
            }
            Message::RecordStatus { output_path, .. } => {
                self.recording = Some(message.clone());
                match (action, output_path) {
                    (Some(Action::CopyPath), Some(path)) => {
                        self.clipboard().and_then(|board| board.copy_path(path))
                    }
                    (Some(Action::Pin), Some(path)) => ipc::PinFileDto::from_path(Path::new(path))
                        .and_then(|f| self.pin_file(&f))
                        .map(|_| ()),
                    _ => Ok(()),
                }
            }
            _ => Ok(()),
        };
        if let Err(e) = post {
            let err = failure(e);
            if hud.is_some() && hud == self.desktop.session() {
                let _ = self.desktop.send(id, err);
            }
        }
        if let Some(c) = client {
            c.reply(message);
        }
    }
}

#[cfg(all(test, feature = "media"))]
#[path = "../../tests/agent/live.rs"]
mod tests;
