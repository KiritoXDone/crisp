#![forbid(unsafe_code)]

use crisp_clipboard::{TextTransform::*, apply_transform};

#[test]
fn all_portable_actions_and_decoding_failures() {
    for (kind, input, expected) in [
        (Trim, " \ta \n", "a"),
        (PlainText, "<b>hi</b> &amp; 你好", "hi & 你好"),
        (JsonPretty, r#"{"x":1}"#, "{\n  \"x\": 1\n}"),
        (JsonMinify, "[1, 2]", "[1,2]"),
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
        (UrlDecode, "%zz"),
        (Base64Decode, "/w=="),
    ] {
        assert!(apply_transform(input, kind).is_err());
    }
}
