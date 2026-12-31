//! Settings edit persisted references. Effective environment overrides stay read-only.
use super::*;
use crisp_core::translation::{route, strip_route, valid_model};
use serde_json::Value;
mod models;

const BUILT_INS: [&str; 6] = [
    "bilibili", "auto", "apple", "firefox", "bergamot", "glossary",
];
const PROTOCOLS: [&str; 5] = ["responses", "messages", "openai", "ollama", "deepl"];

fn service(l: Locale, name: &str) -> (&'static str, IconName) {
    match name {
        "auto" => (t(l, "始终离线", "Always offline"), IconName::Laptop),
        "apple" => (t(l, "Apple 翻译", "Apple Translation"), IconName::Laptop),
        "bilibili" => (t(l, "B 站免费翻译", "Bilibili (free)"), IconName::Globe),
        "firefox" => (
            t(l, "Bergamot 中英互译", "Bergamot · Chinese ↔ English"),
            IconName::Cpu,
        ),
        "bergamot" => (t(l, "自备离线包", "Custom offline pack"), IconName::Cpu),
        "glossary" => (t(l, "内置词表", "Built-in glossary"), IconName::Bookmark),
        _ => (t(l, "自定义服务", "Custom service"), IconName::Server),
    }
}

// Names describe the wire format. Connection settings belong to the user,
// including when the server is a gateway with a nonstandard version prefix.
fn protocol(l: Locale, name: &str) -> (&'static str, IconName, &'static str) {
    match name {
        "responses" => (t(l, "响应生成", "Responses"), IconName::Sparkle, "OpenAI"),
        "messages" => (
            t(l, "消息对话", "Messages"),
            IconName::MessageCircle,
            "Anthropic",
        ),
        "openai" => (
            t(l, "对话补全", "Chat Completions"),
            IconName::MessageSquare,
            "OpenAI",
        ),
        "ollama" => (t(l, "Ollama 对话", "Ollama Chat"), IconName::Cpu, "Ollama"),
        "deepl" => (
            t(l, "DeepL 翻译", "DeepL Translate"),
            IconName::Globe,
            "DeepL",
        ),
        _ => unreachable!("local service has no HTTP protocol"),
    }
}

fn http(provider: &str) -> bool {
    route(provider).is_some()
}

fn accepts_key(provider: &str) -> bool {
    http(provider) && provider != "ollama"
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
struct TranslationDraft {
    provider: Option<&'static str>,
    base_url: String,
    // A full, nonstandard URL from the existing CLI stays intact until edited.
    exact_endpoint: bool,
    model: String,
    pack_dir: String,
    has_key: bool,
}

impl TranslationDraft {
    fn provider(&self) -> &'static str {
        self.provider.unwrap_or("auto")
    }

    fn read(config: &Value) -> Option<Self> {
        let name = config["provider"].as_str()?;
        let provider = BUILT_INS
            .into_iter()
            .chain(PROTOCOLS)
            .find(|&p| p == name)?;
        let field = |key: &str| config[key].as_str().unwrap_or_default().to_owned();
        let mut form = Self {
            provider: Some(provider),
            ..Default::default()
        };
        if let Some(path) = route(provider) {
            let url = config["endpoint"].as_str().unwrap_or_default();
            if url.is_empty() {
                // Older CLI preferences use the provider's built-in endpoint.
                // Never preselect a hosted service for a new custom connection.
                form.base_url = match provider {
                    "openai" => "https://api.openai.com/v1",
                    "deepl" => "https://api-free.deepl.com/v2",
                    "ollama" => "http://127.0.0.1:11434",
                    _ => "",
                }
                .to_owned();
            } else if let Some(base) = strip_route(url, path) {
                form.base_url = base.to_owned();
            } else {
                form.base_url = url.to_owned();
                form.exact_endpoint = true;
            }
            if provider != "deepl" {
                form.model = field("model");
            }
            form.has_key = accepts_key(provider)
                && (config["api_key_env"].is_string() || config["api_key_file"].is_string());
        }
        form.pack_dir = field("pack_dir");
        Some(form)
    }

    fn endpoint(&self) -> String {
        let base = self.base_url.trim();
        if self.exact_endpoint || base.is_empty() {
            return base.to_owned();
        }
        let base = base.trim_end_matches('/');
        let suffix = route(self.provider()).unwrap_or_default();
        if strip_route(base, suffix).is_some() {
            base.to_owned()
        } else {
            format!("{base}{suffix}")
        }
    }

    fn loopback(&self) -> bool {
        let Some((_, tail)) = self.base_url.trim().split_once("://") else {
            return false;
        };
        let authority = tail.split('/').next().unwrap_or_default();
        let host = if let Some(s) = authority.strip_prefix('[') {
            s.split(']').next().unwrap_or_default()
        } else {
            authority.split(':').next().unwrap_or_default()
        };
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|addr| addr.is_loopback())
    }

    fn requires_model(&self) -> bool {
        matches!(self.provider(), "responses" | "messages")
    }

    fn incomplete(&self) -> bool {
        http(self.provider())
            && (self.base_url.trim().is_empty()
                || (self.requires_model() && self.model.trim().is_empty()))
    }

    // Omitted fields survive a sparse patch. Empty strings explicitly clear a preference.
    fn patch(&self, saved: &Self) -> TranslationSettingsDto {
        let provider = self.provider();
        let same = self.provider == saved.provider;
        let mut out = TranslationSettingsDto {
            provider: (!same).then(|| provider.to_owned()),
            ..Default::default()
        };
        if provider == "bergamot" && self.pack_dir.trim() != saved.pack_dir {
            out.pack_dir = Some(self.pack_dir.trim().to_owned());
        }
        if http(provider) {
            if !same || self.endpoint() != saved.endpoint() {
                out.endpoint = Some(self.endpoint());
                // A different URL must not pick up an earlier reference even
                // if it happens to be the provider's default address.
                out.api_key_env = Some(String::new());
            }
            if (!same || self.model.trim() != saved.model) && provider != "deepl" {
                out.model = Some(self.model.trim().to_owned());
            }
        }
        out
    }
}

#[derive(Default)]
pub(super) struct Panel {
    models: models::Picker,
    saved: TranslationDraft,
    draft: TranslationDraft,
    active: Option<&'static str>,
    apple: Option<Availability>,
    custom_pack: Option<Availability>,
    en_zh: Option<Availability>,
    zh_en: Option<Availability>,
    legacy: bool,
    ppocr: Option<Availability>,
    installing: Option<(&'static str, crate::pack_setup::Install)>,
    ready: Option<Availability>,
    overridden: bool,
    key: String,
    remove_key: bool,
    saving: bool,
    refresh: bool,
    reset: bool,
    unavailable: bool,
    #[cfg(target_os = "macos")]
    opening: Option<std::thread::JoinHandle<bool>>,
}

fn availability(value: &Value) -> Option<Availability> {
    Some(match value.as_str()? {
        "Available" => Availability::Available,
        "NeedsPermission" => Availability::NeedsPermission,
        "NeedsCompositorIntegration" => Availability::NeedsCompositorIntegration,
        "NeedsUserGesture" => Availability::NeedsUserGesture,
        "Unsupported" => Availability::Unsupported,
        _ => return None,
    })
}

impl Panel {
    fn dirty(&self) -> bool {
        self.reset || self.draft != self.saved || self.remove_key || !self.key.is_empty()
    }

    fn load(&mut self, draft: TranslationDraft) {
        self.models = models::Picker::default();
        self.key = String::new();
        self.remove_key = false;
        self.draft = draft;
        self.reset = false;
    }

    fn choose(&mut self, provider: &'static str) {
        if self.draft.provider == Some(provider) {
            return;
        }
        // Never let changing a selection migrate another service's credentials.
        let mut form = if self.saved.provider == Some(provider) {
            self.saved.clone()
        } else {
            TranslationDraft {
                provider: Some(provider),
                ..Default::default()
            }
        };
        if self.saved.provider() != provider
            && http(provider)
            && http(self.draft.provider())
            && !self.draft.exact_endpoint
        {
            let base = self.draft.base_url.trim().trim_end_matches('/');
            let base = strip_route(base, route(self.draft.provider()).unwrap()).unwrap_or(base);
            form.base_url = base.to_owned();
        }
        form.pack_dir.clone_from(&self.saved.pack_dir);
        self.load(form);
    }

    fn receive(&mut self, info: &str) -> bool {
        let saving = std::mem::take(&mut self.saving);
        let Ok(doc) = serde_json::from_str::<Value>(info) else {
            return false;
        };
        let status = doc.get("config").is_some();
        let active = doc.get("config").unwrap_or(&doc);
        let Some(current) = TranslationDraft::read(active) else {
            return false;
        };
        let Some(mut saved) = TranslationDraft::read(doc.get("saved_config").unwrap_or(active))
        else {
            return false;
        };
        // No selection yet and a saved offline choice share the same local
        // engine. Keep them distinct so selecting Always offline can be saved.
        if doc["needs_choice"] == true {
            saved.provider = None;
        }
        let hydrate = saving || !self.dirty();
        self.overridden = doc.get("saved_config").is_some();
        self.active = Some(current.provider());
        self.unavailable = false;
        self.saved = saved;
        if hydrate {
            self.load(self.saved.clone());
        }
        self.apple = availability(&doc["providers"]["apple"]);
        self.custom_pack = availability(&doc["custom_pack"]);
        self.en_zh = availability(&doc["bergamot_directions"]["en-zh"]);
        self.zh_en = availability(&doc["bergamot_directions"]["zh-en"]);
        self.legacy = ["en-zh", "zh-en"].iter().any(|pair| {
            availability(&doc["legacy_directions"][pair]) == Some(Availability::Available)
        });
        self.ppocr = availability(&doc["providers"]["ppocr"]);
        self.ready = availability(&doc["providers"][current.provider()]);
        // A config acknowledgment contains persisted settings only. Ask the
        // worker for the effective provider and fresh language availability.
        self.refresh = !status;
        true
    }
}

// Check the raw input as well as status/error text. Paths, JSON values
// and URLs can all contain tokens. A key reference is safe, its value is not.
fn credential_like(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("bearer ") || lower.contains("basic ") || lower.contains("ya29.") {
        return true;
    }
    for (i, c) in lower.match_indices(['=', ':']) {
        let key =
            lower[..i].trim_end_matches(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\''));
        if [
            "key",
            "token",
            "secret",
            "password",
            "authorization",
            "credential",
        ]
        .iter()
        .any(|name| key.ends_with(name))
            && (c == "=" || !lower[i + 1..].starts_with("//"))
        {
            return true;
        }
    }
    const TOKENS: &[&str] = &[
        "sk-",
        "sk_",
        "rk-",
        "gsk_",
        "xai-",
        "pplx-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "hf_",
        "aiza",
    ];
    lower
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
        .any(|part| {
            if TOKENS
                .iter()
                .any(|prefix| part.starts_with(prefix) && part.len() > prefix.len())
                || (part.len() == 20 && (part.starts_with("akia") || part.starts_with("asia")))
            {
                return true;
            }
            // DeepL uses a UUID, optionally followed by :fx.
            part.len() == 36
                && part.bytes().enumerate().all(|(i, c)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        c == b'-'
                    } else {
                        c.is_ascii_hexdigit()
                    }
                })
        })
}

impl TranslationDraft {
    fn validate(&self, l: Locale) -> Result<(), &'static str> {
        let full = self.endpoint();
        let (endpoint, model) = (full.as_str(), self.model.trim());
        // A saved pack path can survive a service switch. Reject credentials
        // in every draft field even when that row is currently hidden.
        let pack = self.pack_dir.trim();
        if [endpoint, model, pack].into_iter().any(|value| {
            value.len() > 4096 || value.chars().any(char::is_control) || credential_like(value)
        }) {
            return Err(t(
                l,
                "请检查字段内容，密钥只能填在 API Key 中。",
                "Enter credentials only in the API Key field.",
            ));
        }
        if !pack.is_empty() && (!std::path::Path::new(pack).is_absolute() || pack.contains("://")) {
            return Err(t(
                l,
                "请输入语言包目录的绝对路径。",
                "Enter an absolute pack directory path.",
            ));
        }
        if !model.is_empty() && !valid_model(model) {
            return Err(t(l, "请输入有效的模型名称。", "Enter a valid model name."));
        }
        if endpoint.is_empty() {
            if http(self.provider()) {
                return Err(t(l, "请先填写服务地址。", "Enter a Base URL."));
            }
            return Ok(());
        }
        let Some((scheme, rest)) = endpoint.split_once("://") else {
            return Err(t(l, "请检查服务地址。", "Check the endpoint."));
        };
        if !matches!(scheme, "http" | "https")
            || rest.is_empty()
            || rest.starts_with(['/', ':'])
            || endpoint.contains(['@', '?', '#', '\\', '='])
            || !endpoint.bytes().all(|c| c.is_ascii_graphic() && c != b'"')
        {
            return Err(t(l, "请检查服务地址。", "Check the endpoint."));
        }
        if scheme == "http" && !self.loopback() {
            return Err(t(
                l,
                "远程服务请使用 HTTPS。",
                "Use HTTPS for remote services.",
            ));
        }
        Ok(())
    }
}

impl Panel {
    fn request(&self, l: Locale) -> Result<Message, &'static str> {
        if self.reset {
            return Ok(Message::TranslationConfig(TranslationSettingsDto {
                reset: true,
                ..Default::default()
            }));
        }
        let draft = &self.draft;
        draft.validate(l)?;
        if !self.can_save() {
            return Err(t(l, "请补全接口配置。", "Complete the API settings."));
        }
        if accepts_key(draft.provider()) && !self.key.is_empty() {
            let key = self.key.trim();
            if !crisp_ipc::TranslationKeyDto::valid_key(key) {
                return Err(t(l, "请填写有效的 API Key。", "Enter a valid API key."));
            }
            let model = draft.model.trim();
            return Ok(Message::TranslationKey(crisp_ipc::TranslationKeyDto {
                provider: draft.provider().into(),
                endpoint: draft.endpoint(),
                model: (!model.is_empty()).then(|| model.to_owned()),
                key: key.into(),
            }));
        }
        let mut patch = draft.patch(&self.saved);
        if self.remove_key {
            patch.api_key_env = Some(String::new());
        }
        Ok(Message::TranslationConfig(patch))
    }
}

impl SettingsView {
    fn safe_status(&self, text: String) -> String {
        if credential_like(&text) {
            t(
                i18n::resolve_locale(self.preferences.language),
                "状态包含疑似凭据，已隐藏",
                "Status hidden because it may contain credentials",
            )
            .into()
        } else {
            text
        }
    }
}

struct Summary {
    title: &'static str,
    detail: &'static str,
    manage: bool,
}

impl Panel {
    fn summary(&self, l: Locale) -> Summary {
        let offline = t(
            l,
            "可离线将英语译为简体中文。",
            "English → Simplified Chinese works offline.",
        );
        let words = t(
            l,
            "整句翻译可选在线服务或安装离线模型。",
            "Choose an online service or install an offline model for sentences.",
        );
        let apple = t(l, "Apple 翻译", "Apple Translation");
        let install = self.apple == Some(Availability::NeedsUserGesture);
        let (title, detail, manage) = if self.saving {
            (t(l, "正在保存…", "Saving…"), "", false)
        } else if self.dirty() {
            let draft = self.draft.provider();
            let detail = if self.overridden {
                t(
                    l,
                    "保存后，环境变量仍优先于这里的配置。",
                    "Environment settings still take priority after saving.",
                )
            } else if self.reset {
                t(
                    l,
                    "保存后清除自定义配置，设为始终离线。",
                    "Save to clear custom settings and use Always offline.",
                )
            } else if self.saved.provider() != draft && http(self.saved.provider()) {
                t(
                    l,
                    "保存后替换原服务的连接配置。",
                    "Saving replaces the previous connection settings.",
                )
            } else if draft == "bilibili" {
                t(
                    l,
                    "保存后使用 B 站在线翻译，无需下载模型。",
                    "Save to use Bilibili online. No translation download needed.",
                )
            } else {
                t(
                    l,
                    "保存后生效，文字仅在本机处理。",
                    "Save to apply. Text stays on this device.",
                )
            };
            (t(l, "更改尚未保存", "Unsaved changes"), detail, false)
        } else if self.refresh {
            (t(l, "正在检查翻译服务…", "Checking service…"), "", false)
        } else if self.active.is_some() && self.draft.provider.is_none() {
            (
                t(l, "推荐 B 站免费翻译", "Recommended · Bilibili (free)"),
                t(
                    l,
                    "仅发送待译文字，截图留在本机。也可以选择始终离线。",
                    "Only text goes to Bilibili. Images stay local. You can also choose Always offline.",
                ),
                false,
            )
        } else if let Some(current) = self.active {
            match current {
                "bilibili" => (
                    "Index-Translate-9B",
                    t(
                        l,
                        "翻译时联网，无需 API 密钥或本地翻译模型。",
                        "Uses the internet. No API key or local translation model needed.",
                    ),
                    false,
                ),
                "auto" | "apple" if self.apple == Some(Availability::Available) => {
                    (apple, offline, true)
                }
                "auto" | "bergamot" if self.custom_pack == Some(Availability::Available) => {
                    (service(l, "bergamot").0, offline, false)
                }
                "bergamot" if self.custom_pack.is_some() => (
                    t(l, "未找到可用的语言包", "No compatible pack"),
                    t(
                        l,
                        "请选择支持英语译为简体中文的语言包目录。",
                        "Choose a pack for English → Simplified Chinese.",
                    ),
                    false,
                ),
                "auto" | "firefox" | "bergamot"
                    if self.en_zh == Some(Availability::Available)
                        || self.zh_en == Some(Availability::Available) =>
                {
                    (
                        service(l, "firefox").0,
                        if self.en_zh == self.zh_en {
                            t(
                                l,
                                "已安装中英双向翻译模型。",
                                "Both translation directions are installed.",
                            )
                        } else if self.en_zh == Some(Availability::Available) {
                            offline
                        } else {
                            t(
                                l,
                                "可离线将简体中文译为英语。",
                                "Simplified Chinese → English works offline.",
                            )
                        },
                        false,
                    )
                }
                "auto" | "firefox" if self.legacy => (
                    t(l, "已安装旧版离线翻译", "Previous offline model installed"),
                    t(
                        l,
                        "仍可使用原有模型。安装 Bergamot 后将优先使用新模型。",
                        "You can keep using it. Install Bergamot below to switch.",
                    ),
                    false,
                ),
                "firefox" | "bergamot" => (
                    t(l, "尚未安装翻译模型", "Translation model not installed"),
                    t(
                        l,
                        "请在下方安装，或选择其他翻译服务。",
                        "Install it below or choose another service.",
                    ),
                    false,
                ),
                "apple" if install => (
                    t(l, "需要下载语言包", "Language packs needed"),
                    t(
                        l,
                        "在「翻译语言」中下载英语和简体中文。",
                        "Download English and Simplified Chinese in Translation Languages.",
                    ),
                    true,
                ),
                "apple" => (
                    t(l, "Apple 翻译不可用", "Apple Translation unavailable"),
                    t(
                        l,
                        "请使用支持此功能的 macOS 或选择其他服务。",
                        "Choose another service on this system.",
                    ),
                    false,
                ),
                "auto" => (
                    t(l, "离线模型未安装", "Offline model not installed"),
                    t(
                        l,
                        "翻译时可按需安装对应方向的模型。",
                        "Install the direction you need on first use.",
                    ),
                    install,
                ),
                "glossary" => (t(l, "仅使用内置词表", "Glossary only"), words, false),
                _ if self.ready == Some(Availability::Available) => (
                    t(l, "配置已就绪", "Configured"),
                    t(
                        l,
                        "尚未连接。翻译时将文字发往此服务。",
                        "No connection tested. Text is sent when translating.",
                    ),
                    false,
                ),
                _ => (
                    t(l, "需要完善配置", "Setup required"),
                    t(
                        l,
                        "请检查服务地址和 API 密钥。",
                        "Check the URL and API key.",
                    ),
                    false,
                ),
            }
        } else {
            (t(l, "正在检查翻译服务…", "Checking service…"), "", false)
        };
        Summary {
            title,
            detail,
            manage: manage && cfg!(target_os = "macos"),
        }
    }

    fn selector(&mut self, ui: &mut Ui<'_>, l: Locale) {
        let label = t(l, "翻译服务", "Translation service");
        let provider = self.draft.provider();
        let custom = http(provider);
        let undecided = self.active.is_some() && self.draft.provider.is_none();
        let hint = if undecided {
            t(
                l,
                "首次翻译时询问，也可以现在选择。",
                "Choose now or when you first translate.",
            )
        } else if self.overridden && self.active == Some("bilibili") {
            t(
                l,
                "环境变量指定了 B 站在线翻译，待译文字会发送给 B 站。",
                "An override sends translation text to Bilibili.",
            )
        } else if self.overridden && provider == "bilibili" {
            t(
                l,
                "环境变量优先。使用 B 站时只发送待译文字，截图留在本机。",
                "An override is active. Bilibili receives only text when used.",
            )
        } else if self.overridden {
            t(
                l,
                "环境变量会优先于这里保存的配置。",
                "An environment override is active.",
            )
        } else if provider == "bilibili" {
            t(
                l,
                "待译文字会发送给哔哩哔哩，截图留在本机。",
                "Bilibili receives the text you translate. Images stay on this device.",
            )
        } else if custom {
            t(
                l,
                "仅发送识别出的文字，截图留在本机。",
                "Only recognized text is sent.",
            )
        } else if provider == "auto" {
            t(
                l,
                "自动选择本机可用的离线服务。",
                "Use an offline service on this device.",
            )
        } else {
            t(
                l,
                "识别和翻译都在本机完成。",
                "Text and images stay on this device.",
            )
        };
        option_row(ui, label, hint, |ui| {
            let (name, icon) = if undecided {
                (t(l, "首次使用时选择", "Ask on first use"), IconName::Globe)
            } else {
                service(l, provider)
            };
            let trigger = ui
                .button(name)
                .ghost()
                .small()
                .icon(icon)
                .icon_end(IconName::ChevronUpDown)
                .aria_label(label)
                .disabled(self.saving || self.unavailable)
                .response();
            ui.dropdown_menu(&trigger)
                .align(cpui::Align::End)
                .children(|ui| {
                    for option in BUILT_INS {
                        if (option == "glossary"
                            || (option == "apple" && !cfg!(target_os = "macos")))
                            && self.saved.provider() != option
                        {
                            continue;
                        }
                        let (name, icon) = service(l, option);
                        if ui
                            .menu_item(name)
                            .icon(if self.draft.provider == Some(option) {
                                IconName::Check
                            } else {
                                icon
                            })
                            .clicked()
                        {
                            self.choose(option);
                        }
                    }
                    ui.menu_separator();
                    let (name, icon) = service(l, "custom");
                    if ui
                        .menu_item(name)
                        .icon(if custom { IconName::Check } else { icon })
                        .clicked()
                        && !custom
                    {
                        let saved = self.saved.provider();
                        self.choose(if http(saved) { saved } else { PROTOCOLS[0] });
                    }
                });
        });
    }

    fn protocol_picker(&mut self, ui: &mut Ui<'_>, l: Locale) -> bool {
        let label = t(l, "接口协议", "API protocol");
        let selected = self.draft.provider();
        let (name, icon, _) = protocol(l, selected);
        option_row(ui, label, "", |ui| {
            let trigger = ui
                .button(name)
                .ghost()
                .small()
                .icon(icon)
                .icon_end(IconName::ChevronUpDown)
                .aria_label(label)
                .disabled(self.saving)
                .response();
            ui.dropdown_menu(&trigger)
                .align(cpui::Align::End)
                .children(|ui| {
                    for choice in PROTOCOLS {
                        let (name, icon, family) = protocol(l, choice);
                        let path = route(choice).unwrap();
                        let hint = if matches!(choice, "ollama" | "deepl") {
                            path.to_owned()
                        } else {
                            format!("{family}  ·  {path}")
                        };
                        if ui
                            .menu_item(name)
                            .icon(if selected == choice {
                                IconName::Check
                            } else {
                                icon
                            })
                            .description(hint)
                            .clicked()
                        {
                            self.choose(choice);
                        }
                    }
                });
        });
        selected != self.draft.provider()
    }

    fn connection(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        message: &mut Option<Message>,
        busy: bool,
    ) -> bool {
        let provider = self.draft.provider();
        let hint = if provider == "ollama" {
            "http://127.0.0.1:11434"
        } else {
            "https://example.com/v1"
        };
        let mut changed = field(
            ui,
            &mut self.draft.base_url,
            t(l, "服务地址", "Base URL"),
            hint,
            self.saving,
        );
        if changed {
            // Never re-send a secret to a different endpoint, including an
            // in-progress secret that was pasted before editing Base URL.
            self.models = models::Picker::default();
            self.draft.exact_endpoint = false;
            self.draft.has_key = false;
            self.key = String::new();
            self.remove_key = false;
        }
        if accepts_key(provider) {
            ui.separator();
            if self.credential(ui, l) {
                self.models = models::Picker::default();
                changed = true;
            }
        }
        if provider != "deepl" {
            ui.separator();
            let hint = match provider {
                "openai" => "gpt-4o-mini",
                "ollama" => "llama3.2",
                _ => t(l, "输入模型 ID", "Enter model ID"),
            };
            changed |= self.model_row(ui, l, hint, message, busy);
        }
        changed
    }

    fn connection_note(&self, l: Locale, failed: bool) -> String {
        if self.saving {
            return t(l, "正在保存…", "Saving…").into();
        }
        if failed {
            return t(
                l,
                "未能保存，请检查连接设置。",
                "Could not save. Check the connection settings.",
            )
            .into();
        }
        if self.remove_key {
            return t(
                l,
                "保存后清除密钥，放弃更改可保留。",
                "Save to remove the key or discard to keep it.",
            )
            .into();
        }
        if self.draft.base_url.trim().is_empty() {
            let path = route(self.draft.provider()).unwrap();
            return if l == Locale::En {
                format!("Crisp adds {path} to the base URL.")
            } else {
                format!("自动在服务地址后补上 {path}。")
            };
        }
        if let Err(problem) = self.draft.validate(l) {
            return problem.into();
        }
        if self.draft.has_key && !self.dirty() && self.ready == Some(Availability::NeedsPermission)
        {
            return t(
                l,
                "无法读取已保存的密钥，请重新填写。",
                "Could not read the saved key. Enter it again.",
            )
            .into();
        }
        let endpoint = self.draft.endpoint();
        let path = if endpoint.len() > 60 {
            format!("{}…{}", &endpoint[..37], &endpoint[endpoint.len() - 19..])
        } else {
            endpoint
        };
        if l == Locale::En {
            format!("Send text to {path}")
        } else {
            format!("请求地址  {path}")
        }
    }

    fn can_save(&self) -> bool {
        if self.draft.incomplete() {
            return false;
        }
        !accepts_key(self.draft.provider())
            || self.remove_key
            || !self.key.trim().is_empty()
            || self.draft.has_key
            || (self.draft.provider() != "deepl" && self.draft.loopback())
    }

    fn credential(&mut self, ui: &mut Ui<'_>, l: Locale) -> bool {
        let mut changed = false;
        let placeholder = if self.remove_key {
            t(l, "保存后清除", "Cleared on save")
        } else if self.draft.has_key {
            t(l, "已设置", "Saved")
        } else {
            t(l, "输入 API Key", "Enter API key")
        };
        let can_remove = self.draft.has_key && self.key.is_empty() && !self.remove_key;
        ui.row()
            .w_fill()
            .min_h(40)
            .gap(6)
            .items_center()
            .children(|ui| {
                ui.text(t(l, "API 密钥", "API Key")).w_fill();
                let width = field_width(ui);
                ui.row()
                    .w(if can_remove { width - 34. } else { width })
                    .children(|ui| {
                        if ui
                            .text_input(&mut self.key)
                            .password()
                            .w_fill()
                            .small()
                            .aria_label(t(l, "API 密钥", "API Key"))
                            .max_length(8192)
                            .placeholder(placeholder)
                            .when(self.saving, |input| input.read_only())
                            .when(!self.saving, |input| input.clearable())
                            .changed()
                        {
                            self.remove_key = false;
                            changed = true;
                        }
                    });
                if can_remove
                    && crate::icon_button(
                        ui,
                        IconName::Trash,
                        t(l, "清除 API Key", "Clear API key"),
                        false,
                        self.saving,
                    )
                {
                    self.remove_key = true;
                    changed = true;
                }
            });
        changed
    }
}

fn field_width(ui: &Ui<'_>) -> f32 {
    (ui.window_size().0 - NAV_WIDTH - 185.).clamp(150., 290.)
}
fn field(ui: &mut Ui<'_>, field: &mut String, label: &str, hint: &str, disabled: bool) -> bool {
    ui.row()
        .w_fill()
        .min_h(40)
        .items_center()
        .gap(12)
        .children(|ui| {
            ui.text(label).w_fill();
            let width = field_width(ui);
            ui.row().w(width).children(|ui| {
                ui.text_input(field)
                    .w_fill()
                    .small()
                    .aria_label(label)
                    .placeholder(hint)
                    .max_length(4096)
                    .when(!disabled, |input| input.clearable())
                    .when(disabled, |input| input.read_only())
                    .changed()
            })
        })
}

impl SettingsView {
    pub(super) fn apply_translation(&mut self, info: String) {
        let info = self.safe_status(info);
        if self.translation_error.take().as_ref() == Some(&self.notice) {
            self.notice.clear();
        }
        if !self.translation.receive(&info) {
            self.translation_failure(
                t(
                    i18n::resolve_locale(self.preferences.language),
                    "无法读取翻译服务状态，请刷新。",
                    "Could not read translation status. Try refreshing.",
                )
                .into(),
            );
        }
        self.translation_info = Some(info);
    }

    pub(super) fn translation_failure(&mut self, error: String) {
        self.translation.saving = false;
        self.translation.refresh = false;
        let error = self.safe_status(error);
        self.translation_error = Some(error.clone());
        self.notice = error;
    }

    pub(crate) fn translation_unavailable(&mut self, code: crisp_ipc::ErrorCode) {
        let l = i18n::resolve_locale(self.preferences.language);
        let problem = match code {
            crisp_ipc::ErrorCode::Busy => t(
                l,
                "文字识别或翻译正在运行，稍后可刷新。",
                "OCR or translation is busy. Refresh shortly.",
            ),
            crisp_ipc::ErrorCode::Unsupported => t(
                l,
                "此版本未包含翻译功能。",
                "Translation is unavailable in this build.",
            ),
            _ => t(
                l,
                "无法联系翻译服务，请刷新。",
                "Translation service unavailable. Try refreshing.",
            ),
        };
        self.translation.unavailable = code == crisp_ipc::ErrorCode::Unsupported;
        self.translation_failure(problem.into());
    }

    pub(super) fn translation(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        message: &mut Option<Message>,
    ) {
        if self.translation.installing.is_none() {
            self.translation.installing = crate::pack_setup::running();
        }
        if let Some((kind, job)) = self.translation.installing.take() {
            match job.get().copied() {
                None => {
                    self.translation.installing = Some((kind, job));
                    ui.request_repaint_after(Duration::from_millis(300));
                }
                Some(true) => {
                    self.translation_error = None;
                    self.probe_ocr();
                    self.translation.refresh = true;
                }
                Some(false) => self.translation_failure(t(l,
                    "下载或验证失败，请检查网络、磁盘空间和已安装的模型目录。",
                    "Installation failed. Check the network, free space and existing model folder.",
                ).into()),
            }
        }
        let panel = &mut self.translation;
        if panel.refresh && self.translation_request.is_none() {
            *message = Some(Message::TranslationStatus);
        }
        #[cfg(target_os = "macos")]
        if let Some(job) = panel.opening.take() {
            if !job.is_finished() {
                panel.opening = Some(job);
                ui.request_repaint_after(Duration::from_millis(150));
            } else if !job.join().unwrap_or(false) {
                self.translation_error = Some(
                    t(
                        l,
                        "请打开「系统设置 → 通用 → 语言与地区」。",
                        "Open System Settings → General → Language & Region.",
                    )
                    .into(),
                );
            }
        }
        let connection_busy = self.translation_request.is_some() || panel.refresh;
        let mut clear = false;
        rows(ui, |ui| {
            let old = panel.draft.provider;
            panel.selector(ui, l);
            if old != panel.draft.provider {
                ui.clear_focus();
                clear = true;
            }
            if http(panel.draft.provider()) && !panel.unavailable {
                return;
            }
            ui.separator();
            let status = panel.summary(l);
            let (title, detail) = if panel.unavailable {
                (
                    t(l, "此版本未包含翻译功能", "Translation unavailable"),
                    t(
                        l,
                        "请安装包含文字识别与翻译的版本。",
                        "Install a build with OCR and translation.",
                    ),
                )
            } else if !clear && self.translation_error.is_some() {
                (
                    t(l, "无法完成操作", "Action failed"),
                    t(
                        l,
                        "点按标题栏中的提示图标查看详情。",
                        "See the warning in the title bar for details.",
                    ),
                )
            } else {
                (status.title, status.detail)
            };
            option_row(ui, title, detail, |ui| {
                if status.manage {
                    #[cfg(not(target_os = "macos"))]
                    let _ = ui;
                    #[cfg(target_os = "macos")]
                    if ui
                        .button(t(l, "语言设置", "Languages"))
                        .icon_end(IconName::ExternalLink)
                        .small()
                        .ghost()
                        .disabled(panel.opening.is_some())
                        .clicked()
                    {
                        let job=std::thread::Builder::new().name("crisp-languages".into()).spawn(|| {
                            std::process::Command::new("/usr/bin/open")
                                .arg("x-apple.systempreferences:com.apple.Localization-Settings.extension")
                                .status().is_ok_and(|s|s.success())
                        });
                        match job {
                            Ok(job) => {
                                panel.opening = Some(job);
                                ui.request_repaint_after(Duration::from_millis(150));
                            }
                            Err(_) => {
                                self.translation_error = Some(
                                    t(l, "无法打开语言设置", "Could not open language settings")
                                        .into(),
                                )
                            }
                        }
                    }
                }
            });
        });
        if http(panel.draft.provider()) && !panel.unavailable {
            group_title(ui, t(l, "连接设置", "Connection"));
            rows(ui, |ui| {
                if panel.protocol_picker(ui, l) {
                    ui.clear_focus();
                    clear = true;
                }
                ui.separator();
                clear |= ui.key(panel.draft.provider(), |ui| {
                    panel.connection(ui, l, message, connection_busy)
                });
            });
            let info = panel.connection_note(l, !clear && self.translation_error.is_some());
            ui.row().w_fill().px(INSET).pt(8).children(|ui| {
                ui.text(info).text_size(12).muted().w_fill().truncate();
            });
        } else if panel.draft.provider() == "bergamot" && !panel.unavailable {
            group_title(ui, t(l, "离线语言包", "Offline pack"));
            rows(ui, |ui| {
                field(
                    ui,
                    &mut panel.draft.pack_dir,
                    t(l, "语言包目录", "Pack directory"),
                    t(l, "默认目录", "Default directory"),
                    panel.saving,
                );
            });
        }
        let can_reset = panel.saved.provider() != "auto"
            || !panel.saved.pack_dir.is_empty()
            || self.translation_error.is_some();
        let dirty = panel.dirty();
        let mut save = false;
        if !panel.unavailable && (can_reset || dirty) {
            ui.row()
                .w_fill()
                .items_center()
                .pt(14)
                .gap(8)
                .children(|ui| {
                    if can_reset
                        && !panel.reset
                        && ui
                            .button(t(l, "重置为离线", "Reset to offline"))
                            .ghost()
                            .small()
                            .disabled(panel.saving)
                            .clicked()
                    {
                        panel.load(TranslationDraft {
                            provider: Some("auto"),
                            ..Default::default()
                        });
                        panel.reset = true;
                        clear = true;
                    }
                    ui.spacer();
                    if dirty {
                        if ui
                            .button(t(l, "放弃更改", "Discard"))
                            .small()
                            .ghost()
                            .disabled(panel.saving)
                            .clicked()
                        {
                            panel.load(panel.saved.clone());
                            clear = true;
                        }
                        save = ui
                            .button(t(l, "保存", "Save"))
                            .small()
                            .primary()
                            .disabled(
                                self.translation_request.is_some()
                                    || panel.saving
                                    || panel.loading_models()
                                    || !panel.can_save(),
                            )
                            .clicked();
                    }
                });
        }
        if (clear || save) && self.translation_error.take().as_ref() == Some(&self.notice) {
            self.notice.clear();
        }
        {
            group_title(ui, t(l, "文字识别", "Text recognition"));
            rows(ui, |ui| {
                let ocr = self.capabilities.offline_ocr;
                let can_install = self.ocr_installable
                    && !panel.unavailable
                    && panel.ppocr != Some(Availability::Available)
                    && ocr == Availability::Unsupported;
                let label = if can_install {
                    t(l, "未安装", "Not installed")
                } else if cfg!(target_os = "macos") && ocr == Availability::Available {
                    "Apple Vision"
                } else {
                    i18n::availability_label(l, ocr)
                };
                let detail = if can_install {
                    t(
                        l,
                        "划屏翻译需要文字识别。可在下方或首次识别时安装。",
                        "Install OCR below or on first use for screen translation.",
                    )
                } else if ocr == Availability::Available {
                    t(
                        l,
                        "在本机识别截图中的文字。",
                        "Text is recognized on this device.",
                    )
                } else {
                    t(
                        l,
                        "划屏翻译需要可用的文字识别服务。",
                        "Screen translation requires local OCR.",
                    )
                };
                option_row(ui, t(l, "截图识别", "Screenshot OCR"), detail, |ui| {
                    ui.text(label).muted();
                });
                ui.separator();
                option_row(
                    ui,
                    t(l, "识别二维码", "QR scanning"),
                    t(
                        l,
                        "本地识别，无需文字识别模型。",
                        "Runs locally without an OCR model.",
                    ),
                    |ui| {
                        ui.text(if cfg!(feature = "vision") && !panel.unavailable {
                            t(l, "已内置", "Built in")
                        } else {
                            t(l, "不可用", "Unavailable")
                        })
                        .muted();
                    },
                );
            });
        }
        if cfg!(feature = "vision") && !panel.unavailable {
            group_title(ui, t(l, "可选离线模型", "Optional offline models"));
            rows(ui, |ui| {
                for (kind, label, detail, size, ready) in [
                    (
                        "ocr",
                        t(l, "中英文字识别", "Chinese and English OCR"),
                        "PP-OCRv5 · 20.5 MiB",
                        "20.5 MiB",
                        panel.ppocr,
                    ),
                    (
                        "en-zh",
                        t(l, "英语 → 简体中文", "English → Simplified Chinese"),
                        "Bergamot · 35.0 MiB",
                        "35.0 MiB",
                        panel.en_zh,
                    ),
                    (
                        "zh-en",
                        t(l, "简体中文 → 英语", "Simplified Chinese → English"),
                        "Bergamot · 47.6 MiB",
                        "47.6 MiB",
                        panel.zh_en,
                    ),
                ] {
                    if kind != "ocr" {
                        ui.separator();
                    }
                    option_row(ui, label, detail, |ui| {
                        if ready == Some(Availability::Available) {
                            ui.text(t(l, "已安装", "Installed")).muted();
                        } else if let Some(&install) = PACK_INSTALLER.get() {
                            let busy = panel.installing.as_ref().is_some_and(|(id, _)| *id == kind);
                            let caption = if busy {
                                t(l, "安装中…", "Installing…")
                            } else {
                                t(l, "安装", "Install")
                            };
                            if ui
                                .button(caption)
                                .small()
                                .aria_label(format!("{caption} {label} {size}"))
                                .disabled(panel.installing.is_some() || connection_busy)
                                .clicked()
                            {
                                let task = crate::pack_setup::start(kind, install);
                                match task {
                                    Ok(handle) => {
                                        panel.installing = Some((kind, handle));
                                        ui.request_repaint();
                                    }
                                    Err(e) => self.translation_error = Some(e.to_string()),
                                }
                            }
                        } else {
                            ui.text(t(l, "使用发行版安装", "Use a release build"))
                                .muted();
                        }
                    });
                }
            });
            ui.text(t(
                l,
                "确认后才会下载。识别模型来自 Hugging Face，翻译模型来自 Mozilla，引擎来自 GitHub。",
                "Install downloads OCR from Hugging Face, translation from Mozilla and the engine from GitHub.",
            ))
            .text_sm()
            .muted();
        }
        if save {
            match panel.request(l) {
                Ok(request) => {
                    panel.saving = true;
                    *message = Some(request);
                }
                Err(error) => {
                    self.invalid_translation(error);
                    *message = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn environment_overrides_are_informational_and_never_saved_by_the_panel() {
        let mut panel = Panel::default();
        let info = r#"{
            "config":{"provider":"openai","model":"override","api_key_env":"CRISP_TRANSLATE_API_KEY"},
            "saved_config":{"provider":"ollama","model":"local"},
            "providers":{"openai":"Available"}
        }"#;
        assert!(panel.receive(info));
        assert!(panel.overridden);
        assert_eq!(panel.active, Some("openai"));
        assert_eq!(panel.draft.provider(), "ollama");
        assert_eq!(panel.draft.model, "local");
        assert!(!panel.draft.has_key && panel.key.is_empty());
        panel.draft.model = "changed".into();
        assert!(panel.receive(info));
        assert_eq!(
            panel.draft.patch(&panel.saved),
            TranslationSettingsDto {
                model: Some("changed".into()),
                ..Default::default()
            }
        );
        // A bare configuration acknowledgement needs a follow-up probe.
        panel.saving = true;
        assert!(panel.receive(r#"{"provider":"ollama","model":"changed"}"#));
        assert!(panel.refresh && !panel.dirty() && !panel.saving);
        assert!(panel.receive(&info.replace("local", "changed")));
        assert!(panel.overridden && !panel.refresh);
    }

    #[test]
    fn changing_providers_cannot_move_or_reveal_saved_keys() {
        let mut panel = Panel::default();
        let info = r#"{"config":{"provider":"openai","endpoint":"https://example.test/chat","api_key_env":"TEST_REF"}}"#;
        assert!(panel.receive(info));
        assert!(panel.draft.has_key && panel.key.is_empty());
        panel.key = "sk-test-input".into();
        assert!(panel.receive(info));
        assert!(
            matches!(panel.request(Locale::En).unwrap(),Message::TranslationKey(k)
            if k.key=="sk-test-input" && k.endpoint=="https://example.test/chat")
        );
        panel.choose("deepl");
        assert!(panel.key.is_empty() && !panel.draft.has_key && panel.draft.base_url.is_empty());
        assert!(panel.request(Locale::En).is_err());
        panel.choose("openai");
        assert!(!panel.dirty());
    }

    #[test]
    fn translation_rejects_credentials_in_each_field_and_redacts_replies() {
        for token in [
            "KEY=sk-test",
            "sk-ant-secret",
            "ghp_secret",
            "AIzaExample",
            "gsk_secret",
            "pplx-secret",
            "AKIAIOSFODNN7EXAMPLE",
            "ya29.secret",
            "Bearer token",
            "12345678-90ab-cdef-0123-456789abcdef:fx",
        ] {
            let dir = std::env::temp_dir()
                .join(token)
                .to_string_lossy()
                .into_owned();
            for form in [
                TranslationDraft {
                    model: token.into(),
                    ..Default::default()
                },
                TranslationDraft {
                    pack_dir: dir,
                    ..Default::default()
                },
                TranslationDraft {
                    base_url: format!("https://example.org/{token}"),
                    ..Default::default()
                },
            ] {
                assert!(form.validate(Locale::En).is_err(), "{token}");
            }
            let mut view = SettingsView::new(Default::default(), Duration::ZERO);
            view.handle(Message::TranslationInfo(format!(
                r#"{{"model":"{token}"}}"#
            )));
            view.handle(Message::TranslationError(token.into()));
            assert!(!view.notice.contains(token));
            assert_eq!(view.translation.draft, TranslationDraft::default());
            assert!(!view.translation_info.unwrap().contains(token));
        }
        for model in [
            "my model",
            "a=b",
            "../test",
            "org//model",
            "name:",
            "http://example.test",
        ] {
            assert!(!valid_model(model));
        }
        assert!(valid_model("org/llama3.2:8b-instruct_q4"));
        assert!(!credential_like("OPENAI_API_KEY"));
        assert!(!credential_like(
            r#"{"api_key_env":"OPENAI_API_KEY","api_key_file":null,"pack_dir":"/packs/asia-east"}"#
        ));
        assert!(credential_like(r#"{"api_key":"private"}"#));
        assert!(
            TranslationDraft {
                pack_dir: "relative/pack".into(),
                ..Default::default()
            }
            .validate(Locale::En)
            .is_err()
        );
    }
}
