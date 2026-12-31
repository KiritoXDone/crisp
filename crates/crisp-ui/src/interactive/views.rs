//! Auxiliary windows share the capture host and the one private channel.
use super::*;
use crate::{
    collage_view::CollageView,
    draw_canvas::DrawCanvas,
    hud::{Hud, Job},
    settings::SettingsView,
    shelf::{Shelf, display_rect},
    trim_preview::TrimPreview,
    viewfinder::Viewfinder,
};
use crisp_platform::{Native, Platform};

#[derive(Default)]
pub(super) struct Views {
    pub(super) draw: Option<Panel<DrawCanvas>>,
    draw_owner: Option<u64>,
    local_draw: bool,
    pub(super) hud: Vec<Panel<Hud>>,
    starting: Option<(u64, Job)>,
    // The agent can report a final error after the inactive status, e.g.
    // if it couldn't open the stitched image. Keep no window or pixels.
    finished: Option<(u64, Job)>,
    pub(super) previews: Vec<Panel<TrimPreview>>,
    pub(super) finders: Vec<Panel<Viewfinder>>,
    // On uncomposited X11 only the controls may be mapped. Retain the region
    // until the first status message supplies the size of the control window.
    #[cfg(target_os = "linux")]
    controls_only: Vec<(u64, Viewfinder, cpui::Rect)>,
    pub(super) collages: Vec<Panel<CollageView>>,
    shelf: Option<Panel<Shelf>>,
    // Only the latest UI open, mutation, or refresh may supply membership.
    // The agent also sends unsolicited ShelfState for tray/CLI opens.
    shelf_request: Option<u64>,
    pub(super) settings: Option<Panel<SettingsView>>,
    recorder_active: bool,
    pub(super) hidden_for_capture: Option<(u64, Window)>,
    // Only restore the capture that requested toolbar customization.
    pub(super) editing_toolbar: Option<Window>,
}

#[derive(Default, Clone, Copy, Debug)]
pub struct WindowActivity {
    pub overlays: usize,
    pub pins: usize,
    pub history: bool,
    pub draw: bool,
    pub hud: bool,
    pub viewfinder: bool,
    pub trim_preview: bool,
    pub collage: bool,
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
            windows.collage
                || windows.draw
                || windows.trim_preview
                || windows.viewfinder
                || windows.hud
                || windows.history
                || windows.shelf
                || windows.settings,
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
    pub(super) fn apply_preferences(&mut self, mut prefs: ipc::UiPreferencesDto) {
        // Retired picker bindings must not shadow current capture shortcuts.
        prefs.controls.shortcuts.retain(|(name, _)| {
            !matches!(
                name.as_str(),
                "capture.scroll-manual" | "capture.scroll-auto"
            )
        });
        if let Some(settings) = &mut self.views.settings {
            settings.view.session_only = !self.preferences_supported;
            settings
                .view
                .handle(Message::UiPreferencesState(prefs.clone()));
        }
        for editor in &mut self.editors {
            editor.view.apply_preferences(&prefs);
        }
        self.preferences = prefs;
    }

    pub(super) fn activity(&self) -> WindowActivity {
        WindowActivity {
            overlays: self.editors.len()
                + usize::from(
                    self.batch.is_some()
                        || self.encoding.is_some()
                        || self.import.is_some()
                        || self.commit.is_some(),
                ),
            pins: self.pins.len() + self.pending_pins.len(),
            history: self.history.is_some(),
            draw: self.views.draw.is_some(),
            collage: !self.views.collages.is_empty(),
            hud: self.views.starting.is_some() || !self.views.hud.is_empty(),
            viewfinder: !self.views.finders.is_empty(),
            trim_preview: !self.views.previews.is_empty(),
            shelf: self.views.shelf.is_some() || self.views.shelf_request.is_some(),
            settings: self.views.settings.is_some(),
        }
    }

    pub(super) fn refresh_shelf(&mut self) -> io::Result<()> {
        if self.views.shelf.is_some() {
            let request = HistoryView::next_id();
            self.views.shelf_request = Some(request);
            self.send(request, Message::ShelfOpen)?;
        }
        Ok(())
    }

    pub(super) fn launch_live(
        &mut self,
        app: &mut AppControl<'_>,
        request: u64,
        command: Message,
    ) -> io::Result<()> {
        let job = match command {
            Message::RecordStartOptions(_) => Job::Recording { duration_ms: 0 },
            Message::ScrollCaptureStart(_) => Job::Scroll { height: 0 },
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        self.close_overlay(app, false)?;
        // The worker can reject a codec or permission before sending its
        // first status. Keep the launch ID until there is a HUD to notify.
        self.views.starting = Some((request, job));
        self.send(request, command)
    }

    pub(super) fn live_failed(
        &mut self,
        app: &mut AppControl<'_>,
        request: u64,
        code: ipc::ErrorCode,
        l: Locale,
    ) -> bool {
        let (job, reason) =
            if let Some((_, job)) = self.views.starting.take_if(|(id, _)| *id == request) {
                let reason = match (job, code) {
                    (Job::Recording { .. }, ipc::ErrorCode::Unsupported) => t(
                        l,
                        "录制选项不受支持，请更改格式或选区",
                        "Recording unavailable. Try a different format or region.",
                    ),
                    (Job::Recording { .. }, _) => t(l, "无法开始录制", "Could not start recording"),
                    (Job::Scroll { .. }, _) => {
                        t(l, "无法开始滚动截屏", "Could not start scroll capture")
                    }
                };
                (job, reason)
            } else if let Some((_, job)) = self.views.finished.take_if(|(id, _)| *id == request) {
                let reason = match job {
                    Job::Scroll { .. } => t(l, "未能完成长截图", "Could not finish scroll capture"),
                    Job::Recording { .. } => t(l, "未能完成录制", "Could not finish recording"),
                };
                (job, reason)
            } else {
                return false;
            };
        let mut view = Hud::inactive(job);
        view.notice = format!("{reason} ({code:?})");
        let options = view.options();
        let panel = self.open(app, request, view, options);
        self.views.hud.push(panel);
        true
    }

    pub(super) fn preview_frame(
        &mut self,
        index: usize,
        desc: ipc::SnapshotDesc,
        image: ReadOnlySnapshot,
    ) -> io::Result<()> {
        let panel = &mut self.views.previews[index];
        let request = panel.request;
        let key = match Overlay::new(desc, image) {
            Ok(frame) => panel.view.accept_frame(frame),
            Err(error) => {
                panel.view.fail(error.to_string());
                desc.key()
            }
        };
        let next = panel.view.next_seek();
        // The spool worker accepts its next seek only after release.
        self.send(request, Message::SnapshotReleased(key))?;
        if let Some(command) = next {
            self.send(request, command)?;
        }
        Ok(())
    }

    pub(super) fn view_message(
        &mut self,
        app: &mut AppControl<'_>,
        request: u64,
        message: Message,
    ) -> io::Result<()> {
        let has_audio = matches!(message, Message::RecordPreviewWithAudio(_));
        match message {
            Message::ShelfOpen | Message::ShelfState(_) => {
                if matches!(message, Message::ShelfState(_))
                    && request & HistoryView::UI_REQUEST != 0
                    && self.views.shelf_request != Some(request)
                {
                    return Ok(());
                }
                self.views.shelf_request = None;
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
            Message::FullScreenDrawOpen => {
                if self.views.draw.is_none() {
                    let display = primary()?;
                    let options = DrawCanvas::options(display_rect(&display));
                    #[cfg(target_os = "linux")]
                    let options = if crisp_platform::is_wayland() {
                        options.layer_overlay(Some(display.id as u32))
                    } else {
                        options
                    };
                    self.views.draw = Some(self.open(app, request, DrawCanvas::default(), options));
                }
            }
            Message::FullScreenDrawClose => {
                if let Some(p) = self.views.draw.take() {
                    app.close_window(p.window());
                }
                self.views.draw_owner = None;
                self.views.local_draw = false;
            }
            Message::RecordPreviewReady(meta) | Message::RecordPreviewWithAudio(meta) => {
                if let Some(p) = self.views.previews.iter().find(|p| p.request == request) {
                    app.focus_window(p.window());
                    return Ok(());
                }
                if self.views.draw_owner == Some(request) {
                    self.view_message(app, request, Message::FullScreenDrawClose)?;
                }
                if let Some(i) = self.views.hud.iter().position(|p| p.request == request) {
                    app.close_window(self.views.hud.remove(i).window());
                }
                if let Some(i) = self.views.finders.iter().position(|p| p.request == request) {
                    app.close_window(self.views.finders.remove(i).window());
                }
                let mut view = TrimPreview::from_recording(meta, has_audio);
                let seek = view
                    .next_seek()
                    .expect("a new preview starts at frame zero");
                let panel = self.open(app, request, view, TrimPreview::options());
                self.views.previews.push(panel);
                self.send(request, seek)?;
            }
            Message::LiveRegionFrame(state) => {
                #[cfg(target_os = "linux")]
                {
                    self.views.controls_only.retain(|(id, _, _)| *id != request);
                    if self.views.hud.iter().any(|p| p.request == request)
                        && !self.views.finders.iter().any(|p| p.request == request)
                    {
                        return Ok(());
                    }
                }
                if let Some(i) = self.views.finders.iter().position(|p| p.request == request) {
                    let panel = &mut self.views.finders[i];
                    if state.active && panel.view.region() == state.region {
                        panel.view.update(state);
                        return Ok(());
                    }
                    app.close_window(self.views.finders.remove(i).window());
                }
                if state.active {
                    let display = Native
                        .displays()?
                        .into_iter()
                        .find(|d| d.bounds.contains(state.region.origin))
                        .ok_or_else(|| io::Error::other("live region is outside the desktop"))?;
                    let view = Viewfinder::new(state, display.scale);
                    #[cfg(target_os = "linux")]
                    let view = if crisp_platform::is_wayland() {
                        view.on_output(display.id as u32, display.bounds)
                    } else {
                        view
                    };
                    #[cfg(target_os = "linux")]
                    if !crisp_platform::can_composite_viewfinder() {
                        self.views
                            .controls_only
                            .push((request, view, display_rect(&display)));
                        return Ok(());
                    }
                    #[cfg(target_os = "macos")]
                    let options = view.quartz_options()?;
                    #[cfg(not(target_os = "macos"))]
                    let options = view.options();
                    let panel = self.open(app, request, view, options);
                    self.views.finders.push(panel);
                }
            }
            Message::RecordPausedState { .. }
            | Message::RecordStatus { .. }
            | Message::ScrollCaptureStatus { .. } => {
                self.views.starting.take_if(|(id, _)| *id == request);
                let finished = matches!(
                    message,
                    Message::RecordStatus { active: false, .. }
                        | Message::ScrollCaptureStatus { active: false, .. }
                );
                if finished {
                    // A finished scroll opens in the editor or is returned to
                    // the CLI. A second window must not outlive the capture.
                    if let Some(i) = self.views.hud.iter().position(|p| p.request == request) {
                        let panel = self.views.hud.remove(i);
                        self.views.finished = Some((request, panel.view.job));
                        app.close_window(panel.window());
                    }
                    if self.views.draw_owner == Some(request) {
                        self.view_message(app, request, Message::FullScreenDrawClose)?;
                    }
                    // The ordered channel cannot deliver more frames after
                    // completion. A stopped worker may have skipped a seek.
                    self.rejected.retain(|&(id, _)| id != request);
                }
                if let Some(i) = self
                    .views
                    .previews
                    .iter()
                    .position(|p| p.request == request)
                {
                    // A preview ends after export, explicit discard or cancellation.
                    if finished {
                        let panel = self.views.previews.remove(i);
                        app.close_window(panel.window());
                    }
                    return Ok(());
                }
                if let Some(p) = self.views.hud.iter_mut().find(|p| p.request == request) {
                    p.view.update(&message);
                } else if let Some(view) = Hud::new(&message)
                    && view.active
                {
                    let options = view.options();
                    #[cfg(target_os = "linux")]
                    let options = if let Some(i) = self
                        .views
                        .controls_only
                        .iter()
                        .position(|(id, _, _)| *id == request)
                    {
                        let (_, finder, work) = self.views.controls_only.swap_remove(i);
                        finder.controls_only(work, options)
                    } else if let Some(finder) =
                        self.views.finders.iter().find(|f| f.request == request)
                    {
                        finder.view.hud_layer(options)
                    } else {
                        options
                    };
                    let panel = self.open(app, request, view, options);
                    self.views.hud.push(panel);
                }
            }
            Message::CollageOpen(ids) => {
                if let Some(p) = self.views.collages.iter().find(|p| p.request == request) {
                    app.focus_window(p.window());
                    return Ok(());
                }
                let hits = self
                    .views
                    .shelf
                    .iter()
                    .flat_map(|p| p.view.items())
                    .chain(self.history.iter().flat_map(|p| p.view.hits()));
                let view = CollageView::from_events(ids, hits);
                let panel = self.open(app, request, view, CollageView::options());
                self.views.collages.push(panel);
            }
            Message::HistoryOpen => {
                if let Some(history) = &mut self.history {
                    history.view.leave_launcher();
                    app.show_window(history.window());
                    app.focus_window(history.window());
                } else {
                    let view = HistoryView::new(&self.channel, self.session)?;
                    self.history = Some(self.open(app, request, view, HistoryView::options()));
                }
            }
            Message::SettingsOpen | Message::WelcomeOpen => {
                if let Some(p) = &mut self.views.settings {
                    if matches!(message, Message::WelcomeOpen) {
                        p.view.begin_first_run();
                    }
                    app.focus_window(p.window());
                } else {
                    let mut view = SettingsView::new(Native.capabilities(), self.ttl);
                    view.session_only = !self.preferences_supported;
                    view.preferences = self.preferences.clone();
                    if matches!(message, Message::WelcomeOpen) {
                        view.begin_first_run();
                    }
                    self.views.settings =
                        Some(self.open(app, request, view, SettingsView::options()));
                }
            }
            Message::HotkeysState(_)
            | Message::SettingsResponse(_)
            | Message::SyncControlResponse(_) => {
                if let Some(p) = &mut self.views.settings
                    && p.request == request
                {
                    if let Message::HotkeysState(state) = &message
                        && let Some(history) = &mut self.history
                    {
                        history.view.launcher_bindings(state);
                    }
                    p.view.handle(message);
                } else if matches!(message, Message::HotkeysState(_))
                    && let Some(history) = &mut self.history
                {
                    history.view.launcher_reply(request, &message);
                }
            }
            _ => return Err(io::Error::other("unexpected window message")),
        }
        Ok(())
    }

    pub(super) fn view_outcomes(&mut self, app: &mut AppControl<'_>) -> io::Result<()> {
        for i in (0..self.views.previews.len()).rev() {
            if !app.windows().contains(&self.views.previews[i].window()) {
                let mut panel = self.views.previews.remove(i);
                if !panel.view.discarded && !panel.view.reopened {
                    // An OS-destroyed window skips close_requested. Preserve the session
                    // and any in-flight seek. Retry once to avoid an open-failure loop.
                    panel.view.reopened = true;
                    let replacement =
                        self.open(app, panel.request, panel.view, TrimPreview::options());
                    self.views.previews.push(replacement);
                    continue;
                }
                if panel.view.seeking() {
                    // Drain a native handle already queued at close.
                    self.rejected.push((panel.request, 1));
                }
            }
        }
        if let Some(request) = closed(&mut self.views.draw, app) {
            if let Some(owner) = self.views.draw_owner.take() {
                if let Some(p) = self.views.hud.iter_mut().find(|p| p.request == owner) {
                    p.view.ink = None;
                }
            } else if !std::mem::take(&mut self.views.local_draw) {
                self.send(request, Message::FullScreenDrawClose)?;
            }
        }
        self.views
            .finders
            .retain(|p| app.windows().contains(&p.window()));
        self.views
            .hud
            .retain(|p| app.windows().contains(&p.window()));
        if let Some(p) = self.views.hud.iter_mut().find(|p| p.view.ink_changed) {
            p.view.ink_changed = false;
            let (request, tool, fade) = (p.request, p.view.ink, p.view.fade);
            if let Some(tool) = tool {
                if self.views.draw.is_none() {
                    self.view_message(app, request, Message::FullScreenDrawOpen)?;
                    self.views.draw_owner = Some(request);
                }
                if let Some(draw) = &mut self.views.draw {
                    draw.view.tool = tool;
                    draw.view.fade = fade;
                }
            } else if self.views.draw_owner == Some(request) {
                self.view_message(app, request, Message::FullScreenDrawClose)?;
            }
        }
        self.views
            .collages
            .retain(|p| app.windows().contains(&p.window()));
        if closed(&mut self.views.shelf, app).is_some() {
            self.views.shelf_request = None;
        }
        if closed(&mut self.views.settings, app).is_some()
            && let Some(active) = self.views.editing_toolbar.take()
            && self.editors.iter().any(|p| p.window() == active)
        {
            for editor in &self.editors {
                app.show_window(editor.window());
            }
            app.focus_window(active);
        }
        // A panel may disappear without a last paint. Always check the
        // recorder after closed(), including on an OS-initiated close.
        let settings = self.views.settings.as_ref();
        let active = settings.is_some_and(|p| p.view.recording_shortcut());
        if self.views.recorder_active != active {
            self.send(
                settings.map_or(0, |p| p.request),
                Message::ShortcutRecorder { active },
            )?;
            self.views.recorder_active = active;
        }
        if let Some((request, message)) = self.open_view.take() {
            if let Message::LauncherAction(tool) = message
                && (tool.requires_capture()
                    || matches!(
                        tool,
                        ipc::HotkeyActionDto::QuickTranslate | ipc::HotkeyActionDto::RecordRegion
                    ))
                && self.views.hidden_for_capture.is_none()
                && let Some(history) = &self.history
            {
                // CPUI applies visibility changes after update. Dispatch on
                // the next turn so the launcher isn't in the new capture.
                app.hide_window(history.window());
                self.views.hidden_for_capture = Some((request, history.window()));
                self.open_view = Some((request, message));
                app.waker().wake();
                return Ok(());
            }
            if matches!(message, Message::FullScreenDrawOpen) && self.views.draw.is_none() {
                self.views.local_draw = true;
            }
            if matches!(message, Message::ShelfOpen | Message::ShelfAdd(_)) {
                self.views.shelf_request = Some(request);
                self.send(request, message)?;
            } else if matches!(
                message,
                Message::PinOpenFile(_) | Message::LauncherAction(_)
            ) {
                self.send(request, message)?;
            } else {
                self.view_message(app, request, message)?;
            }
        }
        Ok(())
    }

    pub(super) fn view_ui(&mut self, ui: &mut Ui<'_>) -> Option<(u64, Message)> {
        let window = ui.window();
        if let Some(p) = self
            .views
            .previews
            .iter_mut()
            .find(|p| p.window() == window)
        {
            let keys = crate::commands::Keys::new(ui, &self.preferences.controls, "trim");
            return p.view.with_keys(ui, p.tag, keys).map(|m| (p.request, m));
        }
        if let Some(p) = self
            .views
            .collages
            .iter_mut()
            .find(|p| p.window() == window)
        {
            let keys = crate::commands::Keys::new(ui, &self.preferences.controls, "collage");
            return p.view.with_keys(ui, p.tag, keys).map(|m| (p.request, m));
        }
        if let Some(p) = &mut self.views.draw
            && p.window() == window
        {
            let keys = crate::commands::Keys::new(ui, &self.preferences.controls, "draw");
            return p.view.with_keys(ui, p.tag, keys).map(|m| (p.request, m));
        }
        if let Some(p) = self.views.finders.iter_mut().find(|p| p.window() == window) {
            p.view.show(ui, p.tag);
            return None;
        }
        if let Some(p) = self.views.hud.iter_mut().find(|p| p.window() == window) {
            if !p.view.positioned
                && let Some((x, y)) = self
                    .views
                    .finders
                    .iter()
                    .find(|f| f.request == p.request)
                    .and_then(|f| f.view.hud_position(ui.window_size()))
            {
                ui.set_window_position(x, y);
                p.view.positioned = true;
            }
            let keys = crate::commands::Keys::new(ui, &self.preferences.controls, "record");
            let msg = p.view.with_keys(ui, keys);
            if p.view.ink_changed {
                ui.waker().wake();
            }
            return msg.map(|m| (p.request, m));
        }
        if let Some(p) = &mut self.views.shelf
            && p.window() == window
        {
            let keys = crate::commands::Keys::new(ui, &self.preferences.controls, "shelf");
            let message = p.view.with_keys(ui, keys)?;
            if matches!(message, Message::CollageOpen(_)) {
                self.open_view = Some((HistoryView::next_id(), message));
                ui.waker().wake();
                return None;
            }
            let request = HistoryView::next_id();
            if matches!(message, Message::HistoryAction(_)) {
                p.request = request;
            } else {
                self.views.shelf_request = Some(request);
            }
            return Some((request, message));
        }
        if let Some(p) = &mut self.views.settings
            && p.window() == window
        {
            let result = p.view.show(ui);
            if self.views.recorder_active != p.view.recording_shortcut() {
                ui.waker().wake();
            }
            let message = result?;
            if matches!(message, Message::HistoryOpen) {
                self.open_view = Some((HistoryView::next_id(), message));
                ui.waker().wake();
                return None;
            }
            let id = if matches!(message, Message::TranslationModelsRequest(_)) {
                p.view.model_request_id()
            } else if matches!(
                message,
                Message::TranslationStatus
                    | Message::TranslationConfig(_)
                    | Message::TranslationKey(_)
            ) {
                p.view.translation_id()
            } else {
                p.request
            };
            return Some((id, message));
        }
        None
    }
}

impl Views {
    pub(super) fn saving_first_run(&self, request: u64) -> bool {
        self.settings
            .as_ref()
            .is_some_and(|p| p.request == request && p.view.saving_first_run())
    }

    pub(super) fn view_reply(&mut self, l: Locale, frame: &Control) -> bool {
        if let Some(p) = self
            .collages
            .iter_mut()
            .find(|p| p.request == frame.request_id)
        {
            p.view.notice = match &frame.message {
                Message::Error(code) => format!("{} ({code:?})", t(l, "导出失败", "Export failed")),
                Message::OverlayResult(result) => result.message.clone(),
                Message::Pong => t(l, "导出完成", "Export complete").into(),
                _ => return false,
            };
            return true;
        }
        if let Message::Error(code) = &frame.message {
            if let Some(p) = self
                .previews
                .iter_mut()
                .find(|p| p.request == frame.request_id)
            {
                let label = if p.view.exporting {
                    t(l, "导出失败", "Export failed")
                } else {
                    t(l, "预览失败", "Preview failed")
                };
                p.view.fail(format!("{label} ({code:?})"));
                return true;
            }
            if let Some(p) = &mut self.draw
                && p.request == frame.request_id
                && p.view.snapshot_pending
            {
                p.view.snapshot_pending = false;
                p.view.notice = format!("{} ({code:?})", t(l, "截图失败", "Snapshot failed"));
                return true;
            }
            if let Some(p) = self.hud.iter_mut().find(|p| p.request == frame.request_id) {
                p.view.stopping = false;
                p.view.pause_pending = false;
                p.view.notice = format!("{} ({code:?})", t(l, "请求失败", "Request failed"));
                return true;
            }
        }
        let shelf_error = self.shelf_request == Some(frame.request_id)
            && matches!(frame.message, Message::Error(_));
        if shelf_error {
            self.shelf_request = None;
        }
        if let Some(p) = &mut self.shelf
            && (p.request == frame.request_id || shelf_error)
        {
            p.view.notice = match &frame.message {
                Message::HistoryActionResult(r) => r.message.clone(),
                Message::Error(code) => {
                    format!("{} ({code:?})", t(l, "暂存操作失败", "Shelf action failed"))
                }
                _ => return false,
            };
            return true;
        }
        if let Some(p) = &mut self.settings
            && p.view.model_reply(frame.request_id, &frame.message)
        {
            return true;
        }
        if let Some(p) = &mut self.settings
            && ((p.view.translation_request == Some(frame.request_id)
                && matches!(
                    frame.message,
                    Message::TranslationInfo(_) | Message::TranslationError(_) | Message::Error(_)
                ))
                || (p.request == frame.request_id
                    && matches!(
                        frame.message,
                        Message::Error(_)
                            | Message::ClipboardStatusResponse(_)
                            | Message::ClipboardMonitorOffline { .. }
                            | Message::HistoryActionResult(_)
                    )))
        {
            if p.view.translation_request == Some(frame.request_id) {
                p.view.translation_request = None;
                if let Message::Error(code) = frame.message {
                    p.view.translation_unavailable(code);
                    return true;
                }
            }
            p.view.handle(frame.message.clone());
            return true;
        }
        // A status reply can outlive its settings window. Translation errors
        // for other requests still belong to the corresponding pin.
        matches!(
            frame.message,
            Message::TranslationInfo(_) | Message::TranslationModels(_)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn os_close_ends_recording_even_without_another_settings_frame() {
        let (ui, peer) = Channel::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut host = Host::new(
            ui,
            SessionId(1),
            Duration::ZERO,
            Generations::default(),
            None,
        );
        host.views.recorder_active = true;
        host.views.settings = Some(Panel {
            request: 17,
            tag: 2,
            view: SettingsView::new(Default::default(), Duration::from_secs(25)),
        });
        // Only the main window survived this OS update. No SettingsView::show
        // call can observe the focus loss, so the host must end recording.
        cpui::doctest::update(|app| host.view_outcomes(app).unwrap());
        assert!(host.views.settings.is_none() && !host.views.recorder_active);
        let release = Control::read(&peer).unwrap();
        assert_eq!(release.request_id, 0);
        assert_eq!(release.message, Message::ShortcutRecorder { active: false });
    }

    #[cfg(unix)]
    #[test]
    fn shelf_refresh_is_bound_to_the_open_instance() {
        let (ui, peer) = Channel::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut host = Host::new(
            ui,
            SessionId(1),
            Duration::ZERO,
            Generations::default(),
            None,
        );
        let panel = || Panel {
            request: 4,
            tag: 2,
            view: Shelf::default(),
        };
        let reply = |request_id, message| Control {
            request_id,
            session_id: SessionId(1),
            message,
        };
        cpui::doctest::update(|app| {
            host.views.shelf = Some(panel());
            host.receive(app, reply(0, Message::HistoryChanged))
                .unwrap();
            let refresh = Control::read(&peer).unwrap();
            assert_eq!(refresh.message, Message::ShelfOpen);
            let stale = reply(refresh.request_id, Message::ShelfState(vec![]));
            host.view_outcomes(app).unwrap();
            assert!(host.views.shelf.is_none());
            host.receive(app, stale.clone()).unwrap();
            assert!(host.views.shelf.is_none());
            let mut fresh = panel();
            fresh.view.notice = "current".into();
            host.views.shelf = Some(fresh);
            host.receive(app, stale).unwrap();
            assert_eq!(host.views.shelf.as_ref().unwrap().view.notice, "current");
            host.refresh_shelf().unwrap();
            let latest = Control::read(&peer).unwrap();
            assert_ne!(latest.request_id, refresh.request_id);
            host.receive(app, reply(latest.request_id, Message::ShelfState(vec![])))
                .unwrap();
            assert!(host.views.shelf.unwrap().view.notice.is_empty());
        });
    }

    #[test]
    fn settings_replies_are_scoped_to_the_live_window() {
        let mut views = Views {
            settings: Some(Panel {
                request: 17,
                tag: 1,
                view: SettingsView::new(Default::default(), Duration::from_secs(25)),
            }),
            ..Default::default()
        };
        let reply = |request_id, message| Control {
            request_id,
            session_id: SessionId(1),
            message,
        };
        let id = views.settings.as_mut().unwrap().view.translation_id();
        assert!(views.view_reply(
            Locale::En,
            &reply(id, Message::TranslationInfo("{}".into()))
        ));
        let next = views.settings.as_mut().unwrap().view.translation_id();
        assert_ne!(id, next);
        assert!(views.view_reply(
            Locale::En,
            &reply(next, Message::TranslationError("invalid provider".into()))
        ));
        assert!(views.view_reply(
            Locale::En,
            &reply(id, Message::TranslationInfo("stale".into()))
        ));
        assert!(!views.view_reply(
            Locale::En,
            &reply(18, Message::TranslationError("pin".into()))
        ));
        assert!(views.view_reply(
            Locale::En,
            &reply(16, Message::TranslationInfo("stale".into()))
        ));
        let settings = &mut views.settings.as_mut().unwrap().view;
        assert_eq!(settings.notice, "invalid provider");
        let refresh = settings.translation_id();
        settings.invalid_translation("local validation");
        assert!(views.view_reply(
            Locale::En,
            &reply(refresh, Message::TranslationInfo("late".into()))
        ));
        let settings = views.settings.take().unwrap().view;
        assert_eq!(settings.translation_info.as_deref(), Some("{}"));
        assert_eq!(settings.notice, "local validation");
        assert!(views.view_reply(
            Locale::En,
            &reply(17, Message::TranslationInfo("late".into()))
        ));
    }
}
