//! Controls reflect the agent's last status, including while a stop is pending.
use crate::draw_canvas::{InkTool, TOOLS};
use crate::{
    i18n::{Locale, t},
    icon_button, locale, theme,
};
use cpui::{IconName, Options, Ui};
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
    pub paused: bool,
    pub countdown_secs: u8,
    pub(crate) pause_pending: bool,
    pub(crate) positioned: bool,
    pub ink: Option<InkTool>,
    pub fade: bool,
    pub notice: String,
    auto_scroll: Option<bool>,
    trimming: bool,
    last_tool: InkTool,
    start: String,
    end: String,
    pub(crate) ink_changed: bool,
}

impl Hud {
    pub fn new(message: &Message) -> Option<Self> {
        let mut view = Self::inactive(Job::Scroll { height: 0 });
        view.update(message).then_some(view)
    }

    pub(crate) fn inactive(job: Job) -> Self {
        Self {
            job,
            frames: 0,
            active: false,
            output_path: None,
            stopping: false,
            paused: false,
            countdown_secs: 0,
            pause_pending: false,
            positioned: false,
            ink: None,
            fade: true,
            notice: String::new(),
            auto_scroll: None,
            trimming: false,
            last_tool: InkTool::Pen,
            start: String::new(),
            end: String::new(),
            ink_changed: false,
        }
    }
    pub fn options(&self) -> Options {
        let recording = matches!(self.job, Job::Recording { .. });
        Options::new("Capture controls")
            .size(if recording { 780 } else { 380 }, 54)
            .transparent(true)
            .centered()
            .nonactivating()
            .always_on_top(true)
            .decorations(false)
            .resizable(false)
    }
    pub fn update(&mut self, message: &Message) -> bool {
        let (job, active, frames, path) = match message {
            Message::ScrollMode { auto_scroll }
                if self.active && matches!(self.job, Job::Scroll { .. }) =>
            {
                self.auto_scroll = Some(*auto_scroll);
                return true;
            }
            Message::RecordPausedState {
                paused,
                countdown_secs,
                duration_ms,
            } => {
                self.active = true;
                self.pause_pending = false;
                self.countdown_secs = *countdown_secs;
                if !(self.paused && *paused) {
                    self.job = Job::Recording {
                        duration_ms: *duration_ms,
                    };
                }
                self.paused = *paused;
                return true;
            }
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
        if !self.paused || !*active || matches!(job, Job::Scroll { .. }) {
            self.job = job;
        }
        self.active = *active;
        self.frames = *frames;
        self.output_path = path.clone();
        if !self.active || matches!(job, Job::Scroll { .. }) {
            self.pause_pending = false;
            self.paused = false;
            self.countdown_secs = 0;
        }
        if !self.active {
            self.stopping = false;
            self.ink = None;
        }
        true
    }
    pub fn toggle_pause(&mut self) -> Option<Message> {
        if !self.active
            || self.stopping
            || self.pause_pending
            || self.countdown_secs != 0
            || !matches!(self.job, Job::Recording { .. })
        {
            return None;
        }
        self.pause_pending = true;
        self.notice.clear();
        Some(if self.paused {
            Message::RecordResume
        } else {
            Message::RecordPause
        })
    }

    pub fn toggle_ink(&mut self, tool: InkTool) {
        if self.active && matches!(self.job, Job::Recording { .. }) {
            self.last_tool = tool;
            self.ink = (self.ink != Some(tool)).then_some(tool);
            self.ink_changed = true;
        }
    }
    pub fn stop(&mut self, start: Option<u64>, end: Option<u64>) -> Option<Message> {
        self.stop_in(start, end, Locale::En)
    }

    fn stop_in(&mut self, start: Option<u64>, end: Option<u64>, l: Locale) -> Option<Message> {
        if !self.active || self.stopping {
            return None;
        }
        let message = match self.job {
            Job::Scroll { .. } => Message::ScrollCaptureStop,
            Job::Recording { duration_ms } => {
                if start.is_some_and(|v| v >= duration_ms)
                    || end.is_some_and(|v| v <= start.unwrap_or(0) || v > duration_ms)
                {
                    self.notice = t(
                        l,
                        "请选择录制时长内的有效范围",
                        "Choose a valid range within the recording",
                    )
                    .into();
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
        self.with_keys(ui, Default::default())
    }

    pub(crate) fn with_keys(
        &mut self,
        ui: &mut Ui<'_>,
        keys: crate::commands::Keys<'_>,
    ) -> Option<Message> {
        let l = locale(ui);
        let w = ui.window_size().0;
        let mut stop = self.active && !self.stopping && keys.on("stop");
        let mut pause = self.active
            && matches!(self.job, Job::Recording { .. })
            && !self.stopping
            && self.countdown_secs == 0
            && !self.pause_pending
            && keys.on("pause");
        ui.column()
            .fill()
            .items_center()
            .justify_center()
            .children(|ui| {
                theme::capsule_surface(ui, crate::palette(ui), |ui| {
                    ui.row()
                        .w((w - 20.).max(1.))
                        .gap(4)
                        .items_center()
                        .children(|ui| {
                            let colors = ui.theme();
                            let dot = if !self.active {
                                colors.muted_foreground
                            } else if self.stopping || self.paused || self.countdown_secs > 0 {
                                colors.warning
                            } else {
                                colors.danger
                            };
                            let value = match self.job {
                                Job::Scroll { height } => {
                                    let mode = match self.auto_scroll {
                                        Some(true) if self.active => {
                                            t(l, "自动滚动", "Auto-scroll")
                                        }
                                        Some(false) if self.active => {
                                            t(l, "手动滚动", "Scroll manually")
                                        }
                                        _ => t(l, "滚动截屏", "Scroll capture"),
                                    };
                                    format!("{mode} · {height} px")
                                }
                                Job::Recording { .. } if self.countdown_secs > 0 => {
                                    let n = self.countdown_secs;
                                    match l {
                                        Locale::ZhCn => format!("{n} 秒后开始…"),
                                        Locale::En => format!("Starting in {n}s…"),
                                    }
                                }
                                Job::Recording { duration_ms } => format!(
                                    "{:02}:{:02}.{:01}",
                                    duration_ms / 60000,
                                    (duration_ms / 1000) % 60,
                                    (duration_ms / 100) % 10
                                ),
                            };
                            ui.row()
                                .w_fill()
                                .items_center()
                                .gap(6)
                                .px(4)
                                .drag_window()
                                .children(|ui| {
                                    ui.column()
                                        .w(8)
                                        .h(8)
                                        .rounded_full()
                                        .bg(dot)
                                        .children(|_| {});
                                    if self.active {
                                        ui.text(value).font_semibold();
                                    }
                                    if self.paused {
                                        ui.badge(t(l, "已暂停", "Paused")).warning();
                                    }
                                    if !self.notice.is_empty() {
                                        ui.text(&self.notice)
                                            .text_color(colors.danger)
                                            .w_fill()
                                            .text_sm()
                                            .truncate()
                                            .tooltip(&self.notice);
                                    }
                                });
                            if self.active {
                                if matches!(self.job, Job::Recording { .. }) {
                                    let (icon, name) = if self.paused {
                                        (IconName::Play, t(l, "继续", "Resume"))
                                    } else {
                                        (IconName::Pause, t(l, "暂停", "Pause"))
                                    };
                                    pause |= ui
                                        .button(name)
                                        .icon_only()
                                        .tooltip(name)
                                        .ghost()
                                        .small()
                                        .icon(icon)
                                        .disabled(
                                            self.stopping
                                                || self.countdown_secs > 0
                                                || self.pause_pending,
                                        )
                                        .clicked();
                                    self.ink_controls(ui, l, keys);
                                }
                                let name = if self.stopping {
                                    t(l, "正在停止…", "Stopping…")
                                } else {
                                    t(l, "停止", "Stop")
                                };
                                let scroll = matches!(self.job, Job::Scroll { .. });
                                stop |= ui
                                    .button(name)
                                    .small()
                                    .icon_only()
                                    .tooltip(name)
                                    .when(scroll, |b| b.primary())
                                    .when(!scroll, |b| b.danger())
                                    .icon(if scroll {
                                        IconName::Check
                                    } else {
                                        IconName::Stop
                                    })
                                    .disabled(self.stopping)
                                    .clicked();
                            } else if icon_button(
                                ui,
                                IconName::Close,
                                t(l, "完成", "Done"),
                                false,
                                false,
                            ) {
                                ui.close_window();
                            }
                        });
                });
            });
        if pause {
            return self.toggle_pause();
        }
        if !stop {
            return None;
        }
        if !self.trimming {
            return self.stop_in(None, None, l);
        }
        let parse = |v: &str| {
            (!v.trim().is_empty())
                .then(|| v.trim().parse::<u64>())
                .transpose()
        };
        match (parse(&self.start), parse(&self.end)) {
            (Ok(start), Ok(end)) => self.stop_in(start, end, l),
            _ => {
                self.notice = t(l, "请输入整数毫秒", "Enter milliseconds as whole numbers").into();
                None
            }
        }
    }

    fn ink_controls(&mut self, ui: &mut Ui<'_>, l: Locale, keys: crate::commands::Keys<'_>) {
        let label = if self.ink.is_some() {
            t(l, "关闭实时标注", "Turn off live ink")
        } else {
            t(l, "开启实时标注", "Turn on live ink")
        };
        if ui
            .button(t(l, "标注", "Ink"))
            .icon_only()
            .ghost()
            .small()
            .icon(IconName::PenTool)
            .tooltip(label)
            .aria_label(label)
            .when(self.ink.is_some(), |b| b.primary())
            .disabled(self.stopping)
            .clicked()
            || (!self.stopping && keys.on("ink"))
        {
            self.toggle_ink(self.ink.unwrap_or(self.last_tool));
        }
        if self.trimming {
            ui.text(t(l, "裁剪 (毫秒)", "Trim (ms)")).text_sm();
            for (value, hint) in [
                (&mut self.start, t(l, "起点", "Start")),
                (&mut self.end, t(l, "终点", "End")),
            ] {
                let field = ui
                    .text_input(value)
                    .w(84)
                    .small()
                    .max_length(18)
                    .aria_label(hint)
                    .placeholder(hint)
                    .response();
                if field.press_started() {
                    ui.focus_window();
                }
                if field.changed() {
                    self.notice.clear();
                }
            }
        } else {
            for (tool, id) in TOOLS {
                let (icon, name) = tool.button(l);
                if icon_button(ui, icon, name, self.ink == Some(tool), self.stopping)
                    || (!self.stopping && keys.on(id))
                {
                    self.toggle_ink(tool);
                }
            }
            if icon_button(
                ui,
                IconName::Timer,
                t(l, "2.6 秒淡出", "Fade after 2.6 s"),
                self.fade,
                self.stopping,
            ) || (!self.stopping && keys.on("fade"))
            {
                self.fade = !self.fade;
                self.ink_changed = self.ink.is_some();
            }
        }
        if icon_button(
            ui,
            IconName::Scissors,
            t(l, "裁剪", "Trim"),
            self.trimming,
            self.stopping,
        ) || (!self.stopping && keys.on("trim"))
        {
            self.trimming = !self.trimming;
            if !self.trimming {
                ui.release_keyboard();
            }
        }
    }
}
