//! Shared modal layout for local OCR setup and translation consent. A small
//! pin can be just 300 × 160 points, so give the prompt the whole surface.
use crate::i18n::{Locale, t};
use cpui::{IconName, Key, Ui};
use crisp_ipc::{FirstTranslationChoice as Choice, Message, TranslationInputDto};

pub(crate) fn compact(ui: &Ui<'_>) -> bool {
    let (w, h) = ui.window_size();
    w < 420. || h < 250.
}

pub(crate) struct Prompt {
    pub title: &'static str,
    pub body: &'static str,
    pub note: &'static str,
    pub cancel: &'static str,
    pub secondary: Option<&'static str>,
    pub primary: Option<&'static str>,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Decision {
    Cancel,
    Secondary,
    Primary,
}

impl Prompt {
    pub fn show(self, ui: &mut Ui<'_>, id: &'static str) -> Option<Decision> {
        if ui.input().cancel {
            ui.close_dialog(id);
            return Some(Decision::Cancel);
        }
        let mut answer = None;
        if compact(ui) {
            if ui.is_dialog_open(id) {
                ui.close_dialog(id);
            }
            let (w, h) = ui.window_size();
            ui.overlay(cpui::Place::At(0., 0.))
                .w(w)
                .h(h)
                .bg_surface()
                .items_center()
                .justify_center()
                .children(|ui| {
                    ui.scroll()
                        .w(w.min(448.))
                        .max_h(h)
                        .p(14)
                        .gap(9)
                        .children(|ui| {
                            ui.row().w_fill().items_center().children(|ui| {
                                ui.text(self.title).text_sm().font_semibold().w_fill();
                                if self.primary.is_some()
                                    && crate::icon_button(
                                        ui,
                                        IconName::Close,
                                        self.cancel,
                                        false,
                                        false,
                                    )
                                {
                                    answer = Some(Decision::Cancel);
                                }
                            });
                            ui.text(self.body).text_sm().w_fill();
                            ui.row().w_fill().gap(6).children(|ui| {
                                if let Some(label) = self.secondary
                                    && ui.button(label).small().w_fill().clicked()
                                {
                                    answer = Some(Decision::Secondary);
                                }
                                if let Some(label) = self.primary {
                                    if ui.button(label).small().primary().w_fill().clicked() {
                                        answer = Some(Decision::Primary);
                                    }
                                } else if ui.button(self.cancel).small().w_fill().clicked() {
                                    answer = Some(Decision::Cancel);
                                }
                            });
                        });
                });
            if ui.input().keys.contains(&Key::Escape) {
                return Some(Decision::Cancel);
            }
        } else {
            ui.open_dialog(id);
            ui.dialog(id).title(self.title).children(|ui| {
                ui.text(self.body).w_fill();
                if !self.note.is_empty() {
                    ui.text(self.note).text_sm().muted().w_fill();
                }
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    if ui.button(self.cancel).ghost().clicked() {
                        answer = Some(Decision::Cancel);
                    }
                    ui.spacer();
                    if let Some(label) = self.secondary
                        && ui.button(label).clicked()
                    {
                        answer = Some(Decision::Secondary);
                    }
                    if let Some(label) = self.primary
                        && ui.button(label).primary().clicked()
                    {
                        answer = Some(Decision::Primary);
                    }
                });
            });
            if ui.dialog_dismissed(id) {
                answer = Some(Decision::Cancel);
            }
            if answer.is_some() {
                ui.close_dialog(id);
            }
        }
        answer
    }
}

/// The requesting view owns the text. The installer only gets a language pair.
pub(crate) struct TranslationPrompt {
    input: TranslationInputDto,
    setup: Option<crate::pack_setup::Setup>,
}

impl TranslationPrompt {
    pub(crate) fn service(input: TranslationInputDto) -> Self {
        Self { input, setup: None }
    }

    pub(crate) fn install(input: TranslationInputDto) -> Self {
        let kind = crisp_core::translation::offline_pack(&input.target_lang)
            .expect("validated translation pack request");
        Self {
            input,
            setup: Some(crate::pack_setup::Setup::new(kind)),
        }
    }
}

pub(crate) fn translation(
    ui: &mut Ui<'_>,
    lang: Locale,
    pending: &mut Option<TranslationPrompt>,
) -> Option<Message> {
    if let Some(setup) = &mut pending.as_mut()?.setup {
        let resume = setup.show(ui, lang)?;
        let input = pending.take()?.input;
        return resume.then(|| input.retry_offline());
    }
    let prompt = Prompt {
        title: t(
            lang,
            "使用 B 站免费翻译？",
            "Use free Bilibili translation?",
        ),
        body: if compact(ui) {
            t(
                lang,
                "本次和以后的翻译只发送文字给 B 站，截图留在本机。可在设置中更改。",
                "Bilibili receives text for this and future translations. Images stay local. Change in Settings.",
            )
        } else {
            t(
                lang,
                "本次及以后的待译文字会发送给哔哩哔哩，截图留在本机。无需安装翻译模型。",
                "Bilibili will receive the text for this and future translations. Images stay on this device. No translation model is needed.",
            )
        },
        note: t(
            lang,
            "「始终离线」只用本机服务，部分语言需安装模型。可在设置中更改。",
            "Always offline uses local services and may require a language pack. You can change your choice in Settings.",
        ),
        cancel: t(lang, "取消", "Cancel"),
        secondary: Some(t(lang, "始终离线", "Always offline")),
        primary: Some(t(lang, "使用 B 站", "Use Bilibili")),
    };
    let choice = match prompt.show(ui, "first-translation")? {
        Decision::Cancel => {
            pending.take();
            return None;
        }
        Decision::Primary => Choice::Bilibili,
        Decision::Secondary => Choice::Offline,
    };
    Some(Message::TranslateFirst {
        choice,
        input: pending.take()?.input,
    })
}
