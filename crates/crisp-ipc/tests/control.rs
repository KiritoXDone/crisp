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
    golden(123, Message::EvictWhenIdle, &[]);
    golden(124, Message::ShortcutRecorder { active: true }, &[1]);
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

#[test]
fn decorated_commits_keep_the_source_crop_and_only_allow_known_aspects() {
    let commit = OverlayCommitDto {
        display_id: SnapshotId(5),
        crop: window().bounds,
        action: CaptureCommitAction::CopyImage,
        sanitized_png_path: Some("p".into()),
        annotation_summary: None,
    };
    let decoration = SnapshotLayoutDto {
        generation: Generation(7),
        padded: true,
        aspect: crisp_core::AspectPreset::Ratio1x1,
    };
    let wrap = |(commit, decoration)| Message::SnapshotCommit { commit, decoration };
    let mut body = [5, 1, 4, 3, 4, 0, 1, 1, b'p', 0, 7, 1, 3];
    golden(133, wrap((commit.clone(), decoration)), &body);
    body[12] = 4;
    assert!(Frame::read(&wire(133, &body)[..]).is_err());
    reject(
        133,
        (
            commit.clone(),
            SnapshotLayoutDto {
                generation: Generation(0),
                ..decoration
            },
        ),
        wrap,
    );
    reject(
        133,
        (
            OverlayCommitDto {
                crop: RectI32::default(),
                ..commit
            },
            decoration,
        ),
        wrap,
    );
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
fn scoped_history_keeps_the_original_query_encoding() {
    for (code, scope) in [
        (0, HistoryScopeDto::Images),
        (1, HistoryScopeDto::Text),
        (2, HistoryScopeDto::Queue),
    ] {
        golden(
            134,
            Message::HistoryBrowse {
                scope,
                search: search(),
            },
            &[
                code, 3, 0xe5, 0x9b, 0xbe, 1, 0, 1, 1, b't', 1, 6, 0x80, 2, 1, 4, 3, 8, 5,
            ],
        );
        reject(
            134,
            (
                scope,
                HistorySearchDto {
                    limit: 0,
                    ..search()
                },
            ),
            |(scope, search)| Message::HistoryBrowse { scope, search },
        );
    }
}

#[test]
fn scoped_semantic_queries_have_a_bounded_private_request() {
    use crisp_core::HistoryCollection::*;
    for (code, collection) in [(0, All), (1, Images), (2, Text), (3, Favorites)] {
        golden(
            135,
            Message::HistorySemantic {
                collection,
                query: "图".into(),
                limit: 64,
            },
            &[code, 3, 0xe5, 0x9b, 0xbe, 64],
        );
    }
    for (query, limit) in [(" ", 64), ("a\0b", 64), ("x", 0), ("x", 257)] {
        reject(
            135,
            (Images, query.to_owned(), limit),
            |(collection, query, limit)| Message::HistorySemantic {
                collection,
                query,
                limit,
            },
        );
    }
}

#[test]
fn an_invalid_reply_does_not_damage_the_next_frame() {
    let good = frame(Message::HistorySearchResults(page()));
    let mut invalid = page().hits;
    invalid[0].format_names[0] = "bad\nlabel".into();
    let bad = frame(Message::ShelfState(invalid));
    let mut huge = page();
    huge.hits[0].preview_text = "x".repeat(MAX_PREVIEW_BYTES);
    huge.hits = vec![huge.hits[0].clone(); MAX_HITS];
    let mut bytes = Vec::new();
    for reply in [
        bad,
        frame(Message::HistorySearchResults(huge)),
        good.clone(),
    ] {
        reply.write_reply(&mut bytes).unwrap();
    }
    let mut input = bytes.as_slice();
    for _ in 0..2 {
        assert_eq!(
            Frame::read(&mut input).unwrap(),
            frame(Message::Error(ErrorCode::InvalidRequest))
        );
    }
    assert_eq!(Frame::read(&mut input).unwrap(), good);
    assert!(input.is_empty());

    // Once the header is on the wire, a failed write is a transport failure.
    let mut header = [0; HEADER_LEN];
    assert_eq!(
        good.write_reply(&mut header[..]).unwrap_err().kind(),
        ErrorKind::WriteZero
    );
    assert_eq!(Envelope::decode(header).unwrap().kind, 29);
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
        30,
        Message::HistoryAction(HistoryActionDto::CopyTransformed {
            event_id: EventId(129),
            transform: TextTransformKind::SingleLine,
        }),
        &[8, 129, 1, 11],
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
    golden(
        118,
        Message::ClipboardMonitorOffline {
            status: ClipboardStatusDto {
                total_events: 5,
                paused: false,
                smart_paste_owned: false,
                projection: ClipboardProjectionMode::ImageOnly,
                last_app: None,
            },
            disabled: true,
        },
        &[5, 0, 0, 0, 0, 1],
    );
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
    for event_id in [EventId(0), EventId(u64::MAX)] {
        reject(
            30,
            HistoryActionDto::CopyTransformed {
                event_id,
                transform: TextTransformKind::SingleLine,
            },
            Message::HistoryAction,
        );
    }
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

#[test]
fn file_export_and_grant_tags_precede_organization() {
    golden(45, Message::OcrFile("a".into()), &[1, b'a']);
    golden(129, Message::QrFile("b".into()), &[1, b'b']);
    golden(46, Message::PinFile("a".into()), &[1, b'a']);
    golden(47, Message::PinOpened(1), &[1]);
    golden(
        48,
        Message::ImportPng {
            path: "a".into(),
            action: CaptureCommitAction::Pin,
        },
        &[1, b'a', 3],
    );
    golden(
        49,
        Message::OverlayExport(CaptureCommitAction::RunOcr),
        &[4],
    );
    golden(50, Message::McpRevokeRequest(McpCapability::Ocr), &[3]);
    golden(
        51,
        Message::ExportApng {
            output: "a".into(),
            frame_ms: 10,
            frames: vec!["b".into()],
        },
        &[1, b'a', 10, 1, 1, b'b'],
    );
}

#[test]
fn history_organization_tags_and_transform_discriminants() {
    use HistoryOrgRequest::*;
    use HistoryOrgResponse::*;
    use TextTransformKind::*;

    let event_id = EventId(5);
    let request = |value, body: &[u8]| golden(52, Message::HistoryOrgRequest(value), body);
    request(ListFolders, &[0]);
    request(
        CreateFolder {
            parent_id: Some(3),
            name: "a".into(),
        },
        &[1, 1, 6, 1, b'a'],
    );
    request(DeleteFolder(2), &[2, 4]);
    request(
        MoveToFolder {
            event_id,
            folder_id: None,
        },
        &[3, 5, 0],
    );
    request(
        AddTag {
            event_id,
            tag: "a".into(),
        },
        &[4, 5, 1, b'a'],
    );
    request(
        RemoveTag {
            event_id,
            tag: "a".into(),
        },
        &[5, 5, 1, b'a'],
    );
    request(ListSnippets, &[6]);
    request(
        SetSnippet {
            event_id,
            shortcut: "s".into(),
        },
        &[7, 5, 1, b's'],
    );
    request(RemoveSnippet(event_id), &[8, 5]);
    request(GetTimeline(event_id), &[9, 5]);
    request(GetFormats(event_id), &[10, 5]);
    for (i, transform) in [
        Trim,
        PlainText,
        JsonPretty,
        JsonMinify,
        UrlEncode,
        UrlDecode,
        Base64Encode,
        Base64Decode,
        Uppercase,
        Lowercase,
        TitleCase,
        SingleLine,
    ]
    .into_iter()
    .enumerate()
    {
        request(
            ApplyTransform {
                event_id,
                transform,
            },
            &[11, 5, i as u8],
        );
    }
    request(QueueEnqueue(event_id), &[12, 5]);
    request(QueuePopNext, &[13]);
    request(QueueClear, &[14]);
    request(QueueStatus, &[15]);
    request(
        SemanticSearch {
            query: "a".into(),
            limit: 256,
        },
        &[16, 1, b'a', 128, 2],
    );
    request(ListTags, &[17]);

    let response = |value, body: &[u8]| golden(53, Message::HistoryOrgResponse(value), body);
    response(
        Folders(vec![FolderDto {
            id: 2,
            parent_id: Some(1),
            name: "f".into(),
        }]),
        &[0, 1, 4, 1, 2, 1, b'f'],
    );
    response(
        Snippets(vec![SnippetDto {
            event_id,
            shortcut: "s".into(),
            preview: "p".into(),
        }]),
        &[1, 1, 5, 1, b's', 1, b'p'],
    );
    response(
        Timeline(vec![TimelineNodeDto {
            event_id,
            provenance_parent_id: Some(EventId(2)),
            origin: HistoryOriginDto::Pin,
            timestamp_ms: -1,
            preview: "p".into(),
        }]),
        &[2, 1, 5, 1, 2, 2, 1, 1, b'p'],
    );
    response(
        Formats(vec![FormatDetailDto {
            platform: "w".into(),
            format_name: "f".into(),
            item_order: 2,
            transfer_semantics: "t".into(),
            byte_len: 128,
        }]),
        &[3, 1, 1, b'w', 1, b'f', 2, 1, b't', 128, 1],
    );
    response(
        Transformed {
            event_id,
            preview: "t".into(),
        },
        &[4, 5, 1, b't'],
    );
    response(Queue(vec![event_id, EventId(3)]), &[5, 2, 5, 3]);
    response(QueueNext(Some(event_id)), &[6, 1, 5]);
    response(SemanticHits(vec![]), &[7, 0]);
    response(Ack("ok".into()), &[8, 2, b'o', b'k']);
    response(Tags(vec![("x".into(), 300)]), &[9, 1, 1, b'x', 172, 2]);
}

#[test]
fn workspace_shelf_draw_and_studio_tags() {
    golden(
        54,
        Message::PinWorkspaceRequest(PinWorkspaceRequest::Save("x".into())),
        &[0, 1, b'x'],
    );
    golden(
        54,
        Message::PinWorkspaceRequest(PinWorkspaceRequest::Restore("x".into())),
        &[1, 1, b'x'],
    );
    golden(
        54,
        Message::PinWorkspaceRequest(PinWorkspaceRequest::List),
        &[2],
    );
    golden(
        55,
        Message::PinWorkspaceResponse(PinWorkspaceResponse::Workspaces(vec!["x".into()])),
        &[0, 1, 1, b'x'],
    );
    golden(
        55,
        Message::PinWorkspaceResponse(PinWorkspaceResponse::Ack("".into())),
        &[1, 0],
    );
    golden(56, Message::ShelfOpen, &[]);
    golden(57, Message::ShelfAdd(EventId(5)), &[5]);
    golden(58, Message::ShelfRemove(EventId(6)), &[6]);
    golden(59, Message::ShelfClear, &[]);
    golden(
        60,
        Message::ShelfState(page().hits),
        &[
            1, 5, 1, 1, 1, 1, b'a', 1, b'p', 1, 1, b'f', 1, 0, 3, 1, 1, 1, b't', 0,
        ],
    );
    golden(61, Message::FullScreenDrawOpen, &[]);
    golden(62, Message::FullScreenDrawClose, &[]);
    golden(
        63,
        Message::CollageOpen(vec![EventId(2), EventId(1)]),
        &[2, 2, 1],
    );
    golden(
        64,
        Message::CollageExport {
            paths: vec!["a".into(), "b".into()],
            layout: "h".into(),
            output: "o".into(),
        },
        &[2, 1, b'a', 1, b'b', 1, b'h', 1, b'o'],
    );
    golden(
        65,
        Message::SplitImageRequest {
            input: "a".into(),
            slices: 2,
            vertical: true,
            output_dir: "d".into(),
        },
        &[1, b'a', 2, 1, 1, b'd'],
    );
}

#[test]
fn scroll_and_recording_tags() {
    use RecordFormat::*;
    let region = window().bounds;
    golden(66, Message::ScrollCaptureStart(region), &[1, 4, 3, 4, 0]);
    assert_eq!(
        Frame::read(&wire(66, &[1, 4, 3, 4, 1])[..])
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    golden(67, Message::ScrollCaptureStop, &[]);
    golden(
        68,
        Message::ScrollCaptureStatus {
            frames: 3,
            height: 300,
            active: false,
            output_path: Some("s".into()),
        },
        &[3, 172, 2, 0, 1, 1, b's'],
    );
    for (i, format) in [Gif, Apng, Webp, Mp4H264, Mp4Hevc].into_iter().enumerate() {
        golden(
            69,
            Message::RecordStart {
                region,
                fps: 120,
                format,
                output_path: "o".into(),
            },
            &[1, 4, 3, 4, 120, i as u8, 1, b'o'],
        );
    }
    golden(
        70,
        Message::RecordStop {
            trim_start_ms: Some(10),
            trim_end_ms: Some(500),
        },
        &[1, 10, 1, 244, 3],
    );
    golden(
        71,
        Message::RecordStatus {
            active: true,
            frames: 5,
            duration_ms: 100,
            output_path: None,
        },
        &[1, 5, 100, 0],
    );
}

fn translation() -> TranslatedBlockDto {
    TranslatedBlockDto {
        source: "x".into(),
        translated: "y".into(),
        x: 0.25,
        y: 0.5,
        w: 0.75,
        h: 0.5,
    }
}

fn expression() -> MathExprDto {
    MathExprDto {
        latex: "x".into(),
        x: 0.25,
        y: 0.5,
        w: 0.75,
        h: 0.5,
    }
}

#[test]
fn translation_and_math_tags() {
    let bounds = [0.25, 0.5, 0.75, 0.5].map(f64::to_le_bytes);
    let mut expr = vec![1, 1, b'x'];
    expr.extend(bounds.as_flattened());
    let mut span = expr.clone();
    span.extend(1.0f32.to_le_bytes());
    let mut request = span.clone();
    request.extend([2, b'e', b'n', 1]);
    golden(
        72,
        Message::TranslateRequest {
            spans: vision().spans,
            target_lang: "en".into(),
            side_by_side: true,
        },
        &request,
    );
    let mut result = vec![1, 1, b'x', 1, b'y'];
    result.extend(bounds.as_flattened());
    result.extend([1, b'm']);
    golden(
        73,
        Message::TranslateResponse {
            blocks: vec![translation()],
            markdown: "m".into(),
        },
        &result,
    );
    golden(
        74,
        Message::MathRequest {
            spans: vision().spans,
        },
        &span,
    );
    golden(
        75,
        Message::MathResponse {
            expressions: vec![expression()],
        },
        &expr,
    );
}

fn rule() -> ActionRuleDto {
    ActionRuleDto {
        id: "a".into(),
        trigger: "t".into(),
        match_pattern: ".".into(),
        action: "x".into(),
        enabled: true,
    }
}

#[test]
fn settings_and_sync_tags() {
    golden(76, Message::SettingsOpen, &[]);
    golden(
        77,
        Message::SettingsRequest(SettingsRequest::ListActionRules),
        &[0],
    );
    golden(
        77,
        Message::SettingsRequest(SettingsRequest::SetActionRule(rule())),
        &[1, 1, b'a', 1, b't', 1, b'.', 1, b'x', 1],
    );
    golden(
        77,
        Message::SettingsRequest(SettingsRequest::RemoveActionRule("a".into())),
        &[2, 1, b'a'],
    );
    golden(
        78,
        Message::SettingsResponse(SettingsResponse::ActionRules(vec![rule()])),
        &[0, 1, 1, b'a', 1, b't', 1, b'.', 1, b'x', 1],
    );
    golden(
        78,
        Message::SettingsResponse(SettingsResponse::Ack("".into())),
        &[1, 0],
    );

    let id = "ab".repeat(32);
    let request = |value, body: &[u8]| golden(79, Message::SyncControlRequest(value), body);
    request(SyncControlRequest::Status, &[0]);
    request(SyncControlRequest::ListPeers, &[1]);
    request(
        SyncControlRequest::Pair {
            address: "a:1".into(),
        },
        &[2, 3, b'a', b':', b'1'],
    );
    request(
        SyncControlRequest::ConfirmSas {
            address: "a:1".into(),
            accepted: true,
        },
        &[3, 3, b'a', b':', b'1', 1],
    );
    request(
        SyncControlRequest::Unpair(id.clone()),
        &[&[4, 64][..], id.as_bytes()].concat(),
    );
    request(SyncControlRequest::SetEnabled(false), &[5, 0]);

    let response = |value, body: &[u8]| golden(80, Message::SyncControlResponse(value), body);
    response(
        SyncControlResponse::Status {
            enabled: true,
            device_id_hex: id.clone(),
            listen_addr: None,
            paired_count: 2,
            tailscale_available: true,
        },
        &[&[0, 1, 64][..], id.as_bytes(), &[0, 2, 1]].concat(),
    );
    response(
        SyncControlResponse::Peers(vec![SyncPeerDto {
            device_id_hex: id.clone(),
            name: "x".into(),
            address: "a:1".into(),
            via_tailscale: true,
            online: false,
            paired: true,
        }]),
        &[
            &[1, 1, 64][..],
            id.as_bytes(),
            &[1, b'x', 3, b'a', b':', b'1', 1, 0, 1],
        ]
        .concat(),
    );
    response(
        SyncControlResponse::SasPrompt {
            peer_id_hex: id.clone(),
            sas: "012345".into(),
        },
        &[&[2, 64][..], id.as_bytes(), b"\x06012345"].concat(),
    );
    response(SyncControlResponse::Ack("ok".into()), &[3, 2, b'o', b'k']);
}

#[test]
fn reject_bad_organization_metadata_and_nested_hits() {
    use HistoryOrgRequest::*;
    use HistoryOrgResponse::*;
    for request in [
        CreateFolder {
            parent_id: None,
            name: " ".into(),
        },
        DeleteFolder(-1),
        MoveToFolder {
            event_id: EventId(1),
            folder_id: Some(0),
        },
        AddTag {
            event_id: EventId(3),
            tag: "图".repeat(MAX_NAME_BYTES / 3 + 1),
        },
        SetSnippet {
            event_id: EventId(1),
            shortcut: "a\nb".into(),
        },
        QueueEnqueue(EventId(0)),
        SemanticSearch {
            query: "x".into(),
            limit: 0,
        },
        SemanticSearch {
            query: "x".into(),
            limit: 257,
        },
        SemanticSearch {
            query: "x".repeat(MAX_QUERY_BYTES + 1),
            limit: 1,
        },
    ] {
        reject(52, request, Message::HistoryOrgRequest);
    }
    for response in [
        Folders(vec![FolderDto {
            id: 1,
            parent_id: Some(1),
            name: "a".into(),
        }]),
        Snippets(vec![SnippetDto {
            event_id: EventId(2),
            shortcut: "".into(),
            preview: "".into(),
        }]),
        Timeline(vec![TimelineNodeDto {
            event_id: EventId(2),
            provenance_parent_id: Some(EventId(3)),
            origin: HistoryOriginDto::Capture,
            timestamp_ms: 0,
            preview: "".into(),
        }]),
        Formats(vec![FormatDetailDto {
            platform: "w".into(),
            format_name: "".into(),
            item_order: 0,
            transfer_semantics: "t".into(),
            byte_len: 0,
        }]),
        Transformed {
            event_id: EventId(2),
            preview: "x".repeat(MAX_PREVIEW_BYTES + 1),
        },
        Queue(vec![EventId(3); MAX_ORG_ITEMS + 1]),
        Tags(vec![("work".into(), 1); MAX_ORG_ITEMS + 1]),
        Tags(vec![(" ".into(), 1)]),
        Tags(vec![("tag\n".into(), 1)]),
        Tags(vec![("x".repeat(MAX_NAME_BYTES + 1), 1)]),
        Tags(vec![("work".into(), 0)]),
        QueueNext(Some(EventId(u64::MAX))),
        Ack("x".repeat(MAX_PREVIEW_BYTES + 1)),
    ] {
        reject(53, response, Message::HistoryOrgResponse);
    }
    let mut hits = page().hits;
    hits[0].ocr_highlights = vision().spans;
    hits[0].ocr_highlights[0].x = f64::NAN;
    reject(53, SemanticHits(hits.clone()), Message::HistoryOrgResponse);
    reject(60, hits, Message::ShelfState);
    reject(
        60,
        vec![page().hits.remove(0); MAX_HITS + 1],
        Message::ShelfState,
    );
}

#[test]
fn reject_bad_workspaces_shelf_and_studio_jobs() {
    reject(
        54,
        PinWorkspaceRequest::Restore("".into()),
        Message::PinWorkspaceRequest,
    );
    reject(
        55,
        PinWorkspaceResponse::Workspaces(vec!["x".repeat(MAX_NAME_BYTES + 1)]),
        Message::PinWorkspaceResponse,
    );
    reject(57, EventId(0), Message::ShelfAdd);
    reject(58, EventId(0), Message::ShelfRemove);
    reject(63, vec![EventId(1); MAX_HITS + 1], Message::CollageOpen);
    reject(63, vec![EventId(0)], Message::CollageOpen);
    for paths in [vec![], vec!["\0".into()], vec!["a".into(); MAX_HITS + 1]] {
        reject(
            64,
            (paths, "h".into(), "o".into()),
            |(paths, layout, output)| Message::CollageExport {
                paths,
                layout,
                output,
            },
        );
    }
    reject(
        65,
        ("a".into(), 0, true, "d".into()),
        |(input, slices, vertical, output_dir)| Message::SplitImageRequest {
            input,
            slices,
            vertical,
            output_dir,
        },
    );
}

#[test]
fn reject_invalid_scroll_and_recording_parameters() {
    let start = |(region, fps, format, output_path)| Message::RecordStart {
        region,
        fps,
        format,
        output_path,
    };
    let mut overflow = window().bounds;
    overflow.origin.y = i32::MAX;
    for rect in [RectI32::default(), overflow] {
        reject(66, (rect, false), |(region, _)| {
            Message::ScrollCaptureStart(region)
        });
        reject(69, (rect, 60, RecordFormat::Gif, "o".into()), start);
    }
    reject(
        68,
        (1, 2, false, Some("".into())),
        |(frames, height, active, output_path)| Message::ScrollCaptureStatus {
            frames,
            height,
            active,
            output_path,
        },
    );
    reject(
        69,
        (window().bounds, 0, RecordFormat::Mp4H264, "o".into()),
        start,
    );
    reject(
        69,
        (window().bounds, 1, RecordFormat::Apng, "o\n".into()),
        start,
    );
    for interval in [(Some(1), Some(1)), (Some(2), Some(1)), (None, Some(0))] {
        reject(70, interval, |(trim_start_ms, trim_end_ms)| {
            Message::RecordStop {
                trim_start_ms,
                trim_end_ms,
            }
        });
    }
    reject(
        71,
        (false, 0, 0, Some("p".repeat(MAX_PATH_BYTES + 1))),
        |(active, frames, duration_ms, output_path)| Message::RecordStatus {
            active,
            frames,
            duration_ms,
            output_path,
        },
    );
}

#[test]
fn reject_bad_translation_and_math_metadata() {
    let translate = |(spans, target_lang, side_by_side)| Message::TranslateRequest {
        spans,
        target_lang,
        side_by_side,
    };
    let translated = |(blocks, markdown)| Message::TranslateResponse { blocks, markdown };
    let mut spans = vision().spans;
    spans[0].confidence = f32::NAN;
    reject(72, (spans.clone(), "en".into(), true), translate);
    reject(74, spans, |spans| Message::MathRequest { spans });
    reject(72, (vision().spans, "".into(), false), translate);
    reject(73, (vec![], "m".repeat(MAX_TEXT_BYTES + 1)), translated);
    for w in [0.0, f64::NAN, f64::INFINITY, 0.9] {
        reject(
            73,
            (vec![TranslatedBlockDto { w, ..translation() }], "".into()),
            translated,
        );
        reject(75, vec![MathExprDto { w, ..expression() }], |expressions| {
            Message::MathResponse { expressions }
        });
    }
    reject(75, vec![expression(); MAX_SPANS + 1], |expressions| {
        Message::MathResponse { expressions }
    });
}

#[test]
fn reject_bad_settings_sync_identifiers_and_sas() {
    let bad = ActionRuleDto {
        match_pattern: "a".repeat(MAX_QUERY_BYTES + 1),
        ..rule()
    };
    reject(
        77,
        SettingsRequest::SetActionRule(bad.clone()),
        Message::SettingsRequest,
    );
    reject(
        78,
        SettingsResponse::ActionRules(vec![bad]),
        Message::SettingsResponse,
    );
    reject(
        78,
        SettingsResponse::ActionRules(vec![rule(); MAX_ACTION_RULES + 1]),
        Message::SettingsResponse,
    );
    for request in [
        SyncControlRequest::Pair { address: "".into() },
        SyncControlRequest::ConfirmSas {
            address: "x\n".into(),
            accepted: false,
        },
        SyncControlRequest::Unpair("z".repeat(64)),
    ] {
        reject(79, request, Message::SyncControlRequest);
    }
    for response in [
        SyncControlResponse::Status {
            enabled: false,
            device_id_hex: "a".repeat(63),
            listen_addr: None,
            paired_count: 0,
            tailscale_available: false,
        },
        SyncControlResponse::Peers(vec![
            SyncPeerDto {
                device_id_hex: "a".repeat(64),
                name: "x".into(),
                address: "x:1".into(),
                via_tailscale: false,
                online: false,
                paired: false,
            };
            MAX_SYNC_PEERS + 1
        ]),
        SyncControlResponse::SasPrompt {
            peer_id_hex: "a".repeat(64),
            sas: "12345a".into(),
        },
    ] {
        reject(80, response, Message::SyncControlResponse);
    }
}

#[test]
fn forged_counts_and_aggregate_oversize_are_rejected() {
    let count = postcard::to_stdvec(&usize::MAX).unwrap();
    // Sequence prefixes follow an inner discriminant for enum payloads.
    for (tag, variants) in [
        (53, &[0, 1, 2, 3, 5, 7][..]),
        (55, &[0]),
        (78, &[0]),
        (80, &[1]),
    ] {
        for &variant in variants {
            let body = [&[variant][..], &count].concat();
            assert_eq!(
                Frame::read(&wire(tag, &body)[..]).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
        }
    }
    for tag in [60, 63, 64, 72, 73, 74, 75] {
        assert_eq!(
            Frame::read(&wire(tag, &count)[..]).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }

    // Every field fits individually. The combined message cannot be sent.
    let mut output = vec![];
    let msg = Message::TranslateResponse {
        blocks: vec![
            TranslatedBlockDto {
                source: "s".repeat(MAX_PREVIEW_BYTES),
                ..translation()
            };
            64
        ],
        markdown: String::new(),
    };
    assert_eq!(
        frame(msg).write(&mut output).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert!(output.is_empty());
}

#[test]
fn pin_layout_preserves_negative_origins_and_checks_geometry() {
    let mut layout = PinLayoutDto {
        bounds: RectI32 {
            origin: PointI32 { x: -800, y: 50 },
            size: SizeU32 {
                width: 480,
                height: 320,
            },
        },
        zoom: 1.25,
        opacity: 0.75,
        click_through: false,
    };
    roundtrip(Message::PinLayout(layout));
    roundtrip(Message::PinRestore {
        pin: Box::new(pin()),
        layout,
    });
    layout.zoom = f32::NAN;
    reject(87, layout, Message::PinLayout);
    layout.zoom = 1.;
    layout.bounds.origin.y = i32::MAX;
    reject(88, (Box::new(pin()), layout), |(pin, layout)| {
        Message::PinRestore { pin, layout }
    });
}

fn file_pin() -> PinFileDto {
    PinFileDto {
        path: if cfg!(windows) { r"C:\a" } else { "/a" }.into(),
        file_name: "a".into(),
        byte_len: 128,
    }
}

#[test]
fn snowair_wire_tags_and_inner_discriminants() {
    golden(96, Message::UiPreferencesRequest, &[]);
    golden(89, Message::CaptureRecall { offset: 255 }, &[255, 1]);
    golden(90, Message::QuickTranslateCapture, &[]);
    for (index, page_size) in [
        PdfPageSizeDto::FitImage,
        PdfPageSizeDto::A4,
        PdfPageSizeDto::Letter,
    ]
    .into_iter()
    .enumerate()
    {
        golden(
            91,
            Message::ExportPdfRequest {
                inputs: vec!["a".into()],
                output: "b".into(),
                page_size,
                split_tall_height: Some(128),
            },
            &[1, 1, b'a', 1, b'b', index as u8, 1, 128, 1],
        );
    }
    let file_body: &[u8] = if cfg!(windows) {
        b"\x04C:\\a\x01a\x80\x01"
    } else {
        b"\x02/a\x01a\x80\x01"
    };
    golden(92, Message::PinOpenFile(file_pin()), file_body);
    roundtrip(Message::ExportPdfRequest {
        inputs: vec!["a.png".into(); 256],
        output: "book.pdf".into(),
        page_size: PdfPageSizeDto::A4,
        split_tall_height: None,
    });
    roundtrip(Message::UpdateUiPreferences(UiPreferencesDto {
        hidden_tools: (0..32).map(|n| format!("tool{n}")).collect(),
        ..Default::default()
    }));
}

#[test]
fn ui_preferences_keep_v1_indices_and_accept_an_optional_language() {
    for (index, theme) in [
        UiThemeDto::System,
        UiThemeDto::Light,
        UiThemeDto::Dark,
        UiThemeDto::RicePaper,
        UiThemeDto::DistantHills,
    ]
    .into_iter()
    .enumerate()
    {
        for (code, language) in [
            UiLanguageDto::System,
            UiLanguageDto::ZhCn,
            UiLanguageDto::En,
        ]
        .into_iter()
        .enumerate()
        {
            let prefs = UiPreferencesDto {
                theme,
                history_card_layout: true,
                hidden_tools: vec!["pen".into()],
                language,
                ..Default::default()
            };
            let body = [index as u8, 1, 1, 3, b'p', b'e', b'n', code as u8];
            for (tag, message) in [
                (93, Message::UpdateUiPreferences(prefs.clone())),
                (94, Message::UiPreferencesState(prefs)),
            ] {
                if language == UiLanguageDto::System {
                    assert_eq!(roundtrip(message.clone()), wire(tag, &body[..7]));
                    assert_eq!(Frame::read(&wire(tag, &body)[..]).unwrap(), frame(message));
                } else {
                    golden(tag, message, &body);
                }
            }
        }
    }
}

#[test]
fn snap_mode_extends_the_v1_preferences_without_changing_default_frames() {
    let v1 = [0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
    for (mode, suffix) in [
        (UiSnapMode::Smart, &[][..]),
        (UiSnapMode::Window, &[1]),
        (UiSnapMode::Off, &[2]),
    ] {
        let mut prefs = UiPreferencesDto::default();
        prefs.controls.setup_complete = true;
        prefs.controls.snap_mode = mode;
        let body = [v1.as_slice(), suffix].concat();
        golden(93, Message::UpdateUiPreferences(prefs.clone()), &body);
        golden(94, Message::UiPreferencesState(prefs), &body);
    }
    for body in [
        &v1[..11],
        &[v1.as_slice(), &[0]].concat(),
        &[v1.as_slice(), &[3]].concat(),
        &[v1.as_slice(), &[128]].concat(),
        &[v1.as_slice(), &[129, 0]].concat(),
        &[v1.as_slice(), &[2, 1]].concat(),
    ] {
        assert_eq!(
            Frame::read(&wire(94, body)[..]).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}

#[test]
fn toolbar_and_window_bindings_are_bounded_and_do_not_alias_commands() {
    let mut prefs = UiPreferencesDto::default();
    prefs.controls.setup_complete = true;
    prefs.controls.pause_on_start = true;
    prefs.controls.toolbar = vec![
        ("copy".into(), ToolbarPosition::Menu),
        ("Arrow".into(), ToolbarPosition::Hidden),
    ];
    prefs.controls.shortcuts = vec![
        ("capture.copy".into(), Some("mod-shift-s".into())),
        ("history.paste".into(), None),
    ];
    roundtrip(Message::UpdateUiPreferences(prefs.clone()));
    roundtrip(Message::UiPreferencesState(prefs.clone()));
    let mut aliases = prefs.clone();
    aliases.controls.shortcuts[0].1 = Some("mod-shift-s || mod-k mod-s || f7 || f8".into());
    roundtrip(Message::UiPreferencesState(aliases.clone()));
    for malformed in ["f1 || f2 || f3 || f4 || f5", "f1 || ", "f1 || \t", " || f2"] {
        aliases.controls.shortcuts[0].1 = Some(malformed.into());
        assert!(aliases.validate().is_err());
    }
    golden(116, Message::WelcomeOpen, &[]);
    let mut bad = prefs.clone();
    bad.controls
        .toolbar
        .push(("copy".into(), ToolbarPosition::Bar));
    assert!(bad.validate().is_err());
    bad = prefs.clone();
    bad.controls.shortcuts.push(("capture.copy".into(), None));
    assert!(bad.validate().is_err());
    prefs.controls.shortcuts = (0..crisp_ipc::MAX_WINDOW_SHORTCUTS)
        .map(|i| (i.to_string(), None))
        .collect();
    roundtrip(Message::UpdateUiPreferences(prefs.clone()));
    prefs.controls.shortcuts.push(("extra".into(), None));
    assert!(prefs.validate().is_err());
}

#[test]
fn batch_png_paths_and_scaling_are_bounded() {
    let request = |(inputs, output_dir, scale)| Message::ExportBatchPngs {
        inputs,
        output_dir,
        scale,
    };
    let valid = (
        vec!["a".to_owned()],
        "b".to_owned(),
        BatchScaleDto::Percent(50),
    );
    golden(95, request(valid.clone()), &[1, 1, b'a', 1, b'b', 1, 50]);
    for scale in [
        BatchScaleDto::Percent(0),
        BatchScaleDto::Percent(101),
        BatchScaleDto::MaxDimension(0),
    ] {
        reject(95, (valid.0.clone(), valid.1.clone(), scale), request);
    }
    reject(
        95,
        (vec!["a".into(); MAX_BATCH_INPUTS + 1], valid.1, valid.2),
        request,
    );
}

#[test]
fn snowair_rejects_invalid_metadata_in_both_directions() {
    reject(89, 256_u16, |offset| Message::CaptureRecall { offset });
    for (inputs, output, split) in [
        (vec![], "out", None),
        (vec!["p".to_string(); 257], "out", None),
        (vec!["\0".into()], "out", None),
        (vec!["p".into()], " ", None),
        (vec!["p".into()], "out", Some(0_u32)),
    ] {
        reject(
            91,
            (inputs, output.to_owned(), PdfPageSizeDto::Letter, split),
            |(inputs, output, page_size, split_tall_height)| Message::ExportPdfRequest {
                inputs,
                output,
                page_size,
                split_tall_height,
            },
        );
    }
    for pin in [
        PinFileDto {
            file_name: "".into(),
            ..file_pin()
        },
        PinFileDto {
            file_name: "different".into(),
            ..file_pin()
        },
        PinFileDto {
            path: "a".into(),
            ..file_pin()
        },
        PinFileDto {
            path: "/\0/a".into(),
            ..file_pin()
        },
    ] {
        reject(92, pin, Message::PinOpenFile);
    }
    for hidden_tools in [
        vec!["a".into(); 33],
        vec![" ".into()],
        vec!["bad\n".into()],
        vec!["a".repeat(MAX_NAME_BYTES + 1)],
    ] {
        let prefs = UiPreferencesDto {
            hidden_tools,
            ..Default::default()
        };
        reject(93, prefs.clone(), Message::UpdateUiPreferences);
        reject(94, prefs, Message::UiPreferencesState);
    }
    for (tag, bytes) in [
        (91, &[0xff, 0xff, 0x7f][..]),
        (93, &[0, 0, 0xff, 0xff, 0x7f]),
        (94, &[5, 0, 0]),
        (93, &[0, 0, 0, 3]),
        (94, &[0, 0, 0, 0, 0]),
        (94, &[0, 0, 0, 0x80]),
    ] {
        assert_eq!(
            Frame::read(&wire(tag, bytes)[..]).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}

#[test]
fn one_way_translation_keys_are_redacted_bounded_and_routed_separately() {
    let key = TranslationKeyDto {
        provider: "deepl".into(),
        endpoint: "https://a/translate".into(),
        model: None,
        key: "api-test".into(),
    };
    golden(
        126,
        Message::TranslationKey(key.clone()),
        b"\x05deepl\x13https://a/translate\0\x08api-test",
    );
    assert!(!format!("{:?}", frame(Message::TranslationKey(key.clone()))).contains("api-test"));
    for bad in [
        "".into(),
        "no spaces".into(),
        "a\nb".into(),
        "x".repeat(8193),
    ] {
        reject(
            126,
            TranslationKeyDto {
                key: bad,
                ..key.clone()
            },
            Message::TranslationKey,
        );
    }
    reject(
        126,
        TranslationKeyDto {
            provider: "auto".into(),
            ..key
        },
        Message::TranslationKey,
    );
}

#[test]
fn first_translation_roundtrips_the_bounded_request_and_only_two_choices() {
    let mut input = TranslationInputDto {
        spans: vec![],
        target_lang: "en".into(),
        side_by_side: true,
    };
    golden(
        130,
        Message::TranslationChoiceRequired(input.clone()),
        &[0, 2, b'e', b'n', 1],
    );
    for (id, choice) in [
        (0, FirstTranslationChoice::Offline),
        (1, FirstTranslationChoice::Bilibili),
    ] {
        golden(
            131,
            Message::TranslateFirst {
                input: input.clone(),
                choice,
            },
            &[0, 2, b'e', b'n', 1, id],
        );
    }
    assert!(Frame::read(&wire(131, &[0, 2, b'e', b'n', 1, 2])[..]).is_err());
    input.spans = vision().spans;
    roundtrip(Message::TranslationChoiceRequired(input.clone()));
    roundtrip(Message::TranslationPackRequired(input.clone()));
    let mut unsupported = input.clone();
    unsupported.target_lang = "fr".into();
    reject(132, unsupported, Message::TranslationPackRequired);
    input.spans[0].confidence = f32::NAN;
    reject(132, input.clone(), Message::TranslationPackRequired);
    reject(130, input.clone(), Message::TranslationChoiceRequired);
    let choice = FirstTranslationChoice::Offline;
    reject(131, (input, choice), |(input, choice)| {
        Message::TranslateFirst { input, choice }
    });
}

#[test]
fn translation_settings_are_bounded_and_additive() {
    golden(97, Message::TranslationStatus, &[]);
    golden(
        98,
        Message::TranslationConfig(TranslationSettingsDto::default()),
        &[0; 7],
    );
    golden(
        99,
        Message::TranslateWithProvider {
            spans: vec![],
            target_lang: "en".into(),
            side_by_side: false,
            provider: "auto".into(),
        },
        b"\0\x02en\0\x04auto",
    );
    golden(
        98,
        Message::TranslationConfig(TranslationSettingsDto {
            endpoint: Some(String::new()),
            model: Some(String::new()),
            api_key_env: Some(String::new()),
            pack_dir: Some(String::new()),
            ..Default::default()
        }),
        &[0, 0, 1, 0, 1, 0, 0, 1, 0, 1, 0],
    );
    golden(100, Message::TranslationInfo("{}".into()), b"\x02{}");
    golden(101, Message::TranslationError("no".into()), b"\x02no");
    for options in [
        TranslationSettingsDto {
            provider: Some(String::new()),
            ..Default::default()
        },
        TranslationSettingsDto {
            api_key_env: Some("  ".into()),
            ..Default::default()
        },
        TranslationSettingsDto {
            api_key_file: Some("/key".into()),
            api_key_env: Some("VAR".into()),
            ..Default::default()
        },
        TranslationSettingsDto {
            endpoint: Some("http://localhost/\r\n".into()),
            ..Default::default()
        },
        TranslationSettingsDto {
            model: Some("m".repeat(257)),
            ..Default::default()
        },
    ] {
        reject(98, options, Message::TranslationConfig);
    }
}

fn record_options() -> RecordStartOptionsDto {
    RecordStartOptionsDto {
        region: window().bounds,
        fps: 60,
        format: RecordFormat::Mp4H264,
        output_path: Some("o".into()),
        countdown_secs: 10,
        preview_before_save: false,
        capture_audio: true,
    }
}

#[test]
fn recording_pause_countdown_and_options_tags() {
    golden(102, Message::RecordPause, &[]);
    golden(103, Message::RecordResume, &[]);
    golden(
        104,
        Message::RecordPausedState {
            paused: true,
            countdown_secs: 0,
            duration_ms: 300,
        },
        &[1, 0, 172, 2],
    );
    golden(
        104,
        Message::RecordPausedState {
            paused: false,
            countdown_secs: 10,
            duration_ms: 0,
        },
        &[0, 10, 0],
    );
    golden(
        105,
        Message::RecordStartOptions(record_options()),
        &[1, 4, 3, 4, 60, 3, 1, 1, b'o', 10, 0, 1],
    );
    golden(
        105,
        Message::RecordStartOptions(RecordStartOptionsDto {
            fps: 1,
            format: RecordFormat::Gif,
            output_path: None,
            countdown_secs: 0,
            preview_before_save: true,
            capture_audio: false,
            ..record_options()
        }),
        &[1, 4, 3, 4, 1, 0, 0, 0, 1, 0],
    );
}

fn invalid_recording_regions() -> [RectI32; 2] {
    let mut overflow = window().bounds;
    overflow.origin.x = i32::MAX;
    [RectI32::default(), overflow]
}

fn invalid_recording_paths() -> [String; 3] {
    [String::new(), "a\0b".into(), "p".repeat(MAX_PATH_BYTES + 1)]
}

#[test]
fn reject_invalid_recording_countdown_and_options() {
    reject(
        104,
        (false, 11, 0),
        |(paused, countdown_secs, duration_ms)| Message::RecordPausedState {
            paused,
            countdown_secs,
            duration_ms,
        },
    );
    let bad = |options| reject(105, options, Message::RecordStartOptions);
    for format in [RecordFormat::Gif, RecordFormat::Webp, RecordFormat::Apng] {
        bad(RecordStartOptionsDto {
            format,
            ..record_options()
        });
    }
    bad(RecordStartOptionsDto {
        countdown_secs: 11,
        ..record_options()
    });
    for fps in [0, 61] {
        bad(RecordStartOptionsDto {
            fps,
            ..record_options()
        });
    }
    for region in invalid_recording_regions() {
        bad(RecordStartOptionsDto {
            region,
            ..record_options()
        });
    }
    for path in invalid_recording_paths() {
        bad(RecordStartOptionsDto {
            output_path: Some(path),
            ..record_options()
        });
    }
}

fn preview() -> RecordPreviewDto {
    RecordPreviewDto {
        total_frames: 3,
        duration_ms: 300,
        width: 320,
        height: 180,
        fps: 10,
        format: RecordFormat::Webp,
        default_output_path: "v".into(),
        timestamps_ms: vec![0, 100, 200],
    }
}

fn preview_export() -> RecordPreviewExportDto {
    RecordPreviewExportDto {
        trim_start_ms: 100,
        trim_end_ms: 300,
        format: RecordFormat::Apng,
        action: CaptureCommitAction::CopyPath,
        output_path: Some("p".into()),
    }
}

#[test]
fn recording_preview_tags() {
    golden(
        122,
        Message::RecordPreviewWithAudio(RecordPreviewDto {
            format: RecordFormat::Mp4Hevc,
            ..preview()
        }),
        &[3, 172, 2, 192, 2, 180, 1, 10, 4, 1, b'v', 3, 0, 100, 200, 1],
    );
    reject(122, preview(), Message::RecordPreviewWithAudio);
    reject(
        122,
        RecordPreviewDto {
            format: RecordFormat::Mp4H264,
            timestamps_ms: vec![0, 200, 90],
            ..preview()
        },
        Message::RecordPreviewWithAudio,
    );
    golden(
        106,
        Message::RecordPreviewReady(preview()),
        &[3, 172, 2, 192, 2, 180, 1, 10, 2, 1, b'v', 3, 0, 100, 200, 1],
    );
    golden(107, Message::RecordPreviewSeek(0), &[0]);
    golden(107, Message::RecordPreviewSeek(35_999), &[159, 153, 2]);
    golden(
        108,
        Message::RecordPreviewExport(preview_export()),
        &[100, 172, 2, 1, 1, 1, 1, b'p'],
    );
    golden(
        108,
        Message::RecordPreviewExport(RecordPreviewExportDto {
            action: CaptureCommitAction::Pin,
            output_path: None,
            ..preview_export()
        }),
        &[100, 172, 2, 1, 3, 0],
    );
    golden(109, Message::RecordPreviewDiscard, &[]);
}

#[test]
fn reject_invalid_preview_metadata_and_seeks() {
    let bad = |dto| reject(106, dto, Message::RecordPreviewReady);
    for fps in [0, 61] {
        bad(RecordPreviewDto { fps, ..preview() });
    }
    bad(RecordPreviewDto {
        width: 0,
        ..preview()
    });
    bad(RecordPreviewDto {
        height: 0,
        ..preview()
    });
    bad(RecordPreviewDto {
        duration_ms: 0,
        timestamps_ms: vec![0; 3],
        ..preview()
    });
    bad(RecordPreviewDto {
        total_frames: 0,
        timestamps_ms: vec![],
        ..preview()
    });
    for timestamps_ms in [vec![0, 100], vec![0, 200, 100], vec![0, 100, 301]] {
        bad(RecordPreviewDto {
            timestamps_ms,
            ..preview()
        });
    }
    bad(RecordPreviewDto {
        total_frames: (MAX_PREVIEW_FRAMES + 1) as u32,
        timestamps_ms: vec![0; MAX_PREVIEW_FRAMES + 1],
        ..preview()
    });
    reject(107, MAX_PREVIEW_FRAMES as u32, Message::RecordPreviewSeek);
}

#[test]
fn reject_invalid_preview_trim_and_paths() {
    let bad = |dto| reject(108, dto, Message::RecordPreviewExport);
    for trim_end_ms in [99, 100] {
        bad(RecordPreviewExportDto {
            trim_end_ms,
            ..preview_export()
        });
    }
    for path in invalid_recording_paths() {
        reject(
            106,
            RecordPreviewDto {
                default_output_path: path.clone(),
                ..preview()
            },
            Message::RecordPreviewReady,
        );
        bad(RecordPreviewExportDto {
            output_path: Some(path.clone()),
            ..preview_export()
        });
        bad(RecordPreviewExportDto {
            action: CaptureCommitAction::SavePng(Some(path)),
            ..preview_export()
        });
    }
}

fn live_region() -> LiveRegionFrameDto {
    LiveRegionFrameDto {
        region: window().bounds,
        kind: LiveRegionKind::Recording,
        active: true,
        paused: false,
        countdown_secs: 10,
    }
}

#[test]
fn capture_selection_and_live_region_tags() {
    golden(110, Message::CaptureSelectScroll, &[]);
    golden(111, Message::CaptureSelectRecord, &[]);
    golden(
        112,
        Message::LiveRegionFrame(live_region()),
        &[1, 4, 3, 4, 1, 1, 0, 10],
    );
    golden(
        112,
        Message::LiveRegionFrame(LiveRegionFrameDto {
            kind: LiveRegionKind::Scroll,
            paused: true,
            countdown_secs: 0,
            ..live_region()
        }),
        &[1, 4, 3, 4, 0, 1, 1, 0],
    );
    golden(
        112,
        Message::LiveRegionFrame(LiveRegionFrameDto {
            region: RectI32::default(),
            active: false,
            countdown_secs: 0,
            ..live_region()
        }),
        &[0, 0, 0, 0, 1, 0, 0, 0],
    );
}

#[test]
fn reject_invalid_live_region_geometry_and_countdown() {
    let bad = |dto| reject(112, dto, Message::LiveRegionFrame);
    for region in invalid_recording_regions() {
        bad(LiveRegionFrameDto {
            region,
            ..live_region()
        });
    }
    for active in [true, false] {
        bad(LiveRegionFrameDto {
            active,
            countdown_secs: 11,
            ..live_region()
        });
    }
}

#[test]
fn multi_route_controls_keep_existing_tags_and_validate_both_directions() {
    use SyncControlRequest::*;
    use SyncControlResponse::*;
    let id = "ab".repeat(32);
    let lan = "10.0.0.2:41738";
    let tail = "100.64.0.5:41738";
    for (tag, request) in [
        (
            6,
            AddRoute {
                device_id_hex: id.clone(),
                address: lan.into(),
            },
        ),
        (
            7,
            RemoveRoute {
                device_id_hex: id.clone(),
                address: tail.into(),
            },
        ),
        (8, ProbePeer(id.clone())),
    ] {
        assert_eq!(
            roundtrip(Message::SyncControlRequest(request))[HEADER_LEN],
            tag
        );
    }
    for bad in [
        "127.0.0.1:0",
        "0.0.0.0:1",
        "8.8.8.8:1",
        "[::ffff:192.168.0.1]:2",
        "[fe80::1]:3",
        "localhost:2",
    ] {
        reject(
            79,
            AddRoute {
                device_id_hex: id.clone(),
                address: bad.into(),
            },
            Message::SyncControlRequest,
        );
    }
    reject(79, ProbePeer("abcd".into()), Message::SyncControlRequest);
    reject(
        79,
        RemoveRoute {
            device_id_hex: "z".repeat(64),
            address: lan.into(),
        },
        Message::SyncControlRequest,
    );
    let status = |listen_addrs| RouteStatus {
        enabled: true,
        device_id_hex: id.clone(),
        listen_addrs,
        paired_count: 1,
        tailscale_available: true,
    };
    roundtrip(Message::SyncControlResponse(status(vec![
        lan.into(),
        tail.into(),
    ])));
    for addrs in [
        vec![],
        vec![tail.into(), lan.into()],
        vec![lan.into(), lan.into()],
        vec![lan.into(); MAX_SYNC_ROUTES + 1],
    ] {
        reject(80, status(addrs), Message::SyncControlResponse);
    }
    let route = SyncRouteDto {
        address: lan.into(),
        via_tailscale: false,
        active: true,
        source: SyncRouteSourceDto::Paired,
    };
    let peer = SyncRoutePeerDto {
        peer: SyncPeerDto {
            device_id_hex: id.clone(),
            name: "Laptop".into(),
            address: lan.into(),
            via_tailscale: false,
            online: true,
            paired: true,
        },
        routes: vec![route.clone()],
    };
    roundtrip(Message::SyncControlResponse(RoutePeers(vec![peer.clone()])));
    reject(
        80,
        RoutePeers(vec![peer.clone(); MAX_SYNC_PEERS + 1]),
        Message::SyncControlResponse,
    );
    for routes in [
        vec![],
        vec![route.clone(); MAX_SYNC_ROUTES + 1],
        vec![SyncRouteDto {
            via_tailscale: true,
            ..route.clone()
        }],
        vec![SyncRouteDto {
            source: SyncRouteSourceDto::Discovered,
            ..route.clone()
        }],
    ] {
        reject(
            80,
            RoutePeers(vec![SyncRoutePeerDto {
                routes,
                ..peer.clone()
            }]),
            Message::SyncControlResponse,
        );
    }
    let probe = |selected: &str, via| ProbeResult {
        device_id_hex: id.clone(),
        selected_address: Some(selected.into()),
        selected_via_tailscale: Some(via),
        routes: vec![
            SyncProbeRouteDto {
                address: lan.into(),
                via_tailscale: false,
                reachable: true,
                rtt_ms: Some(1),
                error: None,
            },
            SyncProbeRouteDto {
                address: tail.into(),
                via_tailscale: true,
                reachable: true,
                rtt_ms: Some(2),
                error: None,
            },
        ],
    };
    roundtrip(Message::SyncControlResponse(probe(lan, false)));
    reject(80, probe(tail, true), Message::SyncControlResponse);
    reject(80, probe(lan, true), Message::SyncControlResponse);
    roundtrip(Message::SyncControlResponse(PairingChallenge {
        peer_id_hex: id,
        sas: "012345".into(),
        challenge_id: "ab".repeat(8),
    }));
}

#[test]
fn a_new_lan_hint_may_precede_but_cannot_replace_the_saved_endpoint() {
    let mut entry = SyncRoutePeerDto {
        peer: SyncPeerDto {
            device_id_hex: "ef".repeat(32),
            name: "Desktop".into(),
            address: "100.64.1.1:1".into(),
            via_tailscale: true,
            online: false,
            paired: true,
        },
        routes: vec![
            SyncRouteDto {
                address: "10.1.0.2:1".into(),
                via_tailscale: false,
                active: false,
                source: SyncRouteSourceDto::Discovered,
            },
            SyncRouteDto {
                address: "100.64.1.1:1".into(),
                via_tailscale: true,
                active: false,
                source: SyncRouteSourceDto::Paired,
            },
        ],
    };
    roundtrip(Message::SyncControlResponse(
        SyncControlResponse::RoutePeers(vec![entry.clone()]),
    ));
    entry.peer.address = entry.routes[0].address.clone();
    entry.peer.via_tailscale = false;
    reject(
        80,
        SyncControlResponse::RoutePeers(vec![entry]),
        Message::SyncControlResponse,
    );
}

#[test]
fn model_discovery_preserves_secret_boundaries_and_rejects_invalid_data() {
    let request = TranslationModelsRequestDto {
        provider: "messages".into(),
        endpoint: "https://x/messages".into(),
        use_saved_key: false,
        key: Some("private".into()),
    };
    golden(
        127,
        Message::TranslationModelsRequest(request.clone()),
        b"\x08messages\x12https://x/messages\0\x01\x07private",
    );
    assert!(
        !format!(
            "{:?}",
            frame(Message::TranslationModelsRequest(request.clone()))
        )
        .contains("private")
    );
    for invalid in [
        TranslationModelsRequestDto {
            use_saved_key: true,
            ..request.clone()
        },
        TranslationModelsRequestDto {
            provider: "ollama".into(),
            ..request.clone()
        },
        TranslationModelsRequestDto {
            provider: "deepl".into(),
            ..request.clone()
        },
        TranslationModelsRequestDto {
            key: Some("x\r\nsecond-header".into()),
            ..request
        },
    ] {
        reject(127, invalid, Message::TranslationModelsRequest);
    }
    golden(
        128,
        Message::TranslationModels(TranslationModelsDto {
            ids: vec!["a/b:2".into()],
            truncated: false,
        }),
        b"\x01\x05a/b:2\0",
    );
    for ids in [
        vec!["x\ny".into()],
        vec!["x".repeat(257)],
        vec!["ok".into(); crisp_core::translation::MAX_MODELS + 1],
    ] {
        reject(
            128,
            TranslationModelsDto {
                ids,
                truncated: false,
            },
            Message::TranslationModels,
        );
    }
}
