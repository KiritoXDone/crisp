//! Sparse, axis-aligned probes. Work scales with width + height, never area.
use crate::{BgraFrame, Candidate, Detection};
use crisp_core::{PointI32, RectI32, SizeU32};

type Pixel = [u8; 4];
const CONTRAST: u8 = 6;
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
            if difference(color, other) < CONTRAST / 2 {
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
    // Half-open extent, regardless of ray direction.
    fn position(self) -> u32 {
        self.inside.max(self.outside)
    }
}

#[derive(Default)]
struct Edges {
    items: [Edge; MIN_RUN.len()],
    len: usize,
}

impl Edges {
    fn iter(&self) -> impl Iterator<Item = Edge> + '_ {
        self.items[..self.len].iter().copied()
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

    fn supports(self, edge: Edge, across: u32) -> bool {
        let inside = self.sample(edge.inside, across);
        difference(inside, edge.fill) < CONTRAST
            && difference(inside, self.sample(edge.outside, across)) >= CONTRAST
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

    // Both sides continuing past a crossing indicates an internal divider
    // or a neighboring control.
    fn ends_at(self, a: Edge, b: Edge, crossing: Edge) -> bool {
        let step = if crossing.outside < crossing.inside {
            -3
        } else {
            3
        };
        let Some(p) = crossing.outside.checked_add_signed(step) else {
            return true;
        };
        p >= self.breadth || !self.supports(a, p) || !self.supports(b, p)
    }

    fn scan(self, cursor: u32, step: i32) -> Edges {
        let mut edges = Edges::default();
        let mut inside = cursor;
        let mut fill = self.sample(inside, self.guide);
        while let Some(outside) = inside.checked_add_signed(step)
            && outside < self.length
        {
            let next = self.sample(outside, self.guide);
            if difference(fill, next) >= CONTRAST {
                let edge = Edge {
                    inside,
                    outside,
                    fill,
                };
                // Collapse the two transitions of a thin outline to its inner edge.
                let separate = edges.items[..edges.len]
                    .last()
                    .is_none_or(|last| edge.position().abs_diff(last.position()) > 3);
                if separate && self.continuous(edge, MIN_RUN[edges.len]) {
                    edges.items[edges.len] = edge;
                    edges.len += 1;
                    if edges.len == edges.items.len() {
                        break;
                    }
                }
            }
            inside = outside;
            fill = next;
        }
        edges
    }

    // Check a whole side at bounded cost, allowing for rounded corners.
    fn spans(self, edge: Edge, start: u32, end: u32) -> bool {
        let mut hits = 0;
        for i in 0..15 {
            let across = start + (u64::from(end - start) * (2 * i + 1) / 30) as u32;
            if self.supports(edge, across) {
                hits += 1;
            }
        }
        hits >= 9
    }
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
    let horizontal = Axis {
        frame,
        vertical: false,
        length: size.width,
        breadth: size.height,
        guide: v,
    };
    let vertical = Axis {
        frame,
        vertical: true,
        length: size.height,
        breadth: size.width,
        guide: u,
    };
    let left = horizontal.scan(x, -1);
    let right = horizontal.scan(x, 1);
    let top = vertical.scan(y, -1);
    let bottom = vertical.scan(y, 1);

    // Pair sides by their interior fill. Intervening strokes, dividers and
    // unrelated neighboring controls need not occur at the same ray depth.
    let (mut rightmost, mut topmost, mut bottommost) = (x + 1, y, y + 1);
    for l in left.iter() {
        let x0 = l.position();
        for r in right.iter() {
            let x1 = r.position();
            if x1 < rightmost || x1 - x0 < 20 || difference(l.fill, r.fill) >= CONTRAST {
                continue;
            }
            let matches = |edge: Edge| {
                difference(l.fill, edge.fill) < CONTRAST
                    && horizontal.ends_at(l, r, edge)
                    && vertical.spans(edge, x0, x1)
            };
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
            if y1 - y0 < 16
                || !vertical.ends_at(t, b, l)
                || !vertical.ends_at(t, b, r)
                || !horizontal.spans(l, y0, y1)
                || !horizontal.spans(r, y0, y1)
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
