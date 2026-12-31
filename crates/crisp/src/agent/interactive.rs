//! Private UI traffic is distinct from the public, same-user command socket.
use super::{Agent, Client, Peer, clipboard::identity, failure};
use crate::image::Image;
use crisp_clipboard::{
    Bytes, ClipboardSnapshot, ForegroundAppIdentity, NativeRepresentation,
    Platform as ClipboardPlatform,
};
use crisp_core::{Availability, EventId, Generation, RectI32, SessionId, SizeU32};
use crisp_ipc::{
    self as ipc, CaptureCommitAction as Action, CaptureMode, ErrorCode, Frame, Message,
    OverlayCommitDto, OverlayResultDto, PinOpenDto, Snapshot, SnapshotDesc,
};
use crisp_platform::{CaptureError, Native, Platform};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    thread,
    time::Instant,
};

struct Overlay {
    id: u64,
    source: ForegroundAppIdentity,
    parent: Option<crisp_core::EventId>,
    displays: Vec<SnapshotDesc>,
    consumed: bool,
    importer: Option<Client>,
    import_reply: Option<Message>,
}

impl Overlay {
    fn finish_import(self, error: ErrorCode) {
        if let Some(client) = self.importer {
            // A completed export remains successful even if the UI disconnected
            // between receiving its result and acknowledging the close.
            client.reply(self.import_reply.unwrap_or(Message::Error(error)));
        }
    }
}

enum OverlayIntent {
    Select,
    Draw(u64),
    Import(Action),
    Recall(u16, Option<crisp_core::EventId>),
    QuickTranslate,
    ScrollSelect,
    RecordSelect,
}

#[derive(Default)]
struct PinSource {
    app: ForegroundAppIdentity,
    parent: Option<EventId>,
    busy: bool,
}

struct CommitSource {
    key: ipc::LeaseKey,
    app: ForegroundAppIdentity,
    parent: Option<EventId>,
    client: Option<Client>,
}

enum CommitOutput {
    Ocr(Snapshot, ClipboardSnapshot),
    Finished {
        recorded: io::Result<Option<EventId>>,
        pin: Option<Image>,
    },
}

#[derive(Default)]
pub(super) struct Desktop {
    pub host: Option<Peer>,
    overlay: Option<Overlay>,
    pub(super) pins: BTreeMap<u64, Option<crisp_history::SavedPin>>,
    // An editor or encoder may keep a pin's snapshot alive after its window
    // closes. Retire the provenance with the lease, independently of layout.
    pin_sources: BTreeMap<Generation, PinSource>,
    // File cards borrow a path for this session and have no history event.
    file_pins: BTreeSet<u64>,
    pii_scan: Option<u64>,
    awaiting_map: BTreeMap<crisp_core::Generation, Instant>,
}

impl Desktop {
    fn begin_commit(
        &mut self,
        id: u64,
        dto: &OverlayCommitDto,
        decoration: Option<ipc::SnapshotLayoutDto>,
    ) -> Option<CommitSource> {
        let overlay = self.overlay.as_mut().filter(|o| o.id == id && !o.consumed);
        let key = match decoration {
            Some(d) => ipc::LeaseKey {
                id: dto.display_id,
                generation: d.generation,
            },
            None => overlay
                .as_ref()?
                .displays
                .iter()
                .find(|d| d.id == dto.display_id)?
                .key(),
        };
        let desc = self.host.as_ref()?.leases.mapped_snapshot(key, id)?;
        if bounds(desc).intersection(dto.crop) != Some(dto.crop) {
            return None;
        }
        let (source, parent, client) = if let Some(pin) = self.pin_sources.get_mut(&key.generation)
        {
            if pin.busy || decoration.is_none() {
                return None;
            }
            pin.busy = true;
            (&pin.app, pin.parent, None)
        } else {
            let overlay = overlay.filter(|o| o.displays.contains(&desc))?;
            overlay.consumed = true;
            (&overlay.source, overlay.parent, overlay.importer.take())
        };
        Some(CommitSource {
            key,
            app: ForegroundAppIdentity {
                bundle_id: source.bundle_id.clone(),
                executable: source.executable.clone(),
                ..Default::default()
            },
            parent,
            client,
        })
    }

    fn commit_active(&self, session: SessionId, id: u64, key: ipc::LeaseKey) -> bool {
        let Some(host) = self.host.as_ref().filter(|h| h.session == session) else {
            return false;
        };
        let Some(desc) = host.leases.mapped_snapshot(key, id) else {
            return false;
        };
        self.pin_sources
            .get(&key.generation)
            .is_some_and(|p| p.busy)
            || self
                .overlay
                .as_ref()
                .is_some_and(|o| o.id == id && o.consumed && o.displays.contains(&desc))
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.awaiting_map.values().copied().min()
    }
    pub fn session(&self) -> Option<SessionId> {
        self.host.as_ref().map(|h| h.session)
    }
    pub(super) fn preview(&mut self, id: u64, snapshot: Snapshot) -> io::Result<()> {
        let generation = snapshot.desc().generation;
        self.host
            .as_mut()
            .ok_or(io::ErrorKind::NotConnected)?
            .snapshot_for(id, snapshot)?;
        self.awaiting_map
            .insert(generation, Instant::now() + super::CAPTURE_TIMEOUT);
        Ok(())
    }
    pub(super) fn send(&self, id: u64, message: Message) -> io::Result<()> {
        self.host
            .as_ref()
            .ok_or(io::ErrorKind::NotConnected)?
            .send(id, message)
    }
}

fn bounds(d: SnapshotDesc) -> RectI32 {
    RectI32 {
        origin: d.physical_origin,
        size: SizeU32 {
            width: d.width,
            height: d.height,
        },
    }
}

fn read_export(root: &Path, path: &Path) -> io::Result<Bytes> {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let parent = path.parent().ok_or_else(denied)?;
    if parent.parent() != Some(root)
        || path.extension().and_then(|s| s.to_str()) != Some("png")
        || !parent
            .file_name()
            .is_some_and(|s| s.to_string_lossy().starts_with("crisp-"))
    {
        return Err(denied());
    }
    let dir = parent.symlink_metadata()?;
    let link = path.symlink_metadata()?;
    if !dir.is_dir() || !link.is_file() {
        return Err(denied());
    }
    let file = ipc::local_file::open_input(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        if dir.mode() & 0o077 != 0
            || meta.mode() & 0o077 != 0
            || meta.nlink() != 1
            || meta.uid() != root.metadata()?.uid()
            || link.dev() != meta.dev()
            || link.ino() != meta.ino()
        {
            return Err(denied());
        }
    }
    crate::image::read(file)
}

fn png_clipboard(png: Bytes) -> ClipboardSnapshot {
    let (platform, format) = if cfg!(target_os = "macos") {
        (ClipboardPlatform::MacOs, "public.png")
    } else if cfg!(windows) {
        (ClipboardPlatform::Windows, "PNG")
    } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        (ClipboardPlatform::Wayland, "image/png")
    } else {
        (ClipboardPlatform::X11, "image/png")
    };
    ClipboardSnapshot {
        native: vec![NativeRepresentation::new(platform, 0, format, png)],
    }
}

impl Agent {
    pub fn changed(&self) {
        if let Some(host) = &self.desktop.host {
            let _ = host.send(0, Message::HistoryChanged);
        }
        if let Some(tray) = self.tray {
            tray.update(crisp_platform::TrayMenuState {
                capture_disabled: self.capture_disabled,
                history_paused: self.paused,
                history_count: self
                    .db
                    .as_ref()
                    .and_then(|db| db.count().ok())
                    .unwrap_or_default(),
            });
        }
    }

    pub fn stop_desktop(&mut self, reason: Option<Message>) {
        self.shortcut_recorder(false);
        let mut desktop = std::mem::take(&mut self.desktop);
        if let Some(session) = desktop.session() {
            self.media_disconnected(session);
        }
        if desktop.pii_scan.is_some() {
            self.stop_vision(Some(Message::Shutdown));
        }
        if let Some(overlay) = desktop.overlay.take() {
            overlay.finish_import(ErrorCode::UiDisconnected);
        }
        if let Some(host) = desktop.host {
            if host.reap(reason, self.config.pressure_eviction) {
                self.stats.clean_exits += 1
            } else {
                self.stats.failed_exits += 1
            }
        }
    }

    pub(super) fn interactive(&mut self) -> io::Result<&mut Peer> {
        if let Some(host) = &mut self.desktop.host
            && host.child.try_wait()?.is_some()
        {
            self.stop_desktop(None);
        }
        if self.desktop.host.is_none() {
            let mut host = Peer::spawn_with(
                ["ui", "--interactive"],
                Some(("CRISP_DATA_DIR", &self.data)),
            )?;
            let ready = host
                .negotiate(self.config, self.events.clone())
                .and_then(|()| {
                    match self.preferences() {
                        Ok(state) => host.send(0, state),
                        Err(e) => {
                            // Without a state push, the UI advertises session-only changes.
                            eprintln!("Cannot load UI preferences: {e}");
                            Ok(())
                        }
                    }
                });
            if let Err(e) = ready {
                host.reap(Some(Message::Shutdown), self.config.pressure_eviction);
                return Err(e);
            }
            self.desktop.host = Some(host);
        }
        Ok(self.desktop.host.as_mut().unwrap())
    }

    pub(super) fn open_history(&mut self) -> io::Result<Message> {
        // Reopening the application during setup must not bypass the user's choices.
        self.open_view(if self.setup_pending {
            &Message::WelcomeOpen
        } else {
            &Message::HistoryOpen
        })
    }

    pub fn pin_event(
        &mut self,
        text: Option<String>,
        image: Option<&Image>,
        event: Option<crisp_core::EventId>,
    ) -> io::Result<Message> {
        self.open_pin(text, image, event, None)
    }

    pub(super) fn open_pin(
        &mut self,
        text: Option<String>,
        image: Option<&Image>,
        event: Option<crisp_core::EventId>,
        restored: Option<crisp_history::SavedPin>,
    ) -> io::Result<Message> {
        self.open_pin_from(text, image, event, restored, PinSource::default())
    }

    fn open_pin_from(
        &mut self,
        text: Option<String>,
        image: Option<&Image>,
        event: Option<EventId>,
        restored: Option<crisp_history::SavedPin>,
        mut source: PinSource,
    ) -> io::Result<Message> {
        let id = self.next()?.0;
        let snapshot = image.map(|i| i.snapshot(self.next()?)).transpose()?;
        let pin = event.map(|event_id| crisp_history::SavedPin {
            event_id,
            title: "Crisp".into(),
            x: 0,
            y: 0,
            width: image.map_or(460, |i| i.size.width.clamp(460, 960)),
            height: image.map_or(240, |i| i.size.height.clamp(240, 720)),
            zoom: 1.,
            opacity: 1.,
            click_through: false,
            text_snippet: text.clone(),
        });
        let dto = PinOpenDto {
            pin_id: id,
            title: "Crisp".into(),
            text_snippet: text,
            snapshot_desc: snapshot.as_ref().map(Snapshot::desc),
            qr_payloads: vec![],
        };
        let peer = self.interactive()?;
        let message = match &restored {
            Some(p) => Message::PinRestore {
                pin: Box::new(dto),
                layout: ipc::PinLayoutDto {
                    bounds: RectI32 {
                        origin: crisp_core::PointI32 { x: p.x, y: p.y },
                        size: SizeU32 {
                            width: p.width,
                            height: p.height,
                        },
                    },
                    zoom: p.zoom,
                    opacity: p.opacity,
                    click_through: p.click_through,
                },
            },
            None => Message::PinOpen(dto),
        };
        peer.send(id, message)?;
        if let Some(image) = snapshot {
            let generation = image.desc().generation;
            if let Err(e) = peer.snapshot(image) {
                self.stop_desktop(Some(Message::Shutdown));
                return Err(e);
            }
            self.desktop
                .awaiting_map
                .insert(generation, Instant::now() + super::CAPTURE_TIMEOUT);
            source.parent = restored
                .as_ref()
                .map(|p| p.event_id)
                .or(event)
                .or(source.parent);
            self.desktop.pin_sources.insert(generation, source);
        }
        self.desktop.pins.insert(id, restored.or(pin));
        Ok(Message::PinOpened(id))
    }

    pub(super) fn pin_file(&mut self, file: &ipc::PinFileDto) -> io::Result<Message> {
        let file = ipc::PinFileDto::from_path(Path::new(&file.path))?;
        let id = self.next()?.0;
        self.interactive()?.send(id, Message::PinOpenFile(file))?;
        self.desktop.file_pins.insert(id);
        Ok(Message::PinOpened(id))
    }

    pub fn close_pin(&mut self, id: u64) -> io::Result<Message> {
        if !self.desktop.pins.contains_key(&id) && !self.desktop.file_pins.contains(&id) {
            return Err(io::ErrorKind::NotFound.into());
        }
        self.desktop.send(id, Message::PinClose(id))?;
        Ok(Message::Pong)
    }

    pub fn capture_live(&mut self, mode: CaptureMode) -> Result<Message, ErrorCode> {
        self.capture_for(mode, OverlayIntent::Select)
    }

    pub(super) fn select_region(&mut self, request: &Message) -> Result<Message, ErrorCode> {
        let intent = match request {
            Message::QuickTranslateCapture => OverlayIntent::QuickTranslate,
            _ if self.media.is_some() => return Err(ErrorCode::Busy),
            Message::CaptureSelectScroll => OverlayIntent::ScrollSelect,
            Message::CaptureSelectRecord if cfg!(feature = "media") => OverlayIntent::RecordSelect,
            _ => return Err(ErrorCode::Unsupported),
        };
        self.capture_for(CaptureMode::Region, intent)
    }

    fn capture_for(
        &mut self,
        mode: CaptureMode,
        intent: OverlayIntent,
    ) -> Result<Message, ErrorCode> {
        if self.capture_disabled
            && matches!(
                intent,
                OverlayIntent::Select | OverlayIntent::ScrollSelect | OverlayIntent::Draw(_)
            )
        {
            return Err(ErrorCode::Unsupported);
        }
        if self.desktop.overlay.is_some() {
            return Err(ErrorCode::Busy);
        }
        if mode == CaptureMode::Scroll {
            return Err(ErrorCode::Unsupported);
        }
        let source = identity(Native.frontmost().ok().flatten());
        let unavailable = |cap| match cap {
            Availability::NeedsPermission | Availability::NeedsUserGesture => {
                ErrorCode::PermissionDenied
            }
            _ => ErrorCode::CaptureFailed,
        };
        let access = Native.capabilities().screen_capture;
        if access != Availability::Available {
            return Err(unavailable(access));
        }
        if matches!(intent, OverlayIntent::QuickTranslate) && !cfg!(feature = "vision") {
            return Err(ErrorCode::Unsupported);
        }
        let mut displays = Native.displays().map_err(|_| ErrorCode::CaptureFailed)?;
        if mode == CaptureMode::FullMonitor {
            displays.retain(|d| d.is_primary);
        }
        let monitors = displays
            .iter()
            .map(|d| crisp_capture::Monitor {
                bounds: d.bounds,
                scale: d.scale,
                color_space: d.color_space,
            })
            .collect();
        let session = crisp_capture::CaptureSession::new(monitors, std::time::Duration::ZERO)
            .ok_or(ErrorCode::CaptureFailed)?;
        let mut jobs = Vec::new();
        for display in displays {
            jobs.push((display, self.next().map_err(|_| ErrorCode::CaptureFailed)?));
        }
        let (frames, windows) = thread::scope(|scope| {
            let acquire = scope.spawn(move || {
                jobs.into_iter()
                    .map(|(d, g)| Native.capture(&d, g))
                    .collect::<Result<Vec<_>, _>>()
            });
            self.interactive().map_err(|_| ErrorCode::UiDisconnected)?;
            let windows = Native
                .windows()
                .unwrap_or_else(|e| {
                    eprintln!("window detection unavailable: {e}");
                    vec![]
                })
                .into_iter()
                .filter(|w| w.is_on_screen && session.desktop().overlaps(w.bounds))
                .take(ipc::MAX_WINDOWS)
                .map(|w| ipc::WindowCandidateDto {
                    id: w.id,
                    bounds: w.bounds,
                    title: w
                        .title
                        .chars()
                        .take(ipc::MAX_WINDOW_TITLE_BYTES / 4)
                        .collect(),
                })
                .collect();
            let frames = acquire
                .join()
                .map_err(|_| ErrorCode::CaptureFailed)?
                .map_err(|e| match e {
                    CaptureError::Unavailable(a) => unavailable(a),
                    CaptureError::Acquisition(_) => ErrorCode::CaptureFailed,
                })?;
            Ok((frames, windows))
        })?;
        self.open_overlay(source, mode, windows, frames, intent)
            .map_err(|_| ErrorCode::UiDisconnected)?;
        Ok(self.status())
    }

    pub(super) fn recall(&mut self, offset: u16) -> io::Result<Message> {
        let event = self
            .history()?
            .capture_at(offset)
            .map_err(io::Error::other)?
            .ok_or(io::ErrorKind::NotFound)?;
        self.open_capture(event, offset)
    }

    fn recent_captures(&mut self) -> io::Result<Message> {
        let ids = self
            .history()?
            .capture_ids(0, ipc::RECENT_CAPTURES)
            .map_err(io::Error::other)?;
        let hits = self.hits(ids)?;
        Ok(Message::HistorySearchResults(
            ipc::HistorySearchResultsDto {
                total_events: hits.len() as u64,
                hits,
                next_cursor: None,
                paused: self.paused,
            },
        ))
    }

    fn reopen_capture(&mut self, event: crisp_core::EventId) -> io::Result<Message> {
        // An insertion or expiry can move every thumbnail before the click.
        // The ordinal is only an editor hint. Load the original ID or fail.
        let offset = self
            .history()?
            .capture_ids(0, 256)
            .map_err(io::Error::other)?
            .iter()
            .position(|id| *id == event)
            .ok_or(io::ErrorKind::NotFound)?;
        self.open_capture(event, offset as u16)
    }

    fn open_capture(&mut self, event: crisp_core::EventId, offset: u16) -> io::Result<Message> {
        if self.desktop.overlay.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let frame = self.history_image(event)?.snapshot(self.next()?)?;
        self.open_overlay(
            Default::default(),
            CaptureMode::FullMonitor,
            vec![],
            vec![frame],
            OverlayIntent::Recall(offset, Some(event)),
        )?;
        Ok(self.status())
    }

    pub(super) fn scroll_source(&self, id: u64) -> ForegroundAppIdentity {
        self.desktop
            .overlay
            .as_ref()
            .filter(|o| o.id == id)
            .map(|o| ForegroundAppIdentity {
                bundle_id: o.source.bundle_id.clone(),
                executable: o.source.executable.clone(),
                ..Default::default()
            })
            .unwrap_or_else(|| identity(Native.frontmost().ok().flatten()))
    }

    pub(super) fn stitched(
        &mut self,
        session: SessionId,
        path: &Path,
        source: ForegroundAppIdentity,
        edit: bool,
    ) -> io::Result<()> {
        let dir = self.data.join("captures");
        if path != dir.join(format!("scroll-{:016x}.png", session.0)) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        super::private_dir(&dir)?;
        let png = crate::image::read(ipc::local_file::open_input(path)?)?;
        let event = self
            .record_capture(&source, &png_clipboard(png.clone()), &[], None, false)
            .unwrap_or_else(|e| {
                eprintln!("scroll history: {e}");
                None
            });
        if edit {
            if self.desktop.overlay.is_some() {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let image = Image::decode(io::Cursor::new(png))?;
            let frame = image.snapshot(self.next()?)?;
            self.open_overlay(
                source,
                CaptureMode::FullMonitor,
                vec![],
                vec![frame],
                OverlayIntent::Recall(0, event),
            )?;
        }
        Ok(())
    }

    pub fn import(&mut self, path: &str, action: Action) -> io::Result<()> {
        if self.desktop.overlay.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let image = Image::open(path.as_ref())?;
        let frame = image.snapshot(self.next()?)?;
        self.open_overlay(
            Default::default(),
            CaptureMode::FullMonitor,
            vec![],
            vec![frame],
            OverlayIntent::Import(action),
        )
    }

    pub fn await_import(&mut self, client: Client) {
        self.desktop.overlay.as_mut().unwrap().importer = Some(client);
    }

    fn open_overlay(
        &mut self,
        source: ForegroundAppIdentity,
        mode: CaptureMode,
        windows: Vec<ipc::WindowCandidateDto>,
        frames: Vec<Snapshot>,
        intent: OverlayIntent,
    ) -> io::Result<()> {
        let id = match intent {
            OverlayIntent::Draw(id) => id,
            _ => self.next()?.0,
        };
        let parent = match intent {
            OverlayIntent::Recall(_, event) => event,
            _ => None,
        };
        let displays = frames.iter().map(Snapshot::desc).collect::<Vec<_>>();
        let display_count = frames.len().try_into().map_err(io::Error::other)?;
        let peer = self.interactive()?;
        let send = (|| {
            peer.send(
                id,
                Message::OverlayOpen {
                    mode,
                    display_count,
                    windows,
                },
            )?;
            match intent {
                OverlayIntent::Recall(offset, _) => {
                    peer.send(id, Message::CaptureRecall { offset })?
                }
                OverlayIntent::QuickTranslate => peer.send(id, Message::QuickTranslateCapture)?,
                OverlayIntent::ScrollSelect => peer.send(id, Message::CaptureSelectScroll)?,
                OverlayIntent::RecordSelect => peer.send(id, Message::CaptureSelectRecord)?,
                _ => {}
            }
            for frame in frames {
                peer.snapshot_for(id, frame)?;
            }
            if let OverlayIntent::Import(action) = intent {
                peer.send(id, Message::OverlayExport(action))?;
            }
            Ok(())
        })();
        if let Err(e) = send {
            self.stop_desktop(Some(Message::Shutdown));
            return Err(e);
        }
        for desc in &displays {
            self.desktop
                .awaiting_map
                .insert(desc.generation, Instant::now() + super::CAPTURE_TIMEOUT);
        }
        self.desktop.overlay = Some(Overlay {
            id,
            source,
            parent,
            displays,
            consumed: false,
            importer: None,
            import_reply: None,
        });
        Ok(())
    }

    fn finish_commit(
        &mut self,
        session: SessionId,
        id: u64,
        key: ipc::LeaseKey,
        client: Option<Client>,
        reply: Message,
        path: Option<String>,
    ) {
        if self.desktop.session() == Some(session) {
            let success = matches!(reply, Message::OverlayResult(_));
            if let Some(pin) = self.desktop.pin_sources.get_mut(&key.generation) {
                pin.busy = false;
            } else if client.is_none()
                && !success
                && let Some(overlay) = self.desktop.overlay.as_mut().filter(|o| o.id == id)
            {
                overlay.consumed = false;
            }
            if success
                && let Some(path) = path
                && let Err(e) = fs::remove_file(path)
                && e.kind() != io::ErrorKind::NotFound
            {
                eprintln!("export cleanup: {e}");
            }
            // A CLI caller may retry immediately after either result. Wait for
            // its temporary overlay to close before releasing the caller.
            if self.desktop.send(id, reply.clone()).is_ok()
                && client.is_some()
                && let Some(overlay) = self.desktop.overlay.as_mut().filter(|o| o.id == id)
            {
                overlay.importer = client;
                overlay.import_reply = Some(reply);
                return;
            }
        }
        if let Some(client) = client {
            client.reply(reply);
        }
    }

    fn commit(
        &mut self,
        session: SessionId,
        id: u64,
        dto: OverlayCommitDto,
        decoration: Option<ipc::SnapshotLayoutDto>,
    ) -> io::Result<()> {
        let Some(CommitSource {
            key,
            app: source,
            parent,
            client,
        }) = self.desktop.begin_commit(id, &dto, decoration)
        else {
            return self
                .desktop
                .send(id, Message::Error(ErrorCode::InvalidRequest));
        };
        let export = dto.sanitized_png_path;
        let copied = matches!(dto.action, Action::CopyImage | Action::CopyPath);
        let mut result = OverlayResultDto {
            event_id: None,
            saved_path: None,
            pasted_path: None,
            message: "ok".into(),
        };
        let output = (|| -> io::Result<_> {
            let root = self
                .desktop
                .host
                .as_ref()
                .and_then(|h| h.exports.as_ref())
                .ok_or(io::ErrorKind::PermissionDenied)?;
            let path = export.as_deref().ok_or(io::ErrorKind::InvalidInput)?;
            // The trusted source crop stays inside its original display. Only
            // the known preset layout may expand the flattened output canvas.
            let expected = match decoration {
                Some(d) if d.padded || d.aspect != crisp_core::AspectPreset::Auto => {
                    crisp_document::BeautifyPreset::canvas_size(dto.crop.size, d.padded, d.aspect)
                        .map_err(io::Error::other)?
                }
                _ => dto.crop.size,
            };
            let png = read_export(root.path(), Path::new(path))?;
            if !crisp_document::is_flat_png(&png, expected) {
                return Err(io::Error::other("expected a metadata-free export"));
            }
            let image = Image::decode(io::Cursor::new(&png))?;
            let clipboard = png_clipboard(png.clone());
            if dto.action == Action::RunOcr {
                return Ok(CommitOutput::Ocr(image.snapshot(self.next()?)?, clipboard));
            }
            // Decide whether the image can be retained or synced before
            // publishing it. An unavailable history cannot widen this policy.
            let record = self.prepare_capture(&source, &clipboard, parent, copied);
            let mut pin = None;
            match dto.action {
                Action::CopyImage | Action::CopyPath => {
                    result.pasted_path = self.image_clipboard()?.copy_image(
                        dto.display_id,
                        png.clone(),
                        &image,
                        dto.action == Action::CopyPath,
                    )?;
                    drop(image);
                }
                Action::SavePng(path) => {
                    // Do not retain a full decoded display while persisting the
                    // file and generating a thumbnail for history.
                    drop(image);
                    let output = if let Some(path) = path {
                        PathBuf::from(path)
                    } else {
                        super::private_dir(&self.data)?;
                        let dir = self.data.join("captures");
                        super::private_dir(&dir)?;
                        dir.join(format!("crisp-{:016x}.png", ipc::new_session()?.0))
                    };
                    let mut file = tempfile::NamedTempFile::new_in(
                        output.parent().ok_or(io::ErrorKind::InvalidInput)?,
                    )?;
                    file.write_all(&png)?;
                    file.persist_noclobber(&output).map_err(|e| e.error)?;
                    result.saved_path = Some(output.to_string_lossy().into_owned());
                }
                Action::Pin => pin = Some(image),
                Action::RunOcr => unreachable!(),
            }
            Ok(CommitOutput::Finished {
                recorded: record.and_then(|record| record.write(self, &[])),
                pin,
            })
        })();
        match output {
            Err(e) => {
                eprintln!("capture commit failed: {e}");
                self.finish_commit(session, id, key, client, failure(e), export);
            }
            Ok(CommitOutput::Ocr(snapshot, clipboard)) => {
                let persist = !self.paused;
                self.recognize(
                    snapshot,
                    ipc::VisionJobKind::Ocr,
                    vec![],
                    Box::new(move |agent, reply| {
                        // A late OCR result must not create history or new windows
                        // after its originating desktop or snapshot has gone.
                        if !agent.desktop.commit_active(session, id, key) {
                            // A forced native close can retire the overlay
                            // before its pending commit releases the lease.
                            if let Some(host) = &agent.desktop.host
                                && host.session == session
                                && host.leases.mapped_snapshot(key, id).is_some()
                            {
                                let _ = host.send(id, Message::Error(ErrorCode::Cancelled));
                            }
                            if let Some(client) = client {
                                client.reply(Message::Error(ErrorCode::Cancelled));
                            }
                            return;
                        }
                        let message = match reply {
                            Message::VisionResponse(dto) => {
                                let saved = if persist {
                                    agent.record_capture(
                                        &source, &clipboard, &dto.spans, parent, false,
                                    )
                                } else {
                                    Ok(None)
                                };
                                match saved {
                                    Ok(event) => {
                                        result.event_id = event;
                                        result.message = dto
                                            .spans
                                            .into_iter()
                                            .map(|span| span.text)
                                            .collect::<Vec<_>>()
                                            .join("\n");
                                        if client.is_none()
                                            && agent.desktop.session() == Some(session)
                                            && !result.message.is_empty()
                                        {
                                            let _ = agent.pin_event(
                                                Some(result.message.clone()),
                                                None,
                                                event,
                                            );
                                        }
                                        Message::OverlayResult(result)
                                    }
                                    Err(e) => {
                                        eprintln!("capture history record failed: {e}");
                                        failure(e)
                                    }
                                }
                            }
                            other => other,
                        };
                        agent.finish_commit(session, id, key, client, message, export);
                    }),
                );
            }
            Ok(CommitOutput::Finished { recorded, pin }) => {
                let message = match recorded {
                    Ok(event) => {
                        result.event_id = event;
                        if let Some(image) = pin {
                            let origin = PinSource {
                                app: source,
                                parent,
                                busy: false,
                            };
                            match self.open_pin_from(None, Some(&image), event, None, origin) {
                                Ok(Message::PinOpened(pin)) => {
                                    result.message = format!("pin_id={pin}")
                                }
                                Err(e) => {
                                    self.finish_commit(
                                        session,
                                        id,
                                        key,
                                        client,
                                        failure(e),
                                        export,
                                    );
                                    return Ok(());
                                }
                                _ => unreachable!(),
                            }
                        }
                        Message::OverlayResult(result)
                    }
                    Err(e) => {
                        eprintln!("capture history record failed: {e}");
                        if pin.is_some() {
                            failure(e)
                        } else {
                            // persist_noclobber or clipboard publication already
                            // succeeded. A retry would collide or copy twice.
                            result.message = OverlayResultDto::HISTORY_FAILED.into();
                            Message::OverlayResult(result)
                        }
                    }
                };
                self.finish_commit(session, id, key, client, message, export);
            }
        }
        Ok(())
    }

    pub fn desktop_reply(&mut self, frame: Frame) -> io::Result<()> {
        let session = frame.session_id;
        let id = frame.request_id;
        if self.desktop.session() != Some(session) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        match frame.message {
            Message::RecentCaptures => {
                let reply = self.recent_captures().unwrap_or_else(failure);
                self.desktop.send(id, reply)?;
            }
            Message::LauncherAction(_) | Message::ReopenCapture(_) => {
                let result = match frame.message {
                    Message::ReopenCapture(event) => {
                        self.reopen_capture(event).unwrap_or_else(failure)
                    }
                    Message::LauncherAction(action) => {
                        self.desktop_request(&super::hotkeys::command(action))
                    }
                    _ => unreachable!(),
                };
                self.desktop.send(
                    id,
                    match result {
                        Message::Error(_) => result,
                        _ => Message::Pong,
                    },
                )?;
            }
            Message::SnapshotMapped(key) | Message::SnapshotReleased(key) => {
                // An encoder can release its lease after OverlayClosed.
                let leases = &mut self.desktop.host.as_mut().unwrap().leases;
                if leases.request_id(key) != Some(id) {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                if matches!(frame.message, Message::SnapshotMapped(_)) {
                    leases.mapped(key)?;
                    self.desktop.awaiting_map.remove(&key.generation);
                    self.stats.mapped += 1;
                } else {
                    leases.release(key)?;
                    self.desktop.pin_sources.remove(&key.generation);
                    self.stats.released += 1;
                    self.preview_released(key)?;
                }
            }
            Message::ShortcutRecorder { active } => {
                self.shortcut_recorder(active);
                if !active && id != 0 {
                    let reply = self
                        .hotkey_request(&Message::HotkeysRequest)
                        .unwrap_or_else(failure);
                    self.desktop.send(id, reply)?;
                }
            }
            Message::HotkeysRequest | Message::HotkeysUpdate(_) => {
                // The UI submits Save from the paint pass and releases the
                // recorder on the next update. Probe OS ownership on Save.
                if matches!(frame.message, Message::HotkeysUpdate(_)) {
                    self.shortcut_recorder(false);
                }
                let reply = self.hotkey_request(&frame.message).unwrap_or_else(failure);
                self.desktop.send(id, reply)?;
            }
            Message::CaptureSelectScroll
            | Message::CaptureSelectRecord
            | Message::QuickTranslateCapture => {
                if let Err(code) = self.select_region(&frame.message) {
                    self.desktop.send(id, Message::Error(code))?;
                }
            }
            Message::UpdateUiPreferences(prefs) => {
                let reply = self.save_preferences(&prefs).unwrap_or_else(failure);
                self.desktop.send(id, reply)?;
            }
            Message::HistoryOrgRequest(ref request) => {
                // The history UI follows QueueNext with an explicit paste.
                let reply = self.organize(request, true).unwrap_or_else(failure);
                self.desktop.send(id, reply)?;
            }
            #[cfg(feature = "sync")]
            Message::SyncControlRequest(request) => self.sync_ui(session, id, request),
            #[cfg(not(feature = "sync"))]
            Message::SyncControlRequest(_) => self
                .desktop
                .send(id, Message::Error(ErrorCode::Unsupported))?,
            Message::ClipboardStatusRequest => {
                let reply = self.desktop_clipboard_status().unwrap_or_else(failure);
                self.desktop.send(id, reply)?;
            }
            Message::SettingsRequest(_) | Message::HistorySearch(_) | Message::HistoryAction(_) => {
                let mut reply = self.history_request(&frame.message).unwrap_or_else(failure);
                if let Message::HistoryAction(ipc::HistoryActionDto::Paste { event_id, .. }) =
                    frame.message
                    && self.desktop.queue_next.take() == Some(event_id)
                    && matches!(reply, Message::HistoryActionResult(_))
                    && let Err(e) = self
                        .history()
                        .and_then(|db| db.consume_next(event_id).map_err(io::Error::other))
                {
                    reply = failure(e);
                }
                self.desktop.send(id, reply)?;
            }
            Message::PinWorkspaceRequest(ref request) => {
                let reply = self.workspace(request).unwrap_or_else(failure);
                self.desktop.send(id, reply)?;
            }
            Message::ShelfOpen
            | Message::ShelfAdd(_)
            | Message::ShelfRemove(_)
            | Message::ShelfClear => {
                let reply = self.shelf(&frame.message).unwrap_or_else(failure);
                self.desktop.send(id, reply)?;
            }
            Message::RecordStart { .. }
            | Message::RecordStartOptions(_)
            | Message::ScrollCaptureStart(_)
            | Message::RecordStop { .. }
            | Message::ScrollCaptureStop
            | Message::RecordPause
            | Message::RecordResume
            | Message::RecordPreviewSeek(_)
            | Message::RecordPreviewExport(_)
            | Message::RecordPreviewDiscard
            | Message::Cancel => self.media_request(id, frame.message, None),
            Message::FullScreenDrawClose | Message::Pong => {}
            Message::CaptureWithMode(CaptureMode::FullMonitor) => {
                if let Err(code) =
                    self.capture_for(CaptureMode::FullMonitor, OverlayIntent::Draw(id))
                {
                    self.desktop.send(id, Message::Error(code))?;
                }
            }
            Message::CollageExport { .. }
            | Message::ExportPdfRequest { .. }
            | Message::SplitImageRequest { .. } => {
                self.desktop.send(
                    id,
                    super::studio::export(&frame.message).unwrap_or_else(failure),
                )?;
            }
            Message::Error(code) => {
                if let Some(overlay) = self.desktop.overlay.take_if(|o| o.id == id) {
                    overlay.finish_import(code);
                }
            }
            Message::OverlayCommit(dto) => self.commit(session, id, dto, None)?,
            Message::SnapshotCommit { commit, decoration } => {
                self.commit(session, id, commit, Some(decoration))?
            }
            Message::OverlayClosed => {
                let overlay = self
                    .desktop
                    .overlay
                    .take_if(|o| o.id == id)
                    .ok_or(io::ErrorKind::InvalidData)?;
                overlay.finish_import(ErrorCode::Cancelled);
            }
            Message::PinOpenFile(file) => {
                if let Err(e) = self.pin_file(&file) {
                    self.desktop.send(id, failure(e))?;
                }
            }
            Message::PinLayout(layout) => {
                if let Some(Some(pin)) = self.desktop.pins.get_mut(&id) {
                    pin.x = layout.bounds.origin.x;
                    pin.y = layout.bounds.origin.y;
                    pin.width = layout.bounds.size.width;
                    pin.height = layout.bounds.size.height;
                    pin.zoom = layout.zoom;
                    pin.opacity = layout.opacity;
                    pin.click_through = layout.click_through;
                }
            }
            Message::PinClose(pin) if pin == id => {
                self.desktop.pins.remove(&pin);
                self.desktop.file_pins.remove(&pin);
            }
            Message::TranslationStatus
            | Message::TranslationConfig(_)
            | Message::TranslationKey(_)
            | Message::TranslationModelsRequest(_)
            | Message::TranslateFirst { .. }
            | Message::TranslateWithProvider { .. }
            | Message::TranslateRequest { .. }
            | Message::MathRequest { .. }
            | Message::MathSvgRequest(_) => {
                if let Message::TranslateWithProvider { provider, .. } = &frame.message
                    && provider != "firefox"
                {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                self.vision_text(
                    frame.message,
                    Box::new(move |agent, reply| {
                        if agent.desktop.session() == Some(session) {
                            let _ = agent.desktop.send(id, reply);
                        }
                    }),
                );
            }
            Message::DetectPii { job_id, region } => {
                let key = self
                    .desktop
                    .overlay
                    .as_ref()
                    .filter(|o| o.id == id)
                    .and_then(|o| o.displays.iter().find(|d| d.generation.0 == job_id))
                    .ok_or(io::ErrorKind::InvalidData)?
                    .key();
                if self.desktop.pii_scan.is_some() {
                    return self.desktop.send(
                        id,
                        Message::VisionError {
                            job_id,
                            code: ErrorCode::Busy,
                        },
                    );
                }
                let generation = self.next()?;
                let snapshot = match self
                    .desktop
                    .host
                    .as_mut()
                    .unwrap()
                    .leases
                    .forward_region(key, generation, region)
                {
                    Ok(snapshot) => snapshot,
                    Err(_) => {
                        return self.desktop.send(
                            id,
                            Message::VisionError {
                                job_id,
                                code: ErrorCode::CaptureFailed,
                            },
                        );
                    }
                };
                self.desktop.pii_scan = Some(job_id);
                self.recognize(
                    snapshot,
                    ipc::VisionJobKind::PiiOnly,
                    vec![],
                    Box::new(move |agent, reply| {
                        if agent.desktop.session() != Some(session)
                            || agent.desktop.pii_scan != Some(job_id)
                        {
                            return;
                        }
                        agent.desktop.pii_scan = None;
                        let reply = match reply {
                            Message::VisionResponse(mut dto) => {
                                dto.job_id = job_id;
                                Message::VisionResponse(dto)
                            }
                            Message::Error(code) => Message::VisionError { job_id, code },
                            other => other,
                        };
                        let _ = agent.desktop.send(id, reply);
                    }),
                );
            }
            Message::VisionCancel(job_id) => {
                if self.desktop.pii_scan == Some(job_id)
                    && self.desktop.overlay.as_ref().is_some_and(|o| o.id == id)
                {
                    self.desktop.pii_scan = None;
                    self.stop_vision(Some(Message::Shutdown));
                }
            }
            Message::OverlayCancel | Message::HistoryClose | Message::HistorySearchCancel => {}
            _ => return Err(io::Error::other("unexpected interactive reply")),
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../tests/agent/capture.rs"]
mod capture_tests;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    #[test]
    fn export_read_rejects_foreign_paths_and_preserves_input_for_retry() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let child = tempfile::Builder::new()
            .prefix("crisp-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(root.path())?;
        let outside = root.path().join("foreign.png");
        fs::write(&outside, b"original")?;
        assert!(read_export(root.path(), &outside).is_err());
        let path = child.path().join("private.png");
        symlink(&outside, &path)?;
        assert!(read_export(root.path(), &path).is_err());
        assert_eq!(fs::read(&outside)?, b"original");
        fs::remove_file(&path)?;
        fs::write(&path, b"export")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        assert!(read_export(root.path(), &path).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        assert_eq!(read_export(root.path(), &path)?.as_ref(), b"export");
        assert_eq!(read_export(root.path(), &path)?.as_ref(), b"export");
        Ok(())
    }
}
