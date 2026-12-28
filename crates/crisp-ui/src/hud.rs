//! Controls reflect the agent's last status, including while a stop is pending.
use crate::draw_canvas::{InkTool, TOOLS};
use cpui::{Options, Ui};
use crisp_ipc::Message;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Scroll { height: u32 },
    Recording { duration_ms: u64 },
}

pub struct Hud {
    pub job: Job,
    pub frames: u32,
    pub active: bool,
    pub output_path: Option<String>,
    pub stopping: bool,
    pub ink: Option<InkTool>,
    pub fade: bool,
    pub notice: String,
    start: String,
    end: String,
    pub(crate) ink_changed: bool,
}

impl Hud {
    pub fn new(message: &Message) -> Option<Self> {
        let mut view = Self {
            job: Job::Scroll { height: 0 },
            frames: 0,
            active: false,
            output_path: None,
            stopping: false,
            ink: None,
            fade: true,
            notice: String::new(),
            start: String::new(),
            end: String::new(),
            ink_changed: false,
        };
        view.update(message).then_some(view)
    }
    pub fn options(&self) -> Options {
        let recording = matches!(self.job, Job::Recording { .. });
        Options::new("Capture controls")
            .size(
                if recording { 640 } else { 410 },
                if recording { 176 } else { 90 },
            )
            .centered()
            .nonactivating()
            .always_on_top(true)
            .decorations(false)
            .resizable(false)
    }
    pub fn update(&mut self, message: &Message) -> bool {
        let (job, active, frames, path) = match message {
            Message::ScrollCaptureStatus {
                active,
                frames,
                height,
                output_path,
            } => (Job::Scroll { height: *height }, active, frames, output_path),
            Message::RecordStatus {
                active,
                frames,
                duration_ms,
                output_path,
            } => (
                Job::Recording {
                    duration_ms: *duration_ms,
                },
                active,
                frames,
                output_path,
            ),
            _ => return false,
        };
        self.job = job;
        self.active = *active;
        self.frames = *frames;
        self.output_path = path.clone();
        if !self.active {
            self.stopping = false;
            self.ink = None;
        }
        true
    }
    pub fn toggle_ink(&mut self, tool: InkTool) {
        if self.active && matches!(self.job, Job::Recording { .. }) {
            self.ink = (self.ink != Some(tool)).then_some(tool);
            self.ink_changed = true;
        }
    }
    pub fn stop(&mut self, start: Option<u64>, end: Option<u64>) -> Option<Message> {
        if !self.active || self.stopping {
            return None;
        }
        let message = match self.job {
            Job::Scroll { .. } => Message::ScrollCaptureStop,
            Job::Recording { duration_ms } => {
                if start.is_some_and(|v| v >= duration_ms)
                    || end.is_some_and(|v| v <= start.unwrap_or(0) || v > duration_ms)
                {
                    self.notice = "Choose a valid range within the recording".into();
                    return None;
                }
                Message::RecordStop {
                    trim_start_ms: start,
                    trim_end_ms: end,
                }
            }
        };
        self.stopping = true;
        self.notice.clear();
        Some(message)
    }
    pub fn show(&mut self, ui: &mut Ui<'_>) -> Option<Message> {
        let mut stop = false;
        ui.column().fill().p(8).gap(6).children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .gap(6)
                .drag_window()
                .children(|ui| {
                    let title = match self.job {
                        Job::Scroll { height } => format!("Scroll · {height} px"),
                        Job::Recording { duration_ms } => format!(
                            "Recording · {}:{:02}.{:03}",
                            duration_ms / 60000,
                            (duration_ms / 1000) % 60,
                            duration_ms % 1000
                        ),
                    };
                    ui.text(format_args!("{title} · {} frames", self.frames))
                        .font_semibold()
                        .w_fill();
                    if self.active {
                        stop = ui
                            .button(if self.stopping { "Stopping…" } else { "Stop" })
                            .danger()
                            .disabled(self.stopping)
                            .clicked();
                    } else if ui.button("Done").clicked() {
                        ui.close_window();
                    }
                });
            if self.active && matches!(self.job, Job::Recording { .. }) {
                ui.flow().w_fill().gap(4).children(|ui| {
                    for (tool, name) in TOOLS {
                        if ui
                            .button(name)
                            .small()
                            .when(self.ink == Some(tool), |b| b.primary())
                            .clicked()
                        {
                            self.toggle_ink(tool);
                        }
                    }
                });
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    if ui
                        .button(if self.fade { "Fade 2.6s" } else { "Persistent" })
                        .small()
                        .clicked()
                    {
                        self.fade = !self.fade;
                        self.ink_changed = true;
                    }
                    ui.text("Trim (ms)").text_sm();
                    for (value, hint) in [(&mut self.start, "Start"), (&mut self.end, "End")] {
                        let field = ui
                            .text_input(value)
                            .w_fill()
                            .max_length(18)
                            .placeholder(hint)
                            .response();
                        if field.focused() && !ui.window_focused() {
                            ui.focus_window();
                        }
                    }
                });
            }
            if !self.notice.is_empty() {
                ui.text(&self.notice).text_sm();
            } else if let Some(path) = &self.output_path {
                ui.text(path).text_sm().truncate().selectable();
            }
        });
        if !stop {
            return None;
        }
        let parse = |v: &str| {
            (!v.trim().is_empty())
                .then(|| v.trim().parse::<u64>())
                .transpose()
        };
        match (parse(&self.start), parse(&self.end)) {
            (Ok(start), Ok(end)) => self.stop(start, end),
            _ => {
                self.notice = "Enter milliseconds as whole numbers".into();
                None
            }
        }
    }
}
