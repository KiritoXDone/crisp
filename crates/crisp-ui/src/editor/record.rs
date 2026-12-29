use super::*;
use crate::i18n::t;
use cpui::{IconName, Place, Ui};
use crisp_ipc::{RecordFormat, RecordStartOptionsDto};

pub(crate) const FORMATS: [(RecordFormat, &str); 5] = [
    (RecordFormat::Gif, "GIF"),
    (RecordFormat::Webp, "WebP"),
    (RecordFormat::Apng, "APNG"),
    (RecordFormat::Mp4H264, "H.264 MP4"),
    (RecordFormat::Mp4Hevc, "HEVC MP4"),
];

impl EditorOverlay {
    pub(super) fn start_live(&mut self, intent: CaptureIntent) {
        let Some(region) = self.selection() else {
            return;
        };
        if self.image_editor {
            self.notice = t(
                self.locale,
                "请在实时屏幕上框选区域",
                "Select a region on the live screen",
            )
            .into();
            return;
        }
        if intent == CaptureIntent::ScrollSelect {
            self.outcome = Some(EditorOutcome::StartScroll(region));
            return;
        }
        self.set_tool(Tool::Select);
        self.notice.clear();
        self.record = Some(RecordStartOptionsDto {
            region,
            fps: 30,
            format: RecordFormat::Gif,
            output_path: None,
            countdown_secs: 3,
            preview_before_save: true,
            capture_audio: false,
        });
    }

    pub(super) fn launch_bar(&mut self, ui: &mut Ui<'_>) {
        let Some(options) = &self.record else {
            return;
        };
        let crop = self.rect(options.region);
        let options = self.record.as_mut().unwrap();
        let l = self.locale;
        let screen = self.viewport;
        let w = screen.w.min(496.);
        let h = if w < 460. { 88. } else { 48. };
        let scale = ui.scale_factor();
        let x = ((crop.x + crop.w * 0.5) / scale - w * 0.5).clamp(0., screen.w - w);
        let y = if crop.bottom() / scale + h + 12. <= screen.h {
            crop.bottom() / scale + 12.
        } else if crop.y / scale >= h + 12. {
            crop.y / scale - h - 12.
        } else {
            (screen.h - h - 12.).max(0.)
        };
        let palette = crate::palette(ui);
        let mut cancel = false;
        let mut start = false;
        ui.overlay(Place::At(x, y))
            .w(w)
            .p(6)
            .bg(palette.capsule_bg)
            .border(1, palette.capsule_border)
            .rounded(palette.capsule_radius)
            .children(|ui| {
                ui.flow().w_fill().gap(6).items_center().children(|ui| {
                    ui.select(&mut options.format, &FORMATS)
                        .small()
                        .aria_label(t(l, "格式", "Format"));
                    ui.select(
                        &mut options.fps,
                        &[
                            (15, "15 FPS"),
                            (24, "24 FPS"),
                            (30, "30 FPS"),
                            (60, "60 FPS"),
                        ],
                    )
                    .small()
                    .aria_label(t(l, "帧率", "Frame rate"));
                    ui.select(&mut options.countdown_secs, &[(0, "0s"), (3, "3s")])
                        .small()
                        .aria_label(t(l, "倒计时", "Countdown"));
                    let audio = matches!(
                        options.format,
                        RecordFormat::Mp4H264 | RecordFormat::Mp4Hevc
                    );
                    options.capture_audio &= audio;
                    if crate::icon_button(
                        ui,
                        if options.capture_audio {
                            IconName::Mic
                        } else {
                            IconName::MicOff
                        },
                        t(
                            l,
                            "录制音频（仅支持兼容的 MP4 编码器）",
                            "Audio (supported MP4 encoders only)",
                        ),
                        options.capture_audio,
                        !audio,
                    ) {
                        options.capture_audio = !options.capture_audio;
                    }
                    start = ui
                        .button(t(l, "开始录制", "Start"))
                        .small()
                        .primary()
                        .icon(IconName::Video)
                        .clicked();
                    cancel = crate::icon_button(
                        ui,
                        IconName::Close,
                        t(l, "取消", "Cancel"),
                        false,
                        false,
                    );
                });
            });
        if start {
            self.outcome = self.record.take().map(EditorOutcome::StartRecord);
        } else if cancel {
            self.record = None;
            self.set_capture_intent(CaptureIntent::Standard);
        }
    }
}
