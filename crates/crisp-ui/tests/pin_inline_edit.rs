#![forbid(unsafe_code)]
use cpui::{Context, FrameOutput, Offscreen, Shortcut};
use crisp_core::{Generation, PointI32};
use crisp_document::Primitive;
use crisp_ipc::{CaptureCommitAction, Message, PinOpenDto};
use crisp_ui::{
    overlay::Overlay,
    pin::{PinCommand, PinWindowState},
    theme::daylight,
};
use std::{fs::File, io::BufReader, path::Path};

struct Pin {
    ctx: Context,
    screen: Offscreen,
    view: PinWindowState,
}

impl Pin {
    fn new(zoom: f32, scale: f32) -> Self {
        let mut d = crisp_ipc::probe::descriptor(Generation(11));
        d.physical_origin = PointI32 { x: -480, y: 21 };
        (d.width, d.height, d.stride) = (480, 320, 480 * 4 + 16);
        d.byte_len = u64::from(d.height * d.stride);
        let mut pixels = memmap2::MmapMut::map_anon(d.validate().unwrap()).unwrap();
        for (y, row) in pixels.chunks_exact_mut(d.stride as usize).enumerate() {
            for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *px = [x as u8, y as u8, (x ^ y) as u8, 255];
            }
        }
        let source = Overlay::from_mapping(d, pixels.make_read_only().unwrap()).unwrap();
        let mut view = PinWindowState::from_overlay(
            PinOpenDto {
                pin_id: 41,
                title: "Pin".into(),
                snapshot_desc: Some(d),
                text_snippet: None,
                qr_payloads: vec![],
            },
            Some(source),
        )
        .unwrap();
        view.set_zoom(zoom);
        let mut pin = Self {
            ctx: Context::new(daylight()),
            screen: Offscreen::new_transparent(
                ((480. * zoom + 2.) / scale).max(300.),
                ((320. * zoom + 2.) / scale).max(160.),
                scale,
            )
            .unwrap(),
            view,
        };
        pin.hover((140., 120.));
        pin
    }

    fn frame(&mut self) -> FrameOutput {
        self.ctx.frame(&mut self.screen, &mut self.view)
    }

    fn hover(&mut self, at: (f32, f32)) {
        self.ctx.input.pointer = Some(at);
        self.frame();
    }

    fn click_at(&mut self, at: (f32, f32)) -> FrameOutput {
        self.ctx.input.pointer = Some(at);
        self.ctx.input.pressed = true;
        self.ctx.input.released = true;
        self.frame()
    }

    fn click(&mut self, name: &str) -> FrameOutput {
        let tree = self.ctx.accessibility();
        let bounds = tree
            .nodes
            .iter()
            .rev()
            .find(|(_, n)| n.label() == Some(name) || n.value() == Some(name))
            .unwrap_or_else(|| {
                panic!(
                    "missing {name} among {:?}",
                    tree.nodes
                        .iter()
                        .filter_map(|(_, n)| n.label())
                        .collect::<Vec<_>>()
                )
            })
            .1
            .bounds()
            .unwrap();
        self.click_at((
            ((bounds.x0 + bounds.x1) * 0.5) as f32,
            ((bounds.y0 + bounds.y1) * 0.5) as f32,
        ))
    }

    fn shortcut(&mut self, key: Shortcut) -> FrameOutput {
        self.ctx.input.push_shortcut(key);
        self.frame()
    }

    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.ctx.input.pointer = Some(from);
        self.ctx.input.down = true;
        self.ctx.input.pressed = true;
        assert!(!self.frame().drag_window);
        self.ctx.input.pointer = Some(to);
        assert!(!self.frame().drag_window);
        self.ctx.input.down = false;
        self.ctx.input.released = true;
        assert!(!self.frame().drag_window);
    }

    fn pixels(&mut self) -> Vec<u32> {
        self.ctx.input.pointer = None;
        self.frame();
        self.screen.snapshot().pixels.clone()
    }

    fn verify_png(&self, path: &Path) {
        let image = self.view.annotated_image().unwrap();
        let mut png = png::Decoder::new(BufReader::new(File::open(path).unwrap()))
            .read_info()
            .unwrap();
        let mut decoded = memmap2::MmapMut::map_anon(png.output_buffer_size().unwrap()).unwrap();
        let info = png.next_frame(&mut decoded).unwrap();
        assert_eq!((info.width, info.height), (480, 320));
        assert_eq!(info.color_type, png::ColorType::Rgba);
        for (rgba, bgra) in decoded
            .as_chunks::<4>()
            .0
            .iter()
            .zip(image.bytes().as_chunks::<4>().0)
        {
            assert_eq!(*rgba, [bgra[2], bgra[1], bgra[0], bgra[3]]);
        }
    }
}

#[test]
fn all_tools_change_the_source_pixels_and_undo_redo_and_export_exactly() {
    for (zoom, scale) in [(1., 1.), (2., 1.), (2., 2.)] {
        for tool in ["Arrow", "Pen", "Highlighter", "Mosaic"] {
            let mut pin = Pin::new(zoom, scale);
            let original = pin.pixels();
            pin.hover((140., 120.));
            pin.click("Quick annotate");
            assert!(pin.view.is_annotating());
            pin.click(tool);
            let at = |x: f32, y: f32| ((x * zoom + 1.) / scale, (y * zoom + 1.) / scale);
            pin.drag(at(96., 132.), at(308., 224.));
            let edited = pin.pixels();
            assert!(edited != original, "{tool} at {zoom}×, scale {scale}");
            let layer = &pin.view.annotations().unwrap().layers()[0];
            assert_eq!(layer.bounds.origin, PointI32 { x: -384, y: 153 });
            assert_eq!(layer.bounds.size.width, 213);
            assert!(matches!(
                (tool, &layer.primitive),
                ("Arrow", Primitive::Arrow { .. })
                    | ("Pen", Primitive::FreehandPen(_))
                    | ("Highlighter", Primitive::Highlighter(_))
                    | ("Mosaic", Primitive::Mosaic { .. })
            ));
            let mid = at(202., 178.);
            let x = (mid.0 * scale) as usize;
            let y = (mid.1 * scale) as usize;
            let i = y * (480 * zoom as usize + 2) + x;
            assert_ne!(edited[i], original[i]);
            assert_eq!(
                edited[i],
                u32::from_le_bytes(pin.view.annotated_image().unwrap().row(178)[202])
            );
            let path = pin.view.drag_request().unwrap().file_path;
            assert_eq!(
                Path::new(
                    pin.view
                        .prepare_png()
                        .unwrap()
                        .dto
                        .sanitized_png_path
                        .as_ref()
                        .unwrap()
                ),
                path
            );
            pin.verify_png(&path);
            pin.shortcut(Shortcut::command('z'));
            assert!(pin.pixels() == original);
            assert!(!path.exists());
            assert!(pin.view.annotated_image().is_none());
            pin.shortcut(Shortcut::command('z').shift());
            assert!(pin.pixels() == edited);
            let editor = pin.view.editor().unwrap();
            assert_eq!(editor.document().layers().len(), 1);
            let exported = editor.export(CaptureCommitAction::SavePng(None)).unwrap();
            pin.verify_png(Path::new(exported.dto.sanitized_png_path.as_ref().unwrap()));
        }
    }
}

#[test]
fn done_preserves_history_and_cache_until_the_pin_closes() {
    let mut pin = Pin::new(1., 1.);
    pin.click("Quick annotate");
    pin.click("Pen");
    pin.click("Blue");
    pin.click("L");
    pin.drag((86., 182.), (360., 182.));
    let pixels = pin.pixels();
    let data = pin.view.annotated_image().unwrap().bytes().as_ptr();
    pin.hover((134., 122.));
    pin.click("Done");
    assert!(!pin.view.is_annotating());
    assert!(pin.pixels() == pixels);
    pin.hover((165., 120.));
    assert_eq!(pin.view.annotated_image().unwrap().bytes().as_ptr(), data);
    pin.click("Full editor");
    assert_eq!(pin.view.take_command(), Some(PinCommand::Reannotate));
    let editor = pin.view.editor().unwrap();
    let layer = &editor.document().layers()[0];
    assert_eq!(layer.style.color, [0xff, 0x86, 0x36, 255]);
    assert_eq!(layer.style.stroke_width, 6);
    pin.click("Quick annotate");
    pin.click("Undo");
    assert!(pin.view.annotations().unwrap().layers().is_empty());
    pin.click("Redo");
    assert!(pin.pixels() == pixels);
    pin.hover((145., 120.));
    pin.click("Clear annotations");
    assert!(pin.view.annotations().unwrap().layers().is_empty());
    pin.click("Undo");
    assert!(pin.pixels() == pixels);
    let (id, _) = pin.shortcut(Shortcut::command('s')).file_dialog.unwrap();
    assert_eq!(pin.view.take_command(), None);
    let dir = tempfile::tempdir().unwrap();
    pin.ctx.input.file_dialog = Some((id, vec![dir.path().join("pin")]));
    pin.frame();
    assert_eq!(
        pin.view.take_command(),
        Some(PinCommand::SavePng(
            dir.path().join("pin.png").to_str().unwrap().into()
        ))
    );
    let path = pin.view.drag_request().unwrap().file_path;
    pin.verify_png(&path);
    assert_eq!(pin.view.close(), Some(Message::PinClose(41)));
    assert!(!pin.view.is_open() && !pin.view.is_annotating());
    assert!(pin.view.annotations().is_none() && pin.view.annotated_image().is_none());
    assert!(!path.exists());
    assert!(pin.view.prepare_png().is_err());
}

#[test]
fn narrow_pin_and_zoom_extremes_keep_coalesced_samples_and_cancel_on_focus_loss() {
    for zoom in [0.25, 4.] {
        let mut pin = Pin::new(zoom, 1.);
        pin.click("Quick annotate");
        pin.click("Pen");
        pin.click("S");
        let start = (6., 43.);
        pin.ctx.input.pointer = Some(start);
        pin.ctx.input.down = true;
        pin.ctx.input.pressed = true;
        pin.frame();
        pin.ctx
            .input
            .drag_samples
            .extend([(20., 110.), (170., 80.)]);
        pin.ctx.input.pointer = Some((50., 68.));
        let output = pin.frame();
        assert!(output.damaged > 0. && output.damaged < 300. * 160.);
        let pixels: u32 = output
            .damaged_rects()
            .iter()
            .map(|r| r.width * r.height)
            .sum();
        assert!((1..300 * 160).contains(&pixels));
        pin.ctx.input.down = false;
        pin.ctx.input.released = true;
        pin.frame();
        let layer = &pin.view.annotations().unwrap().layers()[0];
        assert_eq!(layer.style.stroke_width, 1);
        let Primitive::FreehandPen(samples) = &layer.primitive else {
            panic!()
        };
        assert_eq!(samples.len(), 4);
        let positions: Vec<_> = samples
            .iter()
            .map(|p| (p.position.x + 480, p.position.y - 21))
            .collect();
        if zoom == 0.25 {
            assert_eq!(positions, [(22, 170), (78, 318), (478, 318), (198, 270)]);
        } else {
            assert_eq!(positions, [(1, 10), (4, 27), (42, 19), (12, 16)]);
        }
        pin.ctx.input.pointer = Some(start);
        pin.ctx.input.down = true;
        pin.ctx.input.pressed = true;
        pin.frame();
        pin.hover((28., 126.));
        pin.ctx.set_window_focused(false);
        pin.frame();
        assert_eq!(pin.view.annotations().unwrap().layers().len(), 1);
        pin.click("Done");
        assert!(!pin.view.is_annotating());
    }
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn command_drag_exports_the_same_annotated_png_without_adding_a_stroke() {
    let mut pin = Pin::new(1., 1.);
    pin.click("Quick annotate");
    pin.drag((132., 164.), (375., 205.));
    pin.ctx.input.command = true;
    pin.ctx.input.pointer = Some((150., 140.));
    pin.ctx.input.down = true;
    pin.ctx.input.pressed = true;
    pin.frame();
    pin.ctx.input.pointer = Some((220., 140.));
    let out = pin.frame().drag_out.unwrap();
    let path = &out.as_files()[0];
    pin.verify_png(path);
    assert_eq!(pin.view.annotations().unwrap().layers().len(), 1);
    pin.view.close();
    assert!(!path.exists());
}

fn span(x: f64, text: &str) -> crisp_ipc::OcrHighlightDto {
    crisp_ipc::OcrHighlightDto {
        x,
        y: 0.4,
        w: 0.19,
        h: 0.12,
        text: text.into(),
        confidence: 0.98,
    }
}

impl Pin {
    fn has(&self, name: &str) -> bool {
        self.ctx
            .accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some(name) || n.value() == Some(name))
    }
}

#[test]
fn double_click_chooses_one_overlapping_span_and_copy_notice_expires() {
    use std::time::{Duration, Instant};
    let mut pin = Pin::new(1., 1.);
    pin.view
        .set_highlights(vec![span(0.1, "第一行"), span(0.2, "Second")]);
    let now = Instant::now();
    pin.ctx.input.time = Some(now);
    pin.hover((111., 146.));
    pin.ctx.input.time = Some(now + Duration::from_millis(20));
    pin.click_at((111., 146.));
    assert_eq!(pin.view.selected_text(), "第一行\nSecond");
    pin.ctx.input.time = Some(now + Duration::from_millis(120));
    pin.click_at((111., 146.));
    assert_eq!(pin.view.selected_text(), "第一行");
    pin.ctx.input.time = Some(now + Duration::from_millis(140));
    let copied = pin.shortcut(Shortcut::command('c'));
    assert_eq!(copied.clipboard.as_deref(), Some("第一行"));
    assert!(pin.has("Copied") && copied.wake.is_some());
    pin.ctx.input.time = Some(now + Duration::from_secs(2));
    pin.frame();
    assert!(pin.has("Copy") && !pin.has("Copied"));
    pin.click_at((410., 225.));
    assert!(pin.view.selected_text().is_empty());
    assert!(!pin.has("Copy"));
    assert!(pin.shortcut(Shortcut::command('c')).clipboard.is_none());
}

#[test]
fn drag_pill_copies_and_translates_only_selected_spans_in_reading_order() {
    let mut pin = Pin::new(2., 2.);
    let spans = vec![
        span(0.1, "One"),
        span(0.4, "第二行"),
        span(0.7, "Unselected"),
    ];
    pin.view.set_highlights(spans.clone());
    pin.hover((233., 148.));
    let i = 294 * 962 + 175;
    let unselected = pin.screen.snapshot().pixels[i];
    pin.drag((233., 148.), (86., 149.));
    assert_eq!(pin.view.selected_text(), "One\n第二行");
    assert_ne!(pin.screen.snapshot().pixels[i], unselected);
    assert_eq!(pin.click("Copy").clipboard.as_deref(), Some("One\n第二行"));
    pin.click("Translate");
    assert_eq!(
        pin.view.take_command(),
        Some(PinCommand::Send(Message::TranslateRequest {
            spans: spans[..2].to_vec(),
            target_lang: "en".into(),
            side_by_side: false,
        }))
    );
    pin.click("Clear");
    pin.frame();
    assert!(pin.view.selected_text().is_empty() && !pin.has("Translate"));
    assert_eq!(pin.screen.snapshot().pixels[i], unselected);
}

#[test]
fn drawing_owns_the_drag_until_done_and_live_text_resumes_over_ink() {
    let mut pin = Pin::new(1., 1.);
    pin.view
        .set_highlights(vec![span(0.1, "One"), span(0.4, "Two")]);
    pin.click_at((80., 145.));
    assert!(pin.has("Copy"));
    pin.click("Quick annotate");
    assert!(pin.view.selected_text().is_empty() && !pin.has("Copy"));
    pin.click("Highlighter");
    pin.drag((80., 145.), (240., 145.));
    assert!(pin.view.selected_text().is_empty());
    assert!(pin.shortcut(Shortcut::command('c')).clipboard.is_none());
    assert_eq!(pin.view.annotations().unwrap().layers().len(), 1);
    pin.click("Done");
    pin.drag((80., 145.), (240., 145.));
    assert_eq!(pin.view.selected_text(), "One\nTwo");
    assert_eq!(pin.view.annotations().unwrap().layers().len(), 1);
    assert_eq!(pin.click("Copy").clipboard.as_deref(), Some("One\nTwo"));
}

#[test]
fn clicking_blank_margins_dismisses_the_pill_and_restores_the_highlight() {
    let mut pin = Pin::new(0.5, 1.);
    pin.view.set_highlights(vec![span(0.1, "Short")]);
    let hit = (50., 76.);
    pin.hover(hit);
    let i = 76 * 300 + 50;
    let before = pin.screen.snapshot().pixels[i];
    pin.click_at(hit);
    pin.frame();
    assert_ne!(pin.screen.snapshot().pixels[i], before);
    pin.click_at((275., 125.));
    pin.frame();
    assert!(pin.view.selected_text().is_empty() && !pin.has("Copy"));
    assert_eq!(pin.screen.snapshot().pixels[i], before);
}

#[cfg(unix)]
#[test]
fn first_live_text_click_sends_one_private_png_and_enables_immediate_selection() {
    use crisp_ipc::{ControlListener, Frame, VisionResponseDto};
    use std::{env, process::Command, sync::mpsc, thread, time::Duration};

    // Give this test its own endpoint without changing any sibling's environment.
    if env::var_os("CRISP_PIN_OCR_CHILD").is_none() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let result = Command::new(env::current_exe().unwrap())
            .args(["--exact", thread::current().name().unwrap()])
            .env("CRISP_PIN_OCR_CHILD", "1")
            .env("CRISP_RUNTIME_DIR", dir.path().join("agent"))
            .env("CRISP_EXPORT_ROOT", dir.path())
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return;
    }
    let listener = ControlListener::bind().unwrap();
    let agent = thread::spawn(move || {
        let channel = listener.accept().unwrap();
        let request = Frame::read(&channel).unwrap();
        let Message::OcrFile(ref path) = request.message else {
            panic!()
        };
        assert!(Path::new(path).is_file());
        request
            .reply(Message::VisionResponse(VisionResponseDto {
                job_id: 1,
                spans: vec![span(0.4, "Detected")],
                qrs: vec![],
                pii_boxes: vec![],
                markdown_table: None,
            }))
            .write(&channel)
            .unwrap();
        path.clone()
    });
    let mut pin = Pin::new(1., 1.);
    let (tx, rx) = mpsc::channel();
    pin.ctx.set_waker(cpui::Waker::new(move || {
        let _ = tx.send(());
    }));
    pin.click("Live text and translation");
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
    pin.frame();
    assert_eq!(pin.view.highlights(), [span(0.4, "Detected")]);
    assert!(!Path::new(&agent.join().unwrap()).exists());
    pin.frame();
    pin.click_at((220., 145.));
    assert_eq!(pin.view.selected_text(), "Detected");
    assert_eq!(pin.click("Copy").clipboard.as_deref(), Some("Detected"));
}

#[test]
fn moving_selection_keeps_partial_repaints_in_sync_with_full_frames() {
    let mut pin = Pin::new(1., 1.);
    pin.view.set_highlights(vec![
        span(0.1, "Left"),
        span(0.4, "Center"),
        span(0.7, "Right"),
    ]);
    pin.hover((425., 145.));
    pin.ctx.input.down = true;
    pin.ctx.input.pressed = true;
    for x in [415., 215., 105., 240., 420.] {
        pin.ctx.input.pointer = Some((x, 145.));
        let out = pin.frame();
        assert!(out.damaged < 482. * 322.);
        pin.frame();
        let row = (145 * 482)..(146 * 482);
        let partial = pin.screen.snapshot().pixels[row.clone()].to_vec();
        pin.screen.invalidate();
        pin.frame();
        assert!(
            partial == pin.screen.snapshot().pixels[row],
            "stale selection at {x}"
        );
    }
}
