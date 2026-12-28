//! Live ink stays vector-only. Coordinates are logical pixels relative to the display.
use cpui::{App, Color, FileDialog, Frame, Key, Options, Place, Rect, Sizing, Stroke, Ui};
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

struct Mark {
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

impl Mark {
    fn draw(&self, frame: &mut Frame<'_>, clip: Rect, now: Instant) {
        let alpha = self.expires.map_or(1., |end| {
            (end.saturating_duration_since(now).as_secs_f32() / 0.6).min(1.)
        });
        let color = Color::hex(0xf44959).alpha(alpha);
        let (x, y) = self.points[0];
        let (u, v) = *self.points.last().unwrap();
        let bounds = between((x, y), (u, v));
        let mut line = |x, y, u, v| frame.stroke(&[Stroke::Line(x, y, u, v)], 3., color, clip);
        match self.tool {
            InkTool::Pen | InkTool::Highlighter => {
                let (width, color) = if self.tool == InkTool::Pen {
                    (3., color)
                } else {
                    (16., Color::hex(0xffcb17).alpha(0.38 * alpha))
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
    pub fade: bool,
    marks: Vec<Mark>,
    redo: Vec<Mark>,
    live: Option<Mark>,
    dirty: Vec<Rect>,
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
        self.live = None;
        self.revision += 1;
    }
    pub fn begin(&mut self, point: Point) {
        if self.click_through() {
            return;
        }
        self.live = Some(Mark {
            tool: self.tool,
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
                if matches!(live.tool, InkTool::Spotlight | InkTool::ClickRipple) {
                    self.revision += 1;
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
            self.redo.push(mark);
            self.revision += 1;
        }
    }
    pub fn redo(&mut self) {
        if let Some(mut mark) = self.redo.pop() {
            if mark.expires.is_some() {
                mark.expires = Some(Instant::now() + FADE);
            }
            self.marks.push(mark);
            self.revision += 1;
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
        let old = self.marks.len();
        self.marks.retain(|m| m.expires.is_none_or(|end| end > now));
        if self.marks.len() != old
            || self.marks.iter().any(|m| {
                m.expires
                    .is_some_and(|end| end <= now + Duration::from_millis(600))
            })
        {
            self.revision += 1;
        }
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
        let now = Instant::now();
        let request = self.tick(now);
        if ui.key_pressed(Key::Escape) {
            ui.close_window();
        }
        if ui.key_pressed(Key::Undo) {
            self.undo();
        }
        if ui.key_pressed(Key::Redo) {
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
        } else if let [key @ b'1'..=b'4'] = ui.input().text.as_bytes() {
            self.choose(*key - b'0', ui);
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
        let area = ui
            .custom_area(tag, Sizing::FILL, Sizing::FILL)
            .track_pointer()
            .revision(self.revision)
            .damage(&self.dirty)
            .response();
        // Damage generated below is submitted on the next layout pass. A paint
        // of the previous batch must not discard newly arrived pen samples.
        self.dirty.clear();
        let input = ui.input();
        if input.pressed
            && (area.pressed() || area.clicked())
            && let Some(p) = input.drag_samples.first().copied().or(input.pointer)
        {
            self.begin(p);
        }
        if self.live.is_some()
            && (input.pressed
                || input.released
                || input.cancel
                || !input.drag_samples.is_empty()
                || self.live.as_ref().and_then(|m| m.points.last()).copied() != input.pointer)
        {
            for &p in &input.drag_samples {
                self.extend(p);
            }
            if let Some(p) = input.pointer {
                self.extend(p);
            }
            if input.cancel {
                self.live = None;
                self.revision += 1;
            } else if input.released {
                self.end();
            }
            ui.request_repaint();
        }
        if self.snapshot_at.is_none() && !self.snapshot_pending {
            let (w, h) = ui.window_size();
            ui.overlay(Place::At(((w - 780.) * 0.5).max(0.), (h - 138.).max(0.)))
                .w(w.min(780.))
                .gap(4)
                .p(6)
                .bg_surface()
                .rounded_md()
                .children(|ui| {
                    ui.flow().w_fill().gap(4).children(|ui| {
                        for (number, label) in [
                            (1, "1 Screen"),
                            (2, "2 Whiteboard"),
                            (3, "3 Blackboard"),
                            (4, "4 Slide…"),
                        ] {
                            if ui
                                .button(label)
                                .small()
                                .when(self.backdrop.number() == number, |b| b.primary())
                                .clicked()
                            {
                                self.choose(number, ui);
                            }
                        }
                    });
                    ui.flow().w_fill().gap(4).children(|ui| {
                        for (tool, label) in TOOLS {
                            if ui
                                .button(label)
                                .small()
                                .when(self.tool == tool, |b| b.primary())
                                .clicked()
                            {
                                self.tool = tool;
                            }
                        }
                    });
                    ui.flow().w_fill().gap(4).children(|ui| {
                        if ui.button("Undo").small().clicked() {
                            self.undo();
                        }
                        if ui.button("Redo").small().clicked() {
                            self.redo();
                        }
                        if ui.button("Clear").small().clicked() {
                            self.clear();
                        }
                        if ui
                            .button(if self.fade { "Fade 2.6s" } else { "Persistent" })
                            .small()
                            .clicked()
                        {
                            self.fade = !self.fade;
                        }
                        if ui.button("Pass 15s").small().clicked() {
                            self.set_click_through(true);
                            ui.request_repaint();
                        }
                        if ui.button("Copy snapshot").small().primary().clicked() {
                            self.quick_snapshot();
                            ui.request_repaint();
                        }
                        if ui.button("Done").small().clicked() {
                            ui.close_window();
                        }
                        if !self.notice.is_empty() {
                            ui.text(&self.notice).text_sm();
                        }
                    });
                });
        }
        request
    }

    pub(crate) fn draw(&mut self, frame: &mut Frame<'_>, rect: Rect) {
        let now = Instant::now();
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
