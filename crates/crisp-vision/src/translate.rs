//! Layout-aware translation. Each paragraph has independent numbered tokens.
//! The local Bergamot engine can process several paragraphs in one request.
#![forbid(unsafe_code)]

use crate::{
    OcrSpan,
    layout::{self, Bounds},
};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use std::{fmt::Write, io, sync::LazyLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockKind {
    Prose,
    Code,
    Heading,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextBlock {
    pub kind: BlockKind,
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// Indices into the original slice in visual reading order.
    pub line_indices: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TranslatedBlock {
    pub original: String,
    pub translated: String,
    pub preserved_code: bool,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SideBySideTranslation {
    pub blocks: Vec<TranslatedBlock>,
}

impl SideBySideTranslation {
    pub fn to_markdown(&self) -> String {
        let mut table = String::from("| Original | Translation |\n| --- | --- |");
        for block in &self.blocks {
            let cell = |s: &str| {
                let value = s
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
                    .replace('\\', "\\\\")
                    .replace('|', "\\|")
                    .replace("\r\n", "\n")
                    .replace(['\r', '\n'], "<br>");
                if block.preserved_code {
                    format!("<code>{value}</code>")
                } else {
                    value
                }
            };
            write!(
                table,
                "\n| {} | {} |",
                cell(&block.original),
                cell(&block.translated)
            )
            .unwrap();
        }
        table
    }
}

/// Providers must retain each placeholder (`\u{E000}0\u{E001}`, etc.)
/// or its ASCII equivalent exactly once. Tokens may move with the translation.
pub trait TranslationProvider {
    /// Only the bundled offline engine accepts multiple masked paragraphs.
    fn local_batch(&self, _target: &str) -> Option<&crate::BergamotPackProvider> {
        None
    }
    fn name(&self) -> &str;
    /// Machine translation engines can discard private-use codepoints.
    fn ascii_placeholders(&self) -> bool {
        false
    }
    fn translate(
        &self,
        text: &str,
        source_lang: Option<&str>,
        target_lang: &str,
    ) -> io::Result<String>;
}

pub struct FnProvider<F> {
    name: String,
    translate: F,
}

impl<F: Fn(&str, Option<&str>, &str) -> io::Result<String>> FnProvider<F> {
    pub fn new(name: impl Into<String>, translate: F) -> Self {
        Self {
            name: name.into(),
            translate,
        }
    }
}

impl<F: Fn(&str, Option<&str>, &str) -> io::Result<String>> TranslationProvider for FnProvider<F> {
    fn name(&self) -> &str {
        &self.name
    }

    fn translate(
        &self,
        text: &str,
        source_lang: Option<&str>,
        target_lang: &str,
    ) -> io::Result<String> {
        (self.translate)(text, source_lang, target_lang)
    }
}

/// Small English ↔ Simplified Chinese demonstration glossary. Unrecognized
/// words are copied verbatim. This is not a general machine translation model.
#[derive(Clone, Copy, Debug, Default)]
pub struct OfflineGlossaryProvider;

impl TranslationProvider for OfflineGlossaryProvider {
    fn name(&self) -> &str {
        "offline-glossary"
    }

    fn translate(
        &self,
        text: &str,
        source_lang: Option<&str>,
        target_lang: &str,
    ) -> io::Result<String> {
        const WORDS: &[(&str, &str)] = &[
            ("hello", "你好"),
            ("world", "世界"),
            ("screenshot", "截图"),
            ("clipboard", "剪贴板"),
            ("copy", "复制"),
            ("paste", "粘贴"),
            ("save", "保存"),
            ("image", "图像"),
            ("text", "文本"),
            ("settings", "设置"),
            ("project", "项目"),
            ("ready", "就绪"),
        ];
        fn language(tag: &str) -> &str {
            tag.split(['-', '_']).next().unwrap_or_default()
        }
        let target = language(target_lang);
        if let Some(source) = source_lang.map(language) {
            if source.eq_ignore_ascii_case(target) {
                return Ok(text.to_owned());
            }
            if !["en", "zh"]
                .iter()
                .any(|lang| source.eq_ignore_ascii_case(lang))
            {
                return Err(io::ErrorKind::Unsupported.into());
            }
        }
        if target.eq_ignore_ascii_case("en") {
            Ok(WORDS
                .iter()
                .fold(text.to_owned(), |s, (en, zh)| s.replace(zh, en)))
        } else if target.eq_ignore_ascii_case("zh") {
            static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[a-zA-Z]+\b").unwrap());
            Ok(WORD
                .replace_all(text, |m: &regex_lite::Captures<'_>| {
                    WORDS
                        .iter()
                        .find(|(en, _)| m[0].eq_ignore_ascii_case(en))
                        .map_or_else(|| m[0].to_owned(), |(_, zh)| zh.to_string())
                })
                .into_owned())
        } else {
            Err(io::ErrorKind::Unsupported.into())
        }
    }
}

// A generic token (including --file=...) may stop in the middle of a path.
// Protect quoted paths and shell-escaped spaces before merging inline tokens.
static PATHS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#""[^"\r\n]*?[/\\](?:\\"|[^"\r\n])*"|"#,
        r"'[^'\r\n]*?[/\\](?:\\'|[^'\r\n])*'|",
        r#"(?:[A-Za-z]:|\.{1,2}|~|\b[\w.-]+)?[/\\]"#,
        r#"(?:\\[ \t]|[^\s<>"'`，。；！？、])+"#,
    ))
    .unwrap()
});

// Match larger constructs first so identifiers inside a URL or backticks
// never become independent tokens. Literal delimiters are protected too.
static INLINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\[\[CRISP_|``[^`\n]+``|`[^`\n]+`|",
        r#"(?:(?i:https?://|ftp://|www\.)|(?:[A-Za-z]:|\.{1,2}|~|\b[\w.-]+)?[/\\])"#,
        r#"[^\s<>"'`，。；！？、]+|"#,
        r#"--[a-zA-Z0-9][\w-]*(?:=[^\s,;]+)?|"#,
        r"\b(?:\w*_\w+|[A-Za-z]\w*[a-z0-9][A-Z]\w*|[a-z][A-Z]\w*)\b|",
        "[\u{e000}\u{e001}]",
    ))
    .unwrap()
});

static CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:",
        // Shell prompts, common bare commands and assignments.
        r"(?:[$%>]|PS [^>]+>)\s+|#!|",
        r"(?:crisp|sudo|git|cargo|rustc|npm|npx|pnpm|yarn|pip3?|python3?|node|brew|curl|wget|docker|kubectl|cd|ls|cat|echo|export|mkdir|chmod|grep|bash|zsh|sh|make)\s+\S|",
        r"[\w.]+\s*(?:=[^=]|:=|\+=|-=)|\.{1,2}/\S+\s+|",
        // Common declarations, calls, control flow and JSON.
        r"(?:(?:pub|async|static|public|private)\s+)*(?:fn|def|func|function|class|struct|enum|impl|let|var|const|import|return|print)\s+\S|",
        r"(?:if|while|for|else|match|try|catch)\b.*[{:]\s*$|",
        r"[\w.:]+!?\(.*\)\s*[;{]?$|//|/\*|#include|use \w+::|",
        r#"[{}\[\],;]+$|[{\[]\s*["\d{]|"[^"]+"\s*:|"[^"]*",?$|"#,
        r"(?:true|false|null|-?\d+(?:\.\d+)?),$|\[(?:true|false|null)[,\]]|",
        // JavaScript/JVM, Python and Rust stack frames.
        r#"Traceback \(|File ".+", line \d+|at (?:\S+\s+\(|\S+:\d+)|"#,
        r"(?:[\w.]*(?:Error|Exception)|Caused by):|thread '.+' panicked|stack backtrace:|\d+:\s+\S+::|",
        r"[\w.:]+(?:\s+[*&]?\w+)?(?:\(.*\))?\s*[;{]$)",
    )).unwrap()
});

fn classify(text: &str, tall: bool) -> BlockKind {
    let s = text.trim();
    if text.starts_with("    ")
        || text.starts_with('\t')
        || CODE.is_match(s)
        || INLINE.find(s).is_some_and(|m| m.range() == (0..s.len()))
    {
        return BlockKind::Code;
    }
    let short = s.split_whitespace().count() <= 12 && s.chars().count() <= 90;
    if s.trim_start_matches('#').starts_with(' ') && s.starts_with('#')
        || short && (tall || s.contains(char::is_uppercase) && !s.contains(char::is_lowercase))
    {
        BlockKind::Heading
    } else {
        BlockKind::Prose
    }
}

/// Group adjacent left-aligned lines, allowing more indentation inside code.
/// Headings stay separate. Preserve OCR line breaks for in-place replacement.
pub fn segment_paragraphs(spans: &[OcrSpan]) -> Vec<TextBlock> {
    let lines = layout::lines(spans);
    if lines.is_empty() {
        return Vec::new();
    }
    let mut heights: Vec<_> = lines.iter().map(|l| l.bounds.h).collect();
    let body_height = *heights
        .select_nth_unstable_by((lines.len() - 1) / 2, f64::total_cmp)
        .1;
    let mut blocks: Vec<(TextBlock, Bounds)> = Vec::new();
    let mut fence = None;
    for line in lines {
        let b = line.bounds;
        // An OCR span may itself contain several lines. Keep the entire
        // span local if any part of it belongs to a fenced block.
        let mut code = fence.is_some();
        for part in line.text.lines() {
            let trimmed = part.trim();
            let Some(delimiter @ ('`' | '~')) = trimmed.chars().next() else {
                continue;
            };
            let suffix = trimmed.trim_start_matches(delimiter);
            let length = trimmed.len() - suffix.len();
            match fence {
                Some((opening, minimum))
                    if delimiter == opening && length >= minimum && suffix.is_empty() =>
                {
                    fence = None;
                }
                None if length >= 3 => {
                    fence = Some((delimiter, length));
                    code = true;
                }
                _ => {}
            }
        }
        let kind = if code {
            BlockKind::Code
        } else {
            classify(&line.text, b.h >= 1.25 * body_height)
        };
        // Keep the last line's height for spacing tests. The union may
        // cover many lines and cannot be used as a line-height estimate.
        let previous = blocks.iter_mut().rev().find(|(block, last)| {
            let height = b.h.max(last.h);
            let gap = b.y - (last.y + last.h);
            let indent = if kind == BlockKind::Code { 4.0 } else { 0.8 };
            block.kind == kind
                && kind != BlockKind::Heading
                && (-0.25 * height..=0.85 * height).contains(&gap)
                && (b.x - block.x).abs() <= indent * height
        });
        // Adjacent rows in a bilingual screenshot can require opposite
        // translation directions. Keep their boxes separate so the target
        // language stays visible instead of being painted over by a model.
        let previous = previous.filter(|(block, _)| {
            kind != BlockKind::Prose
                || guess_language(block.text.rsplit('\n').next().unwrap_or_default())
                    == guess_language(&line.text)
        });
        if let Some((block, last)) = previous {
            let bounds = Bounds {
                x: block.x,
                y: block.y,
                w: block.w,
                h: block.h,
            }
            .union(b);
            (block.x, block.y, block.w, block.h) = (bounds.x, bounds.y, bounds.w, bounds.h);
            block.text.push('\n');
            block.text.push_str(&line.text);
            block.line_indices.extend(line.indices);
            *last = b;
        } else {
            blocks.push((
                TextBlock {
                    kind,
                    text: line.text,
                    x: b.x,
                    y: b.y,
                    w: b.w,
                    h: b.h,
                    line_indices: line.indices,
                },
                b,
            ));
        }
    }
    blocks.into_iter().map(|(block, _)| block).collect()
}

pub(crate) fn guess_language(text: &str) -> &'static str {
    if text.chars().any(|c| ('\u{3040}'..='\u{30ff}').contains(&c)) {
        "ja"
    } else if text.chars().any(|c| ('\u{ac00}'..='\u{d7af}').contains(&c)) {
        "ko"
    } else if text.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c)) {
        "zh"
    } else {
        "en"
    }
}

fn mask<'a>(text: &'a str, (open, close): (&str, &str)) -> (String, Vec<&'a str>) {
    let mut masked = String::new();
    let mut tokens = Vec::new();
    let mut cursor = 0;
    let mut ranges: Vec<_> = PATHS
        .find_iter(text)
        .chain(INLINE.find_iter(text))
        .map(|m| m.range())
        .collect();
    ranges.sort_unstable_by_key(|r| r.start);
    let mut ranges = ranges.into_iter().peekable();
    while let Some(mut range) = ranges.next() {
        while let Some(next) = ranges.next_if(|r| r.start < range.end) {
            range.end = range.end.max(next.end);
        }
        let token = text[range.clone()].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
        masked.push_str(&text[cursor..range.start]);
        write!(masked, "{open}{}{close}", tokens.len()).unwrap();
        tokens.push(token);
        cursor = range.start + token.len();
    }
    masked.push_str(&text[cursor..]);
    (masked, tokens)
}

// Expand only markers in the response, never recursively expand an original
// token. Fail explicitly if a provider corrupts, loses or repeats a marker.
fn restore(
    mut text: &str,
    mut tokens: Vec<&str>,
    (open, close): (&str, &str),
) -> io::Result<String> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "translation changed code placeholders",
        )
    };
    let mut output = String::new();
    while let Some((prefix, tail)) = text.split_once(open) {
        let (number, suffix) = tail.split_once(close).ok_or_else(invalid)?;
        let index: usize = number.parse().map_err(|_| invalid())?;
        let token = tokens.get_mut(index).ok_or_else(invalid)?;
        if token.is_empty()
            || (!close.is_ascii() && prefix.contains(close))
            || number != index.to_string()
        {
            return Err(invalid());
        }
        output.push_str(prefix);
        output.push_str(std::mem::take(token));
        text = suffix;
    }
    if (!close.is_ascii() && text.contains(close)) || tokens.iter().any(|token| !token.is_empty()) {
        return Err(invalid());
    }
    output.push_str(text);
    Ok(output)
}

const ASCII_MARKERS: (&str, &str) = ("[[CRISP_", "]]");

impl TextBlock {
    /// Translate a single block so callers can enforce limits before the next request.
    pub fn translate(
        &self,
        provider: &dyn TranslationProvider,
        source_lang: Option<&str>,
        target_lang: &str,
    ) -> io::Result<TranslatedBlock> {
        let preserved_code = self.kind == BlockKind::Code;
        let translated = if preserved_code {
            self.text.clone()
        } else {
            let markers = if provider.ascii_placeholders() {
                ASCII_MARKERS
            } else {
                ("\u{e000}", "\u{e001}")
            };
            let (masked, tokens) = mask(&self.text, markers);
            restore(
                &provider.translate(&masked, source_lang, target_lang)?,
                tokens,
                markers,
            )?
        };
        Ok(self.with_translation(translated))
    }

    fn with_translation(&self, translated: String) -> TranslatedBlock {
        TranslatedBlock {
            original: self.text.clone(),
            translated,
            preserved_code: self.kind == BlockKind::Code,
            x: self.x,
            y: self.y,
            w: self.w,
            h: self.h,
        }
    }
}

/// Apply the caller's input/output limits at the same boundaries irrespective
/// of which local engine is active. Network providers still see one paragraph
/// at a time, so a failed limit check stops subsequent requests.
pub fn translate_into(
    blocks: &[TextBlock],
    provider: &dyn TranslationProvider,
    source: Option<&str>,
    target: &str,
    mut push: impl FnMut(TranslatedBlock) -> io::Result<()>,
) -> io::Result<()> {
    if source.is_none()
        && blocks.len() > 1
        && let Some(engine) = provider.local_batch(target)
    {
        let markers = ASCII_MARKERS;
        let (mut texts, tokens): (Vec<_>, Vec<_>) = blocks
            .iter()
            .map(|block| {
                if block.kind == BlockKind::Code {
                    (String::new(), vec![])
                } else {
                    mask(&block.text, markers)
                }
            })
            .unzip();
        engine.translate_many(&mut texts, target)?;
        for ((block, text), tokens) in blocks.iter().zip(texts).zip(tokens) {
            let translated = if block.kind == BlockKind::Code {
                block.text.clone()
            } else {
                restore(&text, tokens, markers)?
            };
            push(block.with_translation(translated))?;
        }
    } else {
        for block in blocks {
            push(block.translate(provider, source, target)?)?;
        }
    }
    Ok(())
}

/// Produce overlay replacements with the exact input boxes. Code never goes
/// to the provider. Provider I/O and placeholder failures abort the operation.
pub fn translate_blocks(
    blocks: &[TextBlock],
    provider: &dyn TranslationProvider,
    source_lang: Option<&str>,
    target_lang: &str,
) -> io::Result<Vec<TranslatedBlock>> {
    let mut rows = Vec::with_capacity(blocks.len());
    translate_into(blocks, provider, source_lang, target_lang, |row| {
        rows.push(row);
        Ok(())
    })?;
    Ok(rows)
}

/// Segment and translate once for both pin overlays and side-by-side export.
pub fn translate_paragraphs(
    spans: &[OcrSpan],
    provider: &dyn TranslationProvider,
    source_lang: Option<&str>,
    target_lang: &str,
) -> io::Result<SideBySideTranslation> {
    Ok(SideBySideTranslation {
        blocks: translate_blocks(
            &segment_paragraphs(spans),
            provider,
            source_lang,
            target_lang,
        )?,
    })
}
