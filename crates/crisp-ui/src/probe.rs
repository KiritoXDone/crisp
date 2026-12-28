//! Signed-bundle smoke probe. Commands on stdin open and close the same real
//! CPUI host. The fixture does not read the user's screen.
use crate::overlay::Overlay;
use cpui::{App, AppControl, Frame, Options, Rect, Ui, Window};
use crisp_platform::{Native, Platform, host_status};
use std::{
    io::{self, BufRead, Write},
    sync::mpsc::{self, Receiver},
};

#[derive(Default)]
struct Probe {
    input: Option<Receiver<String>>,
    scene: Option<Overlay>,
    frame_size: (usize, usize),
    waiting: bool,
}

impl Probe {
    fn report(&self, phase: &str) {
        let front = Native.frontmost().ok().flatten().map_or(0, |app| app.pid);
        let status = host_status().expect("AppKit main thread");
        let (width, height) = self.frame_size;
        println!(
            "{phase} accessory={} panel={} asleep={} front={front} width={width} height={height} encoding={:?}",
            status.accessory, status.panel, status.asleep, status.encoding
        );
        let _ = io::stdout().flush();
    }
}

impl App for Probe {
    fn update(&mut self, app: &mut AppControl<'_>) {
        if self.input.is_none() {
            let (tx, rx) = mpsc::channel();
            self.input = Some(rx);
            let waker = app.waker();
            std::thread::spawn(move || {
                for command in io::stdin().lock().lines().map_while(Result::ok) {
                    if tx.send(command).is_err() {
                        return;
                    }
                    waker.wake();
                }
                let _ = tx.send("quit".into());
                waker.wake();
            });
            println!(
                "capture={:?} displays={:?}",
                Native.capabilities().screen_capture,
                Native.displays()
            );
            self.report("ready");
        }
        if self.waiting && self.scene.is_none() && app.windows().is_empty() {
            self.waiting = false;
            self.report("closed");
        }
        if let Some(rx) = &self.input
            && let Ok(command) = rx.try_recv()
        {
            match command.as_str() {
                "open" | "p3" if self.scene.is_none() => {
                    let Some(d) = Native
                        .displays()
                        .ok()
                        .and_then(|all| all.into_iter().find(|d| d.is_primary))
                    else {
                        eprintln!("no primary monitor");
                        app.quit();
                        return;
                    };
                    let mut desc = crisp_ipc::probe::descriptor(crisp_core::Generation(1));
                    desc.scale = d.scale;
                    if command == "p3" {
                        desc.color_space = crisp_core::ColorSpaceRef::DisplayP3;
                    }
                    let Ok(mut scene) = Overlay::fixture_for(desc) else {
                        eprintln!("5K mapping failed");
                        app.quit();
                        return;
                    };
                    scene.select((128., 96.), (4223., 2399.));
                    scene.segment((280., 420.), (410., 465.));
                    let options = scene.options();
                    self.scene = Some(scene);
                    self.frame_size = (0, 0);
                    app.open_window(Window::named("probe"), options);
                    println!("opening");
                }
                "status" => self.report("status"),
                "close" if self.scene.is_some() => {
                    self.scene = None;
                    self.waiting = true;
                    app.close_window(Window::named("probe"));
                    app.waker().wake();
                }
                _ => app.quit(),
            }
            let _ = io::stdout().flush();
        }
    }
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if let Some(scene) = &mut self.scene {
            scene.declare(ui, 0, false);
        }
    }
    fn paint(&mut self, _: u32, frame: &mut Frame<'_>, rect: Rect) {
        let (_, _, w, h) = frame.damage_rect();
        if self.frame_size == (0, 0) {
            self.frame_size = (w, h);
        }
        if let Some(scene) = &mut self.scene {
            scene.draw(frame, rect);
        }
    }
}

pub(super) fn run() -> Result<(), cpui::Error> {
    cpui::run_in_background(Options::default().nonactivating(), Probe::default())
}
