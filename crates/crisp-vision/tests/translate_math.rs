#![forbid(unsafe_code)]

use crisp_vision::{
    BlockKind, FnProvider, OcrSpan, OfflineGlossaryProvider, SideBySideTranslation,
    TranslationProvider, extract_math, render_latex_svg, segment_paragraphs, translate_blocks,
    translate_paragraphs,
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
fn mixed_ocr_lines_keep_target_language_text_out_of_the_translated_box() {
    let spans = [
        line("The train will arrive tomorrow.", 0.1),
        line("截图识别与离线翻译", 0.15),
        line("更多设置", 0.2),
        line("Crisp OCR 2026", 0.25),
    ];
    let blocks = segment_paragraphs(&spans);
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[0].text, spans[0].text);
    assert_eq!(blocks[1].text, "截图识别与离线翻译\n更多设置");
    assert_eq!(blocks[1].line_indices, [1, 2]);
    near(blocks[1].y, 0.15);
    near(blocks[1].h, 0.09);
    assert_eq!(blocks[2].text, spans[3].text);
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

#[test]
fn ocr_formulas_normalize_to_canonical_latex() {
    for (input, expected) in [
        ("E = mc²", "E = mc^2"),
        ("E=mc^2", "E = mc^2"),
        ("a+b", "a + b"),
        ("{x+y}^2", "{x + y}^2"),
        ("a_i + bⱼ = c₁₂", "a_i + b_j = c_{12}"),
        ("α+β≤π", r"\alpha + \beta \leq \pi"),
        ("θ ≠ ω ≥ γ ± 2", r"\theta \neq \omega \geq \gamma \pm 2"),
        ("π ≈ 3.14", r"\pi \approx 3.14"),
        ("x²+y²=z²", "x^2 + y^2 = z^2"),
        ("√(x² + y²)", r"\sqrt{x^2 + y^2}"),
        ("√π", r"\sqrt{\pi}"),
        ("a/b", r"\frac{a}{b}"),
        ("y=(a + b) / c", r"y = \frac{a + b}{c}"),
        ("1/2 + 3/4", r"\frac{1}{2} + \frac{3}{4}"),
        ("∑_{i=1}^{n} x_i", r"\sum_{i=1}^{n} x_i"),
        ("∑(i=1)^n xᵢ", r"\sum_{i=1}^{n} x_i"),
        ("∑ᵢ₌₁ⁿ xᵢ", r"\sum_{i=1}^{n} x_i"),
        ("∑ i=1 to n x_i", r"\sum_{i=1}^{n} x_i"),
        ("∏_1^n a_i", r"\prod_{1}^{n} a_i"),
        ("∫_0^∞ e^{-x} dx", r"\int_{0}^{\infty} e^{-x} dx"),
        ("∫₀^∞ e⁻ˣ dx", r"\int_{0}^{\infty} e^{-x} dx"),
        (r"\sqrt{\frac{x_1}{y^2}}", r"\sqrt{\frac{x_1}{y^2}}"),
    ] {
        let result = extract_math(&[line(input, 0.2)]);
        assert_eq!(result.len(), 1, "{input}");
        assert_eq!(result[0].latex, expected, "{input}");
        assert_eq!(result[0].original, input);
        assert_eq!(result[0].line_indices, [0]);
    }
}

#[test]
fn stacked_fractions_are_centered_and_consume_their_operands_only_once() {
    let spans = [
        span("c", 0.23, 0.22, 0.04, 0.04),
        span("x²", 0.7, 0.1, 0.08, 0.04),
        span("a + b", 0.15, 0.1, 0.2, 0.04),
        span("─────", 0.1, 0.17, 0.3, 0.01),
        span("y²", 0.7, 0.22, 0.08, 0.04),
        span("—", 0.68, 0.17, 0.12, 0.01),
        span("=", 0.2, 0.5, 0.03, 0.04),
        span("x", 0.15, 0.5, 0.04, 0.04),
        span("5", 0.24, 0.5, 0.04, 0.04),
    ];
    let result = extract_math(&spans);
    assert_eq!(result.len(), 3);
    let first = &result[0];
    assert_eq!(first.latex, r"\frac{a + b}{c}");
    assert_eq!(first.original, "a + b\n─────\nc");
    assert_eq!(first.line_indices, [2, 3, 0]);
    near(first.x, 0.1);
    near(first.y, 0.1);
    near(first.w, 0.3);
    near(first.h, 0.16);
    assert_eq!(result[1].latex, r"\frac{x^2}{y^2}");
    assert_eq!(result[2].latex, "x = 5");
    assert_eq!(result[2].line_indices, [7, 6, 8]);
}

#[test]
fn prose_code_unrelated_boxes_and_invalid_geometry_are_not_formulas() {
    for text in [
        "This is normal prose.",
        "The total = 20 items.",
        "Save and/or share.",
        "按下 Ctrl + C 复制",
        "https://example.com/?n=2",
        "/usr/bin/crisp",
        "phys_footprint",
        "let x = a/b;",
        "Version 2.0",
        "12/28/2026",
        r"\input{x}",
        "A/B testing",
        "x^",
        "------",
        "The value of π is about 3.14.",
        "12345",
        "No math here!",
    ] {
        assert!(extract_math(&[line(text, 0.1)]).is_empty(), "{text}");
    }
    let disconnected = [
        span("a", 0.1, 0.1, 0.1, 0.03),
        span("—", 0.1, 0.14, 0.1, 0.01),
        span("b", 0.8, 0.16, 0.1, 0.03),
        span("b", 0.1, 0.8, 0.1, 0.03),
        line("x=y", f64::INFINITY),
    ];
    assert!(extract_math(&disconnected).is_empty());
    assert!(extract_math(&[]).is_empty());
}

fn attribute(tag: &str, key: &str) -> f64 {
    let (_, value) = tag.split_once(&format!(r#"{key}=""#)).unwrap();
    value.split_once('"').unwrap().0.parse().unwrap()
}

fn glyph(svg: &str, value: &str) -> (f64, f64, f64) {
    let tag = svg
        .split("<text ")
        .skip(1)
        .find(|part| part.contains(&format!(">{value}</text>")))
        .unwrap_or_else(|| panic!("missing {value:?} in {svg}"));
    (
        attribute(tag, "x"),
        attribute(tag, "y"),
        attribute(tag, "font-size"),
    )
}

#[test]
fn svg_fraction_and_radical_enclose_nested_content() {
    let svg = render_latex_svg(r"\sqrt{\frac{a+b}{c}}");
    assert!(svg.starts_with(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 "#));
    assert!(svg.ends_with("</svg>"));
    assert_eq!(svg.matches("<line ").count(), 1);
    assert_eq!(svg.matches("<path d=\"M").count(), 1);
    assert_eq!(
        svg.matches("<text ").count(),
        svg.matches("</text>").count()
    );
    let bar = svg.split_once("<line ").unwrap().1;
    let axis = attribute(bar, "y1");
    near(axis, attribute(bar, "y2"));
    let (ax, ay, _) = glyph(&svg, "a");
    let (bx, by, _) = glyph(&svg, "b");
    let (cx, cy, _) = glyph(&svg, "c");
    assert!(attribute(bar, "x1") < ax && ax < cx && cx < bx && bx < attribute(bar, "x2"));
    near(ay, by);
    assert!(ay < axis && axis < cy);
    assert!(svg.contains(r#"stroke="currentColor""#));
}

#[test]
fn svg_scripts_share_a_column_and_operator_limits_straddle_the_base() {
    for latex in ["x_i^2", "x^{2}_{i}"] {
        let svg = render_latex_svg(latex);
        let (x, base, size) = glyph(&svg, "x");
        let (sx, sup, sup_size) = glyph(&svg, "2");
        let (ix, sub, sub_size) = glyph(&svg, "i");
        assert!(sup < base && base < sub && sx > x);
        near(ix, sx);
        assert!(sup_size < size && sub_size < size);
    }
    let svg =
        render_latex_svg(r"\sum_{i=1}^{n} \alpha_i + \prod_{k=1}^{m} \beta_k + \int_0^\infty x dx");
    let (_, base, _) = glyph(&svg, "∑");
    assert!(glyph(&svg, "n").1 < base && base < glyph(&svg, "i").1);
    for ch in ["α", "β", "∏", "∫", "∞"] {
        assert!(svg.contains(&format!(">{ch}</text>")), "{svg}");
    }
}

#[test]
fn svg_escapes_raw_input_text_commands_and_malformed_groups() {
    let attack = r#"</text><script>alert("x"&'y')</script><svg onload="boom">"#;
    let hostile = format!(r"\text{{{attack}}}");
    for input in [attack, &hostile, &format!(r"\frac{{{attack}")] {
        let svg = render_latex_svg(input);
        for entity in ["&lt;", "&gt;", "&amp;", "&quot;", "&apos;"] {
            assert!(svg.contains(entity), "{svg}");
        }
        assert!(!svg.contains("<script"));
        assert_eq!(svg.matches("<svg").count(), 1);
        assert_eq!(
            svg.matches("<text ").count(),
            svg.matches("</text>").count()
        );
        assert!(svg.ends_with("</svg>"));
    }
    let deep = r"\sqrt{".repeat(10_000) + "<x>\0\u{b}\u{fffe}";
    let svg = render_latex_svg(&deep);
    assert!(svg.contains("&lt;x&gt;���"));
    assert!(!svg.contains(['\0', '\u{b}', '\u{fffe}']));
    assert!(render_latex_svg("").ends_with("</svg>"));
}

#[test]
fn provider_only_sees_prose_after_a_matching_fence() {
    let lines = [
        "````markdown",
        "```text",
        "hidden example",
        "```",
        "still hidden",
        "~~~~",
        "````more",
        "still local",
        "  ````` \t",
        "Translate this.",
        "~~~~",
        "~~~",
        "````",
        "unclosed secret",
    ];
    let spans: Vec<_> = lines
        .iter()
        .enumerate()
        .map(|(i, text)| line(text, 0.06 * i as f64))
        .collect();
    let calls = RefCell::new(Vec::new());
    let provider = FnProvider::new("observe", |s, _, _| {
        calls.borrow_mut().push(s.to_owned());
        Ok(s.to_owned())
    });
    let result = translate_paragraphs(&spans, &provider, None, "zh").unwrap();
    assert_eq!(*calls.borrow(), ["Translate this."]);
    assert_eq!(result.blocks[0].translated, lines[..9].join("\n"));
    assert_eq!(result.blocks[2].translated, lines[10..].join("\n"));
}

#[test]
fn provider_never_sees_parts_of_quoted_or_escaped_paths() {
    for path in [
        r#""/Users/team/Secret Project Details.txt""#,
        r#"'/home/team/Secret Project Details.txt'"#,
        r#""C:\Users\team\Secret Project Details.txt""#,
        r#"'\\server\Secret Project\Details.txt'"#,
        r"/Users/team/Secret\ Project\ Details.txt",
        r"C:\Users\team\Secret\ Project\ Details.txt",
        r#"--file="/Users/team/Secret Project Details.txt""#,
        r#"`open "/Users/team/Secret Project Details.txt"`"#,
    ] {
        let text = format!("See {path} today");
        let provider = FnProvider::new("observe", |s, _, _| {
            assert_eq!(s, "See \u{e000}0\u{e001} today");
            Ok(s.to_owned())
        });
        let result = translate_paragraphs(&[line(&text, 0.1)], &provider, None, "zh").unwrap();
        assert!(!result.blocks[0].preserved_code);
        assert_eq!(result.blocks[0].translated, text);
    }
}
