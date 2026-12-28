use super::*;
use cpui::{Bitmap, Color, Frame as Paint, Rect};
use std::io::Read;

// Only small agent-provided thumbnails enter CPUI's heap-backed Bitmap.
fn thumbnail(path: &str) -> Option<Bitmap> {
    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(4 << 20).read_to_end(&mut bytes).ok()?;
    let w = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let h = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    if w.max(h) > 1024 || w.min(h) == 0 {
        return None;
    }
    Bitmap::from_png(&bytes).ok()
}

#[derive(Default)]
pub(super) struct Preview {
    pub(super) image: Option<Bitmap>,
    pub(super) focus: Option<usize>,
    pub(super) revision: u64,
}

impl HistoryView {
    pub(super) fn select(&mut self, index: usize) {
        self.selected = index;
        self.org.clear_details();
        self.preview.image = self
            .selected()
            .and_then(|h| h.thumbnail_path.as_deref())
            .and_then(thumbnail);
        self.preview.focus = None;
        self.preview.revision += 1;
    }

    pub fn jump_ocr(&mut self, index: usize) -> Option<&crisp_ipc::OcrHighlightDto> {
        self.selected()?.ocr_highlights.get(index)?;
        self.preview.focus = Some(index);
        self.preview.revision += 1;
        self.selected()?.ocr_highlights.get(index)
    }

    pub fn draw_preview(&self, frame: &mut Paint<'_>, area: Rect) {
        let (Some(image), Some(hit)) = (&self.preview.image, self.selected()) else {
            return;
        };
        let (w, h) = image.size();
        let scale = (area.w / w as f32).min(area.h / h as f32);
        let (width, height) = (w as f32 * scale, h as f32 * scale);
        let rect = Rect::new(
            area.x + (area.w - width) * 0.5,
            area.y + (area.h - height) * 0.5,
            width,
            height,
        );
        frame.pixels_scaled(rect, w, h, image.rgba(), area);
        for (i, b) in hit.ocr_highlights.iter().enumerate() {
            let focus = self.preview.focus == Some(i);
            let box_rect = crate::pin::highlight(rect, b);
            frame.rect(
                box_rect,
                Color::hex(if focus { 0xff7521 } else { 0xffcc28 }).alpha(if focus {
                    0.62
                } else {
                    0.32
                }),
            );
            if focus {
                crate::overlay::subtract(box_rect, box_rect.inset(2., 2.), |r| {
                    frame.rect(r, Color::hex(0xc93700))
                });
            }
        }
    }
}
