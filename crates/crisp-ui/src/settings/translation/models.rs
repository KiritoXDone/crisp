//! An explicit lookup on the current connection. The list lives only in
//! the popover. Changing fields or leaving the page retires its request ID.
use super::*;
use crisp_ipc::{TranslationModelsDto, TranslationModelsRequestDto};

#[derive(Default)]
pub(super) struct Picker {
    request: Option<u64>,
    state: State,
    filter: String,
    visible: Vec<usize>,
}

#[derive(Default)]
enum State {
    #[default]
    Closed,
    Loading,
    Reason(&'static str),
    Ready(TranslationModelsDto),
}

impl SettingsView {
    pub(crate) fn model_request_id(&mut self) -> u64 {
        let id = crate::history_view::HistoryView::next_id();
        self.translation.models.request = Some(id);
        id
    }

    pub(crate) fn model_reply(&mut self, id: u64, message: &Message) -> bool {
        if self.translation.models.request != Some(id) {
            return false;
        }
        self.translation.models.request = None;
        self.apply_models(message);
        true
    }

    pub(crate) fn apply_models(&mut self, message: &Message) {
        let draft = &self.translation.draft;
        let picker = &mut self.translation.models;
        if !matches!(picker.state, State::Loading) {
            return;
        }
        let l = i18n::resolve_locale(self.preferences.language);
        picker.state = match message {
            Message::TranslationModels(list) if !list.ids.is_empty() => State::Ready(list.clone()),
            Message::TranslationModels(_) => State::Reason(t(
                l,
                "未找到模型，可手动填写。",
                "No models found. Enter an ID manually.",
            )),
            Message::Error(crisp_ipc::ErrorCode::Busy) => State::Reason(t(
                l,
                "服务繁忙，请稍后重试。",
                "Service busy. Try again shortly.",
            )),
            Message::TranslationError(reason)
                if matches!(
                    reason.as_str(),
                    "translation HTTP status 401" | "translation HTTP status 403"
                ) =>
            {
                State::Reason(if accepts_key(draft.provider()) {
                    t(
                        l,
                        "请检查 API 密钥和模型访问权限。",
                        "Check your API key and model access.",
                    )
                } else {
                    t(
                        l,
                        "无权读取列表，可手动填写。",
                        "Access denied. Enter an ID manually.",
                    )
                })
            }
            _ => State::Reason(t(
                l,
                "无法获取列表，可手动填写。",
                "Could not load models. Enter an ID manually.",
            )),
        };
        picker.refilter(&draft.model);
    }
}

impl Panel {
    pub(in crate::settings) fn dismiss_models(&mut self) {
        self.models = Picker::default();
    }

    pub(in crate::settings) fn loading_models(&self) -> bool {
        matches!(self.models.state, State::Loading)
    }

    fn model_query(&self, l: Locale) -> Result<Message, &'static str> {
        let mut draft = self.draft.clone();
        // A missing or mistyped model is exactly when the picker is useful.
        draft.model.clear();
        draft.validate(l)?;
        if draft.exact_endpoint {
            return Err(t(
                l,
                "请填写服务地址，或手动输入模型。",
                "Enter a base URL or type the model ID.",
            ));
        }
        let key = self.key.trim();
        let use_saved_key = draft.has_key && key.is_empty() && !self.remove_key;
        let anonymous = key.is_empty() && draft.loopback();
        if accepts_key(draft.provider())
            && !use_saved_key
            && !anonymous
            && !crisp_ipc::TranslationKeyDto::valid_key(key)
        {
            return Err(t(l, "请先填写 API 密钥。", "Enter your API key first."));
        }
        Ok(Message::TranslationModelsRequest(
            TranslationModelsRequestDto {
                provider: draft.provider().into(),
                endpoint: draft.endpoint(),
                use_saved_key,
                key: (!key.is_empty()).then(|| key.to_owned()),
            },
        ))
    }

    fn load_models(&mut self, l: Locale, message: &mut Option<Message>) {
        self.models = Picker::default();
        self.models.state = match self.model_query(l) {
            Ok(query) => {
                *message = Some(query);
                State::Loading
            }
            Err(reason) => State::Reason(reason),
        };
    }

    pub(super) fn model_row(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        hint: &str,
        message: &mut Option<Message>,
        busy: bool,
    ) -> bool {
        let label = t(l, "模型", "Model");
        let choose = t(l, "选择模型", "Choose model");
        let width = field_width(ui);
        let mut changed = false;
        ui.row()
            .w_fill()
            .min_h(40)
            .gap(6)
            .items_center()
            .children(|ui| {
                ui.text(label).w_fill();
                ui.row().w(width - 34.).children(|ui| {
                    changed = ui
                        .text_input(&mut self.draft.model)
                        .small()
                        .w_fill()
                        .aria_label(label)
                        .placeholder(hint)
                        .max_length(256)
                        .when(!self.saving, |input| input.clearable())
                        .when(self.saving, |input| input.read_only())
                        .changed();
                });
                let trigger = ui
                    .button(choose)
                    .icon(IconName::ChevronDown)
                    .icon_only()
                    .small()
                    .ghost()
                    .tooltip(choose)
                    .disabled(self.saving || busy)
                    .response();
                // A new popover can start at opacity zero. Fetch on the explicit
                // trigger, even if the first visible frame is rendered later.
                let opening = trigger.clicked() && matches!(self.models.state, State::Closed);
                if opening {
                    self.load_models(l, message);
                }
                let side = if ui.window_size().1 < 535. {
                    cpui::Side::Top
                } else {
                    cpui::Side::Bottom
                };
                let shown = ui
                    .popover(&trigger)
                    .side(side)
                    .align(cpui::Align::End)
                    .w(width.max(272.))
                    .children(|ui| {
                        let loading = self.loading_models();
                        let search = t(l, "搜索模型", "Search models");
                        let submit = ui.row().w_fill().items_center().gap(4).children(|ui| {
                            let input = ui
                                .text_input(&mut self.models.filter)
                                .small()
                                .w_fill()
                                .max_length(256)
                                .icon(IconName::Search)
                                .placeholder(search)
                                .aria_label(search)
                                .clearable()
                                .autofocus()
                                .response();
                            if input.changed() {
                                self.models.refilter(&self.draft.model);
                            }
                            if crate::icon_button(
                                ui,
                                IconName::Refresh,
                                t(l, "刷新模型列表", "Refresh models"),
                                false,
                                loading || busy,
                            ) {
                                self.load_models(l, message);
                            }
                            input.submitted()
                        });
                        let selected = self.models.results(ui, l, &self.draft.model, submit);
                        if let Some(model) = selected {
                            self.draft.model = model;
                            changed = true;
                            ui.close_popover();
                        }
                    });
                if shown.is_none() && !opening {
                    self.dismiss_models();
                }
            });
        changed
    }
}

impl Picker {
    // Rebuild only on input or a new response, never on pointer motion.
    // Keep the current choice in the first visible row of an unfiltered list.
    fn refilter(&mut self, current: &str) {
        self.visible.clear();
        let State::Ready(items) = &self.state else {
            return;
        };
        let query = self.filter.trim().to_ascii_lowercase();
        for (i, id) in items.ids.iter().enumerate() {
            if query.is_empty() || id.to_ascii_lowercase().contains(&query) {
                self.visible.push(i);
                if query.is_empty() && id == current {
                    self.visible.rotate_right(1);
                }
            }
        }
    }

    fn results(&self, ui: &mut Ui<'_>, l: Locale, current: &str, submit: bool) -> Option<String> {
        let list = match &self.state {
            State::Closed => return None,
            State::Loading => {
                description(ui, t(l, "正在获取模型…", "Loading models…"));
                return None;
            }
            State::Reason(s) => {
                description(ui, s);
                return None;
            }
            State::Ready(items) => items,
        };
        let matches = &self.visible;
        if matches.is_empty() {
            description(ui, t(l, "没有匹配的模型", "No matching models"));
            return None;
        }
        if submit {
            return Some(list.ids[matches[0]].clone());
        }
        let mut chosen = None;
        ui.key(&self.filter, |ui| {
            let height = if ui.window_size().1 < 550. { 4 } else { 5 };
            ui.list(matches.len())
                .fill()
                .h((matches.len().min(height) * 28) as f32)
                .row_height(28)
                .show(|ui, i| {
                    let id = &list.ids[matches[i]];
                    if ui
                        .menu_item(id)
                        .when(id == current, |item| item.icon(IconName::Check))
                        .clicked()
                    {
                        chosen = Some(id.to_owned());
                    }
                });
        });
        if list.truncated {
            description(
                ui,
                t(
                    l,
                    "仅显示部分模型，其他模型可手填。",
                    "Partial list. You can also type a model ID.",
                ),
            );
        }
        chosen
    }
}
