#![forbid(unsafe_code)]
pub mod editor;
pub mod history_view;
mod host;
pub mod interactive;
mod managed;
pub mod overlay;
pub mod pin;
#[cfg(target_os = "macos")]
mod probe;
pub use interactive::run_interactive_host;
pub use managed::run as run_managed;

use cpui::{App, Options, Ui};
use crisp_ipc::{CaptureMode, Message};
use std::{cell::Cell, rc::Rc};

struct CrispApp {
    status: String,
    action: Rc<Cell<Option<Message>>>,
}

impl Default for CrispApp {
    fn default() -> Self {
        Self {
            status: String::from("Ready"),
            action: Rc::default(),
        }
    }
}

impl App for CrispApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.column().w_fill().p(24).gap(14).children(|ui| {
            ui.heading("Crisp");
            ui.text("Lightweight screenshot and clipboard manager built with CPUI.")
                .muted();

            ui.row().gap(8).children(|ui| {
                if ui.button("Capture Screenshot").primary().clicked() {
                    self.action
                        .set(Some(Message::CaptureWithMode(CaptureMode::Region)));
                    ui.quit();
                }
                if ui.button("Clipboard History").clicked() {
                    self.action.set(Some(Message::HistoryOpen));
                    ui.quit();
                }
            });

            ui.text(format_args!("Status: {}", self.status)).muted();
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
        .size(800, 560)
        .min_size(560, 400)
        .centered();

    let app = CrispApp::default();
    let action = Rc::clone(&app.action);
    cpui::run(options, app)?;
    if let Some(message) = action.take() {
        let mut channel = crisp_ipc::connect()?;
        crisp_ipc::set_timeout(&channel, Some(std::time::Duration::from_secs(10)))?;
        let frame = crisp_ipc::Frame {
            request_id: 1,
            session_id: crisp_core::SessionId(0),
            message,
        };
        frame.write(&mut channel)?;
        let reply = crisp_ipc::Frame::read(&mut channel)?;
        if reply.request_id != frame.request_id
            || reply.session_id != frame.session_id
            || !matches!(reply.message, Message::StatusResponse(_))
        {
            return Err(std::io::Error::other("agent rejected request").into());
        }
    }
    Ok(())
}
