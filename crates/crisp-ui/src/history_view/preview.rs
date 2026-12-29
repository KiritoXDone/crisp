use super::*;
use crate::png_input::load_thumbnail;
use cpui::{Bitmap, Color, Frame as Paint, Rect, Sizing};

use crate::editor::ColorFormat;
use crisp_ipc::TextTransformKind as Transform;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Drawer {
    Transform,
    Organize,
    Info,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Kind {
    #[default]
    Text,
    Image,
    Color([u8; 3]),
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Zoom {
    #[default]
    Fit,
    Match(usize),
    // Normalized image coordinates stay valid when the window changes size.
    Point(f32, f32),
}

fn fitted(area: Rect, image: &Bitmap) -> Rect {
    let (w, h) = image.size();
    let scale = (area.w / w as f32).min(area.h / h as f32);
    let (width, height) = (w as f32 * scale, h as f32 * scale);
    Rect::new(
        area.x + (area.w - width) * 0.5,
        area.y + (area.h - height) * 0.5,
        width,
        height,
    )
}

#[derive(Default)]
pub(super) struct Preview {
    event: Option<EventId>,
    kind: Kind,
    pub drawer: Option<Drawer>,
    pub inspected: Option<EventId>,
    pub transform: Option<Transform>,
    pub image: Option<Bitmap>,
    zoom: Zoom,
    revision: u64,
}

impl Preview {
    pub fn reset(&mut self) {
        *self = Self {
            revision: self.revision.wrapping_add(1),
            ..Default::default()
        };
    }
}

impl HistoryView {
    pub(super) fn select(&mut self, index: usize) {
        self.selected = index;
        let event = self.selected().map(|hit| hit.event_id);
        if self.preview.event == event {
            return;
        }
        self.org.clear_details();
        self.preview.reset();
        self.preview.event = event;
        if let Some(hit) = self.hits.get(index) {
            self.preview.kind = if hit.has_image {
                self.preview.image = hit.thumbnail_path.as_deref().and_then(load_thumbnail);
                Kind::Image
            } else if let Some((r, g, b, _)) = parse_color_swatch(&hit.preview_text) {
                Kind::Color([r, g, b])
            } else {
                Kind::Text
            };
        }
    }

    pub fn jump_ocr(&mut self, index: usize) -> Option<&crisp_ipc::OcrHighlightDto> {
        self.selected()?.ocr_highlights.get(index)?;
        self.preview.zoom = Zoom::Match(index);
        self.preview.revision += 1;
        self.selected()?.ocr_highlights.get(index)
    }

    pub fn draw_preview(&self, frame: &mut Paint<'_>, area: Rect) {
        let (Some(image), Some(hit)) = (&self.preview.image, self.selected()) else {
            return;
        };
        let (w, h) = image.size();
        let mut rect = fitted(area, image);
        let (width, height) = (rect.w, rect.h);
        let focus = match self.preview.zoom {
            Zoom::Point(x, y) => Some((rect.x + x * width, rect.y + y * height, 2.5)),
            Zoom::Match(index) => {
                let focus = crate::pin::highlight(rect, &hit.ocr_highlights[index]);
                let zoom = (area.w / focus.w * 0.75)
                    .min(area.h / focus.h * 0.5)
                    .clamp(1., 6.);
                Some((focus.x + 0.5 * focus.w, focus.y + 0.5 * focus.h, zoom))
            }
            Zoom::Fit => None,
        };
        if let Some((x, y, zoom)) = focus {
            // Clamp to the edges so zooming near a corner keeps the image in view.
            let axis = |origin: f32, extent: f32, start: f32, length: f32, center: f32| {
                if length <= extent {
                    origin + (extent - length) * 0.5
                } else {
                    (origin + extent * 0.5 - (center - start) * zoom)
                        .clamp(origin + extent - length, origin)
                }
            };
            rect = Rect::new(
                axis(area.x, area.w, rect.x, width * zoom, x),
                axis(area.y, area.h, rect.y, height * zoom, y),
                width * zoom,
                height * zoom,
            );
        }
        frame.pixels_scaled(rect, w, h, image.rgba(), area);
        for (i, b) in hit.ocr_highlights.iter().enumerate() {
            let focus = self.preview.zoom == Zoom::Match(i);
            let box_rect = crate::pin::highlight(rect, b).intersect(area);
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

impl HistoryView {
    fn info(&mut self, ui: &mut Ui<'_>, event_id: EventId, l: Locale) -> io::Result<()> {
        let Some(hit) = self.selected() else {
            return Ok(());
        };
        ui.text(
            hit.source_app
                .as_deref()
                .unwrap_or(t(l, "来源未知", "Unknown source")),
        )
        .font_semibold()
        .w_fill();
        ui.text(format_args!(
            "{} · #{} · {}",
            origin(l, hit.origin),
            event_id.0,
            timestamp(hit.timestamp_ms)
        ))
        .text_sm()
        .muted()
        .w_fill();
        ui.flow().w_fill().gap(5).children(|ui| {
            for name in &hit.format_names {
                ui.badge(name);
            }
        });
        for f in &self.org.formats {
            ui.text(format_args!(
                "{} · {} B · {} #{} · {}",
                f.format_name, f.byte_len, f.platform, f.item_order, f.transfer_semantics
            ))
            .w_fill()
            .text_sm();
        }
        ui.separator();
        ui.text(t(l, "来源时间线", "Provenance timeline"))
            .font_semibold();
        for node in &self.org.timeline {
            let parent = node
                .provenance_parent_id
                .map(|p| format!("#{} → ", p.0))
                .unwrap_or_default();
            ui.text(format_args!(
                "{parent}#{} · {} · {}",
                node.event_id.0,
                origin(l, node.origin),
                timestamp(node.timestamp_ms)
            ))
            .w_fill()
            .text_sm()
            .muted();
            ui.text(&node.preview).w_fill().text_sm().truncate();
        }
        Ok(())
    }
}

fn origin(l: Locale, value: crisp_ipc::HistoryOriginDto) -> &'static str {
    use crisp_ipc::HistoryOriginDto::*;
    match value {
        Capture => t(l, "截屏", "Capture"),
        Clipboard => t(l, "剪贴板", "Clipboard"),
        Pin => t(l, "贴图", "Pin"),
        Remote => t(l, "远端", "Remote"),
    }
}

// Gregorian civil date in UTC, using March-based years in 400-year cycles.
fn timestamp(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000) + 719468;
    let era = days.div_euclid(146097);
    let day = days.rem_euclid(146097);
    let year = (day - day / 1460 + day / 36524 - day / 146096) / 365;
    let ordinal = day - (365 * year + year / 4 - year / 100);
    let march_month = (5 * ordinal + 2) / 153;
    let date = ordinal - (153 * march_month + 2) / 5 + 1;
    let month = (march_month + 2) % 12 + 1;
    let year = era * 400 + year + i64::from(month <= 2);
    let seconds = ms.div_euclid(1000).rem_euclid(86400);
    format!(
        "{year:04}-{month:02}-{date:02} {:02}:{:02}:{:02} UTC",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

impl HistoryView {
    pub(super) fn inspector(&mut self, ui: &mut Ui<'_>, tag: u32, l: Locale) -> io::Result<()> {
        let p = crate::palette(ui);
        if self.org.snippets_open() {
            if let Some(s) = self
                .org
                .snippets
                .iter()
                .find(|s| Some(s.event_id) == self.org.selected_snippet)
            {
                let event_id = s.event_id;
                ui.scroll().fill().p(14).gap(10).children(|ui| {
                    ui.text(&s.shortcut).font_semibold();
                    text_card(ui, &s.preview);
                });
                hairline(ui);
                if ui
                    .row()
                    .w_fill()
                    .h(46)
                    .px(10)
                    .justify_end()
                    .items_center()
                    .children(|ui| {
                        ui.button(t(l, "粘贴 ↵", "Paste ↵"))
                            .primary()
                            .small()
                            .clicked()
                    })
                {
                    self.act(Action::Paste {
                        event_id,
                        plain_text: false,
                    })?;
                }
            }
            return Ok(());
        }
        let Some(event_id) = self.preview.event else {
            return Ok(());
        };
        self.header(ui, l, event_id)?;
        hairline(ui);
        let mut jump = None;
        let (result, scroll) = ui.key(event_id.0, |ui| {
            ui.scroll()
                .fill()
                .p(13)
                .gap(10)
                .children_with_response(|ui| -> io::Result<()> {
                    if let Some(drawer) = self.preview.drawer {
                        let max_height = (ui.window_size().1 - 300.).clamp(160., 320.);
                        ui.scroll()
                            .w_fill()
                            .max_h(max_height)
                            .p(9)
                            .gap(6)
                            .rounded(8)
                            .bg_muted()
                            .bordered()
                            .children(|ui| {
                                let title = match drawer {
                                    Drawer::Info => t(l, "属性与原始格式", "Info"),
                                    Drawer::Organize => t(l, "归档与标签", "Tag & Folder"),
                                    Drawer::Transform => t(
                                        l,
                                        "手动文本处理（原记录不变）",
                                        "Transform preview · Original unchanged",
                                    ),
                                };
                                ui.row().w_fill().items_center().children(|ui| {
                                    ui.text(title).text_sm().font_medium().w_fill().truncate();
                                    if icon_button(
                                        ui,
                                        IconName::Close,
                                        t(l, "收起", "Collapse"),
                                        false,
                                        false,
                                    ) {
                                        self.preview.drawer = None;
                                    }
                                });
                                match drawer {
                                    Drawer::Info => self.info(ui, event_id, l),
                                    Drawer::Organize => self.organize_item(ui, l),
                                    Drawer::Transform => self.transforms(ui, event_id, l),
                                }
                            })?;
                    }
                    match self.preview.kind {
                        Kind::Image => jump = self.image(ui, tag, l),
                        Kind::Color(rgb) => self.colors(ui, rgb, l),
                        Kind::Text => {
                            let text = self
                                .transformed()
                                .unwrap_or(&self.hits[self.selected].preview_text);
                            text_card(ui, text);
                        }
                    }
                    Ok(())
                })
        });
        result?;
        if let Some(focus) = jump {
            self.preview.zoom = focus;
            self.preview.revision += 1;
            ui.set_scroll_offset(&scroll, 0);
            ui.request_repaint();
        }
        hairline(ui);
        ui.row()
            .w_fill()
            .h(46)
            .px(9)
            .gap(4)
            .items_center()
            .bg(p.elev_bg)
            .disabled(self.action.is_some() || self.org.popping())
            .children(|ui| self.actions(ui, event_id, l))
    }

    fn header(&mut self, ui: &mut Ui<'_>, l: Locale, event: EventId) -> io::Result<()> {
        let hit = &self.hits[self.selected];
        let app = source(hit, l);
        let summary = match self.preview.kind {
            Kind::Color(_) => {
                t(l, "色值 · HEX / RGB / OKLCH", "Color · HEX / RGB / OKLCH").to_owned()
            }
            Kind::Text => format!(
                "{} · {} {} · {} B",
                origin(l, hit.origin),
                hit.preview_text.lines().count(),
                t(l, "行", "lines"),
                hit.preview_text.len()
            ),
            Kind::Image => format!(
                "{} · {} {}",
                origin(l, hit.origin),
                hit.format_names.len(),
                t(l, "种格式", "formats")
            ),
        };
        let mut clicked = None;
        ui.row()
            .w_fill()
            .h(40)
            .px(10)
            .gap(4)
            .items_center()
            .children(|ui| {
                source_dot(ui, app);
                ui.text(app.chars().take(18).collect::<String>())
                    .font_semibold()
                    .text_size(12)
                    .truncate()
                    .tooltip(app);
                ui.text(summary).w_fill().truncate().muted().text_size(11);
                if self.preview.kind == Kind::Text
                    && ui
                        .button(t(l, "文本处理", "Transform"))
                        .small()
                        .outline()
                        .when(
                            self.preview.drawer == Some(Drawer::Transform)
                                || self.preview.transform.is_some(),
                            |b| b.primary(),
                        )
                        .clicked()
                {
                    clicked = Some(Drawer::Transform);
                }
                for (drawer, icon, name) in [
                    (
                        Drawer::Organize,
                        IconName::Tag,
                        t(l, "归档与标签", "Tag & Folder"),
                    ),
                    (Drawer::Info, IconName::Info, t(l, "属性与原始格式", "Info")),
                ] {
                    if icon_button(ui, icon, name, self.preview.drawer == Some(drawer), false) {
                        clicked = Some(drawer);
                    }
                }
            });
        if let Some(drawer) = clicked {
            ui.clear_focus();
            self.preview.drawer = (self.preview.drawer != Some(drawer)).then_some(drawer);
            if self.preview.drawer == Some(Drawer::Info) && self.preview.inspected != Some(event) {
                self.organize(Request::GetFormats(event))?;
                self.organize(Request::GetTimeline(event))?;
                self.preview.inspected = Some(event);
            }
        }
        Ok(())
    }

    fn transformed(&self) -> Option<&str> {
        let (event, value) = self.org.transformed.as_ref()?;
        (self.preview.transform.is_some() && self.preview.event == Some(*event)).then_some(value)
    }

    fn transforms(&mut self, ui: &mut Ui<'_>, event_id: EventId, l: Locale) -> io::Result<()> {
        use Transform::*;
        let mut choice = None;
        ui.flow().w_fill().gap(4).children(|ui| {
            for (transform, zh, en) in [
                (None, "原文", "Original"),
                (Some(JsonPretty), "格式化 JSON", "Format JSON"),
                (Some(Trim), "去首尾空白", "Trim"),
                (Some(JsonMinify), "单行压缩", "Single line"),
                (Some(UrlEncode), "URL 编码", "URL encode"),
                (Some(UrlDecode), "URL 解码", "URL decode"),
                (Some(Base64Encode), "Base64 编码", "Base64"),
                (Some(Base64Decode), "Base64 解码", "Decode B64"),
                (Some(Uppercase), "全大写", "UPPER"),
                (Some(Lowercase), "全小写", "lower"),
            ] {
                if ui
                    .button(t(l, zh, en))
                    .small()
                    .outline()
                    .when(self.preview.transform == transform, |b| b.primary())
                    .clicked()
                {
                    choice = Some(transform);
                }
            }
        });
        if let Some(choice) = choice {
            self.org.clear_transform();
            self.preview.transform = choice;
            ui.clear_focus();
            if let Some(transform) = choice {
                let text = &self.hits[self.selected].preview_text;
                if transform == JsonMinify && !text.trim_start().starts_with(['{', '[', '"']) {
                    let preview = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    self.org.transformed = Some((event_id, preview));
                } else {
                    self.organize(Request::ApplyTransform {
                        event_id,
                        transform,
                    })?;
                }
            }
        }
        Ok(())
    }

    fn image(&mut self, ui: &mut Ui<'_>, tag: u32, l: Locale) -> Option<Zoom> {
        let hit = &self.hits[self.selected];
        let mut jump = None;
        ui.column()
            .w_fill()
            .bg_muted()
            .rounded(9)
            .bordered()
            .p(12)
            .items_center()
            .children(|ui| {
                if let Some(image) = &self.preview.image {
                    let height = (ui.window_size().1 - 330.).clamp(150., 360.);
                    let canvas = ui
                        .custom_area(tag, Sizing::FILL, height)
                        .revision(self.preview.revision)
                        .rounded(6)
                        .response();
                    if canvas.clicked()
                        && let Some((x, y)) = ui.input().pointer
                    {
                        let rect = fitted(canvas.rect(), image);
                        if self.preview.zoom != Zoom::Fit {
                            jump = Some(Zoom::Fit);
                        } else if rect.contains(x, y) {
                            let span = hit
                                .ocr_highlights
                                .iter()
                                .position(|span| crate::pin::highlight(rect, span).contains(x, y));
                            jump = Some(span.map_or(
                                Zoom::Point((x - rect.x) / rect.w, (y - rect.y) / rect.h),
                                Zoom::Match,
                            ));
                        }
                    }
                } else {
                    ui.icon(IconName::Image).size(32);
                    ui.text(t(l, "无法预览图像", "Preview unavailable"))
                        .muted()
                        .text_sm();
                }
            });
        if !hit.ocr_highlights.is_empty() {
            let p = crate::palette(ui);
            let copy = ui
                .row()
                .w_fill()
                .p(6)
                .gap(5)
                .rounded(7)
                .bordered()
                .bg(p.elev_bg)
                .items_center()
                .children(|ui| {
                    ui.text(format_args!(
                        "OCR · {} · {}",
                        hit.ocr_highlights.len(),
                        hit.ocr_highlights[0].text
                    ))
                    .mono()
                    .text_size(11)
                    .truncate()
                    .w_fill();
                    ui.button(t(l, "复制 OCR", "Copy OCR"))
                        .small()
                        .outline()
                        .clicked()
                });
            if self.preview.zoom != Zoom::Fit
                && ui
                    .button(t(l, "显示全部匹配项", "Show all matches"))
                    .small()
                    .clicked()
            {
                jump = Some(Zoom::Fit);
            }
            for (i, span) in hit.ocr_highlights.iter().enumerate() {
                if ui
                    .button(&span.text)
                    .small()
                    .w_fill()
                    .when(self.preview.zoom == Zoom::Match(i), |b| b.primary())
                    .clicked()
                {
                    jump = Some(Zoom::Match(i));
                }
            }
            if copy {
                self.copy_ocr(ui, l);
            }
        }
        jump
    }

    fn copy_ocr(&mut self, ui: &mut Ui<'_>, l: Locale) {
        let highlights = &self.hits[self.selected].ocr_highlights;
        if !highlights.is_empty() {
            ui.copy_text(
                highlights
                    .iter()
                    .map(|span| span.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            self.notify(t(l, "已复制 OCR 文字", "OCR text copied").into());
        }
    }

    fn colors(&mut self, ui: &mut Ui<'_>, rgb: [u8; 3], l: Locale) {
        let [r, g, b] = rgb;
        let color = Color::hex(u32::from_be_bytes([0, r, g, b]));
        let light = u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114 > 145000;
        let hex = parse_color_swatch(&self.hits[self.selected].preview_text)
            .unwrap()
            .3;
        ui.column()
            .w_fill()
            .h(112)
            .rounded(9)
            .bg(color)
            .p(12)
            .justify_end()
            .children(|ui| {
                ui.text(&hex)
                    .mono()
                    .font_semibold()
                    .text_color(Color::hex(if light { 0x16181c } else { 0xffffff }));
            });
        let p = crate::palette(ui);
        ui.grid_cols(2).w_fill().gap(6).children(|ui| {
            for (name, fmt) in [
                ("HEX", ColorFormat::Hex),
                ("RGB", ColorFormat::Rgb),
                ("HSL", ColorFormat::Hsl),
                ("OKLCH", ColorFormat::Oklch),
            ] {
                let value = if fmt == ColorFormat::Hex {
                    hex.clone()
                } else {
                    fmt.format(rgb)
                };
                let (_, tile) = ui
                    .column()
                    .w_fill()
                    .gap(3)
                    .p(8)
                    .bg(p.elev_bg)
                    .rounded(7)
                    .bordered()
                    .hover(|s| s.border(1, p.accent))
                    .children_with_response(|ui| {
                        ui.text(name).mono().text_size(10).muted();
                        ui.text(&value).mono().text_size(11).w_fill();
                    });
                if tile.clicked() {
                    ui.copy_text(value);
                    self.notify(crate::i18n::color_copied(l).into());
                }
            }
        });
    }

    fn actions(&mut self, ui: &mut Ui<'_>, event_id: EventId, l: Locale) -> io::Result<()> {
        let hit = &self.hits[self.selected];
        let (favorite, pinned, ocr) = (hit.favorite, hit.pinned, !hit.ocr_highlights.is_empty());
        let kind = self.preview.kind;
        let mut action = None;
        if kind == Kind::Image {
            if icon_button(
                ui,
                IconName::Terminal,
                t(l, "复制路径", "Copy path"),
                false,
                false,
            ) {
                action = Some(Action::CopyPath { event_id });
            }
            if icon_button(
                ui,
                IconName::Pin,
                if pinned {
                    t(l, "取消置顶", "Unpin")
                } else {
                    t(l, "置顶贴图", "Pin")
                },
                pinned,
                false,
            ) {
                action = Some(Action::TogglePin { event_id });
            }
        }
        if !matches!(kind, Kind::Color(_))
            && icon_button(ui, IconName::Layers, t(l, "暂存", "Stage"), false, false)
        {
            self.open_view = Some((Self::next_id(), crate::shelf::Shelf::add(event_id)));
        }
        let fav = if favorite {
            t(l, "取消收藏", "Unfavorite")
        } else {
            t(l, "收藏", "Favorite")
        };
        if icon_button(ui, IconName::Star, fav, favorite, false) {
            action = Some(Action::ToggleFavorite { event_id });
        }
        let delete = t(l, "删除", "Delete");
        let mut danger = ui.theme();
        danger.foreground = danger.danger;
        if ui.with_theme(danger, |ui| {
            icon_button(ui, IconName::Trash, delete, false, false)
        }) {
            action = Some(Action::Delete { event_id });
        }
        if let Some(action) = action {
            self.act(action)?;
        }
        ui.column().w_fill().children(|_| {});
        let secondary = match kind {
            Kind::Image if ocr => Some(t(l, "复制文字 ⇧↵", "Copy text ⇧↵")),
            Kind::Image => None,
            Kind::Color(_) => Some(t(l, "复制 RGB ⇧↵", "Copy RGB ⇧↵")),
            Kind::Text => Some(t(l, "纯文本 ⇧↵", "Plain text ⇧↵")),
        };
        let active = self.preview.transform.is_some();
        let primary = match kind {
            Kind::Color(_) => t(l, "粘贴 HEX ↵", "Paste HEX ↵"),
            Kind::Text if active => t(l, "粘贴处理结果 ↵", "Paste result ↵"),
            _ => t(l, "粘贴 ↵", "Paste ↵"),
        };
        if let Some(label) = secondary
            && ui.button(label).small().outline().clicked()
        {
            self.activate(ui, true, l)?;
        }
        if ui
            .button(primary)
            .small()
            .primary()
            .disabled(active && self.transformed().is_none())
            .clicked()
        {
            self.activate(ui, false, l)?;
        }
        Ok(())
    }

    pub(super) fn activate(
        &mut self,
        ui: &mut Ui<'_>,
        secondary: bool,
        l: Locale,
    ) -> io::Result<()> {
        if self.selected().is_none() || self.action.is_some() || self.org.popping() {
            return Ok(());
        }
        match (self.preview.kind, secondary) {
            (Kind::Image, true) => self.copy_ocr(ui, l),
            (Kind::Color(rgb), true) => {
                ui.copy_text(ColorFormat::Rgb.format(rgb));
                self.notify(crate::i18n::color_copied(l).into());
            }
            (Kind::Color(rgb), false)
                if !self.hits[self.selected]
                    .preview_text
                    .trim()
                    .starts_with('#') =>
            {
                ui.copy_text(ColorFormat::Hex.format(rgb));
                self.close()?;
            }
            (Kind::Text, false) if self.preview.transform.is_some() => {
                if let Some(value) = self.transformed() {
                    ui.copy_text(value);
                    self.close()?;
                }
            }
            _ => self.paste(secondary)?,
        }
        Ok(())
    }
}

fn text_card(ui: &mut Ui<'_>, text: &str) {
    let p = crate::palette(ui);
    ui.column()
        .w_fill()
        .bg(p.elev_bg)
        .p(13)
        .rounded(8)
        .bordered()
        .children(|ui| {
            ui.text(text).mono().text_size(12).w_fill().selectable();
        });
}
