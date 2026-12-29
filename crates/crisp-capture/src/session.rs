use crate::BgraFrame;
use crisp_core::{ColorSpaceRef, PointI32, Rational, RectI32, SizeU32};
use std::{
    cmp::Reverse,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Monitor {
    pub bounds: RectI32,
    pub scale: Rational,
    pub color_space: ColorSpaceRef,
}

/// More specific sources take precedence. Within each source prefer the
/// smallest area, then the topmost, leftmost, narrowest rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Detection {
    Display,
    Window,
    Accessibility,
    ImageEdge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    pub source: Detection,
    pub bounds: RectI32,
}

impl Candidate {
    fn area(self) -> u64 {
        let size = self.bounds.size;
        u64::from(size.width) * u64::from(size.height)
    }

    fn geometry(self) -> impl Ord {
        let RectI32 { origin, size } = self.bounds;
        (origin.y, origin.x, size.width)
    }

    fn rank(self) -> impl Ord {
        (Reverse(self.source), self.area(), self.geometry())
    }

    fn layer(self) -> impl Ord {
        (self.area(), Reverse(self.source), self.geometry())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Identifies one hover request, including when the cursor revisits a point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectionId(u64);

enum State {
    Idle,
    Hover {
        cursor: PointI32,
        started: Instant,
        candidates: Vec<Candidate>,
        active: usize,
        cycled: bool,
    },
    Drag {
        anchor: PointI32,
        step: Option<SizeU32>,
        bounds: RectI32,
    },
    Locked(RectI32),
}

/// All coordinates are signed physical pixels. Asynchronous detectors run
/// outside this state machine and submit results with the original request ID.
pub struct CaptureSession {
    monitors: Vec<Monitor>,
    desktop: RectI32,
    timeout: Duration,
    request: DetectionId,
    state: State,
}

impl CaptureSession {
    /// Reject an empty topology and malformed or overflowing monitor bounds.
    pub fn new(monitors: Vec<Monitor>, accessibility_timeout: Duration) -> Option<Self> {
        let mut origin = monitors.first()?.bounds.origin;
        let mut end = origin;
        for monitor in &monitors {
            let bounds = monitor.bounds;
            if bounds.size.is_empty() {
                return None;
            }
            let far = bounds.end()?;
            origin.x = origin.x.min(bounds.origin.x);
            origin.y = origin.y.min(bounds.origin.y);
            end.x = end.x.max(far.x);
            end.y = end.y.max(far.y);
        }
        let size = SizeU32 {
            width: end.x.abs_diff(origin.x),
            height: end.y.abs_diff(origin.y),
        };
        Some(Self {
            monitors,
            desktop: RectI32 { origin, size },
            timeout: accessibility_timeout,
            request: DetectionId(0),
            state: State::Idle,
        })
    }

    pub fn monitors(&self) -> &[Monitor] {
        &self.monitors
    }

    pub fn desktop(&self) -> RectI32 {
        self.desktop
    }

    pub fn selection(&self) -> Option<RectI32> {
        match self.state {
            State::Idle => None,
            State::Hover { .. } => self.candidate().map(|c| c.bounds),
            State::Drag { bounds, .. } | State::Locked(bounds) => Some(bounds),
        }
    }

    pub fn candidate(&self) -> Option<Candidate> {
        Some(self.candidates()[self.active_candidate_index()?])
    }

    /// Distinct hover bounds, smallest first. Equal areas use detector rank.
    pub fn candidates(&self) -> &[Candidate] {
        match &self.state {
            State::Hover { candidates, .. } => candidates,
            _ => &[],
        }
    }

    /// Index into `candidates()`, initially chosen by detector rank.
    pub fn active_candidate_index(&self) -> Option<usize> {
        match self.state {
            State::Hover { active, .. } => Some(active),
            _ => None,
        }
    }

    /// Tab steps outward, Shift+Tab inward. Wrap at either end and keep the
    /// chosen bounds until the next detection, even if more results arrive.
    pub fn cycle_candidate(&mut self, outward: bool) -> Option<Candidate> {
        let State::Hover {
            candidates,
            active,
            cycled,
            ..
        } = &mut self.state
        else {
            return None;
        };
        *cycled = true;
        *active = if outward {
            (*active + 1) % candidates.len()
        } else if *active == 0 {
            candidates.len() - 1
        } else {
            *active - 1
        };
        Some(candidates[*active])
    }

    /// Commit the current hover without starting a drag.
    pub fn lock_hover(&mut self) -> Option<RectI32> {
        let bounds = self.candidate()?.bounds;
        self.state = State::Locked(bounds);
        Some(bounds)
    }

    /// Start a fresh hover with the containing monitor as the fallback.
    /// A cursor in a gap between monitors clears the old hover.
    pub fn begin_detection(&mut self, cursor: PointI32, now: Instant) -> Option<DetectionId> {
        let mut candidates = match &mut self.state {
            State::Drag { .. } | State::Locked(_) => return None,
            State::Hover { candidates, .. } => std::mem::take(candidates),
            State::Idle => Vec::new(),
        };
        self.state = State::Idle;
        let best = self
            .monitors
            .iter()
            .filter(|m| m.bounds.contains(cursor))
            .map(|m| Candidate {
                source: Detection::Display,
                bounds: m.bounds,
            })
            .min_by_key(|c| c.rank())?;
        self.request.0 = self.request.0.checked_add(1)?;
        candidates.clear();
        candidates.push(best);
        self.state = State::Hover {
            cursor,
            started: now,
            candidates,
            active: 0,
            cycled: false,
        };
        Some(self.request)
    }

    /// Clip off-desktop window edges. No asynchronous response can replace a
    /// drag or a nudged selection, even after the pointer button is released.
    /// Returns true only when the active candidate changes.
    pub fn offer(&mut self, id: DetectionId, mut candidate: Candidate, now: Instant) -> bool {
        let State::Hover {
            cursor,
            started,
            candidates,
            active,
            cycled,
        } = &mut self.state
        else {
            return false;
        };
        if id != self.request
            || now < *started
            || candidate.source == Detection::Display
            || (candidate.source == Detection::Accessibility
                && now.duration_since(*started) > self.timeout)
            || !candidate.bounds.contains(*cursor)
        {
            return false;
        }
        let Some(bounds) = candidate.bounds.intersection(self.desktop) else {
            return false;
        };
        candidate.bounds = bounds;
        let previous = candidates[*active];
        if let Some(index) = candidates.iter().position(|c| c.bounds == bounds) {
            if candidates[index].source >= candidate.source {
                return false;
            }
            // A source upgrade can reorder layers with equal areas.
            candidates.remove(index);
            if index < *active {
                *active -= 1;
            }
        }
        let index = candidates.partition_point(|c| c.layer() < candidate.layer());
        candidates.insert(index, candidate);
        if bounds == previous.bounds || (!*cycled && candidate.rank() < previous.rank()) {
            *active = index;
        } else if index <= *active {
            *active += 1;
        }
        candidates[*active] != previous
    }

    /// Both endpoints are inclusive pixels. Use the reduced integer ratio to
    /// preserve exact aspect even on reversed drags and at desktop edges.
    pub fn begin_drag(&mut self, anchor: PointI32, aspect: Option<Rational>) -> Option<RectI32> {
        let step = aspect.map(|ratio| {
            let (w, h) = (ratio.numerator.get(), ratio.denominator.get());
            let (mut a, mut b) = (w, h);
            while b != 0 {
                (a, b) = (b, a % b);
            }
            SizeU32 {
                width: w / a,
                height: h / a,
            }
        });
        if step.is_some_and(|s| {
            s.width > self.desktop.size.width || s.height > self.desktop.size.height
        }) {
            return None;
        }
        let anchor = self.clamp_point(anchor);
        self.state = State::Drag {
            anchor,
            step,
            bounds: self.desktop,
        };
        self.drag_to(anchor)
    }

    pub fn drag_to(&mut self, point: PointI32) -> Option<RectI32> {
        let State::Drag { anchor, step, .. } = self.state else {
            return None;
        };
        let point = self.clamp_point(point);
        let mut size = SizeU32 {
            width: point.x.abs_diff(anchor.x) + 1,
            height: point.y.abs_diff(anchor.y) + 1,
        };
        if let Some(step) = step {
            let units = (size.width / step.width)
                .min(size.height / step.height)
                .max(1);
            size = SizeU32 {
                width: step.width * units,
                height: step.height * units,
            };
        }
        let origin = PointI32 {
            x: if point.x < anchor.x {
                anchor.x.saturating_sub_unsigned(size.width - 1)
            } else {
                anchor.x
            },
            y: if point.y < anchor.y {
                anchor.y.saturating_sub_unsigned(size.height - 1)
            } else {
                anchor.y
            },
        };
        let bounds = self.fit(RectI32 { origin, size });
        self.state = State::Drag {
            anchor,
            step,
            bounds,
        };
        Some(bounds)
    }

    pub fn end_drag(&mut self) {
        if let State::Drag { bounds, .. } = self.state {
            self.state = State::Locked(bounds);
        }
    }

    /// Move by one physical pixel, or ten with the large-step modifier.
    pub fn nudge(&mut self, direction: Direction, large: bool) -> Option<RectI32> {
        let mut bounds = self.selection()?;
        let step = if large { 10 } else { 1 };
        let (dx, dy) = match direction {
            Direction::Left => (-step, 0),
            Direction::Right => (step, 0),
            Direction::Up => (0, -step),
            Direction::Down => (0, step),
        };
        bounds.origin.x = bounds.origin.x.saturating_add(dx);
        bounds.origin.y = bounds.origin.y.saturating_add(dy);
        let bounds = self.fit(bounds);
        self.state = State::Locked(bounds);
        Some(bounds)
    }

    fn clamp_point(&self, point: PointI32) -> PointI32 {
        self.fit(RectI32 {
            origin: point,
            size: SizeU32 {
                width: 1,
                height: 1,
            },
        })
        .origin
    }

    fn fit(&self, mut rect: RectI32) -> RectI32 {
        let end = self.desktop.end().unwrap();
        rect.origin.x = rect.origin.x.clamp(
            self.desktop.origin.x,
            end.x.checked_sub_unsigned(rect.size.width).unwrap(),
        );
        rect.origin.y = rect.origin.y.clamp(
            self.desktop.origin.y,
            end.y.checked_sub_unsigned(rect.size.height).unwrap(),
        );
        rect
    }
}

/// Locate a high-contrast, axis-aligned box around the cursor. Four rays give
/// the nearest boundaries, then require support along a majority of each side.
/// Returns the interior, excluding a contrasting outline. All edges must be
/// visible inside the supplied local window.
pub fn detect_edge_box(
    frame: BgraFrame<'_>,
    origin: PointI32,
    cursor: PointI32,
) -> Option<Candidate> {
    let size = frame.size();
    if !(RectI32 { origin, size }).contains(cursor) {
        return None;
    }
    let x = cursor.x.abs_diff(origin.x);
    let y = cursor.y.abs_diff(origin.y);
    let pixel = |x: u32, y: u32| frame.row(y).as_chunks::<4>().0[x as usize];
    let edge = |a: [u8; 4], b: [u8; 4]| (0..3).any(|i| a[i].abs_diff(b[i]) >= 32);
    let vertical = |x: u32, y: u32| edge(pixel(x - 1, y), pixel(x, y));
    let horizontal = |x: u32, y: u32| edge(pixel(x, y - 1), pixel(x, y));
    let left = (1..=x).rev().find(|&u| vertical(u, y))?;
    let right = (x + 1..size.width).find(|&u| vertical(u, y))?;
    let top = (1..=y).rev().find(|&v| horizontal(x, v))?;
    let bottom = (y + 1..size.height).find(|&v| horizontal(x, v))?;
    let size = SizeU32 {
        width: right - left,
        height: bottom - top,
    };
    if size.width < 3
        || size.height < 3
        || [left, right]
            .iter()
            .any(|&u| (top..bottom).filter(|&v| vertical(u, v)).count() <= size.height as usize / 2)
        || [top, bottom].iter().any(|&v| {
            (left..right).filter(|&u| horizontal(u, v)).count() <= size.width as usize / 2
        })
    {
        return None;
    }
    let origin = PointI32 {
        x: origin.x.checked_add_unsigned(left)?,
        y: origin.y.checked_add_unsigned(top)?,
    };
    Some(Candidate {
        source: Detection::ImageEdge,
        bounds: RectI32 { origin, size },
    })
}
