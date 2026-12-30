use std::{
    collections::VecDeque,
    mem,
    sync::atomic::{AtomicU64, Ordering},
};

use crisp_core::{PointI32, RectI32};
use rstar::{
    AABB, RTree,
    primitives::{GeomWithData, Rectangle},
};

use crate::{
    Error,
    damage::{expanded, rect},
};

/// Straight BGRA paint. Redaction always forces alpha to 255.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub color: [u8; 4],
    pub stroke_width: u16,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            color: [0, 0, 255, 255],
            stroke_width: 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerSample {
    pub position: PointI32,
    pub time_us: u64,
    pub pressure: u16,
}

/// Coordinates refer to the original bounds at insertion. Moves and resizes
/// transform this frame, preserving even sub-stroke timing and pressure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Primitive {
    Rect,
    Ellipse,
    Line {
        from: PointI32,
        to: PointI32,
    },
    Arrow {
        from: PointI32,
        to: PointI32,
    },
    CurvedArrow {
        from: PointI32,
        control: PointI32,
        to: PointI32,
    },
    FreehandPen(Box<[PointerSample]>),
    Highlighter(Box<[PointerSample]>),
    Text {
        text: Box<str>,
        font_size: u16,
    },
    NumberedStep(u32),
    Mosaic {
        block_size: u16,
    },
    /// One box radius in pixels. Full quality uses three passes (halo = 3r).
    GaussianBlur {
        radius: u8,
    },
    Spotlight,
    /// Label is an editing hint only. Place the box over the value, excluding the label.
    RedactBox {
        enabled: bool,
        label: Option<Box<str>>,
    },
}

impl Primitive {
    fn valid(&self, bounds: RectI32) -> bool {
        match self {
            Self::Line { from, to } | Self::Arrow { from, to } => {
                bounds.contains(*from) && bounds.contains(*to)
            }
            Self::CurvedArrow { from, control, to } => {
                [from, control, to].iter().all(|p| bounds.contains(**p))
            }
            Self::FreehandPen(samples) | Self::Highlighter(samples) => {
                !samples.is_empty() && samples.iter().all(|s| bounds.contains(s.position))
            }
            Self::Text { font_size, .. } => *font_size > 0,
            Self::Mosaic { block_size } => (1..=256).contains(block_size),
            Self::GaussianBlur { radius } => (1..=64).contains(radius),
            _ => true,
        }
    }

    fn payload_bytes(&self) -> usize {
        match self {
            Self::FreehandPen(p) | Self::Highlighter(p) => mem::size_of_val(&**p),
            Self::Text { text, .. }
            | Self::RedactBox {
                label: Some(text), ..
            } => text.len(),
            _ => 0,
        }
    }

    pub(crate) fn halo(&self) -> u32 {
        match self {
            Self::GaussianBlur { radius } => 3 * u32::from(*radius),
            Self::Mosaic { block_size } => u32::from(*block_size) - 1,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AnnotationId(pub u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Annotation {
    pub id: AnnotationId,
    pub bounds: RectI32,
    pub primitive: Primitive,
    pub style: Style,
    pub(crate) original: RectI32,
}

impl Annotation {
    pub(crate) fn redaction(&self) -> Option<[u8; 4]> {
        if matches!(self.primitive, Primitive::RedactBox { enabled: true, .. }) {
            let [b, g, r, _] = self.style.color;
            Some([b, g, r, 255])
        } else {
            None
        }
    }

    pub(crate) fn coverage(&self, canvas: RectI32) -> Option<RectI32> {
        let width = u32::from(self.style.stroke_width);
        let pad = match self.primitive {
            Primitive::Spotlight => return Some(canvas),
            Primitive::Arrow { .. } | Primitive::CurvedArrow { .. } => 5 * width + 2,
            Primitive::Line { .. } | Primitive::FreehandPen(_) | Primitive::Highlighter(_) => {
                width.div_ceil(2) + 1
            }
            _ => 0,
        };
        expanded(self.bounds, pad, canvas)
    }
}

#[derive(Debug)]
pub enum Command {
    Add {
        bounds: RectI32,
        primitive: Primitive,
        style: Style,
    },
    /// Validate and append in painter order, with one revision and undo entry.
    /// The batch must be non-empty. Its Change has no single annotation ID.
    AddBatch(Vec<(RectI32, Primitive, Style)>),
    Remove(AnnotationId),
    Move {
        id: AnnotationId,
        dx: i32,
        dy: i32,
    },
    Resize(AnnotationId, RectI32),
    Restyle(AnnotationId, Style),
    Reorder {
        id: AnnotationId,
        index: usize,
    },
    Crop(RectI32),
    ToggleRedact(AnnotationId),
}

#[derive(Debug)]
pub struct Change {
    pub id: Option<AnnotationId>,
    /// Old/new coverage, including filter footprints affected by a changed mask.
    pub dirty: Vec<RectI32>,
    pub scene_revision: u64,
}

// Inverses exchange one property or transfer ownership of a removed node.
// Z-indices are stable for undo because inverses always execute in LIFO order.
enum Delta {
    Insert(usize, Annotation),
    // An add-only batch always owns a contiguous suffix. Keep the exact
    // backing allocation through undo/redo, without cloning any payload.
    Batch {
        start: usize,
        items: Vec<Annotation>,
    },
    Remove(usize),
    Bounds(usize, RectI32),
    Style(usize, Style),
    Order(usize, usize),
    Crop(RectI32),
    Toggle(usize),
}

impl Delta {
    fn index(&self) -> Option<usize> {
        match self {
            Self::Insert(i, _)
            | Self::Remove(i)
            | Self::Bounds(i, _)
            | Self::Style(i, _)
            | Self::Order(i, _)
            | Self::Toggle(i) => Some(*i),
            Self::Crop(_) | Self::Batch { .. } => None,
        }
    }
}

struct Entry {
    delta: Delta,
    // Reserve variable-sized data even while it is in the live scene, so
    // undo/redo cannot grow beyond the byte cap by moving it into history.
    charge: usize,
}

type Item = GeomWithData<Rectangle<[f64; 2]>, usize>;

fn envelope(r: RectI32) -> AABB<[f64; 2]> {
    let end = r.end().unwrap();
    AABB::from_corners(
        [r.origin.x.into(), r.origin.y.into()],
        [(end.x - 1).into(), (end.y - 1).into()],
    )
}

fn revision() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub struct AnnotationDocument {
    canvas: RectI32,
    crop: RectI32,
    layers: Vec<Annotation>,
    index: RTree<Item>,
    scene_revision: u64,
    last_damage: Option<(u64, Vec<RectI32>)>,
    next_id: u64,
    history: VecDeque<Entry>,
    cursor: usize,
    history_bytes: usize,
    byte_limit: usize,
    step_limit: usize,
}

impl AnnotationDocument {
    pub fn new(canvas: RectI32) -> Result<Self, Error> {
        Self::with_history_limits(canvas, 512, 8 * 1024 * 1024)
    }

    pub fn with_history_limits(canvas: RectI32, steps: usize, bytes: usize) -> Result<Self, Error> {
        validate_rect(canvas)?;
        Ok(Self {
            canvas,
            crop: canvas,
            layers: vec![],
            index: RTree::new(),
            scene_revision: revision(),
            last_damage: None,
            next_id: 1,
            history: VecDeque::new(),
            cursor: 0,
            history_bytes: 0,
            byte_limit: bytes,
            step_limit: steps,
        })
    }

    pub fn canvas(&self) -> RectI32 {
        self.canvas
    }
    pub fn crop(&self) -> RectI32 {
        self.crop
    }
    pub fn layers(&self) -> &[Annotation] {
        &self.layers
    }
    pub fn scene_revision(&self) -> u64 {
        self.scene_revision
    }
    pub(crate) fn unchanged_since(&self, region: RectI32) -> Option<u64> {
        let (previous, dirty) = self.last_damage.as_ref()?;
        (!dirty.iter().any(|r| r.overlaps(region))).then_some(*previous)
    }
    pub fn history_bytes(&self) -> usize {
        self.history_bytes
    }
    pub fn undo_len(&self) -> usize {
        self.cursor
    }
    pub fn redo_len(&self) -> usize {
        self.history.len() - self.cursor
    }

    /// Coverage candidates in painter's order. A spotlight affects the entire canvas.
    pub fn query(&self, region: RectI32) -> Vec<&Annotation> {
        let Some(visible) = self.canvas.intersection(region) else {
            return vec![];
        };
        let mut indices: Vec<_> = self
            .index
            .locate_in_envelope_intersecting(&envelope(visible))
            .map(|item| item.data)
            .collect();
        indices.sort_unstable();
        indices.into_iter().map(|i| &self.layers[i]).collect()
    }

    /// Select the topmost bounding box, including the interior of hollow shapes.
    pub fn hit_test(&self, point: PointI32) -> Option<AnnotationId> {
        if !self.crop.contains(point) {
            return None;
        }
        self.query(rect(point.x, point.y, 1, 1))
            .into_iter()
            .rev()
            .find(|a| a.bounds.contains(point))
            .map(|a| a.id)
    }

    fn find(&self, id: AnnotationId) -> Result<usize, Error> {
        self.layers
            .iter()
            .position(|a| a.id == id)
            .ok_or(Error::Annotation)
    }

    pub fn apply(&mut self, command: Command) -> Result<Change, Error> {
        let mut charge = mem::size_of::<Entry>();
        let mut next_id = self.next_id;
        let mut prepare = |bounds, primitive: Primitive, style: Style| {
            validate_rect(bounds)?;
            if !primitive.valid(bounds) || style.stroke_width == 0 {
                return Err(Error::Annotation);
            }
            let id = AnnotationId(next_id);
            next_id = next_id.checked_add(1).ok_or(Error::HistoryLimit)?;
            charge = charge
                .checked_add(primitive.payload_bytes())
                .ok_or(Error::HistoryLimit)?;
            Ok(Annotation {
                id,
                bounds,
                primitive,
                style,
                original: bounds,
            })
        };
        let delta = match command {
            Command::Add {
                bounds,
                primitive,
                style,
            } => Delta::Insert(self.layers.len(), prepare(bounds, primitive, style)?),
            Command::AddBatch(batch) => {
                if batch.is_empty() {
                    return Err(Error::Annotation);
                }
                let bytes = batch
                    .len()
                    .checked_mul(mem::size_of::<Annotation>())
                    .ok_or(Error::HistoryLimit)?;
                if bytes > self.byte_limit {
                    return Err(Error::HistoryLimit);
                }
                let mut items = Vec::with_capacity(batch.len());
                for (bounds, primitive, style) in batch {
                    items.push(prepare(bounds, primitive, style)?);
                }
                charge = charge.checked_add(bytes).ok_or(Error::HistoryLimit)?;
                Delta::Batch {
                    start: self.layers.len(),
                    items,
                }
            }
            Command::Remove(id) => {
                let i = self.find(id)?;
                charge += self.layers[i].primitive.payload_bytes();
                Delta::Remove(i)
            }
            Command::Move { id, dx, dy } => {
                let i = self.find(id)?;
                let mut bounds = self.layers[i].bounds;
                bounds.origin = bounds
                    .origin
                    .checked_offset(dx, dy)
                    .ok_or(Error::Geometry)?;
                validate_rect(bounds)?;
                Delta::Bounds(i, bounds)
            }
            Command::Resize(id, bounds) => {
                validate_rect(bounds)?;
                Delta::Bounds(self.find(id)?, bounds)
            }
            Command::Restyle(id, style) => {
                if style.stroke_width == 0 {
                    return Err(Error::Annotation);
                }
                Delta::Style(self.find(id)?, style)
            }
            Command::Reorder { id, index } => {
                if index >= self.layers.len() {
                    return Err(Error::Annotation);
                }
                Delta::Order(self.find(id)?, index)
            }
            Command::Crop(bounds) => {
                if self.canvas.intersection(bounds) != Some(bounds) {
                    return Err(Error::Geometry);
                }
                Delta::Crop(bounds)
            }
            Command::ToggleRedact(id) => {
                let i = self.find(id)?;
                if !matches!(self.layers[i].primitive, Primitive::RedactBox { .. }) {
                    return Err(Error::Annotation);
                }
                Delta::Toggle(i)
            }
        };
        if self.step_limit == 0 || charge > self.byte_limit {
            return Err(Error::HistoryLimit);
        }
        self.next_id = next_id;
        while self.history.len() > self.cursor {
            self.history_bytes -= self.history.pop_back().unwrap().charge;
        }
        while self.history.len() >= self.step_limit || self.history_bytes > self.byte_limit - charge
        {
            self.history_bytes -= self.history.pop_front().unwrap().charge;
        }
        let (delta, change) = self.execute(delta);
        self.history.push_back(Entry { delta, charge });
        self.history_bytes += charge;
        self.cursor = self.history.len();
        Ok(change)
    }

    pub fn undo(&mut self) -> Option<Change> {
        self.cursor = self.cursor.checked_sub(1)?;
        Some(self.reverse(self.cursor))
    }

    pub fn redo(&mut self) -> Option<Change> {
        if self.cursor == self.history.len() {
            return None;
        }
        let change = self.reverse(self.cursor);
        self.cursor += 1;
        Some(change)
    }

    fn reverse(&mut self, i: usize) -> Change {
        let delta = mem::replace(&mut self.history[i].delta, Delta::Crop(self.crop));
        let (inverse, change) = self.execute(delta);
        self.history[i].delta = inverse;
        change
    }

    fn damage(&self, i: usize, prior: usize, dirty: &mut Vec<RectI32>) {
        let layer = &self.layers[i];
        if let Some(area) = layer.coverage(self.canvas) {
            dirty.push(area);
            // A mask can change pixels across a tile edge through either filter.
            if layer.redaction().is_some() {
                // Other members of the same batch already invalidate their
                // whole output. Only pre-existing filters need halo repair.
                for other in &self.layers[..prior] {
                    let halo = other.primitive.halo();
                    if halo > 0
                        && let Some(affected) = expanded(area, halo, other.bounds)
                            .and_then(|r| r.intersection(self.canvas))
                    {
                        dirty.push(affected);
                    }
                }
            }
        }
    }

    fn index_item(&self, i: usize) -> Option<Item> {
        self.layers[i]
            .coverage(self.canvas)
            .map(|r| Item::new(Rectangle::from_aabb(envelope(r)), i))
    }

    fn execute(&mut self, delta: Delta) -> (Delta, Change) {
        let mut dirty = Vec::new();
        // Most edits change only one spatial entry. Rebuild when layer indices shift.
        let shifted = match &delta {
            Delta::Insert(i, _) => *i < self.layers.len(),
            Delta::Remove(i) => i + 1 < self.layers.len(),
            Delta::Order(..) => true,
            _ => false,
        };
        let id = match &delta {
            Delta::Insert(_, node) => Some(node.id),
            Delta::Batch { .. } => None,
            Delta::Crop(_) => {
                dirty.push(self.canvas);
                None
            }
            _ => {
                let i = delta.index().unwrap();
                self.damage(i, self.layers.len(), &mut dirty);
                if !shifted && let Some(item) = self.index_item(i) {
                    self.index.remove(&item);
                }
                Some(self.layers[i].id)
            }
        };
        let inverse = match delta {
            Delta::Insert(i, node) => {
                self.layers.insert(i, node);
                Delta::Remove(i)
            }
            Delta::Batch { start, mut items } => {
                if items.is_empty() {
                    // Reverse additions from the end so no spatial key shifts.
                    while self.layers.len() > start {
                        let i = self.layers.len() - 1;
                        self.damage(i, start, &mut dirty);
                        if let Some(item) = self.index_item(i) {
                            self.index.remove(&item);
                        }
                        items.push(self.layers.pop().unwrap());
                    }
                    items.reverse();
                } else {
                    debug_assert_eq!(start, self.layers.len());
                    self.layers.append(&mut items);
                    for i in start..self.layers.len() {
                        self.damage(i, start, &mut dirty);
                        if let Some(item) = self.index_item(i) {
                            self.index.insert(item);
                        }
                    }
                }
                Delta::Batch { start, items }
            }
            Delta::Remove(i) => Delta::Insert(i, self.layers.remove(i)),
            Delta::Bounds(i, r) => Delta::Bounds(i, mem::replace(&mut self.layers[i].bounds, r)),
            Delta::Style(i, style) => {
                Delta::Style(i, mem::replace(&mut self.layers[i].style, style))
            }
            Delta::Order(i, j) => {
                let layer = self.layers.remove(i);
                self.layers.insert(j, layer);
                Delta::Order(j, i)
            }
            Delta::Crop(r) => Delta::Crop(mem::replace(&mut self.crop, r)),
            Delta::Toggle(i) => {
                let Primitive::RedactBox { enabled, .. } = &mut self.layers[i].primitive else {
                    unreachable!()
                };
                *enabled = !*enabled;
                Delta::Toggle(i)
            }
        };
        if let Some(i) = inverse.index() {
            if !matches!(inverse, Delta::Insert(..)) {
                self.damage(i, self.layers.len(), &mut dirty);
            }
            if shifted {
                self.index = RTree::bulk_load(
                    (0..self.layers.len())
                        .filter_map(|j| self.index_item(j))
                        .collect(),
                );
            } else if !matches!(inverse, Delta::Insert(..))
                && let Some(item) = self.index_item(i)
            {
                self.index.insert(item);
            }
        }
        if dirty.len() > 1 {
            dirty.sort_unstable_by_key(|r| (r.origin.y, r.origin.x, r.size.height, r.size.width));
            dirty.dedup();
        }
        self.last_damage = Some((self.scene_revision, dirty.clone()));
        self.scene_revision = revision();
        (
            inverse,
            Change {
                id,
                dirty,
                scene_revision: self.scene_revision,
            },
        )
    }
}

pub(crate) fn validate_rect(r: RectI32) -> Result<(), Error> {
    if r.size.is_empty() || r.end().is_none() || r.size.width.max(r.size.height) > i32::MAX as u32 {
        return Err(Error::Geometry);
    }
    Ok(())
}
