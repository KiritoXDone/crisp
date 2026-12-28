//! Fixed wire fixtures are independent of the production postcard encoder.
use crisp_core::{
    ClipboardProjectionMode, EventId, Generation, PointI32, RectI32, SessionId, SizeU32, SnapshotId,
};
use crisp_ipc::*;
use std::io::ErrorKind;

fn frame(message: Message) -> Frame {
    Frame {
        request_id: 17,
        session_id: SessionId(23),
        message,
    }
}

fn wire(tag: u16, body: &[u8]) -> Vec<u8> {
    let mut bytes = Envelope {
        version: 1,
        kind: tag,
        request_id: 17,
        session_id: 23,
        payload_len: body.len() as u32,
    }
    .encode()
    .to_vec();
    bytes.extend_from_slice(body);
    bytes
}

#[track_caller]
fn roundtrip(message: Message) -> Vec<u8> {
    let expected = frame(message);
    let mut bytes = Vec::new();
    expected.write(&mut bytes).unwrap();
    assert_eq!(Frame::read(bytes.as_slice()).unwrap(), expected);
    bytes
}

#[track_caller]
fn golden(tag: u16, message: Message, body: &[u8]) {
    assert_eq!(roundtrip(message), wire(tag, body), "tag {tag}");
    let mut trailing = body.to_vec();
    trailing.push(0);
    assert_eq!(
        Frame::read(&wire(tag, &trailing)[..]).unwrap_err().kind(),
        ErrorKind::InvalidData,
        "accepted trailing bytes on tag {tag}"
    );
}

// Bypass Message::encode to exercise the receiving side independently.
#[track_caller]
fn reject<T: serde::Serialize>(tag: u16, dto: T, wrap: impl FnOnce(T) -> Message) {
    let body = postcard::to_stdvec(&dto).unwrap();
    assert!(HEADER_LEN + body.len() <= MAX_FRAME);
    assert_eq!(
        Frame::read(&wire(tag, &body)[..]).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    let mut output = Vec::new();
    assert_eq!(
        frame(wrap(dto)).write(&mut output).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert!(output.is_empty());
}

#[test]
fn original_v1_tags_and_payloads_are_unchanged() {
    let mut desc = probe::descriptor(Generation(1));
    desc.width = 2;
    desc.height = 3;
    desc.stride = 8;
    desc.byte_len = 24;
    golden(1, Message::Hello(128), &[128, 1]);
    golden(2, Message::Negotiated(250), &[250, 1]);
    golden(3, Message::CaptureRequest, &[]);
    golden(
        4,
        Message::SnapshotReady(desc),
        &[1, 1, 2, 3, 8, 24, 0, 0, 0, 0, 1, 1, 0],
    );
    golden(5, Message::SnapshotMapped(desc.key()), &[1, 1]);
    golden(6, Message::SnapshotReleased(desc.key()), &[1, 1]);
    golden(7, Message::Cancel, &[]);
    golden(8, Message::Error(ErrorCode::PermissionDenied), &[1]);
    golden(9, Message::WorkerExited(7), &[7]);
    golden(10, Message::Ping, &[]);
    golden(11, Message::Pong, &[]);
    golden(12, Message::StatusRequest, &[]);
    golden(13, Message::StatusResponse(Status::default()), &[0; 9]);
    golden(14, Message::Shutdown, &[]);
    golden(15, Message::Activate, &[]);
    golden(16, Message::Clip, &[]);
    golden(17, Message::Mcp, &[]);
    golden(18, Message::MemoryPressure, &[]);
}

fn window() -> WindowCandidateDto {
    WindowCandidateDto {
        id: 9,
        bounds: RectI32 {
            origin: PointI32 { x: -1, y: 2 },
            size: SizeU32 {
                width: 3,
                height: 4,
            },
        },
        title: "W".into(),
    }
}

fn pin() -> PinOpenDto {
    PinOpenDto {
        pin_id: 9,
        title: "P".into(),
        snapshot_desc: None,
        text_snippet: Some("t".into()),
        qr_payloads: vec![],
    }
}

#[test]
fn capture_and_pin_tags() {
    golden(
        19,
        Message::CaptureWithMode(CaptureMode::DelayedMs(300)),
        &[3, 0xac, 2],
    );
    golden(
        20,
        Message::OverlayOpen {
            display_count: 2,
            mode: CaptureMode::AllMonitors,
            windows: vec![window()],
        },
        &[2, 2, 1, 9, 1, 4, 3, 4, 1, b'W'],
    );
    golden(
        21,
        Message::OverlayCommit(OverlayCommitDto {
            display_id: SnapshotId(5),
            crop: window().bounds,
            action: CaptureCommitAction::SavePng(Some("s".into())),
            sanitized_png_path: Some("p".into()),
            annotation_summary: None,
        }),
        &[5, 1, 4, 3, 4, 2, 1, 1, b's', 1, 1, b'p', 0],
    );
    golden(
        22,
        Message::OverlayResult(OverlayResultDto {
            event_id: Some(EventId(42)),
            saved_path: None,
            pasted_path: Some("p".into()),
            message: "ok".into(),
        }),
        &[1, 42, 0, 1, 1, b'p', 2, b'o', b'k'],
    );
    golden(23, Message::PinOpen(pin()), &[9, 1, b'P', 0, 1, 1, b't', 0]);
    golden(24, Message::PinClose(128), &[0x80, 1]);
    golden(25, Message::OverlayCancel, &[]);
    golden(26, Message::OverlayClosed, &[]);
}

const CURSOR: HistoryCursorDto = HistoryCursorDto {
    quality: 2,
    uses: 3,
    recency: 4,
    id: EventId(5),
};

fn search() -> HistorySearchDto {
    HistorySearchDto {
        query: "图".into(),
        substring: true,
        favorites_only: false,
        tag: Some("t".into()),
        folder_id: Some(3),
        limit: 256,
        cursor: Some(CURSOR),
    }
}

fn page() -> HistorySearchResultsDto {
    HistorySearchResultsDto {
        hits: vec![HistoryHitDto {
            event_id: EventId(5),
            origin: HistoryOriginDto::Clipboard,
            timestamp_ms: -1,
            source_app: Some("a".into()),
            preview_text: "p".into(),
            format_names: vec!["f".into()],
            favorite: true,
            pinned: false,
            use_count: 3,
            has_image: true,
            thumbnail_path: Some("t".into()),
            ocr_highlights: vec![],
        }],
        next_cursor: Some(CURSOR),
        paused: false,
        total_events: 9,
    }
}

#[test]
fn history_and_clipboard_tags() {
    golden(27, Message::HistoryOpen, &[]);
    golden(
        28,
        Message::HistorySearch(search()),
        &[
            3, 0xe5, 0x9b, 0xbe, 1, 0, 1, 1, b't', 1, 6, 0x80, 2, 1, 4, 3, 8, 5,
        ],
    );
    golden(
        29,
        Message::HistorySearchResults(page()),
        &[
            1, 5, 1, 1, 1, 1, b'a', 1, b'p', 1, 1, b'f', 1, 0, 3, 1, 1, 1, b't', 0, 1, 4, 3, 8, 5,
            0, 9,
        ],
    );
    golden(
        30,
        Message::HistoryAction(HistoryActionDto::Paste {
            event_id: EventId(129),
            plain_text: true,
        }),
        &[0, 129, 1, 1],
    );
    golden(
        31,
        Message::HistoryActionResult(HistoryActionResultDto {
            ok: true,
            paused: false,
            message: "ok".into(),
        }),
        &[1, 0, 2, b'o', b'k'],
    );
    golden(32, Message::ClipboardStatusRequest, &[]);
    golden(
        33,
        Message::ClipboardStatusResponse(ClipboardStatusDto {
            total_events: 9,
            paused: false,
            smart_paste_owned: true,
            projection: ClipboardProjectionMode::Terminal,
            last_app: Some("a".into()),
        }),
        &[9, 0, 1, 1, 1, 1, b'a'],
    );
    golden(34, Message::HistoryClose, &[]);
    golden(35, Message::HistoryChanged, &[]);
    golden(36, Message::HistorySearchCancel, &[]);
}

fn vision() -> VisionResponseDto {
    VisionResponseDto {
        job_id: 5,
        spans: vec![OcrHighlightDto {
            text: "x".into(),
            x: 0.25,
            y: 0.5,
            w: 0.75,
            h: 0.5,
            confidence: 1.0,
        }],
        qrs: vec![QrDto {
            raw: "r".into(),
            kind: "q".into(),
            summary: "s".into(),
            x: 0.25,
            y: 0.5,
            w: 0.75,
            h: 0.5,
        }],
        pii_boxes: vec![PiiBoxDto {
            kind: "k".into(),
            preserved_label: Some("l".into()),
            x: 0.25,
            y: 0.5,
            w: 0.75,
            h: 0.5,
        }],
        markdown_table: Some("|".into()),
    }
}

#[test]
fn vision_tags() {
    golden(
        37,
        Message::VisionRequest {
            job_id: 5,
            kind: VisionJobKind::Full,
            languages: vec!["en".into()],
        },
        &[5, 4, 1, 2, b'e', b'n'],
    );
    let bounds = [0.25, 0.5, 0.75, 0.5].map(f64::to_le_bytes);
    let mut body = vec![5, 1, 1, b'x'];
    body.extend(bounds.as_flattened());
    body.extend(1.0f32.to_le_bytes());
    body.extend([1, 1, b'r', 1, b'q', 1, b's']);
    body.extend(bounds.as_flattened());
    body.extend([1, 1, b'k', 1, 1, b'l']);
    body.extend(bounds.as_flattened());
    body.extend([1, 1, b'|']);
    golden(38, Message::VisionResponse(vision()), &body);
    golden(39, Message::VisionCancel(5), &[5]);
    golden(
        40,
        Message::VisionError {
            job_id: 5,
            code: ErrorCode::Unsupported,
        },
        &[5, 2],
    );
}

#[test]
fn mcp_tags_keep_permissions_distinct() {
    golden(
        41,
        Message::McpGrant {
            capability: McpCapability::ScreenCapture,
            granted: true,
        },
        &[1, 1],
    );
    golden(
        41,
        Message::McpGrant {
            capability: McpCapability::ClipboardHistory,
            granted: false,
        },
        &[2, 0],
    );
    golden(
        42,
        Message::McpCall(McpCallDto {
            capability: McpCapability::ClipboardHistory,
            method: "get".into(),
            argument: Some("a".into()),
        }),
        &[2, 3, b'g', b'e', b't', 1, 1, b'a'],
    );
    golden(
        43,
        Message::McpCallResult(McpCallResultDto {
            ok: true,
            json_body: "{}".into(),
        }),
        &[1, 2, b'{', b'}'],
    );
    golden(44, Message::McpGrantRequest(McpCapability::Ocr), &[3]);
    for body in [&[4, 1][..], &[0, 2]] {
        assert_eq!(
            Frame::read(&wire(41, body)[..]).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}

#[test]
fn reject_invalid_coordinates_in_each_vision_collection() {
    for [x, y, w, h] in [
        [f64::NAN, 0.0, 0.5, 0.5],
        [0.0, f64::INFINITY, 0.5, 0.5],
        [0.0, -0.1, 0.5, 0.5],
        [0.0, 0.0, 0.0, 0.5],
        [0.0, 0.0, 0.5, 0.0],
        [0.0, 0.0, 0.5, -0.5],
        [0.0, 0.0, 1.0000001, 0.5],
        [0.6, 0.0, 0.5, 0.5],
        [0.0, 0.500002, 0.5, 0.5],
    ] {
        let mut result = vision();
        let s = &mut result.spans[0];
        (s.x, s.y, s.w, s.h) = (x, y, w, h);
        reject(38, result, Message::VisionResponse);
        let mut result = vision();
        let q = &mut result.qrs[0];
        (q.x, q.y, q.w, q.h) = (x, y, w, h);
        reject(38, result, Message::VisionResponse);
        let mut result = vision();
        let b = &mut result.pii_boxes[0];
        (b.x, b.y, b.w, b.h) = (x, y, w, h);
        reject(38, result, Message::VisionResponse);
    }
    let mut result = vision();
    result.spans[0].w += 0.0000005;
    result.pii_boxes[0].h += 0.0000005;
    roundtrip(Message::VisionResponse(result));
    for confidence in [f32::NAN, -0.1, 1.1] {
        let mut result = vision();
        result.spans[0].confidence = confidence;
        reject(38, result, Message::VisionResponse);
    }
}

#[test]
fn nested_metadata_cannot_bypass_validation() {
    let mut result = page();
    result.hits[0].ocr_highlights = vision().spans;
    result.hits[0].ocr_highlights[0].h = f64::NAN;
    reject(29, result, Message::HistorySearchResults);
    let mut image_pin = pin();
    image_pin.snapshot_desc = Some(probe::descriptor(Generation(1)));
    image_pin.qr_payloads = vision().qrs;
    roundtrip(Message::PinOpen(image_pin.clone()));
    image_pin.qr_payloads[0].x = -1.0;
    reject(23, image_pin.clone(), Message::PinOpen);
    image_pin.qr_payloads.clear();
    image_pin.snapshot_desc.as_mut().unwrap().stride = 0;
    reject(23, image_pin, Message::PinOpen);
}

#[test]
fn history_bounds_use_byte_lengths_and_limit_rows_and_formats() {
    for limit in [0, 257] {
        reject(
            28,
            HistorySearchDto { limit, ..search() },
            Message::HistorySearch,
        );
    }
    let mut at_limit = search();
    at_limit.limit = 1;
    at_limit.query = "图".repeat(341) + "a";
    roundtrip(Message::HistorySearch(at_limit.clone()));
    at_limit.query.push('a');
    reject(28, at_limit, Message::HistorySearch);
    let mut results = page();
    results.hits = vec![results.hits[0].clone(); 257];
    reject(29, results, Message::HistorySearchResults);
    let mut results = page();
    results.hits[0].format_names = vec![String::new(); MAX_FORMATS + 1];
    reject(29, results, Message::HistorySearchResults);
}

#[test]
fn overlay_and_vision_lists_are_bounded() {
    let overlay = |(display_count, mode, windows)| Message::OverlayOpen {
        display_count,
        mode,
        windows,
    };
    roundtrip(overlay((1, CaptureMode::Region, vec![window(); 512])));
    let mut overflow = window();
    overflow.bounds.origin.x = i32::MAX;
    let mut long_title = window();
    long_title.title = "w".repeat(MAX_WINDOW_TITLE_BYTES + 1);
    for windows in [vec![window(); 513], vec![overflow], vec![long_title]] {
        reject(20, (1, CaptureMode::Region, windows), overlay);
    }
    reject(20, (0, CaptureMode::FullMonitor, vec![]), overlay);
    reject(
        21,
        OverlayCommitDto {
            display_id: SnapshotId(5),
            crop: RectI32::default(),
            action: CaptureCommitAction::CopyImage,
            sanitized_png_path: None,
            annotation_summary: None,
        },
        Message::OverlayCommit,
    );
    reject(
        37,
        (
            5,
            VisionJobKind::Ocr,
            vec![String::new(); MAX_LANGUAGES + 1],
        ),
        |(job_id, kind, languages)| Message::VisionRequest {
            job_id,
            kind,
            languages,
        },
    );
    // A forged count can vastly exceed the actual frame length.
    let bogus = postcard::to_stdvec(&(5u64, VisionJobKind::Ocr, usize::MAX)).unwrap();
    assert_eq!(
        Frame::read(&wire(37, &bogus)[..]).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn frame_limit_includes_header_and_rejects_oversize_before_body_io() {
    assert_eq!((MAX_FRAME, HEADER_LEN, VERSION), (1 << 20, 24, 1));
    // One boolean and a three-byte postcard length prefix.
    let mut dto = McpCallResultDto {
        ok: true,
        json_body: format!("\"{}\"", "x".repeat(MAX_FRAME - HEADER_LEN - 6)),
    };
    let bytes = roundtrip(Message::McpCallResult(dto.clone()));
    assert_eq!(bytes.len(), MAX_FRAME);
    dto.json_body.push(' ');
    let mut output = vec![];
    assert_eq!(
        frame(Message::McpCallResult(dto))
            .write(&mut output)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    assert!(output.is_empty());
    let mut header = bytes[..HEADER_LEN].to_vec();
    header[20..].copy_from_slice(&((MAX_FRAME - HEADER_LEN + 1) as u32).to_le_bytes());
    assert_eq!(
        Frame::read(header.as_slice()).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
}
