use crate::ClipboardSnapshot;
use base64::{Engine, engine::general_purpose::STANDARD};
use html5gum::{Token, Tokenizer};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transform {
    StripHtml,
    Trim,
    JsonPretty,
    JsonMinify,
    UrlEncode,
    UrlDecode,
    Base64Encode,
    Base64Decode,
    Uppercase,
    Lowercase,
}

impl ClipboardSnapshot {
    /// Plain-text paste strips rich formats, preferring each item's supplied
    /// text to an HTML fallback. Apply optional transforms to the joined text.
    pub fn plain_text(&self, steps: &[Transform]) -> io::Result<Option<String>> {
        let texts: Vec<_> = self
            .derive()
            .into_iter()
            .filter_map(|item| item.plain_text)
            .collect();
        if texts.is_empty() {
            return Ok(None);
        }
        transform(&texts.join("\n"), steps).map(Some)
    }
}

/// Transform a portable text copy, leaving the original clipboard intact on failure.
pub fn transform(input: &str, steps: &[Transform]) -> io::Result<String> {
    validate_text(input)?;
    let mut s = input.to_owned();
    for step in steps {
        s = match step {
            Transform::StripHtml => plain_text(&s),
            Transform::Trim => s.trim().to_owned(),
            Transform::JsonPretty | Transform::JsonMinify => {
                let value: serde_json::Value = serde_json::from_str(&s)?;
                if *step == Transform::JsonPretty {
                    serde_json::to_string_pretty(&value)?
                } else {
                    serde_json::to_string(&value)?
                }
            }
            Transform::UrlEncode => {
                const COMPONENT: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
                    .remove(b'-')
                    .remove(b'.')
                    .remove(b'_')
                    .remove(b'~');
                utf8_percent_encode(&s, COMPONENT).to_string()
            }
            Transform::UrlDecode => {
                for (i, _) in s.match_indices('%') {
                    if !s
                        .as_bytes()
                        .get(i + 1..i + 3)
                        .is_some_and(|b| b.iter().all(u8::is_ascii_hexdigit))
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "invalid URL escape",
                        ));
                    }
                }
                percent_decode_str(&s)
                    .decode_utf8()
                    .map_err(io::Error::other)?
                    .into_owned()
            }
            Transform::Base64Encode => STANDARD.encode(s),
            Transform::Base64Decode => {
                String::from_utf8(STANDARD.decode(s).map_err(io::Error::other)?)
                    .map_err(io::Error::other)?
            }
            Transform::Uppercase => s.to_uppercase(),
            Transform::Lowercase => s.to_lowercase(),
        };
        validate_text(&s)?;
    }
    Ok(s)
}

fn validate_text(text: &str) -> io::Result<()> {
    if text.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "NUL in clipboard text",
        ));
    }
    Ok(())
}

pub(crate) fn plain_text(html: &str) -> String {
    let mut text = String::new();
    let mut hidden = None;
    for token in Tokenizer::new(html).flatten() {
        match token {
            Token::EndTag(tag) if hidden.as_ref() == Some(&tag.name) => hidden = None,
            _ if hidden.is_some() => continue,
            Token::StartTag(tag) => match tag.name.as_slice() {
                b"script" | b"style" | b"head" => hidden = Some(tag.name),
                b"br" | b"p" | b"div" | b"li" | b"tr"
                    if !text.is_empty() && !text.ends_with('\n') =>
                {
                    text.push('\n')
                }
                _ => {}
            },
            Token::String(s) => text.push_str(&String::from_utf8_lossy(&s)),
            _ => {}
        }
    }
    text
}

/// One portable action, in the same order as the IPC transform kinds.
/// Keep the original pipeline enum (including StripHtml) source-compatible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTransform {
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
}

pub fn apply_transform(input: &str, kind: TextTransform) -> io::Result<String> {
    let step = match kind {
        TextTransform::Trim => Transform::Trim,
        TextTransform::PlainText => Transform::StripHtml,
        TextTransform::JsonPretty => Transform::JsonPretty,
        TextTransform::JsonMinify => Transform::JsonMinify,
        TextTransform::UrlEncode => Transform::UrlEncode,
        TextTransform::UrlDecode => Transform::UrlDecode,
        TextTransform::Base64Encode => Transform::Base64Encode,
        TextTransform::Base64Decode => Transform::Base64Decode,
        TextTransform::Uppercase => Transform::Uppercase,
        TextTransform::Lowercase => Transform::Lowercase,
        TextTransform::TitleCase => {
            validate_text(input)?;
            return Ok(title_case(input));
        }
    };
    transform(input, &[step])
}

fn title_case(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut initial = true;
    for c in input.chars() {
        if c.is_alphabetic() {
            if initial {
                result.extend(c.to_uppercase());
            } else {
                result.extend(c.to_lowercase());
            }
            initial = false;
        } else {
            result.push(c);
            // Apostrophes inside contractions are not word boundaries.
            if !c.is_numeric() && !matches!(c, '\'' | '’') {
                initial = true;
            }
        }
    }
    result
}
