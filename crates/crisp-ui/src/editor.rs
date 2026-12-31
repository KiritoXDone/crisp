//! One immutable display lease, one signed-physical-pixel session, one edit history.
//! The crop lives in CaptureSession until export. Resizing it never moves a
//! document tile or adds hundreds of pointer events to the undo stack.
mod beautify;
pub(crate) use beautify::PRESETS;
pub use beautify::{BeautifyBar, Watermark};
pub(crate) mod capsule;
mod color;
mod export;
pub use export::PreparedCommit;
mod probe;
mod record;
pub use probe::ElementProbe;
pub(crate) use record::record_formats;
#[cfg(any(
    feature = "hardware-mp4",
    all(target_os = "linux", feature = "linux-ffmpeg")
))]
pub use record::{install_audio_probe, install_mp4_probe};
mod translate;
mod view;
pub(crate) use color::opaque_bgra;
pub use color::{ColorFormat, hsl, oklch};
pub use view::TOOLS;

use crate::{
    i18n::{self, Locale},
    overlay::{Drag, Overlay},
};
use cpui::{Color, Options, Rect};
use crisp_capture::{
    BgraFrame, Candidate, CaptureSession, Detection, Direction, Monitor, detect_edge_boxes,
};
use crisp_core::{PointI32, RectI32, SizeU32};
use crisp_document::{
    self as doc, AnnotationDocument, Command, ExportInput, PointerSample, Primitive, Snapshot,
    Style, VisibleTileCache, export_secure_beautified,
};
use crisp_ipc::{
    CaptureCommitAction, OverlayCommitDto, PiiBoxDto, ReadOnlySnapshot, SnapshotDesc,
    UiPreferencesDto, UiSnapMode, UiThemeDto, WindowCandidateDto,
};
use std::{
    io,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Select,
    Rect,
    Ellipse,
    Line,
    Arrow,
    CurvedArrow,
    FreehandPen,
    Highlighter,
    Text,
    NumberedStep,
    Mosaic,
    GaussianBlur,
    Spotlight,
    RedactBox,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorOutcome {
    Customize,
    Commit(CaptureCommitAction),
    AutoRedactPii,
    ScanQr,
    StartScroll { region: RectI32 },
    StartRecord(crisp_ipc::RecordStartOptionsDto),
    QuickTranslate,
    Cancel,
}

struct Stroke {
    start: PointI32,
    end: PointI32,
    samples: Vec<PointerSample>,
}

enum Gesture {
    Select {
        drag: Drag,
        click: bool,
        previous: Option<RectI32>,
        start: PointI32,
    },
    Draw(Stroke),
}

#[derive(Default)]
struct TextEntry {
    at: Option<PointI32>,
    value: String,
}

/// Agent-selected behavior for the matching leased overlay only.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum CaptureIntent {
    #[default]
    Standard,
    ScrollSelect,
    RecordSelect,
    QuickTranslate,
    Recall {
        offset: u16,
    },
}

impl CaptureIntent {
    fn select_only(self) -> bool {
        matches!(
            self,
            Self::QuickTranslate | Self::RecordSelect | Self::ScrollSelect
        )
    }
}

pub struct EditorOverlay {
    intent: CaptureIntent,
    live: Option<record::Launch>,
    translation: translate::Translation,
    ocr_setup: Option<(crate::pack_setup::Setup, EditorOutcome)>,
    pub beautify: BeautifyBar,
    source: Overlay,
    image_editor: bool,
    viewport: Rect,
    session: CaptureSession,
    probe: Option<probe::Probe>,
    snap_mode: UiSnapMode,
    pub(crate) snap_toggled: bool,
    windows: Vec<WindowCandidateDto>,
    document: AnnotationDocument,
    tiles: VisibleTileCache,
    filter_preview: Option<AnnotationDocument>,
    pointer: PointI32,
    last_click: Option<(Instant, PointI32)>,
    shift: bool,
    gesture: Option<Gesture>,
    tool: Tool,
    toolbar: capsule::Toolbar,
    toolbar_revision: u64,
    theme: UiThemeDto,
    language: Option<crisp_ipc::UiLanguageDto>,
    locale: Locale,
    chrome: capsule::Chrome,
    more: bool,
    style_options: bool,
    text: TextEntry,
    style: Style,
    // Store the chosen sRGB value separately from pen/highlighter settings.
    mask_rgb: u32,
    mask_input: Option<String>,
    implicit_selection: bool,
    format: ColorFormat,
    copied_until: Option<Duration>,
    tooltip_at: Option<(capsule::Button, Duration)>,
    started: Instant,
    dirty: Vec<Rect>,
    painted: Option<view::Hud>,
    outcome: Option<EditorOutcome>,
    pub(crate) save_png: crate::png_save::PngSave,
    pub(crate) notice: String,
    pub(crate) exporting: bool,
}

fn inclusive(a: PointI32, b: PointI32) -> RectI32 {
    RectI32 {
        origin: PointI32 {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
        },
        size: SizeU32 {
            width: a.x.abs_diff(b.x) + 1,
            height: a.y.abs_diff(b.y) + 1,
        },
    }
}

fn last(r: RectI32) -> PointI32 {
    let end = r.end().expect("validated monitor bounds");
    PointI32 {
        x: end.x - 1,
        y: end.y - 1,
    }
}

impl EditorOverlay {
    pub fn new(
        desc: SnapshotDesc,
        source: ReadOnlySnapshot,
        windows: Vec<WindowCandidateDto>,
    ) -> io::Result<Self> {
        Self::from_overlay(Overlay::new(desc, source)?, windows)
    }

    pub fn from_overlay(source: Overlay, windows: Vec<WindowCandidateDto>) -> io::Result<Self> {
        let d = source.desc();
        let bounds = RectI32 {
            origin: d.physical_origin,
            size: SizeU32 {
                width: d.width,
                height: d.height,
            },
        };
        let monitor = Monitor {
            bounds,
            scale: d.scale,
            color_space: d.color_space,
        };
        let session = CaptureSession::new(vec![monitor], probe::TIMEOUT)
            .ok_or_else(|| io::Error::other("invalid display"))?;
        let chrome = capsule::Chrome::new(UiThemeDto::System, crate::theme::night_flight());
        let mut editor = Self {
            intent: CaptureIntent::Standard,
            live: None,
            translation: Default::default(),
            ocr_setup: None,
            beautify: BeautifyBar::default(),
            image_editor: source.synthetic(),
            viewport: source.bounds(),
            source,
            session,
            probe: None,
            snap_mode: UiSnapMode::Smart,
            snap_toggled: false,
            windows,
            document: AnnotationDocument::new(bounds).map_err(io::Error::other)?,
            filter_preview: None,
            tiles: VisibleTileCache::new(8 * 1024 * 1024).map_err(io::Error::other)?,
            pointer: bounds.origin,
            last_click: None,
            shift: false,
            gesture: None,
            tool: Tool::Select,
            toolbar: capsule::Toolbar::new(&UiPreferencesDto::default()),
            toolbar_revision: 0,
            theme: UiThemeDto::System,
            language: None,
            locale: Locale::En,
            chrome,
            more: false,
            style_options: false,
            text: TextEntry::default(),
            style: Style::default(),
            mask_rgb: 0,
            mask_input: None,
            implicit_selection: false,
            format: ColorFormat::Hex,
            copied_until: None,
            tooltip_at: None,
            started: Instant::now(),
            dirty: vec![],
            painted: None,
            outcome: None,
            save_png: Default::default(),
            notice: String::new(),
            exporting: false,
        };
        editor.set_color([242, 73, 85]);
        Ok(editor)
    }

    pub(crate) fn holds_lease(&self, desc: SnapshotDesc) -> bool {
        self.descriptor() == desc && self.source.shared()
    }

    pub(crate) fn make_private(&mut self) -> io::Result<()> {
        self.source.make_private()
    }

    pub(crate) fn saving(&mut self) {
        self.exporting = true;
        self.notice = i18n::t(self.locale, "正在导出…", "Exporting…").into();
    }

    pub(crate) fn export_failed(&mut self) {
        self.exporting = false;
        self.notice = i18n::t(
            self.locale,
            "导出失败，标注已保留。请重试保存或复制。",
            "Export failed. Edits kept. Retry Save or Copy.",
        )
        .into();
    }

    pub fn set_capture_intent(&mut self, intent: CaptureIntent) {
        if self.intent != intent {
            self.live = None;
            self.clear_translation();
            self.notice.clear();
            self.more = false;
            self.beautify.open = false;
            self.style_options = false;
        }
        self.intent = intent;
        match intent {
            CaptureIntent::Standard => {}
            CaptureIntent::ScrollSelect | CaptureIntent::RecordSelect => {
                self.set_tool(Tool::Select);
                self.notice = if intent == CaptureIntent::ScrollSelect {
                    i18n::t(
                        self.locale,
                        "框选滚动长截图区域 · Esc 取消",
                        "Select a scrolling region · Esc to cancel",
                    )
                } else {
                    i18n::t(
                        self.locale,
                        "框选录屏区域 · Esc 取消",
                        "Select a region to record · Esc to cancel",
                    )
                }
                .into();
            }
            CaptureIntent::QuickTranslate => {
                self.set_tool(Tool::Select);
                self.notice = i18n::t(
                    self.locale,
                    "框选翻译区域 · 按 Esc 关闭",
                    "Select a region to translate · Esc to close",
                )
                .into();
            }
            CaptureIntent::Recall { offset } => {
                self.edit_image();
                self.notice = if offset == 0 {
                    i18n::t(
                        self.locale,
                        "最近一次截图 · 可编辑",
                        "Latest capture · ready to edit",
                    )
                    .into()
                } else {
                    format!(
                        "{} #{} · {}",
                        i18n::t(self.locale, "最近截图", "Recent capture"),
                        u32::from(offset) + 1,
                        i18n::t(self.locale, "可编辑", "ready to edit")
                    )
                };
            }
        }
    }

    pub(crate) fn edit_image(&mut self) {
        self.image_editor = true;
        self.select_monitor();
    }

    pub fn options(&self) -> Options {
        self.source
            .window_options(self.image_editor, cfg!(windows))
            .appearance(crate::settings::appearance(self.theme))
    }
    pub fn descriptor(&self) -> SnapshotDesc {
        self.source.desc()
    }
    pub fn document(&self) -> &AnnotationDocument {
        &self.document
    }
    pub fn selection(&self) -> Option<RectI32> {
        self.session.selection()
    }
    /// A suggested window or the fallback canvas for a drawing shortcut
    /// is not consent to run recognition on the whole display.
    pub(crate) fn recognition_region(&self) -> Option<RectI32> {
        let region = self.selection()?;
        (!self.implicit_selection
            && self.candidate().is_none()
            && self.gesture.is_none()
            && region.size.width > 1
            && region.size.height > 1
            && self.document.canvas().intersection(region) == Some(region))
        .then_some(region)
    }

    pub(crate) fn require_recognition_region(&mut self) -> Option<RectI32> {
        self.recognition_region().or_else(|| {
            self.notice = i18n::t(self.locale, "请先框选区域", "Select an area first").into();
            None
        })
    }

    pub fn candidate(&self) -> Option<Candidate> {
        self.session.candidate()
    }
    pub fn candidates(&self) -> &[Candidate] {
        self.session.candidates()
    }
    pub fn has_outcome(&self) -> bool {
        self.outcome.is_some()
    }

    // Only user actions in this editor can open an install prompt. A CLI
    // import may use the same export machinery without an interactive window.
    fn request_ocr(&mut self, action: EditorOutcome) {
        if let Some(setup) = crate::pack_setup::Setup::needed() {
            self.notice.clear();
            self.ocr_setup = Some((setup, action));
        } else {
            self.outcome = Some(action);
        }
    }
    pub(crate) fn commit_import(&mut self, action: CaptureCommitAction) {
        self.outcome = Some(EditorOutcome::Commit(action));
    }

    pub fn take_outcome(&mut self) -> Option<EditorOutcome> {
        self.outcome.take()
    }
    pub fn full_draws(&self) -> usize {
        self.source.full_draws()
    }

    fn clamp(&self, p: PointI32) -> PointI32 {
        let canvas = self.document.canvas();
        let end = last(canvas);
        PointI32 {
            x: p.x.clamp(canvas.origin.x, end.x),
            y: p.y.clamp(canvas.origin.y, end.y),
        }
    }

    fn local(&self, p: PointI32) -> (f32, f32) {
        let o = self.document.canvas().origin;
        ((p.x - o.x) as f32, (p.y - o.y) as f32)
    }

    // Both endpoints are inclusive. Limit the common extent before applying
    // signs so neither clipping nor a negative monitor origin moves the anchor.
    fn square(&self, start: PointI32, end: PointI32) -> PointI32 {
        let canvas = self.document.canvas();
        let hi = last(canvas);
        let lo = canvas.origin;
        let extent = start.x.abs_diff(end.x).max(start.y.abs_diff(end.y));
        let left = end.x < start.x || start.x == hi.x;
        let up = end.y < start.y || start.y == hi.y;
        let side = extent
            .min(start.x.abs_diff(if left { lo.x } else { hi.x }))
            .min(start.y.abs_diff(if up { lo.y } else { hi.y })) as i32;
        PointI32 {
            x: start.x + if left { -side } else { side },
            y: start.y + if up { -side } else { side },
        }
    }

    fn snap_angle(&self, start: PointI32, end: PointI32) -> PointI32 {
        let (dx, dy) = (f64::from(end.x - start.x), f64::from(end.y - start.y));
        let step = std::f64::consts::PI / 12.;
        let (sin, cos) = ((dy.atan2(dx) / step).round() * step).sin_cos();
        let canvas = self.document.canvas();
        let hi = last(canvas);
        // Shorten along the snapped ray. Clamping x and y independently
        // would bend the line at the display edge.
        let mut length = dx.hypot(dy);
        for (v, at, lo, hi) in [
            (cos, start.x, canvas.origin.x, hi.x),
            (sin, start.y, canvas.origin.y, hi.y),
        ] {
            if v.abs() > 1e-10 {
                let limit = if v < 0. { lo } else { hi };
                length = length.min(f64::from(at.abs_diff(limit)) / v.abs());
            }
        }
        PointI32 {
            x: start.x + (length * cos).round() as i32,
            y: start.y + (length * sin).round() as i32,
        }
    }

    fn physical(&self, (x, y): (f32, f32)) -> PointI32 {
        let o = self.document.canvas().origin;
        self.clamp(PointI32 {
            x: o.x.saturating_add(x.floor() as i32),
            y: o.y.saturating_add(y.floor() as i32),
        })
    }

    fn rect(&self, r: RectI32) -> Rect {
        let (x, y) = self.local(r.origin);
        Rect::new(x, y, r.size.width as f32, r.size.height as f32)
    }

    fn active_snap_mode(&self) -> UiSnapMode {
        match (self.snap_mode, self.snap_toggled) {
            (mode, false) => mode,
            (UiSnapMode::Off, true) => UiSnapMode::Smart,
            (_, true) => UiSnapMode::Off,
        }
    }

    fn clear_hover(&mut self) {
        self.session.clear_hover();
        if let Some(probe) = &self.probe {
            probe.cancel();
        }
    }

    pub(crate) fn set_snap_toggled(&mut self, toggled: bool) {
        if self.snap_toggled != toggled {
            self.snap_toggled = toggled;
            self.clear_hover();
        }
    }

    fn toggle_snap(&mut self) {
        if !self.image_editor
            && self.tool == Tool::Select
            && self.gesture.is_none()
            && (self.candidate().is_some() || self.selection().is_none())
        {
            self.set_snap_toggled(!self.snap_toggled);
            self.hover(self.pointer);
        }
    }

    fn frozen_frame(&self) -> Option<BgraFrame<'_>> {
        BgraFrame::new(
            self.document.canvas().size,
            self.descriptor().stride as usize,
            self.source.bytes(),
        )
    }

    pub fn hover(&mut self, p: PointI32) -> Option<Candidate> {
        if self.gesture.is_some() {
            return None;
        }
        if self.pointer == p && self.candidate().is_some() {
            return self.candidate();
        }
        self.pointer = self.clamp(p);
        let mode = self.active_snap_mode();
        if mode == UiSnapMode::Off || (self.selection().is_some() && self.candidate().is_none()) {
            return None;
        }
        let now = Instant::now();
        // Frozen desktop enumeration is front to back. Never offer an
        // occluded window, or clip the native target at a display seam.
        let target = self
            .windows
            .iter()
            .find(|w| w.bounds.contains(p))
            .map(|w| (w.id, w.bounds));
        if mode == UiSnapMode::Window {
            if let Some((_, bounds)) = target {
                return self.session.hover_window(p, now, bounds);
            }
            self.session.clear_hover();
            return None;
        }
        let id = self.session.begin_snap(p, now, target)?;
        if let Some(frame) = self.frozen_frame() {
            for edge in detect_edge_boxes(frame, self.document.canvas().origin, p) {
                self.session.offer(id, edge, now);
            }
        }
        if let Some(probe) = &self.probe {
            probe.submit(id, p, now, target);
        }
        self.candidate()
    }

    fn lock(&mut self, bounds: RectI32) {
        self.session.begin_drag(bounds.origin, None);
        self.session.drag_to(last(bounds));
        self.session.end_drag();
    }

    pub fn select_monitor(&mut self) {
        self.implicit_selection = false;
        self.lock(self.document.canvas());
    }

    pub fn nudge(&mut self, direction: Direction, shift: bool) -> Option<RectI32> {
        if self.gesture.is_none() {
            self.last_click = None;
            let before = self.selection();
            let suggested = self.implicit_selection || self.candidate().is_some();
            let after = self.session.nudge(direction, shift);
            // A clamped arrow key must not authorize a scan of an implicit full screen.
            self.implicit_selection = suggested && before == after;
            after
        } else {
            self.selection()
        }
    }

    pub fn apply_preferences(&mut self, prefs: &UiPreferencesDto) {
        if self.snap_mode != prefs.controls.snap_mode {
            self.snap_mode = prefs.controls.snap_mode;
            self.snap_toggled = false;
            self.clear_hover();
        }
        self.theme = prefs.theme;
        self.language = Some(prefs.language);
        self.locale = i18n::resolve_locale(prefs.language);
        self.toolbar = capsule::Toolbar::new(prefs);
        self.toolbar_revision = self.toolbar_revision.wrapping_add(1);
    }

    pub fn visible_tools(&self) -> &[(Tool, &'static str)] {
        &self.toolbar.tools
    }

    pub fn tool(&self) -> Tool {
        self.tool
    }

    pub fn set_tool(&mut self, tool: Tool) {
        if self.gesture.is_some() {
            return;
        }
        if tool != Tool::Select && (self.selection().is_none() || self.candidate().is_some()) {
            self.implicit_selection = true;
            self.lock(self.selection().unwrap_or(self.document.canvas()));
        }
        self.tool = tool;
        self.mask_input = None;
        self.last_click = None;
        self.more = false;
        self.beautify.open = false;
        self.style_options = false;
    }

    pub fn set_color(&mut self, [r, g, b]: [u8; 3]) {
        if self.tool == Tool::RedactBox {
            self.mask_rgb = u32::from_be_bytes([0, r, g, b]);
        } else {
            self.style.color = [b, g, r, 255];
        }
    }

    pub(crate) fn mask_style(&self) -> Style {
        Style {
            color: opaque_bgra(self.mask_rgb),
            ..self.style
        }
    }

    fn active_style(&self) -> Style {
        if self.tool == Tool::RedactBox {
            self.mask_style()
        } else {
            self.style
        }
    }

    pub fn set_stroke_width(&mut self, width: u16) {
        self.style.stroke_width = width.clamp(1, 64);
    }

    pub fn picked_color(&self) -> String {
        let rgb = self.source.sample(self.local(self.pointer));
        self.format.format(rgb)
    }

    pub fn cycle_color(&mut self) {
        self.format = self.format.next();
        self.copied_until = None;
    }

    pub fn pointer_down(&mut self, p: PointI32) {
        self.pointer_down_at(p, Instant::now());
    }

    fn pointer_down_at(&mut self, p: PointI32, now: Instant) {
        if self.gesture.is_some() || self.text.at.is_some() || self.translation.pending() {
            return;
        }
        self.clear_translation();
        let p = self.clamp(p);
        self.notice.clear();
        let last_click = self.last_click.take();
        if self.tool == Tool::Select {
            let click = match self.hover(p) {
                // A stray click must neither send the display to OCR nor lock
                // a one-pixel crop that prevents the next hover from snapping.
                Some(c)
                    if self.intent == CaptureIntent::QuickTranslate
                        && c.source == Detection::Display =>
                {
                    self.clear_hover();
                    false
                }
                candidate => candidate.is_some(),
            };
            let previous = self.selection().filter(|_| self.candidate().is_none());
            let r = previous
                .map(|r| self.rect(r))
                .unwrap_or(Rect::new(0., 0., 0., 0.));
            let drag = Drag::begin(r, self.local(p));
            if !self.intent.select_only()
                && !drag.handle
                && previous.is_some_and(|crop| crop.contains(p))
            {
                if let Some((at, point)) = last_click
                    && now.saturating_duration_since(at) <= Duration::from_millis(350)
                    && f64::from(point.x.abs_diff(p.x)).hypot(f64::from(point.y.abs_diff(p.y)))
                        <= 5.
                {
                    self.outcome = Some(EditorOutcome::Commit(CaptureCommitAction::CopyImage));
                    return;
                }
                // Leave the locked crop intact until this press becomes a drag.
                self.last_click = Some((now, p));
            } else if !click && self.selection().is_some() {
                self.session.begin_drag(self.physical(drag.fixed), None);
                self.session
                    .drag_to(self.physical(drag.endpoint(self.local(p))));
            }
            self.gesture = Some(Gesture::Select {
                drag,
                previous,
                click,
                start: p,
            });
        } else if self.tool == Tool::Text {
            self.pointer = p;
            self.text.at = Some(p);
        } else {
            self.gesture = Some(Gesture::Draw(Stroke {
                start: p,
                end: p,
                samples: Vec::new(),
            }));
            self.pointer_move(p);
        }
    }

    pub fn pointer_move(&mut self, p: PointI32) {
        let p = self.clamp(p);
        let Some(mut gesture) = self.gesture.take() else {
            if self.tool == Tool::Select {
                self.hover(p);
            } else {
                self.pointer = p;
            }
            return;
        };
        self.pointer = p;
        match &mut gesture {
            Gesture::Select {
                drag, click, start, ..
            } => {
                if p != *start
                    && (std::mem::take(click)
                        || self.last_click.take().is_some()
                        || self.selection().is_none())
                {
                    self.session.begin_drag(*start, None);
                }
                let end = self.physical(drag.endpoint(self.local(p)));
                self.session
                    .drag_to(if self.shift && drag.moves_both_axes() {
                        self.square(self.physical(drag.fixed), end)
                    } else {
                        end
                    });
            }
            Gesture::Draw(stroke) => {
                let p = match self.tool {
                    Tool::Rect | Tool::Ellipse | Tool::Spotlight if self.shift => {
                        self.square(stroke.start, p)
                    }
                    Tool::Line | Tool::Arrow | Tool::CurvedArrow if self.shift => {
                        self.snap_angle(stroke.start, p)
                    }
                    _ => p,
                };
                if matches!(self.tool, Tool::FreehandPen | Tool::Highlighter) {
                    let pad = f32::from(self.style.stroke_width) * 1.5 + 2.;
                    self.segment_damage(stroke.end, p, pad);
                    stroke.samples.push(PointerSample {
                        position: p,
                        time_us: self.started.elapsed().as_micros() as u64,
                        pressure: u16::MAX,
                    });
                } else if matches!(
                    self.tool,
                    Tool::Mosaic | Tool::GaussianBlur | Tool::RedactBox
                ) {
                    let new = inclusive(stroke.start, p);
                    let old = inclusive(stroke.start, stroke.end);
                    if stroke.start == stroke.end {
                        self.dirty.push(self.rect(old));
                    }
                    for strip in doc::selection_damage(old, new) {
                        self.dirty.push(self.rect(strip));
                    }
                    if let Some(effect) = self.filter()
                        && let Err(e) = self.preview_filter(new, effect)
                    {
                        self.notice = e.to_string();
                    }
                } else {
                    self.preview_damage(stroke.start, stroke.end);
                    self.preview_damage(stroke.start, p);
                }
                stroke.end = p;
            }
        }
        self.gesture = Some(gesture);
    }

    fn cancel_gesture(&mut self) {
        self.last_click = None;
        self.filter_preview = None;
        match self.gesture.take() {
            Some(Gesture::Select { previous, .. }) => {
                self.session.end_drag();
                if let Some(previous) = previous {
                    self.lock(previous);
                }
            }
            Some(Gesture::Draw(stroke)) => match self.tool {
                Tool::FreehandPen | Tool::Highlighter => {
                    let pad = f32::from(self.style.stroke_width) * 1.5 + 2.;
                    let mut previous = stroke.start;
                    for sample in stroke.samples {
                        self.segment_damage(previous, sample.position, pad);
                        previous = sample.position;
                    }
                }
                Tool::Mosaic | Tool::GaussianBlur | Tool::RedactBox => {
                    self.dirty
                        .push(self.rect(inclusive(stroke.start, stroke.end)));
                }
                _ => self.preview_damage(stroke.start, stroke.end),
            },
            None => {}
        }
    }

    pub fn pointer_up(&mut self, p: PointI32) -> Result<(), doc::Error> {
        if self.pointer != self.clamp(p) {
            self.pointer_move(p);
        }
        match self.gesture.take() {
            Some(Gesture::Select { click, .. }) => {
                self.implicit_selection = false;
                if click {
                    self.session.lock_hover();
                } else {
                    self.session.end_drag();
                }
                if self
                    .selection()
                    .is_some_and(|r| r.size.width > 1 && r.size.height > 1)
                {
                    match self.intent {
                        CaptureIntent::QuickTranslate => {
                            self.request_ocr(EditorOutcome::QuickTranslate)
                        }
                        CaptureIntent::ScrollSelect | CaptureIntent::RecordSelect => {
                            self.start_live(self.intent)
                        }
                        _ => {}
                    }
                }
            }
            Some(Gesture::Draw(stroke)) => {
                self.filter_preview = None;
                if stroke.samples.is_empty() {
                    self.preview_damage(stroke.start, stroke.end);
                }
                self.finish(stroke)?;
            }
            None => {}
        }
        Ok(())
    }

    fn filter(&self) -> Option<Primitive> {
        match self.tool {
            Tool::Mosaic => Some(Primitive::Mosaic {
                block_size: self.style.stroke_width * 4,
            }),
            Tool::GaussianBlur => Some(Primitive::GaussianBlur {
                radius: self.style.stroke_width as u8,
            }),
            _ => None,
        }
    }

    // Filters read the original revision and enabled masks only. A separate
    // transient scene leaves the real undo/redo cursor untouched.
    fn preview_filter(&mut self, bounds: RectI32, primitive: Primitive) -> Result<(), doc::Error> {
        if self.filter_preview.is_none() {
            let mut preview = AnnotationDocument::new(self.document.canvas())?;
            for layer in self.document.layers() {
                if matches!(layer.primitive, Primitive::RedactBox { enabled: true, .. }) {
                    preview.apply(Command::Add {
                        bounds: layer.bounds,
                        primitive: layer.primitive.clone(),
                        style: layer.style,
                    })?;
                }
            }
            self.filter_preview = Some(preview);
        } else if let Some(preview) = &mut self.filter_preview {
            preview.undo();
        }
        self.filter_preview.as_mut().unwrap().apply(Command::Add {
            bounds,
            primitive,
            style: self.style,
        })?;
        Ok(())
    }

    fn finish(&mut self, stroke: Stroke) -> Result<(), doc::Error> {
        let Stroke {
            start: from,
            end: to,
            samples,
        } = stroke;
        let mut bounds = inclusive(from, to);
        let mut style = self.style;
        let primitive = match self.tool {
            Tool::Select | Tool::Text => return Ok(()),
            Tool::Rect => Primitive::Rect,
            Tool::Ellipse => Primitive::Ellipse,
            Tool::Line => Primitive::Line { from, to },
            Tool::Arrow => Primitive::Arrow { from, to },
            Tool::CurvedArrow => {
                let dx = to.x - from.x;
                let dy = to.y - from.y;
                let control = self.clamp(PointI32 {
                    x: (from.x + dx / 2).saturating_sub(dy / 3),
                    y: (from.y + dy / 2).saturating_add(dx / 3),
                });
                bounds = enclosing(bounds, control);
                Primitive::CurvedArrow { from, control, to }
            }
            Tool::FreehandPen | Tool::Highlighter => {
                for sample in &samples {
                    bounds = enclosing(bounds, sample.position);
                }
                if self.tool == Tool::Highlighter {
                    style.stroke_width = style.stroke_width.saturating_mul(3);
                    Primitive::Highlighter(samples.into())
                } else {
                    Primitive::FreehandPen(samples.into())
                }
            }
            Tool::NumberedStep => {
                let n = self
                    .document
                    .layers()
                    .iter()
                    .filter_map(|l| match l.primitive {
                        Primitive::NumberedStep(n) => Some(n),
                        _ => None,
                    })
                    .max()
                    .unwrap_or(0);
                let radius = i32::from(style.stroke_width) + 12;
                bounds = inclusive(
                    self.clamp(PointI32 {
                        x: to.x.saturating_sub(radius),
                        y: to.y.saturating_sub(radius),
                    }),
                    self.clamp(PointI32 {
                        x: to.x.saturating_add(radius),
                        y: to.y.saturating_add(radius),
                    }),
                );
                Primitive::NumberedStep(n + 1)
            }
            Tool::Mosaic | Tool::GaussianBlur => self.filter().unwrap(),
            Tool::Spotlight => {
                style.color[3] = 120;
                Primitive::Spotlight
            }
            Tool::RedactBox => return self.redact(bounds),
        };
        self.add(bounds, primitive, style)
    }

    pub fn text_buffer(&mut self) -> &mut String {
        &mut self.text.value
    }

    pub fn commit_text(&mut self) -> Result<(), doc::Error> {
        let Some(at) = self.text.at else {
            return Ok(());
        };
        if !self.text.value.is_empty() {
            let font_size = 14 + 3 * self.style.stroke_width;
            let end = last(self.document.canvas());
            let size = u32::from(font_size);
            let columns = self
                .text
                .value
                .lines()
                .map(|line| line.chars().count())
                .max()
                .unwrap_or(1)
                .max(1);
            let width = size
                .saturating_mul(columns as u32)
                .min(end.x.abs_diff(at.x) + 1);
            let lines: usize = self
                .text
                .value
                .lines()
                .map(|line| {
                    line.chars()
                        .count()
                        .max(1)
                        .div_ceil((width / size).max(1) as usize)
                })
                .sum();
            let height = size
                .saturating_mul(lines.max(1) as u32)
                .min(end.y.abs_diff(at.y) + 1);
            self.add(
                RectI32 {
                    origin: at,
                    size: SizeU32 { width, height },
                },
                Primitive::Text {
                    text: self.text.value.as_str().into(),
                    font_size,
                },
                self.style,
            )?;
        }
        self.text = TextEntry::default();
        Ok(())
    }

    fn mask() -> Primitive {
        Primitive::RedactBox {
            enabled: true,
            label: None,
        }
    }

    fn redact(&mut self, bounds: RectI32) -> Result<(), doc::Error> {
        if let Some(inside) = self.selection().and_then(|r| bounds.intersection(r)) {
            self.add(inside, Self::mask(), self.mask_style())?;
        }
        Ok(())
    }

    /// Map full-snapshot detections to the current, committed selection.
    pub fn auto_redact(&mut self, boxes: &[PiiBoxDto]) -> Result<usize, doc::Error> {
        self.auto_redact_region(self.document.canvas(), self.mask_style(), boxes)
    }

    /// Worker results are normalized to the original request's crop. Never
    /// reinterpret them relative to a later crop or an overlay's logical size.
    pub(crate) fn auto_redact_region(
        &mut self,
        source: RectI32,
        mut style: Style,
        boxes: &[PiiBoxDto],
    ) -> Result<usize, doc::Error> {
        let Some(clip) = self
            .recognition_region()
            .and_then(|r| source.intersection(r))
        else {
            return Ok(0);
        };
        style.color[3] = 255;
        let axis = |offset: i32, size: u32, start: f64, extent: f64| {
            let end = start + extent;
            if !start.is_finite() || !end.is_finite() || extent <= 0. || start >= 1. || end <= 0. {
                return None;
            }
            let lo = (start.max(0.) * f64::from(size)).floor() as u32;
            let hi = (end.min(1.) * f64::from(size)).ceil() as u32;
            Some((offset.checked_add_unsigned(lo)?, hi.checked_sub(lo)?))
        };
        let batch: Vec<_> = boxes
            .iter()
            .filter_map(|b| {
                let (x, width) = axis(source.origin.x, source.size.width, b.x, b.w)?;
                let (y, height) = axis(source.origin.y, source.size.height, b.y, b.h)?;
                let bounds = RectI32 {
                    origin: PointI32 { x, y },
                    size: SizeU32 { width, height },
                };
                Some((bounds.intersection(clip)?, Self::mask(), style))
            })
            .collect();
        let count = batch.len();
        if count > 0 {
            let change = self.document.apply(Command::AddBatch(batch))?;
            self.coverage_damage(change);
        }
        Ok(count)
    }

    fn add(
        &mut self,
        bounds: RectI32,
        primitive: Primitive,
        style: Style,
    ) -> Result<(), doc::Error> {
        let change = self.document.apply(Command::Add {
            bounds,
            primitive,
            style,
        })?;
        self.changed(change);
        Ok(())
    }

    fn changed(&mut self, change: doc::Change) {
        if let Some(strips) = self.outline_damage() {
            self.dirty.extend(strips);
            return;
        }
        self.coverage_damage(change);
    }

    fn coverage_damage(&mut self, change: doc::Change) {
        for r in change.dirty {
            self.dirty.push(self.rect(r));
        }
    }

    pub fn undo(&mut self) {
        // Outline tools add one layer. A mask batch uses the document's
        // complete damage, including any changes to filter halos.
        let strips = self.outline_damage();
        if let Some(change) = self.document.undo() {
            if let Some(strips) = strips {
                self.dirty.extend(strips);
            } else {
                self.coverage_damage(change);
            }
        }
    }

    pub fn redo(&mut self) {
        if let Some(change) = self.document.redo() {
            self.changed(change);
        }
    }
}

fn snapshot(source: &Overlay, canvas: RectI32) -> Result<Snapshot<'_>, doc::Error> {
    let d = source.desc();
    Snapshot::new(
        canvas,
        d.stride as usize,
        d.format,
        d.color_space,
        d.generation.0,
        source.bytes(),
    )
}

fn enclosing(r: RectI32, p: PointI32) -> RectI32 {
    let end = last(r);
    inclusive(
        PointI32 {
            x: r.origin.x.min(p.x),
            y: r.origin.y.min(p.y),
        },
        PointI32 {
            x: end.x.max(p.x),
            y: end.y.max(p.y),
        },
    )
}
