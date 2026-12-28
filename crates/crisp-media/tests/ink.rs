#![forbid(unsafe_code)]

use crisp_core::PointI32;
use crisp_media::{InkStroke, InkTool, LiveInkCanvas, Persistence};

const STRIDE: usize = 64 * 4 + 3;
const WHITE: [u8; 4] = [255; 4];
const BLUE: [u8; 4] = [255, 0, 0, 255];

fn p(x: i32, y: i32) -> PointI32 {
    PointI32 { x, y }
}

fn stroke(tool: InkTool) -> InkStroke {
    InkStroke {
        tool,
        timestamp_ms: 100,
        persistence: Persistence::default(),
        color_bgra: BLUE,
        width: 4,
    }
}

fn render(canvas: &LiveInkCanvas, now: u64) -> Vec<u8> {
    let mut frame = vec![255; 64 * STRIDE];
    canvas
        .composite_onto(now, &mut frame, 64, 64, STRIDE as u32)
        .unwrap();
    for row in frame.as_chunks::<STRIDE>().0 {
        assert_eq!(&row[256..], &[255; 3]);
    }
    frame
}

fn at(frame: &[u8], x: usize, y: usize) -> [u8; 4] {
    let offset = y * STRIDE + x * 4;
    frame[offset..offset + 4].try_into().unwrap()
}

#[test]
fn each_tool_draws_its_own_geometry_and_retires() {
    use InkTool::*;
    let a = p(10, 10);
    let b = p(50, 50);
    let center = p(30, 30);
    let tools = [
        (Pen(vec![a, p(30, 10), b]), (10, 10), (30, 30)),
        (Highlighter(vec![a, b]), (30, 30), (10, 50)),
        (Arrow(p(10, 30), p(50, 30)), (37, 22), (30, 10)),
        (Rect(b, a), (10, 10), (30, 30)),
        (Ellipse(a, b), (30, 10), (10, 10)),
        (Line(a, b), (30, 30), (10, 50)),
        (Spotlight { center, radius: 10 }, (1, 1), (30, 30)),
        (ClickRipple { center, radius: 10 }, (40, 30), (50, 30)),
    ];
    for (tool, (x, y), (u, v)) in tools {
        let mut canvas = LiveInkCanvas::new();
        canvas.push(stroke(tool.clone())).unwrap();
        let frame = render(&canvas, 100);
        assert_ne!(at(&frame, x, y), WHITE, "{tool:?}");
        assert_eq!(at(&frame, u, v), WHITE, "{tool:?}");
        if matches!(tool, Highlighter(_)) {
            assert_eq!(at(&frame, x, y), [255, 159, 159, 255]);
        }
        if matches!(tool, ClickRipple { .. }) {
            assert_ne!(at(&frame, 30, 30), WHITE);
            assert_ne!(at(&render(&canvas, 600), 50, 30), WHITE);
        }
        assert!(render(&canvas, 2700).iter().all(|&v| v == 255));
        assert!(canvas.is_empty());
    }
}

#[test]
fn exact_default_fade_and_persistent_lifetime() {
    assert_eq!(
        Persistence::default(),
        Persistence::Fade { duration_ms: 2600 }
    );
    let mut canvas = LiveInkCanvas::new();
    let dot = stroke(InkTool::Pen(vec![p(3, 3)]));
    canvas.push(dot).unwrap();
    canvas
        .push(InkStroke {
            persistence: Persistence::Persistent,
            ..stroke(InkTool::Line(p(-100, 32), p(100, 32)))
        })
        .unwrap();
    assert_eq!(at(&render(&canvas, 99), 3, 3), WHITE);
    assert_eq!(at(&render(&canvas, 100), 3, 3), BLUE);
    assert_eq!(at(&render(&canvas, 1400), 3, 3), [255, 127, 127, 255]);
    render(&canvas, 2699);
    assert_eq!(canvas.len(), 2);
    assert_eq!(at(&render(&canvas, 2700), 3, 3), WHITE);
    assert_eq!(at(&render(&canvas, u64::MAX), 32, 32), BLUE);
    assert_eq!(canvas.len(), 1);
}

#[test]
fn malformed_input_does_not_prune_and_alpha_is_straight() {
    let mut canvas = LiveInkCanvas::new();
    assert!(canvas.push(stroke(InkTool::Pen(vec![]))).is_err());
    assert!(
        canvas
            .push(stroke(InkTool::Spotlight {
                center: p(0, 0),
                radius: 0
            }))
            .is_err()
    );
    canvas
        .push(InkStroke {
            persistence: Persistence::Fade { duration_ms: 20 },
            ..stroke(InkTool::Pen(vec![p(0, 0)]))
        })
        .unwrap();
    let mut buf = [0; 4];
    assert!(canvas.composite_onto(1000, &mut buf, 2, 1, 8).is_err());
    assert_eq!(canvas.len(), 1);
    canvas.composite_onto(110, &mut buf, 1, 1, 4).unwrap();
    assert_eq!(buf, [255, 0, 0, 128]);
    canvas.composite_onto(120, &mut buf, 1, 1, 4).unwrap();
    assert!(canvas.is_empty());
}
