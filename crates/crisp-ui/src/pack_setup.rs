//! Optional offline models. No image, OCR text or translation settings enter the
//! installer. The window retains its original operation until completion.
use crate::{
    i18n::{Locale, t},
    settings::{PACK_INSTALLER, needs_ocr_install},
    vision_prompt::{Decision, Prompt, compact},
};
use cpui::Ui;
use std::{
    io,
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};

pub(crate) type Install = Arc<OnceLock<bool>>;

// Each window keeps its own pending operation. Only the installation is shared.
// A background job keeps itself alive without retaining a window or its pixels.
const KINDS: [&str; 3] = ["ocr", "en-zh", "zh-en"];
static JOBS: Mutex<[Weak<OnceLock<bool>>; 3]> = Mutex::new([const { Weak::new() }; 3]);
// Both language directions publish into the same managed directory.
static TRANSLATION: Mutex<()> = Mutex::new(());

fn pending(slot: &Weak<OnceLock<bool>>) -> Option<Install> {
    slot.upgrade().filter(|job| job.get().is_none())
}

pub(crate) fn running() -> Option<(&'static str, Install)> {
    let jobs = JOBS.lock().unwrap();
    KINDS
        .into_iter()
        .zip(jobs.iter())
        .find_map(|(kind, slot)| pending(slot).map(|job| (kind, job)))
}

pub(crate) fn start(
    kind: &'static str,
    install: fn(&str) -> io::Result<()>,
) -> io::Result<Install> {
    let index = KINDS
        .iter()
        .position(|&k| k == kind)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let mut jobs = JOBS.lock().unwrap();
    if let Some(job) = pending(&jobs[index]) {
        return Ok(job);
    }
    let job = Arc::new(OnceLock::new());
    let done = job.clone();
    std::thread::Builder::new()
        .name("crisp-install".into())
        .spawn(move || {
            let _guard = (kind != "ocr").then(|| TRANSLATION.lock().unwrap());
            let ok = std::panic::catch_unwind(|| install(kind)).is_ok_and(|result| result.is_ok());
            let _ = done.set(ok);
        })?;
    jobs[index] = Arc::downgrade(&job);
    Ok(job)
}

pub(crate) struct Setup {
    kind: &'static str,
    stage: Stage,
}

enum Stage {
    Ask,
    Installing(Install),
    Failed,
    Unavailable,
}

impl Setup {
    pub fn needed() -> Option<Self> {
        needs_ocr_install().then(|| Self::new("ocr"))
    }

    pub fn new(kind: &'static str) -> Self {
        let jobs = JOBS.lock().unwrap();
        let current = KINDS
            .iter()
            .position(|&k| k == kind)
            .and_then(|i| pending(&jobs[i]));
        let stage = if let Some(job) = current {
            Stage::Installing(job)
        } else if PACK_INSTALLER.get().is_some() {
            Stage::Ask
        } else {
            Stage::Unavailable
        };
        Self { kind, stage }
    }

    /// None keeps the modal open. Only a successful install can resume the
    /// current action. Dismissal while downloading leaves the installer alone.
    pub fn show(&mut self, ui: &mut Ui<'_>, lang: Locale) -> Option<bool> {
        const ID: &str = "pack-setup";
        let ocr = self.kind == "ocr";
        let mut prompt = Prompt {
            title: t(lang, "安装本地文字识别？", "Install local OCR?"),
            body: if compact(ui) {
                t(
                    lang,
                    "下载中英识别模型 PP-OCRv5（约 20.5 MiB）和所需引擎。截图留在本机。",
                    "Download PP-OCRv5 for Chinese and English (20.5 MiB) and its engine. Images stay local.",
                )
            } else {
                t(
                    lang,
                    "从 Hugging Face 下载 PP-OCRv5 中英模型（约 20.5 MiB），需要时从 GitHub 下载识别引擎。",
                    "Download PP-OCRv5 for Chinese and English (20.5 MiB) from Hugging Face and its engine from GitHub if needed.",
                )
            },
            note: t(
                lang,
                "识别在本机完成，截图不会上传。安装后继续本次操作。",
                "Images stay on this device. Your current action will resume after setup.",
            ),
            primary: Some(t(lang, "安装并继续", "Install and continue")),
            secondary: None,
            cancel: t(lang, "取消", "Cancel"),
        };
        match self.stage {
            Stage::Ask if !ocr => {
                prompt.title = t(lang, "安装离线翻译模型？", "Install offline translation?");
                prompt.body = if self.kind == "en-zh" {
                    t(
                        lang,
                        "英语 → 简体中文 · Bergamot（约 35.0 MiB）。原文留在本机。",
                        "English → Simplified Chinese · Bergamot (35.0 MiB). Text stays local.",
                    )
                } else {
                    t(
                        lang,
                        "简体中文 → 英语 · Bergamot（约 47.6 MiB）。原文留在本机。",
                        "Simplified Chinese → English · Bergamot (47.6 MiB). Text stays local.",
                    )
                };
                prompt.note = t(
                    lang,
                    "模型来自 Mozilla，引擎按需从 GitHub 下载。装好后自动继续本地翻译。",
                    "The model comes from Mozilla and the engine from GitHub if needed. Translation resumes locally after setup.",
                );
            }
            Stage::Ask => {}
            Stage::Installing(_) => {
                prompt.title = if ocr {
                    t(lang, "正在安装文字识别…", "Installing OCR…")
                } else {
                    t(lang, "正在安装离线翻译…", "Installing offline translation…")
                };
                prompt.body = t(
                    lang,
                    "安装后自动继续本次操作。选「后台安装」后需手动重试。",
                    "Your action will resume here. If you continue in the background, try again when ready.",
                );
                prompt.note = "";
                prompt.cancel = t(lang, "后台安装", "Continue in background");
                prompt.primary = None;
            }
            Stage::Failed => {
                prompt.title = if ocr {
                    t(lang, "文字识别安装失败", "OCR setup failed")
                } else {
                    t(lang, "离线翻译安装失败", "Translation setup failed")
                };
                prompt.body = t(
                    lang,
                    "请检查网络和磁盘空间，再重试。也可以稍后在「设置 → 识别与翻译」中安装。",
                    "Check your connection and free space. You can also install later in Settings → Translation.",
                );
                prompt.note = "";
                prompt.primary = Some(t(lang, "重试", "Retry"));
            }
            Stage::Unavailable => {
                prompt.title = if ocr {
                    t(lang, "需要本地文字识别", "Local OCR required")
                } else {
                    t(
                        lang,
                        "需要离线翻译模型",
                        "Offline translation model required",
                    )
                };
                prompt.body = t(
                    lang,
                    "此构建无法下载模型。请使用正式发布包，或配置本地引擎。",
                    "Use a release build to download models, or configure a local pack.",
                );
                prompt.note = "";
                prompt.cancel = t(lang, "关闭", "Close");
                prompt.primary = None;
            }
        }
        match prompt.show(ui, ID) {
            Some(Decision::Primary) => {
                if ocr && !needs_ocr_install() {
                    return Some(true);
                }
                self.stage = match PACK_INSTALLER
                    .get()
                    .and_then(|&install| start(self.kind, install).ok())
                {
                    Some(job) => Stage::Installing(job),
                    None => Stage::Failed,
                };
                ui.request_repaint();
            }
            Some(_) => return Some(false),
            None => {
                if let Stage::Installing(job) = &self.stage {
                    match job.get() {
                        None => ui.request_repaint_after(Duration::from_millis(250)),
                        Some(true) if !ocr || !needs_ocr_install() => {
                            ui.close_dialog(ID);
                            return Some(true);
                        }
                        Some(_) => {
                            self.stage = Stage::Failed;
                            ui.request_repaint();
                        }
                    }
                }
            }
        }
        None
    }
}
