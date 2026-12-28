//! Heuristic extraction of standalone equations and stacked fractions from
//! OCR line or word boxes. Input coordinates are normalized, top-left based.
#![forbid(unsafe_code)]

mod notation;
mod svg;

pub use svg::render_latex_svg;

use crate::{
    OcrSpan,
    layout::{self, Bounds, Line},
};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MathExpression {
    pub original: String,
    pub latex: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub line_indices: Vec<usize>,
}

// Combine contiguous Unicode scripts into one argument, including signs,
// rather than turning x¹² into two separate superscripts.
fn expand_scripts(s: &str) -> String {
    let mut out = String::new();
    let mut active = None;
    for c in s.chars() {
        let script = [
            ('^', "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼ⁿⁱˣ", b"0123456789+-=nix".as_slice()),
            ('_', "₀₁₂₃₄₅₆₇₈₉₊₋₌ᵢⱼₖₙₓ", b"0123456789+-=ijknx".as_slice()),
        ]
        .into_iter()
        .find_map(|(mark, glyphs, ascii)| {
            glyphs
                .chars()
                .zip(ascii)
                .find(|(ch, _)| *ch == c)
                .map(|(_, value)| (mark, char::from(*value)))
        });
        let next = script.map(|(mark, _)| mark);
        if next != active {
            if active.is_some() {
                out.push('}');
            }
            if let Some(mark) = next {
                out.push(mark);
                out.push('{');
            }
            active = next;
        }
        out.push(script.map_or(c, |(_, value)| value));
    }
    if active.is_some() {
        out.push('}');
    }
    out
}

// Restrict candidates to formula vocabulary. A slash in a URL, an underscore
// in a name or an equals sign in a sentence is insufficient evidence.
fn formula(input: &str, fraction_operand: bool) -> Option<String> {
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\?[a-zA-Z]+").unwrap());
    static LIMIT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"([∑∏])\s*_?\s*([a-zA-Z])\s*=\s*(\d+)\s*(?:\^|to)\s*(\d+|[a-zA-Z])").unwrap()
    });
    let input = input.trim();
    if input.is_empty() || input.starts_with('/') || input.contains("//") || input.contains("==") {
        return None;
    }
    let expanded = expand_scripts(input);
    let text = LIMIT.replace_all(&expanded, "${1}_{$2=$3}^{$4}");
    let mut evidence = fraction_operand;
    let mut operand = false;
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, 'α'..='ω' | '∞') {
            operand = true;
        }
        if "=^_/√+*<>".contains(c) || notation::command(c).is_some() {
            evidence = true;
        } else if !c.is_ascii_alphanumeric() && !c.is_whitespace() && !r"-−(){}[]!.,\".contains(c)
        {
            return None;
        }
    }
    for word in WORD.find_iter(&text).map(|m| m.as_str()) {
        if word.starts_with('\\') {
            evidence = true;
        } else if word.len() > 2
            && !matches!(
                word,
                "sin" | "cos" | "tan" | "log" | "lim" | "exp" | "max" | "min"
            )
        {
            return None;
        }
    }
    if !evidence || !operand || text.ends_with(['=', '/', '+', '-', '−', '*']) {
        return None;
    }
    Some(notation::parse(&text, true)?.latex())
}

fn is_bar(text: &str) -> bool {
    text.trim().chars().all(|c| "-−—―─━_–‾".contains(c))
}

// Select the nearest centered line on each side of the bar. The bar itself
// can be very thin, so measure vertical distance in operand heights.
fn neighbor(lines: &[Line], used: &[bool], bar: Bounds, above: bool) -> Option<usize> {
    lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            let b = line.bounds;
            let offset = (b.x + b.w / 2.0 - (bar.x + bar.w / 2.0)).abs();
            let gap = if above {
                bar.y - (b.y + b.h)
            } else {
                b.y - (bar.y + bar.h)
            };
            (!used[i]
                && offset <= 0.3 * bar.w
                && b.w <= bar.w * 1.5
                && (-0.25 * b.h..=1.5 * b.h).contains(&gap))
            .then_some((i, gap))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// Read expressions in visual order, consuming each source span at most
/// once. Stacked fractions take precedence over individual math lines.
pub fn extract_math(spans: &[OcrSpan]) -> Vec<MathExpression> {
    let lines = layout::lines(spans);
    let mut used = vec![false; lines.len()];
    let mut expressions = Vec::new();
    for (i, bar) in lines
        .iter()
        .enumerate()
        .filter(|(_, line)| is_bar(&line.text))
    {
        let Some(top) = neighbor(&lines, &used, bar.bounds, true) else {
            continue;
        };
        let Some(bottom) = neighbor(&lines, &used, bar.bounds, false) else {
            continue;
        };
        let (a, b) = (&lines[top], &lines[bottom]);
        if let (Some(num), Some(den)) = (formula(&a.text, true), formula(&b.text, true)) {
            let bounds = a.bounds.union(bar.bounds).union(b.bounds);
            used[top] = true;
            used[i] = true;
            used[bottom] = true;
            expressions.push((
                top,
                MathExpression {
                    original: format!("{}\n{}\n{}", a.text, bar.text, b.text),
                    latex: format!(r"\frac{{{num}}}{{{den}}}"),
                    x: bounds.x,
                    y: bounds.y,
                    w: bounds.w,
                    h: bounds.h,
                    line_indices: [&a.indices[..], &bar.indices, &b.indices].concat(),
                },
            ));
        }
    }
    for (i, line) in lines.into_iter().enumerate() {
        if !used[i]
            && let Some(latex) = formula(&line.text, false)
        {
            let Bounds { x, y, w, h } = line.bounds;
            expressions.push((
                i,
                MathExpression {
                    original: line.text,
                    latex,
                    x,
                    y,
                    w,
                    h,
                    line_indices: line.indices,
                },
            ));
        }
    }
    expressions.sort_unstable_by_key(|(i, _)| *i);
    expressions.into_iter().map(|(_, m)| m).collect()
}
