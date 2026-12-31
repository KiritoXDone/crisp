//! Event-driven CPUI host. SnapshotReady is followed by a native handle, not
//! another control header. Pause the reader until the UI thread receives it.
//! This also keeps Windows section views confined to their owning thread.
//!
//! Send OverlayOpen before its display_count snapshots when promoting the
//! managed child. Each mapping ack/release echoes its SnapshotReady request.
//! OverlayCommit and OverlayClosed echo OverlayOpen. The agent must consume
//! the private file before replying OverlayResult on that same request.
//! For PII detection the agent forwards only the selected crop to vision and
//! echoes the snapshot request ID and generation (job ID) on the response.
//! A pin may borrow a live lease by exact descriptor. Pin OCR/QR updates use
//! VisionResponse with the PinOpen request and snapshot generation.
mod views;
use crate::{
    editor::{CaptureIntent, EditorOutcome, EditorOverlay, PreparedCommit},
    history_view::HistoryView,
    i18n::{Locale, resolve_locale, t},
    managed,
    overlay::Overlay,
    pin::{PinCommand, PinWindowState},
};
use cpui::{App, AppControl, Frame, Options, Rect, Ui, Waker, Window};
use crisp_core::{RectI32, SessionId};
use crisp_ipc::{
    self as ipc, CaptureMode, Channel, Frame as Control, Generations, Message, PinOpenDto,
    ReadOnlySnapshot, WindowCandidateDto,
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
    evict_when_idle: bool,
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
        } else if self.evict_when_idle {
            Some(now)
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
    Qr,
}

struct Encoding {
    request: u64,
    prepared: PreparedCommit,
    result: Receiver<io::Result<()>>,
    cancelled: bool,
    destination: Destination,
}

impl Encoding {
    fn start(
        request: u64,
        editor: &EditorOverlay,
        action: ipc::CaptureCommitAction,
        destination: Destination,
        waker: Waker,
    ) -> io::Result<Self> {
        let (prepared, write) = editor.prepare_export(action)?;
        let (tx, result) = mpsc::channel();
        thread::Builder::new()
            .name("crisp-ui-export".into())
            .spawn(move || {
                let _ = tx.send(write());
                waker.wake();
            })?;
        Ok(Self {
            request,
            prepared,
            result,
            cancelled: false,
            destination,
        })
    }
}

// A successful export must acknowledge the destination chosen in the picker.
// A generic success or a write to the default capture folder would lose edits.
fn confirms_output(action: &ipc::CaptureCommitAction, result: &ipc::OverlayResultDto) -> bool {
    match action {
        ipc::CaptureCommitAction::SavePng(Some(path)) => result.saved_path.as_ref() == Some(path),
        ipc::CaptureCommitAction::SavePng(None) => result.saved_path.is_some(),
        _ => true,
    }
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
                if !confirms_output(&action, &result) {
                    return Err(io::Error::other("PNG destination was not confirmed"));
                }
                if action == ipc::CaptureCommitAction::RunOcr && !result.message.is_empty() {
                    let reply = crate::client::request(Message::PinOpen(PinOpenDto {
                        pin_id: 1,
                        title: "OCR".into(),
                        snapshot_desc: None,
                        text_snippet: Some(result.message),
                        qr_payloads: vec![],
                    }))?;
                    if !matches!(reply, Message::PinOpened(_)) {
                        return Err(io::Error::other("could not open OCR result"));
                    }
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

#[derive(Clone, Copy)]
struct PiiScan {
    request: u64,
    job_id: u64,
    region: RectI32,
    style: crisp_document::Style,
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
    // Busy replies do not retract handles already queued by the agent.
    rejected: Vec<(u64, usize)>,
    intent: Option<(u64, CaptureIntent)>,
    leases: Vec<Lease>,
    editors: Vec<Panel<EditorOverlay>>,
    pins: Vec<Panel<PinWindowState>>,
    // Pin edits and retries have no live agent overlay. A commit consumes
    // its agent request even on error, so a retry needs a fresh PNG import.
    detached: bool,
    consumed: bool,
    pending_pins: Vec<(u64, PinOpenDto, Option<ipc::PinLayoutDto>)>,
    history: Option<Panel<HistoryView>>,
    views: views::Views,
    preferences: ipc::UiPreferencesDto,
    preferences_supported: bool,
    open_view: Option<(u64, Message)>,
    encoding: Option<Encoding>,
    import: Option<Receiver<io::Result<()>>>,
    // A direct pin save has no editor to detach or close. Keep the window
    // tag through both encoding and import so only that pin receives feedback.
    saving_pin: Option<u32>,
    commit: Option<(u64, PreparedCommit)>,
    vision: Option<PiiScan>,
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
        if let Some((id, prepared)) = &self.commit
            && *id == frame.request_id
        {
            match frame.message {
                Message::OverlayResult(result) => {
                    let ok = confirms_output(&prepared.dto.action, &result);
                    return self.commit_reply(app, ok);
                }
                Message::Error(_) => return self.commit_reply(app, false),
                _ => {}
            }
        }
        let l = resolve_locale(self.preferences.language);
        if self.views.view_reply(l, &frame) {
            return Ok(());
        }
        let request = frame.request_id;
        if let Some((_, remaining)) = self.rejected.iter_mut().find(|(id, _)| *id == request) {
            match &frame.message {
                Message::SnapshotReady(desc) if *remaining > 0 => {
                    self.generations.accept(desc)?;
                    let image = ReadOnlySnapshot::receive(&self.channel, desc)?;
                    *remaining -= 1;
                    self.send(request, Message::SnapshotMapped(desc.key()))?;
                    drop(image);
                    return self.send(request, Message::SnapshotReleased(desc.key()));
                }
                Message::CaptureRecall { .. }
                | Message::CaptureSelectScroll
                | Message::CaptureSelectRecord
                | Message::QuickTranslateCapture
                | Message::OverlayExport(_)
                | Message::OverlayCancel
                | Message::Cancel => return Ok(()),
                _ => {}
            }
        }
        match frame.message {
            Message::SnapshotReady(desc) => {
                self.generations.accept(&desc)?;
                if self.leases.iter().any(|l| l.source.desc().id == desc.id) {
                    return Err(io::Error::other("duplicate live display lease"));
                }
                let image = ReadOnlySnapshot::receive(&self.channel, &desc)?;
                if let Some(i) = self
                    .views
                    .previews
                    .iter()
                    .position(|p| p.request == request)
                {
                    self.send(request, Message::SnapshotMapped(desc.key()))?;
                    return self.preview_frame(i, desc, image);
                }
                let source = Overlay::new(desc, image)?;
                self.leases.push(Lease {
                    request,
                    source,
                    claimed: false,
                });
                self.send(request, Message::SnapshotMapped(desc.key()))?;
                self.open_ready(app)?;
            }
            Message::CaptureSelectScroll => {
                self.capture_intent(request, CaptureIntent::ScrollSelect)?
            }
            Message::CaptureSelectRecord => {
                self.capture_intent(request, CaptureIntent::RecordSelect)?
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
                // The ordered channel carries OverlayExport after the last
                // handle, so keep a completed rejection until the next open.
                self.rejected.retain(|&(_, remaining)| remaining != 0);
                // ImportPng comes back on this channel as a single synthetic
                // full-monitor batch. Keep the original editor parked.
                let possible_import = self.import.is_some()
                    && mode == CaptureMode::FullMonitor
                    && display_count == 1
                    && windows.is_empty();
                if self.batch.is_some()
                    || (!self.editors.is_empty() && !possible_import)
                    || self.encoding.is_some()
                    || self.commit.is_some()
                {
                    self.rejected.push((request, display_count.into()));
                    if self.intent.is_some_and(|(id, _)| id == request) {
                        self.intent = None;
                    }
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
                if self.import.is_some()
                    && self.batch.as_ref().is_some_and(|b| b.request == request)
                {
                    self.batch = None;
                    let lease = self
                        .leases
                        .iter_mut()
                        .find(|l| !l.claimed && l.request == request)
                        .ok_or_else(|| io::Error::other("missing import lease"))?;
                    lease.claimed = true;
                    let editor = EditorOverlay::from_overlay(lease.source.clone(), vec![])?;
                    // Use only the matching returned lease, never the parked
                    // document or its path, even if another importer races us.
                    match Encoding::start(request, &editor, action, Destination::Agent, app.waker())
                    {
                        Ok(job) => self.encoding = Some(job),
                        Err(_) => self.fail_import_batch(request)?,
                    }
                    return Ok(());
                }
                if let [editor] = self.editors.as_mut_slice()
                    && editor.request == request
                    && !self.detached
                    && !editor.view.exporting
                {
                    // The CLI owns this file import. Release its temporary
                    // window before replying so a confirmed retry can open
                    // the same file immediately. Error ends the overlay.
                    if action == ipc::CaptureCommitAction::RunOcr
                        && crate::settings::needs_ocr_install()
                    {
                        self.detached = true;
                        self.close_overlay(app, false)?;
                        return self.send(request, Message::Error(ipc::ErrorCode::Unsupported));
                    }
                    editor.view.commit_import(action);
                    app.waker().wake();
                }
            }
            Message::OverlayCancel | Message::Cancel => {
                if self.import.is_none()
                    && self.commit.is_none()
                    && (self.batch.as_ref().is_some_and(|b| b.request == request)
                        || self.editors.iter().any(|e| e.request == request))
                {
                    self.close_overlay(app, false)?;
                }
            }
            Message::OverlayResult(_) => {}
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
            Message::TranslationChoiceRequired(input) => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.request == request) {
                    pin.view
                        .prompt_translation(crate::vision_prompt::TranslationPrompt::service(
                            input,
                        ));
                }
            }
            Message::TranslationPackRequired(input) => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.request == request) {
                    pin.view
                        .prompt_translation(crate::vision_prompt::TranslationPrompt::install(
                            input,
                        ));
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
            Message::Error(code) if self.live_failed(app, request, code, l) => {}
            Message::Error(code) if self.pins.iter().any(|p| p.request == request) => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.request == request) {
                    pin.view.notice =
                        format!("{} ({code:?})", t(l, "贴图请求失败", "Pin request failed"));
                }
            }
            Message::UiPreferencesState(prefs) => {
                self.preferences_supported = true;
                if prefs.controls.setup_complete && self.views.saving_first_run(request) {
                    if let Some(welcome) = self.views.settings.take() {
                        app.close_window(welcome.window());
                    }
                    self.view_message(app, HistoryView::next_id(), Message::HistoryOpen)?;
                }
                self.apply_preferences(prefs);
            }
            Message::SettingsOpen
            | Message::HistoryOpen
            | Message::WelcomeOpen
            | Message::LiveRegionFrame(_)
            | Message::RecordPreviewReady(_)
            | Message::RecordPreviewWithAudio(_)
            | Message::RecordPausedState { .. }
            | Message::RecordStatus { .. }
            | Message::ScrollCaptureStatus { .. }
            | Message::FullScreenDrawClose
            | Message::CollageOpen(_)
            | Message::FullScreenDrawOpen
            | Message::ShelfOpen
            | Message::ShelfState(_)
            | Message::HotkeysState(_)
            | Message::SettingsResponse(_)
            | Message::SyncControlResponse(_) => {
                self.view_message(app, request, frame.message)?;
            }
            Message::HistoryClose => {
                if let Some(h) = &self.history {
                    app.close_window(h.window());
                }
            }
            Message::VisionResponse(response) => {
                if let Some(scan) = self
                    .vision
                    .filter(|s| s.request == request && s.job_id == response.job_id)
                {
                    self.vision = None;
                    if let Some(editor) = self.editors.iter_mut().find(|p| {
                        p.request == request && p.view.descriptor().generation.0 == scan.job_id
                    }) {
                        let view = &mut editor.view;
                        view.notice = if view.recognition_region() != Some(scan.region) {
                            t(
                                l,
                                "选区已改变，请重新识别",
                                "Selection changed. Scan again.",
                            )
                            .into()
                        } else {
                            match view.auto_redact_region(
                                scan.region,
                                scan.style,
                                &response.pii_boxes,
                            ) {
                                Ok(0) => t(
                                    l,
                                    "选区内未检测到敏感信息",
                                    "No sensitive information found in the selection",
                                )
                                .into(),
                                Ok(n) => match l {
                                    Locale::ZhCn => format!("已遮盖 {n} 处，请检查选区"),
                                    Locale::En => format!("Masked {n}. Review the selection."),
                                },
                                Err(_) => t(
                                    l,
                                    "未能添加遮盖，请手动打码",
                                    "Could not add masks. Redact manually.",
                                )
                                .into(),
                            }
                        };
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
                if self
                    .vision
                    .is_some_and(|s| s.request == request && s.job_id == job_id)
                {
                    self.vision_failed(job_id, code);
                }
            }
            Message::Error(code) if self.vision.is_some_and(|s| s.request == request) => {
                self.vision_failed(self.vision.unwrap().job_id, code)
            }
            Message::HistoryChanged => {
                if let Some(panel) = &self.views.settings
                    && panel.view.showing_clipboard()
                {
                    self.send(panel.request, Message::ClipboardStatusRequest)?;
                }
                self.refresh_shelf()?;
                if let Some(h) = &mut self.history {
                    h.view.handle(frame)?;
                }
            }
            Message::HistoryOrgResponse(_)
            | Message::HistorySearchResults(_)
            | Message::HistoryActionResult(_)
            | Message::ClipboardStatusResponse(_)
            | Message::ClipboardMonitorOffline { .. }
            | Message::Pong
            | Message::Error(_) => {
                if let Some((id, window)) = self.views.hidden_for_capture
                    && id == request
                {
                    self.views.hidden_for_capture = None;
                    if let Some(h) = &mut self.history
                        && h.window() == window
                    {
                        if frame.message == Message::Pong {
                            h.view.close()?;
                            app.close_window(window);
                        } else {
                            app.show_window(window);
                            app.focus_window(window);
                        }
                    }
                }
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
                for (_, _, layout) in &mut self.pending_pins {
                    if let Some(layout) = layout {
                        layout.click_through = false;
                    }
                }
            }
            Message::Ping => self.send(request, Message::Pong)?,
            // Drain queued opens and export replies before testing for idle.
            Message::EvictWhenIdle => self.idle.evict_when_idle = true,
            _ => return Err(io::Error::other("unexpected interactive message")),
        }
        Ok(())
    }

    // An intent may precede OverlayOpen or arrive just after the lease. The
    // history lookup and the choice of pixels stay with the agent.
    fn capture_intent(&mut self, request: u64, intent: CaptureIntent) -> io::Result<()> {
        if self.import.is_some() && self.batch.as_ref().is_some_and(|b| b.request == request) {
            self.batch = None;
            self.rejected.push((request, 1));
            return self.send(request, Message::Error(ipc::ErrorCode::Busy));
        }
        if self.detached
            || self.commit.is_some()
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

    fn scan_selection(&mut self, index: usize, l: Locale) -> io::Result<()> {
        let editor = &mut self.editors[index];
        let Some(region) = editor.view.require_recognition_region() else {
            return Ok(());
        };
        let request = editor.request;
        let desc = editor.view.descriptor();
        let job_id = desc.generation.0;
        if !self
            .leases
            .iter()
            .any(|l| l.request == request && l.source.desc() == desc)
        {
            self.vision_failed(job_id, ipc::ErrorCode::CaptureFailed);
            return Ok(());
        }
        self.vision = Some(PiiScan {
            request,
            job_id,
            region,
            style: editor.view.mask_style(),
        });
        editor.view.notice = t(l, "正在识别选区…", "Scanning selection…").into();
        self.send(request, Message::DetectPii { job_id, region })
    }

    fn vision_failed(&mut self, job_id: u64, code: ipc::ErrorCode) {
        self.vision = None;
        if let Some(editor) = self
            .editors
            .iter_mut()
            .find(|e| e.view.descriptor().generation.0 == job_id)
        {
            editor.view.notice = format!(
                "{} ({code:?})",
                t(
                    resolve_locale(self.preferences.language),
                    "敏感信息检测失败，请手动检查并遮盖。",
                    "PII detection failed. Review and redact manually."
                )
            );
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
        let request = batch.request;
        let belongs = |l: &&mut Lease| !l.claimed && l.request == request;
        if self.leases.iter_mut().filter(belongs).count() < batch.count {
            return Ok(());
        }
        if self.import.is_some() {
            // The agent follows an imported synthetic lease with OverlayExport.
            // A physical capture that raced our import must still be rejected.
            if let Some(lease) = self.leases.iter_mut().find(belongs)
                && !lease.source.synthetic()
            {
                lease.claimed = true;
                self.batch = None;
                self.rejected.push((request, 0));
                self.send(request, Message::Error(ipc::ErrorCode::Busy))?;
                self.release_unused()?;
            }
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
        for lease in self.leases.iter_mut().filter(belongs).take(batch.count) {
            lease.claimed = true;
            let mut scene =
                EditorOverlay::from_overlay(lease.source.clone(), batch.windows.clone())?;
            scene.apply_preferences(&self.preferences);
            scene.set_capture_intent(intent);
            // A native control probe can only refine hover candidates. Keep
            // selection usable even if its optional worker cannot start.
            if !lease.source.synthetic()
                && !matches!(intent, CaptureIntent::Recall { .. })
                && let Err(error) = scene
                    .set_window_probe(Box::new(crisp_platform::ui_elements_in_window), app.waker())
            {
                eprintln!("control detection unavailable: {error}");
            }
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
                || self
                    .commit
                    .as_ref()
                    .is_some_and(|(_, job)| job.dto.display_id == d.id)
                || self.editors.iter().any(|p| p.view.holds_lease(d))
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
            let mut remaining = batch.count;
            for lease in self
                .leases
                .iter_mut()
                .filter(|l| !l.claimed && l.request == batch.request)
            {
                lease.claimed = true;
                remaining = remaining.saturating_sub(1);
            }
            self.rejected.push((batch.request, remaining));
            batch.request
        } else if let Some(editor) = self.editors.first() {
            editor.request
        } else {
            return Ok(());
        };
        if let Some(encoding) = &mut self.encoding {
            encoding.cancelled = true;
        }
        if let Some(scan) = self.vision.take() {
            self.send(scan.request, Message::VisionCancel(scan.job_id))?;
        }
        if cancel && !self.detached {
            self.send(request, Message::OverlayCancel)?;
        }
        for editor in self.editors.drain(..) {
            app.close_window(editor.window());
        }
        self.release_unused()?;
        self.consumed = false;
        if std::mem::take(&mut self.detached) {
            return Ok(());
        }
        self.send(request, Message::OverlayClosed)
    }

    fn pin_commands(&mut self, app: &mut AppControl<'_>, l: Locale) {
        for i in 0..self.pins.len() {
            let request = self.pins[i].request;
            let Some(command) = self.pins[i].view.take_command() else {
                continue;
            };
            if let PinCommand::Send(message) = command {
                if let Err(e) = self.send(request, message) {
                    self.pins[i].view.notice = e.to_string();
                }
                continue;
            }
            if !self.editors.is_empty()
                || self.batch.is_some()
                || self.encoding.is_some()
                || self.import.is_some()
                || self.commit.is_some()
            {
                self.pins[i].view.notice =
                    t(l, "请先完成当前编辑", "Finish the current edit first").into();
                continue;
            }
            let mut editor = match self.pins[i].view.editor() {
                Ok(editor) => editor,
                Err(error) => {
                    self.pins[i].view.notice = error.to_string();
                    continue;
                }
            };
            if let PinCommand::SavePng(path) = command {
                match Encoding::start(
                    request,
                    &editor,
                    ipc::CaptureCommitAction::SavePng(Some(path)),
                    Destination::Import,
                    app.waker(),
                ) {
                    Ok(job) => {
                        self.encoding = Some(job);
                        self.saving_pin = Some(self.pins[i].tag);
                        self.pins[i].view.notice = t(l, "正在保存 PNG…", "Saving PNG…").into();
                    }
                    Err(error) => self.pins[i].view.notice = error.to_string(),
                }
                continue;
            }
            editor.apply_preferences(&self.preferences);
            let options = editor.options().centered();
            let panel = self.open(app, request, editor, options);
            self.detached = true;
            self.editors.push(panel);
        }
    }

    fn outcomes(&mut self, app: &mut AppControl<'_>) -> io::Result<()> {
        let l = resolve_locale(self.preferences.language);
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
        self.pin_commands(app, l);
        if self.import.is_some() || self.commit.is_some() {
            return Ok(());
        }
        for i in 0..self.editors.len() {
            let Some(outcome) = self.editors[i].view.take_outcome() else {
                continue;
            };
            let request = self.editors[i].request;
            match outcome {
                EditorOutcome::Customize => {
                    self.view_message(app, HistoryView::next_id(), Message::SettingsOpen)?;
                    if let Some(p) = &mut self.views.settings {
                        p.view.customize_toolbar();
                        // The opaque topmost capture windows would otherwise cover Settings.
                        self.views.editing_toolbar = Some(self.editors[i].window());
                        for editor in &self.editors {
                            app.hide_window(editor.window());
                        }
                        app.focus_window(p.window());
                    }
                }
                EditorOutcome::Cancel => return self.close_overlay(app, true),
                EditorOutcome::StartScroll { region } => {
                    return self.launch_live(app, request, Message::ScrollCaptureStart(region));
                }
                EditorOutcome::StartRecord(options) => {
                    return self.launch_live(app, request, Message::RecordStartOptions(options));
                }
                _ if self.vision.is_some() => {
                    self.editors[i].view.notice =
                        t(l, "正在等待敏感信息检测结果…", "Waiting for PII detection…").into()
                }
                EditorOutcome::AutoRedactPii if self.detached || self.consumed => {
                    self.editors[i].view.notice = t(
                        l,
                        "请使用遮盖工具手动隐藏敏感信息",
                        "Use Redact to mask sensitive text on a pin",
                    )
                    .into();
                }
                EditorOutcome::AutoRedactPii => self.scan_selection(i, l)?,
                _ if self.encoding.is_some() => {}
                EditorOutcome::Commit(_)
                | EditorOutcome::QuickTranslate
                | EditorOutcome::ScanQr => {
                    let (action, destination) = if let EditorOutcome::Commit(action) = outcome {
                        let import = self.detached
                            || self.consumed
                            || self.editors[i].view.beautify.preset.is_some();
                        (
                            action,
                            if import {
                                Destination::Import
                            } else {
                                Destination::Agent
                            },
                        )
                    } else if outcome == EditorOutcome::ScanQr {
                        (ipc::CaptureCommitAction::RunOcr, Destination::Qr)
                    } else {
                        (ipc::CaptureCommitAction::RunOcr, Destination::Translate)
                    };
                    match Encoding::start(
                        request,
                        &self.editors[i].view,
                        action,
                        destination,
                        app.waker(),
                    ) {
                        Ok(job) => {
                            self.encoding = Some(job);
                            for editor in &mut self.editors {
                                editor.view.saving();
                            }
                        }
                        Err(_) => self.editors[i].view.export_failed(),
                    }
                }
            }
        }
        Ok(())
    }

    fn fail_import_batch(&mut self, request: u64) -> io::Result<()> {
        self.send(request, Message::Error(ipc::ErrorCode::CaptureFailed))?;
        self.release_unused()
    }

    fn detach(&mut self, request: u64) -> io::Result<()> {
        if !self.detached {
            self.send(request, Message::OverlayClosed)?;
            self.detached = true;
        }
        Ok(())
    }

    fn commit_reply(&mut self, app: &mut AppControl<'_>, ok: bool) -> io::Result<()> {
        let (request, _) = self.commit.take().unwrap();
        if self.import.is_some() {
            // The import client receives a separate reply. Only it can
            // resolve the parked document (including follow-up OCR errors).
            self.send(request, Message::OverlayClosed)?;
            return self.release_unused();
        }
        if ok {
            return self.close_overlay(app, false);
        }
        self.consumed = true;
        self.export_failed();
        Ok(())
    }

    fn finish_pin_save(&mut self, ok: bool) {
        if let Some(tag) = self.saving_pin.take()
            && let Some(pin) = self.pins.iter_mut().find(|p| p.tag == tag)
        {
            let l = resolve_locale(self.preferences.language);
            pin.view.finish_png_save(l, ok);
        }
    }

    fn export_failed(&mut self) {
        self.finish_pin_save(false);
        for editor in &mut self.editors {
            editor.view.export_failed();
        }
    }

    fn poll_import(&mut self, app: &mut AppControl<'_>) -> io::Result<()> {
        // The client can wake first. Finish the matching private exchange
        // before closing the parent or enabling another retry.
        if self.batch.is_some() || self.commit.is_some() || self.encoding.is_some() {
            return Ok(());
        }
        let Some(rx) = &self.import else {
            return Ok(());
        };
        let result = rx.try_recv();
        if matches!(result, Err(mpsc::TryRecvError::Empty)) {
            return Ok(());
        }
        self.import = None;
        let ok = matches!(result, Ok(Ok(())));
        if self.saving_pin.is_some() {
            self.finish_pin_save(ok);
        } else if ok {
            self.close_overlay(app, false)?;
        } else {
            self.export_failed();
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
        if result.is_err() {
            if self.import.is_some() {
                return self.fail_import_batch(job.request);
            }
            self.export_failed();
            return Ok(());
        }
        if matches!(job.destination, Destination::Translate | Destination::Qr) {
            // Scanning and translation only need a temporary sanitized crop.
            // Neither action commits a capture or writes to the clipboard.
            for editor in &mut self.editors {
                editor.view.exporting = false;
                editor.view.notice.clear();
            }
            if let Some(editor) = self.editors.iter_mut().find(|e| {
                e.request == job.request && e.view.descriptor().id == job.prepared.dto.display_id
            }) && let Err(e) = editor.view.start_analysis(
                job.prepared,
                app.waker(),
                matches!(job.destination, Destination::Qr),
            ) {
                editor.view.notice = e.to_string();
            }
            return Ok(());
        }
        // The agent checks both the original display bounds and the PNG
        // dimensions against crop. Give a resized canvas its own lease through
        // the existing PNG import flow. Never widen or forge the source crop.
        if matches!(job.destination, Destination::Import) {
            if !self.detached && self.saving_pin.is_none() {
                for editor in &mut self.editors {
                    if editor.view.make_private().is_err() {
                        self.export_failed();
                        return Ok(());
                    }
                }
                self.release_unused()?;
                self.detach(job.request)?;
            }
            let (tx, rx) = mpsc::channel();
            let waker = app.waker();
            let spawn = thread::Builder::new()
                .name("crisp-ui-import".into())
                .spawn(move || {
                    let _ = tx.send(import_png(job.prepared));
                    waker.wake();
                });
            if spawn.is_ok() {
                self.import = Some(rx);
            } else {
                self.export_failed();
            }
            return Ok(());
        }
        self.send(
            job.request,
            Message::OverlayCommit(job.prepared.dto.clone()),
        )?;
        self.commit = Some((job.request, job.prepared));
        Ok(())
    }

    fn window_content(&mut self, ui: &mut Ui<'_>) {
        let window = ui.window();
        let mut outgoing = None;
        if let Some(p) = self.editors.iter_mut().find(|p| p.window() == window) {
            let before = p.view.snap_toggled;
            p.view.declare(ui, p.tag);
            if p.view.has_outcome() {
                ui.waker().wake();
            }
            let toggled = p.view.snap_toggled;
            if toggled != before {
                for other in &mut self.editors {
                    other.view.set_snap_toggled(toggled);
                }
                ui.waker().wake();
            }
        } else if let Some(pin) = self.pins.iter_mut().find(|p| p.window() == window) {
            let keys = crate::commands::Keys::new(ui, &self.preferences.controls, "pin");
            pin.view.declare(ui, pin.tag, keys);
        } else if let Some(h) = &mut self.history
            && h.window() == window
        {
            if let Err(e) = h.view.show_with_tag(ui, h.tag, &self.preferences.controls) {
                self.error.replace(Some(e));
                ui.quit();
            }
            if let Some(open) = h.view.open_view.take() {
                self.open_view = Some(open);
                ui.waker().wake();
            }
            if h.view.closed() {
                ui.close_window();
            }
        } else {
            outgoing = self.view_ui(ui);
        }
        if let Some((id, message)) = outgoing {
            if let Message::UpdateUiPreferences(prefs) = &message
                && !self.views.saving_first_run(id)
            {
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
        self.finish_export(app)?;
        self.poll_import(app)?;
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
    fn window_open_failed(&mut self, window: Window, _: &cpui::Error) {
        if let Some(editor) = self.editors.iter().find(|p| p.window() == window)
            && !self.detached
        {
            // Error retires this agent request. The next update closes any
            // siblings and releases their leases without a second close.
            if let Err(error) =
                self.send(editor.request, Message::Error(ipc::ErrorCode::Unsupported))
            {
                self.error.replace(Some(error));
            }
            self.detached = true;
        }
    }

    fn close_requested(&mut self, window: Window) -> bool {
        if let Some(panel) = self
            .views
            .previews
            .iter_mut()
            .find(|p| p.window() == window)
        {
            // Refusing a native close schedules a redraw for the same confirmation
            // as the trash button. Exports remain locked until the worker replies.
            panel.view.request_discard();
            return panel.view.discarded;
        }
        !self
            .editors
            .iter()
            .any(|e| e.window() == window && (e.view.exporting || e.view.save_png.pending()))
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if let Err(e) = self.update_host(app) {
            self.error.replace(Some(e));
            app.quit();
        }
    }
    fn ui(&mut self, ui: &mut Ui<'_>) {
        crate::theme::apply_theme(ui, self.preferences.theme);
        crate::i18n::apply_language(ui, self.preferences.language);
        #[cfg(target_os = "linux")]
        {
            let id = ui.window();
            if self.history.as_ref().is_some_and(|p| p.window() == id)
                || self
                    .views
                    .settings
                    .as_ref()
                    .is_some_and(|p| p.window() == id)
                || self.views.previews.iter().any(|p| p.window() == id)
                || self.views.collages.iter().any(|p| p.window() == id)
            {
                crate::theme::caption::watch(ui);
                // An inset stroke separates overlapping windows without moving
                // their controls or intercepting native resize handles.
                ui.stack().fill().children(|ui| {
                    self.window_content(ui);
                    if !ui.window_maximized() && !ui.window_fullscreen() {
                        let edge = crate::palette(ui).hairline;
                        ui.row().fill().border(2, edge).children(|_| {});
                    }
                });
                return;
            }
        }
        self.window_content(ui);
    }

    fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
        if let Some(editor) = self.editors.iter_mut().find(|p| p.tag == tag) {
            editor.view.draw(frame, rect);
        } else if let Some(pin) = self.pins.iter_mut().find(|p| p.tag == tag) {
            pin.view.draw(frame, rect);
        } else if let Some(h) = &self.history
            && h.tag == tag
        {
            h.view.draw_preview(frame, rect);
        } else if let Some(draw) = &mut self.views.draw
            && draw.tag == tag
        {
            draw.view.draw(frame, rect);
        } else if let Some(p) = self.views.previews.iter().find(|p| p.tag == tag) {
            p.view.draw(frame, rect);
        } else if let Some(p) = self.views.finders.iter().find(|p| p.tag == tag) {
            p.view.draw(frame, rect);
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
    let host = Host::new(channel, session, ttl, generations, initial);
    let error = host.error.clone();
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

impl Host {
    fn new(
        channel: Channel,
        session: SessionId,
        ttl: Duration,
        generations: Generations,
        initial: Option<Control>,
    ) -> Self {
        Self {
            channel,
            session,
            generations,
            initial,
            reader: None,
            error: Rc::default(),
            next_tag: 0,
            batch: None,
            rejected: vec![],
            intent: None,
            leases: vec![],
            editors: vec![],
            pins: vec![],
            detached: false,
            consumed: false,
            pending_pins: vec![],
            history: None,
            views: views::Views::default(),
            preferences: ipc::UiPreferencesDto::default(),
            preferences_supported: false,
            open_view: None,
            encoding: None,
            import: None,
            saving_pin: None,
            commit: None,
            vision: None,
            ttl,
            idle: WarmIdle::default(),
            timer: None,
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crisp_core::Generation;
    use std::process::Command;

    fn host() -> (Host, Channel) {
        let (ui, peer) = Channel::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        (
            Host::new(
                ui,
                SessionId(1),
                Duration::from_secs(25),
                Generations::default(),
                None,
            ),
            peer,
        )
    }

    fn frame(request_id: u64, message: Message) -> Control {
        Control {
            request_id,
            session_id: SessionId(1),
            message,
        }
    }

    fn open(id: u64, display_count: u16) -> Control {
        frame(
            id,
            Message::OverlayOpen {
                display_count,
                mode: CaptureMode::FullMonitor,
                windows: vec![],
            },
        )
    }

    fn desc(id: u64) -> ipc::SnapshotDesc {
        let mut desc = ipc::probe::descriptor(Generation(id));
        desc.id = crisp_core::SnapshotId(id);
        (desc.width, desc.height, desc.stride, desc.byte_len) = (80, 40, 320, 12800);
        desc
    }

    fn snapshot(host: &mut Host, app: &mut AppControl<'_>, peer: &Channel, request: u64, id: u64) {
        let desc = desc(id);
        let mut child = Command::new("true").spawn().unwrap();
        ipc::Snapshot::create(desc, |bytes| bytes.fill(255))
            .unwrap()
            .send(peer, &child)
            .unwrap();
        child.wait().unwrap();
        host.receive(app, frame(request, Message::SnapshotReady(desc)))
            .unwrap();
        assert_eq!(
            Control::read(peer).unwrap(),
            frame(request, Message::SnapshotMapped(desc.key()))
        );
    }

    #[cfg(feature = "vision")]
    #[test]
    fn missing_ocr_releases_the_import_before_the_cli_can_retry() {
        // Isolate the process-wide capability probe from other desktop tests.
        if std::env::var_os("CRISP_TEST_MISSING_OCR").is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env("CRISP_TEST_MISSING_OCR", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            return;
        }
        crate::settings::install_ocr_probes(|| crisp_core::Availability::Unsupported, || true);
        let (mut host, peer) = host();
        cpui::doctest::update(|app| {
            for id in [1, 2] {
                host.receive(app, open(id, 1)).unwrap();
                snapshot(&mut host, app, &peer, id, id);
                host.receive(
                    app,
                    frame(id, Message::OverlayExport(ipc::CaptureCommitAction::RunOcr)),
                )
                .unwrap();
                assert_eq!(
                    Control::read(&peer).unwrap(),
                    frame(id, Message::SnapshotReleased(desc(id).key()))
                );
                assert_eq!(
                    Control::read(&peer).unwrap(),
                    frame(id, Message::Error(ipc::ErrorCode::Unsupported))
                );
                assert!(host.editors.is_empty() && host.leases.is_empty() && !host.detached);
            }
        });
    }

    #[test]
    fn pii_scan_echoes_physical_crop_rejects_stale_results_and_counts_only_applied_masks() {
        use crate::editor::Tool;
        use crisp_core::{PointI32, SizeU32};
        let (mut host, peer) = host();
        host.preferences.language = ipc::UiLanguageDto::ZhCn;
        cpui::doctest::update(|app| {
            host.receive(app, open(9, 2)).unwrap();
            snapshot(&mut host, app, &peer, 9, 1);
            snapshot(&mut host, app, &peer, 9, 2);
            let request = |host: &mut Host, region| {
                host.scan_selection(1, Locale::ZhCn).unwrap();
                assert_eq!(
                    Control::read(&peer).unwrap(),
                    frame(9, Message::DetectPii { job_id: 2, region })
                );
            };
            let response = |job_id, xs: &[f64]| {
                frame(
                    9,
                    Message::VisionResponse(ipc::VisionResponseDto {
                        job_id,
                        spans: vec![],
                        qrs: vec![],
                        markdown_table: None,
                        pii_boxes: xs
                            .iter()
                            .map(|&x| ipc::PiiBoxDto {
                                x,
                                y: 0.25,
                                w: 0.25,
                                h: 0.5,
                                kind: "test".into(),
                                preserved_label: None,
                            })
                            .collect(),
                    }),
                )
            };
            request(
                &mut host,
                RectI32 {
                    origin: PointI32::default(),
                    size: SizeU32 {
                        width: 80,
                        height: 40,
                    },
                },
            );
            let editor = &mut host.editors[1].view;
            editor.pointer_down(PointI32 { x: 0, y: 0 });
            editor.pointer_up(PointI32 { x: 40, y: 20 }).unwrap();
            let region = editor.selection().unwrap();
            assert_eq!(region.origin, PointI32 { x: 40, y: 20 });
            host.receive(app, response(2, &[0.25])).unwrap();
            assert!(host.editors[1].view.document().layers().is_empty());
            assert!(host.editors[1].view.notice.contains("选区已改变"));
            request(&mut host, region);
            host.receive(app, response(2, &[])).unwrap();
            assert_eq!(host.editors[1].view.notice, "选区内未检测到敏感信息");
            assert_eq!(host.editors[1].view.document().undo_len(), 0);
            host.editors[1].view.set_tool(Tool::RedactBox);
            host.editors[1].view.set_color([255; 3]);
            request(&mut host, region);
            host.editors[1].view.set_color([0; 3]);
            host.receive(app, response(1, &[0.25])).unwrap();
            assert!(host.vision.is_some());
            host.receive(app, response(2, &[0., 0.5])).unwrap();
            assert!(host.vision.is_none());
            assert!(host.editors[0].view.document().layers().is_empty());
            let editor = &mut host.editors[1].view;
            assert_eq!(editor.notice, "已遮盖 2 处，请检查选区");
            assert_eq!(editor.document().layers().len(), 2);
            assert_eq!(editor.document().layers()[0].style.color, [255; 4]);
            assert_eq!(
                editor.document().layers()[1].bounds,
                RectI32 {
                    origin: PointI32 { x: 60, y: 25 },
                    size: SizeU32 {
                        width: 10,
                        height: 10
                    }
                }
            );
            editor.undo();
            assert!(editor.document().layers().is_empty());
            host.receive(app, response(2, &[0.25])).unwrap();
            assert_eq!(host.editors[1].view.document().redo_len(), 1);
        });
    }

    #[test]
    fn system_pressure_preserves_visible_windows_and_unsaved_layers_until_close() {
        use crate::editor::Tool;
        use crisp_core::PointI32;
        let now = Instant::now();
        let deadline = |host: &mut Host| {
            let activity = host.activity();
            host.idle.deadline_for(now, host.ttl, activity)
        };
        for message in [Message::WelcomeOpen, Message::HistoryOpen] {
            let (mut host, _peer) = host();
            cpui::doctest::update(|app| {
                host.receive(app, frame(7, message)).unwrap();
                host.receive(app, frame(0, Message::EvictWhenIdle)).unwrap();
                assert_eq!(deadline(&mut host), None);
            });
        }

        let (mut host, peer) = host();
        cpui::doctest::update(|app| {
            host.receive(app, open(9, 1)).unwrap();
            snapshot(&mut host, app, &peer, 9, 1);
            let editor = &mut host.editors[0].view;
            editor.set_tool(Tool::Rect);
            editor.pointer_down(PointI32 { x: 2, y: 3 });
            editor.pointer_up(PointI32 { x: 9, y: 10 }).unwrap();
            host.receive(app, frame(0, Message::EvictWhenIdle)).unwrap();
            assert_eq!(deadline(&mut host), None);
            let editor = &mut host.editors[0].view;
            assert_eq!(editor.document().layers().len(), 1);
            editor.undo();
            assert!(editor.document().layers().is_empty());
            host.close_overlay(app, true).unwrap();
            assert_eq!(deadline(&mut host), Some(now));
        });
    }

    #[test]
    fn old_scroll_picker_bindings_do_not_block_capture_shortcuts() {
        let (mut host, _peer) = host();
        let mut prefs = ipc::UiPreferencesDto::default();
        let scroll = ("capture.action:scroll".into(), Some("f6".into()));
        prefs.controls.shortcuts = vec![
            ("capture.scroll-manual".into(), Some("f7".into())),
            ("capture.scroll-auto".into(), Some("f8".into())),
            scroll.clone(),
        ];
        host.apply_preferences(prefs);
        assert_eq!(host.preferences.controls.shortcuts, [scroll]);
    }

    #[test]
    fn first_launch_opens_one_history_window_only_after_setup_is_saved() {
        for skip in [true, false] {
            let (mut host, mut peer) = host();
            cpui::doctest::update(|app| {
                host.receive(
                    app,
                    frame(0, Message::UiPreferencesState(Default::default())),
                )
                .unwrap();
                host.receive(app, frame(7, Message::WelcomeOpen)).unwrap();
                let welcome = host.views.settings.as_mut().unwrap();
                let window = welcome.window();
                welcome.view.finish_setup(skip);
                host.receive(app, frame(8, Message::WelcomeOpen)).unwrap();
                assert_eq!(host.views.settings.as_ref().unwrap().window(), window);
                host.receive(
                    app,
                    frame(7, Message::Error(ipc::ErrorCode::InvalidRequest)),
                )
                .unwrap();
                assert!(host.history.is_none());
                let welcome = &mut host.views.settings.as_mut().unwrap().view;
                assert!(!welcome.notice.is_empty() && !welcome.saving_first_run());
                let Message::UpdateUiPreferences(prefs) = welcome.finish_setup(skip) else {
                    panic!("missing setup update");
                };
                assert_eq!(prefs.controls.pause_on_start, skip);
                let reply = Message::UiPreferencesState(prefs);
                host.receive(app, frame(0, reply.clone())).unwrap();
                assert!(host.history.is_none());
                host.receive(app, frame(7, reply)).unwrap();
                assert!(host.views.settings.is_none());
                let home = host.history.as_ref().unwrap().window();
                assert_eq!(
                    Control::read(&mut peer).unwrap().message,
                    Message::ClipboardStatusRequest
                );
                assert!(matches!(Control::read(&mut peer).unwrap().message,
                    Message::HistorySearch(query) if query.query.is_empty() && query.cursor.is_none()));
                host.receive(app, frame(9, Message::HistoryOpen)).unwrap();
                assert_eq!(host.history.as_ref().unwrap().window(), home);
            });
        }
    }

    #[test]
    fn launcher_waits_for_capture_acknowledgement_and_can_retry_after_denial() {
        let (mut host, mut peer) = host();
        cpui::doctest::update(|app| {
            host.receive(app, frame(7, Message::HistoryOpen)).unwrap();
            let window = host.history.as_ref().unwrap().window();
            for _ in 0..2 {
                Control::read(&mut peer).unwrap();
            }
            let denied = Message::Error(ipc::ErrorCode::PermissionDenied);
            for (id, result) in [(8, denied), (9, Message::Pong)] {
                let capture = Message::LauncherAction(ipc::HotkeyActionDto::CaptureRegion);
                host.open_view = Some((id, capture.clone()));
                host.view_outcomes(app).unwrap();
                assert_eq!(host.views.hidden_for_capture, Some((id, window)));
                assert!(host.open_view.is_some());
                host.view_outcomes(app).unwrap();
                assert_eq!(Control::read(&mut peer).unwrap(), frame(id, capture));
                host.receive(app, frame(99, Message::Pong)).unwrap();
                assert_eq!(host.views.hidden_for_capture, Some((id, window)));
                let accepted = result == Message::Pong;
                host.receive(app, frame(id, result)).unwrap();
                assert!(host.views.hidden_for_capture.is_none());
                let history = host.history.as_ref().unwrap();
                assert_eq!(history.window(), window);
                assert_eq!(history.view.closed(), accepted);
            }
        });
    }

    #[test]
    fn setup_reopened_from_settings_stays_in_settings() {
        let (mut host, _peer) = host();
        cpui::doctest::update(|app| {
            host.receive(app, frame(12, Message::SettingsOpen)).unwrap();
            let settings = &mut host.views.settings.as_mut().unwrap().view;
            settings.begin_setup();
            let Message::UpdateUiPreferences(prefs) = settings.finish_setup(false) else {
                panic!("missing settings update");
            };
            host.receive(app, frame(12, Message::UiPreferencesState(prefs)))
                .unwrap();
            assert!(host.views.settings.is_some() && host.history.is_none());
        });
    }

    #[test]
    fn launch_releases_the_overlay_before_start_and_surfaces_early_rejections() {
        let (mut host, peer) = host();
        cpui::doctest::update(|app| {
            host.receive(app, open(9, 1)).unwrap();
            snapshot(&mut host, app, &peer, 9, 1);
            let start = Message::ScrollCaptureStart(host.editors[0].view.document().canvas());
            host.launch_live(app, 9, start.clone()).unwrap();
            assert!(host.editors.is_empty() && host.leases.is_empty());
            assert!(host.activity().hud, "waiting for the worker's first status");
            for message in [
                Message::SnapshotReleased(desc(1).key()),
                Message::OverlayClosed,
                start,
            ] {
                assert_eq!(Control::read(&peer).unwrap(), frame(9, message));
            }
            let rejected = Message::Error(ipc::ErrorCode::PermissionDenied);
            host.receive(app, frame(10, rejected.clone())).unwrap();
            assert!(host.views.hud.is_empty());
            host.receive(app, frame(9, rejected)).unwrap();
            let panel = &host.views.hud[0];
            assert_eq!(panel.request, 9);
            assert!(!panel.view.active);
            assert!(panel.view.notice.contains("PermissionDenied"));
        });
    }

    #[test]
    fn completed_scrolls_leave_no_controls_and_do_not_hide_failures() {
        let (mut host, _peer) = host();
        let status = |id, active| {
            frame(
                id,
                Message::ScrollCaptureStatus {
                    active,
                    frames: 1,
                    height: 1120,
                    output_path: (!active).then(|| "scroll.png".into()),
                },
            )
        };
        cpui::doctest::update(|app| {
            for id in 10..40 {
                host.receive(app, status(id, true)).unwrap();
                assert_eq!(host.views.hud.len(), 1);
                host.receive(app, status(id - 1, false)).unwrap();
                assert_eq!(host.views.hud[0].request, id);
                host.receive(app, status(id, false)).unwrap();
                assert!(!host.activity().hud);
                assert!(host.views.hud.is_empty());
            }
            host.receive(
                app,
                frame(39, Message::Error(ipc::ErrorCode::CaptureFailed)),
            )
            .unwrap();
            assert_eq!(host.views.hud.len(), 1);
            let panel = &host.views.hud[0].view;
            assert!(!panel.active && !panel.notice.is_empty());
        });
    }

    fn preview_info() -> ipc::RecordPreviewDto {
        ipc::RecordPreviewDto {
            total_frames: 4,
            duration_ms: 400,
            width: 80,
            height: 40,
            fps: 10,
            format: ipc::RecordFormat::Webp,
            default_output_path: "/tmp/preview.webp".into(),
            timestamps_ms: vec![0, 100, 200, 300],
        }
    }

    #[test]
    fn audio_preview_without_an_encoder_cannot_export_a_silent_animation() {
        let (mut host, peer) = host();
        host.preferences.language = ipc::UiLanguageDto::En;
        host.preferences.controls.shortcuts = vec![("trim.save".into(), Some("mod-s".into()))];
        let meta = ipc::RecordPreviewDto {
            format: ipc::RecordFormat::Mp4H264,
            default_output_path: "/tmp/preview.mp4".into(),
            ..preview_info()
        };
        cpui::doctest::update(|app| {
            host.receive(app, frame(7, Message::RecordPreviewWithAudio(meta)))
                .unwrap();
            assert_eq!(
                Control::read(&peer).unwrap(),
                frame(7, Message::RecordPreviewSeek(0))
            );
            let window = host.views.previews[0].window();
            let mut ctx = cpui::Context::new(cpui::Theme::light());
            let mut screen = cpui::Offscreen::new(840., 620., 1.).unwrap();
            ctx.set_windows(window, &[window]);
            ctx.frame(&mut screen, &mut host);
            ctx.input.push_shortcut(cpui::Shortcut::command('s'));
            ctx.frame(&mut screen, &mut host);
            // No codec probe is installed in this host. All three ordinary
            // animation formats would be available for a silent recording.
            assert!(
                ctx.accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| { n.value() == Some("MP4 encoder unavailable") })
            );
            assert!(!host.views.previews[0].view.exporting);
            assert!(host.activity().trim_preview);
        });
    }

    #[test]
    fn preview_export_locks_close_until_failure_or_completion_on_the_same_request() {
        let (mut host, peer) = host();
        cpui::doctest::update(|app| {
            host.receive(app, frame(7, Message::RecordPreviewReady(preview_info())))
                .unwrap();
            assert_eq!(
                Control::read(&peer).unwrap(),
                frame(7, Message::RecordPreviewSeek(0))
            );
            snapshot(&mut host, app, &peer, 7, 1);
            assert_eq!(
                Control::read(&peer).unwrap(),
                frame(7, Message::SnapshotReleased(desc(1).key()))
            );
            let window = host.views.previews[0].window();
            host.views.previews[0].view.exporting = true;
            assert!(!host.close_requested(window));
            host.receive(app, frame(7, Message::Error(ipc::ErrorCode::Unsupported)))
                .unwrap();
            assert!(!host.close_requested(window));
            let mut ctx = cpui::Context::new(cpui::Theme::light());
            let mut screen = cpui::Offscreen::new(840., 620., 1.).unwrap();
            ctx.set_windows(window, &[window]);
            host.preferences.language = ipc::UiLanguageDto::En;
            ctx.frame(&mut screen, &mut host);
            ctx.frame(&mut screen, &mut host);
            assert!(
                ctx.accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some("Confirm discard"))
            );
            ctx.input.push_key(cpui::Key::Escape);
            ctx.frame(&mut screen, &mut host);
            assert!(!host.views.previews[0].view.discarded);
            // A seek can be superseded by export before the worker sends it.
            let view = &mut host.views.previews[0].view;
            view.seek(1);
            assert_eq!(view.next_seek(), Some(Message::RecordPreviewSeek(1)));
            view.exporting = true;
            let finished = Message::RecordStatus {
                active: false,
                frames: 4,
                duration_ms: 400,
                output_path: Some("/tmp/preview.webp".into()),
            };
            host.receive(app, frame(8, finished.clone())).unwrap();
            assert!(host.activity().trim_preview);
            host.receive(app, frame(7, finished)).unwrap();
            assert!(!host.activity().trim_preview);
            assert!(host.rejected.is_empty());
        });
    }

    #[test]
    fn discard_shortcut_and_native_close_share_one_cancellable_recording_prompt() {
        let (mut host, peer) = host();
        host.preferences.language = ipc::UiLanguageDto::En;
        host.preferences.controls.shortcuts = vec![
            ("trim.discard".into(), Some("mod-k".into())),
            ("trim.save".into(), Some("mod-s".into())),
        ];
        cpui::doctest::update(|app| {
            host.receive(app, frame(7, Message::RecordPreviewReady(preview_info())))
                .unwrap();
            let read = || Control::read(&peer).unwrap();
            assert_eq!(read(), frame(7, Message::RecordPreviewSeek(0)));
            let window = host.views.previews[0].window();
            let mut ctx = cpui::Context::new(cpui::Theme::light());
            let mut screen = cpui::Offscreen::new(840., 620., 1.).unwrap();
            ctx.set_windows(window, &[window]);
            ctx.frame(&mut screen, &mut host);
            ctx.input.push_shortcut(cpui::Shortcut::command('k'));
            assert!(!ctx.frame(&mut screen, &mut host).close_window);
            ctx.input.push_shortcut(cpui::Shortcut::command('s'));
            ctx.frame(&mut screen, &mut host);
            assert!(!host.views.previews[0].view.exporting);
            ctx.input.push_key(cpui::Key::Escape);
            assert!(!ctx.frame(&mut screen, &mut host).close_window);
            assert!(!host.close_requested(window));
            ctx.frame(&mut screen, &mut host);
            ctx.frame(&mut screen, &mut host);
            let button = ctx
                .accessibility()
                .nodes
                .into_iter()
                .find(|(_, n)| n.label() == Some("Confirm discard"))
                .unwrap()
                .1
                .bounds()
                .unwrap();
            ctx.input.pointer = Some((
                ((button.x0 + button.x1) / 2.) as f32,
                ((button.y0 + button.y1) / 2.) as f32,
            ));
            ctx.input.pressed = true;
            ctx.input.released = true;
            assert!(ctx.frame(&mut screen, &mut host).close_window);
            assert_eq!(read(), frame(7, Message::RecordPreviewDiscard));
            host.view_outcomes(app).unwrap();
            assert!(!host.activity().trim_preview);
            snapshot(&mut host, app, &peer, 7, 2);
            assert_eq!(read(), frame(7, Message::SnapshotReleased(desc(2).key())));
        });
    }

    #[test]
    fn preview_recovers_a_destroyed_window_once_and_drains_a_late_seek() {
        let (mut host, peer) = host();
        cpui::doctest::update(|app| {
            host.receive(app, frame(7, Message::RecordPreviewReady(preview_info())))
                .unwrap();
            assert!(host.activity().trim_preview);
            let read = || Control::read(&peer).unwrap();
            assert_eq!(read(), frame(7, Message::RecordPreviewSeek(0)));
            let preview = &mut host.views.previews[0].view;
            for index in [1, 2, 3] {
                preview.seek(index);
                assert!(preview.next_seek().is_none());
            }
            snapshot(&mut host, app, &peer, 7, 1);
            assert_eq!(read(), frame(7, Message::SnapshotReleased(desc(1).key())));
            assert_eq!(read(), frame(7, Message::RecordPreviewSeek(3)));
            assert!(host.leases.is_empty());
            // The doctest host only reports Window::MAIN as still open.
            let original = host.views.previews[0].window();
            host.view_outcomes(app).unwrap();
            assert_ne!(host.views.previews[0].window(), original);
            assert_eq!(host.views.previews[0].view.index(), 3);
            assert!(host.views.previews[0].view.seeking());
            host.view_outcomes(app).unwrap();
            assert!(!host.activity().trim_preview);
            // Any automatic discard would precede the mapping acknowledgement.
            snapshot(&mut host, app, &peer, 7, 2);
            assert_eq!(read(), frame(7, Message::SnapshotReleased(desc(2).key())));
            assert!(host.leases.is_empty());
        });
    }

    #[test]
    fn pin_save_encodes_without_opening_an_editor_or_retiring_a_pin_request() {
        let (mut host, _peer) = host();
        cpui::doctest::update(|app| {
            let source = Overlay::fixture_for(desc(3)).unwrap();
            let mut pin = PinWindowState::from_overlay(
                PinOpenDto {
                    pin_id: 11,
                    title: String::new(),
                    snapshot_desc: Some(desc(3)),
                    text_snippet: None,
                    qr_payloads: vec![],
                },
                Some(source),
            )
            .unwrap();
            let mut ctx = cpui::Context::new(cpui::Theme::dark());
            let mut screen = cpui::Offscreen::new_transparent(320., 160., 1.).unwrap();
            ctx.input.push_shortcut(cpui::Shortcut::command('s'));
            let (id, _) = ctx.frame(&mut screen, &mut pin).file_dialog.unwrap();
            let dir = tempfile::tempdir().unwrap();
            let destination = dir.path().join("export.png");
            ctx.input.file_dialog = Some((id, vec![destination.clone()]));
            ctx.frame(&mut screen, &mut pin);
            host.pins.push(Panel {
                tag: 9,
                request: 7,
                view: pin,
            });
            host.pin_commands(app, Locale::En);
            assert_eq!(host.saving_pin, Some(9));
            assert!(host.editors.is_empty() && !host.detached);
            let job = host.encoding.take().unwrap();
            assert!(matches!(job.destination, Destination::Import));
            assert_eq!(
                job.prepared.dto.action,
                ipc::CaptureCommitAction::SavePng(Some(destination.to_str().unwrap().into()))
            );
            job.result
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let path = job.prepared.dto.sanitized_png_path.as_ref().unwrap();
            assert!(std::fs::read(path).unwrap().starts_with(b"\x89PNG"));
            // Substitute the authenticated client's acknowledgement.
            let (tx, result) = mpsc::channel();
            host.import = Some(result);
            tx.send(Ok(())).unwrap();
            host.poll_import(app).unwrap();
            assert!(host.saving_pin.is_none() && host.pins[0].view.is_open());
            let pin = &mut host.pins[0].view;
            let now = std::time::Instant::now();
            let mut saved = |ms| {
                ctx.input.time = Some(now + Duration::from_millis(ms));
                ctx.frame(&mut screen, pin);
                ctx.accessibility().nodes.iter().any(|(_, node)| {
                    matches!(
                        node.label().or(node.value()),
                        Some("PNG saved" | "PNG 已保存")
                    )
                })
            };
            assert!(saved(0), "save confirmation appears without hovering");
            assert!(saved(1500));
            assert!(!saved(2100));
            assert!(pin.is_open());
            pin.finish_png_save(Locale::En, true);
            pin.finish_png_save(Locale::En, false);
            ctx.input.time = Some(now + Duration::from_secs(5));
            ctx.frame(&mut screen, pin);
            assert_eq!(pin.notice, "Could not save PNG");
        });
    }

    #[test]
    fn busy_pin_edit_drains_rejected_handles_and_isolates_the_next_capture() {
        let (mut host, peer) = host();
        cpui::doctest::update(|app| {
            let source = Overlay::fixture_for(desc(1)).unwrap();
            let pin = PinWindowState::from_overlay(
                PinOpenDto {
                    pin_id: 7,
                    title: String::new(),
                    snapshot_desc: Some(desc(1)),
                    text_snippet: None,
                    qr_payloads: vec![],
                },
                Some(source),
            )
            .unwrap();
            host.editors.push(Panel {
                tag: 1,
                request: 7,
                view: pin.editor().unwrap(),
            });
            host.detached = true;
            host.receive(app, open(8, 2)).unwrap();
            assert_eq!(
                Control::read(&peer).unwrap(),
                frame(8, Message::Error(ipc::ErrorCode::Busy))
            );
            host.receive(app, frame(8, Message::QuickTranslateCapture))
                .unwrap();
            host.receive(app, frame(8, Message::CaptureRecall { offset: 0 }))
                .unwrap();
            for id in [2, 3] {
                snapshot(&mut host, app, &peer, 8, id);
                assert_eq!(
                    Control::read(&peer).unwrap(),
                    frame(8, Message::SnapshotReleased(desc(id).key()))
                );
            }
            host.receive(
                app,
                frame(
                    8,
                    Message::OverlayExport(ipc::CaptureCommitAction::CopyImage),
                ),
            )
            .unwrap();
            assert!(host.leases.is_empty() && !host.editors[0].view.has_outcome());
            host.close_overlay(app, true).unwrap();

            // An unclaimed lease for a pin with a different request must
            // survive both a partial cancellation and the next open.
            snapshot(&mut host, app, &peer, 9, 4);
            host.receive(app, open(10, 2)).unwrap();
            snapshot(&mut host, app, &peer, 10, 5);
            assert!(host.editors.is_empty());
            host.close_overlay(app, false).unwrap();
            assert_eq!(
                Control::read(&peer).unwrap(),
                frame(10, Message::SnapshotReleased(desc(5).key()))
            );
            assert_eq!(
                Control::read(&peer).unwrap(),
                frame(10, Message::OverlayClosed)
            );
            snapshot(&mut host, app, &peer, 10, 6);
            assert_eq!(
                Control::read(&peer).unwrap(),
                frame(10, Message::SnapshotReleased(desc(6).key()))
            );
            host.receive(app, open(11, 1)).unwrap();
            snapshot(&mut host, app, &peer, 11, 7);
            assert_eq!(host.editors[0].view.descriptor(), desc(7));
            host.receive(
                app,
                frame(
                    12,
                    Message::PinOpen(PinOpenDto {
                        pin_id: 12,
                        title: String::new(),
                        snapshot_desc: Some(desc(4)),
                        text_snippet: None,
                        qr_payloads: vec![],
                    }),
                ),
            )
            .unwrap();
            assert_eq!(host.pins[0].view.descriptor(), Some(desc(4)));
        });
    }

    #[test]
    fn failed_display_window_retires_the_whole_batch_once() {
        let (mut host, peer) = host();
        cpui::doctest::update(|app| {
            host.receive(app, open(9, 2)).unwrap();
            snapshot(&mut host, app, &peer, 9, 1);
            snapshot(&mut host, app, &peer, 9, 2);
            let error = cpui::Error::from(io::Error::other("output vanished"));
            for i in 0..2 {
                host.window_open_failed(host.editors[i].window(), &error);
            }
            assert_eq!(
                Control::read(&peer).unwrap(),
                frame(9, Message::Error(ipc::ErrorCode::Unsupported))
            );
            host.outcomes(app).unwrap();
            for id in [2, 1] {
                assert_eq!(
                    Control::read(&peer).unwrap(),
                    frame(9, Message::SnapshotReleased(desc(id).key()))
                );
            }
            assert!(host.editors.is_empty() && host.leases.is_empty());
            host.receive(app, open(10, 1)).unwrap();
            snapshot(&mut host, app, &peer, 10, 3);
            assert_eq!(host.editors[0].request, 10);
        });
    }

    #[test]
    fn png_save_only_closes_the_editor_for_the_chosen_destination() {
        let dir = tempfile::tempdir().unwrap();
        let chosen = dir.path().join("目标.png").to_str().unwrap().to_owned();
        for saved_path in [None, Some("other.png".into()), Some(chosen.clone())] {
            let (mut host, peer) = host();
            cpui::doctest::update(|app| {
                host.receive(app, open(9, 1)).unwrap();
                snapshot(&mut host, app, &peer, 9, 1);
                let editor = &mut host.editors[0].view;
                let prepared = editor
                    .export(ipc::CaptureCommitAction::SavePng(Some(chosen.clone())))
                    .unwrap();
                let crop = editor.selection();
                editor.saving();
                host.commit = Some((9, prepared));
                let completed = saved_path.as_ref() == Some(&chosen);
                host.receive(
                    app,
                    frame(
                        9,
                        Message::OverlayResult(ipc::OverlayResultDto {
                            message: "ok".into(),
                            event_id: None,
                            saved_path,
                            pasted_path: None,
                        }),
                    ),
                )
                .unwrap();
                assert_eq!(host.editors.is_empty(), completed);
                if !completed {
                    let editor = &host.editors[0].view;
                    assert!(!editor.exporting && !editor.notice.is_empty());
                    assert_eq!(editor.selection(), crop);
                }
            });
        }
    }

    #[test]
    fn failed_commit_and_import_preserve_annotations_until_success() {
        use crate::editor::Tool;
        use crisp_core::PointI32;
        use ipc::CaptureCommitAction::CopyImage;
        let (mut host, peer) = host();
        cpui::doctest::update(|app| {
            host.preferences.language = ipc::UiLanguageDto::ZhCn;
            host.receive(app, open(9, 1)).unwrap();
            snapshot(&mut host, app, &peer, 9, 1);
            let editor = &mut host.editors[0].view;
            editor.set_tool(Tool::Rect);
            editor.pointer_down(PointI32 { x: 2, y: 3 });
            editor.pointer_up(PointI32 { x: 9, y: 10 }).unwrap();
            let crop = editor.selection();
            let prepared = editor.export(CopyImage).unwrap();
            let path = prepared.dto.sanitized_png_path.clone().unwrap();
            let (tx, result) = mpsc::channel();
            tx.send(Ok(())).unwrap();
            host.encoding = Some(Encoding {
                request: 9,
                prepared,
                result,
                cancelled: false,
                destination: Destination::Agent,
            });
            editor.saving();
            host.finish_export(app).unwrap();
            assert!(matches!(
                Control::read(&peer).unwrap().message,
                Message::OverlayCommit(_)
            ));
            assert!(std::path::Path::new(&path).exists());
            assert!(host.editors[0].view.exporting);
            assert!(!host.close_requested(host.editors[0].window()));
            host.receive(app, frame(100, Message::Error(ipc::ErrorCode::Busy)))
                .unwrap();
            assert!(host.commit.is_some() && host.editors[0].view.exporting);
            host.receive(
                app,
                frame(9, Message::Error(ipc::ErrorCode::PermissionDenied)),
            )
            .unwrap();
            assert!(!std::path::Path::new(&path).exists());
            assert!(host.consumed);
            host.editors[0].view.make_private().unwrap();
            host.release_unused().unwrap();
            host.detach(9).unwrap();
            assert_eq!(
                Control::read(&peer).unwrap(),
                frame(9, Message::SnapshotReleased(desc(1).key()))
            );
            assert_eq!(
                Control::read(&peer).unwrap(),
                frame(9, Message::OverlayClosed)
            );
            for retry in 0..2 {
                let editor = &mut host.editors[0].view;
                assert!(!editor.exporting && editor.notice.contains("重试"));
                assert_eq!(editor.selection(), crop);
                assert_eq!(editor.document().layers().len(), 1);
                editor.undo();
                assert!(editor.document().layers().is_empty());
                editor.redo();
                editor.saving();
                let (tx, rx) = mpsc::channel();
                host.import = Some(rx);
                if retry == 0 {
                    tx.send(Err(io::Error::other("import failed"))).unwrap();
                } else {
                    host.receive(app, open(12, 1)).unwrap();
                    let id = (1 << 63) | 2;
                    snapshot(&mut host, app, &peer, 12, id);
                    host.receive(app, frame(12, Message::OverlayExport(CopyImage)))
                        .unwrap();
                    assert_eq!(host.editors.len(), 1);
                    tx.send(Ok(())).unwrap();
                    host.poll_import(app).unwrap();
                    assert!(host.import.is_some());
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while host.encoding.is_some() {
                        assert!(Instant::now() < deadline);
                        host.finish_export(app).unwrap();
                        thread::yield_now();
                    }
                    assert!(matches!(
                        Control::read(&peer).unwrap().message,
                        Message::OverlayCommit(_)
                    ));
                    host.receive(
                        app,
                        frame(
                            12,
                            Message::OverlayResult(ipc::OverlayResultDto {
                                message: "ok".into(),
                                event_id: None,
                                saved_path: None,
                                pasted_path: None,
                            }),
                        ),
                    )
                    .unwrap();
                    assert_eq!(
                        Control::read(&peer).unwrap(),
                        frame(12, Message::OverlayClosed)
                    );
                    assert_eq!(
                        Control::read(&peer).unwrap(),
                        frame(12, Message::SnapshotReleased(desc(id).key()))
                    );
                }
                host.poll_import(app).unwrap();
            }
            assert!(host.editors.is_empty() && host.leases.is_empty());
        });
    }

    #[test]
    fn activation_restores_every_pin() {
        let (mut host, _peer) = host();
        cpui::doctest::update(|app| {
            for id in [3, 4] {
                host.receive(
                    app,
                    frame(
                        id,
                        Message::PinOpen(PinOpenDto {
                            pin_id: id,
                            title: String::new(),
                            snapshot_desc: None,
                            text_snippet: Some("text".into()),
                            qr_payloads: vec![],
                        }),
                    ),
                )
                .unwrap();
            }
            for pin in &mut host.pins {
                pin.view.set_click_through(true);
            }
            host.receive(app, frame(0, Message::Activate)).unwrap();
            assert_eq!(host.pins.len(), 2);
            assert!(host.pins.iter().all(|pin| !pin.view.click_through()));
        });
    }
}
