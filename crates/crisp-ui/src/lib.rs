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
use crisp_platform::{Native, Platform};
use std::{cell::Cell, rc::Rc};

struct CrispApp {
    status: String,
    capture: Rc<Cell<bool>>,
}

impl Default for CrispApp {
    fn default() -> Self {
        Self {
            status: String::from("Ready"),
            capture: Rc::default(),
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
                    let access = Native.capabilities().screen_capture;
                    if access == crisp_core::Availability::Available {
                        self.capture.set(true);
                        ui.quit();
                    } else {
                        self.status = format!("Screen capture: {access:?}");
                    }
                }
                if ui.button("Clipboard History").clicked() {
                    self.status = String::from("Clipboard history coming soon.");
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
    let capture = Rc::clone(&app.capture);
    cpui::run(options, app)?;
    if capture.get() {
        host::capture(false)?;
    }
    Ok(())
}
