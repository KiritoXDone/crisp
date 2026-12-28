//! A file card borrows an existing file. Closing or dragging never removes it.
use cpui::{Key, Ui};
use crisp_ipc::PinFileDto;
use crisp_platform::DragOutRequest;
use std::{io, path::Path, process::Command};

pub(crate) fn file_metadata(path: &Path) -> io::Result<PinFileDto> {
    let metadata = path.metadata()?;
    if !metadata.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let file = PinFileDto {
        path: path.to_str().ok_or(io::ErrorKind::InvalidInput)?.into(),
        file_name: path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(io::ErrorKind::InvalidInput)?
            .into(),
        byte_len: metadata.len(),
    };
    file.validate()?;
    Ok(file)
}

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

pub(super) fn card(ui: &mut Ui<'_>, file: &PinFileDto, notice: &mut String) {
    let ext = Path::new(&file.file_name)
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("file")
        .chars()
        .take(7)
        .collect::<String>()
        .to_uppercase();
    let mut close = ui.key_pressed(Key::Escape);
    ui.column()
        .fill()
        .rounded_md()
        .bg_surface()
        .bordered()
        .p(12)
        .gap(7)
        .children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .gap(8)
                .drag_window()
                .children(|ui| {
                    ui.badge(&ext);
                    ui.text(&file.file_name).font_semibold().truncate().w_fill();
                    ui.text(format_file_size(file.byte_len)).text_sm().muted();
                    close |= ui.button("×").small().tooltip("Close file pin").clicked();
                });
            ui.text(&file.path).text_sm().muted().w_fill().truncate();
            ui.row().w_fill().gap(6).items_center().children(|ui| {
                let area = ui
                    .button("Drag Out")
                    .small()
                    .primary()
                    .tooltip("Drag the original file to another app")
                    .response();
                if let Err(e) = crate::drag::file(ui, &area, || drag_request(file)) {
                    *notice = e.to_string();
                }
                if ui.button("Copy Path").small().clicked() {
                    ui.copy_text(&file.path);
                    *notice = "Path copied".into();
                }
                if ui.button("Reveal").small().clicked()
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
