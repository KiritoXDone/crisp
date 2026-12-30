#![forbid(unsafe_code)]
mod client;
pub mod collage_view;
mod drag;
pub mod draw_canvas;
pub mod editor;
pub mod history_view;
mod host;
pub mod hud;
pub mod i18n;
pub mod interactive;
mod managed;
pub mod overlay;
pub mod pin;
mod png_input;
#[cfg(target_os = "macos")]
mod probe;
pub mod settings;
pub mod shelf;
pub mod theme;
mod thumbnail;
pub mod trim_preview;
pub mod viewfinder;
pub use interactive::run_interactive_host;
pub use managed::run as run_managed;

use cpui::{App, AppControl, IconName, Options, Shortcut, Ui, Window};
use crisp_core::{Availability, PlatformCapabilities};
use crisp_ipc::{CaptureMode, ErrorCode, Message, UiPreferencesDto, UiThemeDto};
use crisp_platform::{Native, Platform};
use i18n::{Locale, t};
use settings::ScreenPermission;
use std::{
    io,
    sync::mpsc::{Receiver, TryRecvError},
};

fn locale(ui: &Ui<'_>) -> Locale {
    if ui.locale() == cpui::Locale::zh_cn() {
        Locale::ZhCn
    } else {
        Locale::En
    }
}

// CPUI integrates the system title bar on macOS. Windows and Linux use one row
// for navigation and its own caption buttons, without a second system bar.
const CLIENT_CAPTIONS: bool = cfg!(any(windows, target_os = "linux"));

// Auxiliary windows inherit their resolved theme from the interactive host.
fn palette(ui: &Ui<'_>) -> theme::WincPalette {
    theme::current(ui.theme())
}

fn icon_button(ui: &mut Ui<'_>, icon: IconName, label: &str, active: bool, disabled: bool) -> bool {
    let mut c = ui.theme();
    let p = palette(ui);
    if active {
        c.foreground = c.accent;
    }
    ui.with_theme(c, |ui| {
        ui.row()
            .rounded(6)
            .when(active, |s| s.bg(p.selected))
            .children(|ui| {
                ui.button(label)
                    .icon(theme::glyph(icon))
                    .icon_only()
                    .tooltip(label)
                    .small()
                    .ghost()
                    .disabled(disabled)
                    .clicked()
            })
    })
}

type StatusText = (&'static str, &'static str);
type Pending = Receiver<io::Result<Message>>;

/// Standalone command center. Requests run outside the CPUI frame loop.
pub struct CrispApp {
    capabilities: PlatformCapabilities,
    permission: ScreenPermission,
    preferences: UiPreferencesDto,
    preferences_reply: Option<Pending>,
    status: StatusText,
    queued: Option<Message>,
    pending: Option<Pending>,
}

impl CrispApp {
    pub fn new(capabilities: PlatformCapabilities) -> Self {
        Self {
            capabilities,
            permission: ScreenPermission::default(),
            preferences: UiPreferencesDto::default(),
            preferences_reply: None,
            status: ("正在连接代理…", "Connecting to the agent…"),
            queued: Some(Message::Ping),
            pending: None,
        }
    }

    fn actions(
        &mut self,
        ui: &mut Ui<'_>,
        title: &str,
        actions: [(&str, IconName, Shortcut, Message); 5],
    ) {
        let compact = ui.window_size().1 < 350.;
        let accent = ui.theme().accent;
        ui.text(title).font_semibold();
        ui.grid_cols(5).w_fill().gap(8).children(|ui| {
            for (label, icon, shortcut, message) in actions {
                let busy = self.queued.is_some() || self.pending.is_some();
                let capture = matches!(
                    message,
                    Message::CaptureWithMode(_)
                        | Message::CaptureSelectScroll
                        | Message::CaptureSelectRecord
                );
                let (clicked, area) = ui
                    .column()
                    .w_fill()
                    .items_center()
                    .p(if compact { 3 } else { 10 })
                    .gap(if compact { 2 } else { 8 })
                    .bg_surface()
                    .bordered()
                    .rounded_lg()
                    .hover(|s| s.border(1, accent))
                    .disabled(busy)
                    .children_with_response(|ui| {
                        let clicked = ui
                            .button(label)
                            .icon(icon)
                            .w_fill()
                            .ghost()
                            .when(compact, |b| b.small())
                            .when(capture, |b| b.primary())
                            .clicked();
                        theme::keycap(ui, &shortcut.to_string());
                        clicked
                    });
                if !busy && (clicked || area.clicked() || ui.shortcut_pressed(shortcut)) {
                    // Hide before dispatch so the launcher isn't captured.
                    if capture || matches!(message, Message::QuickTranslateCapture) {
                        ui.hide_window();
                    }
                    self.queued = Some(message);
                    self.status = ("正在打开…", "Opening…");
                    ui.waker().wake();
                }
            }
        });
    }

    fn poll(&mut self) -> Option<io::Result<Message>> {
        let reply = match self.pending.as_ref()?.try_recv() {
            Ok(reply) => reply,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(io::ErrorKind::BrokenPipe.into()),
        };
        self.pending = None;
        Some(reply)
    }
}

// Only close the launcher once the agent has accepted the action. Opening
// the shelf returns its contents instead of a process status.
fn launcher_status(reply: io::Result<Message>) -> Option<StatusText> {
    Some(match reply {
        Ok(Message::StatusResponse(_) | Message::ShelfState(_)) => return None,
        Ok(Message::Pong) => ("代理已连接", "Agent connected"),
        Ok(Message::Error(ErrorCode::PermissionDenied)) => (
            "请检查录屏权限",
            "Permission denied. Check screen capture access.",
        ),
        Ok(Message::Error(ErrorCode::Busy)) => (
            "另一操作正在进行，请稍后重试",
            "Another action is in progress. Try again shortly.",
        ),
        Ok(Message::Error(ErrorCode::Unsupported)) => (
            "当前系统或版本不支持此操作",
            "This action is unavailable on this system or build.",
        ),
        Ok(Message::Error(ErrorCode::InvalidRequest)) => {
            ("无法打开此项目", "The requested item could not be opened.")
        }
        Ok(Message::Error(_)) => ("操作失败，请重试", "The action failed. Try again."),
        Ok(_) => ("代理返回了意外响应", "Unexpected reply from the agent."),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            (
                "代理不可用，请运行 crisp agent 后重试",
                "Agent unavailable. Run “crisp agent” and try again.",
            )
        }
        Err(_) => (
            "无法连接代理，请检查 crisp status 后重试",
            "Could not reach the agent. Check “crisp status” and try again.",
        ),
    })
}

impl App for CrispApp {
    fn update(&mut self, app: &mut AppControl<'_>) {
        if app.windows().is_empty() {
            app.quit();
            return;
        }
        if let Some(message) = self.queued.take() {
            if message == Message::Ping {
                // A slow or older agent must not block actions on preference discovery.
                self.preferences_reply =
                    client::request_async(Message::UiPreferencesRequest, app.waker()).ok();
            }
            match client::request_async(message, app.waker()) {
                Ok(receiver) => self.pending = Some(receiver),
                Err(_) => {
                    self.status = (
                        "无法发送请求，请重试",
                        "Could not start the request. Try again.",
                    );
                    app.show_window(Window::MAIN);
                }
            }
        }
        if let Some(receiver) = &self.preferences_reply {
            match receiver.try_recv() {
                Err(TryRecvError::Empty) => {}
                result => {
                    self.preferences_reply = None;
                    if let Ok(Ok(Message::UiPreferencesState(prefs))) = result {
                        self.preferences = prefs;
                    }
                }
            }
        }
        if let Some(reply) = self.poll() {
            if let Some(status) = launcher_status(reply) {
                self.status = status;
                if !app.is_window_visible(Window::MAIN) {
                    app.show_window(Window::MAIN);
                }
            } else {
                app.quit();
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.permission
            .refresh(ui.window_focused(), &mut self.capabilities);
        theme::apply_theme(ui, self.preferences.theme);
        let l = i18n::apply_language(ui, self.preferences.language);
        let access = self.capabilities.screen_capture;
        let palette = theme::palette_for(self.preferences.theme, ui.theme().is_dark());
        let compact = ui.window_size().1 < 350.;
        ui.column().fill().gap(0).children(|ui| {
            theme::window_header(ui, IconName::Layers, "Crisp", "", |ui| {
                ui.badge(i18n::availability_label(l, access))
                    .icon(IconName::Monitor)
                    .when(access == Availability::Available, |b| b.success())
                    .when(access == Availability::NeedsPermission, |b| b.warning());
                if icon_button(
                    ui,
                    IconName::Refresh,
                    t(l, "刷新代理状态", "Refresh agent status"),
                    false,
                    self.pending.is_some() || self.queued.is_some(),
                ) {
                    self.queued = Some(Message::Ping);
                    self.status = ("正在连接代理…", "Connecting to the agent…");
                    ui.waker().wake();
                }
            });
            ui.scroll()
                .fill()
                .px(16)
                .pb(12)
                .gap(if compact { 4 } else { 12 })
                .children(|ui| {
                    if access == Availability::NeedsPermission {
                        let warning = ui.theme().warning;
                        ui.row()
                            .w_fill()
                            .items_center()
                            .gap(8)
                            .p(10)
                            .rounded_lg()
                            .bg(warning.alpha(0.12))
                            .border(1, warning.alpha(0.45))
                            .children(|ui| {
                                ui.icon(IconName::ShieldCheck).text_color(warning);
                                ui.text(t(
                                    l,
                                    "截屏需要录屏权限",
                                    "Screen recording access required",
                                ))
                                .w_fill();
                                self.permission.show(
                                    ui,
                                    access,
                                    t(l, "授予录屏权限…", "Grant Screen Recording..."),
                                );
                            });
                    }
                    // The agent owns Cmd/Ctrl+Alt+R and +L by default, even
                    // with the launcher focused. Keep those actions aligned.
                    let alt = |key| Shortcut::command(key).alt();
                    self.actions(
                        ui,
                        t(l, "截屏", "Capture"),
                        [
                            (
                                t(l, "区域截屏", "Capture Region"),
                                IconName::Crop,
                                alt('a'),
                                Message::CaptureWithMode(CaptureMode::Region),
                            ),
                            (
                                t(l, "最近截屏", "Recall Last"),
                                IconName::History,
                                Shortcut::command('r').shift(),
                                Message::CaptureRecall { offset: 0 },
                            ),
                            (
                                t(l, "屏幕翻译", "Translate Screen"),
                                IconName::Type,
                                alt('t'),
                                Message::QuickTranslateCapture,
                            ),
                            (
                                t(l, "滚动长截图", "Scroll Capture"),
                                IconName::ListOrdered,
                                alt('l'),
                                Message::CaptureSelectScroll,
                            ),
                            (
                                t(l, "区域录屏", "Record Region"),
                                IconName::Video,
                                alt('r'),
                                Message::CaptureSelectRecord,
                            ),
                        ],
                    );
                    self.actions(
                        ui,
                        t(l, "剪贴板与创作", "Clipboard & Studio"),
                        [
                            (
                                t(l, "剪贴板历史", "Clipboard History"),
                                IconName::Clipboard,
                                alt('v'),
                                Message::HistoryOpen,
                            ),
                            (
                                t(l, "暂存架", "Staging Shelf"),
                                IconName::Layers,
                                Shortcut::command('l').shift(),
                                Message::ShelfOpen,
                            ),
                            (
                                t(l, "拼图工作室", "Collage Studio"),
                                IconName::SplitView,
                                alt('g'),
                                Message::CollageOpen(vec![]),
                            ),
                            (
                                t(l, "白板", "Whiteboard"),
                                IconName::Brush,
                                alt('w'),
                                Message::FullScreenDrawOpen,
                            ),
                            (
                                t(l, "设置", "Settings"),
                                IconName::Settings,
                                alt(','),
                                Message::SettingsOpen,
                            ),
                        ],
                    );
                });
            let capture = format!(
                "{} · {}",
                t(l, "截屏", "Capture"),
                i18n::availability_label(l, access)
            );
            theme::status_bar(
                ui,
                palette,
                &[t(l, self.status.0, self.status.1)],
                &[&capture],
            );
        });
    }
}

pub fn run() -> Result<(), cpui::Error> {
    match std::env::var("CRISP_OVERLAY").as_deref() {
        Ok("verify-fixture") => return Ok(host::verify_fixture()?),
        Ok("capture") => return Ok(host::capture(false)?),
        Ok("verify") => return Ok(host::capture(true)?),
        Ok("receive") => return host::receive(false),
        Ok("verify-receive") => return host::receive(true),
        #[cfg(target_os = "macos")]
        Ok("probe") => return probe::run(),
        _ => {}
    }
    let options = Options::new("Crisp")
        .size(780, 366)
        .min_size(620, 320)
        .integrated_title_bar(true)
        .centered();
    cpui::run(options, CrispApp::new(Native.capabilities()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{Context, Offscreen, Theme};
    use crisp_core::Availability;

    fn launcher(access: Availability) -> CrispApp {
        let mut app = CrispApp::new(PlatformCapabilities {
            screen_capture: access,
            ..Default::default()
        });
        assert_eq!(app.queued.take(), Some(Message::Ping));
        app.preferences.language = crisp_ipc::UiLanguageDto::En;
        app.status = launcher_status(Ok(Message::Pong)).unwrap();
        app
    }

    #[test]
    fn launcher_routes_buttons_after_the_frame_without_calling_the_agent() {
        let mut screen = Offscreen::new(620., 260., 1.).unwrap();
        for (label, expected, hide) in [
            (
                "Capture Region",
                Message::CaptureWithMode(CaptureMode::Region),
                true,
            ),
            ("Recall Last", Message::CaptureRecall { offset: 0 }, false),
            ("Translate Screen", Message::QuickTranslateCapture, true),
            ("Whiteboard", Message::FullScreenDrawOpen, false),
            ("Scroll Capture", Message::CaptureSelectScroll, true),
            ("Record Region", Message::CaptureSelectRecord, true),
            ("Clipboard History", Message::HistoryOpen, false),
            ("Staging Shelf", Message::ShelfOpen, false),
            ("Collage Studio", Message::CollageOpen(vec![]), false),
            ("Settings", Message::SettingsOpen, false),
        ] {
            let mut app = launcher(Availability::Available);
            let mut ctx = Context::new(Theme::light());
            ctx.frame(&mut screen, &mut app);
            let tree = ctx.accessibility();
            let bounds = tree
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some(label))
                .unwrap()
                .1
                .bounds()
                .unwrap();
            ctx.input.pointer = Some((
                ((bounds.x0 + bounds.x1) / 2.) as f32,
                ((bounds.y0 + bounds.y1) / 2.) as f32,
            ));
            ctx.input.pressed = true;
            ctx.input.released = true;
            let output = ctx.frame(&mut screen, &mut app);
            assert_eq!(app.queued, Some(expected), "{label}");
            assert_eq!(output.hide_window, hide);
            assert!(app.pending.is_none());
        }
    }

    #[test]
    fn launcher_shows_permission_action_only_when_needed() {
        let mut screen = Offscreen::new(620., 260., 1.).unwrap();
        for access in [
            Availability::Available,
            Availability::NeedsPermission,
            Availability::Unsupported,
        ] {
            let mut app = launcher(access);
            let mut ctx = Context::new(Theme::light());
            ctx.frame(&mut screen, &mut app);
            let grant = ctx
                .accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("Grant Screen Recording..."));
            assert_eq!(grant, access == Availability::NeedsPermission);
            assert!(app.queued.is_none());
        }
    }

    #[test]
    fn launcher_preferences_are_independent_of_ping_and_actions() {
        let mut app = launcher(Availability::Available);
        let (sender, receiver) = std::sync::mpsc::channel();
        app.preferences_reply = Some(receiver);
        sender
            .send(Ok(Message::UiPreferencesState(UiPreferencesDto {
                theme: UiThemeDto::RicePaper,
                language: crisp_ipc::UiLanguageDto::ZhCn,
                ..Default::default()
            })))
            .unwrap();
        cpui::doctest::update(|control| app.update(control));
        let mut ctx = Context::new(Theme::dark());
        let mut screen = Offscreen::new(780., 420., 1.).unwrap();
        ctx.frame(&mut screen, &mut app);
        assert_eq!(ctx.locale(), cpui::Locale::zh_cn());
        assert_eq!(ctx.theme(), &theme::rice_paper());
        assert_eq!(app.status.1, "Agent connected");
        let r = Shortcut::command('r');
        let l = Shortcut::command('l');
        for (key, message) in [
            (r.shift(), Message::CaptureRecall { offset: 0 }),
            (l.shift(), Message::ShelfOpen),
            (r.alt(), Message::CaptureSelectRecord),
            (l.alt(), Message::CaptureSelectScroll),
        ] {
            ctx.input.push_shortcut(key);
            ctx.frame(&mut screen, &mut app);
            assert_eq!(app.queued.take(), Some(message));
        }
    }

    #[test]
    fn launcher_stays_responsive_and_allows_retry_after_a_missing_agent() {
        let mut app = launcher(Availability::Available);
        let (sender, receiver) = std::sync::mpsc::channel();
        app.pending = Some(receiver);
        assert!(app.poll().is_none());
        assert!(app.pending.is_some());
        sender.send(Err(io::ErrorKind::NotFound.into())).unwrap();
        cpui::doctest::update(|control| app.update(control));
        assert!(app.pending.is_none());
        assert!(app.status.1.contains("crisp agent"));
        assert!(launcher_status(Ok(Message::Error(ErrorCode::PermissionDenied))).is_some());
        assert!(launcher_status(Ok(Message::StatusResponse(Default::default()))).is_none());
        assert!(launcher_status(Ok(Message::ShelfState(vec![]))).is_none());
    }
}
