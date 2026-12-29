//! Event-driven CPUI host. SnapshotReady is followed by a native handle, not
//! another control header. Pause the reader until the UI thread receives it.
//! This also keeps Windows section views confined to their owning thread.
//!
//! Send OverlayOpen before its display_count snapshots when promoting the
//! managed child. Each mapping ack/release echoes its SnapshotReady request.
//! OverlayCommit and OverlayClosed echo OverlayOpen. The agent must consume
//! the private file before replying OverlayResult on that same request.
//! For PII detection the agent forwards the existing lease to vision and
//! echoes the snapshot request ID and generation (job ID) on the response.
//! A pin may borrow a live lease by exact descriptor. Pin OCR/QR updates use
//! VisionResponse with the PinOpen request and snapshot generation.
mod views;
use crate::{
    editor::{CaptureIntent, EditorOutcome, EditorOverlay, PreparedCommit},
    history_view::HistoryView,
    managed,
    overlay::Overlay,
    pin::{PinCommand, PinWindowState},
};
use cpui::{App, AppControl, Frame, Options, Rect, Ui, Waker, Window};
use crisp_core::SessionId;
use crisp_ipc::{
    self as ipc, CaptureMode, Channel, Frame as Control, Generations, Message, PinOpenDto,
    ReadOnlySnapshot, VisionJobKind, WindowCandidateDto,
};
use std::{
    cell::RefCell,
    io,
    rc::Rc,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};
pub use views::WindowActivity;

pub fn run_interactive_host() -> Result<(), cpui::Error> {
    let (channel, session, ttl) = managed::negotiate()?;
    run(channel, session, ttl, Generations::default(), None)
}

#[derive(Default, Debug)]
pub struct WarmIdle {
    since: Option<Instant>,
}

impl WarmIdle {
    /// Return the absolute deadline. Repaints and old timer wakes never extend it.
    pub fn deadline(
        &mut self,
        now: Instant,
        ttl: Duration,
        overlays: usize,
        pins: usize,
        history: bool,
    ) -> Option<Instant> {
        if overlays != 0 || pins != 0 || history {
            self.since = None;
            None
        } else {
            self.since.get_or_insert(now).checked_add(ttl)
        }
    }
}

struct Incoming {
    frame: Control,
    resume: Option<Sender<()>>,
}

fn listen(mut reader: Channel, waker: Waker) -> io::Result<Receiver<io::Result<Incoming>>> {
    let (tx, rx) = mpsc::sync_channel(16);
    thread::Builder::new()
        .name("crisp-ui-reader".into())
        .spawn(move || {
            loop {
                let frame = match Control::read(&mut reader) {
                    Ok(frame) => frame,
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        waker.wake();
                        break;
                    }
                };
                let barrier =
                    matches!(frame.message, Message::SnapshotReady(_)).then(mpsc::channel);
                let (resume, wait) = barrier.unzip();
                if tx.send(Ok(Incoming { frame, resume })).is_err() {
                    break;
                }
                waker.wake();
                if let Some(wait) = wait
                    && wait.recv().is_err()
                {
                    break;
                }
            }
        })?;
    Ok(rx)
}

struct Lease {
    request: u64,
    source: Overlay,
    claimed: bool,
}

struct Batch {
    request: u64,
    count: usize,
    mode: CaptureMode,
    windows: Vec<WindowCandidateDto>,
}

struct Panel<T> {
    tag: u32,
    request: u64,
    view: T,
}

impl<T> Panel<T> {
    fn window(&self) -> Window {
        Window::named(("crisp", self.tag))
    }
}

enum Destination {
    Agent,
    Import,
    Translate,
}

struct Encoding {
    request: u64,
    prepared: PreparedCommit,
    result: Receiver<io::Result<()>>,
    cancelled: bool,
    destination: Destination,
}

fn import_png(prepared: PreparedCommit) -> io::Result<()> {
    let action = prepared.dto.action;
    let path = prepared
        .dto
        .sanitized_png_path
        .ok_or_else(|| io::Error::other("missing sanitized PNG"))?;
    let message = Message::ImportPng {
        path,
        action: action.clone(),
    };
    // The private close and the client request can arrive in either order.
    for attempt in 0..4 {
        match crate::client::request(message.clone())? {
            Message::OverlayResult(result) => {
                if action == ipc::CaptureCommitAction::RunOcr && !result.message.is_empty() {
                    crate::client::request(Message::PinOpen(PinOpenDto {
                        pin_id: 1,
                        title: "OCR".into(),
                        snapshot_desc: None,
                        text_snippet: Some(result.message),
                        qr_payloads: vec![],
                    }))?;
                }
                return Ok(());
            }
            Message::Error(ipc::ErrorCode::Busy) if attempt < 3 => {
                thread::sleep(Duration::from_millis(25))
            }
            Message::Error(code) => {
                return Err(io::Error::other(format!(
                    "agent rejected import ({code:?})"
                )));
            }
            _ => return Err(io::Error::other("unexpected import response")),
        }
    }
    unreachable!()
}

struct Host {
    channel: Channel,
    session: SessionId,
    generations: Generations,
    reader: Option<Receiver<io::Result<Incoming>>>,
    initial: Option<Control>,
    error: Rc<RefCell<Option<io::Error>>>,
    next_tag: u32,
    batch: Option<Batch>,
    intent: Option<(u64, CaptureIntent)>,
    leases: Vec<Lease>,
    editors: Vec<Panel<EditorOverlay>>,
    pins: Vec<Panel<PinWindowState>>,
    editing_pin: bool,
    pending_pins: Vec<(u64, PinOpenDto, Option<ipc::PinLayoutDto>)>,
    history: Option<Panel<HistoryView>>,
    views: views::Views,
    preferences: ipc::UiPreferencesDto,
    preferences_supported: bool,
    open_view: Option<(u64, Message)>,
    encoding: Option<Encoding>,
    imports: Vec<Receiver<io::Result<()>>>,
    exports: Vec<(u64, PreparedCommit)>,
    vision: Option<(u64, u64)>,
    ttl: Duration,
    idle: WarmIdle,
    timer: Option<Sender<()>>,
}

impl Host {
    fn send(&self, request_id: u64, message: Message) -> io::Result<()> {
        Control {
            request_id,
            session_id: self.session,
            message,
        }
        .write(&self.channel)
    }

    fn open<T>(
        &mut self,
        app: &mut AppControl<'_>,
        request: u64,
        view: T,
        options: Options,
    ) -> Panel<T> {
        self.next_tag = self.next_tag.wrapping_add(1);
        let panel = Panel {
            tag: self.next_tag,
            request,
            view,
        };
        app.open_window(panel.window(), options);
        panel
    }

    fn receive(&mut self, app: &mut AppControl<'_>, frame: Control) -> io::Result<()> {
        if frame.session_id != self.session {
            return Err(io::Error::other("wrong UI session"));
        }
        if self.views.view_reply(&frame) {
            return Ok(());
        }
        let request = frame.request_id;
        match frame.message {
            Message::SnapshotReady(desc) => {
                self.generations.accept(&desc)?;
                if self.leases.iter().any(|l| l.source.desc().id == desc.id) {
                    return Err(io::Error::other("duplicate live display lease"));
                }
                let image = ReadOnlySnapshot::receive(&self.channel, &desc)?;
                let source = Overlay::new(desc, image)?;
                self.leases.push(Lease {
                    request,
                    source,
                    claimed: false,
                });
                self.send(request, Message::SnapshotMapped(desc.key()))?;
                self.open_ready(app)?;
            }
            Message::QuickTranslateCapture => {
                self.capture_intent(request, CaptureIntent::QuickTranslate)?
            }
            Message::CaptureRecall { offset } => {
                self.capture_intent(request, CaptureIntent::Recall { offset })?;
            }
            Message::OverlayOpen {
                display_count,
                mode,
                windows,
            } => {
                if self.batch.is_some()
                    || !self.editors.is_empty()
                    || self.encoding.is_some()
                    || self.exports.iter().any(|(id, _)| *id == request)
                {
                    return self.send(request, Message::Error(ipc::ErrorCode::Busy));
                }
                self.batch = Some(Batch {
                    request,
                    count: display_count.into(),
                    mode,
                    windows,
                });
                self.open_ready(app)?;
            }
            Message::OverlayExport(action) => {
                let [editor] = self.editors.as_mut_slice() else {
                    return Err(io::Error::other("expected one import"));
                };
                if editor.request != request {
                    return Err(io::Error::other("mismatched import"));
                }
                editor.view.commit_import(action);
                app.waker().wake();
            }
            Message::OverlayCancel | Message::Cancel => self.close_overlay(app, false)?,
            Message::OverlayResult(_) => self.exports.retain(|(id, _)| *id != request),
            Message::PinOpenFile(file) => self.open_file_pin(app, request, file)?,
            Message::PinOpen(pin) => self.queue_pin(app, request, pin, None)?,
            Message::PinRestore { pin, layout } => {
                self.queue_pin(app, request, *pin, Some(layout))?
            }
            Message::PinClose(id) => {
                self.pending_pins.retain(|(_, p, _)| p.pin_id != id);
                if let Some(pin) = self.pins.iter().find(|pin| pin.view.id() == id) {
                    app.close_window(pin.window());
                }
            }
            Message::TranslationError(error) => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.request == request) {
                    pin.view.notice = error;
                }
            }
            Message::TranslateResponse { blocks, .. } => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.request == request) {
                    pin.view.set_translation(blocks);
                }
            }
            Message::PinWorkspaceResponse(response) => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.request == request) {
                    pin.view.workspace_response(response);
                }
            }
            Message::Error(code) if self.pins.iter().any(|p| p.request == request) => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.request == request) {
                    pin.view.notice = format!("Pin request failed ({code:?})");
                }
            }
            Message::UiPreferencesState(prefs) => {
                self.preferences_supported = true;
                self.apply_preferences(prefs);
            }
            Message::SettingsOpen
            | Message::RecordStatus { .. }
            | Message::ScrollCaptureStatus { .. }
            | Message::FullScreenDrawClose
            | Message::CollageOpen(_)
            | Message::FullScreenDrawOpen
            | Message::ShelfOpen
            | Message::ShelfState(_)
            | Message::SettingsResponse(_)
            | Message::SyncControlResponse(_) => {
                self.view_message(app, request, frame.message)?;
            }
            Message::HistoryOpen => {
                if let Some(history) = &self.history {
                    app.focus_window(history.window());
                } else {
                    let mut view = HistoryView::new(&self.channel, self.session)?;
                    view.set_card_layout(self.preferences.history_card_layout);
                    self.history = Some(self.open(app, request, view, HistoryView::options()));
                }
            }
            Message::HistoryClose => {
                if let Some(h) = &self.history {
                    app.close_window(h.window());
                }
            }
            Message::VisionResponse(response) => {
                if self.vision == Some((request, response.job_id)) {
                    self.vision = None;
                    if let Some(editor) = self
                        .editors
                        .iter_mut()
                        .find(|p| p.view.descriptor().generation.0 == response.job_id)
                    {
                        editor
                            .view
                            .auto_redact(&response.pii_boxes)
                            .map_err(io::Error::other)?;
                        editor.view.notice = format!(
                            "{} PII boxes added. Review before copying.",
                            response.pii_boxes.len()
                        );
                    }
                } else {
                    for pin in &mut self.pins {
                        if pin.request == request
                            && pin
                                .view
                                .descriptor()
                                .is_some_and(|d| d.generation.0 == response.job_id)
                        {
                            pin.view.set_highlights(response.spans);
                            if !response.qrs.is_empty() {
                                pin.view.set_qrs(response.qrs);
                            }
                            break;
                        }
                    }
                }
            }
            Message::VisionError { job_id, code } => {
                if self.vision == Some((request, job_id)) {
                    self.vision_failed(code);
                }
            }
            Message::Error(code) if self.vision.is_some_and(|(id, _)| id == request) => {
                self.vision_failed(code)
            }
            Message::Error(_) if self.exports.iter().any(|(id, _)| *id == request) => {
                self.exports.retain(|(id, _)| *id != request);
            }
            Message::HistoryOrgResponse(_)
            | Message::HistorySearchResults(_)
            | Message::HistoryActionResult(_)
            | Message::ClipboardStatusResponse(_)
            | Message::HistoryChanged
            | Message::Error(_) => {
                if let Some(h) = &mut self.history {
                    h.view.handle(frame)?;
                }
            }
            Message::Activate => {
                if let Some(p) = &mut self.views.draw {
                    p.view.set_click_through(false);
                }
                for pin in &mut self.pins {
                    pin.view.set_click_through(false);
                }
            }
            Message::Ping => self.send(request, Message::Pong)?,
            _ => return Err(io::Error::other("unexpected interactive message")),
        }
        Ok(())
    }

    // An intent may precede OverlayOpen or arrive just after the lease. The
    // history lookup and the choice of pixels stay with the agent.
    fn capture_intent(&mut self, request: u64, intent: CaptureIntent) -> io::Result<()> {
        if self.editing_pin
            || self.encoding.is_some()
            || self.vision.is_some()
            || self.batch.as_ref().is_some_and(|b| b.request != request)
            || self.editors.iter().any(|e| e.request != request)
        {
            return self.send(request, Message::Error(ipc::ErrorCode::Busy));
        }
        if self.editors.is_empty() {
            self.intent = Some((request, intent));
        } else {
            for editor in &mut self.editors {
                editor.view.set_capture_intent(intent);
            }
        }
        Ok(())
    }

    fn vision_failed(&mut self, code: ipc::ErrorCode) {
        self.vision = None;
        for editor in &mut self.editors {
            editor.view.notice =
                format!("PII detection failed ({code:?}). Review and redact manually.");
        }
    }

    fn has_pin(&self, id: u64) -> bool {
        self.pins.iter().any(|p| p.view.id() == id)
            || self.pending_pins.iter().any(|(_, pin, _)| pin.pin_id == id)
    }

    fn open_file_pin(
        &mut self,
        app: &mut AppControl<'_>,
        request: u64,
        file: ipc::PinFileDto,
    ) -> io::Result<()> {
        if self.has_pin(request) {
            return self.send(request, Message::Error(ipc::ErrorCode::Busy));
        }
        let view = PinWindowState::from_file(request, file)?;
        let options = view.options();
        let panel = self.open(app, request, view, options);
        self.pins.push(panel);
        Ok(())
    }

    fn queue_pin(
        &mut self,
        app: &mut AppControl<'_>,
        request: u64,
        dto: PinOpenDto,
        layout: Option<ipc::PinLayoutDto>,
    ) -> io::Result<()> {
        if self.has_pin(dto.pin_id) {
            return self.send(request, Message::Error(ipc::ErrorCode::Busy));
        }
        self.pending_pins.push((request, dto, layout));
        self.open_ready(app)
    }

    fn open_ready(&mut self, app: &mut AppControl<'_>) -> io::Result<()> {
        for (request, dto, layout) in std::mem::take(&mut self.pending_pins) {
            let source = if let Some(d) = dto.snapshot_desc {
                let Some(lease) = self.leases.iter_mut().find(|l| l.source.desc() == d) else {
                    self.pending_pins.push((request, dto, layout));
                    continue;
                };
                lease.claimed = true;
                Some(lease.source.clone())
            } else {
                None
            };
            let mut view = PinWindowState::from_overlay(dto, source)?;
            let options = match layout {
                Some(layout) => view.restore_options(layout),
                None => view.options(),
            };
            let panel = self.open(app, request, view, options);
            self.pins.push(panel);
        }
        let Some(batch) = &self.batch else {
            return Ok(());
        };
        if self.leases.iter().filter(|l| !l.claimed).count() < batch.count {
            return Ok(());
        }
        // Freeze all monitors before making any of the panels visible.
        let batch = self.batch.take().unwrap();
        let intent = self
            .intent
            .take()
            .filter(|(id, _)| *id == batch.request)
            .map(|(_, intent)| intent)
            .unwrap_or_default();
        let mut scenes = Vec::with_capacity(batch.count);
        for lease in self
            .leases
            .iter_mut()
            .filter(|l| !l.claimed)
            .take(batch.count)
        {
            lease.claimed = true;
            let mut scene =
                EditorOverlay::from_overlay(lease.source.clone(), batch.windows.clone())?;
            scene.apply_preferences(&self.preferences);
            scene.set_capture_intent(intent);
            if intent == CaptureIntent::Standard
                && matches!(
                    batch.mode,
                    CaptureMode::FullMonitor | CaptureMode::AllMonitors
                )
            {
                scene.select_monitor();
            }
            // A snapshot requested by the draw window must echo its request ID.
            // Never auto-copy an unrelated capture, even on the same display.
            if intent == CaptureIntent::Standard
                && batch.mode == CaptureMode::FullMonitor
                && batch.count == 1
                && let Some(p) = &mut self.views.draw
                && p.request == batch.request
                && p.view.snapshot_pending
            {
                p.view.snapshot_pending = false;
                scene.commit_import(ipc::CaptureCommitAction::CopyImage);
                app.waker().wake();
            }
            scenes.push(scene);
        }
        for scene in scenes {
            let options = scene.options();
            let panel = self.open(app, batch.request, scene, options);
            self.editors.push(panel);
        }
        Ok(())
    }

    fn release_unused(&mut self) -> io::Result<()> {
        for index in (0..self.leases.len()).rev() {
            let lease = &self.leases[index];
            let d = lease.source.desc();
            if !lease.claimed
                || self
                    .encoding
                    .as_ref()
                    .is_some_and(|job| job.prepared.dto.display_id == d.id)
                || self.editors.iter().any(|p| p.view.descriptor() == d)
                || self.pins.iter().any(|p| p.view.descriptor() == Some(d))
            {
                continue;
            }
            let request = lease.request;
            drop(self.leases.remove(index));
            self.send(request, Message::SnapshotReleased(d.key()))?;
        }
        Ok(())
    }

    fn close_overlay(&mut self, app: &mut AppControl<'_>, cancel: bool) -> io::Result<()> {
        self.intent = None;
        let request = if let Some(batch) = self.batch.take() {
            for l in &mut self.leases {
                l.claimed = true;
            }
            batch.request
        } else if let Some(editor) = self.editors.first() {
            editor.request
        } else {
            return Ok(());
        };
        if let Some(encoding) = &mut self.encoding {
            encoding.cancelled = true;
        }
        if let Some((id, job)) = self.vision.take() {
            self.send(id, Message::VisionCancel(job))?;
        }
        if cancel && !self.editing_pin {
            self.send(request, Message::OverlayCancel)?;
        }
        for editor in self.editors.drain(..) {
            app.close_window(editor.window());
        }
        self.release_unused()?;
        if std::mem::take(&mut self.editing_pin) {
            return Ok(());
        }
        self.send(request, Message::OverlayClosed)
    }

    fn outcomes(&mut self, app: &mut AppControl<'_>) -> io::Result<()> {
        if self
            .editors
            .iter()
            .any(|p| !app.windows().contains(&p.window()))
        {
            self.close_overlay(app, true)?;
        }
        for i in (0..self.pins.len()).rev() {
            if !app.windows().contains(&self.pins[i].window()) {
                let mut pin = self.pins.remove(i);
                if let Some(message) = pin.view.close() {
                    self.send(pin.request, message)?;
                }
            }
        }
        self.release_unused()?;
        if let Some(h) = &self.history
            && (!app.windows().contains(&h.window()) || h.view.closed())
        {
            let mut history = self.history.take().unwrap();
            history.view.close()?;
            app.close_window(history.window());
            self.send(history.request, Message::HistoryClose)?;
        }
        // Flush every window before a workspace save from any one pin.
        for i in 0..self.pins.len() {
            if let Some(layout) = self.pins[i].view.take_layout() {
                self.send(self.pins[i].request, Message::PinLayout(layout))?;
            }
        }
        for i in 0..self.pins.len() {
            let request = self.pins[i].request;
            match self.pins[i].view.take_command() {
                Some(PinCommand::Send(message)) => {
                    if let Err(e) = self.send(request, message) {
                        self.pins[i].view.notice = e.to_string();
                    }
                }
                Some(PinCommand::Reannotate) => {
                    if !self.editors.is_empty() || self.batch.is_some() || self.encoding.is_some() {
                        self.pins[i].view.notice = "Finish the current edit first".into();
                        continue;
                    }
                    let mut editor = self.pins[i].view.editor()?;
                    editor.apply_preferences(&self.preferences);
                    let mut options = editor.options();
                    options = options.centered();
                    let panel = self.open(app, request, editor, options);
                    self.editing_pin = true;
                    self.editors.push(panel);
                }
                None => {}
            }
        }
        for i in 0..self.editors.len() {
            let Some(outcome) = self.editors[i].view.take_outcome() else {
                continue;
            };
            let request = self.editors[i].request;
            match outcome {
                EditorOutcome::Cancel => return self.close_overlay(app, true),
                _ if self.vision.is_some() => {
                    self.editors[i].view.notice = "Waiting for PII detection…".into()
                }
                EditorOutcome::AutoRedactPii if self.editing_pin => {
                    self.editors[i].view.notice =
                        "Use Redact to mask sensitive text on a pin".into();
                }
                EditorOutcome::AutoRedactPii => {
                    let desc = self.editors[i].view.descriptor();
                    let lease = self
                        .leases
                        .iter()
                        .find(|l| l.source.desc() == desc)
                        .unwrap();
                    // Reuse the snapshot request and generation so the agent
                    // can route the job to the worker without re-sending pixels.
                    let job_id = desc.generation.0;
                    self.vision = Some((lease.request, job_id));
                    self.send(
                        lease.request,
                        Message::VisionRequest {
                            job_id,
                            kind: VisionJobKind::OcrAndPii,
                            languages: vec![],
                        },
                    )?;
                    self.editors[i].view.notice = "Scanning for PII…".into();
                }
                _ if self.encoding.is_some() => {}
                EditorOutcome::Commit(_) | EditorOutcome::QuickTranslate => {
                    let (action, destination) = if let EditorOutcome::Commit(action) = outcome {
                        let import =
                            self.editing_pin || self.editors[i].view.beautify.preset.is_some();
                        (
                            action,
                            if import {
                                Destination::Import
                            } else {
                                Destination::Agent
                            },
                        )
                    } else {
                        (ipc::CaptureCommitAction::RunOcr, Destination::Translate)
                    };
                    match self.editors[i].view.prepare_export(action) {
                        Ok((prepared, write)) => {
                            let (tx, result) = mpsc::channel();
                            let waker = app.waker();
                            thread::Builder::new()
                                .name("crisp-ui-export".into())
                                .spawn(move || {
                                    let _ = tx.send(write());
                                    waker.wake();
                                })?;
                            self.encoding = Some(Encoding {
                                request,
                                prepared,
                                result,
                                cancelled: false,
                                destination,
                            });
                            for editor in &mut self.editors {
                                editor.view.exporting = true;
                                editor.view.notice = "Preparing PNG…".into();
                            }
                        }
                        Err(e) => self.editors[i].view.notice = format!("Export failed ({e})"),
                    }
                }
            }
        }
        Ok(())
    }

    fn finish_export(&mut self, app: &mut AppControl<'_>) -> io::Result<()> {
        let Some(job) = self.encoding.as_ref() else {
            return Ok(());
        };
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return Ok(()),
            Err(mpsc::TryRecvError::Disconnected) => Err(io::Error::other("encoder disconnected")),
        };
        let job = self.encoding.take().unwrap();
        if job.cancelled {
            return self.release_unused();
        }
        if let Err(e) = result {
            for editor in &mut self.editors {
                editor.view.exporting = false;
                editor.view.notice = format!("Export failed ({e})");
            }
            return Ok(());
        }
        if matches!(job.destination, Destination::Translate) {
            // Never commit or import a quick translation. The private crop
            // lives only until the OCR response or cancellation of this view.
            for editor in &mut self.editors {
                editor.view.exporting = false;
                editor.view.notice.clear();
            }
            if let Some(editor) = self.editors.iter_mut().find(|e| {
                e.request == job.request && e.view.descriptor().id == job.prepared.dto.display_id
            }) && let Err(e) = editor.view.start_translation(job.prepared, app.waker())
            {
                editor.view.notice = e.to_string();
            }
            return Ok(());
        }
        // The agent checks both the original display bounds and the PNG
        // dimensions against crop. Give a resized canvas its own lease through
        // the existing PNG import flow. Never widen or forge the source crop.
        if matches!(job.destination, Destination::Import) {
            self.close_overlay(app, false)?;
            let (tx, rx) = mpsc::channel();
            let waker = app.waker();
            thread::Builder::new()
                .name("crisp-ui-import".into())
                .spawn(move || {
                    let _ = tx.send(import_png(job.prepared));
                    waker.wake();
                })?;
            self.imports.push(rx);
            return Ok(());
        }
        self.send(
            job.request,
            Message::OverlayCommit(job.prepared.dto.clone()),
        )?;
        self.exports.push((job.request, job.prepared));
        self.close_overlay(app, false)
    }

    fn update_host(&mut self, app: &mut AppControl<'_>) -> io::Result<()> {
        self.outcomes(app)?;
        self.view_outcomes(app)?;
        if self.reader.is_none() {
            self.reader = Some(listen(ipc::reply_reader(&self.channel)?, app.waker())?);
            if let Some(frame) = self.initial.take() {
                self.receive(app, frame)?;
            }
        }
        while let Ok(incoming) = self.reader.as_ref().unwrap().try_recv() {
            let Incoming { frame, resume } = incoming?;
            if frame.session_id == self.session
                && matches!(frame.message, Message::MemoryPressure | Message::Shutdown)
            {
                app.quit();
                return Ok(());
            }
            self.receive(app, frame)?;
            if let Some(resume) = resume {
                let _ = resume.send(());
            }
        }
        self.imports.retain(|rx| match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => true,
            result => {
                if !matches!(result, Ok(Ok(()))) {
                    eprintln!("Crisp PNG import failed: {result:?}");
                }
                false
            }
        });
        self.finish_export(app)?;
        let now = Instant::now();
        let windows = self.activity();
        let deadline = self.idle.deadline_for(now, self.ttl, windows);
        match deadline {
            None => {
                self.timer = None;
            }
            Some(deadline) if now >= deadline => app.quit(),
            Some(deadline) if self.timer.is_none() => {
                let waker = app.waker();
                let (cancel, timer) = mpsc::channel();
                thread::Builder::new()
                    .name("crisp-ui-idle".into())
                    .spawn(move || {
                        if matches!(
                            timer.recv_timeout(deadline.saturating_duration_since(Instant::now())),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        ) {
                            waker.wake();
                        }
                    })?;
                self.timer = Some(cancel);
            }
            _ => {}
        }
        Ok(())
    }
}

impl App for Host {
    fn update(&mut self, app: &mut AppControl<'_>) {
        if let Err(e) = self.update_host(app) {
            self.error.replace(Some(e));
            app.quit();
        }
    }
    fn ui(&mut self, ui: &mut Ui<'_>) {
        crate::theme::apply_theme(ui, self.preferences.theme);
        crate::i18n::apply_language(ui, self.preferences.language);
        let window = ui.window();
        let mut outgoing = None;
        if let Some(p) = self.editors.iter_mut().find(|p| p.window() == window) {
            p.view.declare(ui, p.tag);
            if p.view.has_outcome() {
                ui.waker().wake();
            }
        } else if let Some(pin) = self.pins.iter_mut().find(|p| p.window() == window) {
            pin.view.declare(ui, pin.tag);
        } else if let Some(h) = &mut self.history
            && h.window() == window
        {
            if let Err(e) = h.view.show_with_tag(ui, h.tag) {
                self.error.replace(Some(e));
                ui.quit();
            }
            if let Some(open) = h.view.open_view.take() {
                self.open_view = Some(open);
                ui.waker().wake();
            }
            if h.view.history_card_layout() != self.preferences.history_card_layout {
                let mut prefs = self.preferences.clone();
                prefs.history_card_layout = h.view.history_card_layout();
                outgoing = Some((h.request, Message::UpdateUiPreferences(prefs)));
            }
            if h.view.closed() {
                ui.close_window();
            }
        } else {
            outgoing = self.view_ui(ui);
        }
        if let Some((id, message)) = outgoing {
            if let Message::UpdateUiPreferences(prefs) = &message {
                self.apply_preferences(prefs.clone());
                ui.waker().wake();
                // A state push advertises support. Older agents disconnect on
                // unknown private replies, so keep changes local until then.
                if !self.preferences_supported {
                    return;
                }
            }
            if let Err(e) = self.send(id, message) {
                self.error.replace(Some(e));
                ui.quit();
            }
        }
    }

    fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
        if let Some(editor) = self.editors.iter_mut().find(|p| p.tag == tag) {
            editor.view.draw(frame, rect);
        } else if let Some(pin) = self.pins.iter().find(|p| p.tag == tag) {
            pin.view.draw(frame, rect);
        } else if let Some(h) = &self.history
            && h.tag == tag
        {
            h.view.draw_preview(frame, rect);
        } else if let Some(draw) = &mut self.views.draw
            && draw.tag == tag
        {
            draw.view.draw(frame, rect);
        } else if let Some(p) = self.views.collages.iter().find(|p| p.tag == tag) {
            p.view.draw(frame, rect);
        }
    }
}

pub(crate) fn run(
    channel: Channel,
    session: SessionId,
    ttl: Duration,
    generations: Generations,
    initial: Option<Control>,
) -> Result<(), cpui::Error> {
    let error = Rc::new(RefCell::new(None));
    let host = Host {
        channel,
        session,
        generations,
        initial,
        reader: None,
        error: error.clone(),
        next_tag: 0,
        batch: None,
        intent: None,
        leases: vec![],
        editors: vec![],
        pins: vec![],
        editing_pin: false,
        pending_pins: vec![],
        history: None,
        views: views::Views::default(),
        preferences: ipc::UiPreferencesDto::default(),
        preferences_supported: false,
        open_view: None,
        encoding: None,
        imports: Vec::new(),
        exports: vec![],
        vision: None,
        ttl,
        idle: WarmIdle::default(),
        timer: None,
    };
    cpui::run_in_background(Options::default().nonactivating(), host)?;
    // A disconnect may surface on the reader, or on the last release
    // notification when CPUI tears down an already-open native window.
    if let Some(e) = error.take()
        && !matches!(
            e.kind(),
            io::ErrorKind::UnexpectedEof
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::ConnectionReset
        )
    {
        return Err(e.into());
    }
    Ok(())
}
