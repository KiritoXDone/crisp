use crate::ClipboardSnapshot;
use base64::{Engine, engine::general_purpose::STANDARD};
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
            Transform::JsonPretty => format_json(&s, true)?,
            Transform::JsonMinify => format_json(&s, false)?,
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

fn format_json(input: &str, pretty: bool) -> io::Result<String> {
    serde_json::from_str::<serde::de::IgnoredAny>(input)?;
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut depth = 0usize;
    let mut i = 0usize;
    let skip_ws = |mut idx: usize| {
        while idx < bytes.len() && matches!(bytes[idx], b' ' | b'\t' | b'\r' | b'\n') {
            idx += 1;
        }
        idx
    };
    let push_indent = |buf: &mut String, level: usize| {
        for _ in 0..level {
            buf.push_str("  ");
        }
    };
    while {
        i = skip_ws(i);
        i < bytes.len()
    } {
        match bytes[i] {
            b'"' => {
                let start = i;
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
                out.push_str(&input[start..i]);
            }
            b'{' | b'[' => {
                let open = bytes[i];
                let close = if open == b'{' { b'}' } else { b']' };
                out.push(char::from(open));
                let next = skip_ws(i + 1);
                if next < bytes.len() && bytes[next] == close {
                    out.push(char::from(close));
                    i = next + 1;
                } else {
                    i = next;
                    if pretty {
                        depth += 1;
                        out.push('\n');
                        push_indent(&mut out, depth);
                    }
                }
            }
            b'}' | b']' => {
                if pretty {
                    depth = depth.saturating_sub(1);
                    out.push('\n');
                    push_indent(&mut out, depth);
                }
                out.push(char::from(bytes[i]));
                i += 1;
            }
            b',' => {
                out.push(',');
                i += 1;
                if pretty {
                    out.push('\n');
                    push_indent(&mut out, depth);
                }
            }
            b':' => {
                out.push(':');
                if pretty {
                    out.push(' ');
                }
                i += 1;
            }
            _ => {
                let start = i;
                while i < bytes.len()
                    && !matches!(
                        bytes[i],
                        b' ' | b'\t' | b'\r' | b'\n' | b'{' | b'}' | b'[' | b']' | b',' | b':'
                    )
                {
                    i += 1;
                }
                out.push_str(&input[start..i]);
            }
        }
    }
    Ok(out)
}

pub(crate) fn plain_text(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut text = String::with_capacity(html.len());
    let mut hidden: Option<&'static str> = None;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if bytes[i..].starts_with(b"<!--") {
                i = bytes[i + 4..]
                    .windows(3)
                    .position(|w| w == b"-->")
                    .map_or(bytes.len(), |p| i + 4 + p + 3);
                continue;
            }
            let next = bytes.get(i + 1).copied();
            if matches!(next, Some(b'!' | b'?')) {
                i = bytes[i + 2..]
                    .iter()
                    .position(|&b| b == b'>')
                    .map_or(bytes.len(), |p| i + 2 + p + 1);
                continue;
            }
            let is_tag_start = match next {
                Some(b'/') => bytes.get(i + 2).is_some_and(u8::is_ascii_alphabetic),
                Some(b) => b.is_ascii_alphabetic(),
                None => false,
            };
            if is_tag_start && let Some(end) = find_tag_end(bytes, i + 1) {
                let inner = html[i + 1..end].trim();
                let (closing, rest) = inner
                    .strip_prefix('/')
                    .map_or((false, inner), |r| (true, r.trim_start()));
                let self_closing = !closing && rest.ends_with('/');
                let name_end = rest
                    .bytes()
                    .position(|b| !b.is_ascii_alphanumeric())
                    .unwrap_or(rest.len());
                let name = &rest[..name_end];
                if let Some(tag) = hidden {
                    if closing && name.eq_ignore_ascii_case(tag) {
                        hidden = None;
                    }
                } else if !closing {
                    if !self_closing && name.eq_ignore_ascii_case("script") {
                        hidden = Some("script");
                    } else if !self_closing && name.eq_ignore_ascii_case("style") {
                        hidden = Some("style");
                    } else if !self_closing && name.eq_ignore_ascii_case("head") {
                        hidden = Some("head");
                    } else if (name.eq_ignore_ascii_case("br")
                        || name.eq_ignore_ascii_case("p")
                        || name.eq_ignore_ascii_case("div")
                        || name.eq_ignore_ascii_case("li")
                        || name.eq_ignore_ascii_case("tr"))
                        && !text.is_empty()
                        && !text.ends_with('\n')
                    {
                        text.push('\n');
                    }
                }
                i = end + 1;
                continue;
            }
            if hidden.is_none() {
                text.push('<');
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'&' {
            if hidden.is_none() {
                if let Some((decoded, consumed)) = decode_entity(&html[i..]) {
                    text.push(decoded);
                    i += consumed;
                    continue;
                }
                text.push('&');
            }
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && bytes[i] != b'<' && bytes[i] != b'&' {
            i += 1;
        }
        if hidden.is_none() {
            text.push_str(&html[start..i]);
        }
    }
    text
}

fn find_tag_end(bytes: &[u8], mut i: usize) -> Option<usize> {
    let mut quote = 0u8;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn decode_entity(slice: &str) -> Option<(char, usize)> {
    let limit = slice.len().min(14);
    let end = slice.as_bytes()[1..limit].iter().position(|&b| b == b';')? + 1;
    let body = &slice[1..end];
    let ch = if let Some(rest) = body.strip_prefix('#') {
        let code = if let Some(hex) = rest.strip_prefix('x').or_else(|| rest.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            rest.parse::<u32>().ok()?
        };
        if code == 0 {
            return None;
        }
        char::from_u32(code)?
    } else {
        match body {
            "amp" | "AMP" => '&',
            "lt" | "LT" => '<',
            "gt" | "GT" => '>',
            "quot" | "QUOT" => '"',
            "apos" => '\'',
            "nbsp" => '\u{00A0}',
            "copy" | "COPY" => '©',
            "reg" | "REG" => '®',
            "trade" => '™',
            "ndash" => '–',
            "mdash" => '—',
            "hellip" => '…',
            "lsquo" => '‘',
            "rsquo" => '’',
            "ldquo" => '“',
            "rdquo" => '”',
            "bull" => '•',
            "middot" => '·',
            "times" => '×',
            "divide" => '÷',
            "plusmn" => '±',
            _ => return None,
        }
    };
    Some((ch, end + 1))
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
    SingleLine,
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
        TextTransform::SingleLine => {
            validate_text(input)?;
            let mut result = String::with_capacity(input.len());
            for word in input.split_whitespace() {
                if !result.is_empty() {
                    result.push(' ');
                }
                result.push_str(word);
            }
            return Ok(result);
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
