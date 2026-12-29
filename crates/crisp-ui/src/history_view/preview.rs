use super::*;
use cpui::{Bitmap, Color, Frame as Paint, Rect, Sizing};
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

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Tab {
    #[default]
    Preview,
    Info,
    Organize,
}

#[derive(Default)]
pub(super) struct Preview {
    tab: Tab,
    inspected: Option<EventId>,
    pub(super) image: Option<Bitmap>,
    pub(super) focus: Option<usize>,
    pub(super) revision: u64,
}

impl HistoryView {
    pub(super) fn select(&mut self, index: usize) {
        self.selected = index;
        self.org.clear_details();
        self.preview.inspected = None;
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
        let mut rect = Rect::new(
            area.x + (area.w - width) * 0.5,
            area.y + (area.h - height) * 0.5,
            width,
            height,
        );
        if let Some(span) = self.preview.focus.and_then(|i| hit.ocr_highlights.get(i)) {
            // Center the chosen match and retain a margin of neighboring text.
            // Clamp to image edges to avoid panning a small image off screen.
            let focus = crate::pin::highlight(rect, span);
            let zoom = (area.w / focus.w * 0.75)
                .min(area.h / focus.h * 0.5)
                .clamp(1., 6.);
            let axis = |origin: f32, extent: f32, start: f32, length: f32, center: f32| {
                if length <= extent {
                    origin + (extent - length) * 0.5
                } else {
                    (origin + extent * 0.5 - (center - start) * zoom)
                        .clamp(origin + extent - length, origin)
                }
            };
            rect = Rect::new(
                axis(
                    area.x,
                    area.w,
                    rect.x,
                    width * zoom,
                    focus.x + 0.5 * focus.w,
                ),
                axis(
                    area.y,
                    area.h,
                    rect.y,
                    height * zoom,
                    focus.y + 0.5 * focus.h,
                ),
                width * zoom,
                height * zoom,
            );
        }
        frame.pixels_scaled(rect, w, h, image.rgba(), area);
        for (i, b) in hit.ocr_highlights.iter().enumerate() {
            let focus = self.preview.focus == Some(i);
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
    pub(super) fn inspector(&mut self, ui: &mut Ui<'_>, tag: u32, l: Locale) -> io::Result<()> {
        ui.column().fill().bg_surface().gap(0).children(|ui| {
            ui.row().w_fill().px(8).py(6).children(|ui| {
                ui.tabs(
                    &mut self.preview.tab,
                    &[
                        (Tab::Preview, t(l, "预览", "Preview")),
                        (Tab::Info, t(l, "格式与信息", "Formats & Info")),
                        (Tab::Organize, t(l, "整理", "Organize")),
                    ],
                )
                .line();
            });
            let event = self.selected().map(|hit| hit.event_id);
            if self.preview.tab == Tab::Info
                && let Some(event_id) = event
                && self.preview.inspected != event
            {
                self.organize(Request::GetFormats(event_id))?;
                self.organize(Request::GetTimeline(event_id))?;
                self.preview.inspected = event;
            }
            let mut jump = None;
            let (result, scroll) = ui.key(self.preview.tab as u8, |ui| {
                ui.scroll()
                    .fill()
                    .p(14)
                    .gap(10)
                    .children_with_response(|ui| match (self.preview.tab, event) {
                        (Tab::Organize, _) => self.organize_item(ui, l),
                        (Tab::Info, Some(id)) => self.info(ui, id, l),
                        (Tab::Preview, Some(id)) => {
                            self.quick_actions(ui, id, l)?;
                            jump = self.content(ui, tag, l);
                            Ok(())
                        }
                        (_, None) => Ok(()),
                    })
            });
            if let Some(focus) = jump {
                self.preview.focus = focus;
                self.preview.revision += 1;
                ui.set_scroll_offset(&scroll, 0);
                ui.request_repaint();
            }
            result
        })
    }

    fn quick_actions(&mut self, ui: &mut Ui<'_>, event_id: EventId, l: Locale) -> io::Result<()> {
        let pinned = self.selected().is_some_and(|h| h.pinned);
        ui.flow()
            .w_fill()
            .items_center()
            .gap(4)
            .disabled(self.action.is_some() || self.org.popping())
            .children(|ui| {
                if ui
                    .button(t(l, "粘贴", "Paste"))
                    .small()
                    .icon(IconName::Copy)
                    .primary()
                    .tooltip("Enter")
                    .clicked()
                {
                    self.paste(false)?;
                }
                if ui
                    .button(t(l, "纯文本", "Plain text"))
                    .small()
                    .tooltip("Shift+Enter")
                    .clicked()
                {
                    self.paste(true)?;
                }
                if icon_button(
                    ui,
                    IconName::Terminal,
                    t(l, "复制路径", "Copy path"),
                    false,
                    false,
                ) {
                    self.act(Action::CopyPath { event_id })?;
                }
                let pin = if pinned {
                    t(l, "取消置顶", "Unpin")
                } else {
                    t(l, "置顶", "Pin")
                };
                if icon_button(ui, IconName::Pin, pin, pinned, false) {
                    self.act(Action::TogglePin { event_id })?;
                }
                if icon_button(ui, IconName::Layers, t(l, "暂存", "Stage"), false, false) {
                    self.open_view = Some((Self::next_id(), crate::shelf::Shelf::add(event_id)));
                }
                let delete = t(l, "删除", "Delete");
                if ui
                    .button(delete)
                    .icon(IconName::Trash)
                    .icon_only()
                    .tooltip(delete)
                    .small()
                    .danger()
                    .clicked()
                {
                    self.act(Action::Delete { event_id })?;
                }
                Ok(())
            })
    }

    fn content(&self, ui: &mut Ui<'_>, tag: u32, l: Locale) -> Option<Option<usize>> {
        let hit = self.selected()?;
        let mut jump = None;
        if self.preview.image.is_some() {
            ui.custom_area(tag, Sizing::FILL, 180)
                .revision(self.preview.revision);
            if self.preview.focus.is_some()
                && ui
                    .button(t(l, "显示全部匹配项", "Show all matches"))
                    .small()
                    .clicked()
            {
                jump = Some(None);
            }
        } else if hit.has_image {
            ui.text(t(l, "无法预览图像", "Preview unavailable"))
                .muted()
                .text_sm();
        }
        if let Some((r, g, b, hex)) = parse_color_swatch(&hit.preview_text) {
            ui.column()
                .w_fill()
                .h(104)
                .bg(Color::hex(u32::from_be_bytes([0, r, g, b])))
                .bordered()
                .rounded_lg()
                .children(|_| {});
            ui.text(hex).font_semibold().selectable();
        }
        ui.text(&hit.preview_text).w_fill().selectable();
        if !hit.ocr_highlights.is_empty() {
            ui.text(t(l, "识别文字匹配项", "OCR matches"))
                .font_semibold();
            for (i, span) in hit.ocr_highlights.iter().enumerate() {
                if ui
                    .button(&span.text)
                    .small()
                    .w_fill()
                    .when(self.preview.focus == Some(i), |b| b.primary())
                    .clicked()
                {
                    jump = Some(Some(i));
                }
            }
        }
        jump
    }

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
        ui.separator();
        ui.text(t(l, "粘贴转换", "Paste transforms"))
            .font_semibold();
        let mut request = None;
        ui.flow().w_fill().gap(4).children(|ui| {
            for ((transform, en), zh) in TRANSFORMS.into_iter().zip([
                "去除首尾空白",
                "纯文本",
                "格式化 JSON",
                "压缩 JSON",
                "URL 编码",
                "URL 解码",
                "Base64 编码",
                "Base64 解码",
                "大写",
                "小写",
                "首字母大写",
            ]) {
                if ui.button(t(l, zh, en)).small().clicked() {
                    request = Some(Request::ApplyTransform {
                        event_id,
                        transform,
                    });
                }
            }
        });
        if let Some((_, text)) = &self.org.transformed {
            ui.text(text).w_fill().selectable();
            if ui
                .button(t(l, "复制预览", "Copy preview"))
                .small()
                .icon(IconName::Copy)
                .clicked()
            {
                ui.copy_text(text);
            }
        }
        if let Some(request) = request {
            self.organize(request)?;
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
