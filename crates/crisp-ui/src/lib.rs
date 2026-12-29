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
pub use interactive::run_interactive_host;
pub use managed::run as run_managed;

use cpui::{App, AppControl, Options, Ui, Window};
use crisp_core::PlatformCapabilities;
use crisp_ipc::{CaptureMode, ErrorCode, Message};
use crisp_platform::{Native, Platform};
use settings::{ScreenPermission, availability_label};
use std::{
    io,
    sync::mpsc::{Receiver, TryRecvError},
};

struct CrispApp {
    capabilities: PlatformCapabilities,
    permission: ScreenPermission,
    status: &'static str,
    queued: Option<Message>,
    pending: Option<Receiver<io::Result<Message>>>,
}

impl CrispApp {
    fn new(capabilities: PlatformCapabilities) -> Self {
        Self {
            capabilities,
            permission: ScreenPermission::default(),
            status: "Connecting to the agent…",
            queued: Some(Message::Ping),
            pending: None,
        }
    }

    fn actions(&mut self, ui: &mut Ui<'_>, title: &str, actions: [(&str, Message); 4]) {
        ui.text(title).font_semibold();
        ui.row().w_fill().gap(8).children(|ui| {
            for (label, message) in actions {
                if ui
                    .button(label)
                    .w_fill()
                    .when(matches!(message, Message::CaptureWithMode(_)), |b| {
                        b.primary()
                    })
                    .disabled(self.queued.is_some() || self.pending.is_some())
                    .clicked()
                {
                    // Dispatch on the next wake so the launcher is already
                    // hidden when the agent takes a screenshot.
                    if matches!(
                        message,
                        Message::CaptureWithMode(_) | Message::QuickTranslateCapture
                    ) {
                        ui.hide_window();
                    }
                    self.queued = Some(message);
                    self.status = "Opening…";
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
fn launcher_status(reply: io::Result<Message>) -> Option<&'static str> {
    Some(match reply {
        Ok(Message::StatusResponse(_) | Message::ShelfState(_)) => return None,
        Ok(Message::Pong) => "Agent connected",
        Ok(Message::Error(ErrorCode::PermissionDenied)) => {
            "Permission denied. Check screen capture access."
        }
        Ok(Message::Error(ErrorCode::Busy)) => "Another action is in progress. Try again shortly.",
        Ok(Message::Error(ErrorCode::Unsupported)) => {
            "This action is unavailable on this system or build."
        }
        Ok(Message::Error(ErrorCode::InvalidRequest)) => "The requested item could not be opened.",
        Ok(Message::Error(_)) => "The action failed. Try again.",
        Ok(_) => "Unexpected reply from the agent.",
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            "Agent unavailable. Run “crisp agent” and try again."
        }
        Err(_) => "Could not reach the agent. Check “crisp status” and try again.",
    })
}

impl App for CrispApp {
    fn update(&mut self, app: &mut AppControl<'_>) {
        if app.windows().is_empty() {
            app.quit();
            return;
        }
        if let Some(message) = self.queued.take() {
            match client::request_async(message, app.waker()) {
                Ok(receiver) => self.pending = Some(receiver),
                Err(_) => {
                    self.status = "Could not start the request. Try again.";
                    app.show_window(Window::MAIN);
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
        let access = self.capabilities.screen_capture;
        ui.scroll().fill().p(22).gap(12).children(|ui| {
            ui.heading("Crisp");
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text("Screen capture").muted();
                ui.badge(availability_label(access));
                self.permission
                    .show(ui, access, "Grant Screen Recording...");
            });
            self.actions(
                ui,
                "Capture",
                [
                    (
                        "Capture Region",
                        Message::CaptureWithMode(CaptureMode::Region),
                    ),
                    ("Recall Last", Message::CaptureRecall { offset: 0 }),
                    ("Translate Screen", Message::QuickTranslateCapture),
                    ("Whiteboard", Message::FullScreenDrawOpen),
                ],
            );
            self.actions(
                ui,
                "Clipboard & Studio",
                [
                    ("Clipboard History", Message::HistoryOpen),
                    ("Staging Shelf", Message::ShelfOpen),
                    ("Collage Studio", Message::CollageOpen(vec![])),
                    ("Settings", Message::SettingsOpen),
                ],
            );
            ui.text(self.status).w_fill().muted();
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
        .size(680, 276)
        .min_size(620, 260)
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
    fn launcher_stays_responsive_and_allows_retry_after_a_missing_agent() {
        let mut app = launcher(Availability::Available);
        let (sender, receiver) = std::sync::mpsc::channel();
        app.pending = Some(receiver);
        assert!(app.poll().is_none());
        assert!(app.pending.is_some());
        sender.send(Err(io::ErrorKind::NotFound.into())).unwrap();
        cpui::doctest::update(|control| app.update(control));
        assert!(app.pending.is_none());
        assert!(app.status.contains("crisp agent"));
        assert!(launcher_status(Ok(Message::Error(ErrorCode::PermissionDenied))).is_some());
        assert!(launcher_status(Ok(Message::StatusResponse(Default::default()))).is_none());
        assert!(launcher_status(Ok(Message::ShelfState(vec![]))).is_none());
    }
}
