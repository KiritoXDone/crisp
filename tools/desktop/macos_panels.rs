// Built only by macos_panels.py. No resident agent, system hotkeys or clipboard.
use cpui::{App, Frame, Rect, Ui};
use crisp_core::{EventId, Generation, Rational, SessionId};
use crisp_ipc::{
    CaptureCommitAction, HotkeyActionDto, HotkeyBindingDto, HotkeysStateDto, Message, PiiBoxDto,
    UiLanguageDto, UiPreferencesDto, UiThemeDto,
};
use crisp_ui::{
    editor::{EditorOutcome, EditorOverlay, Tool},
    history_view::HistoryView,
    overlay::Overlay,
    settings::SettingsView,
};
use std::time::Duration;

mod appkit {
    unsafe extern "C" {
        fn crisp_test_guard_panel();
    }

    pub fn guard() {
        // SAFETY: called on the main thread before CPUI presents its NSPanel.
        unsafe { crisp_test_guard_panel() };
    }
}

struct Settings(SettingsView);

impl App for Settings {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        appkit::guard();
        if let Some(Message::HotkeysRequest) = self.0.show(ui) {
            self.0.handle(Message::HotkeysState(HotkeysStateDto {
                bindings: [
                    HotkeyActionDto::CaptureRegion,
                    HotkeyActionDto::CaptureFullDisplay,
                    HotkeyActionDto::ClipboardHistory,
                    HotkeyActionDto::ScrollCapture,
                    HotkeyActionDto::RecordRegion,
                ]
                .map(|action| HotkeyBindingDto {
                    action,
                    shortcut: Some(format!("Cmd+Alt+{}", action.default_letter().unwrap())),
                })
                .into(),
                errors: Vec::new(),
            }));
            ui.request_repaint();
        }
    }
}

// The peer is one end of an in-process socket pair. A double click must
// request the full record once. Never connect this test to a live agent.
struct History {
    view: HistoryView,
    peer: crisp_ipc::Channel,
    copied: bool,
}

impl App for History {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        use crisp_ipc::{Frame, HistoryActionDto, HistoryActionResultDto};
        appkit::guard();
        crisp_ui::theme::apply_theme(ui, UiThemeDto::Light);
        crisp_ui::i18n::apply_language(ui, UiLanguageDto::ZhCn);
        self.view.show(ui).unwrap();
        ui.release_keyboard();
        assert!(!self.view.closed());
        // show() and read() run sequentially on this thread, so a request
        // is either fully written to the local socket or absent.
        match Frame::read(&self.peer) {
            Ok(request) => {
                assert!(
                    std::path::Path::new("selection.png").is_file(),
                    "single click must not copy"
                );
                assert!(!self.copied);
                let event_id = EventId(2);
                assert_eq!(self.view.selected().unwrap().event_id, event_id);
                assert_eq!(
                    request.message,
                    Message::HistoryAction(HistoryActionDto::Copy { event_id })
                );
                self.view
                    .handle(
                        request.reply(Message::HistoryActionResult(HistoryActionResultDto {
                            ok: true,
                            paused: false,
                            message: String::new(),
                        })),
                    )
                    .unwrap();
                self.copied = true;
                std::fs::write("copy-2", []).unwrap();
                ui.request_repaint();
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(error) => panic!("unexpected history request: {error}"),
        }
    }
}

fn history() -> Result<(), cpui::Error> {
    use crisp_ipc::{
        Channel, ClipboardStatusDto, Frame, HistoryHitDto, HistoryOriginDto,
        HistorySearchResultsDto,
    };
    let (peer, client) = Channel::pair().unwrap();
    peer.set_nonblocking(true).unwrap();
    let mut view = HistoryView::new(&client, SessionId(1)).unwrap();
    let status = Frame::read(&peer).unwrap();
    let search = Frame::read(&peer).unwrap();
    assert_eq!(status.message, Message::ClipboardStatusRequest);
    assert!(matches!(search.message, Message::HistorySearch(_)));
    let hits: Vec<_> = [
        "周五下午两点，三楼会议室讨论新版设计。",
        "https://example.org/design/review",
        "#3067CA",
        "cargo test --workspace --locked",
        "设计笔记 · 交互细节",
        "会议纪要.md",
        "Capture once. Paste anywhere.",
        "更新快捷键后重新打开剪贴板",
        "~/Desktop/Crisp",
        "结算清单 · 十二月",
        "rgb(46, 165, 139)",
        "明天上午十点前发送修改稿",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, line)| HistoryHitDto {
        event_id: EventId(i as u64 + 1),
        origin: HistoryOriginDto::Clipboard,
        timestamp_ms: 1,
        source_app: None,
        preview_text: line.into(),
        format_names: vec!["public.utf8-plain-text".into()],
        favorite: i == 4,
        pinned: false,
        use_count: 0,
        has_image: false,
        thumbnail_path: None,
        ocr_highlights: vec![],
    })
    .collect();
    let total_events = hits.len() as u64;
    view.handle(
        status.reply(Message::ClipboardStatusResponse(ClipboardStatusDto {
            total_events,
            paused: false,
            smart_paste_owned: false,
            projection: Default::default(),
            last_app: None,
        })),
    )
    .unwrap();
    view.handle(
        search.reply(Message::HistorySearchResults(HistorySearchResultsDto {
            hits,
            total_events,
            paused: false,
            next_cursor: None,
        })),
    )
    .unwrap();
    let mut options = HistoryView::options().nonactivating().click_through(true);
    options.centered = false;
    options.initial_hover = false;
    assert!(!options.focused && options.nonactivating);
    cpui::run(
        options,
        History {
            view,
            peer,
            copied: false,
        },
    )
}

struct Editor {
    view: EditorOverlay,
    layers: usize,
    modes: Vec<Tool>,
}

impl App for Editor {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        appkit::guard();
        self.view.ui(ui);
        // Only view-local NSEvents are allowed, even when a text field is open.
        ui.release_keyboard();
        let tool = self.view.tool();
        if self.modes.last() != Some(&tool) {
            self.modes.push(tool);
        }
        if let Some(outcome) = self.view.take_outcome() {
            assert_eq!(outcome, EditorOutcome::AutoRedactPii);
            assert_eq!(self.layers, 3, "unexpected scan before the shield click");
            assert_eq!(
                self.modes,
                [
                    Tool::Select,
                    Tool::RedactBox,
                    Tool::Mosaic,
                    Tool::GaussianBlur,
                    Tool::RedactBox
                ]
            );
            // Known boxes from a full-image detector. One misses the crop,
            // one crosses its left edge, and the third is entirely inside.
            let boxes = [0., 0.125, 0.5].map(|x| PiiBoxDto {
                kind: "email".into(),
                preserved_label: None,
                x,
                y: 0.5,
                w: 0.125,
                h: 0.0625,
            });
            assert_eq!(self.view.auto_redact(&boxes).unwrap(), 2);
            ui.request_repaint();
        }
        let count = self.view.document().layers().len();
        if count != self.layers {
            eprintln!(
                "editor {:?} · {:?} · {count} layers",
                self.view.tool(),
                self.view.selection()
            );
            if count == 5 {
                let file = self
                    .view
                    .export(CaptureCommitAction::SavePng(None))
                    .unwrap();
                std::fs::copy(
                    file.dto.sanitized_png_path.as_ref().unwrap(),
                    "sanitized.png",
                )
                .unwrap();
            }
            self.layers = count;
        }
    }

    fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
        self.view.paint(tag, frame, rect);
    }
}

fn editor() -> Result<(), cpui::Error> {
    let mut d = crisp_ipc::probe::descriptor(Generation(1));
    d.scale = Rational::new(2, 1).unwrap();
    d.width = 1920;
    d.height = 1280;
    d.stride = d.width * 4;
    d.byte_len = u64::from(d.stride * d.height);
    let mut pixels = memmap2::MmapMut::map_anon(d.validate().unwrap()).unwrap();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        *pixel = [0x75, 0x54, 0x37, 0xff];
    }
    let source = Overlay::from_mapping(d, pixels.make_read_only().unwrap()).unwrap();
    let mut view = EditorOverlay::from_overlay(source, vec![]).unwrap();
    view.apply_preferences(&UiPreferencesDto {
        theme: UiThemeDto::Light,
        language: UiLanguageDto::ZhCn,
        ..Default::default()
    });
    let mut options = view.options().click_through(true);
    options.position = None;
    options.centered = false;
    options.initial_hover = false;
    assert!(!options.focused && options.nonactivating);
    cpui::run(
        options,
        Editor {
            view,
            layers: 0,
            modes: Vec::new(),
        },
    )
}

fn main() -> Result<(), cpui::Error> {
    let mut view = SettingsView::new(Default::default(), Duration::from_secs(25));
    view.preferences.language = UiLanguageDto::ZhCn;
    view.preferences.theme = match std::env::args().nth(1).as_deref() {
        Some("editor") => return editor(),
        Some("history") => return history(),
        Some("light") => UiThemeDto::Light,
        Some("dark") => UiThemeDto::Dark,
        Some("rice-paper") => UiThemeDto::RicePaper,
        Some("distant-hills") => UiThemeDto::DistantHills,
        _ => panic!("expected a theme"),
    };
    let mut options = SettingsView::options().nonactivating().click_through(true);
    // The guard positions the hidden panel. Do not re-center it at first paint.
    options.centered = false;
    assert!(!options.focused && options.nonactivating);
    cpui::run(options, Settings(view))
}
