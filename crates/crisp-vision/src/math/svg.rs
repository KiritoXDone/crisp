//! Baseline-relative math layout. Each box is measured once, then positioned
//! inside its parent. Only fixed SVG elements and numeric attributes are emitted.
#![forbid(unsafe_code)]

use super::notation::{self, Expr};
use std::fmt::Write;

enum Shape {
    Text { value: String, em: f64, width: f64 },
    Bar { width: f64, stroke: f64 },
    Radical { width: f64, height: f64, em: f64 },
}

struct Mark {
    x: f64,
    y: f64,
    shape: Shape,
}

#[derive(Default)]
struct Layout {
    width: f64,
    ascent: f64,
    descent: f64,
    marks: Vec<Mark>,
}

impl Layout {
    fn place(&mut self, mut child: Self, x: f64, y: f64) {
        self.width = self.width.max(x + child.width);
        self.ascent = self.ascent.max(child.ascent - y);
        self.descent = self.descent.max(y + child.descent);
        for mark in &mut child.marks {
            mark.x += x;
            mark.y += y;
        }
        self.marks.append(&mut child.marks);
    }

    fn text(value: String, em: f64) -> Self {
        // Use textLength so fallback fonts respect the allocated advance.
        let width = value
            .chars()
            .map(|c| match c {
                'i' | 'l' | '!' | ',' | '.' | '(' | ')' | ' ' => 0.34,
                '∑' | '∏' | '∞' | 'W' | 'M' | 'm' | 'w' => 0.91,
                '+' | '−' | '=' | '<' | '>' | '≤' | '≥' | '≈' | '≠' | '±' => 0.82,
                c if c as u32 >= 0x2e80 => 1.0,
                _ => 0.58,
            })
            .sum::<f64>()
            * em;
        Self {
            width,
            ascent: 0.82 * em,
            descent: 0.25 * em,
            marks: vec![Mark {
                x: 0.0,
                y: 0.0,
                shape: Shape::Text { value, em, width },
            }],
        }
    }
}

fn layout(expr: &Expr, em: f64) -> Layout {
    let mut row = Layout::default();
    match expr {
        Expr::Group(parts) => {
            for part in parts {
                row.place(layout(part, em), row.width, 0.0);
            }
        }
        Expr::Space => row.width = 0.24 * em,
        Expr::Text(value) => return Layout::text(value.clone(), em),
        Expr::Greek(c) | Expr::Symbol(c) => return Layout::text(c.to_string(), em),
        Expr::Operator(c) => row.place(Layout::text(c.to_string(), 1.4 * em), 0.0, 0.11 * em),
        Expr::Parens(inner) => {
            row.place(Layout::text("(".into(), em), 0.0, 0.0);
            row.place(layout(inner, em), row.width, 0.0);
            row.place(Layout::text(")".into(), em), row.width, 0.0);
        }
        Expr::Frac(a, b) => {
            let num = layout(a, (em * 0.88).max(7.0));
            let den = layout(b, (em * 0.88).max(7.0));
            let width = num.width.max(den.width) + 0.32 * em;
            let axis = -0.24 * em;
            let gap = 0.14 * em;
            let (nx, ny) = ((width - num.width) / 2.0, axis - gap - num.descent);
            let (dx, dy) = ((width - den.width) / 2.0, axis + gap + den.ascent);
            row.place(num, nx, ny);
            row.place(den, dx, dy);
            row.width = width;
            row.marks.push(Mark {
                x: 0.0,
                y: axis,
                shape: Shape::Bar {
                    width,
                    stroke: em * 0.055,
                },
            });
        }
        Expr::Sqrt(inner) => {
            row.place(layout(inner, em), em * 0.78, 0.0);
            row.ascent = row.ascent.max(0.82 * em) + 0.16 * em;
            row.descent = row.descent.max(0.12 * em);
            row.width += 0.08 * em;
            row.marks.push(Mark {
                x: 0.0,
                y: -row.ascent,
                shape: Shape::Radical {
                    width: row.width,
                    height: row.ascent + row.descent,
                    em,
                },
            });
        }
        Expr::Scripts { base, sub, sup } => {
            let limits = matches!(**base, Expr::Operator('∑' | '∏'));
            let base = layout(base, em);
            let script = |arg: &Expr| layout(arg, (em * 0.68).max(7.0));
            let lower = sub.as_deref().map(script);
            let upper = sup.as_deref().map(script);
            let w = base.width;
            let ascent = base.ascent;
            let descent = base.descent;
            let width = [lower.as_ref(), upper.as_ref()]
                .into_iter()
                .flatten()
                .fold(w, |width, child| width.max(child.width));
            row.place(base, if limits { (width - w) / 2.0 } else { 0.0 }, 0.0);
            let x = |child: &Layout| {
                if limits {
                    (width - child.width) / 2.0
                } else {
                    w + 0.05 * em
                }
            };
            if let Some(upper) = upper {
                let y = if limits {
                    -ascent - 0.08 * em - upper.descent
                } else {
                    (-0.65 * ascent).min(-0.38 * em - upper.descent)
                };
                let x = x(&upper);
                row.place(upper, x, y);
            }
            if let Some(lower) = lower {
                let y = if limits {
                    descent + 0.08 * em + lower.ascent
                } else {
                    (descent + 0.14 * em).max(lower.ascent - 0.14 * em)
                };
                let x = x(&lower);
                row.place(lower, x, y);
            }
        }
    }
    row
}

fn escape_xml(out: &mut String, value: &str) {
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => out.push('\u{fffd}'),
            _ => out.push(c),
        }
    }
}

/// Standalone preview for the core math subset. Malformed or excessively
/// nested input falls back to literal, XML-escaped text.
pub fn render_latex_svg(latex: &str) -> String {
    let expr = notation::parse(latex, false).unwrap_or_else(|| Expr::Text(latex.to_owned()));
    let row = layout(&expr, 24.0);
    let width = (row.width + 12.0).ceil();
    let height = (row.ascent + row.descent + 12.0).ceil();
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" font-family="STIX Two Math, Cambria Math, serif" fill="currentColor">"#
    );
    for mark in row.marks {
        let x = mark.x + 6.0;
        let y = mark.y + row.ascent + 6.0;
        match mark.shape {
            Shape::Text { value, em, width } => {
                write!(svg, r#"<text x="{x:.2}" y="{y:.2}" font-size="{em:.2}" textLength="{width:.2}" lengthAdjust="spacingAndGlyphs">"#).unwrap();
                escape_xml(&mut svg, &value);
                svg.push_str("</text>");
            }
            Shape::Bar { width, stroke } => {
                write!(svg, r#"<line x1="{x:.2}" x2="{:.2}" y1="{y:.2}" y2="{y:.2}" stroke="currentColor" stroke-width="{stroke:.2}"/>"#, x + width).unwrap();
            }
            Shape::Radical { width, height, em } => {
                write!(svg, r#"<path d="M{x:.2} {:.2} l{:.2} {:.2} L{:.2} {:.2} L{:.2} {y:.2} H{:.2}" stroke="currentColor" stroke-width="{:.2}" stroke-linejoin="round" fill="none"/>"#,
                    y + height * 0.65, em * 0.16, -em * 0.08, x + em * 0.36,
                    y + height, x + em * 0.68, x + width, em * 0.055).unwrap();
            }
        }
    }
    svg.push_str("</svg>");
    svg
}
