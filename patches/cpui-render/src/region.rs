//! Bounded, disjoint physical damage. Split intersections before coalescing full edges.
//! Only an exhausted region may introduce overdraw.

use crate::draw::canvas::IRect;

/// Most rectangles a region holds.
pub(crate) const MAX: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Region {
    rects: [IRect; MAX],
    count: usize,
}

impl Region {
    pub(crate) const EMPTY: Region = Region {
        rects: [IRect {
            x0: 0,
            y0: 0,
            x1: 0,
            y1: 0,
        }; MAX],
        count: 0,
    };

    pub(crate) fn add(&mut self, rect: IRect) {
        if rect.is_empty() {
            return;
        }
        // Subtract covered pixels. Recheck each remainder against the live region,
        // since an earlier piece may have forced a conservative compaction.
        for i in 0..self.count {
            let existing = self.rects[i];
            let cut = rect.intersect(existing);
            if cut.is_empty() {
                continue;
            }
            if cut == rect {
                return;
            }
            if cut == existing {
                self.remove(i);
                self.add(rect);
                return;
            }
            self.add(IRect { y1: cut.y0, ..rect });
            self.add(IRect { y0: cut.y1, ..rect });
            let band = IRect { y0: cut.y0, y1: cut.y1, ..rect };
            self.add(IRect { x1: cut.x0, ..band });
            self.add(IRect { x0: cut.x1, ..band });
            return;
        }
        let mut merged = rect;
        while let Some(i) = (0..self.count).find(|&i| joins(self.rects[i], merged)) {
            merged = self.rects[i].union(merged);
            self.remove(i);
        }
        if self.count == MAX {
            // Price the *entire* bounding box expansion, including any third
            // rectangle it would swallow. A cheap pair at a corner can otherwise
            // pull both long edges into one screen-sized rectangle.
            let mut best = (i64::MAX, 0u32, rect);
            let mut pieces = [merged; MAX + 1];
            pieces[..MAX].copy_from_slice(&self.rects);
            for i in 0..MAX {
                for j in i + 1..=MAX {
                    let mut bounds = pieces[i].union(pieces[j]);
                    let mut mask = (1 << i) | (1 << j);
                    let mut covered = area(pieces[i]) + area(pieces[j]);
                    loop {
                        let before = bounds;
                        for (k, &piece) in pieces.iter().enumerate() {
                            if mask & (1 << k) == 0 && !bounds.intersect(piece).is_empty() {
                                bounds = bounds.union(piece);
                                mask |= 1 << k;
                                covered += area(piece);
                            }
                        }
                        if bounds == before { break; }
                    }
                    let cost = area(bounds) - covered;
                    if cost < best.0 {
                        best = (cost, mask, bounds);
                    }
                }
            }
            let (_, mask, bounds) = best;
            self.count = 0;
            for (k, piece) in pieces.into_iter().enumerate() {
                if mask & (1 << k) == 0 {
                    self.rects[self.count] = piece;
                    self.count += 1;
                }
            }
            merged = bounds;
        }
        self.rects[self.count] = merged;
        self.count += 1;
    }

    pub(crate) fn merge(&mut self, other: &Region) {
        for &r in other.iter() {
            self.add(r);
        }
    }

    /// Disjoint rectangles.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &IRect> {
        self.rects[..self.count].iter()
    }

    /// Total area in pixels.
    pub(crate) fn area(&self) -> i64 {
        self.iter().map(|&r| area(r)).sum()
    }

    fn remove(&mut self, i: usize) {
        self.rects.copy_within(i + 1..self.count, i);
        self.count -= 1;
    }
}

fn area(r: IRect) -> i64 {
    r.pixels() as i64
}

/// Whether `a` and `b` abut along a full edge so their union is a rectangle.
fn joins(a: IRect, b: IRect) -> bool {
    (a.x0 == b.x0 && a.x1 == b.x1 && (a.y0 == b.y1 || a.y1 == b.y0))
        || (a.y0 == b.y0 && a.y1 == b.y1 && (a.x0 == b.x1 || a.x1 == b.x0))
}

#[cfg(test)]
mod tests;
