//! Live ink stays vector-only. Coordinates are logical pixels relative to the display.
use crate::{
    i18n::{Locale, t},
    icon_button, locale, theme,
};
use cpui::{
    App, Color, FileDialog, Frame, IconName, Key, Options, Place, Rect, Sizing, Stroke, Ui,
};
use crisp_ipc::{CaptureMode, Message};
use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The host uses the same vector canvas for standalone demos and recording ink.
pub type FullScreenDrawView = DrawCanvas;

#[derive(Default)]
pub enum DrawBackdrop {
    #[default]
    Transparent,
    Whiteboard,
    Blackboard,
    /// Straight RGBA in anonymous pages, ready for CPUI's clipped scaled blit.
    SlideImage {
        path: PathBuf,
        width: u32,
        height: u32,
        rgba: memmap2::Mmap,
    },
}

impl DrawBackdrop {
    pub fn slide(path: &Path) -> io::Result<Self> {
        let (size, map) = crate::png_input::rgba(path, 128 << 20)?;
        Ok(Self::SlideImage {
            path: path.to_owned(),
            width: size.width,
            height: size.height,
            rgba: map.make_read_only()?,
        })
    }

    fn number(&self) -> u8 {
        match self {
            Self::Transparent => 1,
            Self::Whiteboard => 2,
            Self::Blackboard => 3,
            Self::SlideImage { .. } => 4,
        }
    }

    fn draw(&self, frame: &mut Frame<'_>, rect: Rect) {
        match self {
            Self::Transparent => {}
            Self::Whiteboard => frame.rect(rect, Color::hex(0xfffdf7)),
            Self::Blackboard => frame.rect(rect, Color::hex(0x18252b)),
            Self::SlideImage {
                width,
                height,
                rgba,
                ..
            } => {
                frame.rect(rect, Color::hex(0x18252b));
                let (w, h) = (*width as f32, *height as f32);
                let scale = (rect.w / w).min(rect.h / h);
                let target = Rect::new(
                    rect.x + (rect.w - w * scale) / 2.,
                    rect.y + (rect.h - h * scale) / 2.,
                    w * scale,
                    h * scale,
                );
                frame.pixels_scaled(target, *width, *height, rgba, rect);
            }
        }
    }
}

pub const FADE: Duration = Duration::from_millis(2600);
type Point = (f32, f32);

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum InkTool {
    #[default]
    Pen,
    Highlighter,
    Arrow,
    Rect,
    Ellipse,
    Spotlight,
    Line,
    ClickRipple,
}
pub const TOOLS: [(InkTool, &str); 8] = [
    (InkTool::Pen, "Pen"),
    (InkTool::Highlighter, "Highlight"),
    (InkTool::Arrow, "Arrow"),
    (InkTool::Rect, "Rect"),
    (InkTool::Ellipse, "Ellipse"),
    (InkTool::Spotlight, "Spotlight"),
    (InkTool::Line, "Line"),
    (InkTool::ClickRipple, "Ripple"),
];

impl InkTool {
    pub(crate) fn button(self, l: Locale) -> (IconName, &'static str) {
        match self {
            Self::Pen => (IconName::PenTool, t(l, "画笔", "Pen")),
            Self::Highlighter => (IconName::Highlight, t(l, "荧光笔", "Highlight")),
            Self::Arrow => (IconName::ArrowUpRight, t(l, "箭头", "Arrow")),
            Self::Rect => (IconName::WindowMaximize, t(l, "矩形", "Rectangle")),
            Self::Ellipse => (IconName::Circle, t(l, "椭圆", "Ellipse")),
            Self::Spotlight => (IconName::Locate, t(l, "聚光灯", "Spotlight")),
            Self::Line => (IconName::Minus, t(l, "直线", "Line")),
            Self::ClickRipple => (IconName::Mouse, t(l, "点击波纹", "Ripple")),
        }
    }
    fn default_color(self) -> u32 {
        if self == Self::Highlighter {
            0xffcb17
        } else {
            0xf44959
        }
    }
}

struct Mark {
    color: u32,
    tool: InkTool,
    points: Vec<Point>,
    expires: Option<Instant>,
}

fn between((x, y): Point, (u, v): Point) -> Rect {
    Rect::new(
        x.min(u),
        y.min(v),
        (x - u).abs().max(1.),
        (y - v).abs().max(1.),
    )
}

fn ripple_bounds((x, y): Point, (u, v): Point) -> Rect {
    let r = (u - x).hypot(v - y).max(16.) + 3.;
    Rect::new(x - r, y - r, 2. * r, 2. * r)
}

impl Mark {
    fn damage(&self, dirty: &mut Vec<Rect>, revision: &mut u64) {
        let first = self.points[0];
        let last = *self.points.last().unwrap();
        match self.tool {
            // The dimming mask covers the whole canvas outside the hole.
            InkTool::Spotlight => *revision += 1,
            InkTool::ClickRipple => dirty.push(ripple_bounds(first, last)),
            InkTool::Pen | InkTool::Highlighter => {
                let (mut min, mut max) = (first, first);
                for &(x, y) in &self.points {
                    min = (min.0.min(x), min.1.min(y));
                    max = (max.0.max(x), max.1.max(y));
                }
                dirty.push(between(min, max).inset(-17., -17.));
            }
            _ => dirty.push(between(first, last).inset(-18., -18.)),
        }
    }

    fn draw(&self, frame: &mut Frame<'_>, clip: Rect, now: Instant) {
        let alpha = self.expires.map_or(1., |end| {
            (end.saturating_duration_since(now).as_secs_f32() / 0.6).min(1.)
        });
        let color = Color::hex(self.color).alpha(alpha);
        let (x, y) = self.points[0];
        let (u, v) = *self.points.last().unwrap();
        let bounds = between((x, y), (u, v));
        let mut line = |x, y, u, v| frame.stroke(&[Stroke::Line(x, y, u, v)], 3., color, clip);
        match self.tool {
            InkTool::Pen | InkTool::Highlighter => {
                let (width, color) = if self.tool == InkTool::Pen {
                    (3., color)
                } else {
                    (16., Color::hex(self.color).alpha(0.38 * alpha))
                };
                let mut segments = Vec::new();
                if self.points.len() == 1 {
                    segments.push(Stroke::Line(x, y, x, y));
                }
                for pair in self.points.windows(2) {
                    let [(x, y), (u, v)] = [pair[0], pair[1]];
                    if frame.damaged(between((x, y), (u, v)).inset(-width, -width)) {
                        segments.push(Stroke::Line(x, y, u, v));
                    }
                }
                frame.stroke(&segments, width, color, clip);
            }
            InkTool::Arrow | InkTool::Line => {
                line(x, y, u, v);
                if self.tool == InkTool::Arrow {
                    let angle = (v - y).atan2(u - x);
                    for a in [angle - 0.48, angle + 0.48] {
                        line(u, v, u - 15. * a.cos(), v - 15. * a.sin());
                    }
                }
            }
            InkTool::Rect => {
                line(x, y, u, y);
                line(u, y, u, v);
                line(u, v, x, v);
                line(x, v, x, y);
            }
            InkTool::Ellipse => {
                let mut previous = (bounds.right(), bounds.y + bounds.h / 2.);
                for n in 1..=80 {
                    let a = std::f32::consts::TAU * n as f32 / 80.;
                    let p = (
                        bounds.x + bounds.w * (1. + a.cos()) / 2.,
                        bounds.y + bounds.h * (1. + a.sin()) / 2.,
                    );
                    line(previous.0, previous.1, p.0, p.1);
                    previous = p;
                }
            }
            InkTool::Spotlight => crate::overlay::subtract(clip, bounds, |r| {
                frame.rect(r, Color::hex(0).alpha(0.52 * alpha))
            }),
            InkTool::ClickRipple => frame.stroke(
                &[Stroke::Circle(x, y, (u - x).hypot(v - y).max(16.))],
                3.,
                color,
                clip,
            ),
        }
    }
}

#[derive(Default)]
pub struct DrawCanvas {
    backdrop: DrawBackdrop,
    // Switching between the board and slide keeps at most one decoded slide.
    saved_slide: Option<DrawBackdrop>,
    pub tool: InkTool,
    color: Option<u32>,
    pub fade: bool,
    marks: Vec<Mark>,
    redo: Vec<Mark>,
    live: Option<Mark>,
    dirty: Vec<Rect>,
    submitted: usize,
    revision: u64,
    pass_until: Option<Instant>,
    snapshot_at: Option<Instant>,
    pub(crate) snapshot_pending: bool,
    timeout: Option<Instant>,
    pub(crate) notice: String,
}

impl DrawCanvas {
    pub fn backdrop(&self) -> &DrawBackdrop {
        &self.backdrop
    }

    pub fn set_backdrop(&mut self, backdrop: DrawBackdrop) {
        let previous = std::mem::replace(&mut self.backdrop, backdrop);
        if matches!(self.backdrop, DrawBackdrop::SlideImage { .. }) {
            self.saved_slide = None;
        } else if matches!(previous, DrawBackdrop::SlideImage { .. }) {
            self.saved_slide = Some(previous);
        }
        self.revision += 1;
    }

    fn choose(&mut self, number: u8, ui: &mut Ui<'_>) {
        let backdrop = match number {
            1 => DrawBackdrop::Transparent,
            2 => DrawBackdrop::Whiteboard,
            3 => DrawBackdrop::Blackboard,
            4 => match self.saved_slide.take() {
                Some(slide) => slide,
                None => {
                    ui.show_file_dialog("slide", FileDialog::open_file().filter("PNG", &["png"]));
                    return;
                }
            },
            _ => return,
        };
        self.set_backdrop(backdrop);
        ui.request_repaint();
    }

    pub fn options(screen: Rect) -> Options {
        Options::new("Draw on screen")
            .position(screen.x, screen.y)
            .size(screen.w, screen.h)
            .transparent(true)
            .nonactivating()
            .always_on_top(true)
            .decorations(false)
            .resizable(false)
    }
    pub fn stroke_count(&self) -> usize {
        self.marks.len()
    }
    pub fn click_through(&self) -> bool {
        self.pass_until.is_some()
    }
    pub fn set_click_through(&mut self, on: bool) {
        self.pass_until = on.then(|| Instant::now() + Duration::from_secs(15));
        self.cancel_stroke();
    }

    fn cancel_stroke(&mut self) {
        if let Some(mark) = self.live.take() {
            mark.damage(&mut self.dirty, &mut self.revision);
        }
    }

    pub fn begin(&mut self, point: Point) {
        if self.click_through() {
            return;
        }
        self.live = Some(Mark {
            tool: self.tool,
            color: self.color.unwrap_or_else(|| self.tool.default_color()),
            points: vec![point],
            expires: None,
        });
        self.extend(point);
    }
    pub fn extend(&mut self, point: Point) {
        let Some(live) = &mut self.live else { return };
        let from = live.points[0];
        let prev = *live.points.last().unwrap();
        match live.tool {
            InkTool::Pen | InkTool::Highlighter => {
                self.dirty.push(between(prev, point).inset(-17., -17.));
                if prev != point {
                    live.points.push(point);
                }
            }
            _ => {
                if live.tool == InkTool::Spotlight {
                    self.revision += 1;
                } else if live.tool == InkTool::ClickRipple {
                    self.dirty.push(ripple_bounds(from, prev));
                    self.dirty.push(ripple_bounds(from, point));
                } else {
                    for p in [prev, point] {
                        self.dirty.push(between(from, p).inset(-18., -18.));
                    }
                }
                live.points.truncate(1);
                live.points.push(point);
            }
        }
    }
    pub fn end(&mut self) {
        if let Some(mut mark) = self.live.take() {
            self.redo.clear();
            if self.fade {
                mark.expires = Some(Instant::now() + FADE);
            }
            self.marks.push(mark);
        }
    }
    pub fn undo(&mut self) {
        if let Some(mark) = self.marks.pop() {
            mark.damage(&mut self.dirty, &mut self.revision);
            self.redo.push(mark);
        }
    }
    pub fn redo(&mut self) {
        if let Some(mut mark) = self.redo.pop() {
            if mark.expires.is_some() {
                mark.expires = Some(Instant::now() + FADE);
            }
            mark.damage(&mut self.dirty, &mut self.revision);
            self.marks.push(mark);
        }
    }
    pub fn clear(&mut self) {
        self.marks.clear();
        self.live = None;
        self.redo.clear();
        self.revision += 1;
    }
    pub fn quick_snapshot(&mut self) {
        // Let the compositor present one frame without the floating controls.
        self.snapshot_at = Some(Instant::now() + Duration::from_millis(80));
    }
    pub fn tick(&mut self, now: Instant) -> Option<Message> {
        if self.pass_until.is_some_and(|at| at <= now) {
            self.set_click_through(false);
        }
        self.marks.retain(|mark| {
            let Some(end) = mark.expires else { return true };
            if end <= now + Duration::from_millis(600) {
                mark.damage(&mut self.dirty, &mut self.revision);
            }
            end > now
        });
        if self.snapshot_pending && self.timeout.is_some_and(|end| now >= end) {
            self.snapshot_pending = false;
            self.notice = "Capture timed out".into();
        }
        if self.snapshot_at.is_some_and(|at| at <= now) {
            self.snapshot_at = None;
            self.snapshot_pending = true;
            self.timeout = Some(now + Duration::from_secs(5));
            return Some(Message::CaptureWithMode(CaptureMode::FullMonitor));
        }
        None
    }

    pub(crate) fn show(&mut self, ui: &mut Ui<'_>, tag: u32) -> Option<Message> {
        self.with_keys(ui, tag, Default::default())
    }

    pub(crate) fn with_keys(
        &mut self,
        ui: &mut Ui<'_>,
        tag: u32,
        keys: crate::commands::Keys<'_>,
    ) -> Option<Message> {
        let now = Instant::now();
        let request = self.tick(now);
        if ui.input().pressed && !ui.input().cancel && !self.click_through() {
            ui.focus_window();
        }
        if ui.key_pressed(Key::Escape) || keys.on("done") {
            ui.close_window();
        }
        if keys.hit("undo", ui.key_pressed(Key::Undo)) {
            self.undo();
        }
        if keys.hit("redo", ui.key_pressed(Key::Redo)) {
            self.redo();
        }
        if let Some(path) = ui
            .file_dialog_result("slide")
            .and_then(|files| files.first())
            .or_else(|| ui.dropped_files().first())
        {
            match DrawBackdrop::slide(path) {
                Ok(slide) => {
                    self.set_backdrop(slide);
                    self.notice.clear();
                }
                Err(e) => self.notice = e.to_string(),
            }
        } else {
            for (i, id) in ["screen", "white", "black", "slide"].iter().enumerate() {
                if keys.hit(id, ui.input().text.as_bytes() == [b'1' + i as u8]) {
                    self.choose(i as u8 + 1, ui);
                }
            }
        }
        ui.set_click_through(self.click_through());
        if self.snapshot_pending
            && let Some(end) = self.timeout
        {
            ui.request_repaint_after(end.saturating_duration_since(now));
        }
        if let Some(end) = self.pass_until.or(self.snapshot_at) {
            ui.request_repaint_after(end.saturating_duration_since(now));
        }
        if let Some(end) = self.marks.iter().filter_map(|m| m.expires).min() {
            let until = end.saturating_duration_since(now);
            ui.request_repaint_after(
                until
                    .saturating_sub(Duration::from_millis(600))
                    .max(Duration::from_millis(16)),
            );
        }
        if ui.input().cancel {
            self.cancel_stroke();
        }
        let area = ui
            .custom_area(tag, Sizing::FILL, Sizing::FILL)
            .track_pointer()
            .revision(self.revision)
            .damage(&self.dirty)
            .response();
        // A settling layout pass replaces the previous damage list. Retain
        // submitted bounds until paint, preserving samples appended below.
        self.submitted = self.dirty.len();
        let input = ui.input();
        if !input.cancel
            && input.pressed
            && (area.pressed() || area.clicked())
            && let Some(p) = input.drag_samples.first().copied().or(input.pointer)
        {
            self.begin(p);
        }
        if self.live.is_some()
            && (input.pressed
                || input.released
                || !input.drag_samples.is_empty()
                || self.live.as_ref().and_then(|m| m.points.last()).copied() != input.pointer)
        {
            for &p in &input.drag_samples {
                self.extend(p);
            }
            if let Some(p) = input.pointer {
                self.extend(p);
            }
            if input.released {
                self.end();
            }
            ui.request_repaint();
        }
        if self.snapshot_at.is_none() && !self.snapshot_pending {
            let (w, h) = ui.window_size();
            let width = w.min(694.);
            let bottom = if w < 720. || !self.notice.is_empty() {
                106.
            } else {
                68.
            };
            ui.overlay(Place::At(((w - width) * 0.5).max(0.), (h - bottom).max(0.)))
                .w(width)
                .items_center()
                .children(|ui| {
                    theme::capsule_surface(ui, crate::palette(ui), |ui| {
                        ui.flow()
                            .w((width - 12.).max(1.))
                            .gap(3)
                            .items_center()
                            .justify_center()
                            .children(|ui| self.tools(ui, locale(ui), keys));
                    });
                });
        }
        request
    }

    fn tools(&mut self, ui: &mut Ui<'_>, l: Locale, keys: crate::commands::Keys<'_>) {
        for (number, icon, name) in [
            (1, IconName::Monitor, t(l, "1 屏幕", "1 Screen")),
            (2, IconName::Sun, t(l, "2 白板", "2 Whiteboard")),
            (3, IconName::Moon, t(l, "3 黑板", "3 Blackboard")),
            (4, IconName::Image, t(l, "4 幻灯片…", "4 Slide…")),
        ] {
            if icon_button(ui, icon, name, self.backdrop.number() == number, false) {
                self.choose(number, ui);
            }
        }
        ui.vertical_separator();
        for (tool, id) in TOOLS {
            let (icon, label) = tool.button(l);
            if icon_button(ui, icon, label, self.tool == tool, false) || keys.on(id) {
                self.tool = tool;
            }
        }
        ui.vertical_separator();
        for (rgb, name) in [
            (0xf44959, t(l, "红色", "Red")),
            (0xffcb17, t(l, "黄色", "Yellow")),
            (0x2388ed, t(l, "蓝色", "Blue")),
            (0x21b589, t(l, "绿色", "Green")),
            (0x252731, t(l, "墨黑", "Black")),
        ] {
            let active = self.color.unwrap_or_else(|| self.tool.default_color()) == rgb;
            let icon = if active {
                IconName::Check
            } else {
                IconName::Circle
            };
            if theme::swatch(
                ui,
                name,
                Color::hex(rgb),
                icon,
                ui.theme().control_height_sm,
            ) {
                self.color = Some(rgb);
            }
        }
        ui.vertical_separator();
        if icon_button(
            ui,
            IconName::Undo,
            t(l, "撤销", "Undo"),
            false,
            self.marks.is_empty(),
        ) {
            self.undo();
        }
        if icon_button(
            ui,
            IconName::Redo,
            t(l, "重做", "Redo"),
            false,
            self.redo.is_empty(),
        ) {
            self.redo();
        }
        let clear = t(l, "清空", "Clear");
        if icon_button(ui, IconName::Trash, clear, false, false) || keys.on("clear") {
            ui.open_dialog("clear");
        }
        if ui
            .alert_dialog("clear", t(l, "清空所有笔迹？", "Clear all strokes?"))
            .confirm(t(l, "确认清空", "Confirm clear"))
            .danger()
            .confirmed()
        {
            self.clear();
        }
        if icon_button(
            ui,
            IconName::Timer,
            t(l, "2.6 秒淡出", "Fade after 2.6 s"),
            self.fade,
            false,
        ) || keys.on("fade")
        {
            self.fade = !self.fade;
        }
        if icon_button(
            ui,
            IconName::Mouse,
            t(l, "穿透 15 秒", "Pass through for 15 s"),
            self.click_through(),
            false,
        ) || keys.on("pass")
        {
            self.set_click_through(true);
            ui.request_repaint();
        }
        if icon_button(
            ui,
            IconName::Camera,
            t(l, "复制快照", "Copy snapshot"),
            true,
            keys.capture_disabled(),
        ) || (keys.on("snapshot") && !keys.capture_disabled())
        {
            self.quick_snapshot();
            ui.request_repaint();
        }
        if icon_button(ui, IconName::Close, t(l, "完成", "Done"), false, false) {
            ui.close_window();
        }
        if !self.notice.is_empty() {
            ui.text(&self.notice).text_sm().w_fill().truncate();
        }
    }

    pub(crate) fn draw(&mut self, frame: &mut Frame<'_>, rect: Rect) {
        let now = Instant::now();
        self.dirty.drain(..std::mem::take(&mut self.submitted));
        self.backdrop.draw(frame, rect);
        for mark in self.marks.iter().chain(self.live.iter()) {
            mark.draw(frame, rect, now);
        }
    }
}

impl App for DrawCanvas {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.show(ui, 0);
    }

    fn paint(&mut self, _: u32, frame: &mut Frame<'_>, rect: Rect) {
        self.draw(frame, rect);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_stroke_and_fading_ripple_damage_only_the_old_mark() {
        let mut canvas = DrawCanvas::default();
        let mut ctx = cpui::Context::new(cpui::Theme::light());
        let mut screen = cpui::Offscreen::new_transparent(800., 500., 1.).unwrap();
        ctx.input.pointer = Some((100., 120.));
        assert!(!ctx.frame(&mut screen, &mut canvas).focus_window);
        let idle = screen.snapshot().pixels.clone();
        ctx.input.down = true;
        ctx.input.pressed = true;
        assert!(ctx.frame(&mut screen, &mut canvas).focus_window);
        ctx.input.pointer = Some((190., 200.));
        ctx.frame(&mut screen, &mut canvas);
        ctx.frame(&mut screen, &mut canvas);
        assert_ne!(
            idle[150 * 800 + 134],
            screen.snapshot().pixels[150 * 800 + 134]
        );
        ctx.set_window_focused(false);
        ctx.frame(&mut screen, &mut canvas);
        ctx.frame(&mut screen, &mut canvas);
        assert!(canvas.live.is_none());
        assert_eq!(canvas.stroke_count(), 0);
        assert!(idle[..300 * 800] == screen.snapshot().pixels[..300 * 800]);

        canvas.tool = InkTool::ClickRipple;
        canvas.fade = true;
        canvas.begin((100., 120.));
        canvas.extend((130., 160.));
        canvas.end();
        let expiry = canvas.marks[0].expires.unwrap();
        for time in [expiry - Duration::from_millis(250), expiry] {
            canvas.dirty.clear();
            canvas.tick(time);
            assert_eq!(canvas.revision, 0);
            assert_eq!(canvas.dirty, [Rect::new(47., 67., 106., 106.)]);
        }
        assert_eq!(canvas.stroke_count(), 0);
    }
}
