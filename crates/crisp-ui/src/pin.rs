//! Frameless, non-activating pins. The native surface and the source mapping
//! have the same lifetime. Zoom never expands a pin into a full-size bitmap.
use crate::overlay::Overlay;
use cpui::{App, Color, Font, Frame, Key, Options, Rect, Ui};
use crisp_core::SizeU32;
use crisp_document::Image;
use crisp_ipc::{Message, OcrHighlightDto, PinOpenDto, QrDto, ReadOnlySnapshot, SnapshotDesc};
use std::{
    io,
    time::{Duration, Instant},
};

enum Content {
    Snapshot(Box<Overlay>),
    Rendered(Image),
    Snippet(String),
}

impl Content {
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
            Self::Snippet(_) => None,
        }
    }
}

pub struct PinWindowState {
    id: u64,
    title: String,
    content: Option<Content>,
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

    pub(crate) fn from_overlay(dto: PinOpenDto, source: Option<Overlay>) -> io::Result<Self> {
        if source.as_ref().map(Overlay::desc) != dto.snapshot_desc {
            return Err(io::Error::other("pin lease mismatch"));
        }
        let content = match (source, dto.text_snippet) {
            (Some(source), _) => Content::Snapshot(Box::new(source)),
            (None, Some(text)) => Content::Snippet(text),
            _ => return Err(io::Error::other("empty pin")),
        };
        Ok(Self::with_content(
            dto.pin_id,
            dto.title,
            content,
            dto.qr_payloads,
        ))
    }

    pub fn from_image(id: u64, title: String, image: Image, qrs: Vec<QrDto>) -> Self {
        Self::with_content(id, title, Content::Rendered(image), qrs)
    }

    fn with_content(id: u64, title: String, content: Content, qrs: Vec<QrDto>) -> Self {
        Self {
            id,
            title,
            content: Some(content),
            zoom: 1.,
            opacity: 1.,
            click_through: false,
            restore_at: None,
            qrs,
            highlights: Vec::new(),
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
            Content::Snapshot(source) => Some(source.desc()),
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
        self.highlights.clear();
        Some(Message::PinClose(self.id))
    }

    pub fn options(&self) -> Options {
        let mut size = (460., 240.);
        let mut opts = Options::new(&self.title)
            .nonactivating()
            .always_on_top(true)
            .decorations(false)
            .transparent(true)
            .click_through(self.click_through)
            .min_size(410, 120);
        if let Some(content) = &self.content
            && let Some((dims, _, _)) = content.pixels()
        {
            let mut scale = 1.;
            if let Content::Snapshot(source) = content {
                opts.color_space = source.space();
                let ratio = source.desc().scale;
                scale = ratio.numerator.get() as f32 / ratio.denominator.get() as f32;
            }
            size = (
                (dims.width as f32 * self.zoom / scale).clamp(410., 960.),
                (dims.height as f32 * self.zoom / scale + 44.).clamp(120., 720.),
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
                    close |= ui.button("×").small().tooltip("Close pin").clicked();
                });
            if let Some(content) = &self.content {
                match content {
                    Content::Snippet(text) => {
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
                    _ => {
                        let (size, _, _) = content.pixels().unwrap();
                        let factor = self.zoom / ui.scale_factor();
                        ui.scroll().fill().both_axes().children(|ui| {
                            let area = ui
                                .custom_area(
                                    tag,
                                    size.width as f32 * factor,
                                    size.height as f32 * factor,
                                )
                                .revision(self.revision)
                                .response();
                            if area.clicked()
                                && let Some((x, y)) = ui.input().pointer
                            {
                                let rect = area.rect();
                                if let Some(qr) =
                                    self.qrs.iter().find(|q| pill(rect, q).contains(x, y))
                                {
                                    ui.copy_text(&qr.raw);
                                } else if let Some(span) = self
                                    .highlights
                                    .iter()
                                    .find(|span| highlight(rect, span).contains(x, y))
                                {
                                    ui.copy_text(&span.text);
                                }
                            }
                        });
                    }
                }
            }
        });
        ui.set_click_through(self.click_through);
        if close {
            ui.close_window();
        }
    }

    pub(crate) fn draw(&self, frame: &mut Frame<'_>, rect: Rect) {
        let Some((size, stride, bytes)) = self.content.as_ref().and_then(Content::pixels) else {
            return;
        };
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
        for span in &self.highlights {
            frame.rect(highlight(rect, span), Color::hex(0x33afff).alpha(0.30));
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
}

fn highlight(rect: Rect, span: &OcrHighlightDto) -> Rect {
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

impl App for PinWindowState {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.declare(ui, 0);
    }
    fn paint(&mut self, _: u32, frame: &mut Frame<'_>, rect: Rect) {
        self.draw(frame, rect);
    }
}
