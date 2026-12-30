//! One canvas per display. Interaction and damage use physical, half-open pixels.
//! CPUI receives logical rectangles only at the layout/painting boundary.
use cpui::{App, Color, Font, Frame, Key, Options, Rect, Sizing, Stroke, SurfaceColorSpace, Ui};
use crisp_core::{ColorSpaceRef, Generation, PixelFormat};
use crisp_ipc::{ReadOnlySnapshot, SnapshotDesc};
use memmap2::{Mmap, MmapMut};
use std::{io, sync::Arc};

type Point = (f32, f32);

enum Pixels {
    Shared(ReadOnlySnapshot),
    Mapped(Mmap),
}

impl Pixels {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Shared(s) => s.pixels(),
            Self::Mapped(m) => m,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct State {
    pointer: Point,
    selection: Rect,
    pen: bool,
    segments: usize,
}

/// Keep the opposite edge fixed and retain the pointer offset within a handle.
#[derive(Clone, Copy)]
pub(crate) struct Drag {
    start: Point,
    pub(crate) fixed: Point,
    pub(crate) handle: bool,
    moving: Point,
    axes: (bool, bool),
}

impl Drag {
    pub(crate) fn begin(r: Rect, start: Point) -> Self {
        if r.w > 0. && r.h > 0. {
            for (x, fixed_x, moves_x) in [
                (r.x, r.right() - 1., true),
                ((r.x + r.w / 2.).floor(), r.x, false),
                (r.right(), r.x, true),
            ] {
                for (y, fixed_y, moves_y) in [
                    (r.y, r.bottom() - 1., true),
                    ((r.y + r.h / 2.).floor(), r.y, false),
                    (r.bottom(), r.y, true),
                ] {
                    if (moves_x || moves_y)
                        && (x - start.0).abs() <= 6.
                        && (y - start.1).abs() <= 6.
                    {
                        return Self {
                            start,
                            handle: true,
                            fixed: (fixed_x, fixed_y),
                            moving: (
                                if x == r.x { r.x } else { r.right() - 1. },
                                if y == r.y { r.y } else { r.bottom() - 1. },
                            ),
                            axes: (moves_x, moves_y),
                        };
                    }
                }
            }
        }
        Self {
            start,
            handle: false,
            fixed: start,
            moving: start,
            axes: (true, true),
        }
    }

    pub(crate) fn endpoint(self, p: Point) -> Point {
        let dx = if self.axes.0 { p.0 - self.start.0 } else { 0. };
        let dy = if self.axes.1 { p.1 - self.start.1 } else { 0. };
        (self.moving.0 + dx, self.moving.1 + dy)
    }

    pub(crate) fn moves_both_axes(self) -> bool {
        self.axes == (true, true)
    }
}

#[derive(Clone)]
pub struct Overlay {
    source: Arc<Pixels>,
    desc: SnapshotDesc,
    space: SurfaceColorSpace,
    state: State,
    painted: Option<State>,
    drag: Option<Drag>,
    previous: Option<Point>,
    ink: Vec<(Point, Point)>,
    full_draws: usize,
}

pub(crate) fn scaled(r: Rect, s: f32) -> Rect {
    Rect::new(r.x / s, r.y / s, r.w / s, r.h / s)
}

fn between(a: Point, b: Point) -> Rect {
    Rect::new(
        a.0.min(b.0),
        a.1.min(b.1),
        (b.0 - a.0).abs() + 1.,
        (b.1 - a.1).abs() + 1.,
    )
}

/// Partition a minus b into at most four disjoint strips.
pub(crate) fn subtract(a: Rect, b: Rect, mut emit: impl FnMut(Rect)) {
    let c = a.intersect(b);
    if c.w == 0. || c.h == 0. {
        if a.w > 0. && a.h > 0. {
            emit(a);
        }
        return;
    }
    for strip in [
        Rect::new(a.x, a.y, a.w, c.y - a.y),
        Rect::new(a.x, c.bottom(), a.w, a.bottom() - c.bottom()),
        Rect::new(a.x, c.y, c.x - a.x, c.h),
        Rect::new(c.right(), c.y, a.right() - c.right(), c.h),
    ] {
        if strip.w > 0. && strip.h > 0. {
            emit(strip);
        }
    }
}

impl Overlay {
    /// The mapping must have been received for this descriptor.
    pub fn new(desc: SnapshotDesc, source: ReadOnlySnapshot) -> io::Result<Self> {
        Self::from_pixels(desc, Pixels::Shared(source))
    }

    /// A caller-owned read-only mapping, with the same checks as an IPC lease.
    pub fn from_mapping(desc: SnapshotDesc, source: Mmap) -> io::Result<Self> {
        Self::from_pixels(desc, Pixels::Mapped(source))
    }

    fn from_pixels(desc: SnapshotDesc, source: Pixels) -> io::Result<Self> {
        if desc.validate()? != source.bytes().len() || desc.format != PixelFormat::Bgra8 {
            return Err(io::Error::other("expected a matching BGRA8 mapping"));
        }
        let space = match desc.color_space {
            ColorSpaceRef::DisplayP3 => SurfaceColorSpace::DisplayP3,
            ColorSpaceRef::Srgb => SurfaceColorSpace::Srgb,
            _ => return Err(io::Error::other("unsupported snapshot encoding")),
        };
        Ok(Self {
            source: Arc::new(source),
            desc,
            space,
            state: State {
                pointer: (desc.width as f32 / 2., desc.height as f32 / 2.),
                selection: Rect::new(0., 0., 0., 0.),
                pen: false,
                segments: 0,
            },
            painted: None,
            drag: None,
            previous: None,
            ink: Vec::new(),
            full_draws: 0,
        })
    }

    /// Explicit benchmark fixture. Never used as a capture fallback.
    pub fn fixture() -> io::Result<Self> {
        Self::fixture_for(crisp_ipc::probe::descriptor(Generation(1)))
    }

    pub(crate) fn fixture_for(desc: SnapshotDesc) -> io::Result<Self> {
        let mut map = MmapMut::map_anon(desc.validate()?)?;
        Self::paint_fixture(&mut map, desc.stride);
        Self::from_pixels(desc, Pixels::Mapped(map.make_read_only()?))
    }

    pub(crate) fn paint_fixture(pixels: &mut [u8], stride: u32) {
        for (y, row) in pixels.chunks_exact_mut(stride as usize).enumerate() {
            for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *p = [(x ^ y) as u8, (x >> 4) as u8, (y >> 3) as u8, 255];
            }
        }
    }

    // Image::snapshot reserves the high bit for imported and recalled PNGs.
    pub(crate) fn synthetic(&self) -> bool {
        self.desc.id.0 & (1 << 63) != 0
    }

    pub fn options(&self) -> Options {
        self.window_options(self.synthetic(), cfg!(windows))
    }

    pub(crate) fn window_options(&self, image: bool, windows: bool) -> Options {
        let d = self.desc;
        let s = d.scale.numerator.get() as f32 / d.scale.denominator.get() as f32;
        let (w, h) = (d.width as f32 / s, d.height as f32 / s);
        let mut opts = Options::new("Crisp Capture")
            .size(w, h)
            .resizable(false)
            .decorations(false)
            .transparent(false)
            .always_on_top(true)
            .nonactivating();
        opts.color_space = self.space;
        if image {
            return opts
                .size(w.max(744.), h.max(320.))
                .min_size(744, 320)
                .centered();
        }
        // AppKit may deliver no mouse motion at all after a global hotkey.
        // Only the live panel under the pointer should respond to Escape.
        #[cfg(target_os = "macos")]
        {
            opts.initial_hover = true;
        }
        let o = d.physical_origin;
        if windows {
            return opts.physical_position(o.x, o.y);
        }
        opts = opts.position((o.x as f32 / s).round(), (o.y as f32 / s).round());
        #[cfg(target_os = "linux")]
        if let Ok(output) = u32::try_from(d.id.0) {
            // CPUI checks the actual event loop and compositor capability.
            opts = opts.layer_overlay(Some(output));
        }
        opts
    }

    pub(crate) fn desc(&self) -> SnapshotDesc {
        self.desc
    }

    pub(crate) fn shared(&self) -> bool {
        matches!(&*self.source, Pixels::Shared(_))
    }

    // Once a display request closes the agent may immediately issue the
    // same display ID again. Keep a retryable source in private pages.
    pub(crate) fn make_private(&mut self) -> io::Result<()> {
        if self.shared() {
            let mut map = MmapMut::map_anon(self.bytes().len())?;
            map.copy_from_slice(self.bytes());
            self.source = Arc::new(Pixels::Mapped(map.make_read_only()?));
        }
        Ok(())
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        self.source.bytes()
    }

    pub(crate) fn space(&self) -> SurfaceColorSpace {
        self.space
    }

    pub(crate) fn bounds(&self) -> Rect {
        Rect::new(0., 0., self.desc.width as f32, self.desc.height as f32)
    }

    fn clamp(&self, (x, y): Point) -> Point {
        (
            x.floor().clamp(0., self.bounds().w - 1.),
            y.floor().clamp(0., self.bounds().h - 1.),
        )
    }

    pub(crate) fn sample(&self, point: Point) -> [u8; 3] {
        let (x, y) = self.clamp(point);
        let i = y as usize * self.desc.stride as usize + x as usize * 4;
        let p = &self.source.bytes()[i..i + 3];
        [p[2], p[1], p[0]]
    }

    pub fn select(&mut self, anchor: Point, point: Point) {
        self.state.pointer = self.clamp(point);
        self.state.selection = between(self.clamp(anchor), self.state.pointer);
    }

    pub fn segment(&mut self, a: Point, b: Point) {
        self.ink.push((self.clamp(a), self.clamp(b)));
        self.state.segments = self.ink.len();
    }

    pub fn full_draws(&self) -> usize {
        self.full_draws
    }

    fn loupe(&self, state: State) -> Rect {
        let (x, y) = state.pointer;
        let place = |v: f32, size: f32, limit: f32| {
            if v + 24. + size <= limit {
                v + 24.
            } else {
                (v - 24. - size).max(0.)
            }
        };
        Rect::new(
            place(x, 180., self.bounds().w),
            place(y, 184., self.bounds().h),
            180.,
            184.,
        )
    }

    fn toolbar(&self, state: State) -> Rect {
        let r = state.selection;
        let x = if r.w == 0. {
            self.bounds().w / 2. + 132.
        } else {
            r.right()
        };
        let y = if r.h == 0. {
            self.bounds().h - 68.
        } else {
            r.bottom() + 18.
        };
        Rect::new(
            (x - 264.).clamp(0., (self.bounds().w - 264.).max(0.)),
            y.clamp(0., (self.bounds().h - 48.).max(0.)),
            264.,
            48.,
        )
    }

    fn damage(&self, scale: f32) -> Vec<Rect> {
        let mut dirty = Vec::new();
        let Some(old) = self.painted else {
            return dirty;
        };
        let now = self.state;
        let mut add = |r: Rect| dirty.push(scaled(r.intersect(self.bounds()), scale));
        if (now.selection.w == 0.) != (old.selection.w == 0.) {
            // The first selection switches on the dimmed surround.
            add(self.bounds());
            return dirty;
        }
        if now.selection != old.selection {
            for (a, b) in [
                (old.selection, now.selection),
                (now.selection, old.selection),
            ] {
                subtract(a, b, &mut add);
                if a.w > 0. {
                    subtract(a.inset(-7., -7.), a.inset(7., 7.), &mut add);
                }
            }
        }
        if old.pointer != now.pointer {
            add(self.loupe(old));
            add(self.loupe(now));
        }
        if self.toolbar(old) != self.toolbar(now) || old.pen != now.pen {
            add(self.toolbar(old));
            add(self.toolbar(now));
        }
        for &(a, b) in &self.ink[old.segments..] {
            add(between(a, b).inset(-4., -4.));
        }
        dirty
    }

    fn interact(&mut self, ui: &mut Ui<'_>) {
        let scale = ui.scale_factor();
        let input = ui.input();
        if input.secondary || input.keys.contains(&Key::Escape) {
            ui.quit();
            return;
        }
        let physical = |(x, y): Point| (x * scale, y * scale);
        let Some(cursor) = input.pointer else {
            if input.released || input.cancel {
                self.drag = None;
                self.previous = None;
            }
            return;
        };
        let point = self.clamp(physical(cursor));
        let bar = self.toolbar(self.state);
        if input.pressed {
            let start = input
                .drag_samples
                .first()
                .copied()
                .map(physical)
                .unwrap_or(point);
            if bar.contains(start.0, start.1) {
                match ((start.0 - bar.x) / 88.) as u32 {
                    0 => self.state.pen = false,
                    1 => self.state.pen = true,
                    _ => {
                        ui.quit();
                        return;
                    }
                }
            } else if self.state.pen {
                self.previous = Some(start);
            } else {
                self.drag = Some(Drag::begin(self.state.selection, self.clamp(start)));
            }
        }
        if let Some(drag) = self.drag {
            self.select(drag.fixed, drag.endpoint(point));
        }
        if let Some(mut last) = self.previous {
            for p in input
                .drag_samples
                .iter()
                .copied()
                .map(physical)
                .chain([point])
            {
                if p != last {
                    self.segment(last, p);
                    last = p;
                }
            }
            self.previous = Some(last);
        }
        if input.released || input.cancel {
            self.drag = None;
            self.previous = None;
        }
        self.state.pointer = point;
    }

    pub(crate) fn declare(&mut self, ui: &mut Ui<'_>, tag: u32, interactive: bool) {
        if interactive {
            self.interact(ui);
        }
        let dirty = self.damage(ui.scale_factor());
        ui.custom_area(tag, Sizing::FILL, Sizing::FILL)
            .opaque()
            .revision(self.desc.generation.0)
            .damage(&dirty)
            .track_pointer();
    }

    fn draw_loupe(&self, frame: &mut Frame<'_>, r: Rect, s: f32) {
        let (x, y) = self.state.pointer;
        let clip = scaled(r, s);
        frame.rounded(clip, 12. / s, self.space.ui_color(Color::hex(0x17191f)));
        let [red, green, blue] = self.sample((x, y));
        let text = format!("#{red:02X}{green:02X}{blue:02X}");
        let coords = format!(
            "{} , {}",
            i64::from(self.desc.physical_origin.x) + x as i64,
            i64::from(self.desc.physical_origin.y) + y as i64
        );
        for j in 0..11 {
            for i in 0..11 {
                let (dx, dy) = (i as f32 - 5., j as f32 - 5.);
                let [a, b, c] = self.sample((x + dx, y + dy));
                let tile = Rect::new(
                    r.x + 24. + 12. * i as f32,
                    r.y + 8. + 12. * j as f32,
                    12.,
                    12.,
                );
                let rgb = u32::from_be_bytes([0, a, b, c]);
                frame.rect(scaled(tile, s), Color::hex(rgb));
            }
        }
        let center = Rect::new(r.x + 84., r.y + 68., 12., 12.);
        subtract(center, center.inset(2., 2.), |edge| {
            frame.rect(scaled(edge, s), Color::hex(0xffffff))
        });
        for (label, offset) in [(text, 157.), (coords, 176.)] {
            frame.text(
                Font::ui(14. / s),
                ((r.x + 24.) / s, (r.y + offset) / s),
                &label,
                Color::hex(0xffffff),
                clip,
            );
        }
    }

    fn draw_bar(&self, frame: &mut Frame<'_>, r: Rect, s: f32, accent: Color) {
        let clip = scaled(r, s);
        frame.rounded(clip, 12. / s, self.space.ui_color(Color::hex(0x17191f)));
        for (i, label) in ["Select", "Pen", "Close"].iter().enumerate() {
            let x = r.x + i as f32 * 88.;
            if i == usize::from(self.state.pen) {
                frame.rounded(
                    scaled(Rect::new(x + 4., r.y + 4., 80., 40.), s),
                    8. / s,
                    accent,
                );
            }
            frame.text(
                Font::ui(15. / s),
                ((x + 20.) / s, (r.y + 30.) / s),
                label,
                Color::hex(0xffffff),
                clip,
            );
        }
    }

    pub(crate) fn background(&mut self, frame: &mut Frame<'_>, rect: Rect) {
        let d = self.desc;
        let (_, _, w, h) = frame.damage_rect();
        if (w, h) == (d.width as usize, d.height as usize) {
            self.full_draws += 1;
        }
        frame.bgra_opaque(
            (rect.x, rect.y),
            d.width,
            d.height,
            d.stride as usize,
            self.source.bytes(),
            rect,
        );
    }

    pub(crate) fn draw_selection(&self, frame: &mut Frame<'_>, r: Rect) {
        let s = frame.scale();
        let accent = self.space.ui_color(Color::hex(0x0978df));
        if r.w > 0. {
            subtract(self.bounds(), r, |strip| {
                frame.rect(scaled(strip, s), Color::hex(0).alpha(0.35))
            });
            subtract(r, r.inset(2., 2.), |edge| {
                frame.rect(scaled(edge, s), accent)
            });
            for x in [r.x, (r.x + r.w / 2.).floor(), r.right()] {
                for y in [r.y, (r.y + r.h / 2.).floor(), r.bottom()] {
                    if x != r.x && x != r.right() && y != r.y && y != r.bottom() {
                        continue;
                    }
                    let handle = Rect::new(x - 6., y - 6., 12., 12.);
                    frame.rect(scaled(handle, s), accent);
                    frame.rect(scaled(handle.inset(2., 2.), s), Color::hex(0xffffff));
                }
            }
        }
    }

    pub(crate) fn draw(&mut self, frame: &mut Frame<'_>, rect: Rect) {
        self.background(frame, rect);
        self.draw_selection(frame, self.state.selection);
        let s = frame.scale();
        let accent = self.space.ui_color(Color::hex(0x0978df));
        let pen = self.space.ui_color(Color::hex(0xf24955));
        for &(a, b) in &self.ink {
            if frame.damaged(scaled(between(a, b).inset(-4., -4.), s)) {
                frame.stroke(
                    &[Stroke::Line(a.0 / s, a.1 / s, b.0 / s, b.1 / s)],
                    4. / s,
                    pen,
                    rect,
                );
            }
        }
        let loupe = self.loupe(self.state);
        if frame.damaged(scaled(loupe, s)) {
            self.draw_loupe(frame, loupe, s);
        }
        let bar = self.toolbar(self.state);
        if frame.damaged(scaled(bar, s)) {
            self.draw_bar(frame, bar, s, accent);
        }
        self.painted = Some(self.state);
    }
}

impl App for Overlay {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.declare(ui, 0, true);
    }
    fn paint(&mut self, _: u32, frame: &mut Frame<'_>, rect: Rect) {
        self.draw(frame, rect);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_secondary_origin_is_in_desktop_pixels_at_mixed_dpi() {
        for (origin, width, scale) in [(0, 1920, 1), (1920, 3840, 2)] {
            let mut d = crisp_ipc::probe::descriptor(Generation(1));
            d.physical_origin.x = origin;
            d.physical_origin.y = 0;
            d.width = width;
            d.height = 1;
            d.stride = width * 4;
            d.byte_len = d.stride.into();
            d.scale = crisp_core::Rational::new(scale, 1).unwrap();
            let opts = Overlay::fixture_for(d).unwrap().window_options(false, true);
            assert_eq!(opts.size.0, 1920.);
            assert_eq!(opts.physical_position, Some((origin, 0)));
            assert_eq!(opts.position, None);
        }
    }

    #[test]
    fn handles_preserve_grab_offset_and_lock_the_opposite_edge() {
        let r = Rect::new(10., 20., 100., 80.);
        for (grab, end, expected) in [
            ((111., 60.), (127., 30.), Rect::new(10., 20., 116., 80.)),
            ((59., 18.), (84., 28.), Rect::new(10., 30., 100., 70.)),
            ((11., 21.), (7., 30.), Rect::new(6., 29., 104., 71.)),
        ] {
            let drag = Drag::begin(r, grab);
            assert_eq!(between(drag.fixed, drag.endpoint(grab)), r);
            assert_eq!(between(drag.fixed, drag.endpoint(end)), expected);
        }
    }

    #[test]
    fn last_scene_releases_the_page_backed_source() {
        let mut desc = crisp_ipc::probe::descriptor(Generation(1));
        desc.height = 1;
        desc.byte_len = desc.stride.into();
        let scene = Overlay::fixture_for(desc).unwrap();
        let weak = Arc::downgrade(&scene.source);
        let second = scene.clone();
        drop(scene);
        assert!(weak.upgrade().is_some());
        drop(second);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn diagonal_difference_is_exact_and_disjoint() {
        let a = Rect::new(-10., -5., 4096., 2304.);
        let b = Rect::new(-8., -3., 4096., 2304.);
        let mut strips = Vec::new();
        subtract(a, b, |r| strips.push(r));
        subtract(b, a, |r| strips.push(r));
        assert_eq!(strips.len(), 4);
        assert_eq!(
            strips.iter().map(|r| r.w * r.h).sum::<f32>(),
            2. * (4096. * 2. + 2302. * 2.)
        );
        for (i, r) in strips.iter().enumerate() {
            for prev in &strips[..i] {
                let c = prev.intersect(*r);
                assert_eq!(c.w * c.h, 0.);
            }
        }
    }
}
