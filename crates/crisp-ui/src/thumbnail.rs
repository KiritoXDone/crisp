//! Per-window row visuals. Retain only small, ready-to-draw crops, including
//! negative lookups so an invalid file is not opened on every pointer move.
use crate::{history_view::parse_color_swatch, png_input::load_thumbnail};
use cpui::{Bitmap, Color, IconName, Ui};
use crisp_core::EventId;
use crisp_ipc::HistoryHitDto;

const CAPACITY: usize = 32;
const WIDTH: usize = 112;
const HEIGHT: usize = 84;

struct Entry {
    id: EventId,
    path: String,
    image: Option<Bitmap>,
}

impl Entry {
    fn matches(&self, hit: &HistoryHitDto) -> bool {
        hit.has_image && hit.event_id == self.id && hit.thumbnail_path.as_ref() == Some(&self.path)
    }
}

#[derive(Default)]
pub(crate) struct Thumbnails(Vec<Entry>);

impl Thumbnails {
    pub fn retain(&mut self, items: &[HistoryHitDto]) {
        self.0.retain(|e| items.iter().any(|hit| e.matches(hit)));
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    // Most recently used last. 32 × 112 × 84 × 4 = 1.15 MiB at most.
    fn get(&mut self, hit: &HistoryHitDto, original: Option<&Bitmap>) -> Option<&Bitmap> {
        let path = hit.thumbnail_path.as_ref()?;
        let entry = if let Some(index) = self.0.iter().position(|e| e.matches(hit)) {
            self.0.remove(index)
        } else {
            if self.0.len() == CAPACITY {
                self.0.remove(0);
            }
            let image = match original {
                Some(image) => crop(image),
                None => load_thumbnail(path).as_ref().and_then(crop),
            };
            Entry {
                id: hit.event_id,
                path: path.clone(),
                image,
            }
        };
        self.0.push(entry);
        self.0.last()?.image.as_ref()
    }

    pub fn visual(
        &mut self,
        ui: &mut Ui<'_>,
        hit: &HistoryHitDto,
        original: Option<&Bitmap>,
        w: u32,
        h: u32,
    ) -> bool {
        let swatch = (!hit.has_image)
            .then(|| parse_color_swatch(&hit.preview_text))
            .flatten();
        let image = hit.has_image.then(|| self.get(hit, original)).flatten();
        let background = swatch.as_ref().map_or(ui.theme().muted, |&(r, g, b, _)| {
            Color::hex(u32::from_be_bytes([0, r, g, b]))
        });
        let edge = background.mix(crate::palette(ui).dim, 0.18);
        ui.column()
            .w(w)
            .h(h)
            .rounded(5)
            .bg(background)
            .when(swatch.is_some(), |chip| chip.border(1, edge))
            .items_center()
            .justify_center()
            .children(|ui| {
                if let Some(image) = image {
                    let alt = crate::i18n::t(crate::locale(ui), "图像缩略图", "Image thumbnail");
                    ui.image(image).size(w, h).alt(alt);
                } else if hit.has_image {
                    ui.icon(IconName::Image).size(16);
                } else if swatch.is_none() {
                    ui.text("{ }").mono().text_size(11).muted();
                }
            });
        image.is_some()
    }
}

// Keep the center at the correct aspect ratio. Round in the bitmap because
// CPUI's overflow clip is rectangular, including inside a rounded container.
fn crop(source: &Bitmap) -> Option<Bitmap> {
    let (w, h) = source.size();
    let scale = (w as f32 / WIDTH as f32).min(h as f32 / HEIGHT as f32);
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    for (i, dst) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % WIDTH, i / WIDTH);
        let dx = 12usize.saturating_sub(x.min(WIDTH - 1 - x));
        let dy = 12usize.saturating_sub(y.min(HEIGHT - 1 - y));
        if dx * dx + dy * dy > 144 {
            continue;
        }
        let sample = |v: usize, side: usize, size: u32| {
            (size as f32 * 0.5 + (v as f32 + 0.5 - side as f32 * 0.5) * scale) as usize
        };
        let at = (sample(y, HEIGHT, h) * w as usize + sample(x, WIDTH, w)) * 4;
        dst.copy_from_slice(&source.rgba()[at..at + 4]);
    }
    Bitmap::from_rgba(WIDTH as u32, HEIGHT as u32, pixels)
}
