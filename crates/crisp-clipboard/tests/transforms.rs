#![forbid(unsafe_code)]

use crisp_clipboard::{TextTransform::*, apply_transform};

#[test]
fn embedded_nul_cannot_be_published_as_windows_text() {
    use crisp_clipboard::{
        ClipboardBackend, ClipboardSnapshot, MemoryClipboard, NativeRepresentation, Platform,
        Transform, transform,
    };
    for value in ["\0", "before\0after", "trailing\0"] {
        assert!(NativeRepresentation::try_plain_text(Platform::Windows, value).is_err());
        let invalid = NativeRepresentation::plain_text(Platform::Windows, value);
        assert_ne!(invalid.format, "CF_UNICODETEXT");
        let mut board = MemoryClipboard::new(Platform::Windows);
        assert!(
            board
                .write(
                    &ClipboardSnapshot {
                        native: vec![invalid]
                    },
                    None
                )
                .is_err()
        );
        assert_eq!(board.change_count().unwrap(), 0);
        assert!(transform(value, &[]).is_err());
        assert!(apply_transform(value, TitleCase).is_err());
        assert!(apply_transform(value, SingleLine).is_err());
    }
    assert!(apply_transform("a%00b", UrlDecode).is_err());
    assert!(apply_transform("YQBi", Base64Decode).is_err());
    assert!(transform("a%00b", &[Transform::UrlDecode, Transform::UrlEncode]).is_err());
}

#[test]
fn all_portable_actions_and_decoding_failures() {
    for (kind, input, expected) in [
        (Trim, " \ta \n", "a"),
        (PlainText, "<b>hi</b> &amp; 你好", "hi & 你好"),
        (JsonPretty, r#"{"x":1}"#, "{\n  \"x\": 1\n}"),
        (JsonMinify, "[1, 2]", "[1,2]"),
        (SingleLine, "  [draft]\t图\n\u{3000}end  ", "[draft] 图 end"),
        (UrlEncode, "a+b ", "a%2Bb%20"),
        (UrlDecode, "a%2Bb%20", "a+b "),
        (Base64Encode, "hello", "aGVsbG8="),
        (Base64Decode, "aGVsbG8=", "hello"),
        (Uppercase, "straße", "STRASSE"),
        (Lowercase, "CAFÉ", "café"),
        (
            TitleCase,
            " éCOLE\twe're Wi-Fi!\n中文 📷 rust",
            " École\tWe're Wi-Fi!\n中文 📷 Rust",
        ),
    ] {
        assert_eq!(apply_transform(input, kind).unwrap(), expected);
    }
    for (kind, input) in [
        (JsonPretty, "{"),
        (JsonPretty, "[1,]"),
        (JsonMinify, "{} trailing"),
        (UrlDecode, "%zz"),
        (Base64Decode, "/w=="),
    ] {
        assert!(apply_transform(input, kind).is_err());
    }
    assert_eq!(
        apply_transform(
            r#"{"z":{},"a":[],"s":"a\"b\\c","n":123456789012345678901234567890}"#,
            JsonPretty
        )
        .unwrap(),
        "{\n  \"z\": {},\n  \"a\": [],\n  \"s\": \"a\\\"b\\\\c\",\n  \"n\": 123456789012345678901234567890\n}"
    );
    assert_eq!(
        apply_transform(
            "<head><title>x</title></head><!--skip--><style>p{}</style><div title=\"a>b\">1 < 2 &amp; &#65;&#x4E2D;&nbsp;<br/>end</div>",
            PlainText
        )
        .unwrap(),
        "1 < 2 & A中\u{00A0}\nend"
    );
}
