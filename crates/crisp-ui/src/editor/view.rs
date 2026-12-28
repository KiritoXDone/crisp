use super::*;
use crate::overlay::{scaled, subtract};
use CaptureCommitAction::*;
use cpui::{App, Font, Frame, Key, Place, Shortcut, Sizing, Ui};
use crisp_document::{Quality, TILE_SIZE, selection_damage};

pub const TOOLS: [(Tool, &str); 14] = [
    (Tool::Select, "Select"),
    (Tool::Rect, "Rect"),
    (Tool::Ellipse, "Ellipse"),
    (Tool::Line, "Line"),
    (Tool::Arrow, "Arrow"),
    (Tool::CurvedArrow, "Curve"),
    (Tool::FreehandPen, "Pen"),
    (Tool::Highlighter, "Highlight"),
    (Tool::Text, "Text"),
    (Tool::NumberedStep, "Step"),
    (Tool::Mosaic, "Mosaic"),
    (Tool::GaussianBlur, "Blur"),
    (Tool::Spotlight, "Spotlight"),
    (Tool::RedactBox, "Redact"),
];
impl Tool {
    // Lowercase toolbar labels are the preference IDs. Always keep Select
    // available so a user can return from drawing to changing the crop.
    pub fn label(self) -> &'static str {
        TOOLS.iter().find(|(tool, _)| *tool == self).unwrap().1
    }

    pub fn visible(self, prefs: &UiPreferencesDto) -> bool {
        self == Tool::Select
            || !prefs
                .hidden_tools
                .iter()
                .any(|id| id.eq_ignore_ascii_case(self.label()))
    }
}

const SWATCHES: [u32; 6] = [0xf24955, 0xffc849, 0x23ca87, 0x3686ff, 0xffffff, 0x101318];
const WIDTHS: [u16; 4] = [1, 3, 6, 12];
const ACTIONS: [&str; 7] = [
    "Copy image",
    "Copy path",
    "Save PNG",
    "Pin",
    "OCR",
    "Hide PII",
    "Cancel",
];

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Hud {
    selection: RectI32,
    hovering: bool,
    pointer: PointI32,
    format: ColorFormat,
    loupe: Option<Rect>,
    bar: Option<Rect>,
    style: Style,
    tool: Tool,
    decorated: bool,
    dark: bool,
}

fn segment_damage(strips: &mut Vec<Rect>, (x, y): (f32, f32), (u, v): (f32, f32), pad: f32) {
    let (dx, dy) = (u - x, v - y);
    let count = (dx.abs().min(dy.abs()) / 256.).ceil().clamp(1., 8.);
    let (w, h) = (dx / count, dy / count);
    for i in 0..count as usize {
        let start_x = x + i as f32 * w + w.min(0.);
        let start_y = y + i as f32 * h + h.min(0.);
        strips.push(Rect::new(start_x, start_y, w.abs() + 1., h.abs() + 1.).inset(-pad, -pad));
    }
}

impl EditorOverlay {
    pub(super) fn invalidate_bar(&mut self) {
        self.dirty.extend(self.painted.and_then(|hud| hud.bar));
    }

    fn tool_rows(&self) -> usize {
        self.visible_tools.len().div_ceil(7)
    }

    fn hud(&self, scale: f32) -> Hud {
        let selection = self.selection().unwrap_or_default();
        let (x, y) = self.local(self.pointer);
        let screen = self.source.bounds();
        let translating = self.intent == CaptureIntent::QuickTranslate;
        let loupe = (self.tool == Tool::Select
            && (!translating || self.gesture.is_some() || self.candidate().is_some()))
        .then(|| {
            let place = |v: f32, size: f32, limit: f32| {
                let gap = 20. * scale;
                if v + gap + size <= limit {
                    v + gap
                } else {
                    (v - gap - size).max(0.)
                }
            };
            let (w, h) = (216. * scale, 154. * scale);
            Rect::new(place(x, w, screen.w), place(y, h, screen.h), w, h)
        });
        let bar = (!translating
            && self.gesture.is_none()
            && self.text.at.is_none()
            && self.candidate().is_none()
            && !selection.size.is_empty())
        .then(|| {
            let r = self.rect(selection);
            let w = (602. * scale).min(screen.w);
            let h = (32. * (self.tool_rows() + 2) as f32 * scale).min(screen.h);
            let gap = 12. * scale;
            let y = if r.bottom() + gap + h <= screen.h {
                r.bottom() + gap
            } else if r.y >= gap + h {
                r.y - gap - h
            } else {
                screen.h - h - gap
            };
            Rect::new((r.right() - w).clamp(0., screen.w - w), y.max(0.), w, h)
        });
        Hud {
            selection,
            hovering: self.candidate().is_some(),
            pointer: self.pointer,
            format: self.format,
            loupe,
            bar,
            style: self.style,
            tool: self.tool,
            dark: self.dark,
            decorated: self.beautify.preset.is_some() || self.beautify.watermark != Watermark::Off,
        }
    }

    fn damage(&self, scale: f32) -> Vec<Rect> {
        // CPUI may rebuild layout several times before one paint. Keep all
        // edits pending until paint, including changes from an earlier pass.
        let mut dirty = self.dirty.clone();
        let now = self.hud(scale);
        if let Some(old) = self.painted {
            if (old.selection, old.hovering) != (now.selection, now.hovering) {
                // Hover only changes the candidate outline. Begin revealing
                // the interior when the pointer locks or resizes a selection.
                let revealed = |hud: Hud| {
                    if hud.hovering {
                        RectI32::default()
                    } else {
                        hud.selection
                    }
                };
                for r in selection_damage(revealed(old), revealed(now)) {
                    dirty.push(self.rect(r));
                }
                for r in [old.selection, now.selection] {
                    if !r.size.is_empty() {
                        let r = self.rect(r);
                        subtract(r.inset(-7., -7.), r.inset(7., 7.), |s| dirty.push(s));
                    }
                }
            }
            if (old.loupe, old.pointer, old.format, old.selection, old.dark)
                != (now.loupe, now.pointer, now.format, now.selection, now.dark)
            {
                dirty.extend(old.loupe);
                dirty.extend(now.loupe);
            }
            if (old.bar, old.tool, old.style, old.decorated, old.dark)
                != (now.bar, now.tool, now.style, now.decorated, now.dark)
            {
                dirty.extend(old.bar);
                dirty.extend(now.bar);
            }
        }
        let bounds = self.source.bounds();
        dirty
            .into_iter()
            .map(|r| scaled(r.intersect(bounds), scale))
            .collect()
    }

    pub(super) fn segment_damage(&mut self, start: PointI32, end: PointI32, pad: f32) {
        let (a, b) = (self.local(start), self.local(end));
        segment_damage(&mut self.dirty, a, b, pad);
    }

    // Coverage rectangles are deliberately conservative in the document
    // index. Avoid invalidating the empty interior of long, thin strokes.
    pub(super) fn outline_damage(&self) -> Option<Vec<Rect>> {
        let layer = self.document.layers().last()?;
        let r = self.rect(layer.bounds);
        let width = f32::from(layer.style.stroke_width);
        let mut strips = Vec::new();
        match &layer.primitive {
            Primitive::Rect => {
                subtract(r, r.inset(width + 1., width + 1.), |s| strips.push(s));
            }
            Primitive::Line { from, to } | Primitive::Arrow { from, to } => {
                segment_damage(&mut strips, self.local(*from), self.local(*to), width + 2.);
                if matches!(layer.primitive, Primitive::Arrow { .. }) {
                    let (x, y) = self.local(*to);
                    let pad = 5. * width + 2.;
                    strips.push(Rect::new(x - pad, y - pad, 2. * pad + 1., 2. * pad + 1.));
                }
            }
            Primitive::FreehandPen(points) | Primitive::Highlighter(points) if points.len() > 1 => {
                // Bound the number of dirty rectangles even for a long pen stroke.
                let count = points.len().div_ceil(12);
                for start in (0..points.len() - 1).step_by(count) {
                    let end = (start + count).min(points.len() - 1);
                    if start + 1 == end {
                        segment_damage(
                            &mut strips,
                            self.local(points[start].position),
                            self.local(points[end].position),
                            width + 2.,
                        );
                    } else {
                        let mut bounds = inclusive(points[start].position, points[end].position);
                        for sample in &points[start + 1..end] {
                            bounds = enclosing(bounds, sample.position);
                        }
                        strips.push(self.rect(bounds).inset(-width - 2., -width - 2.));
                    }
                }
            }
            _ => return None,
        }
        Some(strips)
    }

    pub(super) fn preview_damage(&mut self, start: PointI32, end: PointI32) {
        if matches!(self.tool, Tool::Line | Tool::Arrow | Tool::CurvedArrow) {
            self.segment_damage(start, end, f32::from(self.style.stroke_width) + 2.);
        } else {
            let r = self.rect(inclusive(start, end));
            subtract(r, r.inset(2., 2.), |s| self.dirty.push(s));
        }
    }

    fn press_bar(&mut self, bar: Rect, x: f32, y: f32) {
        let rows = self.tool_rows();
        let row = ((y - bar.y) * (rows + 2) as f32 / bar.h) as usize;
        let fraction = (x - bar.x) / bar.w;
        let col = ((fraction * 7.) as usize).min(6);
        match row {
            r if r < rows => {
                let start = r * 7;
                let count = (self.visible_tools.len() - start).min(7);
                let index = start + ((fraction * count as f32) as usize).min(count - 1);
                self.set_tool(self.visible_tools[index].0);
            }
            r if r == rows => match (fraction * 13.) as usize {
                i @ 0..=5 => {
                    let [_, r, g, b] = SWATCHES[i].to_be_bytes();
                    self.set_color([r, g, b]);
                }
                i @ 6..=9 => self.set_stroke_width(WIDTHS[i - 6]),
                10 => self.undo(),
                11 => self.redo(),
                _ => self.beautify.open = true,
            },
            _ => {
                self.outcome = Some(match col {
                    0 => EditorOutcome::Commit(CopyImage),
                    1 => EditorOutcome::Commit(CopyPath),
                    2 => EditorOutcome::Commit(SavePng(None)),
                    3 => EditorOutcome::Commit(Pin),
                    4 => EditorOutcome::Commit(RunOcr),
                    5 => EditorOutcome::AutoRedactPii,
                    _ => EditorOutcome::Cancel,
                })
            }
        }
    }

    fn interact(&mut self, ui: &mut Ui<'_>) -> Result<(), doc::Error> {
        let scale = ui.scale_factor();
        let input = ui.input();
        if self.beautify.open {
            if input.secondary || input.keys.contains(&Key::Escape) {
                self.beautify.open = false;
            }
            return Ok(());
        }
        if input.secondary || input.keys.contains(&Key::Escape) {
            if self.text.at.is_some() {
                self.text = TextEntry::default();
            } else {
                self.outcome = Some(EditorOutcome::Cancel);
            }
            return Ok(());
        }
        if self.text.at.is_some() || self.exporting || self.translation.pending() {
            return Ok(());
        }
        if self.gesture.is_none() && ui.shortcut_pressed(Shortcut::new('c').alt()) {
            if self.intent == CaptureIntent::QuickTranslate {
                self.set_capture_intent(CaptureIntent::Standard);
            } else if self.beautify.preset.is_some() || self.beautify.watermark != Watermark::Off {
                self.notice = "Turn off styling before translating".into();
            } else {
                self.set_capture_intent(CaptureIntent::QuickTranslate);
                if self.candidate().is_none() && self.selection().is_some() {
                    self.outcome = Some(EditorOutcome::QuickTranslate);
                }
            }
            return Ok(());
        }
        if self.intent == CaptureIntent::QuickTranslate && input.cancel {
            self.outcome = Some(EditorOutcome::Cancel);
            return Ok(());
        }
        if self.gesture.is_none() && self.intent != CaptureIntent::QuickTranslate {
            for key in &input.keys {
                match key {
                    Key::Undo => self.undo(),
                    Key::Redo => self.redo(),
                    Key::Left => {
                        self.nudge(Direction::Left, input.shift);
                    }
                    Key::Right => {
                        self.nudge(Direction::Right, input.shift);
                    }
                    Key::Up => {
                        self.nudge(Direction::Up, input.shift);
                    }
                    Key::Down => {
                        self.nudge(Direction::Down, input.shift);
                    }
                    Key::Enter => self.outcome = Some(EditorOutcome::Commit(CopyImage)),
                    _ => {}
                }
            }
            if ui.shortcut_pressed(Shortcut::new('c')) || input.text.eq_ignore_ascii_case("c") {
                ui.copy_text(self.picked_color());
                self.cycle_color();
                return Ok(());
            }
        }
        let physical = |(x, y): (f32, f32)| (x * scale, y * scale);
        let cursor = input.pointer.map(physical);
        let mut samples = input.drag_samples.iter().copied().map(physical);
        if input.pressed
            && let Some(start) = samples.next().or(cursor)
        {
            if let Some(bar) = self.hud(scale).bar
                && bar.contains(start.0, start.1)
            {
                self.press_bar(bar, start.0, start.1);
                return Ok(());
            }
            self.pointer_down(self.physical(start));
            if self.text.at.is_some() {
                ui.focus_window();
                return Ok(());
            }
        }
        if self.gesture.is_some() && matches!(self.tool, Tool::FreehandPen | Tool::Highlighter) {
            for sample in samples {
                self.pointer_move(self.physical(sample));
            }
        }
        if let Some(cursor) = cursor {
            let p = self.physical(cursor);
            if self.pointer != p || self.selection().is_none() {
                self.pointer_move(p);
            }
        }
        if input.released || input.cancel {
            self.pointer_up(self.pointer)?;
        }
        Ok(())
    }

    pub(crate) fn declare(&mut self, ui: &mut Ui<'_>, tag: u32) {
        let s = ui.scale_factor();
        ui.set_appearance(crate::settings::appearance(self.theme));
        self.dark = ui.theme().is_dark();
        if let Err(error) = self.interact(ui) {
            self.notice = error.to_string();
        }
        if !matches!(self.outcome, Some(EditorOutcome::Cancel)) {
            self.poll_translation(ui);
        }
        let damage = self.damage(s);
        ui.custom_area(tag, Sizing::FILL, Sizing::FILL)
            .opaque()
            .revision(self.descriptor().generation.0)
            .damage(&damage)
            .track_pointer();
        if self.beautify.open {
            self.beautify.show(ui, self.source.bounds().w / s);
        }
        if let Some(p) = self.text.at {
            let (x, y) = self.local(p);
            let done = ui
                .overlay(Place::At(x / s, y / s))
                .w(340)
                .p(6)
                .bg_surface()
                .rounded_md()
                .children(|ui| {
                    let mut done = false;
                    ui.row().w_fill().gap(4).children(|ui| {
                        let input = ui
                            .text_input(&mut self.text.value)
                            .w_fill()
                            .autofocus()
                            .placeholder("Type an annotation")
                            .max_length(4096)
                            .response();
                        if !input.focused() {
                            ui.focus(&input);
                        }
                        done = input.submitted();
                        done |= ui.button("Apply").primary().clicked();
                    });
                    done
                });
            if done {
                if let Err(e) = self.commit_text() {
                    self.notice = e.to_string();
                }
                ui.request_repaint();
            }
        }
        if !self.notice.is_empty() {
            ui.overlay(Place::At(12., 12.))
                .p(10)
                .rounded_md()
                .bg_surface()
                .children(|ui| {
                    ui.text(&self.notice);
                });
        }
    }

    fn draw_tiles(&mut self, frame: &mut Frame<'_>, rect: Rect) -> Result<(), doc::Error> {
        if self.document.layers().is_empty() && self.filter_preview.is_none() {
            return Ok(());
        }
        let (x, y, w, h) = frame.damage_rect();
        let (x, y) = (x.max(0) as u32, y.max(0) as u32);
        let d = self.descriptor();
        let scale = frame.scale();
        let effect_clip = self
            .filter_preview
            .as_ref()
            .and_then(|doc| doc.layers().last())
            .map(|layer| scaled(self.rect(layer.bounds), scale));
        let canvas = self.document.canvas();
        let src = snapshot(&self.source, canvas)?;
        for ty in y / TILE_SIZE..(y + h as u32).min(d.height).div_ceil(TILE_SIZE) {
            for tx in x / TILE_SIZE..(x + w as u32).min(d.width).div_ceil(TILE_SIZE) {
                let (dx, dy) = (tx * TILE_SIZE, ty * TILE_SIZE);
                let tile = RectI32 {
                    origin: canvas.origin.checked_offset(dx as i32, dy as i32).unwrap(),
                    size: SizeU32 {
                        width: TILE_SIZE.min(d.width - dx),
                        height: TILE_SIZE.min(d.height - dy),
                    },
                };
                let mut blit = |doc: &AnnotationDocument,
                                quality: Quality,
                                clip: Rect|
                 -> Result<(), doc::Error> {
                    if frame.damaged(clip) && !doc.query(tile).is_empty() {
                        let image = self.tiles.render_tile(doc, src, tx, ty, quality)?;
                        frame.bgra_opaque(
                            (dx as f32 / frame.scale(), dy as f32 / frame.scale()),
                            tile.size.width,
                            tile.size.height,
                            image.stride(),
                            image.bytes(),
                            clip,
                        );
                    }
                    Ok(())
                };
                blit(&self.document, Quality::Full, rect)?;
                if let (Some(preview), Some(clip)) = (&self.filter_preview, effect_clip) {
                    blit(preview, Quality::Preview, clip)?;
                }
            }
        }
        Ok(())
    }

    fn preview(&self, frame: &mut Frame<'_>, rect: Rect) {
        let Some(Gesture::Draw(stroke)) = &self.gesture else {
            return;
        };
        let s = frame.scale();
        let [b, g, r, _] = self.style.color;
        let color = Color::hex(u32::from_be_bytes([0, r, g, b]));
        let width = f32::from(self.style.stroke_width) / s;
        let line = |a, b| {
            let (x, y) = self.local(a);
            let (u, v) = self.local(b);
            cpui::Stroke::Line(x / s, y / s, u / s, v / s)
        };
        match self.tool {
            Tool::RedactBox => frame.rect(
                scaled(self.rect(inclusive(stroke.start, stroke.end)), s),
                Color::hex(0),
            ),
            Tool::Mosaic | Tool::GaussianBlur => {}
            Tool::FreehandPen | Tool::Highlighter => {
                let highlight = self.tool == Tool::Highlighter;
                let width = if highlight { width * 3. } else { width };
                let color = if highlight { color.alpha(0.38) } else { color };
                for pair in stroke.samples.windows(2) {
                    let (a, b) = (pair[0].position, pair[1].position);
                    if frame.damaged(scaled(self.rect(inclusive(a, b)), s).inset(-width, -width)) {
                        frame.stroke(&[line(a, b)], width, color, rect);
                    }
                }
            }
            Tool::Line | Tool::Arrow | Tool::CurvedArrow => {
                frame.stroke(&[line(stroke.start, stroke.end)], width, color, rect)
            }
            _ => {
                let r = self.rect(inclusive(stroke.start, stroke.end));
                subtract(r, r.inset(2., 2.), |edge| {
                    frame.rect(scaled(edge, s), color)
                });
            }
        }
    }

    fn panel_color(&self) -> Color {
        Color::hex(if self.dark { 0x17191f } else { 0xf7f8fc })
    }

    fn label_color(&self) -> Color {
        Color::hex(if self.dark { 0xffffff } else { 0x17191f })
    }

    fn draw_loupe(&self, frame: &mut Frame<'_>, r: Rect) {
        let (x, y) = self.local(self.pointer);
        frame.rounded(r, 10., self.panel_color());
        for j in -4..=4 {
            for i in -4..=4 {
                let [a, b, c] = self.source.sample((x + i as f32, y + j as f32));
                frame.rect(
                    Rect::new(
                        r.x + 103. + 10. * i as f32,
                        r.y + 48. + 10. * j as f32,
                        10.,
                        10.,
                    ),
                    Color::hex(u32::from_be_bytes([0, a, b, c])),
                );
            }
        }
        let center = Rect::new(r.x + 103., r.y + 48., 10., 10.);
        subtract(center, center.inset(1., 1.), |edge| {
            frame.rect(edge, Color::hex(0xffffff))
        });
        let size = self.selection().unwrap_or_default().size;
        let label = format!(
            "{} × {}   ·   {}, {}",
            size.width, size.height, self.pointer.x, self.pointer.y
        );
        for (line, y) in [(self.picked_color(), 117.), (label, 140.)] {
            frame.text(
                Font::ui(13.),
                (r.x + 10., r.y + y),
                &line,
                self.label_color(),
                r,
            );
        }
    }

    fn draw_bar(&self, frame: &mut Frame<'_>, bar: Rect) {
        frame.rounded(bar, 10., self.panel_color());
        let rows = self.tool_rows();
        let height = bar.h / (rows + 2) as f32;
        let cell = |row: usize, i: usize, n: usize| {
            Rect::new(
                bar.x + bar.w * i as f32 / n as f32,
                bar.y + height * row as f32,
                bar.w / n as f32,
                height,
            )
        };
        let label = |f: &mut Frame<'_>, r: Rect, text: &str, selected: bool| {
            if selected {
                f.rounded(r.inset(2., 2.), 6., Color::hex(0x0978df));
            }
            f.text(
                Font::ui(13.),
                (r.x + 7., r.y + 20.),
                text,
                if selected {
                    Color::hex(0xffffff)
                } else {
                    self.label_color()
                },
                r,
            );
        };
        for (row, tools) in self.visible_tools.chunks(7).enumerate() {
            for (col, (tool, name)) in tools.iter().enumerate() {
                label(frame, cell(row, col, tools.len()), name, *tool == self.tool);
            }
        }
        for (i, swatch) in SWATCHES.into_iter().enumerate() {
            let r = cell(rows, i, 13);
            let color = self.source.space().ui_color(Color::hex(swatch));
            let [b, g, rgb, _] = self.style.color;
            if [rgb, g, b] == [color.r, color.g, color.b].map(|c| (c * 255.).round() as u8) {
                frame.rounded(r.inset(2., 2.), 6., Color::hex(0x0978df));
            }
            frame.rounded(r.inset(6., 6.), 4., color);
        }
        for (i, w) in WIDTHS.iter().enumerate() {
            label(
                frame,
                cell(rows, 6 + i, 13),
                &format!("{w}px"),
                *w == self.style.stroke_width,
            );
        }
        label(frame, cell(rows, 10, 13), "Undo", false);
        label(frame, cell(rows, 11, 13), "Redo", false);
        label(
            frame,
            cell(rows, 12, 13),
            "Style",
            self.beautify.preset.is_some() || self.beautify.watermark != Watermark::Off,
        );
        for (i, name) in ACTIONS.iter().enumerate() {
            label(frame, cell(rows + 1, i, 7), name, i == 0);
        }
    }

    pub(crate) fn draw(&mut self, frame: &mut Frame<'_>, rect: Rect) {
        self.source.background(frame, rect);
        if let Err(error) = self.draw_tiles(frame, rect) {
            frame.rect(rect, Color::hex(0x17191f));
            self.notice = error.to_string();
            return;
        }
        self.preview(frame, rect);
        let s = frame.scale();
        let hud = self.hud(s);
        if hud.hovering || hud.selection.size.is_empty() {
            frame.rect(rect, Color::hex(0).alpha(0.35));
            if hud.hovering {
                let candidate = self.rect(hud.selection);
                let accent = self.source.space().ui_color(Color::hex(0x278cff));
                subtract(candidate, candidate.inset(2., 2.), |edge| {
                    frame.rect(scaled(edge, s), accent)
                });
            }
        } else {
            let selection = self.rect(hud.selection);
            self.source.draw_selection(frame, selection);
            crate::pin::draw_translations(frame, scaled(selection, s), &self.translation.blocks);
        }
        if let Some(loupe) = hud.loupe.map(|r| scaled(r, s))
            && frame.damaged(loupe)
        {
            self.draw_loupe(frame, loupe);
        }
        if let Some(bar) = hud.bar.map(|r| scaled(r, s))
            && frame.damaged(bar)
        {
            self.draw_bar(frame, bar);
        }
        self.dirty.clear();
        self.painted = Some(hud);
    }
}

impl App for EditorOverlay {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.declare(ui, 0);
    }
    fn paint(&mut self, _: u32, frame: &mut Frame<'_>, rect: Rect) {
        self.draw(frame, rect);
    }
}
