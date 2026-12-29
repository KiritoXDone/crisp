//! OCR can supply a box per word or a box per line. Keep the original
//! indices even when sorting and combining words.
#![forbid(unsafe_code)]

use crate::{OcrSpan, table::sort_reading_order};
use std::borrow::Borrow;

#[derive(Clone, Copy)]
pub(crate) struct Bounds {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Bounds {
    /// Accept only normalized boxes. Remove sub-pixel rounding overshoot
    /// before passing the result to consumers that require an exact unit box.
    pub fn normalized(x: f64, y: f64, w: f64, h: f64) -> Option<Self> {
        if ![x, y, w, h].into_iter().all(|v| (0.0..=1.0).contains(&v))
            || x + w > 1.0 + 1e-6
            || y + h > 1.0 + 1e-6
        {
            return None;
        }
        let w = w.min(1.0 - x);
        let h = h.min(1.0 - y);
        (w > 0.0 && h > 0.0).then_some(Self { x, y, w, h })
    }

    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self {
            x,
            y,
            w: (self.x + self.w).max(other.x + other.w) - x,
            h: (self.y + self.h).max(other.y + other.h) - y,
        }
    }
}

pub(crate) struct Line {
    pub text: String,
    pub bounds: Bounds,
    pub indices: Vec<usize>,
}

struct Indexed<'a>(usize, &'a OcrSpan);

impl Borrow<OcrSpan> for Indexed<'_> {
    fn borrow(&self) -> &OcrSpan {
        self.1
    }
}

pub(crate) fn lines(spans: &[OcrSpan]) -> Vec<Line> {
    let mut indexed: Vec<_> = spans
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_usable())
        .map(|(i, s)| Indexed(i, s))
        .collect();
    let mut lines: Vec<Line> = Vec::new();
    for row in sort_reading_order(&mut indexed) {
        let row_start = lines.len();
        for &Indexed(index, span) in &indexed[row] {
            let bounds = Bounds {
                x: span.x,
                y: span.y,
                w: span.w,
                h: span.h,
            };
            if let Some(last) = lines[row_start..].last_mut() {
                let gap = span.x - (last.bounds.x + last.bounds.w);
                // A small overlap can be OCR jitter. A large gap is a gutter.
                if (-0.2 * span.w.min(last.bounds.w)..=0.8 * span.h.min(last.bounds.h))
                    .contains(&gap)
                {
                    last.text.push(' ');
                    last.text.push_str(&span.text);
                    last.indices.push(index);
                    last.bounds = last.bounds.union(bounds);
                    continue;
                }
            }
            lines.push(Line {
                text: span.text.clone(),
                bounds,
                indices: vec![index],
            });
        }
    }
    lines
}
