#![forbid(unsafe_code)]

use crate::{OcrSpan, layout::Bounds};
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
static KEY_MARKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)-(?:\s*-){4}\s*(BEGIN|END)\s+",
        r"((?:[A-Z0-9]+\s+)*PRIVATE\s+KEY)\s*-(?:\s*-){4}",
    ))
    .unwrap()
});
static KEY_HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:Proc-Type|DEK-Info)\s*:").unwrap());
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

// A crop can omit a footer. Limit that fallback to plausible key material,
// without ending the search for a matching footer at the first OCR error.
fn key_material(text: &str) -> bool {
    let text = text.trim();
    let body = text.trim_end_matches('=');
    text.is_empty()
        || KEY_HEADER.is_match(text)
        || (body.len() >= 8 || text.ends_with('='))
            && body
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'\r' | b'\n'))
}

fn private_key_ranges(spans: &[OcrSpan]) -> Vec<Vec<Range<usize>>> {
    let mut ranges = vec![Vec::new(); spans.len()];
    let mut open = None;
    let mut cropped = false;
    for (i, span) in spans.iter().enumerate() {
        cropped = cropped && key_material(&span.text);
        if cropped {
            ranges[i].push(0..span.text.len());
        }
        for marker in KEY_MARKER.captures_iter(&span.text) {
            let label = marker[2]
                .split_whitespace()
                .collect::<String>()
                .to_ascii_uppercase();
            let bounds = marker.get(0).unwrap().range();
            if marker[1].eq_ignore_ascii_case("BEGIN") {
                open = Some((label, i));
                cropped = true;
                ranges[i].push(bounds.start..span.text.len());
            } else if let Some((expected, first)) = &open
                && *expected == label
            {
                // A complete pair takes precedence over all payload heuristics.
                if *first == i {
                    ranges[i].last_mut().unwrap().end = bounds.end;
                } else {
                    for j in first + 1..i {
                        if ranges[j].is_empty() {
                            ranges[j].push(0..spans[j].text.len());
                        }
                    }
                    ranges[i].push(0..bounds.end);
                }
                open = None;
                cropped = false;
            }
        }
    }
    ranges
}

fn card_prefix(value: &str) -> Option<&str> {
    // A following numeric field can be consumed by the greedy card regex.
    // Back up only to group boundaries, never into a contiguous number.
    let mut candidate = value;
    while candidate.bytes().filter(u8::is_ascii_digit).count() >= 13 {
        if luhn(candidate) && !RESIDENT_ID.is_match(candidate) {
            return Some(candidate);
        }
        candidate = candidate.rsplit_once([' ', '-'])?.0;
    }
    None
}

fn find_hits(text: &str, keys: Vec<Range<usize>>) -> Vec<Hit<'_>> {
    let mut hits: Vec<_> = keys
        .into_iter()
        .map(|bytes| Hit {
            kind: PiiKind::PrivateKey,
            bytes,
            label: None,
        })
        .collect();
    for found in CARD.find_iter(text) {
        if let Some(value) = card_prefix(found.as_str()) {
            hits.push(Hit {
                kind: PiiKind::CreditCard,
                bytes: found.start()..found.start() + value.len(),
                label: None,
            });
        }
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
        (&*IP, PiiKind::Ipv4Private),
    ] {
        for found in pattern.find_iter(text) {
            let value = found.as_str();
            let valid = match kind {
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

// OcrSpan is also the public, serializable input for non-native OCR. Keep
// measured boxes separate so a plain span never implies fixed-width glyphs.
#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
pub(crate) struct RangeGeometry {
    boxes: std::collections::HashMap<(blake3::Hash, Range<usize>), Bounds>,
}

#[cfg(any(target_os = "macos", test))]
impl RangeGeometry {
    // Sorting moves the span but preserves its string allocation. Bind the
    // boxes to the actual text and coordinates too. Never cache plaintext.
    fn key(span: &OcrSpan) -> blake3::Hash {
        let mut hash = blake3::Hasher::new();
        hash.update(&span.text.as_ptr().addr().to_ne_bytes());
        for edge in [span.x, span.y, span.w, span.h] {
            hash.update(&edge.to_ne_bytes());
        }
        hash.update(span.text.as_bytes()).finalize()
    }

    pub(crate) fn measure(
        &mut self,
        span: &OcrSpan,
        mut query: impl FnMut(usize, usize) -> Option<Bounds>,
    ) {
        let mut previous = 0;
        let mut units = 0;
        for hit in find_hits(&span.text, vec![]) {
            if hit.bytes == (0..span.text.len()) {
                continue;
            }
            units += span.text[previous..hit.bytes.start].encode_utf16().count();
            let length = span.text[hit.bytes.clone()].encode_utf16().count();
            previous = hit.bytes.end;
            if let Some(bounds) = query(units, length)
                && bounds.x < span.x + span.w
                && span.x < bounds.x + bounds.w
                && bounds.y < span.y + span.h
                && span.y < bounds.y + bounds.h
            {
                self.boxes.insert((Self::key(span), hit.bytes), bounds);
            }
            units += length;
        }
    }

    fn lookup(&self, span: &OcrSpan, bytes: Range<usize>) -> Option<Bounds> {
        self.boxes.get(&(Self::key(span), bytes)).copied()
    }
}

/// Return candidate value boxes in reading order. Use a measured native
/// range when available. Otherwise cover the entire OCR span, since a
/// proportional font can put the value anywhere inside the line.
/// On macOS call once on the original spans, on the recognizing thread,
/// before the next recognition. Other inputs fall back to full spans.
pub fn detect_pii(spans: &[OcrSpan]) -> Vec<PiiDetection> {
    #[cfg(target_os = "macos")]
    {
        let geometry = crate::macos::take_geometry();
        detect_with(spans, |span, bytes| geometry.lookup(span, bytes))
    }
    #[cfg(not(target_os = "macos"))]
    detect_with(spans, |_, _| None)
}

fn detect_with(
    spans: &[OcrSpan],
    lookup: impl Fn(&OcrSpan, Range<usize>) -> Option<Bounds>,
) -> Vec<PiiDetection> {
    let mut output = Vec::new();
    for (index, (span, keys)) in spans.iter().zip(private_key_ranges(spans)).enumerate() {
        if !span.is_usable() {
            continue;
        }
        for hit in find_hits(&span.text, keys) {
            let value = &span.text[hit.bytes.clone()];
            let bounds = lookup(span, hit.bytes).unwrap_or(Bounds {
                x: span.x,
                y: span.y,
                w: span.w,
                h: span.h,
            });
            let detection = PiiDetection {
                kind: hit.kind,
                matched_value: value.to_owned(),
                preserved_label: hit.label.map(str::to_owned),
                x: bounds.x,
                y: bounds.y,
                w: bounds.w,
                h: bounds.h,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_ranges_use_utf16_and_exclude_labels_only_on_the_original_observation() {
        let span = OcrSpan {
            text: "📷 password: 'a🔑b'".into(),
            x: 0.1,
            y: 0.2,
            w: 0.8,
            h: 0.1,
            confidence: 1.0,
        };
        let mut geometry = RangeGeometry::default();
        geometry.measure(&span, |start, length| {
            assert_eq!((start, length), (14, 4));
            Some(Bounds {
                x: 0.51,
                y: 0.2,
                w: 0.32,
                h: 0.1,
            })
        });
        let detect = |s: &OcrSpan| {
            detect_with(std::slice::from_ref(s), |s, range| {
                geometry.lookup(s, range)
            })
            .remove(0)
        };
        let hit = detect(&span);
        assert_eq!(hit.matched_value, "a🔑b");
        assert_eq!((hit.x, hit.w), (0.51, 0.32));
        let copy = detect(&span.clone());
        assert_eq!((copy.x, copy.w), (span.x, span.w));
    }
}
