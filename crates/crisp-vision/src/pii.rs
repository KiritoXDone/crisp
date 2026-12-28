#![forbid(unsafe_code)]

use crate::OcrSpan;
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use std::{cmp::Reverse, net::Ipv4Addr, ops::Range, sync::LazyLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PiiKind {
    ApiKey,
    SecretAssignment,
    Jwt,
    PrivateKey,
    Email,
    Phone,
    CreditCard,
    NationalId,
    Ipv4Private,
}

/// Sensitive preview data. Do not log, persist or include it in sanitized exports.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PiiDetection {
    pub kind: PiiKind,
    pub matched_value: String,
    pub preserved_label: Option<String>,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub source_span_index: usize,
}

// All regexes are constants. Compile once on first use in the vision worker.
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    // Group 1 includes the label and optional authentication scheme. The
    // remaining groups capture double-quoted, single-quoted or bare values.
    Regex::new(concat!(
        r"(?i)(\b(?:(?:[a-z0-9]+[_-])*",
        r"(?:api[_ -]?key|password|passwd|pwd|token|secret|authorization)",
        r#"["']?[ \t]*[:=：][ \t]*(?:(?:bearer|basic)[ \t]+)?|bearer[ \t]+))"#,
        r#"(?:"((?:\\.|[^"\\])+)"|'((?:\\.|[^'\\])+)'|([^\s"',;，；。]+))"#,
    ))
    .unwrap()
});
static API_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\b(?:sk-[\w-]{5,}|gh[po]_\w{5,}|AKIA[0-9A-Z]{16}|",
        r"xox[baprs]-[a-zA-Z0-9-]{5,})\b",
    ))
    .unwrap()
});
static JWT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\beyJ[\w-]+\.eyJ[\w-]+\.[\w-]+").unwrap());
static KEY_BEGIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----").unwrap());
static KEY_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-----END (?:[A-Z0-9]+ )*PRIVATE KEY-----").unwrap());
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b[\w%+-]+(?:\.[\w%+-]+)*@(?:[a-zA-Z0-9-]+\.)+[a-zA-Z]{2,}\b").unwrap()
});
static PHONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\+[1-9](?:[ .()-]{0,3}\d){7,14}\b|\b1[3-9]\d{9}\b|",
        r"(?:\b1[ .-]?)?(?:\([2-9]\d{2}\)|\b[2-9]\d{2})[ .-]?\d{3}[ .-]?\d{4}\b",
    ))
    .unwrap()
});
static CARD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:\d[ -]?){12,18}\d\b").unwrap());
static RESIDENT_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b[1-9]\d{5}(?:19|20)\d{2}(?:0[1-9]|1[012])(?:0[1-9]|[12]\d|3[01])\d{3}[\dXx]\b")
        .unwrap()
});
static SSN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b\d{3}-\d{2}-\d{4}\b").unwrap());
static IP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:\d{1,3}\.){3}\d{1,3}\b").unwrap());

pub(crate) fn is_email(text: &str) -> bool {
    EMAIL
        .find(text)
        .is_some_and(|m| m.range() == (0..text.len()))
}

fn luhn(card: &str) -> bool {
    let mut sum = 0;
    for (i, digit) in card.bytes().rev().filter(u8::is_ascii_digit).enumerate() {
        let mut value = u32::from(digit - b'0');
        if i % 2 == 1 {
            value *= 2;
            if value > 9 {
                value -= 9;
            }
        }
        sum += value;
    }
    sum != 0 && sum % 10 == 0
}

// RESIDENT_ID guarantees 17 ASCII digits followed by a digit or X.
fn valid_resident_id(value: &str) -> bool {
    const WEIGHTS: [usize; 17] = [7, 9, 10, 5, 8, 4, 2, 1, 6, 3, 7, 9, 10, 5, 8, 4, 2];
    let sum: usize = value
        .bytes()
        .zip(WEIGHTS)
        .map(|(digit, weight)| usize::from(digit - b'0') * weight)
        .sum();
    b"10X98765432"[sum % 11] == value.as_bytes()[17].to_ascii_uppercase()
}

struct Hit<'a> {
    kind: PiiKind,
    bytes: Range<usize>,
    label: Option<&'a str>,
}

fn private_key_range(text: &str, in_key: &mut bool) -> Option<Range<usize>> {
    // A crop may omit the footer. Continue on encoded lines without treating
    // all unrelated text below an unmatched header as part of a key.
    let body = text.trim().trim_end_matches('=');
    let encoded = body.len() >= 8
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'\r' | b'\n'));
    let continuing = *in_key && (encoded || KEY_END.is_match(text));
    *in_key = false;
    let start = if continuing {
        0
    } else {
        KEY_BEGIN.find(text)?.start()
    };
    let end = KEY_END.find(&text[start..]);
    *in_key = end.is_none();
    Some(start..end.map_or(text.len(), |m| start + m.end()))
}

fn find_hits<'a>(text: &'a str, in_key: &mut bool) -> Vec<Hit<'a>> {
    let mut hits = Vec::new();
    if let Some(bytes) = private_key_range(text, in_key) {
        hits.push(Hit {
            kind: PiiKind::PrivateKey,
            bytes,
            label: None,
        });
    }

    for captures in ASSIGNMENT.captures_iter(text) {
        let Some(label) = captures.get(1) else {
            continue;
        };
        if let Some(value) = (2..=4).find_map(|i| captures.get(i)) {
            hits.push(Hit {
                kind: PiiKind::SecretAssignment,
                bytes: value.range(),
                label: Some(label.as_str()),
            });
        }
    }

    for (pattern, kind) in [
        (&*API_KEY, PiiKind::ApiKey),
        (&*JWT, PiiKind::Jwt),
        (&*EMAIL, PiiKind::Email),
        (&*PHONE, PiiKind::Phone),
        (&*RESIDENT_ID, PiiKind::NationalId),
        (&*SSN, PiiKind::NationalId),
        (&*CARD, PiiKind::CreditCard),
        (&*IP, PiiKind::Ipv4Private),
    ] {
        for found in pattern.find_iter(text) {
            let value = found.as_str();
            let valid = match kind {
                PiiKind::CreditCard => luhn(value) && !RESIDENT_ID.is_match(value),
                PiiKind::NationalId if value.len() == 18 => valid_resident_id(value),
                PiiKind::NationalId => {
                    !["000", "666", "9"]
                        .iter()
                        .any(|prefix| value.starts_with(prefix))
                        && &value[4..6] != "00"
                        && &value[7..] != "0000"
                }
                PiiKind::Ipv4Private => value.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_private()),
                _ => true,
            };
            if valid {
                hits.push(Hit {
                    kind,
                    bytes: found.range(),
                    label: None,
                });
            }
        }
    }
    // An assignment and its token/JWT may describe the exact same value.
    // Prefer the labelled match, covering the union once without its prefix.
    hits.sort_by_key(|hit| (hit.bytes.start, hit.label.is_none(), Reverse(hit.bytes.end)));
    let mut merged: Vec<Hit<'_>> = Vec::new();
    for hit in hits {
        if let Some(previous) = merged.last_mut()
            && hit.bytes.start < previous.bytes.end
        {
            previous.bytes.end = previous.bytes.end.max(hit.bytes.end);
        } else {
            merged.push(hit);
        }
    }
    merged
}

/// Return candidate value boxes. The OCR API exposes line geometry, so horizontal
/// extents are proportional estimates in Unicode characters, never UTF-8 bytes.
/// Spans should be supplied in reading order for multi-line PEM blocks.
pub fn detect_pii(spans: &[OcrSpan]) -> Vec<PiiDetection> {
    let mut output = Vec::new();
    let mut in_key = false;
    for (index, span) in spans.iter().enumerate().filter(|(_, s)| s.is_usable()) {
        let hits = find_hits(&span.text, &mut in_key);
        if hits.is_empty() {
            continue;
        }
        let total = span.text.chars().count() as f64;
        let mut offset = 0;
        let mut chars = 0;
        for hit in hits {
            chars += span.text[offset..hit.bytes.start].chars().count();
            let value = &span.text[hit.bytes.clone()];
            let x = span.x + span.w * (chars as f64 / total);
            chars += value.chars().count();
            let right = span.x + span.w * (chars as f64 / total);
            offset = hit.bytes.end;
            let detection = PiiDetection {
                kind: hit.kind,
                matched_value: value.to_owned(),
                preserved_label: hit.label.map(str::to_owned),
                x,
                y: span.y,
                w: right - x,
                h: span.h,
                source_span_index: index,
            };
            merge_duplicate(&mut output, detection);
        }
    }
    output
}

// Duplicate overlapping OCR observations must not generate stacked redactions.
// Keep separate occurrences of the same value in distinct parts of the image.
fn merge_duplicate(output: &mut Vec<PiiDetection>, hit: PiiDetection) {
    if let Some(old) = output.iter_mut().find(|old| {
        old.x < hit.x + hit.w
            && hit.x < old.x + old.w
            && old.y < hit.y + hit.h
            && hit.y < old.y + old.h
            && old.matched_value == hit.matched_value
    }) {
        let right = (old.x + old.w).max(hit.x + hit.w);
        let bottom = (old.y + old.h).max(hit.y + hit.h);
        old.x = old.x.min(hit.x);
        old.y = old.y.min(hit.y);
        old.w = right - old.x;
        old.h = bottom - old.y;
        if old.preserved_label.is_none() && hit.preserved_label.is_some() {
            old.preserved_label = hit.preserved_label;
            old.kind = hit.kind;
            old.source_span_index = hit.source_span_index;
        }
    } else {
        output.push(hit);
    }
}
