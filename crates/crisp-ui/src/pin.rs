//! Frameless, non-activating pins. The native surface and the source mapping
//! have the same lifetime. Zoom never expands a pin into a full-size bitmap.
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
pub(crate) use file::file_metadata;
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
    Send(Message),
}

pub struct PinWindowState {
    selected: Vec<usize>,
    anchor: Option<(f64, f64)>,
    translations: Vec<TranslatedBlockDto>,
    preview: Preview,
    command: Option<PinCommand>,
    png: Option<PreparedCommit>,
    workspace_open: bool,
    workspace: String,
    workspaces: Vec<String>,
    target: String,
    scan: Option<std::sync::mpsc::Receiver<io::Result<Message>>>,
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
            anchor: None,
            translations: vec![],
            preview: Preview::Original,
            command: None,
            png: None,
            workspace_open: false,
            workspace: String::new(),
            workspaces: vec![],
            target: "en".into(),
            notice: String::new(),
            scan: None,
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
        self.restore_at = None;
    }
    pub fn set_highlights(&mut self, spans: Vec<OcrHighlightDto>) {
        self.selected.clear();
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
        self.qrs.clear();
        self.set_highlights(vec![]);
        self.png = None;
        self.scan = None;
        self.command = None;
        Some(Message::PinClose(self.id))
    }

    /// Select intersecting normalized boxes in the OCR engine's reading order.
    pub fn select_text(&mut self, from: (f64, f64), to: (f64, f64)) {
        let (x, y) = (from.0.min(to.0), from.1.min(to.1));
        let (right, bottom) = (from.0.max(to.0), from.1.max(to.1));
        self.selected.clear();
        for (i, b) in self.highlights.iter().enumerate() {
            if x < b.x + b.w && right >= b.x && y < b.y + b.h && bottom >= b.y {
                self.selected.push(i);
            }
        }
        self.revision += 1;
    }

    pub fn selected_text(&self) -> String {
        self.selected
            .iter()
            .map(|&i| self.highlights[i].text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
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
                pixels.copy_from_slice(&image.bytes()[..desc.byte_len as usize]);
                Overlay::from_mapping(desc, pixels.make_read_only()?)?
            }
            _ => return Err(io::Error::other("no pinned image")),
        };
        let mut editor = EditorOverlay::from_overlay(source, vec![])?;
        editor.select_monitor();
        Ok(editor)
    }

    /// Keep the private PNG alive across the native drag and remove it on close.
    pub fn drag_request(&mut self) -> io::Result<DragOutRequest> {
        if let Some(PinContent::File(file)) = self.content() {
            return file::drag_request(file);
        }
        if self.png.is_none() {
            self.png = Some(
                self.editor()?
                    .export(crisp_ipc::CaptureCommitAction::SavePng(None))?,
            );
        }
        let path = self
            .png
            .as_ref()
            .and_then(|p| p.dto.sanitized_png_path.as_ref())
            .ok_or_else(|| io::Error::other("missing pin PNG"))?;
        Ok(DragOutRequest {
            file_path: path.into(),
            mime_type: "image/png".into(),
        })
    }

    fn scan(&mut self, ui: &mut Ui<'_>) -> io::Result<()> {
        let editor = self.editor()?;
        let (prepared, write) = editor.prepare_export(crisp_ipc::CaptureCommitAction::RunOcr)?;
        let (tx, rx) = std::sync::mpsc::channel();
        let waker = ui.waker();
        std::thread::Builder::new()
            .name("crisp-ui-ocr".into())
            .spawn(move || {
                let _ = tx.send(write().and_then(|()| {
                    let path = prepared.dto.sanitized_png_path.as_ref().unwrap().clone();
                    let result = crate::client::request(Message::OcrFile(path));
                    drop(prepared);
                    result
                }));
                waker.wake();
            })?;
        self.scan = Some(rx);
        self.notice = "Reading text…".into();
        Ok(())
    }

    fn controls(&mut self, ui: &mut Ui<'_>) {
        if let Some(rx) = &self.scan
            && let Ok(reply) = rx.try_recv()
        {
            self.scan = None;
            match reply {
                Ok(Message::VisionResponse(result)) => {
                    self.notice = format!("{} text regions", result.spans.len());
                    self.set_highlights(result.spans);
                    self.set_qrs(result.qrs);
                }
                _ => self.notice = "Text recognition unavailable".into(),
            }
        }
        if self.content.as_ref().and_then(PinContent::pixels).is_some() {
            ui.row()
                .w_fill()
                .items_center()
                .gap(4)
                .px(6)
                .h(36)
                .bg_surface()
                .children(|ui| {
                    if ui
                        .button("OCR")
                        .small()
                        .disabled(self.scan.is_some())
                        .clicked()
                        && let Err(e) = self.scan(ui)
                    {
                        self.notice = e.to_string();
                    }
                    if ui
                        .button("Copy text")
                        .small()
                        .disabled(self.selected.is_empty())
                        .clicked()
                        || (!self.selected.is_empty()
                            && !self.workspace_open
                            && ui.shortcut_pressed(Shortcut::new('c')))
                    {
                        ui.copy_text(self.selected_text());
                    }
                    if ui.button("Edit").small().clicked() {
                        self.request_reannotation();
                    }
                    if ui
                        .button("Translate")
                        .disabled(
                            self.highlights.is_empty()
                                || self.target.trim().is_empty()
                                || self.target.chars().any(char::is_control),
                        )
                        .small()
                        .clicked()
                    {
                        self.command = Some(PinCommand::Send(Message::TranslateRequest {
                            spans: self.highlights.clone(),
                            target_lang: self.target.clone(),
                            side_by_side: self.preview == Preview::SideBySide,
                        }));
                    }
                    if ui
                        .button(match self.preview {
                            Preview::Original => "Original",
                            Preview::InPlace => "In place",
                            Preview::SideBySide => "Compare",
                        })
                        .small()
                        .disabled(self.translations.is_empty())
                        .clicked()
                    {
                        self.set_preview(match self.preview {
                            Preview::Original => Preview::InPlace,
                            Preview::InPlace => Preview::SideBySide,
                            Preview::SideBySide => Preview::Original,
                        });
                    }
                });
        }
        if self.workspace_open {
            ui.column()
                .w_fill()
                .gap(4)
                .p(6)
                .bg_surface()
                .children(|ui| {
                    ui.row().w_fill().gap(4).children(|ui| {
                        ui.text_input(&mut self.workspace)
                            .w_fill()
                            .max_length(64)
                            .placeholder("Workspace name");
                        let name = self.workspace.trim().to_string();
                        for (title, request) in [
                            ("Save", PinWorkspaceRequest::Save(name.clone())),
                            ("Restore", PinWorkspaceRequest::Restore(name.clone())),
                            ("List", PinWorkspaceRequest::List),
                        ] {
                            if ui
                                .button(title)
                                .small()
                                .disabled(name.is_empty() && title != "List")
                                .clicked()
                            {
                                self.request_workspace(request);
                            }
                        }
                    });
                    if !self.workspaces.is_empty() {
                        ui.scroll().w_fill().h(68).children(|ui| {
                            for name in &self.workspaces {
                                if ui.button(name).small().clicked() {
                                    self.workspace.clone_from(name);
                                }
                            }
                        });
                    }
                    ui.row().gap(6).items_center().children(|ui| {
                        ui.text("Translate to").text_sm();
                        ui.text_input(&mut self.target).w(90).max_length(12);
                        ui.text("Cmd/Ctrl-drag PNG").text_sm().muted();
                    });
                });
        }
        if !self.notice.is_empty() {
            ui.row()
                .w_fill()
                .bg_surface()
                .items_center()
                .children(|ui| {
                    ui.text(&self.notice).text_sm().truncate().w_fill();
                    if ui.button("×").small().clicked() {
                        self.notice.clear();
                    }
                });
        }
    }

    fn image_input(&mut self, ui: &mut Ui<'_>, area: &cpui::Response) {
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
                self.anchor = None;
                ui.copy_text(&qr.raw);
                return;
            }
            let p = (
                f64::from((x - rect.x) / rect.w),
                f64::from((y - rect.y) / rect.h),
            );
            if self.anchor.is_none()
                && (ui.input().pressed || area.clicked())
                && rect.contains(x, y)
                && (area.pressed() || area.clicked())
            {
                self.anchor = Some(p);
            }
            if let Some(anchor) = self.anchor {
                self.select_text(anchor, p);
                ui.request_repaint();
            }
        }
        if ui.input().released || ui.input().cancel || !ui.input().down {
            self.anchor = None;
        }
    }

    fn original_rect(&self, mut rect: Rect) -> Rect {
        if self.preview == Preview::SideBySide {
            rect.w *= 0.5;
        }
        rect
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
        if layout.click_through {
            self.restore_at = Some(Instant::now() + Duration::from_secs(15));
        }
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
        opts = opts.min_size(460, 240);
        if let Some(content) = &self.content
            && let Some((dims, _, _)) = content.pixels()
        {
            let mut scale = 1.;
            if let PinContent::Snapshot(source) = content {
                opts.color_space = source.space();
                let ratio = source.desc().scale;
                scale = ratio.numerator.get() as f32 / ratio.denominator.get() as f32;
            }
            size = (
                (dims.width as f32 * self.zoom / scale).clamp(460., 960.),
                (dims.height as f32 * self.zoom / scale + 80.).clamp(240., 720.),
            );
        }
        opts.size(size.0, size.1).centered()
    }

    pub(crate) fn declare(&mut self, ui: &mut Ui<'_>, tag: u32) {
        if let Some(deadline) = self.restore_at {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.set_click_through(false);
            } else {
                ui.request_repaint_after(left);
            }
        }
        if let Some(PinContent::File(file)) = &self.content {
            file::card(ui, file, &mut self.notice);
            return;
        }
        let mut close = ui.key_pressed(Key::Escape);
        ui.column().fill().opacity(self.opacity).children(|ui| {
            ui.row()
                .w_fill()
                .h(44)
                .items_center()
                .px(6)
                .gap(4)
                .bg_surface()
                .drag_window()
                .children(|ui| {
                    ui.text(&self.title).truncate().w_fill().text_sm();
                    if ui.button("−").small().tooltip("Zoom out").clicked() {
                        self.set_zoom(self.zoom / 1.25);
                    }
                    if ui
                        .button(format_args!("{:.0}%", self.zoom * 100.))
                        .small()
                        .tooltip("Actual size")
                        .clicked()
                    {
                        self.set_zoom(1.);
                    }
                    if ui.button("+").small().tooltip("Zoom in").clicked() {
                        self.set_zoom(self.zoom * 1.25);
                    }
                    if ui
                        .button(format_args!("α {:.0}%", self.opacity * 100.))
                        .small()
                        .tooltip("Cycle opacity")
                        .clicked()
                    {
                        self.set_opacity(if self.opacity <= 0.25 {
                            1.
                        } else {
                            self.opacity - 0.25
                        });
                    }
                    // A non-activating pin cannot receive another click once it
                    // passes events through. Provide an automatic way back.
                    if ui
                        .button("Pass 15s")
                        .small()
                        .tooltip(
                            "Click through for 15 seconds. Shift-click until Crisp is activated.",
                        )
                        .clicked()
                    {
                        let period = Duration::from_secs(15);
                        self.set_click_through(true);
                        if !ui.input().shift {
                            self.restore_at = Some(Instant::now() + period);
                            ui.request_repaint_after(period);
                        }
                    }
                    if ui
                        .button("More")
                        .small()
                        .tooltip("Workspaces and translation")
                        .clicked()
                    {
                        self.workspace_open = !self.workspace_open;
                        if self.workspace_open {
                            ui.focus_window();
                        }
                    }
                    close |= ui.button("×").small().tooltip("Close pin").clicked();
                });
            self.controls(ui);
            if let Some(content) = &self.content {
                match content {
                    PinContent::Snippet(text) => {
                        ui.scroll().fill().p(12).gap(8).bg_surface().children(|ui| {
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
                            ui.flow().w_fill().gap(4).children(|ui| {
                                for qr in &self.qrs {
                                    if ui.button(&qr.summary).small().clicked() {
                                        ui.copy_text(&qr.raw);
                                    }
                                }
                            });
                        })
                    }
                    PinContent::File(_) => {}
                    PinContent::Snapshot(_) | PinContent::Rendered(_) => {
                        let (size, _, _) = content.pixels().unwrap();
                        let factor = self.zoom / ui.scale_factor();
                        ui.scroll().fill().both_axes().children(|ui| {
                            let area = ui
                                .custom_area(
                                    tag,
                                    size.width as f32
                                        * factor
                                        * if self.preview == Preview::SideBySide {
                                            2.
                                        } else {
                                            1.
                                        },
                                    size.height as f32 * factor,
                                )
                                .revision(self.revision)
                                .response();
                            self.image_input(ui, &area);
                        });
                    }
                }
            }
        });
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
        ui.set_click_through(self.click_through);
        if close {
            ui.close_window();
        }
    }

    pub(crate) fn draw(&self, frame: &mut Frame<'_>, rect: Rect) {
        let Some((size, stride, bytes)) = self.content.as_ref().and_then(PinContent::pixels) else {
            return;
        };
        let rect = self.original_rect(rect);
        self.blit(frame, rect, size, stride, bytes);
        let mut translated = rect;
        if self.preview == Preview::SideBySide {
            translated.x = rect.right();
            self.blit(frame, translated, size, stride, bytes);
        }
        for (i, span) in self.highlights.iter().enumerate() {
            let selected = self.selected.binary_search(&i).is_ok();
            if selected || self.preview != Preview::InPlace {
                frame.rect(
                    highlight(rect, span),
                    Color::hex(0x33afff).alpha(if selected { 0.55 } else { 0.12 }),
                );
            }
        }
        if self.preview != Preview::Original {
            draw_translations(frame, translated, &self.translations);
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
            frame.bgra_opaque(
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
            let nearest = |i: u32, n: u32, dst: u32| {
                ((2 * u64::from(i) + 1) * u64::from(n) / (2 * u64::from(dst))) as usize
            };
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
                    frame.bgra_opaque((left, top), count, 1, row.len(), &row, rect);
                }
            }
        }
    }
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
        self.declare(ui, 0);
    }
    fn paint(&mut self, _: u32, frame: &mut Frame<'_>, rect: Rect) {
        self.draw(frame, rect);
    }
}
