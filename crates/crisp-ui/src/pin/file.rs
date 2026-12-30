//! A file card borrows an existing file. Closing or dragging never removes it.
use super::controls::{button, locale};
use crate::i18n::{Action, action_label, t};
use cpui::{IconName, Ui};
use crisp_ipc::PinFileDto;
use crisp_platform::DragOutRequest;
use std::{io, path::Path, process::Command};

pub fn format_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1024.;
    for unit in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        if size < 1024. {
            return format!("{size:.1} {unit}");
        }
        size /= 1024.;
    }
    unreachable!("u64 byte counts fit in EiB")
}

pub(super) fn drag_request(file: &PinFileDto) -> io::Result<DragOutRequest> {
    let request = DragOutRequest {
        file_path: file.path.clone().into(),
        mime_type: "application/octet-stream".into(),
    };
    request.validate()?;
    Ok(request)
}

fn reveal(file: &PinFileDto) -> io::Result<()> {
    let path = drag_request(file)?.file_path;
    #[cfg(target_os = "macos")]
    let mut child = Command::new("/usr/bin/open").arg("-R").arg(path).spawn()?;
    #[cfg(windows)]
    let mut child = Command::new("explorer.exe")
        .arg("/select,")
        .arg(path)
        .spawn()?;
    #[cfg(target_os = "linux")]
    let mut child = Command::new("xdg-open")
        .arg(path.parent().ok_or(io::ErrorKind::InvalidInput)?)
        .spawn()?;
    std::thread::Builder::new()
        .name("crisp-reveal".into())
        .spawn(move || {
            if !child.wait().is_ok_and(|s| s.success()) {
                eprintln!("Crisp could not reveal the pinned file");
            }
        })?;
    Ok(())
}

pub(super) fn card(
    ui: &mut Ui<'_>,
    file: &PinFileDto,
    notice: &mut String,
    keys: crate::commands::Keys<'_>,
) {
    let lang = locale(ui);
    let colors = ui.theme();
    let px = 1. / ui.scale_factor();
    let ext = Path::new(&file.file_name)
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(t(lang, "文件", "file"))
        .chars()
        .take(7)
        .collect::<String>()
        .to_uppercase();
    let mut close = false;
    ui.column()
        .fill()
        .rounded(crate::theme::CAPSULE_RADIUS)
        .bg(colors.background)
        .border(px, colors.border)
        .p(12)
        .gap(7)
        .children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .gap(8)
                .drag_window()
                .children(|ui| {
                    ui.icon(IconName::File).size(22).text_color(colors.accent);
                    ui.text(&file.file_name).font_semibold().truncate().w_fill();
                    close |= button(
                        ui,
                        IconName::Close,
                        t(lang, "关闭文件贴图", "Close file pin"),
                    )
                    .clicked();
                });
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.badge(&ext);
                ui.text(format_file_size(file.byte_len)).text_sm().muted();
                ui.text(&file.path).text_sm().muted().w_fill().truncate();
            });
            ui.row().w_fill().gap(6).items_center().children(|ui| {
                let area = ui
                    .button(t(lang, "拖出文件", "Drag out"))
                    .icon(IconName::GripVertical)
                    .icon_only()
                    .small()
                    .primary()
                    .tooltip(t(
                        lang,
                        "将原文件拖到其他应用",
                        "Drag the original file to another app",
                    ))
                    .response();
                if let Err(e) = crate::drag::file(ui, &area, || drag_request(file)) {
                    *notice = e.to_string();
                }
                if ui
                    .button(action_label(lang, Action::CopyPath))
                    .icon(IconName::Link)
                    .icon_only()
                    .ghost()
                    .tooltip(action_label(lang, Action::CopyPath))
                    .small()
                    .clicked()
                    || keys.on("file-path")
                {
                    ui.copy_text(&file.path);
                    *notice = t(lang, "已复制路径", "Path copied").into();
                }
                if (ui
                    .button(t(lang, "显示文件", "Reveal"))
                    .icon(IconName::FolderOpen)
                    .icon_only()
                    .ghost()
                    .tooltip(t(lang, "显示文件", "Reveal"))
                    .small()
                    .clicked()
                    || keys.on("reveal"))
                    && let Err(e) = reveal(file)
                {
                    *notice = e.to_string();
                }
            });
            if !notice.is_empty() {
                ui.text(notice.as_str()).text_sm().truncate().w_fill();
            }
        });
    if close {
        ui.close_window();
    }
}
