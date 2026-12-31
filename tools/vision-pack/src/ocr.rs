//! PP-OCRv5 mobile. Detect horizontal lines, crop from the original pixels,
//! then recognize each line with a variable-width CTC decoder.
use crate::{Result, install::model};
use rten::Model;
use rten_tensor::{NdTensor, prelude::*};
use serde::Serialize;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Serialize)]
pub struct Span {
    text: String,
    confidence: f32,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

// Overlap tiles to retain small print on 5K displays without allocating
// a full-resolution tensor. A long line can cross a tile seam. Merge its
// overlapping fragments before passing the original scanlines to the reader.
const TILE: usize = 1120;
const MARGIN: usize = 160;

impl Rect {
    fn join(&mut self, other: Self) -> bool {
        let right = self.x + self.w;
        let bottom = self.y + self.h;
        let dx = right
            .min(other.x + other.w)
            .saturating_sub(self.x.max(other.x));
        let dy = bottom
            .min(other.y + other.h)
            .saturating_sub(self.y.max(other.y));
        if dy * 3 < self.h.min(other.h) * 2 || (dx * 3 < self.w.min(other.w) * 2 && dx < MARGIN) {
            return false;
        }
        self.x = self.x.min(other.x);
        self.y = self.y.min(other.y);
        self.w = right.max(other.x + other.w) - self.x;
        self.h = bottom.max(other.y + other.h) - self.y;
        true
    }
}

struct Image {
    file: File,
    width: usize,
    height: usize,
}

impl Image {
    // Read only the source scanlines needed for this input tensor. A full
    // desktop-sized BGRA allocation never lives in the helper's Rust heap.
    fn tensor(&mut self, area: Rect, w: usize, h: usize, detect: bool) -> Result<NdTensor<f32, 4>> {
        let mut pixels = [vec![0u8; area.w * 4], vec![0u8; area.w * 4]];
        let mut data = vec![0f32; 3 * h * w];
        let (mean, std) = if detect {
            ([0.485, 0.456, 0.406], [0.229, 0.224, 0.225])
        } else {
            ([0.5; 3], [0.5; 3])
        };
        // Bilinear interpolation keeps narrow strokes visible at subpixel
        // positions. Cache the two scanlines that straddle the sample center.
        let sample = |i: usize, source: usize, dest: usize| {
            let pos = ((i as f64 + 0.5) * source as f64 / dest as f64 - 0.5).max(0.);
            let first = pos as usize;
            (first, (first + 1).min(source - 1), pos.fract() as f32)
        };
        let cols: Vec<_> = (0..w).map(|x| sample(x, area.w, w)).collect();
        let mut cached = [None, None];
        for y in 0..h {
            let (top, bottom, dy) = sample(y, area.h, h);
            for row in [top, bottom] {
                let slot = row % 2;
                if cached[slot] != Some(row) {
                    self.file.seek(SeekFrom::Start(
                        (((area.y + row) * self.width + area.x) * 4) as u64,
                    ))?;
                    self.file.read_exact(&mut pixels[slot])?;
                    cached[slot] = Some(row);
                }
            }
            let a = &pixels[top % 2];
            let b = &pixels[bottom % 2];
            for (x, &(left, right, dx)) in cols.iter().enumerate() {
                for c in 0..3 {
                    let l = left * 4 + c;
                    let r = right * 4 + c;
                    let u = f32::from(a[l]) * (1. - dx) + f32::from(a[r]) * dx;
                    let v = f32::from(b[l]) * (1. - dx) + f32::from(b[r]) * dx;
                    data[(c * h + y) * w + x] =
                        ((u * (1. - dy) + v * dy) / 255. - mean[c]) / std[c];
                }
            }
        }
        Ok(NdTensor::from_data([1, 3, h, w], data))
    }

    fn detect(&mut self, net: &Model, area: Rect) -> Result<Vec<Rect>> {
        let ratio = (1280. / area.w.max(area.h) as f64).min(2.);
        let side = |n: usize| {
            ((n as f64 * ratio).round() as usize)
                .max(32)
                .next_multiple_of(32)
        };
        let (w, h) = (side(area.w), side(area.h));
        let input = self.tensor(area, w, h, true)?;
        let mask: NdTensor<f32, 4> = net.run_one(input.into(), None)?.try_into()?;
        if mask.shape() != [1, 1, h, w] {
            return Err("unexpected detector output".into());
        }
        let mut lines = Vec::new();
        for b in components(mask.into_data(), w, h)? {
            // Expand the shrunk text kernel. Bound at edges of the source image.
            let pad = 0.8 * (b.w * b.h) as f64 / (b.w + b.h) as f64;
            let x_scale = area.w as f64 / w as f64;
            let y_scale = area.h as f64 / h as f64;
            let x = (area.x as f64 + (b.x as f64 - pad) * x_scale).floor() as usize;
            let y = (area.y as f64 + (b.y as f64 - pad) * y_scale).floor() as usize;
            let right = (area.x as f64 + ((b.x + b.w) as f64 + pad) * x_scale).ceil() as usize;
            let bottom = (area.y as f64 + ((b.y + b.h) as f64 + pad) * y_scale).ceil() as usize;
            lines.push(Rect {
                x,
                y,
                w: right.min(self.width) - x,
                h: bottom.min(self.height) - y,
            });
        }
        Ok(lines)
    }
}

// Thresholded connected components on the probability map. Each pixel is
// visited at most once. Very small blobs are usually punctuation or noise.
fn components(mut prob: Vec<f32>, width: usize, height: usize) -> Result<Vec<Rect>> {
    let mut boxes = Vec::new();
    let mut stack = Vec::new();
    for start in 0..prob.len() {
        if prob[start] < 0.3 {
            continue;
        }
        let (mut left, mut top) = (start % width, start / width);
        let (mut right, mut bottom) = (left, top);
        let (mut score, mut count) = (prob[start], 1);
        stack.push(start);
        prob[start] = 0.;
        while let Some(i) = stack.pop() {
            let (x, y) = (i % width, i / width);
            left = left.min(x);
            right = right.max(x);
            bottom = bottom.max(y);
            top = top.min(y);
            for v in y.saturating_sub(1)..=(y + 1).min(height - 1) {
                for u in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                    let j = v * width + u;
                    if prob[j] >= 0.3 {
                        score += prob[j];
                        count += 1;
                        prob[j] = 0.;
                        stack.push(j);
                    }
                }
            }
        }
        if right - left >= 2 && bottom - top >= 2 && score / count as f32 >= 0.5 {
            if boxes.len() >= 4096 {
                return Err("too many text regions".into());
            }
            boxes.push(Rect {
                x: left,
                y: top,
                w: right + 1 - left,
                h: bottom + 1 - top,
            });
        }
    }
    Ok(boxes)
}

fn decode<'a>(rows: impl Iterator<Item = &'a [f32]>, words: &[&str]) -> Result<(String, f32)> {
    let (mut text, mut score, mut count, mut previous) = (String::new(), 0., 0, 0);
    for row in rows {
        let (token, &p) = row
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .ok_or("missing prediction")?;
        if token != 0 && token != previous {
            text.push_str(words.get(token).ok_or("dictionary mismatch")?);
            score += p;
            count += 1;
        }
        previous = token;
    }
    Ok((text.trim().to_owned(), score / count.max(1) as f32))
}

pub fn read(root: &Path, path: &Path, width: u32, height: u32) -> Result<Vec<Span>> {
    let file = File::open(path)?;
    let len = u64::from(width) * u64::from(height);
    if width == 0
        || height == 0
        || len > 128 * 1024 * 1024
        || !file.metadata()?.is_file()
        || file.metadata()?.len() != len * 4
    {
        return Err("invalid image dimensions".into());
    }
    let (w, h) = (width as usize, height as usize);
    let mut image = Image {
        file,
        width: w,
        height: h,
    };
    let detector = Model::load(model(root, "paddle5/ppocrv5_det.onnx")?)?;
    let mut boxes: Vec<Rect> = Vec::new();
    for top in (0..h).step_by(TILE) {
        for left in (0..w).step_by(TILE) {
            let x = left.saturating_sub(MARGIN);
            let y = top.saturating_sub(MARGIN);
            let area = Rect {
                x,
                y,
                w: (left + TILE + MARGIN).min(w) - x,
                h: (top + TILE + MARGIN).min(h) - y,
            };
            let earlier = boxes.len();
            for b in image.detect(&detector, area)? {
                // A clipped edge fragment wholly in a margin belongs to a
                // neighboring tile, where the detector can see the full line.
                if b.x + b.w <= left
                    || b.y + b.h <= top
                    || b.x >= left + TILE
                    || b.y >= top + TILE
                    || boxes[..earlier].iter_mut().rev().any(|old| old.join(b))
                {
                    continue;
                }
                if boxes.len() >= 4096 {
                    return Err("too many lines".into());
                }
                boxes.push(b);
            }
        }
    }
    drop(detector);
    if boxes.is_empty() {
        return Ok(vec![]);
    }
    let reader = Model::load(model(root, "paddle5/ppocrv5_rec.onnx")?)?;
    let dict = String::from_utf8(model(root, "paddle/dict.txt")?)?;
    let words: Vec<_> = std::iter::once("")
        .chain(dict.lines())
        .chain([" "])
        .collect();
    let mut spans = vec![];
    for line in boxes {
        // Leave CTC room for a blank between repeated narrow glyphs.
        let width = (line.w * 56)
            .div_ceil(line.h)
            .clamp(32, 1536)
            .next_multiple_of(8);
        let input = image.tensor(line, width, 48, false)?;
        let output: NdTensor<f32, 3> = reader.run_one(input.into(), None)?.try_into()?;
        if output.shape()[2] != words.len() {
            return Err("dictionary mismatch".into());
        }
        let (text, confidence) = decode(output.into_data().chunks_exact(words.len()), &words)?;
        if !text.is_empty() && confidence >= 0.5 {
            spans.push(Span {
                text,
                confidence: confidence.min(1.),
                x: line.x as f64 / w as f64,
                y: line.y as f64 / h as f64,
                w: line.w as f64 / w as f64,
                h: line.h as f64 / h as f64,
            });
        }
    }
    Ok(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctc_collapses_runs_but_keeps_repeated_text_separated_by_blanks() {
        let blank = &[1., 0., 0.][..];
        let a = &[0.1, 0.8, 0.1][..];
        let b = &[0., 0., 1.][..];
        let rows = [a, a, blank, a, b, b, blank];
        let (text, confidence) = decode(rows.into_iter(), &["", "看", "A"]).unwrap();
        assert_eq!(text, "看看A");
        assert!((confidence - 2.6 / 3.).abs() < 0.001);
        assert!(decode([b].into_iter(), &["", "A"]).is_err());
        assert_eq!(decode([blank].into_iter(), &[""]).unwrap(), ("".into(), 0.));
    }

    #[test]
    fn components_keep_edge_boxes_and_reject_noise_and_weak_regions() {
        let mut map = vec![0.; 14 * 10];
        for y in 0..4 {
            for x in 0..5 {
                map[y * 14 + x] = 0.9;
                map[(y + 6) * 14 + x + 9] = 0.4;
            }
        }
        map[13] = 1.;
        let boxes = components(map, 14, 10).unwrap();
        assert_eq!(boxes.len(), 1);
        let b = boxes[0];
        assert_eq!((b.x, b.y, b.w, b.h), (0, 0, 5, 4));
    }

    #[test]
    fn seam_fragments_are_joined_without_merging_separate_lines_or_columns() {
        let mut line = Rect {
            x: 700,
            y: 90,
            w: 580,
            h: 30,
        };
        assert!(line.join(Rect {
            x: 960,
            y: 88,
            w: 680,
            h: 33
        }));
        assert_eq!((line.x, line.y, line.w, line.h), (700, 88, 940, 33));
        assert!(!line.join(Rect {
            x: 720,
            y: 113,
            w: 410,
            h: 30
        }));
        assert!(!line.join(Rect {
            x: 1630,
            y: 87,
            w: 200,
            h: 28
        }));
    }

    #[test]
    fn malformed_pixel_files_are_rejected_before_reading_any_models() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("source.bgra");
        std::fs::write(&bad, [0u8; 3]).unwrap();
        for (w, h) in [(0, 1), (1, 1), (u32::MAX, u32::MAX)] {
            assert!(
                matches!(read(dir.path(), &bad, w, h), Err(e) if e.to_string().contains("dimensions"))
            );
        }
    }
}
