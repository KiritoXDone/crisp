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
        assert!(!buf.chunks_exact(4).any(|p| p == [51, 211, 125, 255]));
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
