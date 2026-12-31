//! The vision worker sees only the secure export of the selected region.
//! A reply belongs to the editor that owns its receiver, even across reopens.
use super::*;
use crate::vision_prompt::TranslationPrompt;
use cpui::{Ui, Waker};
use crisp_ipc::{Message, OcrHighlightDto, TranslatedBlockDto};
use std::sync::mpsc::{Receiver, TryRecvError};

struct Pending {
    reply: Receiver<io::Result<Message>>,
    crop: Option<PreparedCommit>,
    qr_only: bool,
}

#[derive(Default)]
pub(super) struct Translation {
    pending: Option<Pending>,
    pub(super) choice: Option<TranslationPrompt>,
    codes: Vec<crisp_ipc::QrDto>,
    pub(super) blocks: Vec<TranslatedBlockDto>,
}

impl Translation {
    pub(super) fn pending(&self) -> bool {
        self.pending.is_some() || self.choice.is_some()
    }
}

// Default to the other side of the English and Simplified Chinese pair.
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

    pub(crate) fn start_analysis(
        &mut self,
        crop: PreparedCommit,
        waker: Waker,
        qr_only: bool,
    ) -> io::Result<()> {
        if (!qr_only && self.intent != CaptureIntent::QuickTranslate)
            || self.selection() != Some(crop.dto.crop)
            || (qr_only && self.recognition_region().is_none())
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
        let message = if qr_only {
            Message::QrFile(path)
        } else {
            Message::OcrFile(path)
        };
        let reply = crate::client::request_async(message, waker)?;
        self.translation.pending = Some(Pending {
            reply,
            crop: Some(crop),
            qr_only,
        });
        self.notice = if qr_only {
            i18n::t(self.locale, "正在识别二维码…", "Scanning QR codes…")
        } else {
            i18n::t(self.locale, "正在识别选中文字…", "Reading selected text…")
        }
        .into();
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
        let qr_only = pending.qr_only;
        let reading = self
            .translation
            .pending
            .take()
            .is_some_and(|job| job.crop.is_some());
        match reply {
            Ok(Message::VisionResponse(result)) if qr_only => {
                self.translation.codes = result.qrs;
                if self.translation.codes.is_empty() {
                    self.notice =
                        i18n::t(self.locale, "未识别到二维码", "No QR codes found").into();
                } else {
                    self.notice.clear();
                    ui.open_dialog("capture-qr");
                }
            }
            _ if qr_only => {
                self.notice = i18n::t(
                    self.locale,
                    "二维码识别失败，请重试",
                    "QR scan failed. Try again.",
                )
                .into();
            }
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
                self.send_translation(translation_request(result.spans), ui.waker());
            }
            Ok(Message::TranslationChoiceRequired(input)) if !reading => {
                self.notice.clear();
                self.translation.choice = Some(TranslationPrompt::service(input));
            }
            Ok(Message::TranslationPackRequired(input)) if !reading => {
                self.notice.clear();
                self.translation.choice = Some(TranslationPrompt::install(input));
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

    pub(super) fn translation_dialog(&mut self, ui: &mut Ui<'_>) {
        if let Some(message) =
            crate::vision_prompt::translation(ui, self.locale, &mut self.translation.choice)
        {
            self.send_translation(message, ui.waker());
        }
    }

    fn send_translation(&mut self, message: Message, waker: Waker) {
        match crate::client::request_async(message, waker) {
            Ok(reply) => {
                self.translation.pending = Some(Pending {
                    reply,
                    crop: None,
                    qr_only: false,
                });
                self.notice = i18n::t(self.locale, "正在翻译…", "Translating…").into();
            }
            Err(e) => self.notice = e.to_string(),
        }
    }

    pub(super) fn qr_dialog(&mut self, ui: &mut Ui<'_>) {
        if self.translation.codes.is_empty() {
            return;
        }
        let lang = self.locale;
        ui.dialog("capture-qr")
            .title(i18n::t(
                lang,
                "二维码 · 点击复制",
                "QR codes · click to copy",
            ))
            .children(|ui| {
                ui.scroll().w_fill().max_h(260).gap(6).children(|ui| {
                    for code in &self.translation.codes {
                        if ui
                            .button(&code.summary)
                            .icon(cpui::IconName::Copy)
                            .w_fill()
                            .clicked()
                        {
                            ui.copy_text(&code.raw);
                            ui.close_dialog("capture-qr");
                            self.notice =
                                i18n::t(lang, "已复制二维码内容", "QR content copied").into();
                        }
                    }
                });
            });
        if !ui.is_dialog_open("capture-qr") {
            self.translation.codes.clear();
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
fn translation_and_qr_send_only_the_crop_and_only_translation_sends_text() {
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
                spans: vec![span.clone()],
                target_lang: "en".into(),
                side_by_side: false,
            }
        );
        let input = crisp_ipc::TranslationInputDto {
            spans: vec![span],
            target_lang: "en".into(),
            side_by_side: false,
        };
        translate
            .reply(Message::TranslationChoiceRequired(input.clone()))
            .write(&channel)
            .unwrap();
        let channel = listener.accept().unwrap();
        let translate = Frame::read(&channel).unwrap();
        assert_eq!(
            translate.message,
            Message::TranslateFirst {
                input,
                choice: crisp_ipc::FirstTranslationChoice::Bilibili,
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
        let channel = listener.accept().unwrap();
        let qr = Frame::read(&channel).unwrap();
        let Message::QrFile(ref path) = qr.message else {
            panic!()
        };
        assert!(Path::new(path).is_file());
        qr.reply(Message::VisionResponse(VisionResponseDto {
            job_id: 10,
            spans: vec![],
            qrs: vec![crisp_ipc::QrDto {
                kind: "Text".into(),
                raw: "Crisp QR".into(),
                summary: "Crisp QR".into(),
                x: 0.,
                y: 0.,
                w: 1.,
                h: 1.,
            }],
            pii_boxes: vec![],
            markdown_table: None,
        }))
        .write(&channel)
        .unwrap();
        path.clone()
    });

    let mut desc = crisp_ipc::probe::descriptor(crisp_core::Generation(1));
    (desc.width, desc.height, desc.stride, desc.byte_len) = (640, 400, 2560, 1024000);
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
    let mut screen = cpui::Offscreen::new(640., 400., 1.).unwrap();
    view.start_analysis(crop, waker.clone(), false).unwrap();
    while view.translation.pending() {
        wake.recv_timeout(Duration::from_secs(5)).unwrap();
        ctx.frame(&mut screen, &mut view);
        if view.translation.choice.is_some() {
            ctx.frame(&mut screen, &mut view);
            let button = ctx
                .accessibility()
                .nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.label() == Some("使用 B 站"))
                        .then(|| node.bounds())
                        .flatten()
                })
                .expect("first translation choice");
            ctx.input.pointer = Some((
                ((button.x0 + button.x1) / 2.) as f32,
                ((button.y0 + button.y1) / 2.) as f32,
            ));
            ctx.input.pressed = true;
            ctx.input.released = true;
            ctx.frame(&mut screen, &mut view);
            assert!(view.translation.choice.is_none());
        }
    }
    assert_eq!(view.translation.blocks[0].translated, "hello");
    assert!(view.notice.starts_with("译文"));
    view.set_capture_intent(CaptureIntent::Standard);
    let crop = view.export(CaptureCommitAction::RunOcr).unwrap();
    view.start_analysis(crop, waker, true).unwrap();
    while view.translation.pending() {
        wake.recv_timeout(Duration::from_secs(5)).unwrap();
        ctx.frame(&mut screen, &mut view);
    }
    assert_eq!(view.translation.codes[0].raw, "Crisp QR");
    assert!(view.translation.blocks.is_empty());
    assert!(!Path::new(&agent.join().unwrap()).exists());
}
