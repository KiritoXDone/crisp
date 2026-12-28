#![forbid(unsafe_code)]
mod managed;
pub mod overlay;
pub use managed::run as run_managed;

use cpui::{App, Options, Ui};

struct CrispApp {
    status: String,
}

impl Default for CrispApp {
    fn default() -> Self {
        Self {
            status: String::from("Ready"),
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
                    self.status = String::from("Screenshot capture coming soon.");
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
    let options = Options::new("Crisp")
        .size(800, 560)
        .min_size(560, 400)
        .centered();

    cpui::run(options, CrispApp::default())
}
