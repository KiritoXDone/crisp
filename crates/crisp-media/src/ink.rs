#![forbid(unsafe_code)]
//! Retained vector events over straight-alpha BGRA. A single coverage tile
//! prevents overpainting joins and keeps padding and untouched pixels intact.
use std::cell::RefCell;

use crisp_core::PointI32;
use tiny_skia::{FillRule, LineCap, LineJoin, Mask, Path, PathBuilder, Rect, Stroke, Transform};

use crate::{Error, Result, validate_frame};

pub const FADE_MS: u32 = 2_600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Persistence {
    Persistent,
    Fade { duration_ms: u32 },
}

impl Default for Persistence {
    fn default() -> Self {
        Self::Fade {
            duration_ms: FADE_MS,
        }
    }
}

#[derive(Clone, Debug)]
pub enum InkTool {
    Pen(Vec<PointI32>),
    Highlighter(Vec<PointI32>),
    Arrow(PointI32, PointI32),
    Rect(PointI32, PointI32),
    Ellipse(PointI32, PointI32),
    Line(PointI32, PointI32),
    Spotlight { center: PointI32, radius: u32 },
    ClickRipple { center: PointI32, radius: u32 },
}

/// Coordinates are pixel centers. Width and radius are in physical pixels.
/// Spotlight uses the stroke alpha to dim the area outside its focus circle.
#[derive(Clone, Debug)]
pub struct InkStroke {
    pub tool: InkTool,
    pub timestamp_ms: u64,
    pub persistence: Persistence,
    pub color_bgra: [u8; 4],
    pub width: u16,
}

#[derive(Clone, Copy, Debug)]
pub struct CursorHighlight {
    pub center: PointI32,
    pub radius: u32,
    pub color_bgra: [u8; 4],
}

#[derive(Clone)]
enum Shape {
    Fill(Path),
    Spotlight(Path),
    Ripple(CursorHighlight, u16),
}

#[derive(Clone)]
struct Event {
    start: u64,
    persistence: Persistence,
    color: [u8; 4],
    shape: Shape,
}

impl Event {
    fn expired(&self, now: u64) -> bool {
        matches!(self.persistence, Persistence::Fade { duration_ms }
            if now >= self.start && now - self.start >= u64::from(duration_ms))
    }

    fn draw(&self, now: u64, target: &mut Target<'_>) -> Result<()> {
        let Some(age) = now.checked_sub(self.start) else {
            return Ok(());
        };
        let mut color = self.color;
        if let Persistence::Fade { duration_ms } = self.persistence {
            let duration = u64::from(duration_ms);
            if age >= duration {
                return Ok(());
            }
            color[3] = ((u64::from(color[3]) * (duration - age) + duration / 2) / duration) as u8;
        }
        match &self.shape {
            Shape::Fill(path) => target.fill(path, color, false),
            Shape::Spotlight(path) => target.fill(path, color, true),
            Shape::Ripple(cursor, width) => {
                let mut halo = color;
                halo[3] /= 4;
                target.fill(&circle(cursor.center, cursor.radius as f32)?, halo, false);
                let progress = (age as f32 / 500.0).min(1.0);
                let ring = circle(cursor.center, cursor.radius as f32 * (1.0 + progress))?;
                target.fill(&outline(ring, *width)?, color, false);
            }
        }
        Ok(())
    }
}

/// Live playback prunes expired events. Keep a separate unplayed canvas for
/// later exports. Exporters sample it without pruning, including on replays.
#[derive(Clone, Default)]
pub struct LiveInkCanvas {
    events: RefCell<Vec<Event>>,
}

impl LiveInkCanvas {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.events.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.borrow().is_empty()
    }

    pub fn push(&mut self, stroke: InkStroke) -> Result<()> {
        let InkStroke {
            tool,
            timestamp_ms,
            persistence,
            mut color_bgra,
            width,
        } = stroke;
        if width == 0 || matches!(persistence, Persistence::Fade { duration_ms: 0 }) {
            return Err(Error::Ink);
        }
        let shape = match tool {
            InkTool::Spotlight { center, radius } => {
                let alpha = color_bgra[3].min(160);
                color_bgra = [0, 0, 0, alpha];
                Shape::Spotlight(circle(center, radius as f32)?)
            }
            InkTool::ClickRipple { center, radius } => {
                circle(center, radius as f32)?;
                Shape::Ripple(
                    CursorHighlight {
                        center,
                        radius,
                        color_bgra,
                    },
                    width,
                )
            }
            InkTool::Pen(ref points) | InkTool::Highlighter(ref points) => {
                if matches!(tool, InkTool::Highlighter(_)) {
                    color_bgra[3] = color_bgra[3].min(96);
                }
                Shape::Fill(freehand(points, width)?)
            }
            InkTool::Arrow(a, b) | InkTool::Line(a, b) => {
                let (x, y) = point(a);
                let (u, v) = point(b);
                let mut path = PathBuilder::new();
                path.move_to(x, y);
                path.line_to(u, v);
                if matches!(tool, InkTool::Arrow(..)) {
                    let angle = (v - y).atan2(u - x);
                    let length = (f32::from(width) * 4.0).min((v - y).hypot(u - x));
                    for side in [-0.55, 0.55] {
                        path.move_to(u, v);
                        path.line_to(
                            u - length * (angle + side).cos(),
                            v - length * (angle + side).sin(),
                        );
                    }
                }
                Shape::Fill(outline(path.finish().ok_or(Error::Ink)?, width)?)
            }
            InkTool::Rect(a, b) | InkTool::Ellipse(a, b) => {
                let (x, y) = point(a);
                let (u, v) = point(b);
                if x == u || y == v {
                    return Err(Error::Ink);
                }
                let rect =
                    Rect::from_ltrb(x.min(u), y.min(v), x.max(u), y.max(v)).ok_or(Error::Ink)?;
                let mut path = PathBuilder::new();
                if matches!(tool, InkTool::Rect(..)) {
                    path.push_rect(rect);
                } else {
                    path.push_oval(rect);
                }
                Shape::Fill(outline(path.finish().ok_or(Error::Ink)?, width)?)
            }
        };
        self.events.get_mut().push(Event {
            start: timestamp_ms,
            persistence,
            color: color_bgra,
            shape,
        });
        Ok(())
    }

    /// Composite in insertion order and retire expired strokes. The frame may
    /// include arbitrary row padding, even a non-pixel-aligned byte stride.
    pub fn composite_onto(
        &self,
        timestamp_ms: u64,
        frame: &mut [u8],
        width: u32,
        height: u32,
        stride: u32,
    ) -> Result<()> {
        validate_frame(width, height, stride, frame.len())?;
        self.events
            .borrow_mut()
            .retain(|event| !event.expired(timestamp_ms));
        self.draw(
            timestamp_ms,
            &mut Target {
                frame,
                width,
                height,
                stride,
            },
        )
    }

    fn draw(&self, now: u64, target: &mut Target<'_>) -> Result<()> {
        for event in self.events.borrow().iter() {
            event.draw(now, target)?;
        }
        Ok(())
    }
}

pub(crate) fn overlay(
    frame: &mut [u8],
    size: crisp_core::SizeU32,
    now: u64,
    ink: Option<&LiveInkCanvas>,
    cursor: Option<CursorHighlight>,
) -> Result<()> {
    let mut target = Target {
        frame,
        width: size.width,
        height: size.height,
        stride: size.width * 4,
    };
    if let Some(ink) = ink {
        ink.draw(now, &mut target)?;
    }
    if let Some(cursor) = cursor {
        target.fill(
            &circle(cursor.center, cursor.radius as f32)?,
            cursor.color_bgra,
            false,
        );
    }
    Ok(())
}

fn point(p: PointI32) -> (f32, f32) {
    (p.x as f32 + 0.5, p.y as f32 + 0.5)
}

fn circle(center: PointI32, radius: f32) -> Result<Path> {
    if radius <= 0.0 {
        return Err(Error::Ink);
    }
    let (x, y) = point(center);
    PathBuilder::from_circle(x, y, radius).ok_or(Error::Ink)
}

fn outline(path: Path, width: u16) -> Result<Path> {
    let style = Stroke {
        width: f32::from(width),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    path.stroke(&style, 1.0).ok_or(Error::Ink)
}

fn freehand(points: &[PointI32], width: u16) -> Result<Path> {
    let first = *points.first().ok_or(Error::Ink)?;
    if points.iter().all(|&p| p == first) {
        return circle(first, f32::from(width) / 2.0);
    }
    let mut path = PathBuilder::new();
    let (x, y) = point(first);
    path.move_to(x, y);
    // Quadratic segments meet at each pair's midpoint with a shared tangent.
    for pair in points[1..].windows(2) {
        let (x, y) = point(pair[0]);
        let (u, v) = point(pair[1]);
        path.quad_to(x, y, (x + u) / 2.0, (y + v) / 2.0);
    }
    let (x, y) = point(points[points.len() - 1]);
    path.line_to(x, y);
    outline(path.finish().ok_or(Error::Ink)?, width)
}

struct Target<'a> {
    frame: &'a mut [u8],
    width: u32,
    height: u32,
    stride: u32,
}

impl Target<'_> {
    fn fill(&mut self, path: &Path, color: [u8; 4], inverted: bool) {
        const TILE: u32 = 256;
        let bounds = path.bounds();
        let (left, top, right, bottom) = if inverted {
            (0, 0, self.width, self.height)
        } else {
            (
                bounds.left().floor() as u32,
                bounds.top().floor() as u32,
                self.width.min(bounds.right().ceil() as u32),
                self.height.min(bounds.bottom().ceil() as u32),
            )
        };
        if left >= right || top >= bottom || color[3] == 0 {
            return;
        }
        let mut mask = Mask::new(TILE, TILE).unwrap();
        for y in (top..bottom).step_by(TILE as usize) {
            for x in (left..right).step_by(TILE as usize) {
                mask.clear();
                mask.fill_path(
                    path,
                    FillRule::Winding,
                    true,
                    Transform::from_translate(-(x as f32), -(y as f32)),
                );
                if inverted {
                    mask.invert();
                }
                let w = (right - x).min(TILE) as usize;
                for row in 0..(bottom - y).min(TILE) {
                    let start = (y + row) as usize * self.stride as usize + x as usize * 4;
                    let dst = &mut self.frame[start..start + w * 4];
                    let coverage = &mask.data()[(row * TILE) as usize..];
                    for (pixel, &amount) in dst.as_chunks_mut::<4>().0.iter_mut().zip(coverage) {
                        if amount != 0 {
                            blend(pixel, color, amount);
                        }
                    }
                }
            }
        }
    }
}

// Straight-alpha source-over. Keep the full numerator until the final division.
fn blend(dst: &mut [u8], src: [u8; 4], coverage: u8) {
    let alpha = (u32::from(src[3]) * u32::from(coverage) + 127) / 255;
    if alpha == 0 {
        return;
    }
    let background = u32::from(dst[3]) * (255 - alpha);
    let foreground = alpha * 255;
    let total = foreground + background;
    for i in 0..3 {
        dst[i] = ((u32::from(src[i]) * foreground + u32::from(dst[i]) * background + total / 2)
            / total) as u8;
    }
    dst[3] = ((total + 127) / 255) as u8;
}
