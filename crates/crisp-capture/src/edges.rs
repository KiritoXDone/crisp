//! Sparse, axis-aligned probes. Work scales with width + height, never area.
use crate::{BgraFrame, Candidate, Detection};
use crisp_core::{PointI32, RectI32, SizeU32};

type Pixel = [u8; 4];
const CONTRAST: u8 = 3;
// Reserve space for larger panels even on a ray crossing many small controls.
const MIN_RUN: [u32; 8] = [16, 16, 16, 16, 32, 32, 64, 64];
const MAX_BLOCKS: usize = 4;

fn pixel(frame: BgraFrame<'_>, x: u32, y: u32) -> Pixel {
    frame.row(y).as_chunks::<4>().0[x as usize]
}

fn difference(a: Pixel, b: Pixel) -> u8 {
    a[0].abs_diff(b[0])
        .max(a[1].abs_diff(b[1]))
        .max(a[2].abs_diff(b[2]))
}

// Pick the most common nearby fill. At a corner the surrounding canvas can
// outvote the control, so also keep fills covering a quadrant at the pointer.
fn background(frame: BgraFrame<'_>, x: u32, y: u32) -> (u32, u32) {
    let mut samples = [([0; 4], 0, 0); 25];
    let mut count = 0;
    for dy in [0, -5, 5, -11, 11] {
        for dx in [0, -5, 5, -11, 11] {
            if let (Some(u), Some(v)) = (x.checked_add_signed(dx), y.checked_add_signed(dy))
                && u < frame.size().width
                && v < frame.size().height
            {
                samples[count] = (pixel(frame, u, v), u, v);
                count += 1;
            }
        }
    }
    let samples = &samples[..count];
    // Break ties by preferring clear rows and columns through the fill.
    let mut anchor = (x, y);
    let mut best = (0, 0);
    for &(color, u, v) in samples {
        let mut votes = 0;
        let mut aligned = 0;
        for &(other, a, b) in samples {
            if difference(color, other) < 3 {
                votes += 1;
                aligned += i32::from(u == a || v == b);
            }
        }
        if (u, v) == (x, y) && votes >= 9 {
            return (x, y);
        }
        if (votes, aligned) > best {
            anchor = (u, v);
            best = (votes, aligned);
        }
    }
    anchor
}

#[derive(Clone, Copy, Default)]
struct Edge {
    inside: u32,
    outside: u32,
    fill: Pixel,
}

impl Edge {
    fn step(self) -> i32 {
        if self.outside < self.inside { -1 } else { 1 }
    }

    // Half-open extent, regardless of ray direction.
    fn position(self) -> u32 {
        self.inside.max(self.outside)
    }
}

#[derive(Default)]
struct Edges {
    items: [Edge; 2 * MIN_RUN.len()],
    len: usize,
}

impl Edges {
    fn iter(&self) -> impl Iterator<Item = Edge> + '_ {
        self.items[..self.len].iter().copied()
    }

    // A guide through a curved corner may see many other rows before
    // another guide finds the bottom of this control. Keep the closest edges.
    fn include(&mut self, cursor: u32, edge: Edge) {
        let distance = edge.inside.abs_diff(cursor);
        // Adjacent rows may be inset differently. Merge thin outlines only
        // within a single scan, never across unrelated rows.
        if self.iter().any(|e| e.position() == edge.position()) {
            return;
        }
        let i = self.items[..self.len].partition_point(|e| e.inside.abs_diff(cursor) < distance);
        if i < self.items.len() {
            self.len = (self.len + 1).min(self.items.len());
            self.items.copy_within(i..self.len - 1, i + 1);
            self.items[i] = edge;
        }
    }
}

// The same scan runs along rows and columns. Only the guide line is offset
// to avoid text. Each ray still starts at the actual cursor coordinate.
#[derive(Clone, Copy)]
struct Axis<'a> {
    frame: BgraFrame<'a>,
    vertical: bool,
    length: u32,
    breadth: u32,
    guide: u32,
}

impl Axis<'_> {
    fn sample(self, along: u32, across: u32) -> Pixel {
        if self.vertical {
            pixel(self.frame, across, along)
        } else {
            pixel(self.frame, along, across)
        }
    }

    // Anchor a soft transition at the last pixel of the flat interior.
    // A gradual gradient without a plateau is not a panel boundary.
    fn contrast(self, edge: Edge, across: u32) -> bool {
        let inside = self.sample(edge.inside, across);
        let outside = self.sample(edge.outside, across);
        match difference(inside, outside) {
            0 => false,
            1 | 2 => {
                let step = edge.step();
                let Some(prev) = edge
                    .inside
                    .checked_add_signed(-step)
                    .filter(|&p| p < self.length)
                else {
                    return false;
                };
                if difference(inside, self.sample(prev, across)) != 0 {
                    return false;
                }
                for offset in 1..=3 {
                    let Some(p) = edge
                        .outside
                        .checked_add_signed(step * offset)
                        .filter(|&p| p < self.length)
                    else {
                        break;
                    };
                    if difference(inside, self.sample(p, across)) >= 4 {
                        return true;
                    }
                }
                false
            }
            _ => true,
        }
    }

    fn supports(self, edge: Edge, across: u32) -> bool {
        // The flat part of a short side often ends in antialiased pixels.
        // Allow that small fill variation while still checking contrast.
        difference(self.sample(edge.inside, across), edge.fill) <= 4 && self.contrast(edge, across)
    }

    fn continuous(self, edge: Edge, min_run: u32) -> bool {
        // Count a contiguous run, so adjacent lines of text cannot combine
        // to pass the minimum height of a control.
        let mut hits = 1;
        for step in [-1, 1] {
            let mut line = self.guide;
            while let Some(across) = line.checked_add_signed(step)
                && across < self.breadth
                && self.supports(edge, across)
            {
                line = across;
                hits += 1;
                if hits == min_run {
                    return true;
                }
            }
        }
        false
    }

    // A side continuing through the proposed corner belongs to a
    // different layer. Check consecutive pixels to ignore stray ink.
    fn ends_at(self, a: Edge, b: Edge, crossing: Edge) -> bool {
        let step = crossing.step();
        let Some(p) = crossing.outside.checked_add_signed(step * 3) else {
            return true;
        };
        if p >= self.breadth {
            return true;
        }
        let q = crossing.outside.checked_add_signed(step * 2).unwrap();
        ![a, b]
            .into_iter()
            .any(|edge| self.contrast(edge, p) && self.contrast(edge, q))
    }

    fn scan(self, cursor: u32, step: i32) -> Edges {
        let mut edges = Edges::default();
        let mut inside = cursor;
        let mut fill = self.sample(inside, self.guide);
        while let Some(outside) = inside.checked_add_signed(step)
            && outside < self.length
        {
            let next = self.sample(outside, self.guide);
            if difference(fill, next) != 0 {
                let edge = Edge {
                    inside,
                    outside,
                    fill,
                };
                // Collapse the two transitions of a thin outline to its inner edge.
                let separate = edges.items[..edges.len]
                    .last()
                    .is_none_or(|last| edge.position().abs_diff(last.position()) > 3);
                // Small pills can have under 16 flat pixels across the top.
                // Only relax that constraint near the pointer. Their height
                // and closed outline still have to pass the regular checks.
                let min_run = if self.vertical && inside.abs_diff(cursor) <= 24 {
                    10
                } else {
                    MIN_RUN[edges.len]
                };
                if separate && self.contrast(edge, self.guide) && self.continuous(edge, min_run) {
                    edges.items[edges.len] = edge;
                    edges.len += 1;
                    if edges.len == MIN_RUN.len() {
                        break;
                    }
                }
            }
            inside = outside;
            fill = next;
        }
        edges
    }

    // Extra guides can pass through a straight segment when the pointer
    // sits in the curved part of a corner, or on top of text.
    fn probes(self, cursor: u32, across: u32, step: i32) -> Edges {
        let mut edges = self.scan(cursor, step);
        for offset in [0, -16, 16, -48, 48] {
            let Some(guide) = across
                .checked_add_signed(offset)
                .filter(|&p| p < self.breadth && p != self.guide)
            else {
                continue;
            };
            for edge in (Self { guide, ..self }).scan(cursor, step).iter() {
                edges.include(cursor, edge);
            }
        }
        edges
    }

    // A pill such as a toggle has straight top and bottom edges but no
    // straight ends. Find its extrema on the middle row, outside any thumb.
    // Require the surrounding fill to return on both sides of each arc.
    fn round_ends(self, cursor: u32, top: Edge, bottom: Edge) -> Option<(Edge, Edge)> {
        let height = bottom.position() - top.position();
        if !(16..=96).contains(&height) {
            return None;
        }
        let exterior = self.sample(cursor, top.outside);
        if difference(exterior, self.sample(cursor, bottom.outside)) >= CONTRAST {
            return None;
        }
        let mid = top.position() + height / 2;
        let outside = |x, y| difference(self.sample(x, y), exterior) < CONTRAST;
        let end = |step| {
            let mut inside = cursor;
            for _ in 0..height * 5 {
                let next = inside
                    .checked_add_signed(step)
                    .filter(|&x| x < self.length)?;
                if !outside(inside, mid)
                    && outside(next, mid)
                    && outside(inside, mid - height / 3)
                    && outside(inside, mid + height / 3)
                {
                    return Some(Edge {
                        inside,
                        outside: next,
                        fill: self.sample(inside, mid),
                    });
                }
                inside = next;
            }
            None
        };
        let pair = (end(-1)?, end(1)?);
        let width = pair.1.position() - pair.0.position();
        // The circular thumb inside a switch is not a separate pill.
        if !(height * 4 / 3..=height * 5).contains(&width) {
            return None;
        }
        // Require both arcs to curve into the control. Disconnected marks
        // crossing the middle row would leave these four samples exposed.
        let inset = height / 4;
        for x in [pair.0.inside + inset, pair.1.inside - inset] {
            if outside(x, mid - height / 3) || outside(x, mid + height / 3) {
                return None;
            }
        }
        Some(pair)
    }

    // Require an uninterrupted core with extra allowance for rounded
    // ends on short controls. Ignore isolated gaps from overlapping ink.
    fn spans(self, edge: Edge, start: u32, end: u32) -> bool {
        let short = end - start <= 96;
        let core = if short { 6..15 } else { 4..17 };
        let mut hits = 0;
        let mut gap = 0;
        for i in 0..21 {
            let across = start + (u64::from(end - start) * (2 * i + 1) / 42) as u32;
            if self.contrast(edge, across) {
                hits += 1;
                gap = 0;
            } else if core.contains(&i) {
                gap += 1;
                if gap >= 3 {
                    return false;
                }
            }
        }
        hits >= 14 || (short && hits >= 9)
    }
}

fn axes(frame: BgraFrame<'_>, x: u32, y: u32) -> (Axis<'_>, Axis<'_>) {
    let size = frame.size();
    (
        Axis {
            frame,
            vertical: false,
            length: size.width,
            breadth: size.height,
            guide: y,
        },
        Axis {
            frame,
            vertical: true,
            length: size.height,
            breadth: size.width,
            guide: x,
        },
    )
}

#[derive(Clone, Copy)]
struct Border {
    left: Edge,
    right: Edge,
    top: Edge,
    bottom: Edge,
}

impl Border {
    fn closed(self, h: Axis<'_>, v: Axis<'_>) -> bool {
        let Self {
            left: l,
            right: r,
            top: t,
            bottom: b,
        } = self;
        let width = r.position() - l.position();
        let height = b.position() - t.position();
        if !h.ends_at(l, r, t)
            || !h.ends_at(l, r, b)
            || !v.ends_at(t, b, l)
            || !v.ends_at(t, b, r)
            || !v.spans(t, l.position(), r.position())
            || !v.spans(b, l.position(), r.position())
        {
            return false;
        }
        // At high DPI the contact with the bounding box of a pill can be
        // very short. In that case verify both arcs against the same box.
        if !(h.spans(l, t.position(), b.position()) && h.spans(r, t.position(), b.position()))
            && (width < height
                || width > height.saturating_mul(5)
                || h.round_ends(l.inside + width / 2, t, b)
                    .is_none_or(|(a, z)| a.inside != l.inside || z.inside != r.inside))
        {
            return false;
        }
        // A rounded corner still crosses the diagonal. Four detached
        // strokes with no connecting arc leave the diagonal unchanged.
        for x in [l, r] {
            for y in [t, b] {
                let outside = pixel(h.frame, x.outside, y.outside);
                if !(0..=(width.min(height) / 4).min(64)).any(|d| {
                    let u = x.inside.checked_add_signed(-x.step() * d as i32).unwrap();
                    let w = y.inside.checked_add_signed(-y.step() * d as i32).unwrap();
                    difference(outside, pixel(h.frame, u, w)) >= CONTRAST
                }) && !h.contrast(x, y.inside)
                    && !v.contrast(y, x.inside)
                {
                    return false;
                }
            }
        }
        true
    }

    // Some native labels paint a faint rectangular background exactly the
    // size of their text. Ink reaches both ends of that strip, unlike the
    // padded label inside a button. Check three scan lines, never the area.
    fn text_backdrop(self, frame: BgraFrame<'_>) -> bool {
        let x = self.left.position();
        let y = self.top.position();
        let w = self.right.position() - x;
        let h = self.bottom.position() - y;
        if h > 48 || w < h || w > 768 {
            return false;
        }
        let fill = pixel(frame, x + w / 2, y);
        if difference(fill, pixel(frame, x + w / 2, self.top.outside)) > 24 {
            return false;
        }
        let padding = (h / 5).min(6);
        [h / 2, h / 3, h * 2 / 3].into_iter().any(|row| {
            let ink = |col| difference(fill, pixel(frame, x + col, y + row)) > 64;
            if !(0..padding).any(ink) || !(w - padding..w).any(ink) {
                return false;
            }
            let mut previous = false;
            (0..w)
                .filter(|&col| {
                    let on = ink(col);
                    let start = on && !previous;
                    previous = on;
                    start
                })
                .nth(2)
                .is_some()
        })
    }

    fn covers(self, h: Axis<'_>, v: Axis<'_>, x: u32, y: u32) -> bool {
        let x_edge = [self.left, self.right]
            .into_iter()
            .min_by_key(|e| e.inside.abs_diff(x))
            .unwrap();
        let y_edge = [self.top, self.bottom]
            .into_iter()
            .min_by_key(|e| e.inside.abs_diff(y))
            .unwrap();
        // Do not snap through the exposed canvas at a rounded corner.
        if x_edge.inside.abs_diff(x) > 64
            || y_edge.inside.abs_diff(y) > 64
            || h.contrast(x_edge, y)
            || v.contrast(y_edge, x)
        {
            return true;
        }
        // A thin arc may be the only separation between identical fills.
        // Look for it along the short paths from the pointer to the sides.
        let color = pixel(h.frame, x, y);
        let crosses = |axis: Axis<'_>, edge: Edge, along: u32, across: u32| {
            let outside = edge.outside;
            (along.min(outside)..=along.max(outside))
                .any(|p| difference(color, axis.sample(p, across)) >= CONTRAST)
        };
        crosses(h, x_edge, x, y) || crosses(v, y_edge, y, x)
    }
}

/// Check a proposed desktop rectangle against the frozen frame. All four
/// sides must be observable, with room for at least one exterior pixel.
pub fn has_visual_boundary(frame: BgraFrame<'_>, origin: PointI32, bounds: RectI32) -> bool {
    let desktop = RectI32 {
        origin,
        size: frame.size(),
    };
    if desktop.intersection(bounds) != Some(bounds)
        || bounds.size.width < 20
        || bounds.size.height < 16
    {
        return false;
    }
    let x = origin.x.abs_diff(bounds.origin.x);
    let y = origin.y.abs_diff(bounds.origin.y);
    let end_x = x + bounds.size.width;
    let end_y = y + bounds.size.height;
    if x == 0 || y == 0 || end_x >= frame.size().width || end_y >= frame.size().height {
        return false;
    }
    let (h, v) = axes(frame, x, y);
    let edge = |inside, outside| Edge {
        inside,
        outside,
        ..Edge::default()
    };
    Border {
        left: edge(x, x - 1),
        right: edge(end_x - 1, end_x),
        top: edge(y, y - 1),
        bottom: edge(end_y - 1, end_y),
    }
    .closed(h, v)
}

/// Locate up to four nested UI blocks, innermost first. All four edges must
/// be visible in the frame. Contrasting outlines are excluded from the bounds.
pub fn detect_edge_boxes(
    frame: BgraFrame<'_>,
    origin: PointI32,
    cursor: PointI32,
) -> Vec<Candidate> {
    let mut blocks = Vec::new();
    let size = frame.size();
    if !(RectI32 { origin, size }).contains(cursor) {
        return blocks;
    }
    let x = cursor.x.abs_diff(origin.x);
    let y = cursor.y.abs_diff(origin.y);
    let (u, v) = background(frame, x, y);
    let (horizontal, vertical) = axes(frame, u, v);
    let mut left = horizontal.probes(x, y, -1);
    let mut right = horizontal.probes(x, y, 1);
    let top = vertical.probes(y, x, -1);
    let bottom = vertical.probes(y, x, 1);
    for t in top.iter().take(2) {
        for b in bottom.iter().take(2) {
            if let Some((l, r)) = horizontal.round_ends(x, t, b) {
                left.include(x, l);
                right.include(x, r);
            }
        }
    }

    // Header, sidebar and content can have different fills. Pair by
    // geometry and verify the perimeter before accepting a layer.
    let (mut rightmost, mut topmost, mut bottommost) = (x + 1, y, y + 1);
    for l in left.iter() {
        let x0 = l.position();
        for r in right.iter() {
            let x1 = r.position();
            if x1 < rightmost || x1 - x0 < 20 {
                continue;
            }
            let matches =
                |edge: Edge| horizontal.ends_at(l, r, edge) && vertical.spans(edge, x0, x1);
            let Some(t) = top.iter().find(|e| e.position() <= topmost && matches(*e)) else {
                continue;
            };
            let Some(b) = bottom
                .iter()
                .find(|e| e.position() >= bottommost && matches(*e))
            else {
                continue;
            };
            let (y0, y1) = (t.position(), b.position());
            let border = Border {
                left: l,
                right: r,
                top: t,
                bottom: b,
            };
            if y1 - y0 < 16
                || !border.closed(horizontal, vertical)
                || !border.covers(horizontal, vertical, x, y)
                || border.text_backdrop(frame)
            {
                continue;
            }
            (rightmost, topmost, bottommost) = (x1, y0, y1);
            blocks.push(Candidate {
                source: Detection::ImageEdge,
                bounds: RectI32 {
                    origin: PointI32 {
                        x: origin.x.checked_add_unsigned(x0).unwrap(),
                        y: origin.y.checked_add_unsigned(y0).unwrap(),
                    },
                    size: SizeU32 {
                        width: x1 - x0,
                        height: y1 - y0,
                    },
                },
            });
            if blocks.len() == MAX_BLOCKS {
                return blocks;
            }
            break;
        }
    }
    blocks
}

/// Locate the innermost supported block around the cursor.
pub fn detect_edge_box(
    frame: BgraFrame<'_>,
    origin: PointI32,
    cursor: PointI32,
) -> Option<Candidate> {
    detect_edge_boxes(frame, origin, cursor).into_iter().next()
}
