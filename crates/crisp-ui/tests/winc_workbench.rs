#![forbid(unsafe_code)]

use cpui::{App, Context, Offscreen, Theme, Ui};
use crisp_core::{Availability, EventId, PlatformCapabilities};
use crisp_ipc::{
    HistoryActionDto as Action, HistoryHitDto, HistoryOriginDto, Message, SettingsRequest,
    SyncControlRequest, TranslationSettingsDto, UiLanguageDto as Language, UiThemeDto as Preset,
};
use crisp_ui::{
    CrispApp,
    collage_view::CollageView,
    draw_canvas::{DrawCanvas, InkTool},
    hud::Hud,
    i18n,
    settings::SettingsView,
    shelf::Shelf,
    theme,
};
use std::time::Duration;

fn hit(id: u64, text: &str, image: bool) -> HistoryHitDto {
    HistoryHitDto {
        event_id: EventId(id),
        origin: HistoryOriginDto::Clipboard,
        timestamp_ms: 1_735_689_600_000,
        source_app: Some("Paint".into()),
        preview_text: text.into(),
        format_names: vec!["public.text".into()],
        favorite: id == 1,
        pinned: false,
        use_count: 3,
        has_image: image,
        thumbnail_path: None,
        ocr_highlights: vec![],
    }
}

struct Panel<T> {
    view: T,
    show: fn(&mut T, &mut Ui<'_>) -> Option<Message>,
    messages: Vec<Message>,
    theme: Preset,
    language: Language,
}

impl<T: 'static> App for Panel<T> {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        theme::apply_theme(ui, self.theme);
        i18n::apply_language(ui, self.language);
        if let Some(message) = (self.show)(&mut self.view, ui) {
            self.messages.push(message);
        }
    }
}

struct Screen<A> {
    ctx: Context,
    target: Offscreen,
    app: A,
}

impl<A: App> Screen<A> {
    fn new(w: f32, h: f32, app: A) -> Self {
        let mut screen = Self {
            ctx: Context::new(Theme::light()),
            target: Offscreen::new(w, h, 1.).unwrap(),
            app,
        };
        screen.frame();
        screen
    }
    fn frame(&mut self) {
        assert!(self.ctx.frame(&mut self.target, &mut self.app).drawn);
    }
    #[cfg(unix)]
    fn has(&self, text: &str) -> bool {
        self.ctx
            .accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some(text) || n.value() == Some(text))
    }
    #[cfg(unix)]
    fn copied(&mut self, name: &str) -> Option<String> {
        self.ctx.input.pointer = Some(self.point(name));
        self.ctx.input.pressed = true;
        self.ctx.input.released = true;
        self.ctx.frame(&mut self.target, &mut self.app).clipboard
    }
    fn point(&self, name: &str) -> (f32, f32) {
        let tree = self.ctx.accessibility();
        let bounds = tree
            .nodes
            .iter()
            .rev()
            .find(|(_, n)| n.label() == Some(name) || n.value() == Some(name))
            .unwrap_or_else(|| {
                panic!(
                    "missing {name}: {:?}",
                    tree.nodes
                        .iter()
                        .filter_map(|(_, n)| n.label())
                        .collect::<Vec<_>>()
                )
            })
            .1
            .bounds()
            .unwrap();
        (
            ((bounds.x0 + bounds.x1) / 2.) as f32,
            ((bounds.y0 + bounds.y1) / 2.) as f32,
        )
    }
    fn click(&mut self, name: &str) {
        let (x, y) = self.point(name);
        let frame = self.target.snapshot();
        assert!(
            x >= 0. && x < frame.width as f32 && y >= 0. && y < frame.height as f32,
            "offscreen {name} at {x}, {y}"
        );
        self.ctx.input.pointer = Some((x, y));
        self.ctx.input.pressed = true;
        self.ctx.input.released = true;
        self.frame();
        self.frame();
    }
}

fn panel<T>(view: T, show: fn(&mut T, &mut Ui<'_>) -> Option<Message>) -> Panel<T> {
    Panel {
        view,
        show,
        messages: vec![],
        theme: Preset::Light,
        language: Language::En,
    }
}

fn settings(h: f32) -> Screen<Panel<SettingsView>> {
    let mut view = SettingsView::new(
        PlatformCapabilities {
            screen_capture: Availability::NeedsPermission,
            ..Default::default()
        },
        Duration::from_secs(25),
    );
    view.preferences.language = Language::En;
    Screen::new(780., h, panel(view, SettingsView::show))
}

#[test]
fn settings_navigate_six_sections_and_only_send_requested_changes() {
    let mut s = settings(1100.);
    s.click("Rice Paper");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(p)) if p.theme==Preset::RicePaper)
    );
    s.click("Shortcuts");
    assert_eq!(s.app.messages.pop(), Some(Message::HotkeysRequest));
    s.app.view.handle(Message::HotkeysState(Default::default()));
    s.frame();
    s.click("Curved arrow");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(p)) if p.hidden_tools==["show:curve"])
    );
    s.click("Select");
    assert!(s.app.messages.is_empty());
    assert!(
        !s.ctx
            .accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Show history as a card grid"))
    );
    s.click("Save PNG");
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p)) if p.hidden_tools==["show:curve","action:save"])
    );
    s.click("Reset toolbar");
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p)) if p.hidden_tools.is_empty())
    );
    s.click("Appearance");
    s.click("简体中文");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(p)) if p.language==Language::ZhCn)
    );
    assert_eq!(s.ctx.locale(), cpui::Locale::zh_cn());
    s.click("English");
    s.app.messages.clear();
    s.click("Shortcuts");
    s.click("Translation");
    s.click("Action rules");
    s.click("Load rules");
    s.click("Device sync");
    assert!(s.app.view.status.is_none());
    s.click("Refresh status");
    s.click("List peers");
    assert!(s.app.view.status.is_none());
    s.click("Permissions");
    for action in [
        "Open Screen Recording Settings",
        "Open Accessibility Settings",
    ] {
        assert!(s.point(action).0 > 184.);
    }
    assert_eq!(
        s.app.messages,
        [
            Message::HotkeysRequest,
            Message::TranslationStatus,
            Message::SettingsRequest(SettingsRequest::ListActionRules),
            Message::SyncControlRequest(SyncControlRequest::Status),
            Message::SyncControlRequest(SyncControlRequest::ListPeers),
        ]
    );
}

#[test]
fn provider_form_sends_only_configuration_references_and_handles_status_and_errors() {
    let mut s = settings(820.);
    s.click("Translation");
    assert_eq!(s.app.messages.pop(), Some(Message::TranslationStatus));
    let info = r#"{"config":{"provider":"apple","model":"override"},"providers":{"apple":"Available","openai":"NeedsPermission"},"pair":["en","zh"]}"#;
    s.app.view.handle(Message::TranslationInfo(info.into()));
    s.frame();
    assert_eq!(s.app.view.translation_info.as_deref(), Some(info));
    s.click("Refresh");
    assert_eq!(s.app.messages.pop(), Some(Message::TranslationStatus));
    s.click("openai");
    for (name, text) in [
        ("Endpoint", "https://service.test/v1"),
        ("Model", "test-model"),
        ("API key env name", "OPENAI_API_KEY"),
    ] {
        s.click(name);
        s.ctx.input.text.push_str(text);
        s.frame();
    }
    s.click("Save configuration");
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::TranslationConfig(TranslationSettingsDto {
            provider: Some("openai".into()),
            endpoint: Some("https://service.test/v1".into()),
            model: Some("test-model".into()),
            api_key_env: Some("OPENAI_API_KEY".into()),
            ..Default::default()
        }))
    );
    s.app
        .view
        .handle(Message::TranslationError("Provider unavailable".into()));
    s.frame();
    assert_eq!(s.app.view.notice, "Provider unavailable");
    s.click("Reset to defaults");
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::TranslationConfig(TranslationSettingsDto {
            reset: true,
            ..Default::default()
        }))
    );
    s.app.view.handle(Message::TranslationInfo("ready".into()));
    s.frame();
    assert_eq!(s.app.view.translation_info.as_deref(), Some("ready"));
    s.click("API key env name");
    s.ctx.input.text.push_str("sk-invalid-example");
    s.frame();
    s.click("Save configuration");
    assert!(s.app.messages.is_empty());
    assert!(!s.app.view.notice.is_empty());
}

#[test]
fn translation_file_and_pack_are_paths_and_cannot_share_an_env_reference() {
    let mut s = settings(820.);
    s.click("Translation");
    s.app.messages.clear();
    s.click("bergamot");
    let dir = std::env::temp_dir();
    let key = dir.join("crisp-test-key");
    let name = key.to_str().unwrap();
    let pack = dir.to_str().unwrap();
    for (field, value) in [("Pack directory", pack), ("Key file path", name)] {
        s.click(field);
        s.ctx.input.text.push_str(value);
        s.frame();
    }
    s.click("Save configuration");
    let config = Message::TranslationConfig(TranslationSettingsDto {
        provider: Some("bergamot".into()),
        pack_dir: Some(pack.into()),
        api_key_file: Some(name.into()),
        ..Default::default()
    });
    assert_eq!(s.app.messages.pop(), Some(config.clone()));
    let mut wire = vec![];
    crisp_ipc::Frame {
        request_id: 1,
        session_id: crisp_core::SessionId(7),
        message: config.clone(),
    }
    .write(&mut wire)
    .unwrap();
    assert_eq!(
        crisp_ipc::Frame::read(&mut wire.as_slice())
            .unwrap()
            .message,
        config
    );
    s.click("API key env name");
    s.ctx.input.text.push_str("EXAMPLE_KEY");
    s.frame();
    s.click("Save configuration");
    assert!(s.app.messages.is_empty());
    assert!(!s.app.view.notice.is_empty());
}

#[test]
fn launch_cards_are_visible_in_two_sections_with_a_permission_action() {
    let s = Screen::new(
        780.,
        420.,
        CrispApp::new(PlatformCapabilities {
            screen_capture: Availability::NeedsPermission,
            ..Default::default()
        }),
    );
    let labels = if s.ctx.locale() == cpui::Locale::zh_cn() {
        [
            "区域截屏",
            "最近截屏",
            "屏幕翻译",
            "滚动长截图",
            "区域录屏",
            "剪贴板历史",
            "暂存架",
            "拼图工作室",
            "白板",
            "设置",
            "授予录屏权限…",
        ]
    } else {
        [
            "Capture Region",
            "Recall Last",
            "Translate Screen",
            "Scroll Capture",
            "Record Region",
            "Clipboard History",
            "Staging Shelf",
            "Collage Studio",
            "Whiteboard",
            "Settings",
            "Grant Screen Recording...",
        ]
    };
    let points = labels.map(|name| s.point(name));
    assert!(points[10].1 < points[0].1);
    for (a, b) in points[..5].iter().zip(&points[5..10]) {
        assert!(a.1 < b.1 && b.1 < 396.);
        assert!((a.0 - b.0).abs() < 1.);
    }
}

#[test]
fn collage_sliders_accept_single_pixel_changes_and_switch_layout() {
    let mut s = Screen::new(
        980.,
        650.,
        panel(CollageView::default(), |view, ui| view.show(ui, 0)),
    );
    for label in ["Gap", "Padding", "Corner radius"] {
        let point = s.point(label);
        s.ctx.input.pointer = Some(point);
        s.ctx.input.pressed = true;
        s.ctx.input.down = true;
        s.frame();
        s.ctx.input.down = false;
        s.ctx.input.released = true;
        s.frame();
        s.ctx.input.push_key(cpui::Key::Right);
        s.frame();
    }
    let view = &s.app.view;
    assert_eq!([view.gap, view.padding, view.radius], [49; 3]);
    s.click("Bento");
    assert_eq!(
        s.app.view.layout,
        crisp_document::CollageLayout::BentoHeroLeft
    );
    s.click("Split first");
    assert_eq!(s.app.view.split, Some((2, false)));
    s.click("Vertical cuts");
    assert_eq!(s.app.view.split, Some((2, true)));
    s.click("Horizontal");
    assert!(s.app.view.split.is_none());
}

#[test]
fn shelf_capsule_uses_confirmed_items_and_only_collages_images() {
    let mut shelf = Shelf::default();
    shelf.set_state(vec![hit(1, "#f0a", false), hit(2, "Photo", true)]);
    let mut s = Screen::new(780., 112., panel(shelf, Shelf::show));
    s.click("Copy");
    s.click("Pin");
    s.click("Collage");
    s.click("Clear");
    assert_eq!(s.app.view.items().len(), 2);
    assert_eq!(
        s.app.messages,
        [
            Message::HistoryAction(Action::Paste {
                event_id: EventId(2),
                plain_text: false
            }),
            Message::HistoryAction(Action::TogglePin {
                event_id: EventId(2)
            }),
            Message::CollageOpen(vec![EventId(2)]),
            Message::ShelfClear,
        ]
    );
}

#[test]
fn recording_and_scroll_capsules_send_one_stop_and_ink_remains_local() {
    let hud = Hud::new(&Message::RecordStatus {
        active: true,
        frames: 120,
        duration_ms: 2000,
        output_path: None,
    })
    .unwrap();
    let mut s = Screen::new(704., 54., panel(hud, Hud::show));
    s.click("Arrow");
    assert_eq!(s.app.view.ink, Some(InkTool::Arrow));
    s.click("Turn off live ink");
    assert!(s.app.view.ink.is_none());
    s.click("Turn on live ink");
    assert_eq!(s.app.view.ink, Some(InkTool::Arrow));
    s.click("Trim");
    s.click("Start");
    s.ctx.input.text.push_str("100");
    s.frame();
    s.click("Stop");
    s.click("Stopping…");
    assert_eq!(
        s.app.messages,
        [Message::RecordStop {
            trim_start_ms: Some(100),
            trim_end_ms: None
        }]
    );
    let hud = Hud::new(&Message::ScrollCaptureStatus {
        active: true,
        frames: 6,
        height: 900,
        output_path: None,
    })
    .unwrap();
    let mut s = Screen::new(380., 54., panel(hud, Hud::show));
    s.click("Stop");
    assert_eq!(s.app.messages, [Message::ScrollCaptureStop]);
}

#[test]
fn hidden_trim_is_ignored_and_unfocused_fields_do_not_reactivate() {
    for start in ["invalid", "100"] {
        let hud = Hud::new(&Message::RecordStatus {
            active: true,
            frames: 120,
            duration_ms: 2000,
            output_path: None,
        })
        .unwrap();
        let mut s = Screen::new(704., 54., panel(hud, Hud::show));
        s.click("Trim");
        s.click("Start");
        s.ctx.input.text.push_str(start);
        s.frame();
        s.ctx.set_window_focused(false);
        assert!(!s.ctx.frame(&mut s.target, &mut s.app).focus_window);
        s.click("Trim");
        s.click("Stop");
        assert_eq!(
            s.app.messages,
            [Message::RecordStop {
                trim_start_ms: None,
                trim_end_ms: None
            }]
        );
    }
}

#[test]
fn canvas_capsule_preserves_each_strokes_color() {
    let mut s = Screen::new(800., 480., DrawCanvas::default());
    s.click("2 Whiteboard");
    s.click("Arrow");
    assert_eq!(s.app.tool, InkTool::Arrow);
    for (y, color) in [(40., "Blue"), (90., "Green")] {
        s.click(color);
        s.app.begin((30., y));
        s.app.extend((200., y));
        s.app.end();
        s.frame();
    }
    let pixels = &s.target.snapshot().pixels;
    assert_eq!(pixels[40 * 800 + 80], 0xff2388ed);
    assert_eq!(pixels[90 * 800 + 80], 0xff21b589);
    s.click("Undo");
    assert_eq!(s.app.stroke_count(), 1);
    s.click("Clear");
    assert_eq!(s.app.stroke_count(), 0);
}

#[cfg(unix)]
mod workbench {
    use super::*;
    use cpui::{Key, Shortcut};
    use crisp_core::{ClipboardProjectionMode, SessionId};
    use crisp_ipc::{
        Channel, ClipboardStatusDto, Frame, HistoryCursorDto, HistoryOrgRequest as Request,
        HistoryOrgResponse as Reply, HistorySearchResultsDto,
    };
    use crisp_ui::history_view::HistoryView;

    fn page(hits: Vec<HistoryHitDto>, next_cursor: Option<HistoryCursorDto>) -> Message {
        Message::HistorySearchResults(HistorySearchResultsDto {
            hits,
            next_cursor,
            total_events: 270,
            paused: false,
        })
    }

    fn history() -> (Channel, Panel<HistoryView>) {
        let (agent, client) = Channel::pair().unwrap();
        crisp_ipc::set_timeout(&agent, Some(Duration::from_secs(2))).unwrap();
        let mut view = HistoryView::new(&client, SessionId(9)).unwrap();
        let status = Frame::read(&agent).unwrap();
        view.handle(
            status.reply(Message::ClipboardStatusResponse(ClipboardStatusDto {
                smart_paste_owned: true,
                projection: ClipboardProjectionMode::ImageOnly,
                last_app: None,
                total_events: 270,
                paused: false,
            })),
        )
        .unwrap();
        let search = Frame::read(&agent).unwrap();
        view.handle(search.reply(page(
            vec![
                hit(1, "#f0a", false),
                hit(2, "微信截图", true),
                hit(3, "notes\nImportant", false),
                hit(4, "rgb(30, 192, 42)", false),
            ],
            None,
        )))
        .unwrap();
        view.organize(Request::QueueStatus).unwrap();
        let request = Frame::read(&agent).unwrap();
        view.handle(request.reply(Message::HistoryOrgResponse(Reply::Queue(vec![EventId(2)]))))
            .unwrap();
        (
            agent,
            panel(view, |view, ui| {
                view.show(ui).unwrap();
                None
            }),
        )
    }

    #[test]
    fn numbered_paste_skips_headers_and_uses_the_first_visible_item() {
        for cards in [false, true] {
            let (agent, mut app) = history();
            app.view.set_card_layout(cards);
            app.view.refresh().unwrap();
            let search = Frame::read(&agent).unwrap();
            let hits = (101..=130).map(|id| hit(id, "match", false)).collect();
            app.view.handle(search.reply(page(hits, None))).unwrap();
            let mut s = Screen::new(1100., 950., app);
            for plain_text in [false, true] {
                for (i, digit) in ('1'..='9').enumerate() {
                    let key = Shortcut::command(digit);
                    s.ctx
                        .input
                        .push_shortcut(if plain_text { key.shift() } else { key });
                    s.frame();
                    let request = Frame::read(&agent).unwrap();
                    assert_eq!(
                        request.message,
                        Message::HistoryAction(Action::Paste {
                            event_id: EventId(101 + i as u64),
                            plain_text
                        })
                    );
                    // Keep this page open for the next shortcut.
                    s.app
                        .view
                        .handle(request.reply(Message::Error(crisp_ipc::ErrorCode::Busy)))
                        .unwrap();
                }
            }
            s.ctx.input.pointer = Some((350., 330.));
            s.ctx.input.scroll = if cards { 130. } else { 76. };
            s.frame();
            s.ctx.input.push_shortcut(Shortcut::command('1'));
            s.frame();
            assert_eq!(
                Frame::read(&agent).unwrap().message,
                Message::HistoryAction(Action::Paste {
                    event_id: EventId(if cards { 103 } else { 102 }),
                    plain_text: false
                })
            );
        }
    }

    #[test]
    fn find_and_navigate_without_losing_the_edited_query() {
        let id = EventId(22);
        for (key, action) in [
            (
                Shortcut::new(Key::Enter),
                Action::Paste {
                    event_id: id,
                    plain_text: false,
                },
            ),
            (
                Shortcut::new(Key::Enter).shift(),
                Action::Paste {
                    event_id: id,
                    plain_text: true,
                },
            ),
            (Shortcut::command('p'), Action::TogglePin { event_id: id }),
            (
                Shortcut::command('d'),
                Action::ToggleFavorite { event_id: id },
            ),
        ] {
            let (agent, app) = history();
            let mut s = Screen::new(1100., 690., app);
            s.click("Tag & Folder");
            s.ctx.input.push_shortcut(Shortcut::command('f'));
            s.frame();
            s.ctx.input.text.push('图');
            s.frame();
            let search = Frame::read(&agent).unwrap();
            assert!(matches!(&search.message, Message::HistorySearch(q) if q.query == "图"));
            let hits = (21..=24).map(|id| hit(id, "图", false)).collect();
            s.app.view.handle(search.reply(page(hits, None))).unwrap();
            for k in [Key::Down, Key::Down, Key::Up] {
                s.ctx.input.push_key(k);
                s.frame();
            }
            assert_eq!(s.app.view.selected().unwrap().event_id, id);
            s.ctx.input.push_shortcut(key);
            s.frame();
            assert_eq!(
                Frame::read(&agent).unwrap().message,
                Message::HistoryAction(action)
            );
        }
    }

    #[test]
    fn editing_and_ime_take_precedence_over_deleting_an_entry() {
        for key in [Key::Backspace, Key::Delete] {
            let (agent, app) = history();
            let mut s = Screen::new(1100., 690., app);
            s.ctx.input.preedit = "图".into();
            s.ctx.input.push_key(Key::Escape);
            s.ctx.input.push_shortcut(Shortcut::command('1'));
            s.frame();
            assert!(!s.app.view.closed());
            s.ctx.input.preedit.clear();
            s.ctx.input.text.push('a');
            s.frame();
            let search = Frame::read(&agent).unwrap();
            assert!(matches!(&search.message, Message::HistorySearch(q) if q.query == "a"));
            s.app
                .view
                .handle(search.reply(page(vec![hit(2, "a", false)], None)))
                .unwrap();
            if key == Key::Delete {
                s.ctx.input.push_key(Key::Home);
                s.frame();
            }
            s.ctx.input.push_key(key);
            s.frame();
            let cleared = Frame::read(&agent).unwrap();
            assert!(matches!(&cleared.message, Message::HistorySearch(q) if q.query.is_empty()));
            s.app
                .view
                .handle(cleared.reply(page(vec![hit(3, "b", false)], None)))
                .unwrap();
            s.ctx.input.push_key(key);
            s.frame();
            assert_eq!(
                Frame::read(&agent).unwrap().message,
                Message::HistoryAction(Action::Delete {
                    event_id: EventId(3)
                })
            );
        }
    }

    #[test]
    fn floating_cards_and_scopes_follow_all_four_themes_in_both_languages() {
        for (preset, frame, card, elev) in [
            (Preset::Light, 0xffe9ebef, 0xfffbfbfc, 0xffffffff),
            (Preset::Dark, 0xff111318, 0xff181c23, 0xff1e232c),
            (Preset::RicePaper, 0xffeae4d6, 0xfffaf7f0, 0xfffcfaf5),
            (Preset::DistantHills, 0xff121818, 0xff192121, 0xff202a2a),
        ] {
            for lang in [Language::ZhCn, Language::En] {
                let (agent, mut app) = history();
                app.theme = preset;
                app.language = lang;
                app.view.set_card_layout(true);
                let mut s = Screen::new(920., 600., app);
                assert!(!s.app.view.history_card_layout());
                let [all, images, text, favorites, groups, organize, enqueue] =
                    if lang == Language::En {
                        [
                            "All",
                            "Images",
                            "Text",
                            "Favorites",
                            "Groups",
                            "Tag & Folder",
                            "Enqueue",
                        ]
                    } else {
                        [
                            "全部",
                            "图片",
                            "文本",
                            "收藏",
                            "分组",
                            "归档与标签",
                            "加入队列",
                        ]
                    };
                let pills = [all, images, text, favorites, groups].map(|name| s.point(name));
                assert!(
                    pills
                        .windows(2)
                        .all(|p| p[0].0 < p[1].0 && p[0].1 == p[1].1)
                );
                assert!(pills[4].0 < 424. && s.point(organize).0 > 750.);
                let pixels = &s.target.snapshot().pixels;
                for (x, color) in [
                    (3, frame),
                    (10, card),
                    (427, frame),
                    (435, card),
                    (917, frame),
                ] {
                    assert_eq!(pixels[480 * 920 + x], color, "{x} {lang:?}");
                }
                assert!(pixels.contains(&elev));
                assert!(pixels.contains(&0xff1ec02a));
                s.click(organize);
                s.click(enqueue);
                assert_eq!(
                    Frame::read(&agent).unwrap().message,
                    Message::HistoryOrgRequest(Request::QueueEnqueue(EventId(1)))
                );
            }
        }
    }

    fn with_hits(items: Vec<HistoryHitDto>) -> (Channel, Screen<Panel<HistoryView>>) {
        let (agent, mut app) = history();
        app.view.refresh().unwrap();
        let search = Frame::read(&agent).unwrap();
        app.view.handle(search.reply(page(items, None))).unwrap();
        (agent, Screen::new(920., 600., app))
    }

    #[test]
    fn feed_has_grouped_days_no_ids_and_only_the_active_count() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let mut today = hit(1, "current", false);
        today.timestamp_ms = now;
        let mut yesterday = hit(2, "yesterday", true);
        yesterday.timestamp_ms = now - 86_400_000;
        let earlier = hit(3, "first line\nsecond line", false);
        let items = vec![earlier, today, yesterday];
        let (agent, mut s) = with_hits(items.clone());
        assert!(s.has("270"));
        for name in ["Today", "Yesterday", "Earlier", "{ }"] {
            assert!(s.has(name), "{name}");
        }
        for name in [
            "#1",
            "#2",
            "#3",
            "Preview",
            "Formats & Info",
            "Organize",
            "Card grid",
            "Recall latest",
            "Pin file…",
            "Images & media",
            "Settings",
            "Words",
            "Semantic",
            "Substring",
            "Terminal path",
            "Image only",
        ] {
            assert!(!s.has(name), "{name}");
        }
        assert!(
            s.point("Today").1 < s.point("Yesterday").1
                && s.point("Yesterday").1 < s.point("Earlier").1
        );
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(1));
        s.click("Text");
        let request = Frame::read(&agent).unwrap();
        assert!(
            matches!(&request.message,Message::HistorySearch(query) if !query.substring && !query.favorites_only)
        );
        s.app.view.handle(request.reply(page(items, None))).unwrap();
        s.frame();
        assert!(!s.has("270") && s.has("2"));
        assert!(!s.has("Yesterday"));
        assert!(s.app.view.hits().iter().all(|h| !h.has_image));
        s.click("first line");
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(3));
    }

    #[test]
    fn transform_preview_is_explicit_and_rejects_stale_results() {
        use crisp_ipc::TextTransformKind as Tx;
        let (agent, mut s) = with_hits(vec![
            hit(7, "  hello\n world   ", false),
            hit(8, "next", false),
        ]);
        let event_id = EventId(7);
        assert!(s.has("Transform") && !s.has("Original"));
        s.click("Transform");
        for chip in [
            "Original",
            "Format JSON",
            "Trim",
            "Single line",
            "URL encode",
            "URL decode",
            "Base64",
            "Decode B64",
            "UPPER",
            "lower",
        ] {
            assert!(s.has(chip), "{chip}");
        }
        assert!(s.app.view.organization().transformed.is_none());
        s.click("Single line");
        assert!(s.has("hello world") && s.has("Paste result ↵"));
        s.click("Original");
        assert!(s.app.view.organization().transformed.is_none());
        s.click("UPPER");
        let read = Frame::read(&agent).unwrap();
        assert_eq!(
            read.message,
            Message::HistoryOrgRequest(Request::ApplyTransform {
                event_id,
                transform: Tx::Uppercase
            })
        );
        s.click("Original");
        s.app
            .view
            .handle(read.reply(Message::HistoryOrgResponse(Reply::Transformed {
                event_id,
                preview: "late".into(),
            })))
            .unwrap();
        assert!(s.app.view.organization().transformed.is_none());
        s.click("Trim");
        let read = Frame::read(&agent).unwrap();
        s.ctx.input.push_key(Key::Down);
        s.frame();
        s.app
            .view
            .handle(read.reply(Message::HistoryOrgResponse(Reply::Transformed {
                event_id,
                preview: "late".into(),
            })))
            .unwrap();
        assert!(s.app.view.organization().transformed.is_none());
        assert!(s.has("Paste ↵") && !s.has("Original"));
        s.ctx.input.push_key(Key::Up);
        s.frame();
        s.click("Transform");
        s.click("Trim");
        let read = Frame::read(&agent).unwrap();
        assert_eq!(
            read.message,
            Message::HistoryOrgRequest(Request::ApplyTransform {
                event_id,
                transform: Tx::Trim
            })
        );
        s.ctx.input.push_key(Key::Enter);
        s.frame();
        assert!(!s.app.view.closed());
        s.app
            .view
            .handle(read.reply(Message::HistoryOrgResponse(Reply::Transformed {
                event_id,
                preview: "hello\n world".into(),
            })))
            .unwrap();
        s.frame();
        assert_eq!(
            s.app.view.selected().unwrap().preview_text,
            "  hello\n world   "
        );
        assert!(s.has("Paste result ↵"));
        s.ctx.input.push_key(Key::Enter);
        assert_eq!(
            s.ctx.frame(&mut s.target, &mut s.app).clipboard.as_deref(),
            Some("hello\n world")
        );
        assert!(s.app.view.closed());
    }

    #[test]
    fn json_is_verbatim_until_requested_and_can_be_copied_in_chinese() {
        let (agent, mut app) = history();
        app.language = Language::ZhCn;
        app.view.refresh().unwrap();
        let request = Frame::read(&agent).unwrap();
        let raw = r#"{"name":"截图"}"#;
        app.view
            .handle(request.reply(page(vec![hit(42, raw, false)], None)))
            .unwrap();
        let mut s = Screen::new(760., 480., app);
        assert!(s.has(raw));
        s.click("文本处理");
        assert!(s.has(raw));
        s.click("格式化 JSON");
        let request = Frame::read(&agent).unwrap();
        assert!(matches!(
            request.message,
            Message::HistoryOrgRequest(Request::ApplyTransform {
                event_id: EventId(42),
                transform: crisp_ipc::TextTransformKind::JsonPretty
            })
        ));
        let formatted = "{\n  \"name\": \"截图\"\n}";
        s.app
            .view
            .handle(
                request.reply(Message::HistoryOrgResponse(Reply::Transformed {
                    event_id: EventId(42),
                    preview: formatted.into(),
                })),
            )
            .unwrap();
        s.frame();
        assert_eq!(s.copied("粘贴处理结果 ↵").as_deref(), Some(formatted));
        assert!(s.app.view.closed());
        assert_eq!(s.app.view.hits()[0].preview_text, raw);
    }

    #[test]
    fn adaptive_actions_copy_rgb_ocr_and_native_text_without_crossing_item_types() {
        let (agent, app) = history();
        let mut s = Screen::new(760., 480., app);
        assert!(!s.has("Stage") && !s.has("Transform") && !s.has("Copy path"));
        for (label, fmt) in [
            ("HEX", crisp_ui::editor::ColorFormat::Hex),
            ("RGB", crisp_ui::editor::ColorFormat::Rgb),
            ("HSL", crisp_ui::editor::ColorFormat::Hsl),
            ("OKLCH", crisp_ui::editor::ColorFormat::Oklch),
        ] {
            assert_eq!(s.copied(label), Some(fmt.format([255, 0, 170])));
            s.frame();
        }
        s.ctx.input.push_shortcut(Shortcut::new(Key::Enter).shift());
        assert_eq!(
            s.ctx.frame(&mut s.target, &mut s.app).clipboard.as_deref(),
            Some("rgb(255, 0, 170)")
        );
        assert!(!s.app.view.closed());
        s.click("Paste HEX ↵");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::Paste {
                event_id: EventId(1),
                plain_text: false
            })
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ocr.png");
        thumbnail_file(&path, [19, 39, 232], 120);
        let mut photo = hit(8, "Shot", true);
        photo.thumbnail_path = Some(path.to_str().unwrap().to_string());
        for text in ["first", "第二行"] {
            photo.ocr_highlights.push(crisp_ipc::OcrHighlightDto {
                text: text.into(),
                x: 0.1,
                y: 0.2,
                w: 0.2,
                h: 0.1,
                confidence: 0.9,
            });
        }
        let (agent, mut s) = with_hits(vec![
            photo,
            hit(9, "no matches", true),
            hit(10, "text", false),
        ]);
        assert!(s.has("Image thumbnail") && s.target.snapshot().pixels.contains(&0xff1327e8));
        assert!(s.has("Pin") && s.has("Stage") && s.has("Copy path") && !s.has("Transform"));
        s.click("第二行");
        assert!(s.has("Show all matches"));
        s.click("Show all matches");
        assert_eq!(s.copied("Copy OCR").as_deref(), Some("first\n第二行"));
        s.frame();
        assert!(s.has("OCR text copied"));
        assert_eq!(s.copied("Copy text ⇧↵").as_deref(), Some("first\n第二行"));
        s.frame();
        s.ctx.input.push_shortcut(Shortcut::new(Key::Enter).shift());
        assert_eq!(
            s.ctx.frame(&mut s.target, &mut s.app).clipboard.as_deref(),
            Some("first\n第二行")
        );
        s.app.view.move_selection(1);
        s.frame();
        assert!(s.has("Paste ↵") && !s.has("Copy text ⇧↵") && !s.has("Plain text ⇧↵"));
        s.app.view.move_selection(1);
        s.frame();
        assert!(!s.has("Pin") && !s.has("Copy path") && s.has("Transform") && s.has("Stage"));
        s.click("Plain text ⇧↵");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::Paste {
                event_id: EventId(10),
                plain_text: true
            })
        );
    }

    #[test]
    fn folder_and_tag_filters_reset_in_one_click_and_escape_dismisses_popover_first() {
        let (agent, mut app) = history();
        app.view.organize(Request::ListFolders).unwrap();
        let request = Frame::read(&agent).unwrap();
        app.view
            .handle(
                request.reply(Message::HistoryOrgResponse(Reply::Folders(vec![
                    crisp_ipc::FolderDto {
                        id: 5,
                        parent_id: None,
                        name: "Design".into(),
                    },
                ]))),
            )
            .unwrap();
        let mut s = Screen::new(760., 480., app);
        s.click("Groups");
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        assert!(!s.app.view.closed());
        s.click("Groups");
        s.click("Design");
        let request = Frame::read(&agent).unwrap();
        assert!(matches!(&request.message,Message::HistorySearch(q) if q.folder_id==Some(5)));
        s.app
            .view
            .handle(request.reply(page(vec![], None)))
            .unwrap();
        s.click("Design ×");
        let request = Frame::read(&agent).unwrap();
        assert!(
            matches!(&request.message,Message::HistorySearch(q) if q.folder_id.is_none() && q.tag.is_none())
        );
        s.app
            .view
            .handle(request.reply(page(vec![], None)))
            .unwrap();
        s.click("Groups");
        s.click("Folder or tag name");
        s.ctx.input.text.push_str("OCR");
        s.frame();
        s.click("Filter by name");
        let request = Frame::read(&agent).unwrap();
        assert!(
            matches!(&request.message,Message::HistorySearch(q) if q.tag.as_deref()==Some("OCR"))
        );
        s.app
            .view
            .handle(request.reply(page(vec![], None)))
            .unwrap();
        s.click("OCR ×");
        assert!(
            matches!(Frame::read(&agent).unwrap().message,Message::HistorySearch(q) if q.tag.is_none())
        );
    }

    #[test]
    fn queue_pill_filters_members_and_snippet_group_supports_removal() {
        let (agent, app) = history();
        let mut s = Screen::new(920., 600., app);
        s.click("Groups");
        s.click("Paste queue · 1");
        let request = Frame::read(&agent).unwrap();
        s.app
            .view
            .handle(request.reply(page(vec![hit(1, "no", false), hit(2, "yes", true)], None)))
            .unwrap();
        s.frame();
        assert_eq!(s.app.view.hits().len(), 1);
        assert!(s.has("yes") && s.has("Paste next") && s.has("Clear queue"));
        s.click("Paste queue ×");
        let request = Frame::read(&agent).unwrap();
        s.app
            .view
            .handle(request.reply(page(vec![], None)))
            .unwrap();
        s.click("Groups");
        s.click("Snippets");
        let request = Frame::read(&agent).unwrap();
        assert_eq!(
            request.message,
            Message::HistoryOrgRequest(Request::ListSnippets)
        );
        s.app
            .view
            .handle(
                request.reply(Message::HistoryOrgResponse(Reply::Snippets(vec![
                    crisp_ipc::SnippetDto {
                        event_id: EventId(16),
                        shortcut: "sig".into(),
                        preview: "regards".into(),
                    },
                ]))),
            )
            .unwrap();
        s.frame();
        assert!(s.has("Snippets ×") && s.has("sig") && s.has("Paste ↵"));
        s.click("Remove snippet");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryOrgRequest(Request::RemoveSnippet(EventId(16)))
        );
    }

    #[test]
    fn empty_fts_offers_one_shot_fallback_then_restores_word_search() {
        for semantic in [true, false] {
            let (agent, app) = history();
            let mut s = Screen::new(920., 600., app);
            s.ctx.input.text.push_str("剪贴板");
            s.frame();
            let request = Frame::read(&agent).unwrap();
            assert!(matches!(&request.message,Message::HistorySearch(q) if !q.substring));
            s.app
                .view
                .handle(request.reply(page(vec![], None)))
                .unwrap();
            s.frame();
            s.click(if semantic {
                "Try semantic"
            } else {
                "Try substring"
            });
            let req = Frame::read(&agent).unwrap();
            if semantic {
                assert!(
                    matches!(&req.message,Message::HistoryOrgRequest(Request::SemanticSearch{query,..}) if query=="剪贴板")
                );
            } else {
                assert!(matches!(&req.message,Message::HistorySearch(q) if q.substring));
            }
            s.ctx.input.push_key(Key::Escape);
            s.frame();
            assert_eq!(
                Frame::read(&agent).unwrap().message,
                Message::HistorySearchCancel
            );
            assert!(
                matches!(Frame::read(&agent).unwrap().message,Message::HistorySearch(q) if !q.substring && q.query.is_empty())
            );
        }
    }

    #[test]
    fn history_centers_search_in_the_draggable_title_row() {
        assert!(HistoryView::options().integrated_title_bar);
        for left in [0., 80.] {
            let (_agent, app) = history();
            let mut s = Screen::new(920., 600., app);
            s.ctx
                .set_title_bar_insets(cpui::TitleBarInsets::new(left, 0., 28.));
            s.frame();
            let (x, y) = s.point("Search clipboard, OCR text, or code…");
            let (px, py) = s.point("Pause history");
            assert!((x - 460.).abs() < 35. && px > 850.);
            assert!((y - py).abs() < 2. && y < 28.);
            for (point, drag) in [((x, y), false), ((px, py), false), ((400., 3.), true)] {
                s.ctx.input.pointer = Some(point);
                s.ctx.input.pressed = true;
                s.ctx.input.down = true;
                s.frame();
                s.ctx.input.pointer = Some((point.0 + 5., point.1));
                assert_eq!(s.ctx.frame(&mut s.target, &mut s.app).drag_window, drag);
                s.ctx.input.down = false;
                s.ctx.input.released = true;
                s.frame();
            }
        }
    }

    #[test]
    fn status_and_header_toggle_monitor_and_escape_collapses_details() {
        let (agent, app) = history();
        let mut s = Screen::new(920., 600., app);
        s.click("Active · 270 entries");
        let request = Frame::read(&agent).unwrap();
        assert_eq!(
            request.message,
            Message::HistoryAction(Action::SetPaused(true))
        );
        s.app
            .view
            .handle(request.reply(Message::HistoryActionResult(
                crisp_ipc::HistoryActionResultDto {
                    ok: true,
                    paused: true,
                    message: "stopped".into(),
                },
            )))
            .unwrap();
        s.frame();
        assert!(s.has("stopped"));
        s.click("Resume history");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::SetPaused(false))
        );
        s.click("Info");
        for detail in [
            Request::GetFormats(EventId(1)),
            Request::GetTimeline(EventId(1)),
        ] {
            assert_eq!(
                Frame::read(&agent).unwrap().message,
                Message::HistoryOrgRequest(detail)
            );
        }
        assert!(s.has("Provenance timeline") && s.has("HEX"));
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        assert!(!s.app.view.closed() && !s.has("Provenance timeline"));
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        assert!(s.app.view.closed());
    }

    #[test]
    fn failed_image_page_does_not_trigger_a_retry_on_each_frame() {
        let (agent, app) = history();
        let mut s = Screen::new(1100., 690., app);
        s.click("Images");
        let request = Frame::read(&agent).unwrap();
        let cursor = HistoryCursorDto {
            quality: 1,
            uses: 3,
            recency: 5,
            id: EventId(9),
        };
        s.app
            .view
            .handle(request.reply(page(vec![], Some(cursor))))
            .unwrap();
        s.frame();
        let more = Frame::read(&agent).unwrap();
        s.app
            .view
            .handle(more.reply(Message::Error(crisp_ipc::ErrorCode::Busy)))
            .unwrap();
        s.frame();
        s.frame();
        s.click("Favorites");
        assert!(
            matches!(Frame::read(&agent).unwrap().message,Message::HistorySearch(q) if q.favorites_only)
        );
    }

    #[test]
    fn image_pages_keep_exact_cursors_and_inspector_requests_follow_selection() {
        let (agent, app) = history();
        let mut s = Screen::new(900., 500., app);
        s.click("Images");
        let request = Frame::read(&agent).unwrap();
        assert!(
            matches!(&request.message,Message::HistorySearch(q) if q.cursor.is_none() && !q.favorites_only)
        );
        let cursor = HistoryCursorDto {
            quality: 1,
            uses: 3,
            recency: 5,
            id: EventId(9),
        };
        s.app
            .view
            .handle(request.reply(page(vec![hit(1, "Text only", false)], Some(cursor))))
            .unwrap();
        s.frame();
        let more = Frame::read(&agent).unwrap();
        assert!(matches!(&more.message,Message::HistorySearch(q) if q.cursor==Some(cursor)));
        s.app
            .view
            .handle(more.reply(page(
                vec![hit(2, "Photo", true), hit(3, "More text", false)],
                None,
            )))
            .unwrap();
        s.frame();
        assert_eq!(s.app.view.hits().len(), 1);
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(2));
        s.click("Info");
        for detail in [
            Request::GetFormats(EventId(2)),
            Request::GetTimeline(EventId(2)),
        ] {
            assert_eq!(
                Frame::read(&agent).unwrap().message,
                Message::HistoryOrgRequest(detail)
            );
        }
        s.click("Favorites");
        assert!(
            matches!(Frame::read(&agent).unwrap().message,Message::HistorySearch(q) if q.favorites_only)
        );
        s.click("Groups");
        s.click("Snippets");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistorySearchCancel
        );
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryOrgRequest(Request::ListSnippets)
        );
    }
}

#[test]
fn sync_route_controls_are_bilingual_and_confirmation_is_bound_to_the_prompt() {
    use crisp_ipc::{
        SyncControlRequest as Request, SyncControlResponse as Reply, SyncPeerDto,
        SyncProbeRouteDto, SyncRouteDto, SyncRoutePeerDto, SyncRouteSourceDto as Source,
    };
    let id = "ab".repeat(32);
    let lan = "10.10.0.5:41738";
    let tail = "100.68.0.5:41738";
    for zh in [false, true] {
        let mut s = settings(950.);
        let label = |cn: &'static str, en: &'static str| if zh { cn } else { en };
        if zh {
            s.click("简体中文");
        }
        s.app.messages.clear();
        s.click(label("设备同步", "Device sync"));
        s.click(label("启用同步", "Enable sync"));
        assert_eq!(
            s.app.messages.pop(),
            Some(Message::SyncControlRequest(Request::SetEnabled(true)))
        );
        s.app
            .view
            .handle(Message::SyncControlResponse(Reply::RouteStatus {
                enabled: true,
                device_id_hex: "cd".repeat(32),
                listen_addrs: vec!["192.168.0.10:41738".into(), "100.100.0.10:41738".into()],
                paired_count: 1,
                tailscale_available: true,
            }));
        s.frame();
        s.click(label("接受配对", "Accept pairing"));
        assert_eq!(
            s.app.messages.pop(),
            Some(Message::SyncControlRequest(Request::Pair {
                address: "listen".into()
            }))
        );
        s.app
            .view
            .handle(Message::SyncControlResponse(Reply::PairingChallenge {
                peer_id_hex: id.clone(),
                sas: "012345".into(),
                challenge_id: "ab".repeat(8),
            }));
        s.frame();
        assert!(s.app.messages.is_empty());
        s.click(label("数字相同，确认", "Codes match"));
        assert_eq!(
            s.app.messages.pop(),
            Some(Message::SyncControlRequest(Request::ConfirmSas {
                address: "ab".repeat(8),
                accepted: true
            }))
        );
        s.app
            .view
            .handle(Message::SyncControlResponse(Reply::RoutePeers(vec![
                SyncRoutePeerDto {
                    peer: SyncPeerDto {
                        device_id_hex: id.clone(),
                        name: "Desktop".into(),
                        address: lan.into(),
                        via_tailscale: false,
                        online: true,
                        paired: true,
                    },
                    routes: vec![
                        SyncRouteDto {
                            address: lan.into(),
                            via_tailscale: false,
                            active: true,
                            source: Source::Paired,
                        },
                        SyncRouteDto {
                            address: tail.into(),
                            via_tailscale: true,
                            active: false,
                            source: Source::Learned,
                        },
                    ],
                },
            ])));
        s.frame();
        s.click(label("测试路由", "Probe"));
        assert_eq!(
            s.app.messages.pop(),
            Some(Message::SyncControlRequest(Request::ProbePeer(id.clone())))
        );
        s.app
            .view
            .handle(Message::SyncControlResponse(Reply::ProbeResult {
                device_id_hex: id.clone(),
                selected_address: Some(tail.into()),
                selected_via_tailscale: Some(true),
                routes: vec![
                    SyncProbeRouteDto {
                        address: lan.into(),
                        via_tailscale: false,
                        reachable: false,
                        rtt_ms: None,
                        error: Some("timeout".into()),
                    },
                    SyncProbeRouteDto {
                        address: tail.into(),
                        via_tailscale: true,
                        reachable: true,
                        rtt_ms: Some(6),
                        error: None,
                    },
                ],
            }));
        s.frame();
        let routes = &s.app.view.peers[0].routes;
        assert!(!routes[0].active && routes[1].active);
        s.click(label("取消配对", "Unpair"));
        assert_eq!(
            s.app.messages.pop(),
            Some(Message::SyncControlRequest(Request::Unpair(id.clone())))
        );
        s.app
            .view
            .handle(Message::SyncControlResponse(Reply::Ack("unpaired".into())));
        s.frame();
        assert!(s.app.view.peers.is_empty());
        s.click(label("停用同步", "Disable sync"));
        assert_eq!(
            s.app.messages.pop(),
            Some(Message::SyncControlRequest(Request::SetEnabled(false)))
        );
        s.app
            .view
            .handle(Message::SyncControlResponse(Reply::Ack("disabled".into())));
        s.frame();
        assert!(s.point(label("启用同步", "Enable sync")).0 > 184.);
    }
}

fn thumbnail_file(file: &std::path::Path, pixel: [u8; 3], width: u32) {
    let mut encoder = png::Encoder::new(std::fs::File::create(file).unwrap(), width, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixel.repeat(width as usize))
        .unwrap();
}

#[test]
fn shelf_thumbnail_is_a_file_drag_and_pin_target_and_drops_stale_bitmaps() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("preview.png");
    thumbnail_file(&file, [19, 39, 232], 1024);
    let mut item = hit(17, "Staged photo", true);
    item.thumbnail_path = Some(file.to_str().unwrap().into());
    let mut shelf = Shelf::default();
    shelf.set_state(vec![
        item.clone(),
        hit(18, "hello", false),
        hit(19, "#fa32c7", false),
    ]);
    let mut s = Screen::new(780., 112., panel(shelf, Shelf::show));
    assert!(s.target.snapshot().pixels.contains(&0xff1327e8));
    assert!(s.target.snapshot().pixels.contains(&0xfffa32c7));
    s.click("Image thumbnail");
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::HistoryAction(Action::TogglePin {
            event_id: item.event_id
        }))
    );
    #[cfg(not(target_os = "linux"))]
    {
        let (x, y) = s.point("Image thumbnail");
        s.ctx.input.pointer = Some((x, y));
        s.ctx.input.down = true;
        s.ctx.input.pressed = true;
        s.frame();
        s.ctx.input.pointer = Some((x + 26., y));
        let out = s.ctx.frame(&mut s.target, &mut s.app);
        assert_eq!(
            out.drag_out.unwrap().as_files(),
            std::slice::from_ref(&file)
        );
        s.ctx.input.down = false;
        s.ctx.input.released = true;
        s.frame();
        assert!(s.app.messages.is_empty());
    }
    std::fs::remove_file(&file).unwrap();
    s.app.view.set_state(vec![item.clone()]);
    s.frame();
    assert!(s.target.snapshot().pixels.contains(&0xff1327e8));
    s.app.view.set_state(vec![]);
    s.app.view.set_state(vec![item.clone()]);
    s.frame();
    assert!(!s.target.snapshot().pixels.contains(&0xff1327e8));
    let second = dir.path().join("new.png");
    thumbnail_file(&second, [19, 39, 232], 1);
    item.thumbnail_path = Some(second.to_str().unwrap().into());
    s.app.view.set_state(vec![item]);
    s.frame();
    assert!(s.target.snapshot().pixels.contains(&0xff1327e8));
    std::fs::remove_file(&second).unwrap();
    s.ctx.input.push_key(cpui::Key::Escape);
    assert!(s.ctx.frame(&mut s.target, &mut s.app).close_window);
    s.frame();
    assert!(!s.target.snapshot().pixels.contains(&0xff1327e8));
}

#[test]
fn thumbnail_loader_rejects_non_files_oversized_edges_and_long_valid_png_prefixes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("preview.png");
    for kind in 0..4 {
        thumbnail_file(&file, [19, 39, 232], if kind == 1 { 1025 } else { 2 });
        if kind == 2 {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&file)
                .unwrap()
                .set_len((4 << 20) + 1)
                .unwrap();
        } else if kind == 3 {
            std::fs::write(&file, b"bad PNG").unwrap();
        }
        let path = if kind == 0 { dir.path() } else { &file };
        let mut item = hit(1, "invalid", true);
        item.thumbnail_path = Some(path.to_str().unwrap().into());
        let mut shelf = Shelf::default();
        shelf.set_state(vec![item]);
        let s = Screen::new(780., 112., panel(shelf, Shelf::show));
        assert!(!s.target.snapshot().pixels.contains(&0xff1327e8));
        assert!(
            s.ctx
                .accessibility()
                .nodes
                .iter()
                .all(|(_, node)| node.label() != Some("Image thumbnail"))
        );
    }
}

#[test]
fn integrated_headers_reserve_native_controls_and_keep_a_draggable_strip() {
    assert!(SettingsView::options().integrated_title_bar);
    assert!(CollageView::options().integrated_title_bar);
    let mut s = settings(620.);
    s.ctx
        .set_title_bar_insets(cpui::TitleBarInsets::new(80., 0., 36.));
    s.frame();
    assert!(s.point("Settings").1 > 36.);
    assert!(
        s.ctx
            .accessibility()
            .nodes
            .iter()
            .any(|(_, n)| (n.label() == Some("Appearance & Language")
                || n.value() == Some("Appearance & Language"))
                && n.bounds().is_some_and(|b| b.y0 < 36. && b.x0 >= 184.))
    );
    s.ctx.input.pointer = Some((400., 8.));
    s.ctx.input.pressed = true;
    s.ctx.input.down = true;
    s.frame();
    s.ctx.input.pointer = Some((412., 8.));
    assert!(s.ctx.frame(&mut s.target, &mut s.app).drag_window);
}

#[test]
fn global_shortcuts_capture_only_valid_chords_and_report_registration_errors() {
    use cpui::{Key, Shortcut};
    use crisp_ipc::{HotkeyActionDto as Action, HotkeysStateDto};
    let mut s = settings(720.);
    s.click("Shortcuts");
    assert_eq!(s.app.messages.pop(), Some(Message::HotkeysRequest));
    s.app.view.handle(Message::HotkeysState(HotkeysStateDto {
        bindings: vec![],
        errors: vec!["Scroll Capture already registered".into()],
    }));
    s.frame();
    assert!(s.point("Scroll Capture already registered").0 > 184.);
    s.click("Record shortcut for Scroll Capture");
    s.ctx.input.push_shortcut(Shortcut::new('x'));
    s.frame();
    s.ctx.input.push_key(Key::Escape);
    s.frame();
    s.ctx.input.push_shortcut(Shortcut::new(Key::F4));
    s.frame();
    assert!(s.app.messages.is_empty());
    s.click("Record shortcut for Scroll Capture");
    s.ctx.input.push_shortcut(Shortcut::command('a').shift());
    s.frame();
    let Some(Message::HotkeysUpdate(bindings)) = s.app.messages.pop() else {
        panic!()
    };
    assert_eq!(bindings.len(), 6);
    assert_eq!(bindings[3].action, Action::ScrollCapture);
    assert_eq!(
        bindings[3].shortcut.as_deref(),
        Some(if cfg!(target_os = "macos") {
            "Cmd+Shift+A"
        } else {
            "Ctrl+Shift+A"
        })
    );
    s.frame();
    s.click("Clear Scroll Capture");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::HotkeysUpdate(b)) if b[3].shortcut.is_none())
    );
    s.click("Record shortcut for Record Region");
    s.ctx.input.push_shortcut(Shortcut::new(Key::F12));
    s.frame();
    assert!(
        matches!(s.app.messages.pop(), Some(Message::HotkeysUpdate(b)) if b[4].shortcut.as_deref()==Some("F12"))
    );
    s.click("Reset defaults");
    let Some(Message::HotkeysUpdate(bindings)) = s.app.messages.pop() else {
        panic!()
    };
    for (b, key) in bindings.iter().zip(['A', 'S', 'V']) {
        assert!(
            b.shortcut
                .as_ref()
                .unwrap()
                .ends_with(&format!("+Alt+{key}"))
        );
    }
    assert!(bindings[3..].iter().all(|b| b.shortcut.is_none()));
}

#[test]
fn countdown_pause_and_resume_follow_agent_state_independently_of_live_ink() {
    use crisp_ui::hud::Job;
    let state = |paused, countdown_secs, duration_ms| Message::RecordPausedState {
        paused,
        countdown_secs,
        duration_ms,
    };
    let hud = Hud::new(&state(false, 3, 0)).unwrap();
    let mut s = Screen::new(hud.options().size.0, 54., panel(hud, Hud::show));
    s.point("Starting in 3s…");
    s.click("Pause");
    assert!(s.app.messages.is_empty());
    s.app.view.update(&state(false, 0, 1000));
    s.frame();
    s.click("Arrow");
    s.click("Pause");
    s.click("Pause");
    assert_eq!(s.app.messages, [Message::RecordPause]);
    s.app.view.update(&state(true, 0, 1350));
    s.app.view.update(&Message::RecordStatus {
        active: true,
        frames: 99,
        duration_ms: 2900,
        output_path: None,
    });
    s.frame();
    assert_eq!(s.app.view.job, Job::Recording { duration_ms: 1350 });
    assert_eq!(s.app.view.ink, Some(InkTool::Arrow));
    s.point("Paused");
    s.point("00:01.3");
    s.click("Fade after 2.6 s");
    assert!(!s.app.view.fade);
    s.click("Resume");
    assert_eq!(
        s.app.messages,
        [Message::RecordPause, Message::RecordResume]
    );
    s.app.view.update(&state(false, 0, 1350));
    s.frame();
    assert!(!s.app.view.paused);
}
