use super::*;
use crate::i18n::t;
use cpui::{IconName, Place, Ui};
use crisp_ipc::{RecordFormat, RecordStartOptionsDto};

type Mp4Probe = fn(RecordFormat, SizeU32) -> bool;
static MP4_PROBE: std::sync::OnceLock<Mp4Probe> = std::sync::OnceLock::new();
static AUDIO_PROBE: std::sync::OnceLock<fn() -> bool> = std::sync::OnceLock::new();

/// Installed only in the disposable UI process. Query the same encoder
/// as the worker, without linking a media backend into the UI crate.
#[cfg(any(
    feature = "hardware-mp4",
    all(target_os = "linux", feature = "linux-ffmpeg")
))]
pub fn install_mp4_probe(probe: Mp4Probe) {
    MP4_PROBE.get_or_init(|| probe);
}

/// Check both the output capture device and encoder without starting a recording.
#[cfg(any(
    feature = "hardware-mp4",
    all(target_os = "linux", feature = "linux-ffmpeg")
))]
pub fn install_audio_probe(probe: fn() -> bool) {
    AUDIO_PROBE.get_or_init(|| probe);
}

type Formats = Vec<(RecordFormat, &'static str)>;

fn formats_for(size: SizeU32, probe: Option<Mp4Probe>) -> Formats {
    let mut formats = vec![
        (RecordFormat::Gif, "GIF"),
        (RecordFormat::Webp, "WebP"),
        (RecordFormat::Apng, "APNG"),
    ];
    if let Some(supported) = probe {
        for option in [
            (RecordFormat::Mp4H264, "H.264 MP4"),
            (RecordFormat::Mp4Hevc, "HEVC MP4"),
        ] {
            if supported(option.0, size) {
                formats.push(option);
            }
        }
    }
    formats
}

pub(crate) fn record_formats(size: SizeU32) -> Formats {
    formats_for(size, MP4_PROBE.get().copied())
}

fn system_audio_supported() -> bool {
    AUDIO_PROBE.get().is_some_and(|probe| probe())
}

pub(super) enum Launch {
    Scroll {
        region: RectI32,
        automatic: bool,
    },
    Record {
        options: RecordStartOptionsDto,
        formats: Formats,
        audio_available: bool,
    },
}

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
        self.set_tool(Tool::Select);
        self.notice.clear();
        self.live = Some(if intent == CaptureIntent::ScrollSelect {
            Launch::Scroll {
                region,
                // A zero delta only checks access, without requesting it or
                // injecting input. The worker handles revocation after launch.
                automatic: crisp_platform::scroll_wheel(region.origin, 0).is_ok(),
            }
        } else {
            if !cfg!(feature = "media") {
                self.notice = t(
                    self.locale,
                    "当前版本不支持录屏",
                    "Recording unavailable in this build",
                )
                .into();
                return;
            }
            let formats = record_formats(region.size);
            Launch::Record {
                audio_available: formats.iter().any(|(f, _)| f.is_mp4())
                    && system_audio_supported(),
                formats,
                options: RecordStartOptionsDto {
                    region,
                    fps: 30,
                    format: RecordFormat::Gif,
                    output_path: None,
                    countdown_secs: 3,
                    preview_before_save: true,
                    capture_audio: false,
                },
            }
        });
    }

    pub(super) fn launch_bar(&mut self, ui: &mut Ui<'_>) {
        let Some(mut launch) = self.live.take() else {
            return;
        };
        let (region, width) = match &launch {
            Launch::Scroll { region, .. } => (*region, 318.),
            Launch::Record {
                options,
                audio_available,
                ..
            } => (options.region, if *audio_available { 504. } else { 466. }),
        };
        let crop = self.rect(region);
        let l = self.locale;
        let screen = self.viewport;
        let w = screen.w.min(width);
        let h = if w < width { 88. } else { 48. };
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
        use super::capsule::Trigger;
        let manual = self.toolbar.pressed == Some(Trigger::Manual);
        let automatic_request = self.toolbar.pressed == Some(Trigger::Auto);
        let start = self.toolbar.pressed == Some(Trigger::Record);
        let toggle_audio = self.toolbar.pressed == Some(Trigger::Audio);
        let mut cancel = false;
        let mut outcome = None;
        ui.overlay(Place::At(x, y))
            .w(w)
            .p(6)
            .bg(palette.capsule_bg)
            .border(1, palette.capsule_border)
            .rounded(palette.capsule_radius)
            .children(|ui| {
                ui.flow().w_fill().gap(6).items_center().children(|ui| {
                    outcome = match &mut launch {
                        Launch::Scroll { automatic, .. } => {
                            scroll_controls(ui, l, *automatic, manual, automatic_request).map(
                                |auto_scroll| EditorOutcome::StartScroll {
                                    region,
                                    auto_scroll,
                                },
                            )
                        }
                        Launch::Record {
                            options,
                            formats,
                            audio_available,
                        } => record_controls(
                            ui,
                            l,
                            options,
                            formats,
                            &mut self.notice,
                            start,
                            audio_available.then_some(toggle_audio),
                        ),
                    };
                    cancel = crate::icon_button(
                        ui,
                        IconName::Close,
                        t(l, "取消", "Cancel"),
                        false,
                        false,
                    );
                });
            });
        if let Some(outcome) = outcome {
            self.outcome = Some(outcome);
        } else if cancel {
            self.notice.clear();
            self.set_capture_intent(CaptureIntent::Standard);
        } else {
            self.live = Some(launch);
        }
    }
}

fn scroll_controls(
    ui: &mut Ui<'_>,
    l: Locale,
    automatic: bool,
    manual_request: bool,
    automatic_request: bool,
) -> Option<bool> {
    let manual = ui
        .button(t(l, "手动滚动", "Scroll manually"))
        .small()
        .primary()
        .clicked();
    if automatic {
        if ui.button(t(l, "自动滚动", "Auto-scroll")).small().clicked() || automatic_request {
            return Some(true);
        }
    } else {
        ui.text(t(l, "自动滚动不可用", "Auto-scroll unavailable"))
            .text_sm()
            .muted();
    }
    (manual || manual_request).then_some(false)
}

fn record_controls(
    ui: &mut Ui<'_>,
    l: Locale,
    options: &mut RecordStartOptionsDto,
    formats: &mut Formats,
    notice: &mut String,
    start: bool,
    audio_toggle: Option<bool>,
) -> Option<EditorOutcome> {
    if ui
        .select(&mut options.format, formats)
        .small()
        .aria_label(t(l, "格式", "Format"))
        .changed()
    {
        notice.clear();
    }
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
    let available = formats.iter().any(|(format, _)| *format == options.format);
    if let Some(toggle) = audio_toggle.filter(|_| available && options.format.is_mp4()) {
        let (icon, label) = if options.capture_audio {
            (
                IconName::VolumeHigh,
                t(l, "关闭系统音频", "Mute system audio"),
            )
        } else {
            (
                IconName::VolumeOff,
                t(l, "录制系统音频", "Record system audio"),
            )
        };
        if crate::icon_button(ui, icon, label, options.capture_audio, false) || toggle {
            options.capture_audio = !options.capture_audio;
            notice.clear();
        }
    } else {
        options.capture_audio = false;
    }
    let clicked = ui
        .button(t(l, "开始录制", "Start"))
        .small()
        .primary()
        .icon(IconName::Video)
        .disabled(!available)
        .clicked();
    if !available || !(clicked || start) {
        return None;
    }
    // Revalidate before releasing the selection. A disappeared encoder
    // requires a new explicit choice and must never switch formats silently.
    if options.format.is_mp4() {
        *formats = record_formats(options.region.size);
        if !formats.iter().any(|(format, _)| *format == options.format) {
            *notice = t(
                l,
                "编码器不可用，请重新选择格式",
                "Encoder unavailable. Choose another format.",
            )
            .into();
            return None;
        }
        if options.capture_audio && !system_audio_supported() {
            *notice = t(
                l,
                "系统音频不可用，请检查权限或关闭系统音频",
                "System audio unavailable. Check permissions or mute system audio.",
            )
            .into();
            return None;
        }
    }
    Some(EditorOutcome::StartRecord(options.clone()))
}

#[test]
fn mp4_requires_a_backend_for_the_selected_region() {
    let size = SizeU32 {
        width: 1920,
        height: 1080,
    };
    let formats = formats_for(size, None);
    let supported: Mp4Probe =
        |format, size| format == RecordFormat::Mp4Hevc && size.width.is_multiple_of(2);
    assert_eq!(
        formats,
        formats_for(
            SizeU32 {
                width: 1919,
                ..size
            },
            Some(supported)
        )
    );
    assert_eq!(formats.len(), 3);
    let hevc = formats_for(size, Some(supported));
    assert_eq!(hevc[..3], formats);
    assert_eq!(hevc[3..], [(RecordFormat::Mp4Hevc, "HEVC MP4")]);
}
