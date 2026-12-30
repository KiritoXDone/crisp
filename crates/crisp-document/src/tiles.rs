use crisp_core::RectI32;
use lru::LruCache;
use std::num::NonZeroUsize;

use crate::{AnnotationDocument, Error, Image, Quality, Snapshot, damage::rect, render::Renderer};

pub const TILE_SIZE: u32 = 256;
pub const TILE_BYTES: usize = TILE_SIZE as usize * TILE_SIZE as usize * 4;

/// Tile (0,0) starts at the current crop's top-left pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey {
    pub tile_x: u32,
    pub tile_y: u32,
    pub source_revision: u64,
    pub scene_revision: u64,
}

pub(crate) fn tile_bounds(crop: RectI32, x: u32, y: u32) -> Option<RectI32> {
    let dx = x.checked_mul(TILE_SIZE)?;
    let dy = y.checked_mul(TILE_SIZE)?;
    if dx >= crop.size.width || dy >= crop.size.height {
        return None;
    }
    Some(rect(
        crop.origin.x.checked_add_unsigned(dx)?,
        crop.origin.y.checked_add_unsigned(dy)?,
        TILE_SIZE.min(crop.size.width - dx),
        TILE_SIZE.min(crop.size.height - dy),
    ))
}

/// Strict pixel-byte budget. Evict before mapping a miss. Quality is checked
/// separately, so a preview cannot satisfy a settled full-quality request.
pub struct VisibleTileCache {
    tiles: LruCache<TileKey, (Quality, Image)>,
    filter_crop: Option<RectI32>,
}

impl VisibleTileCache {
    pub fn new(byte_limit: usize) -> Result<Self, Error> {
        let slots = NonZeroUsize::new(byte_limit / TILE_BYTES).ok_or(Error::TileBudget)?;
        Ok(Self {
            tiles: LruCache::sparse(slots),
            filter_crop: None,
        })
    }

    pub fn resident_bytes(&self) -> usize {
        self.tiles.len() * TILE_BYTES
    }
    pub fn contains(&self, key: &TileKey) -> bool {
        self.tiles.contains(key)
    }
    pub fn clear(&mut self) {
        self.tiles.clear();
    }

    /// Match export sampling without cropping the editing canvas or adding
    /// resize gestures to the annotation undo stack.
    pub fn set_filter_crop(&mut self, crop: Option<RectI32>) {
        if self.filter_crop != crop {
            self.clear();
            self.filter_crop = crop;
        }
    }

    pub fn render_tile(
        &mut self,
        doc: &AnnotationDocument,
        source: Snapshot<'_>,
        tile_x: u32,
        tile_y: u32,
        quality: Quality,
    ) -> Result<&Image, Error> {
        if doc.canvas() != source.bounds() {
            return Err(Error::Snapshot);
        }
        let key = TileKey {
            tile_x,
            tile_y,
            source_revision: source.source_revision(),
            scene_revision: doc.scene_revision(),
        };
        let bounds = tile_bounds(doc.crop(), tile_x, tile_y).ok_or(Error::Geometry)?;
        // Promote only from the immediately preceding scene, with the same
        // source and a document-proven disjoint damage set. Skipped revisions miss.
        if !self.tiles.contains(&key)
            && let Some(scene_revision) = doc.unchanged_since(bounds)
            && let Some(entry) = self.tiles.pop(&TileKey {
                scene_revision,
                ..key
            })
        {
            self.tiles.put(key, entry);
        }
        if self.tiles.peek(&key).is_none_or(|(q, _)| *q != quality) {
            if self.tiles.pop(&key).is_none() && self.tiles.len() == self.tiles.cap().get() {
                self.tiles.pop_lru();
            }
            let image = Renderer {
                doc,
                source,
                quality,
            }
            .render(bounds, true, self.filter_crop)?;
            self.tiles.put(key, (quality, image));
        }
        Ok(&self.tiles.get(&key).unwrap().1)
    }
}
