//! Synchronous Apple Vision bridge. All native pointers are confined here.
use crate::{
    BarcodeKind, BgraImageRef, OcrSpan, QrContent, QrPayload, layout::Bounds, pii::RangeGeometry,
};
use std::ffi::{CStr, CString, c_char, c_void};
use std::io;

type Emit = unsafe extern "C" fn(
    *mut c_void,
    *const c_char,
    usize,
    *const c_char,
    f64,
    f64,
    f64,
    f64,
    f32,
    *const c_void,
);

// SAFETY: These declarations match the C functions in vision.m.
unsafe extern "C" {
    fn crisp_vision_range(
        candidate: *const c_void,
        start: usize,
        length: usize,
        bounds: *mut f64,
    ) -> bool;
    fn crisp_vision_run(
        pixels: *const u8,
        width: u32,
        height: u32,
        stride: u32,
        barcodes: bool,
        languages: *const *const c_char,
        count: usize,
        context: *mut c_void,
        emit: Emit,
        message: *mut c_char,
        capacity: usize,
    ) -> bool;
}

#[derive(Default)]
struct Results {
    spans: Vec<OcrSpan>,
    codes: Vec<QrPayload>,
    geometry: RangeGeometry,
}

// The worker runs OCR and detection synchronously on one thread. Only the
// latest batch can supply range geometry, and detection consumes it once.
thread_local! {
    static GEOMETRY: std::cell::RefCell<RangeGeometry> = std::cell::RefCell::default();
}

pub(crate) fn take_geometry() -> RangeGeometry {
    GEOMETRY.with(|g| g.take())
}

fn barcode_kind(name: &str) -> BarcodeKind {
    match name.strip_prefix("VNBarcodeSymbology").unwrap_or(name) {
        "QR" => BarcodeKind::Qr,
        "MicroQR" => BarcodeKind::MicroQr,
        "Code39" | "Code39Checksum" | "Code39FullASCII" | "Code39FullASCIIChecksum" => {
            BarcodeKind::Code39
        }
        "Code93" | "Code93i" => BarcodeKind::Code93,
        "Code128" => BarcodeKind::Code128,
        "EAN8" => BarcodeKind::Ean8,
        "EAN13" => BarcodeKind::Ean13,
        "UPCE" => BarcodeKind::UpcE,
        "PDF417" => BarcodeKind::Pdf417,
        "MicroPDF417" => BarcodeKind::MicroPdf417,
        "DataMatrix" => BarcodeKind::DataMatrix,
        "Aztec" => BarcodeKind::Aztec,
        _ => BarcodeKind::Other(name.to_owned()),
    }
}

// Newer Vision revisions can report barcodes crossing the image boundary.
// Clip both edges after inverting the origin, then derive the visible extent.
fn top_left(x: f64, bottom: f64, w: f64, h: f64) -> Option<(f64, f64, f64, f64)> {
    if ![x, bottom, w, h].iter().all(|v| v.is_finite()) {
        return None;
    }
    let right = (x + w).min(1.0);
    let lower = (1.0 - bottom).min(1.0);
    let x = x.max(0.0);
    let y = (1.0 - (bottom + h)).max(0.0);
    (right > x && lower > y).then_some((x, y, right - x, lower - y))
}

unsafe extern "C" fn receive(
    context: *mut c_void,
    bytes: *const c_char,
    len: usize,
    symbology: *const c_char,
    x: f64,
    bottom: f64,
    w: f64,
    h: f64,
    confidence: f32,
    candidate: *const c_void,
) {
    let Some((x, y, w, h)) = top_left(x, bottom, w, h) else {
        return;
    };
    // SAFETY: vision.m calls serially and synchronously with our exclusive Results
    // pointer and the non-null UTF-8 bytes of a live NSString of exactly len bytes.
    let (results, bytes) = unsafe {
        (
            &mut *context.cast::<Results>(),
            std::slice::from_raw_parts(bytes.cast::<u8>(), len),
        )
    };
    let text = String::from_utf8_lossy(bytes).into_owned();
    if symbology.is_null() {
        let span = OcrSpan {
            text,
            x,
            y,
            w,
            h,
            confidence,
        };
        results.geometry.measure(&span, |start, length| {
            let mut rect = [0.0; 4];
            // SAFETY: The native candidate lives through this callback only.
            // The bridge checks the UTF-16 range and writes four doubles.
            if !unsafe { crisp_vision_range(candidate, start, length, rect.as_mut_ptr()) } {
                return None;
            }
            let (x, y, w, h) = top_left(rect[0], rect[1], rect[2], rect[3])?;
            Some(Bounds { x, y, w, h })
        });
        results.spans.push(span);
    } else {
        // SAFETY: The non-null symbology is a NUL-terminated NSString.UTF8String
        // kept alive by the observation for this callback.
        let name = unsafe { CStr::from_ptr(symbology) }.to_string_lossy();
        results.codes.push(QrPayload {
            kind: barcode_kind(&name),
            parsed: QrContent::parse(&text),
            raw: text,
            x,
            y,
            w,
            h,
        });
    }
}

fn run(image: BgraImageRef<'_>, languages: &[&str], barcodes: bool) -> io::Result<Results> {
    image.validate()?;
    let tags: Vec<_> = languages
        .iter()
        .map(|tag| CString::new(*tag))
        .collect::<Result<_, _>>()?;
    let pointers: Vec<_> = tags.iter().map(|tag| tag.as_ptr()).collect();
    let mut results = Results::default();
    let mut message = [0; 512];
    // SAFETY: Dimensions and slice length are validated. Tags, pixels, exclusive
    // results and message storage outlive this synchronous call and its callbacks.
    let ok = unsafe {
        crisp_vision_run(
            image.pixels.as_ptr(),
            image.width,
            image.height,
            image.stride,
            barcodes,
            pointers.as_ptr(),
            pointers.len(),
            (&raw mut results).cast(),
            receive,
            message.as_mut_ptr(),
            message.len(),
        )
    };
    if !ok {
        // SAFETY: message is zero-initialized and vision.m writes with bounded snprintf.
        let error = unsafe { CStr::from_ptr(message.as_ptr()) };
        return Err(io::Error::other(error.to_string_lossy().into_owned()));
    }
    Ok(results)
}

/// Recognize text in reading order. Empty language hints select automatic
/// detection on macOS 14+, otherwise Simplified/Traditional Chinese and English.
pub fn recognize_text(image: BgraImageRef<'_>, languages: &[&str]) -> io::Result<Vec<OcrSpan>> {
    drop(take_geometry());
    let Results {
        mut spans,
        geometry,
        ..
    } = run(image, languages, false)?;
    GEOMETRY.with(|g| g.replace(geometry));
    crate::table::sort_reading_order(&mut spans);
    Ok(spans)
}

/// Return each decoded textual payload, including multiple codes in one frame.
pub fn detect_barcodes(image: BgraImageRef<'_>) -> io::Result<Vec<QrPayload>> {
    Ok(run(image, &[], true)?.codes)
}

// SAFETY: Matches apple_translate.swift. No pointers escape this synchronous call.
unsafe extern "C" {
    fn crisp_apple_translate(
        source: *const c_char,
        target: *const c_char,
        text: *const c_char,
        fallback: *const c_char,
        output: *mut u8,
        capacity: usize,
        length: *mut usize,
    ) -> i32;
}

pub(crate) fn apple_translation(
    source: Option<&str>,
    target: &str,
    text: Option<&str>,
) -> io::Result<String> {
    let source = source.map(CString::new).transpose()?;
    let fallback = if let Some(s) = text {
        crate::translate::guess_language(s)
    } else if target.starts_with("en") {
        "zh-Hans"
    } else {
        "en"
    };
    let fallback = CString::new(fallback)?;
    let target = CString::new(target)?;
    let input = text.map(CString::new).transpose()?;
    let mut output = vec![0; if text.is_some() { 1 << 20 } else { 1 }];
    let mut len = 0;
    // SAFETY: All strings stay alive and NUL-terminated. Swift copies the input
    // before starting a task and bounds writes to this exclusively owned buffer.
    let status = unsafe {
        crisp_apple_translate(
            source.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            target.as_ptr(),
            input.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            fallback.as_ptr(),
            output.as_mut_ptr(),
            output.len(),
            &mut len,
        )
    };
    match status {
        0 => {
            output.truncate(len);
            String::from_utf8(output).map_err(|_| io::ErrorKind::InvalidData.into())
        }
        1 => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "NeedsUserGesture: download offline languages in System Settings → General → Language & Region → Translation Languages",
        )),
        2 => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Unsupported Apple translation pair or macOS version",
        )),
        -2 => Err(io::ErrorKind::TimedOut.into()),
        _ => Err(io::Error::other("Apple translation failed")),
    }
}

// SAFETY: Matches http_macos.m, which never lends pointers to the delegate.
unsafe extern "C" {
    fn crisp_translate_https(
        url: *const c_char,
        auth: *const c_char,
        body: *const c_char,
        timeout: f64,
        output: *mut u8,
        capacity: usize,
        len: *mut usize,
    ) -> i32;
}

pub(crate) fn https(
    url: &str,
    auth: Option<&str>,
    body: &str,
    timeout: std::time::Duration,
) -> io::Result<(u16, Vec<u8>)> {
    let url = CString::new(url)?;
    let auth = auth.map(CString::new).transpose()?;
    let body = CString::new(body)?;
    let mut data = vec![0; crate::http_translate::LIMIT];
    let mut len = 0;
    // SAFETY: All input strings are NUL-terminated and kept alive for this call.
    // Native code only copies a bounded response on synchronous completion.
    let status = unsafe {
        crisp_translate_https(
            url.as_ptr(),
            auth.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            body.as_ptr(),
            timeout.as_secs_f64(),
            data.as_mut_ptr(),
            data.len(),
            &mut len,
        )
    };
    match status {
        100..=599 => {
            data.truncate(len);
            Ok((status as u16, data))
        }
        -2 => Err(io::ErrorKind::TimedOut.into()),
        _ => Err(io::Error::other("translation HTTPS request failed")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PiiKind, detect_pii, extract_table};
    use memmap2::MmapMut;

    // SAFETY: Link-only declarations, no symbols exposed to Rust.
    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {}
    // SAFETY: Link-only declaration for the QR generator.
    #[link(name = "CoreImage", kind = "framework")]
    unsafe extern "C" {}

    // SAFETY: Matches the test-only renderer in tests/fixtures.m.
    #[link(name = "crisp_vision_fixtures", kind = "static")]
    unsafe extern "C" {
        fn crisp_vision_fixture(
            pixels: *mut u8,
            width: usize,
            height: usize,
            stride: usize,
            qr: bool,
        ) -> bool;
    }

    const WIDTH: u32 = 1400;
    const HEIGHT: u32 = 820;
    const STRIDE: u32 = WIDTH * 4 + 32;

    fn fixture(qr: bool) -> MmapMut {
        let mut pixels = MmapMut::map_anon((HEIGHT * STRIDE) as usize).unwrap();
        // SAFETY: The exclusive mapping has exactly HEIGHT rows of STRIDE bytes.
        // The renderer releases its bitmap context before returning.
        let ok = unsafe {
            crisp_vision_fixture(
                pixels.as_mut_ptr(),
                WIDTH as usize,
                HEIGHT as usize,
                STRIDE as usize,
                qr,
            )
        };
        assert!(ok);
        pixels
    }

    #[test]
    fn vision_bounds_invert_and_clip_both_edges() {
        assert_eq!(
            top_left(0.25, 0.75, 0.5, 0.125),
            Some((0.25, 0.125, 0.5, 0.125))
        );
        assert_eq!(
            top_left(-0.25, -0.25, 0.5, 0.5),
            Some((0.0, 0.75, 0.25, 0.25))
        );
        assert_eq!(
            top_left(0.75, 0.75, 0.5, 0.5),
            Some((0.75, 0.0, 0.25, 0.25))
        );
        assert!(top_left(1.0, 0.0, 0.1, 0.2).is_none());
    }

    #[test]
    fn live_vision_reads_bilingual_table_in_top_left_order_and_finds_pii() {
        let pixels = fixture(false);
        let image = BgraImageRef::new(WIDTH, HEIGHT, STRIDE, &pixels).unwrap();
        let spans = recognize_text(image, &["zh-Hans", "zh-Hant", "en-US"]).unwrap();
        assert!(spans.iter().all(OcrSpan::is_usable), "{spans:?}");
        let lookup = |word: &str| {
            spans
                .iter()
                .find(|s| s.text.eq_ignore_ascii_case(word))
                .unwrap_or_else(|| panic!("missing {word:?} in {spans:?}"))
        };
        let top = lookup("Project");
        let bottom = lookup("Status");
        assert!(
            (top.y - 0.065).abs() < 0.035 && (bottom.y - 0.85).abs() < 0.035,
            "{spans:?}"
        );
        assert!((top.x - 0.057).abs() < 0.025 && (lookup("城市名称").x - 0.5).abs() < 0.025);
        assert_eq!(spans.first(), Some(top));
        assert_eq!(spans.last(), Some(lookup("Ready")));
        let hits = detect_pii(&spans);
        assert!(
            hits.iter().any(|hit| hit.kind == PiiKind::Email
                && hit.matched_value.eq_ignore_ascii_case("alice@example.com")
                && hit.x > 0.45
                && (0.39..0.5).contains(&hit.y)),
            "{spans:?} {hits:?}"
        );
        let table = extract_table(&spans).unwrap_or_else(|| panic!("{spans:?}"));
        assert_eq!(
            table.to_tsv().to_lowercase(),
            "project\t城市名称\nemail\talice@example.com\nstatus\tready"
        );
    }

    #[test]
    fn live_vision_keeps_table_boxes_during_offline_translation() {
        let pixels = fixture(false);
        let image = BgraImageRef::new(WIDTH, HEIGHT, STRIDE, &pixels).unwrap();
        let spans = recognize_text(image, &["zh-Hans", "en-US"]).unwrap();
        let translated =
            crate::translate_paragraphs(&spans, &crate::OfflineGlossaryProvider, None, "zh")
                .unwrap();
        let source = spans
            .iter()
            .find(|s| s.text.eq_ignore_ascii_case("Project"))
            .unwrap();
        let result = translated
            .blocks
            .iter()
            .find(|b| b.original == source.text)
            .unwrap();
        assert_eq!(result.translated, "项目");
        assert_eq!(
            (result.x, result.y, result.w, result.h),
            (source.x, source.y, source.w, source.h)
        );
        assert!(crate::extract_math(&spans).is_empty());
    }

    #[test]
    fn live_vision_selects_languages_when_no_hints_are_supplied() {
        let pixels = fixture(false);
        let image = BgraImageRef::new(WIDTH, HEIGHT, STRIDE, &pixels).unwrap();
        let spans = recognize_text(image, &[]).unwrap();
        assert!(
            spans.iter().any(|s| s.text.eq_ignore_ascii_case("Project")),
            "{spans:?}"
        );
    }

    #[test]
    fn live_vision_decodes_two_qr_codes_and_wifi_credentials() {
        let pixels = fixture(true);
        let image = BgraImageRef::new(WIDTH, HEIGHT, STRIDE, &pixels).unwrap();
        let codes = detect_barcodes(image).unwrap();
        assert_eq!(codes.len(), 2, "{codes:?}");
        assert!(
            codes.iter().all(|code| code.kind == BarcodeKind::Qr),
            "{codes:?}"
        );
        let wifi = codes
            .iter()
            .find(|c| c.raw == "WIFI:T:WPA;S:CrispNet;P:s3cret99;;")
            .unwrap();
        assert_eq!(
            wifi.parsed,
            QrContent::Wifi {
                ssid: "CrispNet".into(),
                password: "s3cret99".into(),
                security: "WPA".into(),
                hidden: false,
            }
        );
        assert!(wifi.x < 0.1 && wifi.y < 0.14);
        assert!(codes.iter().any(|c| c.parsed
            == QrContent::Url("https://example.com/crisp".into())
            && c.x > 0.55
            && c.y > 0.4));
    }
}
