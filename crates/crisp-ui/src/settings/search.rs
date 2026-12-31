//! Settings search follows Winc's search_sections. Keep navigation intact, group
//! hits by page, and edit local preferences through the same controls. Opening a
//! service-backed panel is explicit: typing must not run a probe or start a job.
use super::{
    Locale, Message, SECTIONS, SettingsSection, SettingsView, heading, hotkeys, i18n, option_row,
    row_group, t,
};
use cpui::{IconName, Ui};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Item {
    Language,
    Login,
    Global,
    Pause,
    Mode,
    Density,
    Hints,
    Capture,
    Snap,
    Startup,
    Panel,
    Commands,
}

use Item::*;

fn entries(page: SettingsSection) -> &'static [Item] {
    match page {
        SettingsSection::General => &[Language, Login, Global, Pause],
        SettingsSection::Appearance => &[Mode, Density, Hints],
        SettingsSection::Shortcuts => &[Panel, Commands],
        SettingsSection::Capture => &[Capture, Snap, Panel],
        SettingsSection::Clipboard => &[Panel, Startup, Density, Hints],
        _ => &[Panel],
    }
}

impl Item {
    fn text(self, page: SettingsSection, l: Locale) -> (&'static str, &'static str) {
        match self {
            Language => (t(l, "界面语言", "Interface language"), ""),
            Login => (
                t(l, "开机自启", "Launch at login"),
                t(
                    l,
                    "登录后在后台启动 Crisp，不打开窗口。",
                    "Start Crisp in the background when you sign in.",
                ),
            ),
            Global => (
                t(l, "启用全局快捷键", "Enable global shortcuts"),
                t(
                    l,
                    "在其他应用中也能用快捷键截图或打开剪贴板。",
                    "Capture the screen or open the clipboard from other apps.",
                ),
            ),
            Pause => (
                t(l, "启动时暂停剪贴板记录", "Pause history on startup"),
                t(
                    l,
                    "下次启动时保留已有记录，手动恢复后再记录新内容。",
                    "Keep existing history and wait for you to resume recording.",
                ),
            ),
            Mode => (t(l, "显示模式", "Mode"), ""),
            Density => (t(l, "列表密度", "History density"), ""),
            Hints => (
                t(l, "显示快捷键提示", "Show shortcut hints"),
                t(
                    l,
                    "在剪贴板和截图工具栏中显示已设置的键位。",
                    "Show key hints in the clipboard and capture toolbar.",
                ),
            ),
            Startup => (
                t(l, "启动时记录剪贴板", "Record clipboard on startup"),
                t(
                    l,
                    "下次启动 Crisp 时生效。",
                    "Applies the next time Crisp starts.",
                ),
            ),
            Snap => (
                t(l, "自动吸附", "Auto snap"),
                t(
                    l,
                    "智能模式无需辅助功能即可识别可见边界。系统提供控件边界时也会使用。",
                    "Smart detects visible edges without Accessibility and uses system control bounds when available.",
                ),
            ),
            Capture => (
                t(l, "启用截图", "Enable screenshots"),
                t(
                    l,
                    "控制区域截图、全屏截图和长截图，保留已有截图和快捷键配置。",
                    "Controls region, full-screen and scrolling capture. Images and bindings are kept.",
                ),
            ),
            Commands => (t(l, "查看匹配的命令", "View matching commands"), ""),
            Panel => (
                match page {
                    SettingsSection::Shortcuts => t(l, "键位方案", "Keymap"),
                    SettingsSection::Capture => t(l, "截图工具栏", "Capture toolbar"),
                    SettingsSection::Clipboard => {
                        t(l, "历史记录与智能粘贴", "History and smart paste")
                    }
                    SettingsSection::Translation => {
                        t(l, "文字识别与翻译服务", "OCR and translation service")
                    }
                    SettingsSection::Rules => t(l, "本机动作规则", "Local action rules"),
                    SettingsSection::Sync => t(l, "设备配对与同步", "Pairing and sync"),
                    SettingsSection::Permissions => {
                        t(l, "系统权限与诊断", "System permissions and diagnostics")
                    }
                    SettingsSection::About => t(l, "版本与开源许可", "Version and license"),
                    _ => unreachable!(),
                },
                "",
            ),
        }
    }

    fn keywords(self, page: SettingsSection) -> &'static str {
        match self {
            Language => "简体中文 English language",
            Login => {
                "开机启动 自动启动 登录启动 后台 自启动 autostart start automatically startup sign in login"
            }
            Global | Pause | Startup => "启动与引导 startup",
            Mode => {
                "主题 深色 浅色 跟随系统 远山 夜航 宣纸 日光 theme light dark system color rice paper daylight distant hills night flight"
            }
            Density => "剪贴板 列表与提示 标准 紧凑 compact standard lists and hints",
            Hints => "列表与提示 lists and hints",
            Capture => "截屏 screenshot",
            Snap => "自动吸附 智能 仅窗口 关闭 控件 边界 auto snap smart windows only off",
            Commands => "",
            Panel => match page {
                SettingsSection::Shortcuts => "热键 录制 keyboard hotkey shortcuts",
                SettingsSection::Capture => {
                    "标注 保存 打码 外放 更多 隐藏 排序 save png mark redact more hidden"
                }
                SettingsSection::Clipboard => {
                    "暂停 终端 图片 路径 聊天 privacy pause terminal png path image chat"
                }
                SettingsSection::Translation => {
                    "始终离线 首次 可选 下载 安装 在线 免费 B 站 B站 哔哩哔哩 Bilibili Index-Translate 语言 词表 服务 密钥 模型 接口 协议 地址 offline download install provider language OCR 二维码 扫码 QR PP-OCRv5 Mozilla Firefox Apple Bergamot Ollama OpenAI DeepL API key Base URL baseUrl model responses messages chat completions"
                }
                SettingsSection::Rules => "触发条件 匹配模式 trigger pattern",
                SettingsSection::Sync => "设备 局域网 连接 lan tailscale peer device",
                SettingsSection::Permissions => {
                    if cfg!(target_os = "macos") {
                        "屏幕录制 辅助功能 控件吸附 screen recording accessibility control snapping"
                    } else {
                        "屏幕录制 screen recording"
                    }
                }
                SettingsSection::About => {
                    "crisp 平台 架构 功能组件 项目 反馈 releases feedback platform architecture"
                }
                _ => "",
            },
        }
    }
}

impl SettingsView {
    pub(super) fn snap_row(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        use crisp_ipc::UiSnapMode;
        let (label, detail) = Snap.text(SettingsSection::Capture, l);
        let mode = &mut self.preferences.controls.snap_mode;
        let previous = *mode;
        option_row(ui, label, detail, |ui| {
            super::segments(ui, label, mode, |group| {
                group
                    .item(UiSnapMode::Smart, t(l, "智能", "Smart"))
                    .min_w(44.);
                group
                    .item(UiSnapMode::Window, t(l, "仅窗口", "Windows only"))
                    .min_w(56.);
                group.item(UiSnapMode::Off, t(l, "关闭", "Off")).min_w(44.);
            });
        });
        if *mode != previous {
            *message = Some(Message::UpdateUiPreferences(self.preferences.clone()));
        }
    }

    pub(super) fn toggle_row(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        entry: Item,
        message: &mut Option<Message>,
    ) {
        let (label, detail) = entry.text(self.section, l);
        if entry == Login {
            use crisp_platform::autostart;
            let state = self.login_item.get_or_insert_with(autostart::enabled);
            option_row(ui, label, detail, |ui| match state {
                Ok(original) => {
                    let mut on = *original;
                    crate::theme::switch(ui, &mut on, "").aria_label(label);
                    if on != *original {
                        match autostart::set_enabled(on) {
                            Ok(value) => *original = value,
                            Err(e) => {
                                self.notice = format!(
                                    "{} · {e}",
                                    t(l, "无法更新登录项", "Could not update login item")
                                )
                            }
                        }
                    }
                }
                Err(e) => {
                    ui.text(t(l, "登录项不可用", "Login item unavailable"))
                        .muted()
                        .tooltip(e.to_string());
                }
            });
            return;
        }
        let c = &mut self.preferences.controls;
        let (value, inverse) = match entry {
            Global => (&mut c.disable_global_shortcuts, true),
            Pause => (&mut c.pause_on_start, false),
            Startup => (&mut c.pause_on_start, true),
            Capture => (&mut c.disable_capture, true),
            Hints => (&mut c.hide_key_hints, true),
            _ => unreachable!(),
        };
        let original = *value ^ inverse;
        let mut enabled = original;
        option_row(ui, label, detail, |ui| {
            crate::theme::switch(ui, &mut enabled, "").aria_label(label);
        });
        if enabled != original {
            *value = enabled ^ inverse;
            *message = Some(Message::UpdateUiPreferences(self.preferences.clone()));
        }
    }

    pub(super) fn search_results(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        message: &mut Option<Message>,
    ) -> Option<SettingsSection> {
        let query = self.search.trim().to_lowercase();
        let contains = |text: &str| text.to_lowercase().contains(&query);
        let mut found = false;
        let mut open = None;
        let p = crate::palette(ui);
        for (page, _) in SECTIONS {
            let title = i18n::section_name(l, page);
            let whole = contains(title);
            let hits = entries(page).iter().copied().filter(|&entry| {
                if entry == Commands {
                    return hotkeys::has_command(l, &query);
                }
                let (label, detail) = entry.text(page, l);
                whole || contains(label) || contains(detail) || contains(entry.keywords(page))
            });
            let mut hits = hits.peekable();
            if hits.peek().is_none() {
                continue;
            }
            ui.key(page as u8, |ui| {
                heading(ui, title, found, 0.);
                found = true;
                row_group(ui).children(|ui| {
                    for (i, entry) in hits.enumerate() {
                        if i != 0 {
                            ui.row().w_fill().px(super::INSET).children(super::divider);
                        }
                        ui.key(entry as u8, |ui| {
                            if matches!(entry, Panel | Commands) {
                                let (label, _) = entry.text(page, l);
                                let mut clicked = false;
                                let theme = cpui::Theme {
                                    row_height: 40.,
                                    secondary: p.hover,
                                    motion: 0.,
                                    ..ui.theme()
                                };
                                ui.with_theme(theme, |ui| {
                                    ui.sidebar_item(&mut clicked, true, label)
                                        .icon(IconName::ChevronRight)
                                        .row_style(crate::theme::sidebar_row);
                                });
                                if clicked {
                                    if page == SettingsSection::Shortcuts {
                                        self.hotkeys.set_query(if entry == Commands {
                                            self.search.trim()
                                        } else {
                                            ""
                                        });
                                    }
                                    open = Some(page);
                                }
                            } else {
                                ui.column().w_fill().px(super::INSET).gap(0).children(|ui| {
                                    match entry {
                                        Language => self.language_row(ui, l, message),
                                        Mode => {
                                            self.mode_row(ui, l, message);
                                            ui.column().w_fill().py(12).children(|ui| {
                                                self.theme_grid(ui, l, message);
                                            });
                                        }
                                        Snap => self.snap_row(ui, l, message),
                                        Density => self.density_row(ui, l, message),
                                        _ => self.toggle_row(ui, l, entry, message),
                                    }
                                });
                            }
                        });
                    }
                });
            });
        }
        if !found {
            ui.column().w_fill().pt(40).items_center().children(|ui| {
                ui.text(t(l, "找不到相关设置", "No matching settings"))
                    .muted();
                if ui
                    .button(t(l, "清除搜索", "Clear search"))
                    .small()
                    .clicked()
                {
                    self.search.clear();
                }
            });
        }
        open
    }
}
