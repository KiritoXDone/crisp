//! Only paths and layout metadata cross IPC. Decoded inputs and the composite
//! use anonymous pages. Dropping the studio releases all of them at once.
use crate::editor::PRESETS;
use cpui::{FileDialog, Frame, Options, Rect, Sizing, Ui};
use crisp_core::{ColorSpaceRef, EventId, PixelFormat, RectI32, SizeU32};
use crisp_document::{
    Align, AnnotationDocument, BeautifyPreset, CollageLayout, CollageOptions, Image, Quality,
    Snapshot, SplitMode, compose_collage, render_frame, split_image,
};
use crisp_ipc::{HistoryHitDto, Message};
use memmap2::MmapMut;
use std::{
    fs::File,
    io::{self, BufReader},
    path::Path,
};

const LAYOUTS: [(CollageLayout, &str, &str); 4] = [
    (
        CollageLayout::HorizontalStrip {
            align: Align::Center,
        },
        "Row",
        "h",
    ),
    (
        CollageLayout::VerticalStrip {
            align: Align::Center,
        },
        "Column",
        "v",
    ),
    (
        CollageLayout::Grid {
            columns: 2,
            uniform_cell: true,
        },
        "Grid",
        "grid",
    ),
    (CollageLayout::BentoHeroLeft, "Bento", "bento"),
];

/// Expand backwards so narrow input rows cannot overwrite unread samples.
fn read_png(path: &Path, budget: usize) -> io::Result<Image> {
    if !path.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut decoder = png::Decoder::new(BufReader::new(File::open(path)?));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(io::Error::other)?;
    let info = reader.info();
    let size = SizeU32 {
        width: info.width,
        height: info.height,
    };
    let len = size
        .byte_len(PixelFormat::Bgra8)
        .filter(|n| *n <= budget)
        .ok_or_else(|| io::Error::other("Studio inputs exceed 128 MiB decoded"))?;
    if info.animation_control.is_some() || reader.output_buffer_size().is_none_or(|n| n > len) {
        return Err(io::Error::other("Choose a static PNG"));
    }
    let mut map = MmapMut::map_anon(len)?;
    let output = reader.next_frame(&mut map).map_err(io::Error::other)?;
    reader.finish().map_err(io::Error::other)?;
    let channels = output.color_type.samples();
    for index in (0..len / 4).rev() {
        let start = index * channels;
        let [r, g, b, a] = match map[start..start + channels] {
            [v] => [v, v, v, 255],
            [v, a] => [v, v, v, a],
            [r, g, b] => [r, g, b, 255],
            [r, g, b, a] => [r, g, b, a],
            _ => return Err(io::Error::other("Invalid PNG channels")),
        };
        let mul = |v: u8| ((u16::from(v) * u16::from(a) + 127) / 255) as u8;
        map[index * 4..index * 4 + 4].copy_from_slice(&[mul(b), mul(g), mul(r), a]);
    }
    let bounds = RectI32 {
        origin: Default::default(),
        size,
    };
    let input = Snapshot::new(
        bounds,
        size.width as usize * 4,
        PixelFormat::Bgra8,
        ColorSpaceRef::Srgb,
        1,
        &map,
    )
    .map_err(io::Error::other)?;
    let doc = AnnotationDocument::new(bounds).map_err(io::Error::other)?;
    render_frame(&doc, input, Quality::Full).map_err(io::Error::other)
}

struct Source {
    path: String,
    image: Image,
    thumbnail: bool,
}

#[derive(Default)]
pub struct CollageView {
    sources: Vec<Source>,
    pub events: Vec<EventId>,
    pub layout: CollageLayout,
    pub gap: u32,
    pub padding: u32,
    pub radius: u32,
    pub backdrop: Option<BeautifyPreset>,
    pub split: Option<(u16, bool)>,
    preview: Option<(SizeU32, MmapMut)>,
    revision: u64,
    dirty: bool,
    pub notice: String,
}

impl CollageView {
    pub fn options() -> Options {
        Options::new("Collage and split")
            .size(980, 650)
            .min_size(750, 480)
            .centered()
    }

    pub fn from_events<'a>(
        events: Vec<EventId>,
        hits: impl IntoIterator<Item = &'a HistoryHitDto>,
    ) -> Self {
        let hits: Vec<_> = hits
            .into_iter()
            .filter(|h| h.thumbnail_path.is_some())
            .collect();
        let mut view = Self::default();
        for &id in &events {
            if let Some(path) = hits
                .iter()
                .find(|h| h.event_id == id)
                .and_then(|h| h.thumbnail_path.as_ref())
                && view.add_path(path.as_ref()).is_ok()
            {
                view.sources.last_mut().unwrap().thumbnail = true;
            }
        }
        if view.sources.len() != events.len() {
            view.notice = format!(
                "{} unavailable images. Add original PNGs to include them.",
                events.len() - view.sources.len()
            );
        }
        view.events = events;
        view
    }

    pub fn add_path(&mut self, path: &Path) -> io::Result<()> {
        let path = path.canonicalize()?;
        let name = path
            .to_str()
            .filter(|s| s.len() <= crisp_ipc::MAX_PATH_BYTES && !s.chars().any(char::is_control))
            .ok_or(io::ErrorKind::InvalidInput)?;
        if self.sources.len() >= crisp_ipc::MAX_HITS {
            return Err(io::Error::other("Too many images"));
        }
        let used: usize = self.sources.iter().map(|s| s.image.bytes().len()).sum();
        let image = read_png(&path, (128 << 20) - used)?;
        self.sources.push(Source {
            path: name.into(),
            image,
            thumbnail: false,
        });
        self.dirty = true;
        Ok(())
    }

    pub fn compose(&self, max_dimension: Option<u32>) -> Result<Image, crisp_document::Error> {
        let sources: Vec<_> = self.sources.iter().map(|s| &s.image).collect();
        let options = CollageOptions {
            layout: self.layout,
            gap: self.gap,
            padding: self.padding,
            corner_radius: self.radius,
            backdrop: self
                .backdrop
                .map(BeautifyPreset::backdrop)
                .unwrap_or_default(),
            max_dimension,
            ..Default::default()
        };
        compose_collage(&sources, &options)
    }

    pub fn slices(&self) -> Result<Vec<Image>, crisp_document::Error> {
        let (count, vertical) = self.split.ok_or(crisp_document::Error::Geometry)?;
        let image = &self
            .sources
            .first()
            .ok_or(crisp_document::Error::Geometry)?
            .image;
        split_image(
            image,
            if vertical {
                SplitMode::EqualVertical(count.into())
            } else {
                SplitMode::EqualHorizontal(count.into())
            },
        )
    }

    pub fn preview(&self) -> Result<Image, crisp_document::Error> {
        if let Some((_, vertical)) = self.split {
            let parts = self.slices()?;
            let layout = if vertical { LAYOUTS[0].0 } else { LAYOUTS[1].0 };
            compose_collage(
                &parts.iter().collect::<Vec<_>>(),
                &CollageOptions {
                    layout,
                    gap: 8,
                    max_dimension: Some(1024),
                    ..Default::default()
                },
            )
        } else {
            self.compose(Some(1024))
        }
    }

    /// The wire format has one layout string. Keep bare h/v/grid/bento for
    /// default settings and append named options only for decorated exports.
    pub fn export_request(&self, output: String) -> io::Result<Message> {
        let Some(first) = self.sources.first() else {
            return Err(io::Error::other("Add a PNG first"));
        };
        if !valid_output(&output) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if let Some((slices, vertical)) = self.split {
            let size = first.image.bounds().size;
            if slices == 0 || u32::from(slices) > if vertical { size.width } else { size.height } {
                return Err(io::Error::other("Too many slices"));
            }
            return Ok(Message::SplitImageRequest {
                input: first.path.clone(),
                slices,
                vertical,
                output_dir: output,
            });
        }
        let mut layout = LAYOUTS
            .iter()
            .find(|(l, _, _)| *l == self.layout)
            .ok_or(io::ErrorKind::InvalidInput)?
            .2
            .to_owned();
        if self.gap != 0 || self.padding != 0 || self.radius != 0 || self.backdrop.is_some() {
            let bg = self
                .backdrop
                .map(|p| format!("{p:?}"))
                .unwrap_or_else(|| "Transparent".into());
            layout.push_str(&format!(
                ";gap={};padding={};radius={};backdrop={bg}",
                self.gap, self.padding, self.radius
            ));
        }
        Ok(Message::CollageExport {
            paths: self.sources.iter().map(|s| s.path.clone()).collect(),
            layout,
            output,
        })
    }

    fn rebuild(&mut self) -> io::Result<()> {
        self.dirty = false;
        self.preview = None;
        self.revision += 1;
        if self.sources.is_empty() {
            return Ok(());
        }
        let image = self.preview().map_err(io::Error::other)?;
        let mut pixels = MmapMut::map_anon(image.bytes().len())?;
        for (out, &[b, g, r, a]) in pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(image.bytes().as_chunks::<4>().0)
        {
            let straight = |v: u8| {
                ((u32::from(v) * 255 + u32::from(a) / 2) / u32::from(a.max(1))).min(255) as u8
            };
            *out = [straight(r), straight(g), straight(b), a];
        }
        self.preview = Some((image.bounds().size, pixels));
        Ok(())
    }

    pub(crate) fn draw(&self, frame: &mut Frame<'_>, rect: Rect) {
        if let Some((size, rgba)) = &self.preview {
            let (w, h) = (size.width as f32, size.height as f32);
            let scale = (rect.w / w).min(rect.h / h);
            let target = Rect::new(
                rect.x + (rect.w - w * scale) * 0.5,
                rect.y + (rect.h - h * scale) * 0.5,
                w * scale,
                h * scale,
            );
            frame.pixels_scaled(target, size.width, size.height, rgba, rect);
        }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui<'_>, tag: u32) -> Option<Message> {
        for path in ui
            .dropped_files()
            .iter()
            .chain(ui.file_dialog_result("add").unwrap_or_default())
        {
            if let Err(e) = self.add_path(path) {
                self.notice = e.to_string();
            }
        }
        let mut request = None;
        if let Some([path]) = ui.file_dialog_result("export") {
            match self.export_request(path.to_str().unwrap_or_default().into()) {
                Ok(message) => {
                    request = Some(message);
                    self.notice = "Export requested".into();
                }
                Err(err) => self.notice = err.to_string(),
            }
        }
        ui.column().fill().p(14).gap(10).children(|ui| {
            ui.flow().w_fill().gap(5).children(|ui| {
                if ui.button("Add PNGs…").small().clicked() {
                    ui.show_file_dialog("add", FileDialog::open_files().filter("PNG", &["png"]));
                }
                for (layout, title, _) in LAYOUTS {
                    if ui
                        .button(title)
                        .small()
                        .when(self.split.is_none() && self.layout == layout, |b| {
                            b.primary()
                        })
                        .clicked()
                    {
                        self.layout = layout;
                        self.split = None;
                        self.dirty = true;
                    }
                }
                if ui
                    .button("Split first")
                    .small()
                    .when(self.split.is_some(), |b| b.primary())
                    .clicked()
                {
                    self.split = Some((2, false));
                    self.dirty = true;
                }
                if ui
                    .button("Export…")
                    .primary()
                    .small()
                    .disabled(self.preview.is_none())
                    .clicked()
                {
                    let dialog = if self.split.is_some() {
                        FileDialog::open_folder()
                    } else {
                        FileDialog::save_file()
                            .file_name("Collage.png")
                            .filter("PNG", &["png"])
                    };
                    ui.show_file_dialog("export", dialog);
                }
            });
            if let Some((slices, vertical)) = &mut self.split {
                ui.row().gap(6).items_center().children(|ui| {
                    if ui.button("−").small().clicked() {
                        *slices = slices.saturating_sub(1).max(2);
                        self.dirty = true;
                    }
                    ui.text(format_args!("{} slices", slices));
                    if ui.button("+").small().clicked() {
                        *slices = (*slices + 1).min(256);
                        self.dirty = true;
                    }
                    if ui
                        .button(if *vertical {
                            "Vertical cuts"
                        } else {
                            "Horizontal cuts"
                        })
                        .small()
                        .clicked()
                    {
                        *vertical = !*vertical;
                        self.dirty = true;
                    }
                });
            } else {
                ui.flow().w_fill().gap(5).children(|ui| {
                    for (label, value) in [
                        ("Gap", &mut self.gap),
                        ("Padding", &mut self.padding),
                        ("Radius", &mut self.radius),
                    ] {
                        if ui
                            .button(format_args!("{label} {value}px"))
                            .small()
                            .clicked()
                        {
                            *value = (*value + 8) % 56;
                            self.dirty = true;
                        }
                    }
                    if ui
                        .button("Transparent")
                        .small()
                        .when(self.backdrop.is_none(), |b| b.primary())
                        .clicked()
                    {
                        self.backdrop = None;
                        self.dirty = true;
                    }
                    for (preset, label) in PRESETS {
                        if ui
                            .button(label)
                            .small()
                            .when(self.backdrop == Some(preset), |b| b.primary())
                            .clicked()
                        {
                            self.backdrop = Some(preset);
                            self.dirty = true;
                        }
                    }
                });
            }
            ui.row().fill().gap(10).children(|ui| {
                let mut remove = None;
                ui.scroll().w(220).h_fill().gap(6).children(|ui| {
                    ui.text(format_args!("{} images", self.sources.len()))
                        .font_semibold();
                    for (i, s) in self.sources.iter().enumerate() {
                        let size = s.image.bounds().size;
                        ui.row().w_fill().gap(4).items_center().children(|ui| {
                            ui.text(format_args!("{} · {} × {}", i + 1, size.width, size.height))
                                .w_fill()
                                .text_sm();
                            if ui.button("×").small().clicked() {
                                remove = Some(i);
                            }
                        });
                        if s.thumbnail {
                            ui.text("Thumbnail resolution").text_sm().muted();
                        }
                    }
                });
                if let Some(i) = remove {
                    self.sources.remove(i);
                    self.dirty = true;
                }
                if self.dirty
                    && let Err(err) = self.rebuild()
                {
                    self.notice = err.to_string();
                }
                if self.preview.is_some() {
                    ui.custom_area(tag, Sizing::FILL, Sizing::FILL)
                        .revision(self.revision);
                } else {
                    ui.text("Drop PNGs here or choose Add PNGs").muted();
                }
            });
            if !self.notice.is_empty() {
                ui.text(&self.notice).w_fill().text_sm();
            }
        });
        request
    }
}

fn valid_output(path: &str) -> bool {
    !path.trim().is_empty()
        && path.len() <= crisp_ipc::MAX_PATH_BYTES
        && !path.chars().any(char::is_control)
}
