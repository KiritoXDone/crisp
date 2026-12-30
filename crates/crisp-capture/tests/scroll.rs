#![forbid(unsafe_code)]

use crisp_capture::{AlignmentError, BgraFrame, Chrome, ScrollStitcher, StitchError, StitchUpdate};
use crisp_core::SizeU32;
use std::io::{self, Cursor};

const VIEW: SizeU32 = SizeU32 {
    width: 89,
    height: 108,
};
const FIXED: Chrome = Chrome {
    top: 7,
    bottom: 5,
    left: 3,
    right: 6,
};
const WIDTH: u32 = VIEW.width - FIXED.left - FIXED.right;
const BODY: u32 = VIEW.height - FIXED.top - FIXED.bottom;
const STRIDE: usize = VIEW.width as usize * 4 + 7;

fn content(x: u32, y: u32) -> [u8; 4] {
    let v = (x * 17 + y * 61) as u8;
    [v, (y >> 8) as u8, (x ^ y) as u8, 255 - v / 2]
}

fn expected(x: u32, y: u32, start: u32, end: u32) -> [u8; 4] {
    let footer = FIXED.top + BODY + end - start;
    if y < FIXED.top {
        [0, x as u8, y as u8, 255]
    } else if y >= footer {
        [255, x as u8, (y - footer) as u8, 255]
    } else {
        content(x, start + y - FIXED.top)
    }
}

fn viewport(offset: u32) -> Vec<u8> {
    let mut pixels = vec![0xaa; VIEW.height as usize * STRIDE];
    for y in 0..VIEW.height {
        for x in 0..VIEW.width {
            let pixel = if x < FIXED.left {
                [81, 0, 0, 255]
            } else if x >= VIEW.width - FIXED.right {
                [0, 100, if (20..40).contains(&y) { 55 } else { 244 }, 255]
            } else {
                expected(x - FIXED.left, y, offset, offset)
            };
            let pos = y as usize * STRIDE + x as usize * 4;
            pixels[pos..pos + 4].copy_from_slice(&pixel);
        }
    }
    pixels
}

fn frame(pixels: &[u8]) -> BgraFrame<'_> {
    BgraFrame::new(VIEW, STRIDE, pixels).unwrap()
}

fn verify(s: &mut ScrollStitcher, start: u32, end: u32) {
    let height = VIEW.height + end - start;
    assert_eq!(s.chrome(), Some(FIXED));
    assert_eq!(
        s.size(),
        SizeU32 {
            width: WIDTH,
            height
        }
    );
    let mut row = vec![0; WIDTH as usize * 4];
    let mut png = Vec::new();
    s.write_png(&mut png).unwrap();
    let mut decoded = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
    assert_eq!(decoded.info().size(), (WIDTH, height));
    assert_eq!(decoded.info().color_type, png::ColorType::Rgba);
    for y in 0..height {
        s.read_row(y, &mut row).unwrap();
        let decoded = decoded.next_row().unwrap().unwrap();
        for x in 0..WIDTH {
            let [b, g, r, a] = expected(x, y, start, end);
            assert_eq!(row.as_chunks::<4>().0[x as usize], [b, g, r, a], "row {y}");
            assert_eq!(
                decoded.data().as_chunks::<4>().0[x as usize],
                [r, g, b, a],
                "PNG row {y}"
            );
        }
    }
    assert!(decoded.next_row().unwrap().is_none());
    decoded.finish().unwrap();
    assert!(matches!(
        s.read_row(height, &mut row),
        Err(StitchError::InvalidRow)
    ));
    assert!(matches!(
        s.read_row(0, &mut row[1..]),
        Err(StitchError::InvalidRow)
    ));
}

fn sequence(offsets: &[u32]) {
    let mut current = offsets[0];
    let (mut start, mut end) = (current, current);
    let mut s = ScrollStitcher::new(frame(&viewport(current))).unwrap();
    for &next in &offsets[1..] {
        let update = s.push(frame(&viewport(next))).unwrap();
        let StitchUpdate::Moved {
            alignment,
            added_rows,
        } = update
        else {
            panic!("expected motion")
        };
        assert_eq!(alignment.displacement, next as i32 - current as i32);
        assert_eq!(alignment.overlap, BODY - next.abs_diff(current));
        assert_eq!(alignment.verified_patches, 4);
        assert_eq!(
            added_rows,
            start.saturating_sub(next) + next.saturating_sub(end)
        );
        start = start.min(next);
        end = end.max(next);
        current = next;
        assert_eq!(
            s.push(frame(&viewport(next))).unwrap(),
            StitchUpdate::Duplicate
        );
    }
    verify(&mut s, start, end);
}

#[test]
fn downward_exact_pixels_sticky_bands_scrollbar_and_padding() {
    sequence(&[0, 1, 38, 66, 129, 205, 257, 267, 300]);
}

#[test]
fn upward_strips_preserve_intra_strip_row_order() {
    sequence(&[311, 280, 213, 140, 110, 50, 49, 29, 0]);
}

#[test]
fn reversals_extend_only_beyond_the_canvas() {
    sequence(&[100, 143, 126, 83, 77, 118, 163, 89, 36, 89, 150, 185]);
}

#[test]
fn stationary_padding_changes_and_failed_alignment_leave_state_intact() {
    let mut initial = viewport(0);
    let mut s = ScrollStitcher::new(frame(&initial)).unwrap();
    initial[STRIDE - 1] ^= 255;
    assert_eq!(s.push(frame(&initial)).unwrap(), StitchUpdate::Duplicate);
    assert_eq!(s.chrome(), None);
    assert_eq!(s.size(), VIEW);
    let mut row = vec![0; VIEW.width as usize * 4];
    s.read_row(1, &mut row).unwrap();
    assert_eq!(row, &initial[STRIDE..STRIDE + row.len()]);
    for offset in [77, 96, 500] {
        assert!(matches!(
            s.push(frame(&viewport(offset))),
            Err(StitchError::Alignment(AlignmentError::NoOverlap { .. }))
        ));
    }
    assert_eq!(s.chrome(), None);
    s.push(frame(&viewport(35))).unwrap();

    // Corrupt a non-thumbnail column within a matching overlap.
    let mut corrupt = viewport(64);
    corrupt[25 * STRIDE + 4 * 13] ^= 1;
    assert!(matches!(
        s.push(frame(&corrupt)),
        Err(StitchError::Alignment(AlignmentError::NoOverlap { .. }))
    ));
    // Scroll back and change a row previously seen only in the first viewport.
    let mut changed = viewport(15);
    changed[(FIXED.top as usize + 1) * STRIDE + 40] ^= 1;
    assert!(matches!(
        s.push(frame(&changed)),
        Err(StitchError::Alignment(AlignmentError::RevisitMismatch))
    ));
    let mut chrome = viewport(68);
    chrome[15] ^= 1;
    assert!(matches!(
        s.push(frame(&chrome)),
        Err(StitchError::Alignment(AlignmentError::ChromeChanged))
    ));
    verify(&mut s, 0, 35);
    s.push(frame(&viewport(68))).unwrap();
    verify(&mut s, 0, 68);
}

fn pattern(start: usize, color: impl Fn(usize) -> u8) -> Vec<u8> {
    let mut pixels = vec![0; STRIDE * VIEW.height as usize];
    for (y, row) in pixels.chunks_mut(STRIDE).enumerate() {
        for pixel in row.as_chunks_mut::<4>().0 {
            *pixel = [color(y + start), 42, 171, 255];
        }
    }
    pixels
}

#[test]
fn coincident_whitespace_at_body_edges_does_not_lock_in_a_false_header() {
    // At the first shift both outer body rows happen to be blank. They
    // change on the next scroll and must remain part of the moving content.
    let color = |y: usize| match y {
        0 | 19 | 107 | 126 => 255,
        _ => (y * 41) as u8,
    };
    for offsets in [[0, 19, 50], [19, 0, 50]] {
        let mut s = ScrollStitcher::new(frame(&pattern(offsets[0], color))).unwrap();
        for offset in &offsets[1..] {
            s.push(frame(&pattern(*offset, color))).unwrap();
            assert_eq!(s.chrome(), Some(Chrome::default()));
        }
        assert_eq!(s.size().height, VIEW.height + 50);
        let mut row = vec![0; VIEW.width as usize * 4];
        for y in 0..s.size().height {
            s.read_row(y, &mut row).unwrap();
            assert!(
                row.as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| p[0] == color(y as usize))
            );
        }
    }
}

#[test]
fn reject_blank_low_contrast_single_patch_and_periodic_matches() {
    let check = |f: fn(usize) -> u8| {
        let mut s = ScrollStitcher::new(frame(&pattern(0, f))).unwrap();
        let result = s.push(frame(&pattern(19, f)));
        assert_eq!(s.size(), VIEW);
        assert_eq!(s.chrome(), None);
        result
    };
    assert!(matches!(
        check(|y| (y % 7) as u8),
        Err(StitchError::Alignment(
            AlignmentError::InsufficientDetail { .. }
        ))
    ));
    assert!(matches!(
        check(|y| if (48..57).contains(&y) { 241 } else { 0 }),
        Err(StitchError::Alignment(_))
    ));
    assert!(matches!(
        check(|y| ((y % 8) * 30) as u8),
        Err(StitchError::Alignment(AlignmentError::Ambiguous { .. }))
    ));
    let mut s = ScrollStitcher::new(frame(&pattern(0, |_| 0))).unwrap();
    assert_eq!(
        s.push(frame(&pattern(0, |_| 0))).unwrap(),
        StitchUpdate::Duplicate
    );
    assert!(matches!(
        s.push(frame(&pattern(0, |_| 255))),
        Err(StitchError::Alignment(_))
    ));
}

#[test]
fn checked_layout_and_changed_viewport() {
    let size = SizeU32 {
        width: 2,
        height: 2,
    };
    assert!(BgraFrame::new(size, 7, &[0; 16]).is_none());
    assert!(BgraFrame::new(size, 9, &[0; 16]).is_none());
    assert!(BgraFrame::new(size, usize::MAX, &[0; 16]).is_none());
    assert!(BgraFrame::new(SizeU32::default(), 0, &[]).is_none());
    let wide = SizeU32 {
        width: 16385,
        height: 1,
    };
    let bytes = vec![0; 16385 * 4];
    assert!(matches!(
        ScrollStitcher::new(BgraFrame::new(wide, bytes.len(), &bytes).unwrap()),
        Err(StitchError::ViewportTooLarge)
    ));
    let mut s = ScrollStitcher::new(frame(&viewport(20))).unwrap();
    let other = BgraFrame::new(size, 9, &[0; 17]).unwrap();
    assert!(matches!(s.push(other), Err(StitchError::SizeChanged)));
}

#[test]
fn png_write_failure_does_not_consume_the_canvas() {
    struct Full;
    impl io::Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("full"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut s = ScrollStitcher::new(frame(&viewport(0))).unwrap();
    s.push(frame(&viewport(10))).unwrap();
    assert!(s.write_png(Full).is_err());
    verify(&mut s, 0, 10);
}

#[test]
fn moving_scrollbar_thumbs_are_excluded_on_both_edges_and_revisits() {
    let render = |offset, thumb: u32| {
        let mut pixels = viewport(offset);
        for y in 0..VIEW.height {
            for x in (0..FIXED.left).chain(VIEW.width - FIXED.right..VIEW.width) {
                // Include a stationary inset on the right. The track spans
                // the sticky header and footer as well as the scrolling body.
                let active = x != VIEW.width - 1
                    && x != VIEW.width - FIXED.right
                    && (thumb..thumb + 18).contains(&y);
                let pos = y as usize * STRIDE + x as usize * 4;
                pixels[pos..pos + 4].copy_from_slice(&[if active { 40 } else { 220 }, 0, 0, 255]);
            }
        }
        pixels
    };
    let mut stitch = ScrollStitcher::new(frame(&render(0, 0))).unwrap();
    for (offset, thumb, shift) in [(35, 9, 35), (92, 90, 57), (53, 51, -39), (0, 0, -53)] {
        let StitchUpdate::Moved { alignment, .. } =
            stitch.push(frame(&render(offset, thumb))).unwrap()
        else {
            panic!("expected motion")
        };
        assert_eq!(alignment.displacement, shift);
        assert_eq!(stitch.chrome(), Some(FIXED));
    }
    assert_eq!(
        stitch.push(frame(&render(0, 1))).unwrap(),
        StitchUpdate::Duplicate
    );
    verify(&mut stitch, 0, 92);

    // Both thumbs can sit wholly outside the first overlap. Matching
    // track backgrounds alone must not keep those columns in the output.
    let mut jump = ScrollStitcher::new(frame(&render(0, 8))).unwrap();
    jump.push(frame(&render(58, 84))).unwrap();
    verify(&mut jump, 0, 58);
}

#[test]
fn edge_graphic_moving_with_the_document_is_retained() {
    let render = |offset| {
        let mut pixels = viewport(offset);
        for y in FIXED.top..VIEW.height - FIXED.bottom {
            let pos = y as usize * STRIDE + FIXED.left as usize * 4;
            pixels[pos..pos + 8].fill(if (45..58).contains(&(offset + y)) {
                30
            } else {
                240
            });
        }
        pixels
    };
    let mut stitch = ScrollStitcher::new(frame(&render(0))).unwrap();
    stitch.push(frame(&render(23))).unwrap();
    assert_eq!(stitch.chrome(), Some(FIXED));
    let mut row = vec![0; WIDTH as usize * 4];
    stitch.read_row(45, &mut row).unwrap();
    assert_eq!(&row[..8], &[30; 8]);
}

#[test]
fn one_third_scroll_keeps_text_margins_and_a_later_wide_line() {
    let page = |start: u32| {
        let mut pixels = viewport(start);
        for y in 0..VIEW.height {
            for x in 0..VIEW.width {
                let document_y = y + start;
                let white =
                    document_y % 5 < 2 || (document_y < VIEW.height + 40 && !(6..74).contains(&x));
                let rgba = if white {
                    [248, 248, 248, 255]
                } else {
                    content(x, document_y)
                };
                let pos = y as usize * STRIDE + x as usize * 4;
                pixels[pos..pos + 4].copy_from_slice(&rgba);
            }
        }
        pixels
    };
    let mut stitch = ScrollStitcher::new(frame(&page(0))).unwrap();
    let mut row = vec![0; VIEW.width as usize * 4];
    let mut furthest = 0;
    for offset in [VIEW.height / 3, VIEW.height / 3, 53, 22] {
        furthest = furthest.max(offset);
        let pixels = page(offset);
        stitch.push(frame(&pixels)).unwrap();
        assert_eq!(stitch.chrome(), Some(Chrome::default()));
        assert_eq!(
            stitch.size(),
            SizeU32 {
                width: VIEW.width,
                height: VIEW.height + furthest
            }
        );
        for y in 0..VIEW.height {
            stitch.read_row(y + offset, &mut row).unwrap();
            let pos = y as usize * STRIDE;
            assert_eq!(&row, &pixels[pos..pos + row.len()]);
        }
    }
}
