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

#[test]
fn file_card_drags_only_existing_files_and_blocks_idle_until_close() {
    use crisp_ipc::{Message, PinFileDto};
    use crisp_ui::{
        interactive::WarmIdle,
        pin::{PinContent, PinWindowState, format_file_size},
    };
    use std::time::{Duration, Instant};

    assert_eq!(format_file_size(0), "0 B");
    assert_eq!(format_file_size(1536), "1.5 KiB");
    assert_eq!(format_file_size(4 << 20), "4.0 MiB");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("演示 notes.txt");
    std::fs::write(&path, b"abc").unwrap();
    let file = PinFileDto {
        file_name: "演示 notes.txt".into(),
        path: path.to_str().unwrap().into(),
        byte_len: 3,
    };
    let mut pin = PinWindowState::from_file(71, file.clone()).unwrap();
    assert!(matches!(pin.content(), Some(PinContent::File(f)) if f == &file));
    assert!(pin.editor().is_err());
    let options = pin.options();
    assert!(options.nonactivating && options.always_on_top && !options.decorations);
    let mut ctx = Context::new(Theme::dark());
    let mut screen = Offscreen::new_transparent(382., 146., 1.).unwrap();
    assert!(ctx.frame(&mut screen, &mut pin).drawn);
    let mut idle = WarmIdle::default();
    let now = Instant::now();
    let ttl = Duration::from_secs(25);
    assert_eq!(
        idle.deadline(now, ttl, 0, usize::from(pin.is_open()), false),
        None
    );
    let drag = pin.drag_request().unwrap();
    drag.validate().unwrap();
    assert_eq!(drag.file_path, path);
    assert_eq!(pin.close(), Some(Message::PinClose(71)));
    assert_eq!(
        idle.deadline(now, ttl, 0, usize::from(pin.is_open()), false),
        Some(now + ttl)
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"abc");
    std::fs::remove_file(&path).unwrap();
    assert!(
        PinWindowState::from_file(72, file.clone())
            .unwrap()
            .drag_request()
            .is_err()
    );
    assert!(
        PinWindowState::from_file(
            73,
            PinFileDto {
                path: "relative".into(),
                ..file
            }
        )
        .is_err()
    );
}
