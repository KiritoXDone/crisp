//! Only paths and layout metadata cross IPC. Decoded inputs and the composite
//! use anonymous pages. Dropping the studio releases all of them at once.
use crate::{
    editor::PRESETS,
    i18n::{Locale, t},
    icon_button, locale, theme,
};
use cpui::{FileDialog, Frame, IconName, Options, Rect, Sizing, Ui};
use crisp_core::{ColorSpaceRef, EventId, PixelFormat, RectI32, SizeU32};
use crisp_document::{
    Align, AnnotationDocument, BeautifyPreset, CollageLayout, CollageOptions, Image, Quality,
    Snapshot, SplitMode, compose_collage, render_frame, split_image,
};
use crisp_ipc::{HistoryHitDto, Message};
use memmap2::MmapMut;
use std::{io, path::Path};

const LAYOUTS: [(CollageLayout, &str, &str); 4] = [
    (
        CollageLayout::HorizontalStrip {
            align: Align::Center,
        },
        "Horizontal",
        "h",
    ),
    (
        CollageLayout::VerticalStrip {
            align: Align::Center,
        },
        "Vertical",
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

fn read_png(path: &Path, budget: usize) -> io::Result<Image> {
    let (size, mut map) = crate::png_input::rgba(path, budget)?;
    for pixel in map.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *pixel;
        let mul = |v: u8| ((u16::from(v) * u16::from(a) + 127) / 255) as u8;
        *pixel = [mul(b), mul(g), mul(r), a];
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
    selected: Option<usize>,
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
            .decorations(!crate::CLIENT_CAPTIONS)
            .integrated_title_bar(true)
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
                view.events.push(id);
            }
        }
        if view.sources.len() != events.len() {
            view.notice = format!(
                "{} unavailable images. Add original PNGs to include them.",
                events.len() - view.sources.len()
            );
        }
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

    pub fn show(&mut self, ui: &mut Ui<'_>, tag: u32) -> Option<Message> {
        self.with_keys(ui, tag, Default::default())
    }

    pub(crate) fn with_keys(
        &mut self,
        ui: &mut Ui<'_>,
        tag: u32,
        keys: crate::commands::Keys<'_>,
    ) -> Option<Message> {
        let l = locale(ui);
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
        let mut reveal = false;
        if let Some(last) = self.sources.len().checked_sub(1) {
            let before = self.selected;
            if keys.on("prev") {
                self.selected = Some(before.map_or(last, |i| i.saturating_sub(1)));
            } else if keys.on("next") {
                self.selected = Some(before.map_or(0, |i| (i + 1).min(last)));
            }
            reveal = before != self.selected;
        }
        if let Some([path]) = ui.file_dialog_result("export") {
            match self.export_request(path.to_str().unwrap_or_default().into()) {
                Ok(message) => {
                    request = Some(message);
                    self.notice = t(l, "已请求导出", "Export requested").into();
                }
                Err(err) => self.notice = err.to_string(),
            }
        }
        let palette = crate::palette(ui);
        ui.column()
            .fill()
            .gap(0)
            .bg(palette.frame_bg)
            .children(|ui| {
                theme::window_header(
                    ui,
                    IconName::SplitView,
                    t(l, "拼图", "Collage Studio"),
                    "",
                    |ui| {
                        if icon_button(
                            ui,
                            IconName::Scissors,
                            t(l, "切图", "Split first"),
                            self.split.is_some(),
                            false,
                        ) || keys.on("split")
                        {
                            self.split = if self.split.is_some() {
                                None
                            } else {
                                Some((2, false))
                            };
                            self.dirty = true;
                        }
                        if icon_button(
                            ui,
                            IconName::Plus,
                            t(l, "添加 PNG…", "Add PNGs…"),
                            false,
                            false,
                        ) || keys.on("add")
                        {
                            ui.show_file_dialog(
                                "add",
                                FileDialog::open_files().filter("PNG", &["png"]),
                            );
                        }
                        if ui
                            .button(t(l, "导出…", "Export…"))
                            .icon(IconName::Download)
                            .icon_only()
                            .tooltip(t(l, "导出…", "Export…"))
                            .primary()
                            .small()
                            .disabled(self.preview.is_none())
                            .clicked()
                            || (self.preview.is_some() && keys.on("export"))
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
                    },
                );
                ui.row().fill().px(6).pb(6).gap(6).children(|ui| {
                    if self.dirty
                        && let Err(err) = self.rebuild()
                    {
                        self.notice = err.to_string();
                    }
                    ui.column()
                        .fill()
                        .bg(palette.card_bg)
                        .rounded(10)
                        .p(12)
                        .justify_center()
                        .items_center()
                        .gap(10)
                        .children(|ui| {
                            if self.preview.is_some() {
                                ui.custom_area(tag, Sizing::FILL, Sizing::FILL)
                                    .revision(self.revision);
                            } else {
                                ui.icon(IconName::Image).size(30).text_color(palette.accent);
                                ui.text(t(
                                    l,
                                    "拖入 PNG 或点击添加",
                                    "Drop PNGs here or choose Add PNGs",
                                ))
                                .muted()
                                .text_sm();
                            }
                        });
                    ui.scroll()
                        .w(216)
                        .h_fill()
                        .p(14)
                        .gap(10)
                        .bg(palette.card_bg)
                        .rounded(10)
                        .children(|ui| {
                            ui.text(t(l, "布局", "Layout")).text_sm().muted();
                            ui.row().w_fill().items_center().gap(6).children(|ui| {
                                for (((layout, en, _), zh), (id, icon)) in LAYOUTS
                                    .into_iter()
                                    .zip(["横向", "纵向", "网格", "拼贴"])
                                    .zip([
                                        ("horizontal", IconName::ArrowLeftRight),
                                        ("vertical", IconName::SingleColumn),
                                        ("grid", IconName::Table),
                                        ("bento", IconName::Modules),
                                    ])
                                {
                                    if icon_button(
                                        ui,
                                        icon,
                                        t(l, zh, en),
                                        self.split.is_none() && self.layout == layout,
                                        false,
                                    ) || keys.on(id)
                                    {
                                        self.layout = layout;
                                        self.split = None;
                                        self.dirty = true;
                                    }
                                }
                            });
                            self.controls(ui, l, keys);
                            ui.separator();
                            ui.text(format_args!(
                                "{} · {}",
                                t(l, "图像", "Images"),
                                self.sources.len()
                            ))
                            .font_semibold();
                            let mut remove = if keys.on("remove") {
                                self.selected
                            } else {
                                None
                            };
                            for (i, s) in self.sources.iter().enumerate() {
                                let size = s.image.bounds().size;
                                ui.row().w_fill().gap(4).items_center().children(|ui| {
                                    let row = ui
                                        .button(format_args!(
                                            "{} · {} × {}",
                                            i + 1,
                                            size.width,
                                            size.height
                                        ))
                                        .w_fill()
                                        .small()
                                        .when(self.selected != Some(i), |button| button.ghost())
                                        .response();
                                    if row.clicked() {
                                        self.selected = Some(i);
                                        ui.request_repaint();
                                    }
                                    if reveal && self.selected == Some(i) {
                                        ui.scroll_into_view(&row);
                                    }
                                    if icon_button(
                                        ui,
                                        IconName::Close,
                                        t(l, "移除图像", "Remove image"),
                                        false,
                                        false,
                                    ) {
                                        remove = Some(i);
                                    }
                                });
                                if s.thumbnail {
                                    ui.text(t(l, "缩略图分辨率", "Thumbnail resolution"))
                                        .text_sm()
                                        .muted();
                                }
                            }
                            if let Some(i) = remove {
                                if self.sources.remove(i).thumbnail {
                                    // Shelf thumbnails always precede files added by the user.
                                    self.events.remove(i);
                                }
                                // A repeated key must never remove the next image.
                                self.selected = self.selected.and_then(|selected| {
                                    (selected != i).then(|| selected - usize::from(selected > i))
                                });
                                self.dirty = true;
                            }
                        });
                    if self.dirty {
                        ui.request_repaint();
                    }
                });
                let size = self
                    .preview
                    .as_ref()
                    .map(|image| {
                        let size = image.0;
                        format!("{} × {} px", size.width, size.height)
                    })
                    .unwrap_or_default();
                theme::status_bar(ui, palette, &[&self.notice], &[&size]);
            });
        request
    }

    fn controls(&mut self, ui: &mut Ui<'_>, l: Locale, keys: crate::commands::Keys<'_>) {
        if let Some((slices, vertical)) = &mut self.split {
            if keys.on("vertical-cuts") {
                *vertical = !*vertical;
                self.dirty = true;
            }
            let name = t(l, "切片数", "Slices");
            ui.text(format_args!("{name} · {slices}")).font_semibold();
            self.dirty |= ui.slider(slices, 2..=256).aria_label(name).changed();
            self.dirty |= ui
                .switch(vertical, t(l, "纵向切分", "Vertical cuts"))
                .changed();
            return;
        }
        for (label, value) in [
            (t(l, "间距", "Gap"), &mut self.gap),
            (t(l, "边距", "Padding"), &mut self.padding),
            (t(l, "圆角", "Corner radius"), &mut self.radius),
        ] {
            ui.row().w_fill().items_center().children(|ui| {
                ui.text(label).font_semibold().w_fill();
                ui.text(format_args!("{value} px")).text_sm().muted();
            });
            self.dirty |= ui
                .slider(value, 0..=96)
                .min_h(22)
                .aria_label(label)
                .changed();
        }
        ui.separator();
        ui.text(t(l, "背景", "Background")).font_semibold();
        ui.flow().w_fill().gap(4).children(|ui| {
            let presets = PRESETS
                .into_iter()
                .zip(["日落", "海洋", "岩灰", "翡翠", "纯白", "暗黑"])
                .map(|((preset, en), zh)| (Some(preset), t(l, zh, en)));
            for (preset, label) in
                std::iter::once((None, t(l, "透明", "Transparent"))).chain(presets)
            {
                let color = cpui::Color::hex(match preset {
                    Some(crisp_document::BeautifyPreset::Sunset) => 0xf89473,
                    Some(crisp_document::BeautifyPreset::Ocean) => 0x5285df,
                    Some(crisp_document::BeautifyPreset::Slate) => 0x768297,
                    Some(crisp_document::BeautifyPreset::Emerald) => 0x35a884,
                    Some(crisp_document::BeautifyPreset::CleanLight) => 0xffffff,
                    Some(_) => 0x26272d,
                    None => 0xe3e6eb,
                });
                let icon = if self.backdrop == preset {
                    IconName::Check
                } else if preset.is_none() {
                    IconName::Ban
                } else {
                    IconName::Circle
                };
                if theme::swatch(ui, label, color, icon, 22.) {
                    self.backdrop = preset;
                    self.dirty = true;
                }
            }
        });
    }
}

fn valid_output(path: &str) -> bool {
    !path.trim().is_empty()
        && path.len() <= crisp_ipc::MAX_PATH_BYTES
        && !path.chars().any(char::is_control)
}
