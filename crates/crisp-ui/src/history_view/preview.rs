use super::*;
use crate::png_input::load_thumbnail;
use cpui::{Bitmap, Color, Frame as Paint, Rect, Sizing};

use crate::editor::ColorFormat;
use crisp_ipc::TextTransformKind as Transform;

const COLOR_FORMATS: [(&str, &str, ColorFormat); 4] = [
    ("hex", "HEX", ColorFormat::Hex),
    ("rgb", "RGB", ColorFormat::Rgb),
    ("hsl", "HSL", ColorFormat::Hsl),
    ("oklch", "OKLCH", ColorFormat::Oklch),
];

pub(crate) const TEXT_COMMANDS: [(&str, Option<Transform>, &str, &str); 12] = {
    use Transform::*;
    [
        ("original", None, "原文", "Original"),
        ("json", Some(JsonPretty), "格式化 JSON", "Format JSON"),
        ("trim", Some(Trim), "去首尾空白", "Trim"),
        ("single-line", Some(SingleLine), "单行压缩", "Single line"),
        ("url-encode", Some(UrlEncode), "URL 编码", "URL encode"),
        ("url-decode", Some(UrlDecode), "URL 解码", "URL decode"),
        ("base64-encode", Some(Base64Encode), "Base64 编码", "Base64"),
        (
            "base64-decode",
            Some(Base64Decode),
            "Base64 解码",
            "Decode B64",
        ),
        ("upper", Some(Uppercase), "全大写", "UPPER"),
        ("lower", Some(Lowercase), "全小写", "lower"),
        ("title", Some(TitleCase), "首字母大写", "Title case"),
        ("plain", Some(PlainText), "纯文本", "Plain text"),
    ]
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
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

fn copy_label(keys: crate::commands::Keys<'_>, label: &str, secondary: bool) -> String {
    let enter = Shortcut::new(Key::Enter);
    let (id, default, glyph) = if secondary {
        ("secondary", enter.shift(), "⇧↵")
    } else {
        ("paste", enter, "↵")
    };
    match keys.hint(id, default) {
        Some(crate::commands::Chord(key, None)) if key == default => format!("{label} {glyph}"),
        Some(key) => format!("{label} {key}"),
        None => label.to_owned(),
    }
}

impl HistoryView {
    pub(super) fn select(&mut self, index: usize) {
        self.restore_selection = None;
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
        self.set_preview_visible(true);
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
    pub(super) fn preview_shortcut(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        keys: crate::commands::Keys<'_>,
    ) {
        match keys.command {
            Some("tag-add" | "tag-remove" | "snippet-set") => {
                self.set_preview_visible(true);
                self.preview.drawer = Some(Drawer::Organize);
            }
            Some("copy-ocr") if self.preview.kind == Kind::Image => self.copy_ocr(ui, l),
            Some("ocr-fit" | "ocr-prev" | "ocr-next") if self.preview.kind == Kind::Image => {
                let Some(last) = self.hits[self.selected].ocr_highlights.len().checked_sub(1)
                else {
                    return;
                };
                self.set_preview_visible(true);
                self.preview.drawer = None;
                self.preview.zoom = match self.preview.zoom {
                    _ if keys.on("ocr-fit") => Zoom::Fit,
                    Zoom::Match(i) if keys.on("ocr-next") => Zoom::Match((i + 1).min(last)),
                    Zoom::Match(i) => Zoom::Match(i.saturating_sub(1).min(last)),
                    _ if keys.on("ocr-next") => Zoom::Match(0),
                    _ => Zoom::Match(last),
                };
                self.preview.revision += 1;
            }
            Some(command) => {
                if let Kind::Color(rgb) = self.preview.kind
                    && let Some((_, _, format)) =
                        COLOR_FORMATS.into_iter().find(|(id, ..)| *id == command)
                {
                    let value = if format == ColorFormat::Hex {
                        self.swatch_hex()
                    } else {
                        format.format(rgb)
                    };
                    ui.copy_text(value);
                    self.notify(crate::i18n::color_copied(l).into());
                }
            }
            None => {}
        }
    }

    pub(super) fn inspector(
        &mut self,
        ui: &mut Ui<'_>,
        tag: u32,
        l: Locale,
        keys: crate::commands::Keys<'_>,
    ) -> io::Result<()> {
        ui.column()
            .fill()
            .px(20)
            .gap(0)
            .overflow_hidden()
            .children(|ui| self.inspector_content(ui, tag, l, keys))
    }

    fn inspector_content(
        &mut self,
        ui: &mut Ui<'_>,
        tag: u32,
        l: Locale,
        keys: crate::commands::Keys<'_>,
    ) -> io::Result<()> {
        if self.org.snippets_open() {
            if let Some(s) = self
                .org
                .snippets
                .iter()
                .find(|s| Some(s.event_id) == self.org.selected_snippet)
            {
                ui.scroll().fill().p(14).gap(10).children(|ui| {
                    ui.text(&s.shortcut).font_semibold();
                    text_card(ui, &s.preview);
                });
            }
            return Ok(());
        }
        let Some(event_id) = self.preview.event else {
            return Ok(());
        };
        if self.preview.kind == Kind::Text
            && let Some((_, transform, ..)) = TEXT_COMMANDS.iter().find(|(id, ..)| keys.on(id))
        {
            self.preview.drawer = Some(Drawer::Transform);
            self.apply_transform(ui, event_id, *transform)?;
        }
        self.metadata(ui, l);
        ui.row()
            .w_fill()
            .h(48)
            .gap(6)
            .items_center()
            .children(|ui| self.drawer_buttons(ui, l, event_id, keys))?;
        hairline(ui);
        let mut jump = None;
        let (result, scroll) = ui.key((event_id.0, self.preview.drawer), |ui| {
            ui.scroll()
                .fill()
                .py(12)
                .gap(10)
                .children_with_response(|ui| -> io::Result<()> {
                    if self.preview.drawer == Some(Drawer::Info) {
                        return self.info(ui, event_id, l);
                    }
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
                                    Drawer::Organize => self.organize_item(ui, l, keys),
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
        Ok(())
    }

    fn metadata(&self, ui: &mut Ui<'_>, l: Locale) {
        let hit = &self.hits[self.selected];
        let app = source(hit, l);
        let transformed = self.transformed();
        let text = transformed.unwrap_or(&hit.preview_text);
        let summary = match self.preview.kind {
            Kind::Color(_) => {
                t(l, "色值 · HEX / RGB / OKLCH", "Color · HEX / RGB / OKLCH").to_owned()
            }
            // A bounded preview can end up to three bytes short of its UTF-8 cap.
            // At the boundary show the limit, not an apparent full record size.
            Kind::Text
                if transformed.is_some() && text.len() >= crisp_ipc::MAX_PREVIEW_BYTES - 3 =>
            {
                t(
                    l,
                    "预览最多 16 KiB · 复制完整结果",
                    "Preview up to 16 KiB · Copies full result",
                )
                .into()
            }
            Kind::Text
                if transformed.is_none()
                    && text.chars().count() >= crisp_ipc::HISTORY_PREVIEW_CHARS =>
            {
                t(
                    l,
                    "预览最多 512 个字符 · 复制全文",
                    "Preview up to 512 characters · Copies full text",
                )
                .into()
            }
            Kind::Text => {
                let lines = text.lines().count();
                let unit = t(l, "行", if lines == 1 { "line" } else { "lines" });
                format!(
                    "{} · {lines} {unit} · {} B",
                    origin(l, hit.origin),
                    text.len()
                )
            }
            Kind::Image => format!(
                "{} · {} {}",
                origin(l, hit.origin),
                hit.format_names.len(),
                t(l, "种格式", "formats")
            ),
        };
        let title = entry_title(hit, l);
        ui.column().w_fill().pt(18).gap(6).children(|ui| {
            ui.text(title.chars().take(120).collect::<String>())
                .w_fill()
                .text_size(17)
                .font_medium()
                .truncate();
            ui.text(format!(
                "{} · {summary}",
                app.chars().take(18).collect::<String>()
            ))
            .text_size(12)
            .muted()
            .truncate()
            .w_fill();
        });
    }

    fn drawer_buttons(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        event: EventId,
        keys: crate::commands::Keys<'_>,
    ) -> io::Result<()> {
        let mut clicked = match keys.command {
            Some("transform") if self.preview.kind == Kind::Text => Some(Drawer::Transform),
            Some("tags") => Some(Drawer::Organize),
            Some("info") => Some(Drawer::Info),
            _ => None,
        };
        let mut info = self.preview.drawer == Some(Drawer::Info);
        let tabs = crate::theme::segment_style(ui, crate::palette(ui).card_bg);
        ui.row()
            .w(if l == Locale::ZhCn { 102 } else { 124 })
            .children(|ui| {
                ui.with_theme(tabs, |ui| {
                    ui.segmented(&mut info)
                        .outlined_track(2., crate::theme::slide())
                        .w_fill()
                        .small()
                        .aria_label(t(l, "记录详情", "Entry details"))
                        .children(|g| {
                            g.item(false, t(l, "内容", "Content"));
                            g.item(true, t(l, "详情", "Info"));
                        })
                })
            });
        if info != (self.preview.drawer == Some(Drawer::Info)) {
            clicked = Some(Drawer::Info);
        }
        ui.spacer();
        let active = self.preview.transform.is_some();
        let label = match self.preview.kind {
            Kind::Text if active => t(l, "复制处理结果并关闭", "Copy result & close"),
            _ => t(l, "复制并关闭", "Copy & close"),
        };
        let primary = copy_label(keys, label, false);
        if ui
            .button(t(l, "复制并关闭", "Copy & close"))
            .aria_label(&primary)
            .w(92)
            .small()
            .primary()
            .disabled(
                self.action.is_some()
                    || self.org.popping()
                    || (active && self.transformed().is_none()),
            )
            .clicked()
        {
            self.activate(ui, false, l)?;
        }
        if icon_button(
            ui,
            IconName::Tag,
            t(l, "归档与标签", "Tag & Folder"),
            self.preview.drawer == Some(Drawer::Organize),
            false,
        ) {
            clicked = Some(Drawer::Organize);
        }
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
        let mut choice = None;
        ui.flow().w_fill().gap(4).children(|ui| {
            for (_, transform, zh, en) in TEXT_COMMANDS {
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
            self.apply_transform(ui, event_id, choice)?;
        }
        Ok(())
    }

    fn apply_transform(
        &mut self,
        ui: &mut Ui<'_>,
        event_id: EventId,
        choice: Option<Transform>,
    ) -> io::Result<()> {
        self.org.clear_transform();
        self.preview.transform = choice;
        ui.clear_focus();
        if let Some(transform) = choice {
            self.organize(Request::ApplyTransform {
                event_id,
                transform,
            })?;
        }
        Ok(())
    }

    fn image(&mut self, ui: &mut Ui<'_>, tag: u32, l: Locale) -> Option<Zoom> {
        let hit = &self.hits[self.selected];
        let mut jump = None;
        ui.column()
            .w_fill()
            .rounded(6)
            .when(self.preview.image.is_none(), |s| s.bg_muted().p(12))
            .items_center()
            .children(|ui| {
                if let Some(image) = &self.preview.image {
                    // Leave room for the OCR copy row and the first two matches below the image.
                    let reserved = if hit.ocr_highlights.is_empty() {
                        282.
                    } else {
                        418.
                    };
                    let height = (ui.window_size().1 - reserved).clamp(94., 360.);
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
                        .icon(IconName::Copy)
                        .icon_only()
                        .tooltip(t(l, "复制 OCR", "Copy OCR"))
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

    fn swatch_hex(&self) -> String {
        // Preserve an explicitly supplied alpha component on HEX copies.
        parse_color_swatch(&self.hits[self.selected].preview_text)
            .unwrap()
            .3
    }

    fn colors(&mut self, ui: &mut Ui<'_>, rgb: [u8; 3], l: Locale) {
        let [r, g, b] = rgb;
        let color = Color::hex(u32::from_be_bytes([0, r, g, b]));
        let light = u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114 > 145000;
        let hex = self.swatch_hex();
        let height = (ui.window_size().1 - 426.).clamp(54., 112.);
        ui.column()
            .w_fill()
            .h(height)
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
            for (_, name, fmt) in COLOR_FORMATS {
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
                    .rounded(9)
                    .hover(|s| s.border(1, p.accent))
                    .children_with_response(|ui| {
                        ui.text(name).text_size(11).muted();
                        ui.text(&value).mono().text_size(12).w_fill();
                    });
                if tile.clicked() {
                    ui.copy_text(value);
                    self.notify(crate::i18n::color_copied(l).into());
                }
            }
        });
    }

    pub(super) fn preview_actions(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        keys: crate::commands::Keys<'_>,
    ) -> io::Result<()> {
        if self.org.snippets_open() {
            let primary = copy_label(keys, t(l, "复制并关闭", "Copy & close"), false);
            if let Some(event_id) = self.org.selected_snippet
                && self.org.snippets.iter().any(|s| s.event_id == event_id)
                && ui
                    .button(&primary)
                    .icon(IconName::ClipboardCheck)
                    .icon_only()
                    .tooltip(&primary)
                    .primary()
                    .small()
                    .clicked()
            {
                self.act(Action::Paste {
                    event_id,
                    plain_text: false,
                })?;
            }
            return Ok(());
        }
        let Some(hit) = self.selected() else {
            return Ok(());
        };
        let event_id = hit.event_id;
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
        let line = crate::palette(ui).hairline;
        ui.column().w(1).h(15).bg(line).children(|_| {});
        let secondary = match kind {
            Kind::Image if ocr => Some(t(l, "复制文字", "Copy text")),
            Kind::Image => None,
            Kind::Color(_) => Some(t(l, "复制 RGB", "Copy RGB")),
            Kind::Text => Some(t(l, "纯文本", "Plain text")),
        };
        if kind == Kind::Text
            && icon_button(
                ui,
                IconName::Format,
                t(l, "文本处理", "Transform"),
                self.preview.drawer == Some(Drawer::Transform) || self.preview.transform.is_some(),
                false,
            )
        {
            ui.clear_focus();
            self.preview.drawer =
                (self.preview.drawer != Some(Drawer::Transform)).then_some(Drawer::Transform);
        }
        if let Some(label) = secondary
            && icon_button(
                ui,
                IconName::Type,
                &copy_label(keys, label, true),
                false,
                false,
            )
        {
            self.activate(ui, true, l)?;
        }
        let active = self.preview.transform.is_some();
        let label = if active {
            t(l, "复制处理结果", "Copy result")
        } else {
            t(l, "复制", "Copy")
        };
        if icon_button(
            ui,
            IconName::Copy,
            label,
            false,
            active && self.transformed().is_none(),
        ) {
            self.copy_selected(event_id, false)?;
        }
        if let Some(action) = action {
            self.act(action)?;
        }
        Ok(())
    }

    pub(super) fn copy_selected(&mut self, event_id: EventId, close: bool) -> io::Result<()> {
        if self.action.is_some() || self.org.popping() || self.pending_delete.is_some() {
            return Ok(());
        }
        let action = if let Some(transform) = self.preview.transform {
            // Only the agent has the full text. Wait until the current reply has
            // arrived, then publish by event and transform, never by preview.
            if self.preview.event != Some(event_id) || self.transformed().is_none() {
                return Ok(());
            }
            Action::CopyTransformed {
                event_id,
                transform,
            }
        } else {
            Action::Copy { event_id }
        };
        self.send_action(action, AfterAction::Copy { close })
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
            (Kind::Text, false) if self.preview.transform.is_some() => {
                self.copy_selected(self.hits[self.selected].event_id, true)?;
            }
            _ => self.paste(secondary)?,
        }
        Ok(())
    }
}

fn text_card(ui: &mut Ui<'_>, text: &str) {
    ui.text(text).text_size(13).w_fill().selectable();
}
