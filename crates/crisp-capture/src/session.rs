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

    // A focus ring can enclose just the label of a native button. Its two
    // sides align with the control, but its top and bottom follow the text.
    fn outlines_label_of(self, control: Self, scale: Rational) -> bool {
        if self.source != Detection::ImageEdge || control.source != Detection::Accessibility {
            return false;
        }
        let (label, button) = (self.bounds, control.bounds);
        let height = button.size.height;
        if height > scale.scale_floor(120).unwrap_or(120) as u32
            || button.size.width < height
            || label.size.height >= height
            || label.size.height.saturating_mul(4) < height
        {
            return false;
        }
        let tolerance = scale.scale_floor(4).unwrap_or(4).max(1) as u32;
        let mid = |r: RectI32| i64::from(r.origin.y) * 2 + i64::from(r.size.height);
        label.origin.x.abs_diff(button.origin.x) <= tolerance
            && label
                .end()
                .zip(button.end())
                .is_some_and(|(l, b)| l.x.abs_diff(b.x) <= tolerance)
            && mid(label).abs_diff(mid(button)) <= u64::from(tolerance)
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tracking {
    Fresh,
    // A change in stacking target invalidates even same-sized rectangles.
    Frozen(Option<(u64, RectI32)>),
}

enum State {
    Idle,
    Hover {
        monitor: Monitor,
        cursor: PointI32,
        started: Instant,
        candidates: Vec<Candidate>,
        active: usize,
        cycled: Option<PointI32>,
        tracking: Tracking,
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
    /// chosen bounds through late results and small pointer movements.
    pub fn cycle_candidate(&mut self, outward: bool) -> Option<Candidate> {
        let State::Hover {
            candidates,
            active,
            cycled,
            cursor,
            ..
        } = &mut self.state
        else {
            return None;
        };
        *cycled = Some(*cursor);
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
        self.start(cursor, now, Tracking::Fresh)
    }

    /// Continue a hover on an immutable capture. Keep the still-visible
    /// ancestors when leaving a child, but never carry them across windows.
    pub fn begin_snap(
        &mut self,
        cursor: PointI32,
        now: Instant,
        window: Option<(u64, RectI32)>,
    ) -> Option<DetectionId> {
        let window = window.filter(|(_, bounds)| bounds.contains(cursor));
        let id = self.start(cursor, now, Tracking::Frozen(window))?;
        if let Some((_, bounds)) = window {
            self.offer(
                id,
                Candidate {
                    source: Detection::Window,
                    bounds,
                },
                now,
            );
        }
        Some(id)
    }

    /// Windows-only mode has no display fallback, pixel layers or probes.
    pub fn hover_window(
        &mut self,
        cursor: PointI32,
        now: Instant,
        window: RectI32,
    ) -> Option<Candidate> {
        self.begin_detection(cursor, now)?;
        let State::Hover {
            monitor,
            candidates,
            ..
        } = &mut self.state
        else {
            return None;
        };
        if !window.contains(cursor) {
            self.clear_hover();
            return None;
        }
        candidates[0] = Candidate {
            source: Detection::Window,
            bounds: window.intersection(monitor.bounds)?,
        };
        self.candidate()
    }

    /// Suspending auto snap must never cancel a drag or unlock a crop.
    pub fn clear_hover(&mut self) {
        if matches!(self.state, State::Hover { .. }) {
            self.state = State::Idle;
        }
    }

    fn start(&mut self, cursor: PointI32, now: Instant, tracking: Tracking) -> Option<DetectionId> {
        if matches!(self.state, State::Drag { .. } | State::Locked(_)) {
            return None;
        }
        let Some(monitor) = self
            .monitors
            .iter()
            .filter(|m| m.bounds.contains(cursor))
            .min_by_key(|m| {
                Candidate {
                    source: Detection::Display,
                    bounds: m.bounds,
                }
                .rank()
            })
        else {
            self.clear_hover();
            return None;
        };
        self.request.0 = self.request.0.checked_add(1)?;
        let mut candidates = Vec::new();
        let mut cycled = None;
        let mut active = 0;
        if let State::Hover {
            monitor: previous_monitor,
            candidates: old,
            active: index,
            cycled: anchor,
            tracking: previous,
            ..
        } = &mut self.state
        {
            candidates = std::mem::take(old);
            if monitor == previous_monitor && tracking == *previous && tracking != Tracking::Fresh {
                let selected = candidates[*index];
                candidates.retain(|c| c.bounds.contains(cursor));
                let jitter = monitor.scale.scale_floor(10).unwrap_or(10).max(1) as u32;
                if let Some(at) = *anchor
                    && at.x.abs_diff(cursor.x).max(at.y.abs_diff(cursor.y)) <= jitter
                    && let Some(i) = candidates.iter().position(|c| *c == selected)
                {
                    cycled = Some(at);
                    active = i;
                }
            } else {
                candidates.clear();
            }
        }
        if candidates.is_empty() {
            candidates.push(Candidate {
                source: Detection::Display,
                bounds: monitor.bounds,
            });
        }
        self.state = State::Hover {
            monitor: *monitor,
            cursor,
            started: now,
            candidates,
            active,
            cycled,
            tracking,
        };
        Some(self.request)
    }

    /// Clip off-desktop window edges. No asynchronous response can replace a
    /// drag or a nudged selection, even after the pointer button is released.
    /// Returns true only when the active candidate changes.
    pub fn offer(&mut self, id: DetectionId, mut candidate: Candidate, now: Instant) -> bool {
        let State::Hover {
            monitor,
            cursor,
            started,
            candidates,
            active,
            cycled,
            tracking,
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
        // The probe keeps the full window bounds for identity, but the
        // preview and export can only use pixels from this frozen monitor.
        let clip = match tracking {
            Tracking::Fresh => self.desktop,
            Tracking::Frozen(_) => monitor.bounds,
        };
        let Some(bounds) = candidate.bounds.intersection(clip) else {
            return false;
        };
        candidate.bounds = bounds;
        let previous = candidates[*active];
        let mut replaces_ring = false;
        if let Tracking::Frozen(window) = tracking {
            if window.is_some_and(|(_, w)| w.intersection(bounds) != Some(bounds)) {
                return false;
            }
            // A frozen hover is a single chain. Avoid flicker between slightly
            // different native and raster outlines, or crossing text blocks.
            for c in candidates.iter().filter(|c| c.bounds != bounds) {
                if candidate.outlines_label_of(*c, monitor.scale) {
                    return false;
                }
                if c.outlines_label_of(candidate, monitor.scale) {
                    replaces_ring = true;
                    continue;
                }
                let other = c.bounds;
                let overlap = other.intersection(bounds);
                if overlap != Some(bounds) && overlap != Some(other) {
                    return false;
                }
                // The inner and outer transitions of a thick focus stroke
                // belong to one layer, even across different scan lines.
                let points = if c.source == Detection::ImageEdge
                    && candidate.source == Detection::ImageEdge
                {
                    4
                } else {
                    2
                };
                let tolerance = monitor.scale.scale_floor(points).unwrap_or(points).max(1) as u32;
                let near = |a: PointI32, b: PointI32| {
                    a.x.abs_diff(b.x).max(a.y.abs_diff(b.y)) <= tolerance
                };
                if c.source != Detection::Display
                    && near(other.origin, bounds.origin)
                    && other
                        .end()
                        .zip(bounds.end())
                        .is_some_and(|(a, b)| near(a, b))
                {
                    return false;
                }
            }
        }
        if let Some(index) = candidates.iter().position(|c| c.bounds == bounds) {
            if candidates[index].source >= candidate.source {
                return false;
            }
            // A source upgrade can reorder layers with equal areas.
            candidates.remove(index);
        }
        if replaces_ring {
            candidates.retain(|c| !c.outlines_label_of(candidate, monitor.scale));
        }
        let index = candidates.partition_point(|c| c.layer() < candidate.layer());
        candidates.insert(index, candidate);
        let preferred = match tracking {
            Tracking::Fresh => candidate.rank() < previous.rank(),
            Tracking::Frozen(_) => candidate.area() < previous.area(),
        };
        *active = if cycled.is_none() && preferred {
            index
        } else {
            // Preserve the chosen parent when a late control replaces the
            // ring below it. If the ring was active, follow its replacement.
            candidates
                .iter()
                .position(|c| *c == previous)
                .unwrap_or(index)
        };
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
