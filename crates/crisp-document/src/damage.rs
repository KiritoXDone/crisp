use crisp_core::{PointI32, RectI32, SizeU32};

pub(crate) fn rect(x: i32, y: i32, width: u32, height: u32) -> RectI32 {
    RectI32 {
        origin: PointI32 { x, y },
        size: SizeU32 { width, height },
    }
}

/// Exact XOR of two selections. Invalid/empty inputs represent no selection.
/// Only top and bottom own the corners. The side strips span the middle band.
pub fn selection_damage(old: RectI32, new: RectI32) -> Vec<RectI32> {
    let mut damage = Vec::with_capacity(8);
    for (outer, cut) in [(old, new), (new, old)] {
        subtract(outer, cut, |r| damage.push(r));
    }
    damage
}

pub(crate) fn subtract(outer: RectI32, cut: RectI32, mut emit: impl FnMut(RectI32)) {
    let Some(end) = outer.end() else { return };
    if outer.size.is_empty() {
        return;
    }
    let Some(common) = outer.intersection(cut) else {
        emit(outer);
        return;
    };
    let a = outer.origin;
    let b = common.origin;
    let c = common.end().unwrap();
    for strip in [
        rect(a.x, a.y, outer.size.width, a.y.abs_diff(b.y)),
        rect(a.x, c.y, outer.size.width, end.y.abs_diff(c.y)),
        rect(a.x, b.y, a.x.abs_diff(b.x), common.size.height),
        rect(c.x, b.y, end.x.abs_diff(c.x), common.size.height),
    ] {
        if !strip.size.is_empty() {
            emit(strip);
        }
    }
}

pub(crate) fn expanded(area: RectI32, padding: u32, clip: RectI32) -> Option<RectI32> {
    let end = area.end()?;
    let x = area.origin.x.saturating_sub_unsigned(padding);
    let y = area.origin.y.saturating_sub_unsigned(padding);
    let right = end.x.saturating_add_unsigned(padding);
    let bottom = end.y.saturating_add_unsigned(padding);
    rect(x, y, right.abs_diff(x), bottom.abs_diff(y)).intersection(clip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xor_is_exact_and_pairwise_disjoint_for_all_small_rectangles() {
        let mut cases = Vec::new();
        for x in -1..=1 {
            for y in -1..=1 {
                for w in 0..=3 {
                    for h in 0..=3 {
                        cases.push(rect(x, y, w, h));
                    }
                }
            }
        }
        for &old in &cases {
            for &new in &cases {
                let strips = selection_damage(old, new);
                for (i, &strip) in strips.iter().enumerate() {
                    assert!(!strip.size.is_empty());
                    assert!(strips[..i].iter().all(|&s| !strip.overlaps(s)));
                }
                for x in -2..=4 {
                    for y in -2..=4 {
                        let p = PointI32 { x, y };
                        assert_eq!(
                            strips.iter().any(|r| r.contains(p)),
                            old.contains(p) ^ new.contains(p)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn diagonal_drag_and_extreme_signed_origins() {
        let damage = selection_damage(rect(0, 0, 5000, 2800), rect(4, 4, 5000, 2800));
        assert_eq!(damage.len(), 4);
        assert!(damage.iter().all(|r| r.size.width.min(r.size.height) == 4));
        let full = rect(i32::MIN, 0, u32::MAX, 1);
        assert_eq!(
            selection_damage(full, rect(-1, 0, 1, 1)),
            [
                rect(i32::MIN, 0, i32::MAX as u32, 1),
                rect(0, 0, i32::MAX as u32, 1)
            ]
        );
        assert_eq!(selection_damage(full, rect(i32::MAX, 0, 1, 1)), [full]);
    }
}
