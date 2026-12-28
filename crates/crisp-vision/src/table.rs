#![forbid(unsafe_code)]

use crate::OcrSpan;
use serde::{Deserialize, Serialize};
use std::borrow::Borrow;
use std::ops::Range;

/// Row-major cells. Missing cells are empty strings. The first row supplies
/// the Markdown header and is retained as a normal row in TSV.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedTable {
    pub rows: Vec<Vec<String>>,
}

impl ExtractedTable {
    pub fn to_markdown(&self) -> String {
        let mut lines = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let cells: Vec<_> = row
                .iter()
                .map(|cell| {
                    cell.replace('\\', "\\\\")
                        .replace('|', "\\|")
                        .replace("\r\n", "\n")
                        .replace(['\r', '\n'], "<br>")
                })
                .collect();
            lines.push(format!("| {} |", cells.join(" | ")));
            if i == 0 {
                lines.push(format!("| {} |", vec!["---"; row.len()].join(" | ")));
            }
        }
        lines.join("\n")
    }

    pub fn to_tsv(&self) -> String {
        self.rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| cell.replace(['\t', '\r', '\n'], " "))
                    .collect::<Vec<_>>()
                    .join("\t")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn center(span: &OcrSpan) -> f64 {
    span.y + span.h / 2.0
}

/// Sort by a total order first. A fuzzy comparison inside sort_by would
/// violate transitivity. Use a fixed baseline per row to prevent drift.
pub(crate) fn sort_reading_order<T: Borrow<OcrSpan>>(spans: &mut [T]) -> Vec<Range<usize>> {
    spans.sort_by(|a, b| center(a.borrow()).total_cmp(&center(b.borrow())));
    let mut rows = Vec::new();
    let mut start = 0;
    while start < spans.len() {
        let first = spans[start].borrow();
        let mut end = start + 1;
        while end < spans.len() {
            let next = spans[end].borrow();
            if center(next) - center(first) > 0.5 * first.h.max(next.h) {
                break;
            }
            end += 1;
        }
        spans[start..end].sort_by(|a, b| a.borrow().x.total_cmp(&b.borrow().x));
        rows.push(start..end);
        start = end;
    }
    rows
}

// Intersecting horizontal intervals may be left-, center- or right-aligned.
// Requiring a shared anchor also keeps a long sentence from spanning columns.
fn aligned(a: &OcrSpan, b: &OcrSpan) -> bool {
    let overlap = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let narrow = a.w.min(b.w);
    let tolerance = (0.3 * narrow).max(0.012);
    overlap >= 0.35 * narrow
        && [0.0, 0.5, 1.0]
            .iter()
            .any(|edge| ((a.x + edge * a.w) - (b.x + edge * b.w)).abs() <= tolerance)
}

// Word-level OCR can return several tightly spaced boxes for one sentence.
// Even if two lines start at similar offsets, require space between cells.
fn has_gutter(row: &[&OcrSpan]) -> bool {
    row.windows(2).any(|pair| {
        let (left, right) = (pair[0], pair[1]);
        let advance = |s: &OcrSpan| s.w / s.text.chars().count() as f64;
        right.x - (left.x + left.w) > 0.5 * advance(left).min(advance(right)).min(0.025)
    })
}

/// Reconstruct a grid from OCR cells. Reject one-off alignments and sparse
/// prose before allocating a rectangular result.
pub fn extract_table(spans: &[OcrSpan]) -> Option<ExtractedTable> {
    let mut cells: Vec<_> = spans.iter().filter(|s| s.is_usable()).collect();
    let rows = sort_reading_order(&mut cells);
    if cells.len() < 4
        || rows
            .iter()
            .filter(|row| has_gutter(&cells[row.start..row.end]))
            .count()
            < 2
    {
        return None;
    }

    let mut entries = Vec::with_capacity(cells.len());
    for (row, range) in rows.iter().enumerate() {
        for &span in &cells[range.clone()] {
            entries.push((row, span));
        }
    }
    entries.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
    let mut columns: Vec<Vec<(usize, &OcrSpan)>> = Vec::new();
    for (row, span) in entries {
        if let Some(column) = columns.last_mut()
            && aligned(column[0].1, span)
        {
            column.push((row, span));
        } else {
            columns.push(vec![(row, span)]);
        }
    }

    let area = rows.len().checked_mul(columns.len())?;
    if columns.iter().filter(|col| col.len() >= 2).count() < 2 || area > cells.len() * 2 {
        return None;
    }
    let mut populated = vec![0; rows.len()];
    let mut grid = vec![vec![String::new(); columns.len()]; rows.len()];
    for (x, column) in columns.iter().enumerate() {
        for &(y, span) in column {
            if !grid[y][x].is_empty() {
                return None; // Two observations compete for the same cell.
            }
            grid[y][x] = span.text.trim().to_owned();
            if column.len() >= 2 {
                populated[y] += 1;
            }
        }
    }
    if populated.iter().filter(|&&n| n >= 2).count() < 2 {
        return None;
    }
    Some(ExtractedTable { rows: grid })
}
