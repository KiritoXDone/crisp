#![forbid(unsafe_code)]

use cpui::{Context, Offscreen, Theme};
use crisp_ui::draw_canvas::{DrawBackdrop, FullScreenDrawView};

#[test]
fn presentation_switches_keep_ink_and_fit_a_page_backed_slide() {
    let mut view = FullScreenDrawView::default();
    let mut ctx = Context::new(Theme::light());
    let mut screen = Offscreen::new_transparent(800., 480., 1.).unwrap();
    assert!(matches!(view.backdrop(), DrawBackdrop::Transparent));
    view.begin((80., 80.));
    view.extend((500., 80.));
    view.end();
    for (key, background) in [('2', 0xfffffdf7), ('3', 0xff18252b), ('1', 0)] {
        ctx.input.text.push(key);
        ctx.frame(&mut screen, &mut view);
        let pixels = &screen.snapshot().pixels;
        assert_eq!(pixels[0], background);
        assert_eq!(pixels[80 * 800 + 120], 0xfff44959);
    }
    let dir = tempfile::tempdir().unwrap();
    let slide = dir.path().join("demo.png");
    let mut png = png::Encoder::new(std::fs::File::create(&slide).unwrap(), 1, 1);
    png.set_color(png::ColorType::Rgb);
    png.write_header()
        .unwrap()
        .write_image_data(&[12, 34, 56])
        .unwrap();
    view.set_backdrop(DrawBackdrop::slide(&slide).unwrap());
    std::fs::remove_file(&slide).unwrap();
    assert!(DrawBackdrop::slide(&slide).is_err());
    for key in ['2', '4'] {
        ctx.input.text.push(key);
        ctx.frame(&mut screen, &mut view);
    }
    assert!(matches!(
        view.backdrop(),
        DrawBackdrop::SlideImage {
            width: 1,
            height: 1,
            ..
        }
    ));
    let pixels = &screen.snapshot().pixels;
    assert_eq!(pixels[0], 0xff18252b);
    assert_eq!(pixels[400], 0xff0c2238);
    assert_eq!(pixels[80 * 800 + 250], 0xfff44959);
    assert_eq!(view.stroke_count(), 1);
    view.undo();
    ctx.frame(&mut screen, &mut view);
    assert_eq!(screen.snapshot().pixels[80 * 800 + 250], 0xff0c2238);
}
