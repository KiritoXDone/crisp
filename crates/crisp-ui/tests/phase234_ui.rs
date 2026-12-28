#![forbid(unsafe_code)]

use crisp_core::{Generation, PointI32};
use crisp_document::{AspectPreset, BeautifyPreset};
use crisp_ipc::CaptureCommitAction;
use crisp_ui::{
    editor::{EditorOverlay, Tool, Watermark},
    overlay::Overlay,
};

fn source() -> Overlay {
    let mut d = crisp_ipc::probe::descriptor(Generation(9));
    d.width = 200;
    d.height = 100;
    d.stride = 800;
    d.byte_len = 80_000;
    d.physical_origin = PointI32::default();
    d.color_space = crisp_core::ColorSpaceRef::Srgb;
    let mut pixels = memmap2::MmapMut::map_anon(d.validate().unwrap()).unwrap();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        *pixel = [125, 211, 51, 255];
    }
    Overlay::from_mapping(d, pixels.make_read_only().unwrap()).unwrap()
}

#[test]
fn decorated_export_only_composes_sanitized_pixels() {
    let mut e = EditorOverlay::from_overlay(source(), vec![]).unwrap();
    e.select_monitor();
    e.set_tool(Tool::RedactBox);
    e.pointer_down(PointI32::default());
    e.pointer_up(PointI32 { x: 199, y: 99 }).unwrap();
    assert!(!e.beautify.spec().enabled);
    e.beautify.preset = Some(BeautifyPreset::Ocean);
    e.beautify.aspect = AspectPreset::Ratio1x1;
    e.beautify.text = "截图".into();
    let mut variants = Vec::new();
    for mark in [Watermark::Off, Watermark::Badge, Watermark::Tiled] {
        e.beautify.watermark = mark;
        let commit = e.export(CaptureCommitAction::CopyImage).unwrap();
        assert_eq!(commit.dto.crop, e.document().canvas());
        let bytes = std::fs::read(commit.dto.sanitized_png_path.as_ref().unwrap()).unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (296, 296));
        assert!(!buf.as_chunks::<4>().0.contains(&[51, 211, 125, 255]));
        // The center of a fully redacted source remains neutral even under white tiled ink.
        let i = 4 * (148 * 296 + 148);
        assert_eq!(buf[i], buf[i + 1]);
        assert_eq!(buf[i], buf[i + 2]);
        variants.push(buf);
    }
    assert_ne!(variants[0], variants[1]);
    assert_ne!(variants[0], variants[2]);
    e.beautify.padding = false;
    e.beautify.rounded = false;
    e.beautify.shadow = false;
    let spec = e.beautify.spec();
    assert_eq!(
        (spec.padding, spec.corner_radius, spec.shadow),
        (0, 0, None)
    );
}

use crisp_ipc::{
    Message, OcrHighlightDto, PinOpenDto, PinWorkspaceRequest, PinWorkspaceResponse,
    TranslatedBlockDto,
};
use crisp_ui::pin::{PinCommand, PinWindowState, Preview};

fn span(x: f64, text: &str) -> OcrHighlightDto {
    OcrHighlightDto {
        x,
        y: 0.1,
        w: 0.3,
        h: 0.2,
        text: text.into(),
        confidence: 0.99,
    }
}

fn pin() -> PinWindowState {
    let image = source();
    let d = EditorOverlay::from_overlay(image.clone(), vec![])
        .unwrap()
        .descriptor();
    PinWindowState::from_overlay(
        PinOpenDto {
            pin_id: 31,
            title: "Pin".into(),
            snapshot_desc: Some(d),
            text_snippet: None,
            qr_payloads: vec![],
        },
        Some(image),
    )
    .unwrap()
}

#[test]
fn pin_selection_translation_edit_and_file_lifetime() {
    let mut pin = pin();
    pin.set_highlights(vec![span(0.1, "One"), span(0.6, "Two")]);
    pin.select_text((0.2, 0.2), (0.2, 0.2));
    assert_eq!(pin.selected_text(), "One");
    pin.select_text((0.8, 0.25), (0.2, 0.2));
    assert_eq!(pin.selected_text(), "One\nTwo");
    pin.set_translation(
        ["One", "```rs", "let x = 1;", "```"]
            .map(|text| TranslatedBlockDto {
                source: text.into(),
                translated: "一".into(),
                x: 0.1,
                y: 0.1,
                w: 0.3,
                h: 0.2,
            })
            .into(),
    );
    assert_eq!(pin.translations().len(), 1);
    assert_eq!(pin.preview(), Preview::InPlace);
    let mut ctx = cpui::Context::new(cpui::Theme::dark());
    let mut target = cpui::Offscreen::new_transparent(600., 360., 1.).unwrap();
    for mode in [Preview::InPlace, Preview::SideBySide, Preview::Original] {
        pin.set_preview(mode);
        assert!(ctx.frame(&mut target, &mut pin).drawn);
        assert_eq!(pin.preview(), mode);
    }
    pin.request_reannotation();
    assert_eq!(pin.take_command(), Some(PinCommand::Reannotate));
    let editor = pin.editor().unwrap();
    assert_eq!(Some(editor.descriptor()), pin.descriptor());
    assert_eq!(editor.selection(), Some(editor.document().canvas()));
    let drag = pin.drag_request().unwrap();
    drag.validate().unwrap();
    assert_eq!(drag.mime_type, "image/png");
    pin.close();
    assert!(!drag.file_path.exists());
}

#[cfg(unix)]
#[test]
fn pin_workspaces_roundtrip() {
    let mut pin = pin();
    let (mut client, mut server) = crisp_ipc::Channel::pair().unwrap();
    for request in [
        PinWorkspaceRequest::Save("demo".into()),
        PinWorkspaceRequest::List,
        PinWorkspaceRequest::Restore("demo".into()),
    ] {
        pin.request_workspace(request.clone());
        let Some(PinCommand::Send(message)) = pin.take_command() else {
            panic!()
        };
        crisp_ipc::Frame {
            message,
            session_id: crisp_core::SessionId(1),
            request_id: 31,
        }
        .write(&mut client)
        .unwrap();
        let frame = crisp_ipc::Frame::read(&mut server).unwrap();
        assert_eq!(frame.message, Message::PinWorkspaceRequest(request.clone()));
        let response = if request == PinWorkspaceRequest::List {
            PinWorkspaceResponse::Workspaces(vec!["demo".into()])
        } else {
            PinWorkspaceResponse::Ack("ok".into())
        };
        frame
            .reply(Message::PinWorkspaceResponse(response))
            .write(&mut server)
            .unwrap();
        let Message::PinWorkspaceResponse(reply) =
            crisp_ipc::Frame::read(&mut client).unwrap().message
        else {
            panic!()
        };
        pin.workspace_response(reply);
    }
    assert_eq!(pin.workspaces(), ["demo"]);
}
