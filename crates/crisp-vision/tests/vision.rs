#![forbid(unsafe_code)]

use crisp_vision::{
    Availability, BgraImageRef, OcrSpan, PiiKind, QrContent, capabilities, detect_pii,
    extract_table,
};
use std::io::ErrorKind;

fn line(text: &str) -> OcrSpan {
    OcrSpan {
        text: text.into(),
        x: 0.1,
        y: 0.3,
        w: 0.8,
        h: 0.05,
        confidence: 0.95,
    }
}

fn cell(text: &str, x: f64, y: f64) -> OcrSpan {
    OcrSpan {
        x,
        y,
        w: 0.12,
        h: 0.04,
        ..line(text)
    }
}

#[test]
fn grid_alignment_handles_jitter_empty_cells_and_markdown_escaping() {
    let spans = [
        cell("北京", 0.11, 0.31),
        cell("城市", 0.10, 0.11),
        cell("Price | USD", 0.72, 0.10),
        cell("数量", 0.40, 0.115),
        cell("15", 0.71, 0.305),
        cell("上海", 0.095, 0.505),
        cell("4", 0.405, 0.5),
        cell("30", 0.725, 0.50),
    ];
    let table = extract_table(&spans).unwrap();
    assert_eq!(
        table.to_markdown(),
        "| 城市 | 数量 | Price \\| USD |\n| --- | --- | --- |\n| 北京 |  | 15 |\n| 上海 | 4 | 30 |"
    );
    assert_eq!(
        table.to_tsv(),
        "城市\t数量\tPrice | USD\n北京\t\t15\n上海\t4\t30"
    );
}

#[test]
fn prose_and_unrelated_columns_are_not_tables() {
    let column = [
        cell("First sentence", 0.1, 0.1),
        cell("Second sentence", 0.1, 0.2),
    ];
    assert!(extract_table(&column).is_none());
    let row = [cell("First", 0.1, 0.1), cell("Second", 0.6, 0.1)];
    assert!(extract_table(&row).is_none());
    let prose = [
        cell("These", 0.1, 0.1),
        cell("are words.", 0.3, 0.1),
        cell("More on", 0.1, 0.2),
        cell("another line.", 0.54, 0.2),
    ];
    assert!(extract_table(&prose).is_none());
    let words = [
        cell("They", 0.1, 0.1),
        cell("left.", 0.225, 0.1),
        cell("They", 0.1, 0.2),
        cell("came.", 0.225, 0.2),
    ];
    assert!(extract_table(&words).is_none());
    let grid = [
        cell("A", 0.1, 0.1),
        cell("B", 0.6, 0.1),
        cell("1", 0.1, 0.2),
        cell("2", 0.6, 0.2),
    ];
    assert_eq!(extract_table(&grid).unwrap().to_tsv(), "A\tB\n1\t2");
}

fn near(value: f64, expected: f64) {
    assert!((value - expected).abs() < 1e-10, "{value} != {expected}");
}

#[test]
fn assignment_values_exclude_labels_quotes_and_separators() {
    for (text, label, value) in [
        ("API_KEY=sk-live-12345", "API_KEY=", "sk-live-12345"),
        ("password: hunter2", "password: ", "hunter2"),
        (
            "Bearer eyJabc.eyJpayload.signature",
            "Bearer ",
            "eyJabc.eyJpayload.signature",
        ),
        (
            "Authorization: Bearer abcdef",
            "Authorization: Bearer ",
            "abcdef",
        ),
        ("Authorization: abcdef", "Authorization: ", "abcdef"),
        ("TOKEN='secret value'", "TOKEN=", "secret value"),
        (
            "📷 中文：OPENAI_API_KEY=sk-ant-test123，完成",
            "OPENAI_API_KEY=",
            "sk-ant-test123",
        ),
        ("保存 password：\"密码🔑 42\"。", "password：", "密码🔑 42"),
    ] {
        let span = line(text);
        let hits = detect_pii(std::slice::from_ref(&span));
        assert_eq!(hits.len(), 1, "{text} {hits:?}");
        let hit = &hits[0];
        assert_eq!(hit.kind, PiiKind::SecretAssignment);
        assert_eq!(hit.matched_value, value);
        assert_eq!(hit.preserved_label.as_deref(), Some(label));
        near(hit.x, span.x);
        near(hit.w, span.w);
        near(hit.y, span.y);
        near(hit.h, span.h);
    }
}

#[test]
fn overlapping_matches_merge_without_collapsing_distant_occurrences() {
    let text = "TOKEN=ghp_1234567890";
    let first = line(text);
    let second = OcrSpan {
        x: 0.11,
        ..first.clone()
    };
    let third = OcrSpan {
        y: 0.6,
        ..first.clone()
    };
    let hits = detect_pii(&[first, second, third]);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].source_span_index, 0);
    assert_eq!(hits[1].source_span_index, 2);
    near(hits[0].x + hits[0].w, 0.91);
    assert_eq!(hits[0].matched_value, "ghp_1234567890");
    assert_eq!(hits[0].preserved_label.as_deref(), Some("TOKEN="));
}

#[test]
fn provider_tokens_jwt_and_pem_blocks_are_detected_locally() {
    for token in [
        "sk-live-12345",
        "sk-ant-api03-abcdef",
        "ghp_abcDE123",
        "gho_12345678",
        "AKIAIOSFODNN7EXAMPLE",
        "xoxb-1234-abcd",
        "xoxa-abcdef",
        "xoxp-abcdef",
        "xoxr-abcdef",
        "xoxs-abcdef",
    ] {
        let hits = detect_pii(&[line(token)]);
        assert_eq!(hits.len(), 1, "{token} {hits:?}");
        assert_eq!(hits[0].kind, PiiKind::ApiKey);
        assert_eq!(hits[0].matched_value, token);
    }
    let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.abc-def_xyz";
    let hits = detect_pii(&[line(jwt)]);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].kind, PiiKind::Jwt);
    assert_eq!(hits[0].matched_value, jwt);
    let pem = detect_pii(&[
        line("-----BEGIN RSA PRIVATE KEY-----"),
        line("YWJjZGVmMTIzNDU2"),
        line("-----END RSA PRIVATE KEY-----"),
        line("normal text"),
    ]);
    assert_eq!(pem.len(), 3);
    assert!(pem.iter().all(|hit| hit.kind == PiiKind::PrivateKey));
}

#[test]
fn cropped_key_does_not_consume_unrelated_text_or_assignment_labels() {
    let hits = detect_pii(&[
        line("-----BEGIN PRIVATE KEY-----"),
        line("YWJjZGVmMTIzNDU2"),
        line("TOKEN=another-value"),
        line("ordinary words"),
    ]);
    assert_eq!(hits.len(), 3);
    assert_eq!(hits[1].kind, PiiKind::PrivateKey);
    assert_eq!(hits[2].matched_value, "another-value");
    assert_eq!(hits[2].preserved_label.as_deref(), Some("TOKEN="));
}

#[test]
fn credit_cards_and_chinese_ids_require_valid_checksums() {
    for (number, kind) in [
        ("4111 1111 1111 1111", PiiKind::CreditCard),
        ("5555-5555-5555-4444", PiiKind::CreditCard),
        ("378282246310005", PiiKind::CreditCard),
        ("11010519491231002X", PiiKind::NationalId),
        ("11010519491231002x", PiiKind::NationalId),
        ("123-45-6789", PiiKind::NationalId),
    ] {
        let hits = detect_pii(&[line(&format!("编号：{number}。"))]);
        assert_eq!(hits.len(), 1, "{number} {hits:?}");
        assert_eq!(hits[0].kind, kind);
        assert_eq!(hits[0].matched_value, number);
    }
    for invalid in [
        "4111 1111 1111 1112",
        "5555-5555-5555-4443",
        "1234567890123456",
        "0000000000000000",
        "110105194912310021",
        "000-45-6789",
        "123-00-4567",
        "900-34-1234",
    ] {
        assert!(detect_pii(&[line(invalid)]).is_empty(), "{invalid}");
    }
}

#[test]
fn mixed_cjk_prose_preserves_independent_contacts_and_private_ips() {
    let hits = detect_pii(&[line(
        "联系user.name+tag@example.co.uk，手机13812345678，内网192.168.1.25。",
    )]);
    let values: Vec<_> = hits
        .iter()
        .map(|hit| (hit.kind, hit.matched_value.as_str()))
        .collect();
    assert_eq!(
        values,
        [
            (PiiKind::Email, "user.name+tag@example.co.uk"),
            (PiiKind::Phone, "13812345678"),
            (PiiKind::Ipv4Private, "192.168.1.25"),
        ]
    );
    for phone in [
        "(415) 555-0123",
        "+1 (415) 555-0123",
        "415.555.0123",
        "+86 13912345678",
        "+44 20 7946 0958",
        "+33123456789",
    ] {
        let hits = detect_pii(&[line(phone)]);
        assert_eq!(hits.len(), 1, "{phone} {hits:?}");
        assert_eq!(hits[0].kind, PiiKind::Phone);
        assert_eq!(hits[0].matched_value, phone);
    }
    let hits = detect_pii(&[line(
        "10.0.0.1 172.31.255.254 172.32.0.1 8.8.8.8 192.168.1.256",
    )]);
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert!(hits.iter().all(|hit| hit.kind == PiiKind::Ipv4Private));
}

#[test]
fn malformed_spans_and_utf8_input_do_not_panic_or_produce_invalid_boxes() {
    let valid = line("API_KEY=abc");
    let input = [
        line(""),
        line(" "),
        line("🤔…中\0a@"),
        line("TOKEN="),
        OcrSpan {
            x: f64::NAN,
            ..valid.clone()
        },
        OcrSpan {
            w: -1.0,
            ..valid.clone()
        },
        OcrSpan {
            y: f64::INFINITY,
            ..valid.clone()
        },
        OcrSpan {
            h: 0.0,
            ..valid.clone()
        },
        OcrSpan { x: 0.9, ..valid },
    ];
    assert!(detect_pii(&input).is_empty());
    assert!(extract_table(&input).is_none());
    assert!(detect_pii(&[]).is_empty());
    assert!(extract_table(&[]).is_none());
}

#[test]
fn image_layout_is_checked_even_for_public_fields_and_deserialization() {
    let pixels = [123; 32];
    let padded = BgraImageRef::new(3, 2, 16, &pixels).unwrap();
    let bytes = postcard::to_stdvec(&padded).unwrap();
    assert_eq!(bytes, [3, 2, 16]);
    let mut decoded: BgraImageRef<'_> = postcard::from_bytes(&bytes).unwrap();
    assert!(decoded.validate().is_err());
    decoded.pixels = &pixels;
    decoded.validate().unwrap();

    for (w, h, stride) in [
        (0, 1, 4),
        (1, 0, 4),
        (2, 2, 7),
        (3, 3, 12),
        (u32::MAX, 1, 4),
        (1, u32::MAX, u32::MAX),
    ] {
        assert_eq!(
            BgraImageRef::new(w, h, stride, &pixels).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
    #[cfg(target_os = "macos")]
    {
        let invalid = BgraImageRef {
            pixels: &pixels[..31],
            ..padded
        };
        assert_eq!(
            crisp_vision::recognize_text(invalid, &[])
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            crisp_vision::detect_barcodes(invalid).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
}

#[test]
fn capabilities_reflect_the_target_and_serde_roundtrips_results() {
    let caps = capabilities();
    #[cfg(target_os = "macos")]
    {
        assert_eq!(caps.ocr, Availability::Available);
        assert_eq!(caps.barcode, Availability::Available);
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert_eq!(
            caps.ocr == Availability::Available,
            crisp_vision::windows_ocr_availability() == Availability::Available
                || crisp_vision::ocr_pack_availability() == Availability::Available
        );
        let pack = crisp_vision::OcrPackProvider::discover().and_then(|p| p.manifest());
        assert_eq!(
            caps.barcode == Availability::Available,
            pack.is_ok_and(|p| p.barcodes)
        );
    }
    assert_eq!(caps.pii_redaction, Availability::Available);
    assert_eq!(caps.table_extract, Availability::Available);
    let detections = detect_pii(&[line("alice@example.com")]);
    let encoded = postcard::to_stdvec(&detections).unwrap();
    assert_eq!(
        postcard::from_bytes::<Vec<crisp_vision::PiiDetection>>(&encoded).unwrap(),
        detections
    );
    #[cfg(not(target_os = "macos"))]
    if caps.ocr == Availability::Unsupported
        && caps.barcode == Availability::Unsupported
        && crisp_vision::OcrPackProvider::discover().is_ok_and(|p| !p.pack_dir.exists())
    {
        let image = BgraImageRef::new(1, 1, 4, &[0; 4]).unwrap();
        assert_eq!(
            crisp_vision::recognize_text(image, &[]).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(
            crisp_vision::detect_barcodes(image).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
    }
}

#[test]
fn wifi_escaping_and_raw_qr_fallback_are_lossless() {
    assert_eq!(
        QrContent::parse(r"WIFI:T:WPA;S:My\;Wifi;P:pass\:123;H:true;;"),
        QrContent::Wifi {
            ssid: "My;Wifi".into(),
            password: "pass:123".into(),
            security: "WPA".into(),
            hidden: true
        }
    );
    assert_eq!(
        QrContent::parse(r#"WIFI:S:网络\\Home;P:\"\;\,\\;T:WPA2;;"#),
        QrContent::Wifi {
            ssid: r"网络\Home".into(),
            password: "\";,\\".into(),
            security: "WPA2".into(),
            hidden: false
        }
    );
    assert_eq!(
        QrContent::parse("WIFI:S:Guest;;"),
        QrContent::Wifi {
            ssid: "Guest".into(),
            password: String::new(),
            security: "nopass".into(),
            hidden: false
        }
    );
    for text in [
        "WIFI:T:WPA;;",
        "WIFI:S:abc;P:broken\\",
        "https://",
        "  文本\n🙂  ",
        "",
    ] {
        assert_eq!(QrContent::parse(text), QrContent::Text(text.into()));
    }
}

#[test]
fn qr_actions_are_classified_without_running_them() {
    let url = "https://example.org/path?a=1&b=2";
    assert_eq!(QrContent::parse(url), QrContent::Url(url.into()));
    for email in ["mailto:info@example.org?subject=Hello", "info@example.org"] {
        assert_eq!(
            QrContent::parse(email),
            QrContent::Email("info@example.org".into())
        );
    }
    assert_eq!(
        QrContent::parse("tel:+14155550100"),
        QrContent::Phone("+14155550100".into())
    );
}

#[test]
fn encrypted_private_key_covers_all_ocr_spans_until_the_matching_footer() {
    let spans = [
        line("before"),
        line("----- BEGIN  RSA PRIVATE  KEY -----"),
        line("Proc-Type: 4,ENCRYPTED"),
        line("DEK-Info: AES-256-CBC,0099AABB"),
        line("YWJj ZGVm MTIz NDU2"),
        line("-----END EC PRIVATE KEY-----"),
        line("OCR ? damage"),
        line("ZA=="),
        line("-----END RSA PRIVATE KEY-----"),
        line("after"),
    ];
    let hits = detect_pii(&spans);
    assert_eq!(hits.len(), 8);
    for (index, hit) in hits.iter().enumerate() {
        assert_eq!(hit.kind, PiiKind::PrivateKey);
        assert_eq!(hit.source_span_index, index + 1);
        assert_eq!(hit.matched_value, spans[index + 1].text);
    }
}

#[test]
fn card_prefix_is_checked_before_a_trailing_numeric_field() {
    for number in ["4111 1111 1111 1111 123", "4111 1111 1111 1111-123"] {
        let hits = detect_pii(&[line(number)]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].kind, PiiKind::CreditCard);
        assert_eq!(hits[0].matched_value, "4111 1111 1111 1111");
    }
    assert!(detect_pii(&[line("4111111111111111123")]).is_empty());
}

#[test]
fn proportional_text_without_native_geometry_covers_the_entire_span() {
    let span = line("iiiiiiii alice@example.com");
    let hits = detect_pii(std::slice::from_ref(&span));
    assert_eq!(hits[0].matched_value, "alice@example.com");
    assert_eq!((hits[0].x, hits[0].w), (span.x, span.w));
}
