//! Native agent menu. Headless entry points never construct an application.
use std::{io, marker::PhantomData, rc::Rc};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrayMenuState {
    pub history_paused: bool,
    pub history_count: u64,
    pub capture_disabled: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TraySpec {
    pub initial_state: TrayMenuState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    CaptureRegion,
    CaptureFullDisplay,
    ScrollCapture,
    RecordRegion,
    RecallLastCapture,
    QuickTranslate,
    OpenDraw,
    OpenHistory,
    OpenShelf,
    OpenCollage,
    TogglePause,
    OpenSettings,
    Quit,
}

#[cfg(any(target_os = "macos", windows, test))]
impl TrayAction {
    pub(crate) fn from_tag(tag: i32) -> Option<Self> {
        Some(match tag {
            1 => Self::CaptureRegion,
            2 => Self::CaptureFullDisplay,
            3 => Self::RecallLastCapture,
            4 => Self::QuickTranslate,
            5 => Self::OpenDraw,
            6 => Self::OpenHistory,
            7 => Self::OpenShelf,
            8 => Self::OpenCollage,
            9 => Self::TogglePause,
            10 => Self::OpenSettings,
            11 => Self::Quit,
            12 => Self::ScrollCapture,
            13 => Self::RecordRegion,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayEvent {
    pub action: TrayAction,
    /// TogglePause carries the requested value until TrayHandle::update confirms it.
    pub state: TrayMenuState,
}

#[cfg(any(windows, test))]
impl TrayMenuState {
    pub(crate) fn requested(mut self, action: TrayAction) -> TrayEvent {
        if action == TrayAction::TogglePause {
            self.history_paused = !self.history_paused;
        }
        TrayEvent {
            action,
            state: self,
        }
    }
}

/// Owns the native status item on the main thread. Dropping the controller
/// removes the item, releases the callback and invalidates pending commands.
#[must_use]
pub struct TrayController {
    handle: TrayHandle,
    #[cfg(windows)]
    native: Rc<crate::windows::tray::Window>,
    _main_thread: PhantomData<Rc<()>>,
}

/// A worker may post state changes or request shutdown without polling.
/// Commands for a closed menu are ignored, even after a new menu starts.
#[derive(Debug, Clone, Copy)]
pub struct TrayHandle {
    #[cfg(target_os = "macos")]
    generation: u64,
    #[cfg(windows)]
    generation: usize,
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn crisp_tray_create(
        paused: bool,
        count: u64,
        notify: &block2::Block<dyn Fn(i32, u8, u64)>,
    ) -> u64;
    fn crisp_tray_run();
    fn crisp_tray_destroy();
    fn crisp_tray_update(generation: u64, paused: bool, count: u64, capture_disabled: bool);
    fn crisp_tray_stop(generation: u64);
}

impl TrayController {
    /// Call on the main thread in interactive agent mode only.
    pub fn new(
        spec: TraySpec,
        notify: impl Fn(TrayEvent) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::with_menu_open(spec, || {}, notify)
    }

    /// Request fresh state when the user opens the menu. Return immediately
    /// and post the result with [`TrayHandle::update`] from the coordinator.
    pub fn with_menu_open(
        spec: TraySpec,
        on_open: impl Fn() + Send + Sync + 'static,
        notify: impl Fn(TrayEvent) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        #[cfg(target_os = "macos")]
        {
            let state = spec.initial_state;
            let block = block2::RcBlock::new(move |tag, paused: u8, history_count| {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if tag == 0 {
                        on_open();
                    } else if let Some(action) = TrayAction::from_tag(tag) {
                        notify(TrayEvent {
                            action,
                            state: TrayMenuState {
                                history_paused: paused != 0,
                                capture_disabled: false,
                                history_count,
                            },
                        });
                    }
                }));
            });
            // SAFETY: The adapter checks thread and singleton ownership before
            // touching AppKit. It copies the 'static, thread-safe callback.
            let generation =
                unsafe { crisp_tray_create(state.history_paused, state.history_count, &block) };
            if generation == 0 {
                return Err(io::Error::other(
                    "could not create main-thread accessory tray",
                ));
            }
            Ok(Self {
                handle: TrayHandle { generation },
                _main_thread: PhantomData,
            })
        }
        #[cfg(windows)]
        {
            let native = crate::windows::tray::Window::new(spec.initial_state, on_open, notify)?;
            Ok(Self {
                handle: TrayHandle {
                    generation: native.generation,
                },
                native,
                _main_thread: PhantomData,
            })
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = (spec, on_open, notify);
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    pub fn handle(&self) -> TrayHandle {
        self.handle
    }

    /// Run until Quit or a stop request, then release the status item.
    pub fn run(self) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            // SAFETY: Only the unique, main-thread controller can start the loop.
            unsafe { crisp_tray_run() };
            crate::macos::hotkeys::clear();
            Ok(())
        }
        #[cfg(windows)]
        {
            self.native.run()
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            Err(io::ErrorKind::Unsupported.into())
        }
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        // SAFETY: This controller exclusively owns the main-thread registration.
        unsafe {
            crisp_tray_destroy()
        }
    }
}

impl TrayHandle {
    pub fn update(&self, state: TrayMenuState) {
        #[cfg(target_os = "macos")]
        // SAFETY: Only copied scalars are queued to the AppKit thread.
        unsafe {
            crisp_tray_update(
                self.generation,
                state.history_paused,
                state.history_count,
                state.capture_disabled,
            )
        }
        #[cfg(windows)]
        crate::windows::tray::post(self.generation, Some(state));
        #[cfg(not(any(target_os = "macos", windows)))]
        let _ = state;
    }

    /// Replace all shortcut hints. An absent spec clears the previous hint.
    pub fn update_hotkeys(&self, specs: &[crate::HotkeySpec]) {
        #[cfg(target_os = "macos")]
        crate::macos::hotkeys::update_menu(self.generation, specs);
        #[cfg(windows)]
        crate::windows::tray::post_hotkeys(self.generation, specs);
        #[cfg(target_os = "linux")]
        let _ = specs;
    }

    pub fn stop(&self) {
        #[cfg(target_os = "macos")]
        // SAFETY: The main queue validates this generation before stopping.
        unsafe {
            crisp_tray_stop(self.generation)
        }
        #[cfg(windows)]
        crate::windows::tray::post(self.generation, None);
    }
}

/// Convenience entry point for agents that need no external menu updates.
pub fn start_tray_loop(
    spec: TraySpec,
    notify: impl Fn(TrayEvent) + Send + Sync + 'static,
) -> io::Result<()> {
    TrayController::new(spec, notify)?.run()
}

#[cfg(test)]
mod tests {
    use super::TrayAction::{self, *};

    #[test]
    fn pause_requests_do_not_change_confirmed_menu_state() {
        let state = super::TrayMenuState {
            history_paused: false,
            history_count: u64::MAX,
            capture_disabled: false,
        };
        let requested = state.requested(TogglePause).state;
        assert!(requested.history_paused);
        assert_eq!(requested.history_count, u64::MAX);
        assert_eq!(state.requested(TogglePause).state, requested);
        assert_eq!(state.requested(OpenHistory).state, state);
        assert_eq!(requested.requested(TogglePause).state, state);
    }

    #[test]
    fn native_menu_tags_map_to_distinct_actions() {
        for (tag, action) in [
            (1, CaptureRegion),
            (2, CaptureFullDisplay),
            (3, RecallLastCapture),
            (4, QuickTranslate),
            (5, OpenDraw),
            (6, OpenHistory),
            (7, OpenShelf),
            (8, OpenCollage),
            (9, TogglePause),
            (10, OpenSettings),
            (11, Quit),
            (12, ScrollCapture),
            (13, RecordRegion),
        ] {
            assert_eq!(TrayAction::from_tag(tag), Some(action));
        }
        for tag in [-1, 0, 14] {
            assert_eq!(TrayAction::from_tag(tag), None);
        }
    }
}
