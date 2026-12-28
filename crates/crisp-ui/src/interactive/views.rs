//! Auxiliary windows share the capture host and the one private channel.
use super::*;
use crate::{
    settings::SettingsView,
    shelf::{Shelf, display_rect},
};
use crisp_platform::{Native, Platform};

#[derive(Default)]
pub(super) struct Views {
    shelf: Option<Panel<Shelf>>,
    settings: Option<Panel<SettingsView>>,
}

#[derive(Default, Clone, Copy, Debug)]
pub struct WindowActivity {
    pub overlays: usize,
    pub pins: usize,
    pub history: bool,
    pub shelf: bool,
    pub settings: bool,
}

impl WarmIdle {
    pub fn deadline_for(
        &mut self,
        now: Instant,
        ttl: Duration,
        windows: WindowActivity,
    ) -> Option<Instant> {
        self.deadline(
            now,
            ttl,
            windows.overlays,
            windows.pins,
            windows.history || windows.shelf || windows.settings,
        )
    }
}

fn primary() -> io::Result<crisp_platform::DisplayInfo> {
    let displays = Native.displays()?;
    displays
        .iter()
        .find(|d| d.is_primary)
        .or_else(|| displays.first())
        .copied()
        .ok_or_else(|| io::Error::other("no display"))
}

fn closed<T>(panel: &mut Option<Panel<T>>, app: &AppControl<'_>) -> Option<u64> {
    if panel
        .as_ref()
        .is_some_and(|p| !app.windows().contains(&p.window()))
    {
        return panel.take().map(|p| p.request);
    }
    None
}

impl Host {
    pub(super) fn activity(&self) -> WindowActivity {
        WindowActivity {
            overlays: self.editors.len()
                + usize::from(
                    self.batch.is_some()
                        || self.encoding.is_some()
                        || !self.imports.is_empty()
                        || !self.exports.is_empty(),
                ),
            pins: self.pins.len() + self.pending_pins.len(),
            history: self.history.is_some(),
            shelf: self.views.shelf.is_some(),
            settings: self.views.settings.is_some(),
        }
    }

    pub(super) fn view_message(
        &mut self,
        app: &mut AppControl<'_>,
        request: u64,
        message: Message,
    ) -> io::Result<()> {
        match message {
            Message::ShelfOpen | Message::ShelfState(_) => {
                if self.views.shelf.is_none() {
                    let screen = display_rect(&primary()?);
                    let inset = std::env::var("CRISP_NOTCH_INSET")
                        .ok()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(if cfg!(target_os = "macos") { 38. } else { 0. });
                    self.views.shelf = Some(self.open(
                        app,
                        request,
                        Shelf::default(),
                        Shelf::options(screen, inset),
                    ));
                }
                if let Message::ShelfState(items) = message
                    && let Some(p) = &mut self.views.shelf
                {
                    p.view.set_state(items);
                }
            }
            Message::SettingsOpen => {
                if let Some(p) = &self.views.settings {
                    app.focus_window(p.window());
                } else {
                    let view = SettingsView::new(Native.capabilities(), self.ttl);
                    self.views.settings =
                        Some(self.open(app, request, view, SettingsView::options()));
                }
            }
            Message::SettingsResponse(_) | Message::SyncControlResponse(_) => {
                if let Some(p) = &mut self.views.settings
                    && p.request == request
                {
                    p.view.handle(message);
                }
            }
            _ => return Err(io::Error::other("unexpected window message")),
        }
        Ok(())
    }

    pub(super) fn view_outcomes(&mut self, app: &mut AppControl<'_>) -> io::Result<()> {
        closed(&mut self.views.shelf, app);
        closed(&mut self.views.settings, app);
        if let Some((request, message)) = self.open_view.take() {
            self.view_message(app, request, message)?;
        }
        Ok(())
    }

    pub(super) fn view_ui(&mut self, ui: &mut Ui<'_>) -> Option<(u64, Message)> {
        let window = ui.window();
        if let Some(p) = &mut self.views.shelf
            && p.window() == window
        {
            return p.view.show(ui).map(|m| (p.request, m));
        }
        if let Some(p) = &mut self.views.settings
            && p.window() == window
        {
            return p.view.show(ui).map(|m| (p.request, m));
        }
        None
    }

    pub(super) fn view_reply(&mut self, frame: &Control) -> bool {
        if let Some(p) = &mut self.views.shelf
            && p.request == frame.request_id
        {
            p.view.notice = match &frame.message {
                Message::HistoryActionResult(r) => r.message.clone(),
                Message::Error(code) => format!("Shelf action failed ({code:?})"),
                _ => return false,
            };
            return true;
        }
        if let Some(p) = &mut self.views.settings
            && p.request == frame.request_id
            && matches!(frame.message, Message::Error(_))
        {
            p.view.handle(frame.message.clone());
            return true;
        }
        false
    }
}
