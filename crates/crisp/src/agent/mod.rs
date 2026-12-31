//! The coordinator alone owns the UI, capture state and counters. A separate
//! accept loop keeps status and eviction available while a lease is in flight.
mod clipboard;
mod history;
mod hotkeys;
mod interactive;
mod live;
mod mcp;
mod organization;
mod peer;
mod preferences;
mod rules;
mod search;
mod studio;
#[cfg(feature = "sync")]
mod sync;
mod tray;
mod vision;
mod workspace;
use clipboard::Clipboard;
use std::{env, path::PathBuf};

use crisp_core::{Generation, LifecycleConfig, SessionId};
use crisp_ipc::{
    self as ipc, Channel, ControlListener, ErrorCode, Frame, Message, Snapshot, Status, probe,
};
use peer::Peer;
use std::{
    io, process,
    sync::mpsc::{self, SyncSender},
    thread,
    time::{Duration, Instant},
};

type Sender = SyncSender<Event>;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);

fn failure(err: io::Error) -> Message {
    eprintln!("agent request failed: {err}");
    Message::Error(match err.kind() {
        io::ErrorKind::Unsupported => ErrorCode::Unsupported,
        io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
        io::ErrorKind::WouldBlock => ErrorCode::Busy,
        _ => ErrorCode::InvalidRequest,
    })
}

struct Client {
    channel: Channel,
    request: Frame,
}

impl Client {
    fn reply(mut self, message: Message) {
        // A disconnected CLI must never tear down another client's session.
        let _ = self.request.reply(message).write_reply(&mut self.channel);
    }
}

enum Event {
    Request(Client),
    #[cfg(feature = "sync")]
    Remote(SessionId, Box<crate::sync_data::Transfer>),
    Reply(SessionId, Frame),
    HistorySearch(Frame, std::sync::Arc<std::sync::atomic::AtomicBool>),
    HistoryPruned,
    Preview(SessionId, Frame, mpsc::Sender<()>),
    Disconnected(SessionId),
    Copied(
        u64,
        crisp_clipboard::ForegroundAppIdentity,
        crisp_clipboard::ClipboardSnapshot,
    ),
    Foreground,
    TrayOpened,
    TrayWake,
    Tray(Message),
    Pressure,
    ListenFailed(io::Error),
}

fn accept_loop(listener: ControlListener, events: Sender) {
    loop {
        let channel = match listener.accept() {
            Ok(channel) => channel,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::PermissionDenied
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::BrokenPipe
                ) =>
            {
                continue;
            }
            Err(err) => {
                let _ = events.send(Event::ListenFailed(err));
                return;
            }
        };
        let deadline = Instant::now() + Duration::from_secs(1);
        let Ok(request) = ipc::read_until(&channel, deadline) else {
            continue;
        };
        if ipc::set_timeout(&channel, Some(Duration::from_secs(1))).is_err() {
            continue;
        };
        let client = Client { channel, request };
        if client.request.session_id != SessionId(0) || client.request.request_id == 0 {
            client.reply(Message::Error(ErrorCode::InvalidRequest));
            continue;
        }
        let shutdown = client.request.message == Message::Shutdown;
        if events.send(Event::Request(client)).is_err() || shutdown {
            return;
        }
    }
}

struct Pending {
    client: Client,
    start: Instant,
    request: u64,
    evict_when_idle: bool,
}

struct Agent {
    config: LifecycleConfig,
    events: Sender,
    ui: Option<Peer>,
    pending: Option<Pending>,
    vision: vision::Supervisor,
    media: Option<live::Job>,
    #[cfg(feature = "sync")]
    sync: sync::Supervisor,
    recording: Option<Message>,
    scrolling: Option<Message>,
    generation: Generation,
    stats: Status,
    data: PathBuf,
    db: Option<crisp_history::History>,
    last_history_ms: i64,
    maintenance: Option<thread::JoinHandle<Option<crisp_history::History>>>,
    vault: bool,
    image_rules_loaded: bool,
    clipboard: Option<Clipboard>,
    monitor_disabled: bool,
    paused: bool,
    setup_pending: bool,
    capture_disabled: bool,
    grants: mcp::Grants,
    desktop: interactive::Desktop,
    tray: Option<crisp_platform::TrayHandle>,
    hotkeys: hotkeys::Hotkeys,
    delayed: Option<(Instant, Client)>,
}

impl Agent {
    fn new(config: LifecycleConfig, events: Sender, data: PathBuf) -> Self {
        Self {
            config,
            events,
            data,
            db: None,
            last_history_ms: 0,
            maintenance: None,
            vault: false,
            image_rules_loaded: false,
            paused: false,
            setup_pending: false,
            capture_disabled: false,
            grants: Default::default(),
            desktop: Default::default(),
            tray: None,
            hotkeys: Default::default(),
            delayed: None,
            clipboard: None,
            monitor_disabled: false,
            ui: None,
            pending: None,
            vision: Default::default(),
            media: None,
            #[cfg(feature = "sync")]
            sync: Default::default(),
            recording: None,
            scrolling: None,
            generation: Generation(0),
            stats: Status {
                agent_pid: process::id(),
                ..Status::default()
            },
        }
    }

    fn start_desktop(&mut self, mode: Startup, hotkeys: bool) -> io::Result<()> {
        let prefs = match self.preferences() {
            Ok(Message::UiPreferencesState(prefs)) => prefs,
            Err(e) => {
                eprintln!("invalid desktop preferences: {e}");
                Default::default()
            }
            _ => unreachable!(),
        };
        self.capture_disabled = prefs.controls.disable_capture;
        self.setup_pending = mode != Startup::Agent && !prefs.controls.setup_complete;
        if self.setup_pending || prefs.controls.pause_on_start {
            self.history_request(&Message::HistoryAction(ipc::HistoryActionDto::SetPaused(
                true,
            )))?;
        }
        if self.capture_disabled {
            self.changed();
        }
        if hotkeys {
            self.enable_hotkeys(self.setup_pending || prefs.controls.disable_global_shortcuts);
        }
        if mode == Startup::Desktop {
            self.open_history()?;
        }
        Ok(())
    }

    fn status(&self) -> Message {
        Message::StatusResponse(Status {
            ui_pid: self
                .ui
                .as_ref()
                .or(self.desktop.host.as_ref())
                .map(|ui| ui.child.id()),
            leases: self.ui.as_ref().map_or(0, |ui| ui.leases.count() as u32)
                + self.vision.leases()
                + self
                    .desktop
                    .host
                    .as_ref()
                    .map_or(0, |h| h.leases.count() as u32),
            ..self.stats
        })
    }

    fn stop_ui(&mut self, reason: Option<Message>) {
        let cancelled = reason.is_some();
        if let Some(ui) = self.ui.take() {
            if ui.reap(reason, self.config.pressure_eviction) {
                self.stats.clean_exits += 1;
            } else {
                self.stats.failed_exits += 1;
            }
        }
        if let Some(pending) = self.pending.take() {
            let code = if cancelled {
                ErrorCode::Cancelled
            } else {
                ErrorCode::UiDisconnected
            };
            pending.client.reply(Message::Error(code));
        }
    }

    fn wake(&mut self) -> io::Result<&mut Peer> {
        // Refresh the idle timer before materializing a new frame. A peer
        // can have closed its socket just before try_wait observes its exit.
        if let Some(ui) = &mut self.ui
            && (ui.child.try_wait()?.is_some() || ui.send(0, Message::Activate).is_err())
        {
            self.stop_ui(None);
        }
        if self.ui.is_none() {
            self.ui = Some(Peer::spawn(["ui", "--managed"])?);
        }
        Ok(self.ui.as_mut().unwrap())
    }

    fn next(&mut self) -> io::Result<Generation> {
        let generation = self
            .generation
            .next()
            .ok_or_else(|| io::Error::other("generation exhausted"))?;
        self.generation = generation;
        Ok(generation)
    }

    fn start_capture(&mut self) -> io::Result<Instant> {
        let generation = self.next()?;
        let events = self.events.clone();
        let config = self.config;
        let ui = self.wake()?;
        // Child startup overlaps direct materialization. Include allocation,
        // painting, any remaining negotiation, fd transfer, mmap and first
        // pixel checks in handoff latency. No cached or heap-staged frame.
        let start = Instant::now();
        let desc = probe::descriptor(generation);
        let snapshot = Snapshot::create(desc, |pixels| probe::paint(generation, pixels))?;
        ui.negotiate(config, events)?;
        ui.snapshot(snapshot)?;
        Ok(start)
    }

    fn reclaim_idle(&mut self) {
        // Only the desktop knows about all windows and unsaved edits. Never
        // reap it on a timer for an OS hint, even if a modal dialog is open.
        if let Some(host) = &self.desktop.host {
            let _ = host.send(0, Message::EvictWhenIdle);
        }
        if let Some(pending) = &mut self.pending {
            pending.evict_when_idle = true;
        } else {
            self.stop_ui(Some(Message::MemoryPressure));
        }
        self.reclaim_idle_vision();
        // Media jobs, delayed captures and enabled sync are active work.
    }

    fn stop_all(&mut self, reason: Message) {
        if reason == Message::Shutdown
            && let Some(board) = &mut self.clipboard
        {
            board.revoke();
        }
        if let Some((_, client)) = self.delayed.take() {
            client.reply(Message::Error(ErrorCode::Cancelled));
        }
        #[cfg(feature = "sync")]
        self.stop_sync();
        self.stop_media(Some(reason.clone()));
        self.stop_desktop(Some(reason.clone()));
        self.stop_vision(Some(reason.clone()));
        self.stop_ui(Some(reason));
    }

    // Menu, hotkeys and one-shot clients share the same desktop operations.
    fn desktop_request(&mut self, message: &Message) -> Message {
        match message {
            Message::HistoryAction(_) => self.history_request(message).unwrap_or_else(failure),
            Message::HistoryOpen => self.open_history().unwrap_or_else(failure),
            Message::CaptureRecall { offset } => self.recall(*offset).unwrap_or_else(failure),
            Message::QuickTranslateCapture
            | Message::CaptureSelectScroll
            | Message::CaptureSelectRecord => {
                self.select_region(message).unwrap_or_else(Message::Error)
            }
            Message::CaptureWithMode(mode) => {
                self.capture_live(*mode).unwrap_or_else(Message::Error)
            }
            Message::ShelfOpen
            | Message::FullScreenDrawOpen
            | Message::FullScreenDrawClose
            | Message::CollageOpen(_)
            | Message::SettingsOpen => self.open_view(message).unwrap_or_else(failure),
            _ => Message::Error(ErrorCode::InvalidRequest),
        }
    }

    fn request(&mut self, client: Client) -> bool {
        let message = &client.request.message;
        let shutdown = *message == Message::Shutdown;
        let response = match message {
            Message::StatusRequest => self.status(),
            Message::Ping => Message::Pong,
            Message::HotkeysRequest | Message::HotkeysUpdate(_) => {
                let reply = self.hotkey_request(message).unwrap_or_else(failure);
                if matches!(message, Message::HotkeysUpdate(_))
                    && matches!(reply, Message::HotkeysState(_))
                {
                    let _ = self.desktop.send(0, reply.clone());
                }
                reply
            }
            Message::UiPreferencesRequest => self.preferences().unwrap_or_else(failure),
            Message::UpdateUiPreferences(prefs) => match self.save_preferences(prefs) {
                Ok(reply) => {
                    if let Some(host) = &self.desktop.host {
                        let _ = host.send(0, reply.clone());
                    }
                    reply
                }
                Err(err) => failure(err),
            },
            Message::MemoryPressure | Message::Shutdown => {
                self.stop_all(message.clone());
                self.status()
            }
            Message::Activate if self.desktop.host.is_some() => {
                match self.desktop.send(0, Message::Activate) {
                    Ok(()) => self.status(),
                    Err(_) => {
                        self.stop_desktop(None);
                        Message::Error(ErrorCode::UiDisconnected)
                    }
                }
            }
            Message::Activate => {
                let config = self.config;
                let events = self.events.clone();
                match self.wake().and_then(|ui| ui.negotiate(config, events)) {
                    Ok(()) => self.status(),
                    Err(_) => {
                        self.stop_ui(None);
                        Message::Error(ErrorCode::UiDisconnected)
                    }
                }
            }
            Message::CaptureRequest if self.pending.is_some() => Message::Error(ErrorCode::Busy),
            Message::CaptureRequest => match self.start_capture() {
                Ok(start) => {
                    self.pending = Some(Pending {
                        client,
                        start,
                        request: self.generation.0,
                        evict_when_idle: false,
                    });
                    return true;
                }
                Err(err) => {
                    eprintln!("capture failed: {err}");
                    self.stop_ui(Some(Message::Shutdown));
                    Message::Error(ErrorCode::CaptureFailed)
                }
            },
            Message::OwnedImagePathRequest => self
                .clipboard()
                .and_then(Clipboard::path)
                .map(Message::OwnedImagePath)
                .unwrap_or_else(failure),
            Message::HistoryOrgRequest(_)
            | Message::SettingsRequest(_)
            | Message::ClipboardStatusRequest
            | Message::HistorySearch(_) => self.history_request(message).unwrap_or_else(failure),
            Message::PinWorkspaceRequest(request) => {
                self.workspace(request).unwrap_or_else(failure)
            }
            Message::ShelfAdd(_) | Message::ShelfRemove(_) | Message::ShelfClear => {
                self.shelf(message).unwrap_or_else(failure)
            }
            Message::CollageExport { .. }
            | Message::ExportBatchPngs { .. }
            | Message::ExportPdfRequest { .. }
            | Message::SplitImageRequest { .. } => studio::export(message).unwrap_or_else(failure),
            #[cfg(feature = "sync")]
            Message::SyncControlRequest(_) => {
                self.sync_cli(client);
                return true;
            }
            #[cfg(not(feature = "sync"))]
            Message::SyncControlRequest(_) => Message::Error(ErrorCode::Unsupported),
            Message::CaptureWithMode(ipc::CaptureMode::DelayedMs(ms)) => {
                if self.capture_disabled {
                    Message::Error(ErrorCode::Unsupported)
                } else if self.delayed.is_some() {
                    Message::Error(ErrorCode::Busy)
                } else {
                    self.delayed =
                        Some((Instant::now() + Duration::from_millis((*ms).into()), client));
                    return true;
                }
            }
            Message::ImportPng { path, action } => match self.import(path, action.clone()) {
                Ok(()) => {
                    self.await_import(client);
                    return true;
                }
                Err(e) => failure(e),
            },
            Message::PinOpen(dto) if dto.snapshot_desc.is_none() && dto.text_snippet.is_some() => {
                self.pin_input(dto.text_snippet.clone(), None)
                    .unwrap_or_else(failure)
            }
            Message::PinFile(path) => self.pin_input(None, Some(path)).unwrap_or_else(failure),
            Message::PinOpenFile(file) => self.pin_file(file).unwrap_or_else(failure),
            Message::PinClose(id) => self.close_pin(*id).unwrap_or_else(failure),
            Message::ExportApng { .. }
            | Message::ExportMedia { .. }
            | Message::RecordStart { .. }
            | Message::RecordStartOptions(_)
            | Message::ScrollCaptureStart(_)
            | Message::RecordStop { .. }
            | Message::ScrollCaptureStop
            | Message::RecordPause
            | Message::RecordResume
            | Message::RecordPreviewExport(_)
            | Message::RecordPreviewDiscard
            | Message::Cancel => {
                self.media_request(0, message.clone(), Some(client));
                return true;
            }
            Message::ScrollCaptureStatus { .. } => {
                self.scrolling
                    .clone()
                    .unwrap_or(Message::ScrollCaptureStatus {
                        frames: 0,
                        height: 0,
                        active: false,
                        output_path: None,
                    })
            }
            Message::RecordStatus { .. } => {
                self.recording.clone().unwrap_or(Message::RecordStatus {
                    frames: 0,
                    duration_ms: 0,
                    active: false,
                    output_path: None,
                })
            }
            Message::TranslationStatus
            | Message::TranslationConfig(_)
            | Message::TranslateWithProvider { .. }
            | Message::TranslateFirst { .. }
            | Message::TranslateRequest { .. }
            | Message::MathRequest { .. }
            | Message::MathSvgRequest(_) => {
                self.vision_text(
                    message.clone(),
                    Box::new(move |_, reply| client.reply(reply)),
                );
                return true;
            }
            Message::OcrFile(path) | Message::QrFile(path) => {
                let kind = if matches!(message, Message::QrFile(_)) {
                    ipc::VisionJobKind::Qr
                } else {
                    ipc::VisionJobKind::Full
                };
                self.analyze_file(
                    ipc::local_file::open_input(path.as_ref()),
                    kind,
                    Box::new(move |_, reply| client.reply(reply)),
                );
                return true;
            }
            Message::Clip => Message::Error(ErrorCode::Unsupported),
            Message::McpGrantRequest(cap) => self.grants.set(*cap, true),
            Message::McpRevokeRequest(cap) => self.grants.set(*cap, false),
            Message::McpCall(_) => {
                self.mcp_call(client);
                return true;
            }
            Message::McpGrant { .. } | Message::Mcp => Message::Error(ErrorCode::PermissionDenied),
            _ => self.desktop_request(message),
        };
        client.reply(response);
        !shutdown
    }

    fn acknowledge(&mut self, frame: Frame) -> io::Result<()> {
        let ui = self.ui.as_mut().unwrap();
        let Some(pending) = &self.pending else {
            return Err(io::Error::other("no active capture"));
        };
        if frame.session_id != ui.session || frame.request_id != pending.request {
            return Err(io::Error::other("unexpected reply id"));
        }
        let elapsed_ns = pending.start.elapsed().as_nanos() as u64;
        match frame.message {
            Message::SnapshotMapped(key) => {
                ui.leases.mapped(key)?;
                self.stats.mapped += 1;
                self.stats.last_handoff_ns = elapsed_ns;
            }
            Message::SnapshotReleased(key) => {
                ui.leases.release(key)?;
                self.stats.released += 1;
                self.stats.last_release_ns = elapsed_ns;
                let pending = self.pending.take().unwrap();
                if pending.evict_when_idle {
                    self.stop_ui(Some(Message::MemoryPressure));
                }
                pending.client.reply(self.status());
            }
            _ => return Err(io::Error::other("unexpected reply")),
        }
        Ok(())
    }

    fn serve(
        &mut self,
        receiver: mpsc::Receiver<Event>,
        controls: mpsc::Receiver<Message>,
    ) -> io::Result<()> {
        let mut refresh = Instant::now();
        let interval = Duration::from_secs(60);
        let mut maintenance = refresh + interval;
        loop {
            match controls.try_recv() {
                Ok(Message::Shutdown) => return Ok(()),
                Ok(message) => {
                    if let Message::Error(code) = self.desktop_request(&message) {
                        eprintln!("tray control failed: {code:?}");
                    }
                    continue;
                }
                Err(_) => {}
            }
            if let Some(board) = &mut self.clipboard
                && Instant::now() >= refresh
            {
                if let Err(e) = board.refresh() {
                    eprintln!("foreground projection: {e}");
                }
                refresh = Instant::now() + Duration::from_millis(100);
            }
            let now = Instant::now();
            if now >= maintenance {
                maintenance = now + interval;
                self.maintain()?;
            }
            if self.delayed.as_ref().is_some_and(|(due, _)| now >= *due) {
                let (_, client) = self.delayed.take().unwrap();
                client.reply(
                    self.capture_live(ipc::CaptureMode::Region)
                        .unwrap_or_else(Message::Error),
                );
                continue;
            }
            let timeout = self.pending.as_ref().map(|p| p.start + CAPTURE_TIMEOUT);
            if timeout.is_some_and(|t| now >= t) {
                self.stop_ui(None);
                continue;
            }
            let vision = self.vision.deadline();
            if vision.is_some_and(|t| now >= t) {
                self.stop_vision(Some(Message::Shutdown));
                continue;
            }
            let mapping = self.desktop.deadline();
            if mapping.is_some_and(|t| now >= t) {
                self.stop_desktop(Some(Message::Shutdown));
                continue;
            }
            let media_deadline = self.media.as_ref().and_then(|job| job.deadline);
            if media_deadline.is_some_and(|t| now >= t) {
                self.stop_media(None);
                continue;
            }
            let wake = [
                mapping,
                media_deadline,
                timeout,
                vision,
                self.delayed.as_ref().map(|(t, _)| *t),
                self.clipboard.as_ref().map(|_| refresh),
            ]
            .into_iter()
            .flatten()
            .fold(maintenance, Instant::min);
            let event = match receiver.recv_timeout(wake.saturating_duration_since(now)) {
                Ok(e) => e,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(e) => return Err(io::Error::other(e)),
            };
            let media = self.media.as_ref().map(|job| job.peer.session);
            let current = self.ui.as_ref().map(|ui| ui.session);
            match event {
                Event::Request(client) => {
                    if !self.request(client) {
                        return Ok(());
                    }
                }
                Event::Copied(seq, source, snapshot) => {
                    if self.clipboard.as_mut().is_some_and(|b| b.external(seq))
                        && let Err(e) =
                            self.record_copy(crisp_history::Origin::Clipboard, &source, &snapshot)
                    {
                        eprintln!("history: {e}");
                    }
                }
                Event::HistoryPruned => {
                    self.finish_maintenance()?;
                    self.changed();
                }
                Event::Foreground => refresh = Instant::now(),
                Event::TrayOpened => {
                    // Load persisted counts lazily, even before the first new copy.
                    if let Some(tray) = self.tray {
                        match self
                            .history()
                            .and_then(|db| db.count().map_err(io::Error::other))
                        {
                            Ok(history_count) => tray.update(crisp_platform::TrayMenuState {
                                capture_disabled: self.capture_disabled,
                                history_paused: self.paused,
                                history_count,
                            }),
                            Err(e) => eprintln!("tray history count: {e}"),
                        }
                    }
                }
                Event::TrayWake => {}
                Event::Tray(message) => {
                    if let Message::Error(code) = self.desktop_request(&message) {
                        eprintln!("tray action failed: {code:?}");
                    }
                }
                Event::Disconnected(session) if self.desktop.session() == Some(session) => {
                    self.stop_desktop(None)
                }
                Event::HistorySearch(frame, cancel)
                    if self.desktop.session() == Some(frame.session_id) =>
                {
                    if let Err(e) = self.desktop_search(&frame, cancel) {
                        eprintln!("interactive UI: {e}");
                        self.stop_desktop(Some(Message::Shutdown));
                    }
                }
                Event::Reply(session, frame) if self.desktop.session() == Some(session) => {
                    if let Err(e) = self.desktop_reply(frame) {
                        eprintln!("interactive UI: {e}");
                        self.stop_desktop(Some(Message::Shutdown));
                    }
                }
                #[cfg(feature = "sync")]
                Event::Remote(session, data) => {
                    if let Err(e) = self.sync_remote(session, *data) {
                        eprintln!("remote clipboard: {e}");
                    }
                }
                #[cfg(feature = "sync")]
                Event::Disconnected(session) if self.sync.session() == Some(session) => {
                    self.stop_sync()
                }
                #[cfg(feature = "sync")]
                Event::Reply(session, frame) if self.sync.session() == Some(session) => {
                    self.sync_reply(frame)
                }
                Event::Preview(session, frame, resume) if Some(session) == media => {
                    if let Err(e) = self.preview_frame(frame) {
                        eprintln!("preview handle: {e}");
                        self.stop_media(None);
                    } else {
                        let _ = resume.send(());
                    }
                }
                Event::Disconnected(session) if Some(session) == media => self.stop_media(None),
                Event::Reply(session, frame) if Some(session) == media => self.media_reply(frame),
                Event::Pressure => self.reclaim_idle(),
                Event::Disconnected(session) if self.vision.session() == Some(session) => {
                    self.stop_vision(None)
                }
                Event::Reply(session, frame) if self.vision.session() == Some(session) => {
                    if self.vision_reply(frame).is_err() {
                        self.stop_vision(Some(Message::Shutdown));
                    }
                }
                Event::Disconnected(session) if Some(session) == current => self.stop_ui(None),
                Event::Reply(session, frame) if Some(session) == current => {
                    if self.acknowledge(frame).is_err() {
                        self.stop_ui(Some(Message::Shutdown));
                    }
                }
                Event::ListenFailed(err) => return Err(err),
                // A previous child's reader may have queued EOF during eviction.
                _ => {}
            }
        }
    }
}

#[cfg(unix)]
fn tighten_default_data_dir(path: &std::path::Path) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    // Check ownership and tighten the same open directory. Never follow
    // a replacement symlink between validation and chmod.
    let Ok(dir) = ipc::local_file::open_directory(path) else {
        return;
    };
    let Ok(meta) = dir.metadata() else {
        return;
    };
    if meta.mode() & 0o7777 == 0o700 {
        return;
    }
    let Ok(uid) = tempfile::tempfile().and_then(|f| Ok(f.metadata()?.uid())) else {
        return;
    };
    if meta.uid() == uid
        && let Err(e) = dir.set_permissions(std::fs::Permissions::from_mode(0o700))
    {
        eprintln!("could not tighten default data directory permissions: {e}");
    }
}

#[cfg(not(unix))]
fn tighten_default_data_dir(_path: &std::path::Path) {}

/// Apply the same directory policy to exports and settings as to history.
fn private_dir(path: &std::path::Path) -> io::Result<()> {
    let mut dir = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.recursive(true).create(path)?;
    let directory = ipc::local_file::open_directory(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = directory.metadata()?;
        if meta.mode() & 0o7777 != 0o700 || meta.uid() != tempfile::tempfile()?.metadata()?.uid() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    drop(directory);
    Ok(())
}

pub(crate) fn data_dir() -> io::Result<PathBuf> {
    if let Some(dir) = env::var_os("CRISP_DATA_DIR") {
        return std::path::absolute(dir);
    }
    if let Some(dir) = env::var_os("CRISP_RUNTIME_DIR") {
        return Ok(std::path::absolute(dir)?.join("data"));
    }
    #[cfg(target_os = "macos")]
    let path =
        env::var_os("HOME").map(|v| PathBuf::from(v).join("Library/Application Support/Crisp"));
    #[cfg(windows)]
    let path = env::var_os("LOCALAPPDATA").map(|v| PathBuf::from(v).join("Crisp"));
    #[cfg(target_os = "linux")]
    let path = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|v| PathBuf::from(v).join(".local/share")))
        .map(|p| p.join("crisp"));
    path.ok_or_else(|| io::Error::other("set CRISP_DATA_DIR"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Startup {
    Agent,
    Desktop,
    Login,
}

pub fn run(listener: ControlListener, mut args: &[&str], mode: Startup) -> io::Result<()> {
    let mut vault = false;
    let mut with_tray = false;
    let mut with_hotkeys = false;
    let mut idle = None;
    let mut directory = None;
    let mut monitor = env::var("CRISP_NO_CLIPBOARD").as_deref() != Ok("1")
        && (env::var_os("CRISP_RUNTIME_DIR").is_none()
            || (cfg!(target_os = "macos")
                && env::var("CRISP_PASTEBOARD_NAME").is_ok_and(|v| !v.is_empty())));
    while !args.is_empty() {
        match args {
            ["--vault", rest @ ..] => {
                vault = true;
                args = rest
            }
            ["--tray", rest @ ..] => {
                with_tray = true;
                args = rest
            }
            ["--hotkeys", rest @ ..] => {
                with_hotkeys = true;
                args = rest
            }
            ["--no-clipboard", rest @ ..] => {
                monitor = false;
                args = rest
            }
            ["--data-dir", path, rest @ ..] => {
                directory = Some(std::path::absolute(path)?);
                args = rest
            }
            ["--warm-idle-ms", n, rest @ ..] => {
                idle = Some(*n);
                args = rest
            }
            _ => return Err(io::Error::other(crate::USAGE)),
        }
    }
    let custom_data = directory.is_some() || env::var_os("CRISP_DATA_DIR").is_some();
    let data = directory.map_or_else(data_dir, Ok)?;
    if !custom_data {
        tighten_default_data_dir(&data);
    }
    let db = if vault {
        let password = match (
            env::var("CRISP_VAULT_PASSPHRASE"),
            env::var_os("CRISP_VAULT_PASSPHRASE_FILE"),
        ) {
            (Ok(s), None) => s,
            (Err(env::VarError::NotPresent), Some(file)) => std::fs::read_to_string(file)?,
            _ => return Err(io::Error::other("set exactly one vault passphrase source")),
        };
        let password = password.trim_end_matches(['\r', '\n']);
        if password.is_empty() {
            return Err(io::Error::other("empty vault passphrase"));
        }
        Some(
            crisp_history::History::open_vault(data.join("vault"), password)
                .map_err(io::Error::other)?,
        )
    } else {
        None
    };
    let config = crate::config(idle)?;
    let (events, receiver) = mpsc::sync_channel(32);
    let menu = events.clone();
    let (controls, pending) = mpsc::channel();
    let serve = move |tray| {
        let clipboard = if monitor {
            match Clipboard::start(&data, events.clone()) {
                Ok(board) => Some(board),
                Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                    eprintln!("clipboard unavailable: {e}");
                    None
                }
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        let requests = events.clone();
        thread::Builder::new()
            .name("control".into())
            .spawn(move || accept_loop(listener, requests))?;
        let pressure = events.clone();
        let _monitor = crisp_platform::watch_pressure(move || {
            let _ = pressure.send(Event::Pressure);
        })
        .map_err(|err| eprintln!("native memory pressure unavailable: {err}"))
        .ok();
        let mut agent = Agent {
            db,
            vault,
            tray,
            clipboard,
            monitor_disabled: !monitor,
            ..Agent::new(config, events, data)
        };
        agent.start_desktop(mode, with_tray || with_hotkeys)?;
        let result = agent.serve(receiver, pending);
        agent.stop_all(Message::Shutdown);
        agent.finish_maintenance()?;
        result
    };
    if with_tray {
        tray::run(menu, controls, move |handle| serve(Some(handle)))
    } else {
        #[cfg(target_os = "macos")]
        if with_hotkeys {
            return crisp_platform::run_hotkey_loop(move || serve(None));
        }
        serve(None)
    }
}
