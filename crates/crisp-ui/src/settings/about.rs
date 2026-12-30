//! Build metadata is local. No update check or network request on entry.
use super::*;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const PROJECT: &str = "https://github.com/KiritoXDone/crisp";

#[derive(Default)]
pub(super) struct About {
    icon: Option<cpui::Bitmap>,
    opening: Option<std::thread::JoinHandle<bool>>,
}

fn components(l: Locale) -> String {
    let mut items = Vec::new();
    if cfg!(feature = "vision") {
        items.push(t(l, "文字识别", "OCR"));
    }
    if cfg!(feature = "media") {
        items.push(t(l, "录屏", "Recording"));
    }
    if cfg!(all(target_os = "linux", feature = "linux-ffmpeg")) {
        items.push(t(l, "MP4（FFmpeg 软编码）", "MP4 (FFmpeg software)"));
    } else if cfg!(all(
        any(target_os = "macos", windows),
        feature = "hardware-mp4"
    )) {
        items.push("MP4");
    }
    if cfg!(feature = "sync") {
        items.push(t(l, "设备同步", "Sync"));
    }
    if items.is_empty() {
        return t(l, "基础功能", "Core only").into();
    }
    items.join(" · ")
}

fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
}

// Static project destinations only. Never interpolate clipboard data into a shell.
fn open(path: &'static str) -> io::Result<std::thread::JoinHandle<bool>> {
    let opener = if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else if cfg!(windows) {
        "explorer.exe"
    } else {
        "xdg-open"
    };
    std::thread::Builder::new()
        .name("crisp-project".into())
        .spawn(move || {
            std::process::Command::new(opener)
                .arg(format!("{PROJECT}{path}"))
                .status()
                .is_ok_and(|s| s.success())
        })
}

impl SettingsView {
    pub(super) fn about(&mut self, ui: &mut Ui<'_>, l: Locale) {
        // Winc ProductParts. The visible version is also the copy target.
        row_group(ui).h(164).pt(20).items_center().children(|ui| {
            let icon = self.about.icon.get_or_insert_with(|| {
                cpui::Bitmap::from_png(include_bytes!(
                    "../../../../release/common/icons/crisp-128.png"
                ))
                .expect("bundled Crisp icon")
            });
            ui.image(icon).size(64, 64).alt("Crisp");
            ui.row().h(38).pt(10).items_center().children(|ui| {
                let size = ui.theme().font_size + 7.;
                ui.text("Crisp").text_size(size);
            });
            let mut theme = ui.theme();
            theme.control_height_sm = 24.;
            theme.font_size_sm = theme.font_size;
            theme.spacing = 8.;
            theme.foreground = theme.muted_foreground;
            ui.row().pt(2).children(|ui| {
                let click = ui.with_theme(theme, |ui| {
                    ui.button(VERSION)
                        .small()
                        .aria_label(t(l, "复制版本号", "Copy version"))
                        .aria_description(VERSION)
                        .ghost()
                        .clicked()
                });
                if click {
                    ui.copy_text(VERSION);
                    self.notice = t(l, "已复制版本号", "Version copied").into();
                }
            });
        });
        group_title(ui, t(l, "运行环境", "Environment"));
        rows(ui, |ui| {
            for (idx, (label, value)) in [
                (t(l, "平台", "Platform"), platform()),
                (t(l, "架构", "Architecture"), std::env::consts::ARCH),
                (
                    t(l, "功能组件", "Included components"),
                    components(l).as_str(),
                ),
            ]
            .into_iter()
            .enumerate()
            {
                if idx > 0 {
                    ui.separator();
                }
                option_row(ui, label, "", |ui| {
                    ui.text(value).muted();
                });
            }
        });
        group_title(ui, t(l, "项目", "Project"));
        let failed = t(
            l,
            "无法打开链接，请检查默认浏览器。",
            "Could not open the link. Check your default browser.",
        );
        if let Some(job) = self.about.opening.take() {
            if !job.is_finished() {
                self.about.opening = Some(job);
            } else if !job.join().unwrap_or(false) {
                self.notice = failed.into();
            }
        }
        rows(ui, |ui| {
            for (idx, (label, name, path)) in [
                (t(l, "项目主页", "Project home"), "KiritoXDone/crisp", ""),
                (t(l, "版本记录", "Releases"), "Releases", "/releases"),
                (t(l, "反馈问题", "Report an issue"), "Issues", "/issues"),
                (
                    t(l, "开源许可", "License"),
                    env!("CARGO_PKG_LICENSE"),
                    "/blob/main/LICENSE",
                ),
            ]
            .into_iter()
            .enumerate()
            {
                if idx > 0 {
                    ui.separator();
                }
                option_row(ui, label, "", |ui| {
                    let mut colors = ui.theme();
                    colors.foreground = colors.muted_foreground;
                    let click = ui.with_theme(colors, |ui| {
                        ui.button(name)
                            .icon_end(IconName::ExternalLink)
                            .small()
                            .ghost()
                            .aria_label(label)
                            .aria_description(name)
                            .disabled(self.about.opening.is_some())
                            .clicked()
                    });
                    if click {
                        self.notice.clear();
                        match open(path) {
                            Ok(job) => self.about.opening = Some(job),
                            Err(_) => self.notice = failed.into(),
                        }
                    }
                });
            }
        });
        if self.about.opening.is_some() {
            ui.request_repaint_after(Duration::from_millis(150));
        }
    }
}
