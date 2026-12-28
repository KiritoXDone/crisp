#![forbid(unsafe_code)]

use crisp_vision::{
    BlockKind, FnProvider, OcrSpan, OfflineGlossaryProvider, SideBySideTranslation,
    TranslationProvider, segment_paragraphs, translate_blocks, translate_paragraphs,
};
use std::{cell::RefCell, io};

fn span(text: &str, x: f64, y: f64, w: f64, h: f64) -> OcrSpan {
    OcrSpan {
        text: text.into(),
        x,
        y,
        w,
        h,
        confidence: 0.99,
    }
}

fn line(text: &str, y: f64) -> OcrSpan {
    span(text, 0.1, y, 0.6, 0.04)
}

fn near(value: f64, expected: f64) {
    assert!((value - expected).abs() < 1e-10, "{value} != {expected}");
}

#[test]
fn reading_order_boxes_indent_and_gutters_are_preserved() {
    let spans = [
        span("wraps here.", 0.09, 0.21, 0.29, 0.04),
        span("Quick Start", 0.1, 0.02, 0.4, 0.08),
        span("paragraph", 0.24, 0.151, 0.23, 0.04),
        span("This", 0.1, 0.15, 0.12, 0.04),
        span("Aside", 0.7, 0.15, 0.2, 0.04),
        span("continues.", 0.7, 0.21, 0.22, 0.04),
        span("New indentation.", 0.2, 0.27, 0.5, 0.04),
        line("Separate paragraph.", 0.5),
        line("fn main() {", 0.56),
        span("    run();", 0.16, 0.62, 0.25, 0.04),
        line("}", 0.68),
        line("Invalid", f64::NAN),
    ];
    let blocks = segment_paragraphs(&spans);
    assert_eq!(
        blocks.iter().map(|b| b.kind).collect::<Vec<_>>(),
        [
            BlockKind::Heading,
            BlockKind::Prose,
            BlockKind::Prose,
            BlockKind::Prose,
            BlockKind::Prose,
            BlockKind::Code,
        ]
    );
    let p = &blocks[1];
    assert_eq!(p.text, "This paragraph\nwraps here.");
    assert_eq!(p.line_indices, [3, 2, 0]);
    near(p.x, 0.09);
    near(p.y, 0.15);
    near(p.w, 0.38);
    near(p.h, 0.1);
    assert_eq!(blocks[2].text, "Aside\ncontinues.");
    assert_eq!(blocks[5].text, "fn main() {\n    run();\n}");
    assert_eq!(blocks[5].line_indices, [8, 9, 10]);
    assert!(segment_paragraphs(&[]).is_empty());
}

#[test]
fn providers_never_receive_commands_json_paths_frames_or_fenced_code() {
    let lines = [
        "$ crisp capture --save",
        "cargo build --release",
        r#"{"key": "value"}"#,
        "{",
        r#"  "hello": true"#,
        "}",
        "Traceback (most recent call last):",
        r#"  File "main.py", line 20, in run"#,
        "ValueError: bad input",
        "    at app.run (file.js:1:2)",
        "at src/main.rs:20:10",
        "/usr/bin/crisp",
        r"C:\Users\Dev\bin",
        "https://example.org/settings?q=2",
        "```text",
        "A sentence in a literal.",
        "```",
    ];
    let spans: Vec<_> = lines
        .iter()
        .enumerate()
        .map(|(i, s)| span(s, 0.1, i as f64 * 0.05, 0.7, 0.035))
        .collect();
    let provider = FnProvider::new("must not run", |s, _, _| panic!("leaked {s:?}"));
    let result = translate_paragraphs(&spans, &provider, None, "zh").unwrap();
    assert_eq!(result.blocks.len(), 1);
    let code = &result.blocks[0];
    assert!(code.preserved_code);
    assert_eq!(code.original, lines.join("\n"));
    assert_eq!(code.original, code.translated);
}

#[test]
fn inline_code_is_hidden_and_restored_across_paragraphs_and_headings() {
    let spans = [
        line("# Hello", 0.01),
        line(
            "Use ScreenCaptureKit and phys_footprint with --warm-idle-ms.",
            0.08,
        ),
        line(
            "Visit https://example.com, try getURL or `echo Hi` in /usr/bin/crisp.",
            0.14,
        ),
        line("let private_value = 12;", 0.21),
        line("Next paragraph.", 0.31),
    ];
    let calls = RefCell::new(Vec::new());
    let provider = FnProvider::new("uppercase", |s, from, to| {
        assert_eq!((from, to), (Some("en"), "test"));
        calls.borrow_mut().push(s.to_string());
        Ok(s.to_uppercase())
    });
    assert_eq!(provider.name(), "uppercase");
    let blocks = segment_paragraphs(&spans);
    let result = translate_blocks(&blocks, &provider, Some("en"), "test").unwrap();
    assert_eq!(result.len(), 4);
    assert_eq!(calls.borrow().len(), 3);
    assert_eq!(
        calls.borrow()[1],
        concat!(
            "Use \u{e000}0\u{e001} and \u{e000}1\u{e001} with \u{e000}2\u{e001}.\n",
            "Visit \u{e000}3\u{e001}, try \u{e000}4\u{e001} or \u{e000}5\u{e001} in \u{e000}6\u{e001}."
        )
    );
    assert_eq!(result[0].translated, "# HELLO");
    assert_eq!(
        result[1].translated,
        concat!(
            "USE ScreenCaptureKit AND phys_footprint WITH --warm-idle-ms.\n",
            "VISIT https://example.com, TRY getURL OR `echo Hi` IN /usr/bin/crisp."
        )
    );
    assert!(result[2].preserved_code);
    assert_eq!(result[2].translated, spans[3].text);
    assert_eq!(result[3].translated, "NEXT PARAGRAPH.");
    for (before, after) in blocks.iter().zip(&result) {
        assert_eq!(
            (before.x, before.y, before.w, before.h),
            (after.x, after.y, after.w, after.h)
        );
        assert_eq!(before.text, after.original);
    }
}

#[test]
fn placeholders_can_move_but_cannot_be_lost_duplicated_or_forged() {
    let input = [line("Read one_id then two_id.", 0.1)];
    let flipped = FnProvider::new("reverse", |_, _, _| {
        Ok("\u{e000}1\u{e001}、\u{e000}0\u{e001}".into())
    });
    let result = translate_paragraphs(&input, &flipped, None, "zh").unwrap();
    assert_eq!(result.blocks[0].translated, "two_id、one_id");
    for response in [
        "",
        "\u{e000}0\u{e001}\u{e000}0\u{e001}",
        "\u{e000}2\u{e001}",
        "\u{e000}0",
    ] {
        let broken = FnProvider::new("broken", |_, _, _| Ok(response.to_owned()));
        assert_eq!(
            translate_paragraphs(&input, &broken, None, "zh")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    let failing = FnProvider::new("error", |_, _, _| Err(io::ErrorKind::TimedOut.into()));
    assert_eq!(
        translate_paragraphs(&input, &failing, None, "zh")
            .unwrap_err()
            .kind(),
        io::ErrorKind::TimedOut
    );
    let literal = "Read \u{e000}0\u{e001} with `\u{e000}1\u{e001}` and one_id.";
    let echo = FnProvider::new("echo", |s, _, _| Ok(s.to_owned()));
    let result = translate_paragraphs(&[line(literal, 0.1)], &echo, None, "zh").unwrap();
    assert_eq!(result.blocks[0].translated, literal);
}

#[test]
fn offline_glossary_and_markdown_keep_cells_separate() {
    let spans = [
        line("Hello | World", 0.1),
        line("Copy image", 0.16),
        line(r"$ echo a\b | cat <file>", 0.25),
    ];
    let result = translate_paragraphs(&spans, &OfflineGlossaryProvider, None, "zh-CN").unwrap();
    assert_eq!(
        result.to_markdown(),
        concat!(
            "| Original | Translation |\n| --- | --- |\n",
            "| Hello \\| World<br>Copy image | 你好 \\| 世界<br>复制 图像 |\n",
            "| <code>$ echo a\\\\b \\| cat &lt;file&gt;</code> | <code>$ echo a\\\\b \\| cat &lt;file&gt;</code> |"
        )
    );
    assert_eq!(
        OfflineGlossaryProvider
            .translate("截图", Some("zh-Hans"), "en-US")
            .unwrap(),
        "screenshot"
    );
    assert_eq!(
        OfflineGlossaryProvider
            .translate("Hello", None, "fr")
            .unwrap_err()
            .kind(),
        io::ErrorKind::Unsupported
    );
    let bytes = postcard::to_stdvec(&result).unwrap();
    assert_eq!(
        postcard::from_bytes::<SideBySideTranslation>(&bytes).unwrap(),
        result
    );
}
