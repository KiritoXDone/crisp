#![forbid(unsafe_code)]
use cpui::{Context, Offscreen, Theme};
use crisp_core::{ColorSpaceRef, PixelFormat, PointI32, RectI32, SizeU32};
use crisp_document::{AnnotationDocument, Quality, Snapshot, render_frame};
use crisp_ipc::{Message, OcrHighlightDto, PinOpenDto, QrDto};
use crisp_ui::pin::PinWindowState;

fn codes() -> Vec<QrDto> {
    [
        ("URL", "https://example.test"),
        ("Wi-Fi", "WIFI:S:Guest;T:nopass;;"),
    ]
    .map(|(kind, raw)| QrDto {
        kind: kind.into(),
        summary: kind.into(),
        raw: raw.into(),
        x: 0.1,
        y: if kind == "URL" { 0.1 } else { 0.6 },
        w: 0.25,
        h: 0.25,
    })
    .into()
}

fn highlight() -> OcrHighlightDto {
    OcrHighlightDto {
        text: "截图文字".into(),
        x: 0.4,
        y: 0.3,
        w: 0.4,
        h: 0.1,
        confidence: 0.96,
    }
}

#[test]
fn frameless_pin_state_clamps_and_releases_once() {
    let mut pin = PinWindowState::new(
        PinOpenDto {
            pin_id: 52,
            title: "Color".into(),
            snapshot_desc: None,
            text_snippet: Some("#FF00AA".into()),
            qr_payloads: codes(),
        },
        None,
    )
    .unwrap();
    pin.set_zoom(10.);
    pin.set_opacity(-1.);
    assert_eq!((pin.zoom(), pin.opacity()), (4., 0.25));
    pin.set_zoom(0.01);
    pin.set_opacity(1.25);
    assert_eq!((pin.zoom(), pin.opacity()), (0.25, 1.));
    pin.set_click_through(true);
    let opts = pin.options();
    assert!(opts.always_on_top && opts.nonactivating && !opts.decorations && !opts.focused);
    assert!(opts.click_through && pin.click_through());
    pin.set_click_through(false);
    assert!(!pin.options().click_through);
    assert_eq!(pin.qr_pills(), codes());
    let mut ctx = Context::new(Theme::dark());
    let mut screen = Offscreen::new_transparent(480., 240., 1.).unwrap();
    assert!(ctx.frame(&mut screen, &mut pin).drawn);
    assert_eq!(pin.close(), Some(Message::PinClose(52)));
    assert_eq!(pin.close(), None);
    assert!(!pin.is_open());
    assert!(pin.qr_pills().is_empty());
}

#[test]
fn image_pin_handles_zoom_opacity_ocr_and_multiple_codes() {
    let bounds = RectI32 {
        origin: PointI32::default(),
        size: SizeU32 {
            width: 240,
            height: 120,
        },
    };
    let mut pixels = memmap2::MmapMut::map_anon(240 * 120 * 4).unwrap();
    for p in pixels.as_chunks_mut::<4>().0.iter_mut() {
        *p = [10, 20, 230, 255];
    }
    let source = Snapshot::new(
        bounds,
        960,
        PixelFormat::Bgra8,
        ColorSpaceRef::Srgb,
        1,
        &pixels,
    )
    .unwrap();
    let doc = AnnotationDocument::new(bounds).unwrap();
    let image = render_frame(&doc, source, Quality::Full).unwrap();
    let mut pin = PinWindowState::from_image(9, "Preview".into(), image, codes());
    pin.set_highlights(vec![highlight()]);
    assert_eq!(pin.highlights(), [highlight()]);
    let mut screen = Offscreen::new_transparent(500., 340., 1.).unwrap();
    let mut ctx = Context::new(Theme::dark());
    for factor in [1., 2., 0.5, 4.] {
        pin.set_zoom(factor);
        assert!(ctx.frame(&mut screen, &mut pin).drawn);
        assert!(screen.snapshot().pixels.contains(&0xffe6140a));
    }
    pin.set_opacity(0.5);
    ctx.frame(&mut screen, &mut pin);
    assert!(!screen.snapshot().pixels.contains(&0xffe6140a));
    assert_eq!(pin.close(), Some(Message::PinClose(9)));
    assert!(pin.highlights().is_empty());
}
