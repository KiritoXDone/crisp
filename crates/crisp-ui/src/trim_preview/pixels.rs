//! Keep one reusable, page-backed viewport. A displayed frame must survive
//! the release of its mapping before the worker can service the next seek.
use super::*;
use memmap2::MmapMut;
use std::io;

#[derive(Default)]
pub(super) struct Image {
    page: Option<MmapMut>,
    width: u32,
    height: u32,
    pub revision: u64,
}

fn axis(dst: u32, target: u32, source: u32) -> (usize, usize, u32) {
    let at =
        ((dst as f64 + 0.5) * source as f64 / target as f64 - 0.5).clamp(0., (source - 1) as f64);
    let a = at as u32;
    (
        a as usize,
        (a + 1).min(source - 1) as usize,
        ((at - a as f64) * 256.) as u32,
    )
}

impl Image {
    pub fn update(&mut self, image: &Overlay, viewport: (u32, u32)) -> io::Result<()> {
        let d = image.desc();
        let scale = (viewport.0 as f64 / d.width as f64).min(viewport.1 as f64 / d.height as f64);
        let w = (scale * d.width as f64).round().max(1.) as u32;
        let h = (scale * d.height as f64).round().max(1.) as u32;
        let len = (w as usize)
            .checked_mul(4)
            .and_then(|row| row.checked_mul(h as usize))
            .ok_or(io::ErrorKind::InvalidData)?;
        if self.page.as_ref().is_none_or(|page| page.len() != len) {
            self.page = Some(MmapMut::map_anon(len)?);
        }
        let page = self.page.as_mut().unwrap();
        let stride = d.stride as usize;
        let src = image.bytes();
        let rows = page.chunks_exact_mut(w as usize * 4);
        if (w, h) == (d.width, d.height) {
            for (dest, line) in rows.zip(src.chunks_exact(stride)) {
                dest.copy_from_slice(&line[..dest.len()]);
            }
        } else {
            // Center-sampled bilinear interpolation, including one-pixel axes
            // and padded source rows. The index table is only one axis wide.
            let columns: Vec<_> = (0..w).map(|x| axis(x, w, d.width)).collect();
            for (y, row) in rows.enumerate() {
                let (top, bottom, fy) = axis(y as u32, h, d.height);
                let line = |iy| src[iy * stride..][..stride].as_chunks::<4>().0;
                let (a, b) = (line(top), line(bottom));
                for (px, &(l, r, fx)) in row.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
                    let (tl, tr, bl, br) = (a[l], a[r], b[l], b[r]);
                    for k in 0..3 {
                        let lerp = |a: u8, b: u8| a as u32 * (256 - fx) + b as u32 * fx;
                        px[k] =
                            ((lerp(tl[k], tr[k]) * (256 - fy) + lerp(bl[k], br[k]) * fy + 32768)
                                >> 16) as u8;
                    }
                    px[3] = 255;
                }
            }
        }
        self.width = w;
        self.height = h;
        self.revision = d.generation.0;
        Ok(())
    }

    pub fn draw(&self, f: &mut Frame<'_>, rect: Rect) {
        if let Some(page) = &self.page {
            let x = rect.x + (rect.w - self.width as f32 / f.scale()) * 0.5;
            let y = rect.y + (rect.h - self.height as f32 / f.scale()) * 0.5;
            f.bgra_opaque(
                (x, y),
                self.width,
                self.height,
                self.width as usize * 4,
                page,
                rect,
            );
        }
    }
}
