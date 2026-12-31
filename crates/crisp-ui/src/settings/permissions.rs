//! The wizard, diagnostics and sidebar share a single read-only permission
//! snapshot. Only an explicit button click may ask macOS for access.
use super::*;

const INTERVAL: Duration = Duration::from_millis(750);
const WAIT: Duration = Duration::from_secs(90);

#[derive(Default)]
pub(super) struct Permissions {
    pub(super) lost_focus: bool,
    pub(super) accessibility: Availability,
    open_error: Option<io::ErrorKind>,
    pending: Option<PermissionPane>,
    next: Option<Duration>,
    until: Duration,
}

impl Permissions {
    pub(super) fn enter(&mut self) {
        // The System Settings sheet can return focus before TCC has updated.
        self.next = Some(Duration::ZERO);
        self.open_error = None;
    }

    pub(super) fn leave(&mut self) {
        self.next = None;
        self.pending = None;
        self.open_error = None;
    }

    pub(super) fn request(&mut self, ui: &mut Ui<'_>, pane: PermissionPane) {
        self.requested(pane, open_permission_settings(pane));
        ui.request_repaint();
    }

    fn requested(&mut self, pane: PermissionPane, result: io::Result<()>) {
        self.enter();
        self.pending = result.is_ok().then_some(pane);
        self.open_error = result.err().map(|error| error.kind());
    }

    pub(super) fn problem(&self, l: Locale) -> Option<&'static str> {
        Some(match self.open_error? {
            io::ErrorKind::Unsupported => t(
                l,
                "当前平台不支持打开隐私设置。",
                "Opening privacy settings is unsupported on this platform.",
            ),
            _ => t(
                l,
                "无法打开系统设置，请手动检查权限。",
                "Could not open System Settings. Check permissions manually.",
            ),
        })
    }

    pub(super) fn update(
        &mut self,
        ui: &mut Ui<'_>,
        caps: &mut PlatformCapabilities,
        diagnostics: bool,
    ) {
        let now = ui.elapsed();
        if let Some(delay) = self.tick(now, caps, || {
            (
                crisp_platform::screen_capture_availability(),
                if diagnostics && cfg!(target_os = "macos") {
                    crisp_platform::accessibility_availability()
                } else {
                    Availability::Unsupported
                },
            )
        }) {
            ui.request_repaint_after(delay);
        }
    }

    // Retry only for a bounded window. A system prompt need not produce
    // separate focus-out and focus-in frames. Never poll OCR or the clipboard.
    fn tick(
        &mut self,
        now: Duration,
        caps: &mut PlatformCapabilities,
        read: impl FnOnce() -> (Availability, Availability),
    ) -> Option<Duration> {
        let next = self.next?;
        if now < next {
            return Some(next - now);
        }
        if next.is_zero() {
            self.until = now
                + if self.pending.is_some() {
                    WAIT
                } else {
                    INTERVAL * 3
                };
        }
        let (screen, ax) = read();
        caps.screen_capture = screen;
        self.accessibility = ax;
        let missing = match self.pending {
            Some(PermissionPane::ScreenRecording) => screen == Availability::NeedsPermission,
            Some(PermissionPane::Accessibility) => ax == Availability::NeedsPermission,
            None => [screen, ax].contains(&Availability::NeedsPermission),
        };
        if !missing {
            self.pending = None;
        }
        if !cfg!(target_os = "macos") || !missing || now >= self.until {
            self.next = None;
            return None;
        }
        self.next = Some(now + INTERVAL);
        Some(INTERVAL)
    }

    pub(super) fn status(ui: &mut Ui<'_>, l: Locale, access: Availability) {
        if cfg!(target_os = "macos") && access == Availability::Available {
            ui.badge(t(l, "已允许", "Allowed")).success();
        } else if cfg!(target_os = "macos") && access == Availability::NeedsPermission {
            ui.badge(t(l, "未允许", "Not allowed")).warning();
        } else {
            ui.text(i18n::availability_label(l, access))
                .muted()
                .text_sm();
        }
    }

    pub(super) fn check_again(&mut self, ui: &mut Ui<'_>, l: Locale) {
        if ui
            .button(t(l, "重新检测", "Check again"))
            .small()
            .ghost()
            .icon(IconName::Refresh)
            .clicked()
        {
            self.enter();
            // Refresh in the next frame before drawing the status rows.
            ui.request_repaint();
        }
    }

    pub(super) fn sidebar(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        caps: &mut PlatformCapabilities,
        refocused: bool,
    ) {
        if self.pending == Some(PermissionPane::ScreenRecording) {
            if refocused {
                self.enter();
            }
            self.update(ui, caps, false);
        }
        if !cfg!(target_os = "macos") || caps.screen_capture != Availability::NeedsPermission {
            return;
        }
        if ui
            .button(t(l, "打开隐私设置", "Open Privacy Settings"))
            .small()
            .clicked()
        {
            self.request(ui, PermissionPane::ScreenRecording);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    use Availability::{Available, NeedsPermission, Unsupported};

    #[test]
    fn opening_privacy_settings_preserves_the_sidebar_and_viewport() {
        use cpui::{App, Context, Offscreen, Theme};

        struct Panel(SettingsView);
        impl App for Panel {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                self.0.show(ui);
            }
        }

        let pane = PermissionPane::ScreenRecording;
        for (w, h) in [(640., 460.), (800., 560.)] {
            let mut ctx = Context::new(Theme::light());
            let mut screen = Offscreen::new(w, h, 1.).unwrap();
            let caps = PlatformCapabilities {
                screen_capture: Availability::NeedsPermission,
                ..Default::default()
            };
            let mut panel = Panel(SettingsView::new(caps, Duration::from_secs(25)));
            panel.0.preferences.language = UiLanguageDto::ZhCn;
            ctx.frame(&mut screen, &mut panel);
            ctx.frame(&mut screen, &mut panel);
            let before = screen.snapshot().pixels.clone();
            let rail = crate::settings::NAV_WIDTH as usize;
            // Simulate an accepted request, without asking the test host for access.
            panel.0.permission.requested(pane, Ok(()));
            panel
                .0
                .permission
                .tick(Duration::from_secs(5), &mut panel.0.capabilities, || {
                    (Availability::NeedsPermission, Availability::NeedsPermission)
                });
            ctx.frame(&mut screen, &mut panel);
            assert!(
                before == screen.snapshot().pixels,
                "permission request changed the layout at {w}×{h}"
            );
            panel
                .0
                .permission
                .requested(pane, Err(io::ErrorKind::Unsupported.into()));
            ctx.frame(&mut screen, &mut panel);
            assert!(
                before
                    .chunks_exact(w as usize)
                    .zip(screen.snapshot().pixels.chunks_exact(w as usize))
                    .all(|(a, b)| a[..rail] == b[..rail])
            );
            let error = panel.0.permission.problem(Locale::ZhCn).unwrap();
            let tree = ctx.accessibility();
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some("查看错误详情"))
            );
            assert!(
                !tree
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(error) || n.value() == Some(error))
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn delayed_grant_without_focus_change_updates_only_permissions_and_stops_waking() {
        let mut caps = PlatformCapabilities {
            screen_capture: NeedsPermission,
            offline_ocr: Unsupported,
            ..Default::default()
        };
        let mut state = Permissions::default();
        state.requested(PermissionPane::ScreenRecording, Ok(()));
        let read = || (NeedsPermission, NeedsPermission);
        assert_eq!(state.tick(Duration::ZERO, &mut caps, read), Some(INTERVAL));
        assert_eq!(
            state.tick(INTERVAL / 2, &mut caps, || panic!("probe per frame")),
            Some(INTERVAL / 2)
        );
        // The user changes the other switch first. Never infer screen permission.
        state.tick(INTERVAL * 5, &mut caps, || (NeedsPermission, Available));
        assert_eq!(state.accessibility, Available);
        assert_eq!(caps.screen_capture, NeedsPermission);
        assert_eq!(state.pending, Some(PermissionPane::ScreenRecording));
        assert_eq!(state.problem(Locale::ZhCn), None);
        assert_eq!(
            state.tick(INTERVAL * 6, &mut caps, || (Available, Available)),
            None
        );
        assert_eq!(caps.screen_capture, Available);
        assert_eq!(caps.offline_ocr, Unsupported);
        assert_eq!(state.pending, None);
        assert_eq!(
            state.tick(WAIT, &mut caps, || panic!("still polling")),
            None
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn denied_request_times_out_and_rechecks_on_return_without_a_new_prompt() {
        let mut state = Permissions::default();
        let mut caps = PlatformCapabilities::default();
        state.enter();
        state.pending = Some(PermissionPane::Accessibility);
        let read = || (Available, NeedsPermission);
        state.tick(Duration::ZERO, &mut caps, read);
        assert_eq!(state.tick(WAIT, &mut caps, read), None);
        assert_eq!(state.accessibility, NeedsPermission);
        state.enter();
        state.tick(WAIT, &mut caps, || (NeedsPermission, Available));
        assert_eq!(state.accessibility, Available);
        assert_eq!(caps.screen_capture, NeedsPermission);
        state.enter();
        state.leave();
        assert_eq!(state.tick(WAIT, &mut caps, || panic!("left page")), None);
    }
}
