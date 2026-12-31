#![forbid(unsafe_code)]
mod client;
pub mod collage_view;
mod commands;
mod drag;
pub mod draw_canvas;
pub mod editor;
pub mod history_view;
mod host;
pub mod hud;
pub mod i18n;
pub mod interactive;
mod managed;
pub mod overlay;
mod pack_setup;
pub mod pin;
mod png_input;
mod png_save;
#[cfg(target_os = "macos")]
mod probe;
pub mod settings;
pub mod shelf;
pub mod theme;
mod thumbnail;
pub mod trim_preview;
pub mod viewfinder;
mod vision_prompt;
pub use interactive::run_interactive_host;
pub use managed::run as run_managed;

use cpui::{IconName, Ui};
use i18n::{Locale, t};

fn locale(ui: &Ui<'_>) -> Locale {
    if ui.locale() == cpui::Locale::zh_cn() {
        Locale::ZhCn
    } else {
        Locale::En
    }
}

// CPUI integrates the system title bar on macOS. Windows and Linux use one row
// for navigation and its own caption buttons, without a second system bar.
const CLIENT_CAPTIONS: bool = cfg!(any(windows, target_os = "linux"));

// A history count or a stored pause preference says nothing about whether
// the agent could actually open the desktop clipboard.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum ClipboardService {
    #[default]
    Unknown,
    Ready,
    Disabled,
    Unavailable,
}

impl ClipboardService {
    fn offline(disabled: bool) -> Self {
        if disabled {
            Self::Disabled
        } else {
            Self::Unavailable
        }
    }

    fn label(self, l: Locale, paused: bool) -> &'static str {
        match self {
            Self::Unknown => t(l, "监听状态未知", "Monitor unknown"),
            Self::Disabled => t(l, "监听已停用", "Monitoring disabled"),
            Self::Unavailable => t(l, "监听不可用", "Monitor unavailable"),
            Self::Ready if paused => t(l, "已暂停", "Paused"),
            Self::Ready => t(l, "可用", "Available"),
        }
    }
}

// Auxiliary windows inherit their resolved theme from the interactive host.
fn palette(ui: &Ui<'_>) -> theme::WincPalette {
    theme::current(ui.theme())
}

fn icon_button(ui: &mut Ui<'_>, icon: IconName, label: &str, active: bool, disabled: bool) -> bool {
    let mut c = ui.theme();
    let p = palette(ui);
    if active {
        c.foreground = c.accent;
    }
    ui.with_theme(c, |ui| {
        ui.row()
            .rounded(6)
            .when(active, |s| s.bg(p.selected))
            .children(|ui| {
                ui.button(label)
                    .icon(theme::glyph(icon))
                    .icon_size(18)
                    .icon_only()
                    .tooltip(label)
                    .small()
                    .ghost()
                    .disabled(disabled)
                    .clicked()
            })
    })
}

/// Explicit standalone capture probes. User windows belong to the agent's
/// shared interactive host.
pub fn run_overlay(mode: &str) -> Result<(), cpui::Error> {
    match mode {
        "verify-fixture" => Ok(host::verify_fixture()?),
        "capture" => Ok(host::capture(false)?),
        "verify" => Ok(host::capture(true)?),
        "receive" => host::receive(false),
        "verify-receive" => host::receive(true),
        #[cfg(target_os = "macos")]
        "probe" => probe::run(),
        _ => Err(std::io::Error::other("unknown CRISP_OVERLAY mode").into()),
    }
}
