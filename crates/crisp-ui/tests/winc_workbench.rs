#![forbid(unsafe_code)]

use cpui::{App, Context, Offscreen, Theme, Ui};
use crisp_core::{Availability, EventId, PlatformCapabilities};
use crisp_ipc::{
    HistoryActionDto as Action, HistoryHitDto, HistoryOriginDto, Message, SettingsRequest,
    SyncControlRequest, TranslationSettingsDto, UiLanguageDto as Language, UiThemeDto as Preset,
};
use crisp_ui::{CrispApp, i18n, settings::SettingsView, shelf::Shelf, theme};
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
    fn point(&self, name: &str) -> (f32, f32) {
        let tree = self.ctx.accessibility();
        let bounds = tree
            .nodes
            .iter()
            .rev()
            .find(|(_, n)| n.label() == Some(name))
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
    let mut s = settings(580.);
    s.click("Rice Paper");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(p)) if p.theme==Preset::RicePaper)
    );
    s.click("Curved arrow");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(p)) if p.hidden_tools==["curve"])
    );
    s.click("Select");
    assert!(s.app.messages.is_empty());
    s.click("Show history as a card grid");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(p)) if p.history_card_layout)
    );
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
            "白板",
            "剪贴板历史",
            "暂存架",
            "拼图工作室",
            "设置",
            "授予录屏权限…",
        ]
    } else {
        [
            "Capture Region",
            "Recall Last",
            "Translate Screen",
            "Whiteboard",
            "Clipboard History",
            "Staging Shelf",
            "Collage Studio",
            "Settings",
            "Grant Screen Recording...",
        ]
    };
    let points = labels.map(|name| s.point(name));
    assert!(points[8].1 < points[0].1);
    for (a, b) in points[..4].iter().zip(&points[4..8]) {
        assert!(a.1 < b.1 && b.1 < 396.);
        assert!((a.0 - b.0).abs() < 1.);
    }
}

#[test]
fn shelf_capsule_uses_confirmed_items_and_only_collages_images() {
    let mut shelf = Shelf::default();
    shelf.set_state(vec![hit(1, "#f0a", false), hit(2, "Photo", true)]);
    let mut s = Screen::new(780., 94., panel(shelf, Shelf::show));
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
