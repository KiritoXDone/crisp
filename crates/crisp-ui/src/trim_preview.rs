//! The agent owns the recording and encoders. The UI retains one fitted
//! frame, the timestamp index, and the most recent desired seek position.
mod pixels;
mod timeline;

use crate::{
    editor::record_formats,
    i18n::{Locale, t},
    icon_button, locale,
    overlay::Overlay,
    theme,
};
use cpui::{Frame, IconName, Key, Options, Rect, Sizing, Ui};
use crisp_ipc::{
    CaptureCommitAction as Action, LeaseKey, Message, RecordFormat, RecordPreviewDto,
    RecordPreviewExportDto,
};
use std::time::Duration;

pub struct TrimPreview {
    meta: RecordPreviewDto,
    has_audio: bool,
    format: RecordFormat,
    formats: Vec<(RecordFormat, &'static str)>,
    start: u64,
    end: u64,
    index: u32,
    playing: Option<(Duration, u64)>,
    drag: Option<timeline::Drag>,
    pending: Option<u32>,
    image: pixels::Image,
    displayed: Option<u32>,
    viewport: (u32, u32),
    pub(crate) exporting: bool,
    pub(crate) discarded: bool,
    confirming_discard: bool,
    pub(crate) reopened: bool,
    error: Option<String>,
}

fn clock(ms: u64) -> String {
    format!(
        "{:02}:{:02}.{:01}",
        ms / 60000,
        (ms / 1000) % 60,
        (ms / 100) % 10
    )
}

impl TrimPreview {
    /// The IPC decoder has validated the non-empty, sorted frame index.
    pub fn new(meta: RecordPreviewDto) -> Self {
        Self::from_recording(meta, false)
    }

    pub(crate) fn from_recording(meta: RecordPreviewDto, has_audio: bool) -> Self {
        let mut formats = record_formats(crisp_core::SizeU32 {
            width: meta.width,
            height: meta.height,
        });
        if has_audio {
            formats.retain(|(format, _)| format.is_mp4());
        }
        Self {
            format: meta.format,
            formats,
            has_audio,
            start: 0,
            end: meta.duration_ms,
            meta,
            index: 0,
            playing: None,
            drag: None,
            pending: None,
            image: pixels::Image::default(),
            displayed: None,
            viewport: (812, 420),
            exporting: false,
            discarded: false,
            confirming_discard: false,
            reopened: false,
            error: None,
        }
    }

    pub fn options() -> Options {
        Options::new("Crisp recording")
            .size(840, 620)
            .min_size(620, 420)
            .decorations(!crate::CLIENT_CAPTIONS)
            .integrated_title_bar(true)
            .centered()
    }

    pub fn trim(&self) -> (u64, u64) {
        (self.start, self.end)
    }
    pub fn index(&self) -> u32 {
        self.index
    }
    pub fn playing(&self) -> bool {
        self.playing.is_some()
    }
    pub fn seeking(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn request_discard(&mut self) {
        if !self.exporting && !self.discarded {
            self.playing = None;
            self.drag = None;
            self.confirming_discard = true;
        }
    }

    fn time(&self) -> u64 {
        self.meta.timestamps_ms[self.index as usize]
    }
    fn frame_at(&self, time: u64) -> u32 {
        self.meta
            .timestamps_ms
            .partition_point(|&ms| ms <= time)
            .saturating_sub(1) as u32
    }
    fn limits(&self) -> (u32, u32) {
        let first = self
            .meta
            .timestamps_ms
            .partition_point(|&ms| ms < self.start) as u32;
        let last = if self.end == self.meta.duration_ms {
            self.meta.total_frames - 1
        } else {
            self.frame_at(self.end - 1)
        };
        (first.min(last), last)
    }

    pub fn seek(&mut self, index: u32) {
        self.playing = None;
        self.error = None;
        let (first, last) = self.limits();
        self.index = index.clamp(first, last);
    }

    pub fn next_seek(&mut self) -> Option<Message> {
        if self.seeking()
            || self.exporting
            || self.discarded
            || self.error.is_some()
            || self.displayed == Some(self.index)
        {
            return None;
        }
        self.pending = Some(self.index);
        Some(Message::RecordPreviewSeek(self.index))
    }

    /// Consume the immutable mapping and return its key for immediate
    /// release, including dropped, malformed and superseded replies.
    pub fn accept_frame(&mut self, frame: Overlay) -> LeaseKey {
        let desc = frame.desc();
        if let Some(index) = self.pending.take()
            && !self.discarded
            && !self.exporting
        {
            if (desc.width, desc.height) != (self.meta.width, self.meta.height) {
                self.fail("Invalid preview dimensions".into());
            } else if let Err(e) = self.image.update(&frame, self.viewport) {
                self.fail(e.to_string());
            } else {
                self.displayed = Some(index);
            }
        }
        desc.key()
    }

    pub(crate) fn fail(&mut self, error: String) {
        self.error = Some(error);
        self.pending = None;
        self.exporting = false;
        self.playing = None;
    }

    fn toggle_play(&mut self, now: Duration) {
        if self.playing.take().is_none() {
            let (first, last) = self.limits();
            if self.index == last {
                self.index = first;
            }
            self.error = None;
            self.playing = Some((now, self.time()));
        }
    }

    /// Use a fixed clock origin so a slow frame never stretches the movie.
    /// Equal timestamps still remain independently reachable with the arrows.
    fn advance(&mut self, now: Duration) -> Option<Duration> {
        let (at, offset) = self.playing?;
        let elapsed = now.saturating_sub(at);
        let ms = offset.saturating_add(elapsed.as_millis() as u64);
        let (first, last) = self.limits();
        if ms >= self.end {
            self.index = last;
            self.playing = None;
            return None;
        }
        self.index = self.frame_at(ms).clamp(first, last);
        let next = if self.index == last {
            self.end
        } else {
            self.meta.timestamps_ms[self.index as usize + 1]
        };
        Some(Duration::from_millis(next.saturating_sub(offset)).saturating_sub(elapsed))
    }

    fn export(&mut self, action: Action) -> Message {
        self.playing = None;
        self.exporting = true;
        self.error = None;
        Message::RecordPreviewExport(RecordPreviewExportDto {
            trim_start_ms: self.start,
            trim_end_ms: self.end,
            format: self.format,
            action,
            // The agent resolves a private destination with the chosen extension.
            output_path: None,
        })
    }

    fn transport(&mut self, ui: &mut Ui<'_>, l: Locale, keys: crate::commands::Keys<'_>) {
        let now = ui.elapsed();
        let active = !self.exporting && !self.confirming_discard;
        let space = active && keys.hit("play", ui.take_key(Key::Space));
        let left = active && keys.hit("prev", ui.key_pressed(Key::Left));
        let right = active && keys.hit("next", ui.key_pressed(Key::Right));
        ui.row().w_fill().gap(6).items_center().children(|ui| {
            if icon_button(
                ui,
                IconName::SkipBack,
                t(l, "上一帧", "Previous frame"),
                false,
                false,
            ) || left
            {
                self.seek(self.index.saturating_sub(1));
            }
            let (icon, label) = if self.playing() {
                (IconName::Pause, t(l, "暂停", "Pause"))
            } else {
                (IconName::Play, t(l, "播放", "Play"))
            };
            if ui
                .button(label)
                .icon(icon)
                .icon_only()
                .small()
                .primary()
                .tooltip(label)
                .clicked()
                || space
            {
                self.toggle_play(now);
            }
            if icon_button(
                ui,
                IconName::SkipForward,
                t(l, "下一帧", "Next frame"),
                false,
                false,
            ) || right
            {
                self.seek(self.index + 1);
            }
            if let Some(delay) = self.advance(now) {
                ui.request_repaint_after(delay);
            }
            ui.text(clock(self.time())).font_semibold();
            for (which, id, icon, label) in [
                (
                    timeline::Drag::Start,
                    "start",
                    IconName::CollapseLeft,
                    t(l, "设为起点", "Set start"),
                ),
                (
                    timeline::Drag::End,
                    "end",
                    IconName::CollapseRight,
                    t(l, "设为终点", "Set end"),
                ),
            ] {
                if icon_button(ui, icon, label, false, self.exporting)
                    || (!self.exporting && keys.on(id))
                {
                    self.trim_to(which, self.time());
                }
            }
            ui.spacer();
            ui.text(format!(
                "{} – {} · {:.1}s",
                clock(self.start),
                clock(self.end),
                (self.end - self.start) as f64 / 1000.
            ))
            .text_sm()
            .muted();
        });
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
        if self.discarded {
            return None;
        }
        let keys = if self.confirming_discard {
            Default::default()
        } else {
            keys
        };
        let l = locale(ui);
        let palette = crate::palette(ui);
        let mut command = None;
        ui.column()
            .fill()
            .gap(0)
            .bg(palette.frame_bg)
            .children(|ui| {
                theme::window_header(
                    ui,
                    IconName::Video,
                    t(l, "录屏预览", "Recording preview"),
                    "",
                    |ui| {
                        if self.has_audio {
                            ui.badge(t(l, "含系统音频", "System audio"));
                        }
                        ui.badge(format!(
                            "{} × {} · {} FPS",
                            self.meta.width, self.meta.height, self.meta.fps
                        ));
                    },
                );
                ui.column()
                    .fill()
                    .mx(6)
                    .mb(6)
                    .rounded(10)
                    .bg(palette.card_bg)
                    .p(10)
                    .gap(8)
                    .children(|ui| {
                        let area = ui
                            .custom_area(tag, Sizing::FILL, Sizing::FILL)
                            .opaque()
                            .revision(self.image.revision)
                            .response()
                            .rect();
                        let scale = ui.scale_factor();
                        let size = (
                            (area.w * scale).round() as u32,
                            (area.h * scale).round() as u32,
                        );
                        if size.0 > 0 && size.1 > 0 && size != self.viewport {
                            self.viewport = size;
                            self.displayed = None;
                        }
                        ui.column()
                            .w_fill()
                            .gap(3)
                            .disabled(self.exporting)
                            .children(|ui| {
                                self.transport(ui, l, keys);
                                self.timeline(ui, l);
                            });
                        if let Some(error) = &self.error {
                            let danger = ui.theme().danger;
                            ui.text(error).text_color(danger).w_fill().text_sm();
                        }
                        ui.row().w_fill().items_center().gap(8).children(|ui| {
                            if !self.formats.is_empty() {
                                ui.select(&mut self.format, &self.formats)
                                    .small()
                                    .disabled(self.exporting)
                                    .aria_label(t(l, "格式", "Format"));
                            }
                            let can_export =
                                self.formats.iter().any(|(value, _)| *value == self.format);
                            if self.formats.is_empty() {
                                ui.text(t(l, "MP4 编码器不可用", "MP4 encoder unavailable"))
                                    .text_sm();
                            } else if !can_export {
                                ui.text(t(l, "请选择可用格式", "Choose an available format"))
                                    .text_sm();
                            } else if self.exporting {
                                ui.spinner();
                                ui.text(t(l, "正在导出…", "Exporting…"));
                            } else if self.image.revision == 0 && self.error.is_none() {
                                ui.spinner();
                            }
                            ui.spacer();
                            if ui
                                .button(t(l, "丢弃", "Discard"))
                                .icon(IconName::Trash)
                                .icon_only()
                                .tooltip(t(l, "丢弃", "Discard"))
                                .small()
                                .ghost()
                                .disabled(self.exporting)
                                .clicked()
                                || (!self.exporting && keys.on("discard"))
                            {
                                self.request_discard();
                            }
                            for (id, (label, icon, action)) in
                                ["path", "pin", "save"].into_iter().zip([
                                    (
                                        t(l, "复制路径", "Copy Path"),
                                        IconName::Link,
                                        Action::CopyPath,
                                    ),
                                    (t(l, "置顶", "Pin"), IconName::Pin, Action::Pin),
                                    (t(l, "保存", "Save"), IconName::Save, Action::SavePng(None)),
                                ])
                            {
                                if ui
                                    .button(label)
                                    .icon(icon)
                                    .icon_only()
                                    .tooltip(label)
                                    .ghost()
                                    .small()
                                    .when(matches!(action, Action::SavePng(_)), |b| b.primary())
                                    .disabled(
                                        !can_export || self.exporting || self.confirming_discard,
                                    )
                                    .clicked()
                                    || (can_export
                                        && !self.exporting
                                        && !self.confirming_discard
                                        && keys.on(id))
                                {
                                    command = Some(self.export(action));
                                }
                            }
                        });
                    });
            });
        if self.confirming_discard {
            // AppKit also sends close requests to inactive windows. Give the
            // confirmation keyboard focus once so Escape can cancel the close.
            #[cfg(target_os = "macos")]
            if !ui.window_focused() && !ui.is_dialog_open("discard-recording") {
                ui.focus_window();
            }
            ui.open_dialog("discard-recording");
            if ui
                .alert_dialog(
                    "discard-recording",
                    t(l, "放弃这次录制？", "Discard this recording?"),
                )
                .description(t(
                    l,
                    "未导出的录制将无法恢复。",
                    "This unexported recording cannot be recovered.",
                ))
                .confirm(t(l, "确认放弃", "Confirm discard"))
                .danger()
                .confirmed()
            {
                self.discarded = true;
                ui.close_window();
                return Some(Message::RecordPreviewDiscard);
            }
            if ui.dialog_dismissed("discard-recording") {
                self.confirming_discard = false;
            }
        }
        command.or_else(|| self.next_seek())
    }

    pub fn draw(&self, frame: &mut Frame<'_>, rect: Rect) {
        frame.rect(rect, cpui::Color::hex(0x14171b));
        self.image.draw(frame, rect);
    }
}
