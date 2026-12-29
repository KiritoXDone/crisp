//! Reversible presentation controls. Hiding the bar preserves every choice.
use crate::i18n::{Locale, t};
use cpui::{Place, Ui};
use crisp_document::{AspectPreset, BeautifyPreset, BeautifySpec, WatermarkCorner, WatermarkSpec};

pub(crate) const PRESETS: [(BeautifyPreset, &str); 6] = [
    (BeautifyPreset::Sunset, "Sunset"),
    (BeautifyPreset::Ocean, "Ocean"),
    (BeautifyPreset::Slate, "Slate"),
    (BeautifyPreset::Emerald, "Emerald"),
    (BeautifyPreset::CleanLight, "Clean light"),
    (BeautifyPreset::CleanDark, "Clean dark"),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Watermark {
    #[default]
    Off,
    Badge,
    Tiled,
}

pub struct BeautifyBar {
    pub open: bool,
    pub preset: Option<BeautifyPreset>,
    pub padding: bool,
    pub rounded: bool,
    pub shadow: bool,
    pub aspect: AspectPreset,
    pub watermark: Watermark,
    pub text: String,
}

impl Default for BeautifyBar {
    fn default() -> Self {
        Self {
            open: false,
            preset: None,
            padding: true,
            rounded: true,
            shadow: true,
            aspect: AspectPreset::Auto,
            watermark: Watermark::Off,
            text: "Crisp".into(),
        }
    }
}

impl BeautifyBar {
    pub fn spec(&self) -> BeautifySpec {
        let mut spec = self.preset.map(BeautifyPreset::spec).unwrap_or_default();
        if !self.padding {
            spec.padding = 0;
        }
        if !self.rounded {
            spec.corner_radius = 0;
        }
        if !self.shadow {
            spec.shadow = None;
        }
        if self.preset.is_some() {
            spec.aspect = self.aspect;
        }
        // A watermark can also be applied to an otherwise undecorated crop.
        spec.watermark = match self.watermark {
            Watermark::Off => None,
            Watermark::Badge => Some(WatermarkSpec::Badge {
                text: self.text.clone(),
                corner: WatermarkCorner::BottomRight,
                opacity: 0.9,
                font_scale: 1,
            }),
            Watermark::Tiled => Some(WatermarkSpec::Tiled {
                text: self.text.clone(),
                angle_deg: -30.,
                spacing_x: 88,
                spacing_y: 64,
                opacity: 0.32,
                font_scale: 1,
            }),
        };
        spec.enabled |= spec.watermark.is_some();
        spec
    }

    pub(super) fn show(&mut self, ui: &mut Ui<'_>, width: f32, locale: Locale) {
        let border = ui.theme().border_strong;
        ui.overlay(Place::Center)
            .w(width.min(600.))
            .p(12)
            .gap(8)
            .rounded(crate::theme::CAPSULE_RADIUS)
            .border(1, border)
            .bg_surface()
            .children(|ui| {
                ui.row().w_fill().items_center().children(|ui| {
                    ui.text(t(locale, "美化", "Beautify"))
                        .font_semibold()
                        .w_fill();
                    if ui.button(t(locale, "完成", "Done")).primary().clicked() {
                        self.open = false;
                    }
                });
                ui.flow().w_fill().gap(4).children(|ui| {
                    if ui
                        .button(t(locale, "关闭", "Off"))
                        .small()
                        .when(self.preset.is_none(), |b| b.primary())
                        .clicked()
                    {
                        self.preset = None;
                    }
                    for ((preset, name), zh) in PRESETS.into_iter().zip([
                        "日落",
                        "海洋",
                        "岩灰",
                        "翡翠",
                        "纯浅色",
                        "纯深色",
                    ]) {
                        if ui
                            .button(t(locale, zh, name))
                            .small()
                            .when(self.preset == Some(preset), |b| b.primary())
                            .clicked()
                        {
                            self.preset = Some(preset);
                        }
                    }
                });
                ui.flow()
                    .w_fill()
                    .gap(4)
                    .disabled(self.preset.is_none())
                    .children(|ui| {
                        for (title, enabled) in [
                            (t(locale, "留白", "Padding"), &mut self.padding),
                            (t(locale, "圆角", "Round corners"), &mut self.rounded),
                            (t(locale, "阴影", "Shadow"), &mut self.shadow),
                        ] {
                            if ui
                                .button(title)
                                .small()
                                .when(*enabled, |b| b.primary())
                                .clicked()
                            {
                                *enabled = !*enabled;
                            }
                        }
                        for (label, aspect) in [
                            (t(locale, "自动", "Auto"), AspectPreset::Auto),
                            ("16:9", AspectPreset::Ratio16x9),
                            ("4:3", AspectPreset::Ratio4x3),
                            ("1:1", AspectPreset::Ratio1x1),
                        ] {
                            if ui
                                .button(label)
                                .small()
                                .when(self.aspect == aspect, |b| b.primary())
                                .clicked()
                            {
                                self.aspect = aspect;
                            }
                        }
                    });
                ui.row().w_fill().gap(4).items_center().children(|ui| {
                    ui.text(t(locale, "水印", "Watermark")).text_sm();
                    for (label, mode) in [
                        (t(locale, "关闭", "Off"), Watermark::Off),
                        (t(locale, "角标", "Badge"), Watermark::Badge),
                        (t(locale, "平铺", "Tiled"), Watermark::Tiled),
                    ] {
                        if ui
                            .button(label)
                            .small()
                            .when(self.watermark == mode, |b| b.primary())
                            .clicked()
                        {
                            self.watermark = mode;
                            if mode != Watermark::Off {
                                ui.focus_window();
                            }
                        }
                    }
                });
                if self.watermark != Watermark::Off {
                    ui.text_input(&mut self.text)
                        .w_fill()
                        .max_length(128)
                        .placeholder(t(locale, "水印文字", "Watermark text"));
                }
            });
    }
}
