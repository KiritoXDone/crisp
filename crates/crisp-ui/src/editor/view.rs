use super::*;
use crate::overlay::{scaled, subtract};
use CaptureCommitAction::CopyImage;
use capsule::{Capsules, Chrome};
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

    pub(crate) fn shortcut(self) -> char {
        match self {
            Self::Select => 'v',
            Self::Rect => 'r',
            Self::Ellipse => 'e',
            Self::Line => 'l',
            Self::Arrow => 'a',
            Self::CurvedArrow => 'q',
            Self::FreehandPen => 'p',
            Self::Highlighter => 'h',
            Self::Text => 't',
            Self::NumberedStep => 'n',
            Self::Mosaic => 'm',
            Self::GaussianBlur => 'b',
            Self::Spotlight => 's',
            Self::RedactBox => 'x',
        }
    }

    pub(crate) fn extended_id(self) -> Option<&'static str> {
        Some(match self {
            Self::Line => "show:line",
            Self::CurvedArrow => "show:curve",
            Self::Highlighter => "show:highlight",
            Self::NumberedStep => "show:step",
            Self::GaussianBlur => "show:blur",
            Self::Spotlight => "show:spotlight",
            _ => return None,
        })
    }

    pub fn visible(self, prefs: &UiPreferencesDto) -> bool {
        let has = |name: &str| {
            prefs
                .hidden_tools
                .iter()
                .any(|id| id.eq_ignore_ascii_case(name))
        };
        self == Tool::Select || (!has(self.label()) && self.extended_id().is_none_or(has))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Hud {
    selection: RectI32,
    hovering: bool,
    layer: Option<(usize, usize)>,
    pointer: PointI32,
    format: ColorFormat,
    loupe: Option<Rect>,
    copied: Option<Rect>,
    badge: Option<Rect>,
    capsules: Option<Capsules>,
    hot: Option<Rect>,
    tools: u16,
    pinned: u8,
    locale: Locale,
    chrome: Chrome,
    style: Style,
    tool: Tool,
    beautify: (bool, Option<doc::BeautifyPreset>, Watermark),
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
    fn hud(&self, scale: f32) -> Hud {
        let selection = self.selection().unwrap_or_default();
        let screen = if self.image_editor {
            self.viewport
        } else {
            scaled(self.source.bounds(), scale)
        };
        let (x, y) = self.local(self.pointer);
        let (x, y) = (x / scale, y / scale);
        let select_only = self.intent.select_only() || self.record.is_some();
        let hovering = self.candidate().is_some();
        let selected = !hovering && !selection.size.is_empty();
        let layer = self
            .session
            .active_candidate_index()
            .filter(|_| self.candidates().len() > 1)
            .map(|index| (index + 1, self.candidates().len()));
        let crop = if selected || hovering {
            scaled(self.rect(selection), scale)
        } else {
            Rect::default()
        };
        let capsules =
            (selected && !select_only && self.gesture.is_none() && self.text.at.is_none())
                .then(|| self.capsules(screen, crop));
        let hot = capsules.and_then(|caps| self.hovered(caps, (x, y)));
        let loupe = (self.tool == Tool::Select
            && !self.more
            && !self.beautify.open
            && !capsules.is_some_and(|caps| caps.contains(x, y))
            && (!select_only || self.gesture.is_some() || hovering))
            .then(|| {
                let place = |v: f32, size: f32, limit: f32| {
                    if v + 20. + size <= limit {
                        v + 20.
                    } else {
                        (v - 20. - size).max(0.)
                    }
                };
                let (w, h) = (208., 148.);
                Rect::new(place(x, w, screen.w), place(y, h, screen.h), w, h)
            });
        let badge = (selected || hovering).then(|| {
            let size = selection.size;
            let digits = size.width.ilog10() + size.height.ilog10() + 2;
            let extra = layer.map_or(0., |(i, n)| 88. + 8. * (i.ilog10() + n.ilog10()) as f32);
            let width = (42. + 8. * digits as f32 + extra).min(screen.w);
            let x = crop.x.min(screen.w - width);
            let y = if crop.y >= 32. {
                crop.y - 32.
            } else {
                crop.y + 8.
            };
            let mut r = Rect::new(x, y.min((screen.h - 24.).max(0.)), width, 24.);
            if let Some(caps) = capsules {
                for bar in [Some(caps.primary), caps.secondary].into_iter().flatten() {
                    let overlap = bar.rect.intersect(r);
                    if overlap.w > 0. && overlap.h > 0. {
                        r.y = (bar.rect.y - 30.).max(0.);
                    }
                }
            }
            r
        });
        Hud {
            selection,
            hovering,
            layer,
            pointer: self.pointer,
            format: self.format,
            loupe,
            copied: self.copied_until.map(|_| {
                let (x, y) = loupe.map_or(((screen.w - 132.).max(0.), 12.), |r| {
                    (r.x + 44., r.y + 121.)
                });
                Rect::new(x, y, 120., 22.)
            }),
            badge,
            capsules,
            hot,
            pinned: self.pinned,
            tools: self
                .visible_tools
                .iter()
                .fold(0, |mask, (tool, _)| mask | 1 << (*tool as u16)),
            chrome: self.chrome,
            locale: self.locale,
            style: self.style,
            tool: self.tool,
            beautify: (
                self.beautify.open,
                self.beautify.preset,
                self.beautify.watermark,
            ),
        }
    }

    fn damage(&self, scale: f32) -> Vec<Rect> {
        // CPUI may rebuild layout several times before one paint. Keep all
        // edits pending until paint, including changes from an earlier pass.
        let mut dirty = self.dirty.clone();
        let now = self.hud(scale);
        if let Some(old) = self.painted
            && (old.selection, old.hovering) != (now.selection, now.hovering)
        {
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
        let bounds = self.source.bounds();
        for rect in &mut dirty {
            *rect = scaled(rect.intersect(bounds), scale);
        }
        if let Some(old) = self.painted {
            // The HUD lives in logical coordinates. Submit each changed surface
            // independently, leaving strip intersections to CPUI's disjoint region.
            let mut update = |before: Option<Rect>, after: Option<Rect>, changed: bool| {
                if before != after || changed || old.chrome != now.chrome {
                    dirty.extend(before);
                    if before != after {
                        dirty.extend(after);
                    }
                }
            };
            update(
                old.loupe,
                now.loupe,
                (old.pointer, old.format) != (now.pointer, now.format),
            );
            update(
                old.badge,
                now.badge,
                old.selection.size != now.selection.size || old.layer != now.layer,
            );
            update(old.copied, now.copied, old.locale != now.locale);
            let primary = |h: Hud| h.capsules.map(|c| c.primary.rect);
            let secondary = |h: Hud| h.capsules.and_then(|c| c.secondary).map(|r| r.rect);
            let menu = |h: Hud| h.capsules.and_then(|c| c.menu);
            let tools_changed =
                old.tool != now.tool || old.tools != now.tools || old.pinned != now.pinned;
            update(
                primary(old),
                primary(now),
                tools_changed || old.beautify != now.beautify || menu(old) != menu(now),
            );
            update(
                secondary(old),
                secondary(now),
                tools_changed || old.style != now.style || old.beautify != now.beautify,
            );
            update(menu(old), menu(now), old.locale != now.locale);
            update(old.hot, now.hot, false);
        }
        dirty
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

    pub(super) fn toggle_translate(&mut self) {
        if self.intent == CaptureIntent::QuickTranslate {
            self.set_capture_intent(CaptureIntent::Standard);
        } else if self.beautify.preset.is_some() || self.beautify.watermark != Watermark::Off {
            self.notice = i18n::t(
                self.locale,
                "请先关闭美化与水印再翻译",
                "Turn off styling before translating",
            )
            .into();
        } else {
            self.set_capture_intent(CaptureIntent::QuickTranslate);
            if self.candidate().is_none() && self.selection().is_some() {
                self.outcome = Some(EditorOutcome::QuickTranslate);
            }
        }
    }

    fn interact(&mut self, ui: &mut Ui<'_>) -> Result<(), doc::Error> {
        let scale = ui.scale_factor();
        let input = ui.input();
        if self.exporting {
            return Ok(());
        }
        if input.cancel {
            if ui.window_focused() && self.intent == CaptureIntent::QuickTranslate {
                self.outcome = Some(EditorOutcome::Cancel);
            }
            self.cancel_gesture();
            return Ok(());
        }
        if input.secondary || input.keys.contains(&Key::Escape) {
            if self.record.take().is_some() {
                self.set_capture_intent(CaptureIntent::Standard);
            } else if self.more {
                self.more = false;
            } else if self.beautify.open {
                self.beautify.open = false;
                self.style_options = false;
            } else if self.text.at.is_some() {
                self.text = TextEntry::default();
            } else {
                self.outcome = Some(EditorOutcome::Cancel);
            }
            return Ok(());
        }
        if self.style_options || self.record.is_some() {
            return Ok(());
        }
        if self.text.at.is_some() || self.translation.pending() {
            return Ok(());
        }
        if self.gesture.is_none()
            && !self.more
            && !self.beautify.open
            && ui.shortcut_pressed(Shortcut::new('c').alt())
        {
            self.toggle_translate();
            return Ok(());
        }
        if self.gesture.is_none() && !self.intent.select_only() && !self.more && !self.beautify.open
        {
            if input.preedit.is_empty()
                && !input.alt
                && !input.command
                && !input.shortcuts.is_empty()
            {
                for (tool, _) in TOOLS {
                    if ui.shortcut_pressed(Shortcut::new(tool.shortcut())) {
                        self.set_tool(tool);
                        break;
                    }
                }
            }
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
        }
        let physical = |(x, y): (f32, f32)| (x * scale, y * scale);
        let shift_changed = self.shift != input.shift;
        self.shift = input.shift;
        let cursor = input.pointer.map(physical);
        let mut samples = input.drag_samples.iter().copied().map(physical);
        if input.pressed
            && let Some(start) = samples.next().or(cursor)
        {
            if let Some(caps) = self.hud(scale).capsules {
                if self.press_capsule(caps, (start.0 / scale, start.1 / scale)) {
                    self.last_click = None;
                    self.pointer = self.physical(start);
                    return Ok(());
                }
                if self.beautify.open {
                    self.beautify.open = false;
                    return Ok(());
                }
            }
            if self.image_editor && !self.source.bounds().contains(start.0, start.1) {
                return Ok(());
            }
            self.pointer_down_at(
                self.physical(start),
                input.time.unwrap_or_else(Instant::now),
            );
            if self.text.at.is_some() {
                return Ok(());
            }
        }
        if self.gesture.is_some() && matches!(self.tool, Tool::FreehandPen | Tool::Highlighter) {
            for sample in samples {
                self.pointer_move(self.physical(sample));
            }
        }
        let p = cursor.map_or(self.pointer, |cursor| self.physical(cursor));
        if (cursor.is_some() && (self.pointer != p || self.selection().is_none()))
            || (shift_changed
                && self.gesture.is_some()
                && !matches!(self.tool, Tool::FreehandPen | Tool::Highlighter))
        {
            self.pointer_move(p);
        }
        if input.released {
            self.pointer_up(self.pointer)?;
        }
        if input.preedit.is_empty() && !input.alt && !input.command {
            if input.keys.contains(&Key::Tab) {
                if self.gesture.is_none() && self.candidates().len() > 1 {
                    self.session.cycle_candidate(!input.shift);
                } else {
                    self.cycle_color();
                }
            }
            if ui.shortcut_pressed(Shortcut::new('c')) || input.text.eq_ignore_ascii_case("c") {
                ui.copy_text(self.picked_color());
                self.copied_until = Some(ui.elapsed() + Duration::from_millis(1100));
            }
        }
        Ok(())
    }

    pub(crate) fn declare(&mut self, ui: &mut Ui<'_>, tag: u32) {
        let s = ui.scale_factor();
        let (w, h) = ui.window_size();
        self.viewport = Rect::new(0., 0., w, h);
        crate::theme::apply_theme(ui, self.theme);
        self.chrome = Chrome::new(self.theme, ui.theme(), self.source.space());
        self.locale = match self.language {
            Some(pref) => i18n::apply_language(ui, pref),
            None if ui.locale() == cpui::Locale::zh_cn() => Locale::ZhCn,
            None => Locale::En,
        };
        // A real press starts an edit. Selecting a monitor programmatically
        // at startup and subsequent repaints must never acquire focus.
        if self.exporting {
            ui.release_keyboard();
        } else if ui.input().pressed && !ui.input().cancel {
            ui.focus_window();
        }
        let previous_pointer = self.pointer;
        let had_layers = self.candidates().len() > 1;
        if self.poll_elements() {
            ui.request_repaint();
        }
        if let Err(error) = self.interact(ui) {
            self.notice = error.to_string();
        }
        // A non-activating panel needs keyboard delivery for Tab before the
        // first press. Only the monitor being pointed at may request it.
        if !self.exporting
            && !ui.window_focused()
            && ui.input().pointer.is_some()
            && self.candidates().len() > 1
            && (!had_layers || self.pointer != previous_pointer)
        {
            ui.focus_window();
        }
        if let Some(until) = self.copied_until {
            let left = until.saturating_sub(ui.elapsed());
            if left.is_zero() {
                self.copied_until = None;
            } else {
                ui.request_repaint_after(left);
            }
        }
        if !matches!(self.outcome, Some(EditorOutcome::Cancel)) {
            self.poll_translation(ui);
        }
        // Floating controls must not change the stable canvas node index.
        let damage = self.damage(s);
        ui.custom_area(tag, Sizing::FILL, Sizing::FILL)
            .opaque()
            .revision(self.descriptor().generation.0)
            .damage(&damage)
            .track_pointer();
        self.launch_bar(ui);
        if self.style_options {
            self.beautify.show(ui, self.viewport.w, self.locale);
            self.style_options = self.beautify.open;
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
                            .placeholder(i18n::t(self.locale, "输入标注文字", "Type an annotation"))
                            .max_length(4096)
                            .response();
                        if !input.focused() {
                            ui.focus(&input);
                        }
                        done = input.submitted();
                        done |= ui
                            .button(i18n::t(self.locale, "应用", "Apply"))
                            .primary()
                            .clicked();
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

    pub(crate) fn draw(&mut self, frame: &mut Frame<'_>, rect: Rect) {
        if self.image_editor {
            let image = scaled(self.source.bounds(), frame.scale());
            subtract(rect, image, |r| frame.rect(r, self.chrome.muted));
        }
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
        if let Some(loupe) = hud.loupe {
            frame.within_damage(loupe, |f| self.draw_loupe(f, loupe));
        }
        if let Some(r) = hud.badge {
            frame.within_damage(r, |f| {
                self.chrome.surface(f, r);
                let size = hud.selection.size;
                let mut text = format!("{} × {}", size.width, size.height);
                if let Some((i, n)) = hud.layer {
                    text.push_str(&format!(" · {i}/{n} · Tab"));
                }
                let font = Font::mono(13.);
                let x = r.x + (r.w - f.measure(font, &text)) * 0.5;
                f.text(font, (x, r.y + 16.), &text, self.chrome.ink, r);
            });
        }
        if let Some(caps) = hud.capsules {
            self.draw_capsules(frame, caps, hud.hot);
        }
        if let Some(r) = hud.copied {
            frame.within_damage(r, |f| {
                self.chrome.surface(f, r);
                let text = i18n::color_copied(self.locale);
                let font = Font::ui(12.);
                let x = r.x + (r.w - f.measure(font, text)) * 0.5;
                f.text(font, (x, r.y + 15.), text, self.chrome.ink, r);
            });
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
