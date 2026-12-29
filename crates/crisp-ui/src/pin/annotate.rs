//! Inline edits have the same physical canvas as the full editor. Only a
//! committed scene gets a page-backed composite. Pointer moves paint a draft.
use super::*;
use crate::editor::Tool;
use cpui::{Stroke, SurfaceColorSpace};
use crisp_core::{ColorSpaceRef, PixelFormat, PointI32, RectI32};
use crisp_document::{self as doc, AnnotationDocument, Command, PointerSample, Primitive, Style};

pub(super) const SWATCHES: [u32; 6] = [0xf24955, 0xffc849, 0x23ca87, 0x3686ff, 0xffffff, 0x101318];

impl PinContent {
    fn snapshot(&self) -> Result<doc::Snapshot<'_>, doc::Error> {
        let (size, stride, bytes) = self.pixels().ok_or(doc::Error::Snapshot)?;
        let (origin, space, revision) = match self {
            Self::Snapshot(source) => {
                let d = source.desc();
                (d.physical_origin, d.color_space, d.generation.0)
            }
            // Rendered images are immutable and the cache is local to this pin.
            Self::Rendered(image) => (image.bounds().origin, ColorSpaceRef::Srgb, 1),
            _ => return Err(doc::Error::Snapshot),
        };
        doc::Snapshot::new(
            RectI32 { origin, size },
            stride,
            PixelFormat::Bgra8,
            space,
            revision,
            bytes,
        )
    }
}

struct Draft {
    rect: Rect,
    from: PointI32,
    to: PointI32,
    samples: Vec<PointerSample>,
}

struct Composite {
    key: (u64, u64),
    image: Image,
}

pub(super) struct QuickEdit {
    pub active: bool,
    pub tool: Tool,
    pub color: u32,
    pub width: u16,
    pub doc: AnnotationDocument,
    space: SurfaceColorSpace,
    draft: Option<Draft>,
    cache: Option<Composite>,
    pub damage: Option<Rect>,
}

fn paint(space: SurfaceColorSpace, rgb: u32) -> [u8; 4] {
    let c = space.ui_color(Color::hex(rgb));
    [c.b, c.g, c.r, 1.].map(|v| (v * 255.).round() as u8)
}

impl QuickEdit {
    fn new(source: doc::Snapshot<'_>) -> Result<Self, doc::Error> {
        Ok(Self {
            active: false,
            tool: Tool::Arrow,
            color: SWATCHES[0],
            width: 3,
            doc: AnnotationDocument::new(source.bounds())?,
            space: if source.color_space() == ColorSpaceRef::DisplayP3 {
                SurfaceColorSpace::DisplayP3
            } else {
                SurfaceColorSpace::Srgb
            },
            draft: None,
            cache: None,
            damage: None,
        })
    }

    pub fn refresh(&mut self, content: &PinContent) -> Result<(), doc::Error> {
        if self.doc.layers().is_empty() {
            self.cache = None;
            return Ok(());
        }
        let source = content.snapshot()?;
        let key = (source.source_revision(), self.doc.scene_revision());
        if self.cache.as_ref().is_none_or(|c| c.key != key) {
            self.cache = None;
            self.cache = Some(Composite {
                key,
                image: doc::render_frame(&self.doc, source, doc::Quality::Full)?,
            });
        }
        Ok(())
    }

    // Transfer only live vectors, leaving this pin's undo cursor, pixels and
    // cache alone. The editor owns color conversion and secure PNG flattening.
    pub fn transfer(&self, editor: &mut EditorOverlay) -> Result<(), doc::Error> {
        for layer in self.doc.layers() {
            let width = layer.style.stroke_width;
            let (tool, start, end, samples) = match &layer.primitive {
                Primitive::Arrow { from, to } => (Tool::Arrow, *from, *to, &[][..]),
                Primitive::FreehandPen(path) | Primitive::Highlighter(path) => {
                    let tool = if matches!(layer.primitive, Primitive::Highlighter(_)) {
                        Tool::Highlighter
                    } else {
                        Tool::FreehandPen
                    };
                    (
                        tool,
                        path[0].position,
                        path[path.len() - 1].position,
                        &path[1..],
                    )
                }
                Primitive::Mosaic { .. } => {
                    let end = layer.bounds.end().ok_or(doc::Error::Geometry)?;
                    (
                        Tool::Mosaic,
                        layer.bounds.origin,
                        PointI32 {
                            x: end.x - 1,
                            y: end.y - 1,
                        },
                        &[][..],
                    )
                }
                _ => return Err(doc::Error::Annotation),
            };
            // Recover the original sRGB swatch without rounding P3 twice.
            let rgb = SWATCHES
                .into_iter()
                .find(|&rgb| paint(self.space, rgb) == layer.style.color)
                .ok_or(doc::Error::Annotation)?;
            let [_, r, g, b] = rgb.to_be_bytes();
            editor.set_color([r, g, b]);
            editor.set_stroke_width(if tool == Tool::Highlighter {
                width / 3
            } else {
                width
            });
            editor.set_tool(tool);
            editor.pointer_down(start);
            for sample in samples {
                editor.pointer_move(sample.position);
            }
            editor.pointer_up(end)?;
        }
        editor.set_tool(Tool::Select);
        Ok(())
    }

    fn commit(&mut self, draft: Draft) -> Result<(), doc::Error> {
        let Draft {
            from, to, samples, ..
        } = draft;
        let (mut lo, mut hi) = (from, from);
        extend(&mut lo, &mut hi, to);
        for sample in &samples {
            extend(&mut lo, &mut hi, sample.position);
        }
        let mut style = Style {
            color: paint(self.space, self.color),
            stroke_width: self.width,
        };
        let primitive = match self.tool {
            Tool::Arrow => Primitive::Arrow { from, to },
            Tool::FreehandPen => Primitive::FreehandPen(samples.into()),
            Tool::Highlighter => {
                style.stroke_width *= 3;
                Primitive::Highlighter(samples.into())
            }
            Tool::Mosaic => Primitive::Mosaic {
                block_size: self.width * 4,
            },
            _ => return Err(doc::Error::Annotation),
        };
        self.doc.apply(Command::Add {
            bounds: RectI32 {
                origin: lo,
                size: SizeU32 {
                    width: hi.x.abs_diff(lo.x) + 1,
                    height: hi.y.abs_diff(lo.y) + 1,
                },
            },
            primitive,
            style,
        })?;
        Ok(())
    }

    pub fn preview(&self, frame: &mut Frame<'_>, rect: Rect) {
        let Some(draft) = &self.draft else { return };
        let canvas = self.doc.canvas();
        let factor = rect.w / canvas.size.width as f32;
        let local = |p: PointI32| {
            (
                rect.x + ((p.x - canvas.origin.x) as f32 + 0.5) * factor,
                rect.y + ((p.y - canvas.origin.y) as f32 + 0.5) * factor,
            )
        };
        let color = self.space.ui_color(Color::hex(self.color));
        let width = factor * f32::from(self.width);
        let (x, y) = local(draft.from);
        let (u, v) = local(draft.to);
        match self.tool {
            Tool::Arrow => {
                let angle = (v - y).atan2(u - x);
                let length = (width * 4.).min((u - x).hypot(v - y));
                let head = |a: f32| Stroke::Line(u, v, u - length * a.cos(), v - length * a.sin());
                frame.stroke(
                    &[
                        Stroke::Line(x, y, u, v),
                        head(angle - 0.5),
                        head(angle + 0.5),
                    ],
                    width,
                    color,
                    rect,
                );
            }
            Tool::Mosaic => {
                let region = between((x, y), (u, v));
                frame.rect(region, color.alpha(0.2));
                frame.stroke_rounded(
                    region,
                    0.,
                    cpui::StrokeStyle::new(1. / frame.scale()),
                    color,
                    rect,
                );
            }
            _ => {
                let (width, color) = if self.tool == Tool::Highlighter {
                    (width * 3., color.alpha(0.38))
                } else {
                    (width, color)
                };
                for pair in draft.samples.windows(2) {
                    let (x, y) = local(pair[0].position);
                    let (u, v) = local(pair[1].position);
                    if frame.damaged(between((x, y), (u, v)).inset(-width, -width)) {
                        frame.stroke(&[Stroke::Line(x, y, u, v)], width, color, rect);
                    }
                }
            }
        }
    }
}

impl PinWindowState {
    pub fn is_annotating(&self) -> bool {
        self.edit.as_ref().is_some_and(|edit| edit.active)
    }

    pub fn annotations(&self) -> Option<&AnnotationDocument> {
        self.edit.as_ref().map(|edit| &edit.doc)
    }

    pub fn annotated_image(&self) -> Option<&Image> {
        self.edit.as_ref()?.cache.as_ref().map(|cache| &cache.image)
    }

    pub(super) fn toggle_annotation(&mut self) {
        if self.edit.is_none() {
            let Some(content) = &self.content else { return };
            match content.snapshot().and_then(QuickEdit::new) {
                Ok(edit) => self.edit = Some(Box::new(edit)),
                Err(err) => {
                    self.notice = err.to_string();
                    return;
                }
            }
        }
        let edit = self.edit.as_mut().unwrap();
        edit.active = !edit.active;
        edit.draft = None;
        self.selected.clear();
        self.anchor = None;
        self.revision += 1;
    }

    pub(super) fn change_annotations(
        &mut self,
        action: impl FnOnce(&mut AnnotationDocument) -> Result<(), doc::Error>,
    ) {
        let Some(edit) = &mut self.edit else { return };
        edit.draft = None;
        let before = edit.doc.scene_revision();
        if let Err(e) = action(&mut edit.doc) {
            self.notice = e.to_string();
        }
        if edit.doc.scene_revision() != before {
            edit.cache = None;
            self.png = None;
        }
        self.revision += 1;
    }

    // Advance captured drags before declaring the custom area so damage
    // reaches this frame, even when CPUI needs no further layout pass.
    pub(super) fn annotation_input(&mut self, ui: &mut Ui<'_>, pressed: Option<Rect>) {
        let Some(edit) = self.edit.as_mut().filter(|edit| edit.active) else {
            return;
        };
        let input = ui.input();
        if input.cancel || input.command || (!input.down && !input.released) {
            if edit.draft.take().is_some() {
                self.revision += 1;
            }
            return;
        }
        let Some(rect) = pressed.or_else(|| edit.draft.as_ref().map(|d| d.rect)) else {
            return;
        };
        let canvas = edit.doc.canvas();
        let scale = ui.scale_factor();
        let point = |at| {
            let (x, y) =
                super::source_pixel(rect, at, canvas.size, scale, self.zoom, true).unwrap();
            PointI32 {
                x: canvas.origin.x + x as i32,
                y: canvas.origin.y + y as i32,
            }
        };
        if pressed.is_some()
            && let Some(at) = input.drag_samples.first().copied().or(input.pointer)
        {
            let from = point(at);
            edit.draft = Some(Draft {
                rect,
                from,
                to: from,
                samples: Vec::new(),
            });
        }
        let Some(draft) = &mut edit.draft else { return };
        let freehand = matches!(edit.tool, Tool::FreehandPen | Tool::Highlighter);
        let time_us = ui.elapsed().as_micros() as u64;
        let mut lo = draft.to;
        let mut hi = draft.to;
        let previous = (draft.to, draft.samples.len());
        for at in input.drag_samples.iter().copied().chain(input.pointer) {
            let p = point(at);
            if freehand && draft.samples.last().is_none_or(|s| s.position != p) {
                draft.samples.push(PointerSample {
                    position: p,
                    time_us,
                    pressure: u16::MAX,
                });
            }
            draft.to = p;
            extend(&mut lo, &mut hi, p);
        }
        if input.released {
            let draft = edit.draft.take().unwrap();
            if freehand || draft.from != draft.to {
                if let Err(e) = edit.commit(draft) {
                    self.notice = e.to_string();
                } else {
                    edit.cache = None;
                    self.png = None;
                }
            }
            self.revision += 1;
            // A whole gesture can arrive in one pass, after declaration.
            if pressed.is_some() {
                ui.request_repaint();
            }
        } else if previous != (draft.to, draft.samples.len()) {
            if !freehand {
                extend(&mut lo, &mut hi, draft.from);
            }
            let factor = self.zoom / scale;
            let pad = (5. * f32::from(edit.width) + 2.) * factor + 1.;
            let local = |p: PointI32| {
                (
                    ((p.x - canvas.origin.x) as f32 + 0.5) * factor,
                    ((p.y - canvas.origin.y) as f32 + 0.5) * factor,
                )
            };
            edit.damage = Some(between(local(lo), local(hi)).inset(-pad, -pad));
            if pressed.is_some() {
                ui.request_repaint();
            }
        }
    }
}

fn extend(lo: &mut PointI32, hi: &mut PointI32, p: PointI32) {
    lo.x = lo.x.min(p.x);
    lo.y = lo.y.min(p.y);
    hi.x = hi.x.max(p.x);
    hi.y = hi.y.max(p.y);
}

fn between((x, y): (f32, f32), (u, v): (f32, f32)) -> Rect {
    Rect::new(x.min(u), y.min(v), (x - u).abs(), (y - v).abs())
}
