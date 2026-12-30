//! Crisp copy is static. Keep translated tool names separate from persisted IDs.
use crate::editor::Tool;
use crisp_core::Availability;
use crisp_ipc::{UiLanguageDto, UiThemeDto};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    ZhCn,
    En,
}

impl From<Locale> for cpui::Locale {
    fn from(locale: Locale) -> Self {
        match locale {
            Locale::ZhCn => Self::zh_cn(),
            Locale::En => Self::en(),
        }
    }
}

pub fn resolve_locale_from_tag(tag: Option<&str>) -> Locale {
    if tag
        .and_then(|s| s.trim().get(..2))
        .is_some_and(|s| s.eq_ignore_ascii_case("zh"))
    {
        Locale::ZhCn
    } else {
        Locale::En
    }
}

pub fn resolve_locale(pref: UiLanguageDto) -> Locale {
    // All windows of one UI process inherit the same environment. Avoid
    // allocating environment strings on every overlay frame.
    static SYSTEM: std::sync::LazyLock<Locale> = std::sync::LazyLock::new(|| {
        let tag = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .filter_map(|key| std::env::var(key).ok())
            .find(|tag| !tag.trim().is_empty());
        resolve_locale_from_tag(tag.as_deref())
    });
    match pref {
        UiLanguageDto::ZhCn => Locale::ZhCn,
        UiLanguageDto::En => Locale::En,
        UiLanguageDto::System => *SYSTEM,
    }
}

pub fn apply_language(ui: &mut cpui::Ui<'_>, pref: UiLanguageDto) -> Locale {
    let locale = resolve_locale(pref);
    ui.set_locale(locale.into());
    locale
}

pub const fn t(locale: Locale, zh: &'static str, en: &'static str) -> &'static str {
    match locale {
        Locale::ZhCn => zh,
        Locale::En => en,
    }
}

pub fn color_copied(locale: Locale) -> &'static str {
    t(locale, "颜色已复制", "Color copied")
}

pub fn theme_name(locale: Locale, theme: UiThemeDto) -> &'static str {
    match theme {
        UiThemeDto::System => t(locale, "跟随系统", "System"),
        UiThemeDto::Light => t(locale, "日光", "Daylight"),
        UiThemeDto::Dark => t(locale, "夜航", "Night Flight"),
        UiThemeDto::RicePaper => t(locale, "宣纸", "Rice Paper"),
        UiThemeDto::DistantHills => t(locale, "远山", "Distant Hills"),
    }
}

pub fn language_name(locale: Locale, language: UiLanguageDto) -> &'static str {
    match language {
        UiLanguageDto::System => t(locale, "跟随系统", "System"),
        UiLanguageDto::ZhCn => t(locale, "简体中文", "Simplified Chinese"),
        UiLanguageDto::En => t(locale, "英语", "English"),
    }
}

pub fn availability_label(locale: Locale, availability: Availability) -> &'static str {
    match availability {
        Availability::Available => t(locale, "可用", "Available"),
        Availability::NeedsPermission => t(locale, "需要授权", "Needs permission"),
        Availability::NeedsUserGesture => t(locale, "需要手动操作", "Needs a user gesture"),
        Availability::NeedsCompositorIntegration => {
            t(locale, "需要合成器支持", "Needs compositor integration")
        }
        Availability::Unsupported => t(locale, "不支持", "Unsupported"),
    }
}

pub fn tool_label(locale: Locale, tool: Tool) -> &'static str {
    match tool {
        Tool::Select => t(locale, "选择", "Select"),
        Tool::Rect => t(locale, "矩形", "Rectangle"),
        Tool::Ellipse => t(locale, "椭圆", "Ellipse"),
        Tool::Line => t(locale, "直线", "Line"),
        Tool::Arrow => t(locale, "箭头", "Arrow"),
        Tool::CurvedArrow => t(locale, "弧形箭头", "Curved arrow"),
        Tool::FreehandPen => t(locale, "画笔", "Pen"),
        Tool::Highlighter => t(locale, "荧光笔", "Highlighter"),
        Tool::Text => t(locale, "文字", "Text"),
        Tool::NumberedStep => t(locale, "步骤编号", "Numbered step"),
        Tool::Mosaic => t(locale, "马赛克", "Mosaic"),
        Tool::GaussianBlur => t(locale, "高斯模糊", "Gaussian blur"),
        Tool::Spotlight => t(locale, "聚光灯", "Spotlight"),
        Tool::RedactBox => t(locale, "安全遮盖", "Secure redaction"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Copy,
    CopyImage,
    CopyPath,
    Save,
    Pin,
    Cancel,
    Close,
    Settings,
    Search,
    Refresh,
    Reset,
    Undo,
    Redo,
    Translate,
}

pub fn action_label(locale: Locale, action: Action) -> &'static str {
    match action {
        Action::Copy => t(locale, "复制", "Copy"),
        Action::CopyImage => t(locale, "复制图片", "Copy image"),
        Action::CopyPath => t(locale, "复制路径", "Copy path"),
        Action::Save => t(locale, "保存", "Save"),
        Action::Pin => t(locale, "贴到屏幕", "Pin"),
        Action::Cancel => t(locale, "取消", "Cancel"),
        Action::Close => t(locale, "关闭", "Close"),
        Action::Settings => t(locale, "设置", "Settings"),
        Action::Search => t(locale, "搜索", "Search"),
        Action::Refresh => t(locale, "刷新", "Refresh"),
        Action::Reset => t(locale, "重置", "Reset"),
        Action::Undo => t(locale, "撤销", "Undo"),
        Action::Redo => t(locale, "重做", "Redo"),
        Action::Translate => t(locale, "翻译", "Translate"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSection {
    General,
    Capture,
    Clipboard,
    Appearance,
    Shortcuts,
    Translation,
    Rules,
    Sync,
    Permissions,
    About,
}

pub fn section_name(locale: Locale, section: SettingsSection) -> &'static str {
    match section {
        SettingsSection::General => t(locale, "通用", "General"),
        SettingsSection::Capture => t(locale, "截图与标注", "Capture & markup"),
        SettingsSection::Clipboard => t(locale, "剪贴板", "Clipboard"),
        SettingsSection::Appearance => t(locale, "外观", "Appearance"),
        SettingsSection::Shortcuts => t(locale, "快捷键", "Shortcuts"),
        SettingsSection::Translation => t(locale, "识别与翻译", "Translation"),
        SettingsSection::Rules => t(locale, "动作规则", "Action rules"),
        SettingsSection::Sync => t(locale, "设备同步", "Device sync"),
        SettingsSection::Permissions => t(locale, "权限与诊断", "Permissions"),
        SettingsSection::About => t(locale, "关于", "About"),
    }
}

pub fn sync_policy(l: Locale) -> &'static str {
    t(
        l,
        "优先走 LAN 直连，不可达时自动切换 Tailscale，回到局域网后自动回切",
        "Direct LAN first, automatic Tailscale failover, automatic LAN recovery",
    )
}

pub fn sync_transport(l: Locale, via_tailscale: bool) -> &'static str {
    if via_tailscale {
        t(l, "Tailscale 备援", "Tailscale backup")
    } else {
        t(l, "LAN 直连", "Direct LAN")
    }
}
