//! Frameless, non-activating pins. The native surface and the source mapping
//! have the same lifetime. Zoom never expands a pin into a full-size bitmap.
mod annotate;
mod controls;
mod file;
use crate::{
    editor::{EditorOverlay, PreparedCommit},
    overlay::Overlay,
};
use cpui::Shortcut;
use cpui::{App, Color, Font, Frame, Key, Options, Rect, Ui};
use crisp_core::SizeU32;
use crisp_document::Image;
use crisp_ipc::{
    Message, OcrHighlightDto, PinFileDto, PinOpenDto, QrDto, ReadOnlySnapshot, SnapshotDesc,
};
use crisp_ipc::{PinLayoutDto, PinWorkspaceRequest, PinWorkspaceResponse, TranslatedBlockDto};
use crisp_platform::DragOutRequest;
pub use file::format_file_size;
use std::{
    io,
    time::{Duration, Instant},
};

pub enum PinContent {
    Snapshot(Box<Overlay>),
    Rendered(Image),
    Snippet(String),
    File(PinFileDto),
}

impl PinContent {
    fn pixels(&self) -> Option<(SizeU32, usize, &[u8])> {
        match self {
            Self::Snapshot(source) => {
                let d = source.desc();
                Some((
                    SizeU32 {
                        width: d.width,
                        height: d.height,
                    },
                    d.stride as usize,
                    source.bytes(),
                ))
            }
            Self::Rendered(image) => Some((image.bounds().size, image.stride(), image.bytes())),
            Self::Snippet(_) | Self::File(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Preview {
    #[default]
    Original,
    InPlace,
    SideBySide,
}

#[derive(Debug, PartialEq)]
pub enum PinCommand {
    Reannotate,
    SavePng(String),
    Send(Message),
}

pub struct PinWindowState {
    selected: Vec<usize>,
    painted_selection: Vec<usize>,
    accent: Color,
    copied_until: Option<Duration>,
    saved_until: Option<Instant>,
    anchor: Option<(f64, f64)>,
    translations: Vec<TranslatedBlockDto>,
    translation_choice: Option<crate::vision_prompt::TranslationPrompt>,
    ocr_setup: Option<crate::pack_setup::Setup>,
    preview: Preview,
    command: Option<PinCommand>,
    save_png: crate::png_save::PngSave,
    png: Option<PreparedCommit>,
    edit: Option<Box<annotate::QuickEdit>>,
    panel_open: bool,
    live_text: bool,
    show_badges: bool,
    painted_badges: bool,
    copied_color: Option<[u8; 3]>,
    workspace: String,
    workspaces: Vec<String>,
    workspace_save: bool,
    target: String,
    scan: Option<std::sync::mpsc::Receiver<io::Result<Message>>>,
    qr_only: bool,
    pub(crate) notice: String,
    id: u64,
    title: String,
    content: Option<PinContent>,
    layout: Option<PinLayoutDto>,
    layout_changed: bool,
    zoom: f32,
    opacity: f32,
    click_through: bool,
    restore_at: Option<Instant>,
    qrs: Vec<QrDto>,
    highlights: Vec<OcrHighlightDto>,
    revision: u64,
}

impl PinWindowState {
    pub fn new(dto: PinOpenDto, snapshot: Option<ReadOnlySnapshot>) -> io::Result<Self> {
        let source = match (dto.snapshot_desc, snapshot) {
            (Some(d), Some(s)) => Some(Overlay::new(d, s)?),
            (None, None) => None,
            _ => return Err(io::Error::other("pin does not match its snapshot")),
        };
        Self::from_overlay(dto, source)
    }

    pub fn from_overlay(dto: PinOpenDto, source: Option<Overlay>) -> io::Result<Self> {
        if source.as_ref().map(Overlay::desc) != dto.snapshot_desc {
            return Err(io::Error::other("pin lease mismatch"));
        }
        let content = match (source, dto.text_snippet) {
            (Some(source), _) => PinContent::Snapshot(Box::new(source)),
            (None, Some(text)) => PinContent::Snippet(text),
            _ => return Err(io::Error::other("empty pin")),
        };
        Ok(Self::with_content(
            dto.pin_id,
            dto.title,
            content,
            dto.qr_payloads,
        ))
    }

    pub fn from_file(id: u64, file: PinFileDto) -> io::Result<Self> {
        file.validate()?;
        Ok(Self::with_content(
            id,
            file.file_name.clone(),
            PinContent::File(file),
            vec![],
        ))
    }

    pub fn content(&self) -> Option<&PinContent> {
        self.content.as_ref()
    }

    pub fn from_image(id: u64, title: String, image: Image, qrs: Vec<QrDto>) -> Self {
        Self::with_content(id, title, PinContent::Rendered(image), qrs)
    }

    fn with_content(id: u64, title: String, content: PinContent, qrs: Vec<QrDto>) -> Self {
        Self {
            id,
            title,
            content: Some(content),
            layout: None,
            layout_changed: false,
            zoom: 1.,
            opacity: 1.,
            click_through: false,
            restore_at: None,
            qrs,
            highlights: Vec::new(),
            selected: vec![],
            painted_selection: vec![],
            accent: crate::theme::daylight().accent,
            copied_until: None,
            saved_until: None,
            anchor: None,
            translations: vec![],
            translation_choice: None,
            ocr_setup: None,
            preview: Preview::Original,
            command: None,
            save_png: Default::default(),
            png: None,
            edit: None,
            panel_open: false,
            live_text: true,
            show_badges: false,
            painted_badges: false,
            copied_color: None,
            workspace: String::new(),
            workspaces: vec![],
            workspace_save: false,
            target: "en".into(),
            notice: String::new(),
            scan: None,
            qr_only: false,
            revision: 1,
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn zoom(&self) -> f32 {
        self.zoom
    }
    pub fn opacity(&self) -> f32 {
        self.opacity
    }
    pub fn click_through(&self) -> bool {
        self.click_through
    }
    pub fn is_open(&self) -> bool {
        self.content.is_some()
    }
    pub fn qr_pills(&self) -> &[QrDto] {
        &self.qrs
    }
    pub fn highlights(&self) -> &[OcrHighlightDto] {
        &self.highlights
    }
    pub fn descriptor(&self) -> Option<SnapshotDesc> {
        match self.content.as_ref()? {
            PinContent::Snapshot(source) => Some(source.desc()),
            _ => None,
        }
    }

    pub fn set_zoom(&mut self, zoom: f32) {
        if !zoom.is_nan() {
            self.zoom = zoom.clamp(0.25, 4.);
            self.revision += 1;
        }
    }
    pub fn set_opacity(&mut self, opacity: f32) {
        if !opacity.is_nan() {
            self.opacity = opacity.clamp(0.25, 1.);
            self.revision += 1;
        }
    }
    pub fn set_click_through(&mut self, on: bool) {
        self.click_through = on;
        self.restore_at = on.then(|| Instant::now() + Duration::from_secs(15));
        if on {
            self.panel_open = false;
        }
    }
    pub fn set_highlights(&mut self, spans: Vec<OcrHighlightDto>) {
        self.translation_choice = None;
        self.clear_selection();
        self.live_text = true;
        self.translations.clear();
        self.preview = Preview::Original;
        self.highlights = spans;
        self.revision += 1;
    }
    pub fn set_qrs(&mut self, qrs: Vec<QrDto>) {
        self.qrs = qrs;
        self.revision += 1;
    }

    pub fn close(&mut self) -> Option<Message> {
        self.content.take()?;
        self.set_click_through(false);
        self.qrs.clear();
        self.set_highlights(vec![]);
        self.painted_selection.clear();
        self.png = None;
        self.edit = None;
        self.scan = None;
        self.command = None;
        Some(Message::PinClose(self.id))
    }

    fn clear_selection(&mut self) {
        self.anchor = None;
        self.copied_until = None;
        self.selected.clear();
    }

    /// Select intersecting normalized boxes in the OCR engine's reading order.
    pub fn select_text(&mut self, from: (f64, f64), to: (f64, f64)) {
        let (x, y) = (from.0.min(to.0), from.1.min(to.1));
        let (right, bottom) = (from.0.max(to.0), from.1.max(to.1));
        self.copied_until = None;
        self.selected.clear();
        for (i, b) in self.highlights.iter().enumerate() {
            if x < b.x + b.w && right >= b.x && y < b.y + b.h && bottom >= b.y {
                self.selected.push(i);
            }
        }
    }

    pub fn selected_text(&self) -> String {
        self.selected
            .iter()
            .map(|&i| self.highlights[i].text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(crate) fn prompt_translation(&mut self, prompt: crate::vision_prompt::TranslationPrompt) {
        self.panel_open = false;
        self.notice.clear();
        self.translation_choice = Some(prompt);
    }

    fn vision_prompt(&mut self, ui: &mut Ui<'_>, lang: crate::i18n::Locale) {
        if let Some(setup) = &mut self.ocr_setup {
            if let Some(resume) = setup.show(ui, lang) {
                self.ocr_setup = None;
                if resume && let Err(error) = self.scan(ui, false) {
                    self.notice = error.to_string();
                }
            }
            return;
        }
        if let Some(message) =
            crate::vision_prompt::translation(ui, lang, &mut self.translation_choice)
        {
            self.command = Some(PinCommand::Send(message));
            ui.waker().wake();
        }
    }

    pub fn set_translation(&mut self, mut blocks: Vec<TranslatedBlockDto>) {
        retain_translations(&mut blocks);
        self.translations = blocks;
        self.set_preview(if self.translations.is_empty() {
            Preview::Original
        } else {
            Preview::InPlace
        });
    }

    pub fn translations(&self) -> &[TranslatedBlockDto] {
        &self.translations
    }
    pub fn preview(&self) -> Preview {
        self.preview
    }
    pub fn set_preview(&mut self, preview: Preview) {
        self.preview = preview;
        self.revision += 1;
    }

    pub fn request_workspace(&mut self, request: PinWorkspaceRequest) {
        self.command = Some(PinCommand::Send(Message::PinWorkspaceRequest(request)));
    }
    pub fn workspace_response(&mut self, response: PinWorkspaceResponse) {
        match response {
            PinWorkspaceResponse::Workspaces(names) => {
                self.workspaces = names;
                self.notice = format!("{} saved workspaces", self.workspaces.len());
            }
            PinWorkspaceResponse::Ack(text) => self.notice = text,
        }
    }
    pub fn workspaces(&self) -> &[String] {
        &self.workspaces
    }
    pub fn request_reannotation(&mut self) {
        if self.content.as_ref().and_then(PinContent::pixels).is_some() {
            self.command = Some(PinCommand::Reannotate);
        }
    }
    pub fn take_command(&mut self) -> Option<PinCommand> {
        self.command.take()
    }

    pub fn editor(&self) -> io::Result<EditorOverlay> {
        let source = match self.content.as_ref() {
            Some(PinContent::Snapshot(source)) => source.as_ref().clone(),
            Some(PinContent::Rendered(image)) => {
                let desc = crisp_platform::DisplayInfo {
                    id: self.id,
                    bounds: image.bounds(),
                    scale: crisp_core::Rational::ONE,
                    color_space: crisp_core::ColorSpaceRef::Srgb,
                    refresh_hz: None,
                    is_primary: false,
                }
                .descriptor(crisp_core::Generation(1))?;
                let mut pixels = memmap2::MmapMut::map_anon(desc.validate()?)?;
                for (dst, src) in pixels
                    .chunks_exact_mut(desc.stride as usize)
                    .zip(image.bytes().chunks_exact(image.stride()))
                {
                    dst.copy_from_slice(&src[..dst.len()]);
                }
                Overlay::from_mapping(desc, pixels.make_read_only()?)?
            }
            _ => return Err(io::Error::other("no pinned image")),
        };
        let mut editor = EditorOverlay::from_overlay(source, vec![])?;
        editor.edit_image();
        if let Some(edit) = &self.edit {
            edit.transfer(&mut editor).map_err(io::Error::other)?;
        }
        Ok(editor)
    }

    /// Reuse the private, securely flattened PNG until the next edit or close.
    pub fn prepare_png(&mut self) -> io::Result<&PreparedCommit> {
        if self.png.is_none() {
            self.png = Some(
                self.editor()?
                    .export(crisp_ipc::CaptureCommitAction::SavePng(None))?,
            );
        }
        Ok(self.png.as_ref().unwrap())
    }

    pub fn drag_request(&mut self) -> io::Result<DragOutRequest> {
        if let Some(PinContent::File(file)) = self.content() {
            return file::drag_request(file);
        }
        let path = self
            .prepare_png()?
            .dto
            .sanitized_png_path
            .as_ref()
            .ok_or_else(|| io::Error::other("missing pin PNG"))?;
        Ok(DragOutRequest {
            file_path: path.into(),
            mime_type: "image/png".into(),
        })
    }

    fn scan(&mut self, ui: &mut Ui<'_>, qr_only: bool) -> io::Result<()> {
        if !qr_only && let Some(setup) = crate::pack_setup::Setup::needed() {
            self.ocr_setup = Some(setup);
            self.panel_open = false;
            self.notice.clear();
            ui.request_repaint();
            return Ok(());
        }
        let editor = self.editor()?;
        let (prepared, write) = editor.prepare_export(crisp_ipc::CaptureCommitAction::RunOcr)?;
        let (tx, rx) = std::sync::mpsc::channel();
        let waker = ui.waker();
        std::thread::Builder::new()
            .name("crisp-ui-ocr".into())
            .spawn(move || {
                let _ = tx.send(write().and_then(|()| {
                    let path = prepared.dto.sanitized_png_path.as_ref().unwrap().clone();
                    let result = crate::client::request(if qr_only {
                        Message::QrFile(path)
                    } else {
                        Message::OcrFile(path)
                    });
                    drop(prepared);
                    result
                }));
                waker.wake();
            })?;
        self.scan = Some(rx);
        self.qr_only = qr_only;
        self.notice = if qr_only {
            crate::i18n::t(
                controls::locale(ui),
                "正在识别二维码…",
                "Scanning QR codes…",
            )
        } else {
            crate::i18n::t(controls::locale(ui), "正在识别文字…", "Reading text…")
        }
        .into();
        Ok(())
    }

    fn wheel(&mut self, ui: &Ui<'_>) -> Option<(f32, f32, f32)> {
        let input = ui.input();
        let (x, y) = ui.pointer()?;
        let (zoom, opacity) = input.wheel_y();
        if self.panel_open
            || input.touch_scroll
            || !ui.pointer_inside()
            || (zoom == 0. && opacity == 0.)
            || !zoom.is_finite()
            || !opacity.is_finite()
        {
            return None;
        }
        let old = self.zoom;
        if opacity != 0. {
            self.set_opacity(self.opacity - opacity / 500.);
        }
        if zoom != 0. {
            // Logical pixel deltas retain sub-notch precision on trackpads.
            self.set_zoom(self.zoom * (-zoom / 240.).exp2());
        }
        Some((x, y, self.zoom / old))
    }

    fn image_input(&mut self, ui: &mut Ui<'_>, area: &cpui::Response) {
        if self.is_annotating() {
            if area.hovered() {
                ui.set_cursor(cpui::CursorIcon::Crosshair);
            }
            if area.press_started() {
                self.annotation_input(ui, Some(area.rect()));
            }
            if !ui.input().command {
                return;
            }
        }
        if ui.input().command {
            self.anchor = None;
            if let Err(err) = crate::drag::file(ui, area, || self.drag_request()) {
                self.notice = err.to_string();
            }
            return;
        }
        if let Some((x, y)) = ui.input().pointer {
            let rect = self.original_rect(area.rect());
            if area.clicked()
                && let Some(qr) = self.qrs.iter().find(|q| pill(rect, q).contains(x, y))
            {
                ui.copy_text(&qr.raw);
                self.clear_selection();
                return;
            }
            let p = (
                f64::from((x - rect.x) / rect.w),
                f64::from((y - rect.y) / rect.h),
            );
            if self.live_text
                && area.double_clicked()
                && let Some(index) = self
                    .highlights
                    .iter()
                    .position(|span| highlight(rect, span).contains(x, y))
            {
                // A double click resolves overlapping OCR boxes to one span.
                self.clear_selection();
                self.selected.push(index);
                return;
            }
            if self.anchor.is_none() && (area.press_started() || area.clicked()) {
                self.clear_selection();
                if self.live_text
                    && self
                        .highlights
                        .iter()
                        .any(|span| highlight(rect, span).contains(x, y))
                {
                    self.anchor = Some(p);
                } else if area.pressed() {
                    ui.drag_window();
                }
            }
            if let Some(anchor) = self.anchor {
                self.select_text(anchor, p);
            }
        }
        if ui.input().released || ui.input().cancel || !ui.input().down {
            self.anchor = None;
        }
    }

    fn display_preview(&self) -> Preview {
        if self.is_annotating() {
            Preview::Original
        } else {
            self.preview
        }
    }

    fn original_rect(&self, mut rect: Rect) -> Rect {
        if self.display_preview() == Preview::SideBySide {
            rect.w *= 0.5;
        }
        rect
    }

    fn display_pixels(&self) -> Option<(SizeU32, usize, &[u8])> {
        match self.annotated_image() {
            Some(image) => Some((image.bounds().size, image.stride(), image.bytes())),
            None => self.content()?.pixels(),
        }
    }

    fn sample(&self, area: Rect, (x, y): (f32, f32), scale: f32) -> Option<[u8; 3]> {
        let (size, stride, bytes) = self.display_pixels()?;
        let mut rect = self.original_rect(area);
        if self.display_preview() == Preview::SideBySide && x >= rect.right() {
            rect.x = rect.right();
        }
        let (col, row) = source_pixel(rect, (x, y), size, scale, self.zoom, false)?;
        let i = row * stride + col * 4;
        let [b, g, r, a] = *bytes[i..].first_chunk::<4>()?;
        // Recover straight sRGB from the premultiplied pixel. Window opacity,
        // OCR highlights and translations are presentation only.
        let alpha = u16::from(a).max(1);
        Some([r, g, b].map(|v| ((u16::from(v) * 255 + alpha / 2) / alpha).min(255) as u8))
    }

    pub(crate) fn take_layout(&mut self) -> Option<PinLayoutDto> {
        std::mem::take(&mut self.layout_changed)
            .then_some(self.layout)
            .flatten()
    }

    pub(crate) fn restore_options(&mut self, layout: PinLayoutDto) -> Options {
        self.set_zoom(layout.zoom);
        self.set_opacity(layout.opacity);
        self.set_click_through(layout.click_through);
        let origin = layout.bounds.origin;
        let size = layout.bounds.size;
        self.options()
            .position(origin.x, origin.y)
            .size(size.width as f32, size.height as f32)
    }

    pub fn options(&self) -> Options {
        let mut size = (460., 240.);
        let mut opts = Options::new(&self.title)
            .nonactivating()
            .always_on_top(true)
            .decorations(false)
            .transparent(true)
            .click_through(self.click_through);
        if matches!(self.content, Some(PinContent::File(_))) {
            return opts.size(382, 146).centered().resizable(false);
        }
        opts = opts.min_size(300, 160);
        if let Some(content) = &self.content
            && let Some((dims, _, _)) = content.pixels()
        {
            let mut scale = 1.;
            if let PinContent::Snapshot(source) = content {
                let ratio = source.desc().scale;
                scale = ratio.numerator.get() as f32 / ratio.denominator.get() as f32;
            }
            size = (
                ((dims.width as f32 * self.zoom + 2.) / scale).clamp(300., 960.),
                ((dims.height as f32 * self.zoom + 2.) / scale).clamp(160., 720.),
            );
        }
        opts.size(size.0, size.1).centered()
    }

    pub(crate) fn finish_png_save(&mut self, l: crate::i18n::Locale, ok: bool) {
        self.saved_until = ok.then(|| Instant::now() + Duration::from_secs(2));
        self.notice.clear();
        if !ok {
            self.notice = crate::i18n::t(l, "PNG 保存失败", "Could not save PNG").into();
        }
    }

    pub(crate) fn declare(&mut self, ui: &mut Ui<'_>, tag: u32, keys: crate::commands::Keys<'_>) {
        if let Some(deadline) = self.restore_at {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.set_click_through(false);
            } else {
                ui.request_repaint_after(left);
            }
        }
        let lang = controls::locale(ui);
        let scan_ready = self.poll_scan(lang);
        let image = self.content.as_ref().and_then(PinContent::pixels).is_some();
        // Non-activating windows acquire keyboard focus only on a real press.
        if ui.input().pressed && !self.panel_open && !self.click_through && !ui.input().cancel {
            ui.focus_window();
        }
        let choosing = self.translation_choice.is_some() || self.ocr_setup.is_some();
        if choosing && crate::vision_prompt::compact(ui) {
            self.vision_prompt(ui, lang);
            return;
        }
        let prior_zoom = self.zoom;
        if !choosing && !self.save_png.pending() && self.keyboard(ui, image, keys) {
            self.set_click_through(false);
            ui.set_click_through(false);
            ui.close_window();
            return;
        }
        if let Some(PinContent::File(file)) = &self.content {
            if self.zoom != prior_zoom {
                ui.set_window_size(382. * self.zoom, 146. * self.zoom);
            }
            ui.column()
                .fill()
                .scale(self.zoom)
                .opacity(self.opacity)
                .children(|ui| {
                    file::card(ui, file, &mut self.notice, keys);
                });
            return;
        }
        let workspace = choosing || ui.is_dialog_open(controls::WORKSPACE);
        if !workspace
            && !self.panel_open
            && !self.is_annotating()
            && self.live_text
            && ui.input().preedit.is_empty()
            && !self.selected.is_empty()
            && keys.hit(
                "selection",
                ui.shortcut_pressed(Shortcut::command('c')) || ui.key_pressed(Key::Copy),
            )
        {
            self.copy_selection(ui);
        }
        if let Some(until) = self.copied_until {
            let remaining = until.saturating_sub(ui.elapsed());
            if remaining.is_zero() {
                self.copied_until = None;
            } else {
                ui.request_repaint_after(remaining);
            }
        }
        let (width, height) = ui.window_size();
        let hovered = ui.pointer_inside()
            && ui
                .pointer()
                .is_some_and(|(x, y)| Rect::new(0., 0., width, height).contains(x, y));
        self.annotation_input(ui, None);
        let wheel = if choosing { None } else { self.wheel(ui) };
        let active = !workspace && !self.click_through && (hovered || self.panel_open);
        self.show_badges = active && !self.is_annotating();
        let picking = active && !self.panel_open && ui.input().alt && !ui.input().command;
        let mut sample = None;
        let mut image_rect = Rect::default();
        self.accent = ui.theme().accent;
        let px = 1. / ui.scale_factor();
        let border = ui.theme().border_strong;
        let (_, background) = ui
            .column()
            .fill()
            .opacity(self.opacity)
            .border(px, border)
            .p(px)
            .drag_window()
            .children_with_response(|ui| {
                let Some(content) = &self.content else { return };
                let (area, viewport) = match content {
                    PinContent::Snippet(text) => ui
                        .scroll()
                        .fill()
                        .bg_surface()
                        .children_with_response(|ui| {
                            ui.column()
                                .w_fill()
                                .p(12)
                                .gap(8)
                                .drag_window()
                                .children_with_response(|ui| {
                                    if let Some(hex) = text.trim().strip_prefix('#')
                                        && hex.len() == 6
                                        && let Ok(rgb) = u32::from_str_radix(hex, 16)
                                    {
                                        ui.row()
                                            .w_fill()
                                            .h(36)
                                            .bg(Color::hex(rgb))
                                            .rounded_md()
                                            .children(|_| {});
                                    }
                                    ui.text(text)
                                        .w_fill()
                                        .mono()
                                        .selectable()
                                        .text_size(15. * self.zoom);
                                })
                                .1
                        }),
                    PinContent::File(_) => return,
                    PinContent::Snapshot(_) | PinContent::Rendered(_) => {
                        let (size, _, _) = content.pixels().unwrap();
                        let factor = self.zoom / ui.scale_factor();
                        let columns = if self.display_preview() == Preview::SideBySide {
                            2.
                        } else {
                            1.
                        };
                        // CPUI accumulates damage across layout passes. Submit each
                        // stroke update once, including those added after declaration.
                        let mut dirty = Vec::new();
                        if let Some(damage) = self.edit.as_mut().and_then(|edit| edit.damage.take())
                        {
                            dirty.push(damage);
                        }
                        let rect = Rect::new(
                            0.,
                            0.,
                            size.width as f32 * factor,
                            size.height as f32 * factor,
                        );
                        if self.show_badges != self.painted_badges {
                            if self.live_text {
                                for span in &self.highlights {
                                    dirty.push(highlight(rect, span).inset(-1., -1.));
                                }
                            }
                            for qr in &self.qrs {
                                dirty.push(pill(rect, qr).inset(-1., -1.));
                            }
                        } else if self.show_badges && self.selected != self.painted_selection {
                            for &index in self.painted_selection.iter().chain(&self.selected) {
                                if let Some(span) = self.highlights.get(index) {
                                    dirty.push(highlight(rect, span).inset(-1., -1.));
                                }
                            }
                        }
                        ui.scroll().fill().both_axes().children_with_response(|ui| {
                            let area = ui
                                .custom_area(
                                    tag,
                                    size.width as f32 * factor * columns,
                                    size.height as f32 * factor,
                                )
                                .revision(self.revision)
                                .damage(&dirty);
                            let area = if picking || self.is_annotating() {
                                area.track_pointer()
                            } else {
                                area
                            }
                            .response();
                            // The cursor can cross the previous pill between
                            // frames. Hit-test the image bounds underneath it.
                            if picking
                                && let Some(at) = ui.pointer()
                                && area.rect().contains(at.0, at.1)
                            {
                                sample = self
                                    .sample(area.rect(), at, ui.scale_factor())
                                    .map(|rgb| (at, rgb));
                            }
                            self.image_input(ui, &area);
                            image_rect = self.original_rect(area.rect());
                            area
                        })
                    }
                };
                if let Some((x, y, ratio)) = wheel {
                    // Override the scroll area's normal wheel motion. Zoom about
                    // the source pixel under the pointer. Alt leaves it stationary.
                    let prior = area.rect();
                    ui.set_scroll_offset(&viewport, (y - prior.y) * ratio - y + px);
                    if image {
                        ui.set_scroll_offset_x(&viewport, (x - prior.x) * ratio - x + px);
                    }
                }
            });
        // Keep the image node at the same index as the capsule appears.
        if image && background.press_started() {
            self.clear_selection();
        }
        let declared_revision = self.revision;
        let close = active && self.controls(ui, lang, image, scan_ready, keys);
        self.workspace_dialog(ui, lang);
        if choosing {
            self.vision_prompt(ui, lang);
        }
        if let Some(path) = self.save_png.show(ui, lang, &mut self.notice) {
            self.command = Some(PinCommand::SavePng(path));
            ui.waker().wake();
        }
        self.save_feedback(ui, lang);
        if (active || self.copied_until.is_some())
            && !self.click_through
            && !self.panel_open
            && self.live_text
            && !self.is_annotating()
            && !self.selected.is_empty()
        {
            self.selection_pill(ui, lang, image_rect);
        }
        if self.revision != declared_revision
            || (self.show_badges && self.selected != self.painted_selection)
        {
            ui.request_repaint();
        }
        if let Some((at, rgb)) = sample {
            self.eyedropper(ui, lang, at, rgb);
        } else {
            self.copied_color = None;
        }
        if tag != 0 && !close {
            let (x, y) = ui.window_position().unwrap_or_default();
            let (w, h) = ui.window_size();
            let layout = PinLayoutDto {
                bounds: crisp_core::RectI32 {
                    origin: crisp_core::PointI32 {
                        x: x.round() as i32,
                        y: y.round() as i32,
                    },
                    size: SizeU32 {
                        width: w.round() as u32,
                        height: h.round() as u32,
                    },
                },
                zoom: self.zoom,
                opacity: self.opacity,
                click_through: self.click_through,
            };
            if (1.0..=16384.).contains(&w)
                && (1.0..=16384.).contains(&h)
                && self.layout != Some(layout)
            {
                self.layout = Some(layout);
                self.layout_changed = true;
            }
        }
        if self.command.is_some() || self.layout_changed {
            ui.waker().wake();
        }
        if close {
            self.set_click_through(false);
            ui.close_window();
        }
        ui.set_click_through(self.click_through);
    }

    pub(crate) fn draw(&mut self, frame: &mut Frame<'_>, rect: Rect) {
        self.painted_badges = self.show_badges;
        self.painted_selection.clone_from(&self.selected);
        let Some(content) = &self.content else { return };
        if let Some(edit) = &mut self.edit
            && let Err(err) = edit.refresh(content)
        {
            self.notice = err.to_string();
            return;
        }
        let Some((size, stride, bytes)) = self.display_pixels() else {
            return;
        };
        let rect = self.original_rect(rect);
        self.blit(frame, rect, size, stride, bytes);
        if let Some(edit) = &self.edit
            && edit.active
        {
            edit.preview(frame, rect);
            return;
        }
        let mut translated = rect;
        if self.preview == Preview::SideBySide {
            translated.x = rect.right();
            self.blit(frame, translated, size, stride, bytes);
        }
        if self.preview != Preview::Original {
            draw_translations(frame, translated, &self.translations);
        }
        if !self.show_badges {
            return;
        }
        if self.live_text {
            for (i, span) in self.highlights.iter().enumerate() {
                let selected = self.selected.binary_search(&i).is_ok();
                let bounds = highlight(rect, span);
                if selected {
                    frame.rect(bounds, self.accent.alpha(0.32));
                    let px = 1. / frame.scale();
                    crate::overlay::subtract(bounds, bounds.inset(px, px), |edge| {
                        frame.rect(edge, self.accent.alpha(0.9));
                    });
                } else if self.preview != Preview::InPlace {
                    frame.rect(bounds, self.accent.alpha(0.12));
                }
            }
        }
        for qr in &self.qrs {
            let area = pill(rect, qr);
            frame.rounded(area, 11., Color::hex(0x1a263d).alpha(0.93));
            frame.text(
                Font::ui(12.),
                (area.x + 7., area.y + 16.),
                &format!("{} · {}", qr.kind, qr.summary),
                Color::hex(0xffffff),
                area,
            );
        }
    }

    fn blit(&self, frame: &mut Frame<'_>, rect: Rect, size: SizeU32, stride: usize, bytes: &[u8]) {
        if self.zoom == 1. {
            frame.bgra_premultiplied(
                (rect.x, rect.y),
                size.width,
                size.height,
                stride,
                bytes,
                rect,
            );
        } else {
            // Resample one visible scanline at a time. Even at 4× there is
            // no zoomed surface retained in the UI allocator.
            let s = frame.scale();
            let width = (rect.w * s).round().max(1.) as u32;
            let height = (rect.h * s).round().max(1.) as u32;
            let mut row = [0; 4096];
            for y in 0..height {
                let top = rect.y + y as f32 / s;
                if !frame.damaged(Rect::new(rect.x, top, rect.w, 1. / s)) {
                    continue;
                }
                let start = nearest(y, size.height, height) * stride;
                let chunk = row.len() / 4;
                for x in (0..width).step_by(chunk) {
                    let count = (width - x).min(chunk as u32);
                    let left = rect.x + x as f32 / s;
                    if !frame.damaged(Rect::new(left, top, count as f32 / s, 1. / s)) {
                        continue;
                    }
                    for (offset, pixel) in row.as_chunks_mut::<4>().0[..count as usize]
                        .iter_mut()
                        .enumerate()
                    {
                        let i = start + 4 * nearest(x + offset as u32, size.width, width);
                        pixel.copy_from_slice(&bytes[i..i + 4]);
                    }
                    frame.bgra_premultiplied((left, top), count, 1, row.len(), &row, rect);
                }
            }
        }
    }
}

// Match blit origins, pixel centers and rounded destination sizes. The
// image rect includes scroll offsets. Only captured strokes clamp at edges.
fn source_pixel(
    rect: Rect,
    (x, y): (f32, f32),
    size: SizeU32,
    scale: f32,
    zoom: f32,
    clamp: bool,
) -> Option<(usize, usize)> {
    let axis = |p: f32, origin: f32, span: f32, source: u32| {
        let dst = if zoom == 1. {
            source
        } else {
            (span * scale).round().max(1.) as u32
        };
        let i = (p * scale).floor() - (origin * scale).round();
        (clamp || (0. <= i && i < dst as f32))
            .then(|| nearest((i as u32).min(dst - 1), source, dst))
    };
    Some((
        axis(x, rect.x, rect.w, size.width)?,
        axis(y, rect.y, rect.h, size.height)?,
    ))
}

fn nearest(i: u32, n: u32, dst: u32) -> usize {
    ((2 * u64::from(i) + 1) * u64::from(n) / (2 * u64::from(dst))) as usize
}

pub(crate) fn retain_translations(blocks: &mut Vec<TranslatedBlockDto>) {
    // Some providers return a fenced block as several consecutive regions.
    let mut fence = None;
    blocks.retain(|b| {
        let mut code =
            fence.is_some() || b.source.starts_with("    ") || b.source.starts_with('\t');
        for line in b.source.lines() {
            let line = line.trim_start();
            for marker in ["```", "~~~"] {
                if line.starts_with(marker) {
                    code = true;
                    if fence == Some(marker) {
                        fence = None;
                    } else if fence.is_none() {
                        fence = Some(marker);
                    }
                }
            }
        }
        !code && !b.translated.trim().is_empty() && b.source != b.translated
    });
}

pub(crate) fn draw_translations(
    frame: &mut Frame<'_>,
    translated: Rect,
    blocks: &[TranslatedBlockDto],
) {
    for b in blocks {
        let r = Rect::new(
            translated.x + translated.w * b.x as f32,
            translated.y + translated.h * b.y as f32,
            translated.w * b.w as f32,
            translated.h * b.h as f32,
        )
        .intersect(translated);
        if !frame.damaged(r) {
            continue;
        }
        frame.rect(r, Color::hex(0xfffefa));
        draw_translation(frame, r, b.translated.trim());
    }
}

pub(crate) fn highlight(rect: Rect, span: &OcrHighlightDto) -> Rect {
    Rect::new(
        rect.x + rect.w * span.x as f32,
        rect.y + rect.h * span.y as f32,
        rect.w * span.w as f32,
        rect.h * span.h as f32,
    )
    .intersect(rect)
}

fn pill(rect: Rect, qr: &QrDto) -> Rect {
    let width = rect.w.min(190.);
    let height = rect.h.min(24.);
    let x = (rect.x + rect.w * qr.x as f32).min(rect.right() - width);
    let y = (rect.y + rect.h * (qr.y + qr.h) as f32).min(rect.bottom() - height);
    Rect::new(x, y, width, height)
}

// Measure once at a reference size. Keep explicit line breaks and prefer
// whitespace when wrapping. For unspaced text, break only before a new
// shaping cluster so combining marks stay with their base glyph.
fn draw_translation(frame: &mut Frame<'_>, rect: Rect, text: &str) {
    let inner = rect.inset(2., 1.);
    if inner.w <= 0. || inner.h <= 0. {
        return;
    }
    let font = Font::ui(16.);
    let advances = frame.advances_in(font, text, 0..text.len());
    let mut size = (inner.h / 1.2).clamp(5., 24.);
    let mut lines = Vec::new();
    loop {
        let limit = inner.w * 16. / size;
        let mut start = 0;
        let mut space = None;
        let mut width = 0.;
        lines.clear();
        for ((index, c), advance) in text.char_indices().zip(&advances) {
            if c == '\n' {
                lines.push(text[start..index].trim());
                start = index + 1;
                space = None;
                width = 0.;
                continue;
            }
            if c.is_whitespace() {
                space = Some((index + c.len_utf8(), width + advance));
            } else if *advance > 0. && width + advance > limit && index > start {
                let (end, used) = space
                    .take()
                    .filter(|&(_, used)| width - used + advance <= limit)
                    .unwrap_or((index, width));
                lines.push(text[start..end].trim());
                start = end;
                width -= used;
            }
            width += advance;
        }
        lines.push(text[start..].trim());
        let height = size * 1.2 * lines.len() as f32;
        if height <= inner.h || size <= 5. {
            let mut y = inner.y + ((inner.h - height) * 0.5).max(0.) + size * 0.94;
            for line in lines {
                frame.text(
                    Font::ui(size),
                    (inner.x, y),
                    line,
                    Color::hex(0x101c36),
                    rect,
                );
                y += size * 1.2;
                if y - size > rect.bottom() {
                    break;
                }
            }
            return;
        }
        size = (size * 0.85).max(5.);
    }
}

impl App for PinWindowState {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.declare(ui, 0, Default::default());
    }
    fn paint(&mut self, _: u32, frame: &mut Frame<'_>, rect: Rect) {
        self.draw(frame, rect);
    }
}

#[cfg(test)]
#[test]
fn every_click_through_entry_has_a_deadline() {
    let mut pin =
        PinWindowState::with_content(1, String::new(), PinContent::Snippet("text".into()), vec![]);
    pin.set_click_through(true);
    assert!(
        pin.restore_at
            .is_some_and(|at| at <= Instant::now() + Duration::from_secs(15))
    );
    pin.restore_at = Some(Instant::now());
    let mut ctx = cpui::Context::new(cpui::Theme::light());
    let mut target = cpui::Offscreen::new(320., 160., 1.).unwrap();
    assert_eq!(ctx.frame(&mut target, &mut pin).click_through, Some(false));
    assert!(!pin.click_through());
}
