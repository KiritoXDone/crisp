#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

use crisp_core::{ColorSpaceRef, PixelFormat, PointI32, RectI32, SizeU32};
use crisp_document::*;
use flate2::read::ZlibDecoder;
use memmap2::MmapMut;

fn rect(x: i32, y: i32, width: u32, height: u32) -> RectI32 {
    RectI32 {
        origin: PointI32 { x, y },
        size: SizeU32 { width, height },
    }
}

fn snapshot(bounds: RectI32, data: &[u8], revision: u64) -> Snapshot<'_> {
    Snapshot::new(
        bounds,
        bounds.size.width as usize * 4,
        PixelFormat::Bgra8,
        ColorSpaceRef::Srgb,
        revision,
        data,
    )
    .unwrap()
}

fn image(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Image {
    let bounds = rect(-57, 23, width, height);
    let mut data = MmapMut::map_anon((width * height * 4) as usize).unwrap();
    for (i, p) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *p = pixel(i as u32 % width, i as u32 / width);
    }
    render_frame(
        &AnnotationDocument::new(bounds).unwrap(),
        snapshot(bounds, &data, 1),
        Quality::Full,
    )
    .unwrap()
}

fn pattern(x: u32, y: u32) -> [u8; 4] {
    match (x + y) % 7 {
        0 => [0; 4],
        1 => [7, 64, 128, 128],
        _ => [(x * y) as u8, (x + y) as u8, (3 * x + y) as u8, 255],
    }
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

// Follow startxref, then slice objects only at audited offsets. Binary image
// streams may contain arbitrary bytes, including PDF delimiters.
fn objects(pdf: &[u8], count: usize) -> Vec<&[u8]> {
    assert!(pdf.starts_with(b"%PDF-1.4\n%"));
    let eof = pdf.strip_suffix(b"\n%%EOF\n").unwrap();
    let last = eof.rsplit(|&b| b == b'\n').next().unwrap();
    let xref = text(last).parse::<usize>().unwrap();
    assert!(pdf[xref..].starts_with(b"xref\n"));
    let mut table = text(&pdf[xref..]).split_terminator('\n');
    let size = 3 + 4 * count;
    assert_eq!(table.next().unwrap(), "xref");
    assert_eq!(table.next().unwrap(), format!("0 {size}"));
    assert_eq!(table.next().unwrap(), "0000000000 65535 f ");
    let mut offsets = vec![0];
    for id in 1..size {
        let line = table.next().unwrap();
        let offset = line[..10].parse::<usize>().unwrap();
        assert_eq!(line, format!("{offset:010} 00000 n "));
        assert!(pdf[offset..].starts_with(format!("{id} 0 obj\n").as_bytes()));
        offsets.push(offset);
    }
    offsets.push(xref);
    assert_eq!(table.next().unwrap(), "trailer");
    assert_eq!(
        table.next().unwrap(),
        format!("<< /Size {size} /Root 1 0 R >>")
    );
    assert_eq!(table.next().unwrap(), "startxref");
    assert_eq!(table.next().unwrap(), xref.to_string());
    assert_eq!(table.next().unwrap(), "%%EOF");
    assert!(table.next().is_none());

    let mut objects: Vec<&[u8]> = vec![&[]];
    for id in 1..size {
        let body = &pdf[offsets[id]..offsets[id + 1]];
        objects.push(
            body.strip_prefix(format!("{id} 0 obj\n").as_bytes())
                .unwrap()
                .strip_suffix(b"\nendobj\n")
                .unwrap(),
        );
    }
    assert_eq!(objects[1], b"<< /Type /Catalog /Pages 2 0 R >>");
    let kids: String = (3..size)
        .step_by(4)
        .map(|id| format!("{id} 0 R "))
        .collect();
    assert_eq!(
        text(objects[2]),
        format!("<< /Type /Pages /Kids [{kids}] /Count {count} >>")
    );
    objects
}

fn stream(object: &[u8]) -> (&str, &[u8]) {
    let mut parts = object.splitn(2, |&b| b == b'\n');
    let dictionary = text(parts.next().unwrap());
    let bytes = parts
        .next()
        .unwrap()
        .strip_prefix(b"stream\n")
        .unwrap()
        .strip_suffix(b"\nendstream")
        .unwrap();
    (dictionary, bytes)
}

// Return page width/height, drawn width/height and the lower-left corner.
fn audit(pdf: &[u8], images: &[&Image]) -> Vec<[f64; 6]> {
    let objs = objects(pdf, images.len());
    let mut layouts = Vec::new();
    for (i, image) in images.iter().enumerate() {
        let id = 3 + 4 * i;
        let page = text(objs[id]);
        assert!(page.starts_with("<< /Type /Page /Parent 2 0 R "));
        assert!(page.contains(&format!("/XObject << /Im0 {} 0 R", id + 2)));
        assert!(page.contains(&format!("/Contents {} 0 R", id + 1)));
        let (_, media) = page.split_once("/MediaBox [0 0 ").unwrap();
        let (pw, ph) = media.split_once(']').unwrap().0.split_once(' ').unwrap();
        let (dict, content) = stream(objs[id + 1]);
        assert_eq!(dict, format!("<< /Length {} >>", content.len()));
        let tokens: Vec<_> = text(content).split_ascii_whitespace().collect();
        let ["q", w, "0", "0", h, x, y, "cm", "/Im0", "Do", "Q"] = tokens[..] else {
            panic!("unexpected drawing commands {tokens:?}")
        };
        layouts.push([pw, ph, w, h, x, y].map(|s| s.parse::<f64>().unwrap()));

        let (dict, bytes) = stream(objs[id + 2]);
        let SizeU32 { width, height } = image.bounds().size;
        assert!(dict.contains("/Type /XObject /Subtype /Image"));
        assert!(dict.contains(&format!("/Width {width} /Height {height} ")));
        assert!(dict.contains("/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode"));
        assert!(dict.contains(&format!("/Length {} 0 R", id + 3)));
        assert_eq!(text(objs[id + 3]), bytes.len().to_string());
        let mut decoder = ZlibDecoder::new(bytes);
        for y in 0..height {
            for &[b, g, r, a] in image.row(y) {
                let mut rgb = [0; 3];
                decoder.read_exact(&mut rgb).unwrap();
                assert_eq!(rgb, [r, g, b].map(|c| 255 - (a - c)));
            }
        }
        assert_eq!(decoder.read(&mut [0]).unwrap(), 0);
        assert_eq!(decoder.total_in() as usize, bytes.len());
    }
    layouts
}

#[test]
fn every_pdf_reference_length_and_pixel_survives_short_writes() {
    struct ShortWrites(Vec<u8>);
    impl Write for ShortWrites {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.write(&bytes[..bytes.len().min(13)])
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let wide = image(5121, 9, pattern);
    let small = image(3, 2, pattern);
    let portrait = image(11, 35, pattern);
    let pages = [&wide, &small, &portrait];
    let mut output = ShortWrites(Vec::new());
    export_pdf(&pages, PdfOptions::default(), &mut output).unwrap();
    let layouts = audit(&output.0, &pages);
    assert_eq!(layouts[0], [2560.5, 4.5, 2560.5, 4.5, 0.0, 0.0]);
    assert_eq!(layouts[1], [1.5, 1.0, 1.5, 1.0, 0.0, 0.0]);
    assert_eq!(layouts[2], [5.5, 17.5, 5.5, 17.5, 0.0, 0.0]);
}

#[test]
fn media_boxes_and_centered_matrices_preserve_aspect_ratio() {
    let wide = image(180, 90, pattern);
    let tall = image(95, 190, pattern);
    for (image, page_size, dpi, margin_pt, expected) in [
        (
            &wide,
            PdfPageSize::FitImage,
            72.0,
            24.0,
            [180.0, 90.0, 180.0, 90.0, 0.0, 0.0],
        ),
        (
            &wide,
            PdfPageSize::A4,
            144.0,
            24.0,
            [595.28, 841.89, 547.28, 273.64, 24.0, 284.125],
        ),
        (
            &tall,
            PdfPageSize::Letter,
            72.0,
            36.0,
            [612.0, 792.0, 360.0, 720.0, 126.0, 36.0],
        ),
    ] {
        let mut pdf = vec![];
        export_pdf(
            &[image],
            PdfOptions {
                page_size,
                dpi,
                margin_pt,
            },
            &mut pdf,
        )
        .unwrap();
        assert_eq!(audit(&pdf, &[image]), [expected]);
    }
}

#[test]
fn split_pages_match_overlapping_strips_including_the_short_last_page() {
    let src = image(13, 1027, pattern);
    for mode in [
        SplitMode::FixedTileHeight {
            height: 256,
            overlap: 13,
        },
        SplitMode::EqualVertical(3),
    ] {
        let mut pdf = vec![];
        export_split_pdf(&src, mode, PdfOptions::default(), &mut pdf).unwrap();
        let slices = split_image(&src, mode).unwrap();
        let layouts = audit(&pdf, &slices.iter().collect::<Vec<_>>());
        match mode {
            SplitMode::FixedTileHeight { .. } => {
                assert_eq!(layouts.len(), 5);
                assert_eq!(layouts[4], [6.5, 27.5, 6.5, 27.5, 0.0, 0.0]);
            }
            _ => assert_eq!(layouts.len(), 3),
        }
    }
}

#[test]
fn secure_pdf_is_independent_of_masked_pixels_and_private_data_even_with_beautify() {
    let canvas = rect(-18, 7, 96, 48);
    let secret = rect(-8, 17, 24, 15);
    let mut doc = AnnotationDocument::new(canvas).unwrap();
    for (bounds, primitive) in [
        (
            secret,
            Primitive::RedactBox {
                enabled: true,
                label: Some("private-label".into()),
            },
        ),
        (canvas, Primitive::GaussianBlur { radius: 3 }),
    ] {
        doc.apply(Command::Add {
            bounds,
            primitive,
            style: Style {
                color: [17, 5, 223, 0],
                ..Style::default()
            },
        })
        .unwrap();
    }
    let metadata = DocumentMetadata {
        source_app: Some("private-source-app".into()),
        title: Some("private-title".into()),
        captured_at_ms: Some(1738149765236),
        modified_at_ms: Some(1738149776123),
        custom_tags: vec![("private-tag".into(), "private-value".into())],
    };
    let ocr = [
        OcrSpan {
            text: "secret-token".into(),
            bounds: OcrBounds::Pixels(secret),
        },
        OcrSpan {
            text: "public-ocr".into(),
            bounds: OcrBounds::Pixels(rect(40, 30, 12, 8)),
        },
    ];
    let spec = BeautifyPreset::Ocean.spec();
    for decoration in [None, Some(&spec)] {
        let run = |color, revision| {
            let mut data = [[88, 120, 65, 255]; 96 * 48];
            for y in 10..25 {
                data[y * 96 + 10..y * 96 + 34].fill(color);
            }
            let input = || ExportInput {
                source: snapshot(canvas, data.as_flattened(), revision),
                ocr: &ocr,
                metadata: Some(&metadata),
            };
            let mut pdf = vec![];
            export_secure_pdf(&doc, input(), decoration, PdfOptions::default(), &mut pdf).unwrap();
            let sanitized = export_secure(&doc, input()).unwrap();
            assert_eq!(sanitized.image().row(10)[10], [17, 5, 223, 255]);
            let decorated = decoration.map(|spec| beautify(sanitized.image(), spec).unwrap());
            audit(&pdf, &[decorated.as_ref().unwrap_or(sanitized.image())]);
            pdf
        };
        let a = run([233, 7, 19, 255], 1);
        let b = run([13, 245, 109, 255], 2);
        assert!(a == b, "redacted pixels changed PDF bytes");
        for key in [
            "private-label",
            "private-source-app",
            "private-title",
            "1738149765236",
            "1738149776123",
            "private-tag",
            "private-value",
            "secret-token",
            "public-ocr",
            "/Info",
            "/Metadata",
            "/CreationDate",
            "/ModDate",
        ] {
            assert!(
                !a.windows(key.len()).any(|w| w == key.as_bytes()),
                "leaked {key}"
            );
        }
    }
}

#[test]
fn invalid_pdf_inputs_fail_before_writing() {
    let src = image(8, 6, pattern);
    let mut pdf = vec![];
    let default = PdfOptions::default();
    assert!(export_pdf(&[], default, &mut pdf).is_err());
    for dpi in [
        0.0,
        -1.0,
        f32::NAN,
        f32::INFINITY,
        f32::MIN_POSITIVE,
        f32::MAX,
    ] {
        assert!(export_pdf(&[&src], PdfOptions { dpi, ..default }, &mut pdf).is_err());
    }
    for margin_pt in [-1.0, f32::NAN, f32::INFINITY] {
        assert!(
            export_pdf(
                &[&src],
                PdfOptions {
                    margin_pt,
                    ..default
                },
                &mut pdf
            )
            .is_err()
        );
    }
    for page_size in [PdfPageSize::A4, PdfPageSize::Letter] {
        let options = PdfOptions {
            page_size,
            margin_pt: 306.0,
            ..default
        };
        assert!(export_pdf(&[&src], options, &mut pdf).is_err());
    }
    let too_tall = image(1, 28_801, pattern);
    assert!(export_pdf(&[&src, &too_tall], default, &mut pdf).is_err());
    let invalid = SplitMode::FixedTileHeight {
        height: 3,
        overlap: 3,
    };
    assert!(export_split_pdf(&src, invalid, default, &mut pdf).is_err());
    assert!(pdf.is_empty());
}

#[test]
fn pdf_propagates_output_failures_including_final_flush() {
    struct FlushError;
    impl Write for FlushError {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("flush failed"))
        }
    }
    let src = image(37, 11, pattern);
    let options = PdfOptions::default();
    assert!(matches!(
        export_pdf(&[&src], options, FlushError),
        Err(Error::Io(_))
    ));
    assert!(matches!(
        export_pdf(&[&src], options, &mut [0; 4][..]),
        Err(Error::Io(_))
    ));
}
