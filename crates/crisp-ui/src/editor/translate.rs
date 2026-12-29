//! The OCR worker sees only the secure export of the selected region.
//! A reply belongs to the editor that owns its receiver, even across reopens.
use super::*;
use cpui::{Ui, Waker};
use crisp_ipc::{Message, OcrHighlightDto, TranslatedBlockDto};
use std::sync::mpsc::{Receiver, TryRecvError};

struct Pending {
    reply: Receiver<io::Result<Message>>,
    crop: Option<PreparedCommit>,
}

#[derive(Default)]
pub(super) struct Translation {
    pending: Option<Pending>,
    pub(super) blocks: Vec<TranslatedBlockDto>,
}

impl Translation {
    pub(super) fn pending(&self) -> bool {
        self.pending.is_some()
    }
}

// The built-in offline glossary supports English and Simplified Chinese.
fn translation_request(spans: Vec<OcrHighlightDto>) -> Message {
    let han = spans.iter().any(|s| {
        s.text
            .chars()
            .any(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
    });
    Message::TranslateRequest {
        spans,
        target_lang: if han { "en" } else { "zh" }.into(),
        side_by_side: false,
    }
}

impl EditorOverlay {
    pub(super) fn clear_translation(&mut self) {
        if !self.translation.blocks.is_empty()
            && let Some(selection) = self.selection()
        {
            self.dirty.push(self.rect(selection));
        }
        self.translation = Translation::default();
    }

    pub(crate) fn start_translation(
        &mut self,
        crop: PreparedCommit,
        waker: Waker,
    ) -> io::Result<()> {
        if self.intent != CaptureIntent::QuickTranslate
            || self.selection() != Some(crop.dto.crop)
            || self.descriptor().id != crop.dto.display_id
        {
            return Err(io::Error::other(i18n::t(
                self.locale,
                "文字识别区域已过期",
                "Stale OCR crop",
            )));
        }
        let path = crop.dto.sanitized_png_path.clone().ok_or_else(|| {
            io::Error::other(i18n::t(self.locale, "缺少文字识别区域", "Missing OCR crop"))
        })?;
        let reply = crate::client::request_async(Message::OcrFile(path), waker)?;
        self.translation.pending = Some(Pending {
            reply,
            crop: Some(crop),
        });
        self.notice = i18n::t(self.locale, "正在识别选中文字…", "Reading selected text…").into();
        Ok(())
    }

    pub(super) fn poll_translation(&mut self, ui: &mut Ui<'_>) {
        let Some(pending) = &self.translation.pending else {
            return;
        };
        let reply = match pending.reply.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(io::ErrorKind::BrokenPipe.into()),
            Ok(reply) => reply,
        };
        let reading = self
            .translation
            .pending
            .take()
            .is_some_and(|job| job.crop.is_some());
        match reply {
            Ok(Message::VisionResponse(result)) if reading => {
                if result.spans.is_empty() {
                    self.notice = i18n::t(
                        self.locale,
                        "未识别到文字 · 请重新框选",
                        "No text found · select another region",
                    )
                    .into();
                    return;
                }
                match crate::client::request_async(translation_request(result.spans), ui.waker()) {
                    Ok(reply) => {
                        self.translation.pending = Some(Pending { reply, crop: None });
                        self.notice = i18n::t(self.locale, "正在翻译…", "Translating…").into();
                    }
                    Err(e) => self.notice = e.to_string(),
                }
            }
            Ok(Message::TranslateResponse { blocks, .. }) if !reading => {
                self.set_translation(blocks)
            }
            Ok(Message::TranslationError(error)) => self.notice = error,
            Ok(Message::Error(code)) => {
                self.notice = format!(
                    "{} ({code:?})",
                    i18n::t(
                        self.locale,
                        "快速翻译不可用",
                        "Quick translation unavailable"
                    )
                )
            }
            _ => {
                self.notice = i18n::t(
                    self.locale,
                    "快速翻译失败 · 请重新框选",
                    "Quick translation failed · select another region",
                )
                .into()
            }
        }
    }

    /// This preview is transient and never becomes an annotation or clipboard payload.
    pub fn set_translation(&mut self, mut blocks: Vec<TranslatedBlockDto>) {
        if self.intent != CaptureIntent::QuickTranslate {
            return;
        }
        let Some(selection) = self.selection() else {
            return;
        };
        crate::pin::retain_translations(&mut blocks);
        self.notice = if blocks.is_empty() {
            i18n::t(
                self.locale,
                "未获取到译文 · 请重新框选",
                "No translated text · select another region",
            )
            .into()
        } else {
            i18n::t(
                self.locale,
                "译文 · 按 Alt+C 编辑 · 按 Esc 关闭",
                "Translation · Alt+C to edit · Esc to close",
            )
            .into()
        };
        self.translation.blocks = blocks;
        self.dirty.push(self.rect(selection));
    }
}

#[cfg(all(test, unix))]
#[test]
fn quick_translation_exchanges_only_crop_path_then_ocr_text() {
    use crisp_ipc::{ControlListener, Frame, VisionResponseDto};
    use std::{env, path::Path, process::Command, sync::mpsc, thread};

    // Isolate the control endpoint without mutating the environment of parallel tests.
    if env::var_os("CRISP_TRANSLATE_TEST_CHILD").is_none() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let result = Command::new(env::current_exe().unwrap())
            .args(["--exact", thread::current().name().unwrap()])
            .env("CRISP_TRANSLATE_TEST_CHILD", "1")
            .env("CRISP_RUNTIME_DIR", dir.path().join("agent"))
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return;
    }
    let listener = ControlListener::bind().unwrap();
    let agent = thread::spawn(move || {
        let channel = listener.accept().unwrap();
        let request = Frame::read(&channel).unwrap();
        let Message::OcrFile(ref path) = request.message else {
            panic!()
        };
        assert!(Path::new(path).is_file());
        let span = OcrHighlightDto {
            text: "你好".into(),
            x: 0.,
            y: 0.,
            w: 1.,
            h: 1.,
            confidence: 1.,
        };
        request
            .reply(Message::VisionResponse(VisionResponseDto {
                job_id: 9,
                spans: vec![span.clone()],
                qrs: vec![],
                pii_boxes: vec![],
                markdown_table: None,
            }))
            .write(&channel)
            .unwrap();
        let channel = listener.accept().unwrap();
        let translate = Frame::read(&channel).unwrap();
        assert!(!Path::new(path).exists());
        assert_eq!(
            translate.message,
            Message::TranslateRequest {
                spans: vec![span],
                target_lang: "en".into(),
                side_by_side: false,
            }
        );
        translate
            .reply(Message::TranslateResponse {
                blocks: vec![TranslatedBlockDto {
                    source: "你好".into(),
                    translated: "hello".into(),
                    x: 0.,
                    y: 0.,
                    w: 1.,
                    h: 1.,
                }],
                markdown: "hello".into(),
            })
            .write(&channel)
            .unwrap();
    });

    let mut desc = crisp_ipc::probe::descriptor(crisp_core::Generation(1));
    (desc.width, desc.height, desc.stride, desc.byte_len) = (150, 80, 600, 48000);
    let map = memmap2::MmapMut::map_anon(desc.validate().unwrap()).unwrap();
    let overlay = Overlay::from_mapping(desc, map.make_read_only().unwrap()).unwrap();
    let mut view = EditorOverlay::from_overlay(overlay, vec![]).unwrap();
    view.apply_preferences(&UiPreferencesDto {
        language: crisp_ipc::UiLanguageDto::ZhCn,
        ..Default::default()
    });
    view.set_capture_intent(CaptureIntent::Recall { offset: 2 });
    assert_eq!(view.notice, "最近截图 #3 · 可编辑");
    view.set_capture_intent(CaptureIntent::QuickTranslate);
    assert!(view.notice.contains("翻译区域"));
    view.select_monitor();
    let crop = view.export(CaptureCommitAction::RunOcr).unwrap();
    let (send, wake) = mpsc::channel();
    let waker = Waker::new(move || {
        let _ = send.send(());
    });
    let mut ctx = cpui::Context::new(cpui::Theme::light());
    ctx.set_waker(waker.clone());
    let mut screen = cpui::Offscreen::new(150., 80., 1.).unwrap();
    view.start_translation(crop, waker).unwrap();
    while view.translation.pending() {
        wake.recv_timeout(Duration::from_secs(5)).unwrap();
        ctx.frame(&mut screen, &mut view);
    }
    assert_eq!(view.translation.blocks[0].translated, "hello");
    assert!(view.notice.starts_with("译文"));
    agent.join().unwrap();
}
