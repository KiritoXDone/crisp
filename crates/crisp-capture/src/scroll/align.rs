use super::BgraFrame;
use crisp_core::SizeU32;

/// Fixed edge bands (including scrollbar tracks), in viewport pixels.
/// Sides are cropped from every row, including the retained header and footer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Chrome {
    pub top: u32,
    pub bottom: u32,
    pub left: u32,
    pub right: u32,
}

impl Chrome {
    pub(super) fn width(self, size: SizeU32) -> u32 {
        size.width - self.left - self.right
    }

    pub(super) fn row(self, frame: BgraFrame<'_>, y: u32) -> &[u8] {
        let row = frame.row(y);
        &row[self.left as usize * 4..row.len() - self.right as usize * 4]
    }

    // Scan only narrow edge strips. A moving thumb replaces track pixels
    // at one end and uncovers them at the other. A column with more than
    // two changed runs, or no such exchange, is document content.
    fn track_column(a: BgraFrame<'_>, b: BgraFrame<'_>, x: u32) -> bool {
        let mut first = None;
        let mut exchanged = false;
        let mut changing = false;
        let mut runs = 0;
        for y in 0..a.size().height {
            let pixel = |frame: BgraFrame<'_>| frame.row(y).as_chunks::<4>().0[x as usize];
            let pair = (pixel(a), pixel(b));
            if pair.0 == pair.1 {
                changing = false;
                continue;
            }
            if !changing {
                runs += 1;
                if runs > 2 {
                    return false;
                }
                changing = true;
            }
            let (old, new) = *first.get_or_insert(pair);
            if pair == (new, old) {
                exchanged = true;
            } else if pair != (old, new) {
                return false;
            }
        }
        first.is_none() || exchanged
    }

    fn tracks(a: BgraFrame<'_>, b: BgraFrame<'_>, fixed: Option<Self>) -> Self {
        let width = a.size().width;
        // Respect the committed crop on later frames. Never mask a change
        // to a retained column during alignment or revisit verification.
        let limit = (width / 5).min(48);
        Self {
            left: (0..fixed.map_or(limit, |c| c.left.min(limit)))
                .take_while(|&x| Self::track_column(a, b, x))
                .count() as u32,
            right: (0..fixed.map_or(limit, |c| c.right.min(limit)))
                .take_while(|&x| Self::track_column(a, b, width - 1 - x))
                .count() as u32,
            ..Self::default()
        }
    }

    // Find the bounding rectangle of changes outside any scrollbar tracks.
    // Identical content supplies no evidence of a crop.
    fn detect(a: BgraFrame<'_>, b: BgraFrame<'_>, edges: Self) -> Option<Self> {
        let SizeU32 { width, height } = a.size();
        let mut top = height;
        let mut bottom = height;
        let mut left = width;
        let mut right = width;
        for y in 0..height {
            let (old, new) = (edges.row(a, y), edges.row(b, y));
            if old == new {
                continue;
            }
            top = top.min(y);
            bottom = height - y - 1;
            let (old, new) = (old.as_chunks::<4>().0, new.as_chunks::<4>().0);
            let columns = old.iter().zip(new);
            left = columns
                .clone()
                .take(left as usize)
                .take_while(|(a, b)| a == b)
                .count() as u32;
            right = columns
                .rev()
                .take(right as usize)
                .take_while(|(a, b)| a == b)
                .count() as u32;
        }
        (top < height).then_some(Self {
            top,
            bottom,
            left: left + edges.left,
            right: right + edges.right,
        })
    }

    fn contains_changes(self, observed: Self) -> bool {
        self.top <= observed.top
            && self.bottom <= observed.bottom
            && self.left <= observed.left
            && self.right <= observed.right
    }

    // An edge graphic can resemble a thumb. Restore it only if it has
    // detail within the overlap and follows the verified body displacement.
    // A uniform stretch of track between two thumb positions proves neither.
    fn refine_sides(&mut self, from: BgraFrame<'_>, to: BgraFrame<'_>, shift: u32) {
        let SizeU32 { width, height } = from.size();
        let follows = |x: u32| {
            let pixel = |frame: BgraFrame<'_>, y| frame.row(y).as_chunks::<4>().0[x as usize];
            let first = pixel(to, self.top);
            let mut detail = false;
            let mut moved = false;
            for y in self.top..height - self.bottom - shift {
                let current = pixel(to, y);
                if current != pixel(from, y + shift) {
                    return false;
                }
                detail |= current != first;
                moved |= current != pixel(from, y);
            }
            detail && moved
        };
        while self.left > 0 && follows(self.left - 1) {
            self.left -= 1;
        }
        while self.right > 0 && follows(width - self.right) {
            self.right -= 1;
        }

        // The first two views of a text document can have wide blank margins.
        // Keep the page background up to a contrasting gutter or scrollbar:
        // a longer line can occupy any of these columns on the next scroll.
        let body = self.top..height - self.bottom;
        let margin = |inside: u32, outside: u32, count: u32| {
            let pixel = |frame: BgraFrame<'_>, x, y| frame.row(y).as_chunks::<4>().0[x as usize];
            let background = pixel(from, outside, body.start);
            let needed = body.len().div_ceil(4);
            if body
                .clone()
                .filter(|&y| pixel(from, inside, y) == background)
                .take(needed)
                .count()
                < needed
            {
                return 0;
            }
            (0..count)
                .take_while(|&i| {
                    let x = if outside < inside {
                        outside - i
                    } else {
                        outside + i
                    };
                    body.clone()
                        .all(|y| pixel(from, x, y) == background && pixel(to, x, y) == background)
                })
                .count() as u32
        };
        if self.left > 0 {
            self.left -= margin(self.left, self.left - 1, self.left);
        }
        if self.right > 0 {
            self.right -= margin(width - self.right - 1, width - self.right, self.right);
        }
    }

    // The first pair can show identical lines of whitespace on either side of
    // the body. Recover them if they also match at the verified displacement.
    fn refine_rows(&mut self, from: BgraFrame<'_>, to: BgraFrame<'_>, shift: u32) {
        while self.top > 0 && self.row(from, self.top - 1 + shift) == self.row(to, self.top - 1) {
            self.top -= 1;
        }
        while self.bottom > 0 {
            let y = from.size().height - self.bottom;
            if self.row(from, y) != self.row(to, y - shift) {
                break;
            }
            self.bottom -= 1;
        }
    }
}

/// Positive displacement means the viewport moved down. All accepted overlaps
/// match exactly. Confidence counts independent, high-contrast bands out of four.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Alignment {
    pub displacement: i32,
    pub overlap: u32,
    pub verified_patches: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AlignmentError {
    #[error("fixed chrome changed during capture")]
    ChromeChanged,
    #[error("no matching overlap of at least {minimum} rows")]
    NoOverlap { minimum: u32 },
    #[error("only {patches} of four overlap patches have sufficient vertical detail")]
    InsufficientDetail { patches: u8 },
    #[error("multiple displacements pass verification ({first}, {second})")]
    Ambiguous { first: i32, second: i32 },
    #[error("content differs from previously committed rows")]
    RevisitMismatch,
}

type Sketch = [[u8; 4]; 16];

fn downsample(frame: BgraFrame<'_>, crop: Chrome) -> Vec<Sketch> {
    (crop.top..frame.size().height - crop.bottom)
        .map(|y| {
            let pixels = crop.row(frame, y).as_chunks::<4>().0;
            std::array::from_fn(|i| pixels[(2 * i + 1) * pixels.len() / 32])
        })
        .collect()
}

// Search eight-row displacement buckets on 16-column thumbnails. Compare eight
// anchor rows against a band, not a single decimated row: odd/sub-step shifts
// must survive even on uncorrelated, single-pixel detail.
fn plausible(old: &[Sketch], new: &[Sketch], lo: usize, hi: usize) -> bool {
    let common = old.len() - hi;
    (0..8).all(|i| {
        let y = i * (common - 1) / 7;
        old[y + lo..=y + hi].contains(&new[y])
    })
}

// Horizontal texture alone (e.g. vertical rules) does not constrain a vertical
// displacement. Require RGB contrast at several columns within each patch.
fn detailed(frame: BgraFrame<'_>, crop: Chrome, start: u32, end: u32) -> bool {
    let first = crop.row(frame, start).as_chunks::<4>().0;
    let needed = first.len().min(4);
    (start + 1..end).any(|y| {
        let other = crop.row(frame, y).as_chunks::<4>().0;
        first
            .iter()
            .zip(other)
            .filter(|(a, b)| (0..3).any(|c| a[c].abs_diff(b[c]) >= 8))
            .take(needed)
            .count()
            == needed
    })
}

pub(super) fn align(
    previous: BgraFrame<'_>,
    current: BgraFrame<'_>,
    fixed: Option<Chrome>,
) -> Result<Option<(Chrome, Alignment)>, AlignmentError> {
    let tracks = Chrome::tracks(previous, current, fixed);
    let Some(observed) = Chrome::detect(previous, current, tracks) else {
        return Ok(None);
    };
    let crop = fixed.unwrap_or(observed);
    if !crop.contains_changes(observed) {
        return Err(AlignmentError::ChromeChanged);
    }
    let height = previous.size().height - crop.top - crop.bottom;
    let minimum = 16.max(height.div_ceil(5));
    let mut failure = AlignmentError::NoOverlap { minimum };
    let mut found: Option<Alignment> = None;
    if height <= minimum {
        return Err(failure);
    }
    let a = downsample(previous, crop);
    let b = downsample(current, crop);
    let max_shift = (height - minimum) as usize;
    for (old, new, from, to, sign) in [
        (&a, &b, previous, current, 1),
        (&b, &a, current, previous, -1),
    ] {
        for lo in (1..=max_shift).step_by(8) {
            let hi = (lo + 7).min(max_shift);
            if !plausible(old, new, lo, hi) {
                continue;
            }
            for shift in lo..=hi {
                if old[shift..] != new[..new.len() - shift] {
                    continue;
                }
                let overlap = height - shift as u32;
                let patches = (0..4)
                    .filter(|&i| {
                        detailed(
                            to,
                            crop,
                            crop.top + i * overlap / 4,
                            crop.top + (i + 1) * overlap / 4,
                        )
                    })
                    .count() as u8;
                if patches < 3 {
                    failure = AlignmentError::InsufficientDetail { patches };
                    continue;
                }
                if !(crop.top..crop.top + overlap)
                    .all(|y| crop.row(from, y + shift as u32) == crop.row(to, y))
                {
                    continue;
                }
                let displacement = sign * shift as i32;
                if let Some(other) = found {
                    return Err(AlignmentError::Ambiguous {
                        first: other.displacement,
                        second: displacement,
                    });
                }
                found = Some(Alignment {
                    displacement,
                    overlap,
                    verified_patches: patches,
                });
            }
        }
    }
    let mut alignment = found.ok_or(failure)?;
    let mut crop = crop;
    if fixed.is_none() {
        let (from, to) = if alignment.displacement > 0 {
            (previous, current)
        } else {
            (current, previous)
        };
        let shift = alignment.displacement.unsigned_abs();
        crop.refine_rows(from, to, shift);
        crop.refine_sides(from, to, shift);
        alignment.overlap = previous.size().height - crop.top - crop.bottom - shift;
    }
    Ok(Some((crop, alignment)))
}
