//! A GUI save is only committed after the system picker returns a destination.
use crate::i18n::{Locale, t};
use cpui::{FileDialog, FileDialogOutcome, Ui};
use std::{path::Path, time::SystemTime};

#[derive(Default)]
pub(crate) enum PngSave {
    #[default]
    Idle,
    Requested,
    Choosing,
}

impl PngSave {
    pub fn pending(&self) -> bool {
        !matches!(self, Self::Idle)
    }

    pub fn show(&mut self, ui: &mut Ui<'_>, l: Locale, notice: &mut String) -> Option<String> {
        const ID: &str = "save-png";
        match self {
            Self::Idle => return None,
            Self::Requested => {
                *self = Self::Choosing;
                notice.clear();
                let stamp = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                // An AppKit sheet inherits its parent's level. Lowering a
                // nonactivating panel hides both behind the foreground app.
                // Other hosts use a separate dialog above the canvas.
                #[cfg(not(target_os = "macos"))]
                ui.set_always_on_top(false);
                ui.show_file_dialog(
                    ID,
                    FileDialog::save_file()
                        .title(t(l, "保存 PNG", "Save PNG"))
                        .file_name(format!("Crisp-{stamp}.png"))
                        .filter("PNG", &["png"]),
                );
                return None;
            }
            Self::Choosing => {}
        }
        let outcome = ui.file_dialog_outcome(ID)?;
        let result = match outcome {
            FileDialogOutcome::Chosen([path]) => destination(path, l).map(Some),
            FileDialogOutcome::Cancelled => Ok(None),
            _ => Err(t(
                l,
                "无法打开保存对话框，请重试或复制图片。",
                "Save dialog unavailable. Retry or copy the image.",
            )),
        };
        *self = Self::Idle;
        #[cfg(not(target_os = "macos"))]
        ui.set_always_on_top(true);
        ui.focus_window();
        match result {
            Ok(path) => path,
            Err(message) => {
                *notice = message.into();
                None
            }
        }
    }
}

fn destination(path: &Path, l: Locale) -> Result<String, &'static str> {
    let invalid = t(
        l,
        "请选择有效的 PNG 文件名。",
        "Choose a valid PNG filename.",
    );
    if !path.is_absolute() || path.file_name().is_none() {
        return Err(invalid);
    }
    let mut path = path.to_owned();
    if path.extension().is_none() {
        path.set_extension("png");
    }
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        return Err(invalid);
    }
    // The agent also uses an atomic no-clobber write, including if a file
    // appears between this check and export.
    if path.exists() {
        return Err(t(
            l,
            "文件已存在，请另选文件名。",
            "File already exists. Choose another name.",
        ));
    }
    path.into_os_string().into_string().map_err(|_| invalid)
}
