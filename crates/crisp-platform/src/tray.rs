//! Opt-in native agent menu. Headless entry points never construct an application.
use std::{io, marker::PhantomData, rc::Rc};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrayMenuState {
    pub history_paused: bool,
    pub history_count: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TraySpec {
    pub initial_state: TrayMenuState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    CaptureRegion,
    CaptureFullDisplay,
    ClipboardHistory,
    ToggleHistory,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayEvent {
    pub action: TrayAction,
    /// Includes the new value when the pause item has just been toggled.
    pub state: TrayMenuState,
}

/// Owns the native status item on the main thread. Dropping the controller
/// removes the item, releases the callback and invalidates pending commands.
#[must_use]
pub struct TrayController {
    handle: TrayHandle,
    _main_thread: PhantomData<Rc<()>>,
}

/// A worker may post state changes or request shutdown without polling.
/// Commands for a closed menu are ignored, even after a new menu starts.
#[derive(Debug, Clone, Copy)]
pub struct TrayHandle {
    #[cfg(target_os = "macos")]
    generation: u64,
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
    fn crisp_tray_update(generation: u64, paused: bool, count: u64);
    fn crisp_tray_stop(generation: u64);
}

impl TrayController {
    /// Call on the main thread in interactive agent mode only.
    pub fn new(
        spec: TraySpec,
        notify: impl Fn(TrayEvent) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        #[cfg(target_os = "macos")]
        {
            let state = spec.initial_state;
            let block = block2::RcBlock::new(move |tag, paused: u8, history_count| {
                let action = match tag {
                    1 => TrayAction::CaptureRegion,
                    2 => TrayAction::CaptureFullDisplay,
                    3 => TrayAction::ClipboardHistory,
                    4 => TrayAction::ToggleHistory,
                    5 => TrayAction::Quit,
                    _ => return,
                };
                let event = TrayEvent {
                    action,
                    state: TrayMenuState {
                        history_paused: paused != 0,
                        history_count,
                    },
                };
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| notify(event)));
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
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (spec, notify);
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
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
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
            crisp_tray_update(self.generation, state.history_paused, state.history_count)
        }
        #[cfg(not(target_os = "macos"))]
        let _ = state;
    }

    pub fn stop(&self) {
        #[cfg(target_os = "macos")]
        // SAFETY: The main queue validates this generation before stopping.
        unsafe {
            crisp_tray_stop(self.generation)
        }
    }
}

/// Convenience entry point for agents that need no external menu updates.
pub fn start_tray_loop(
    spec: TraySpec,
    notify: impl Fn(TrayEvent) + Send + Sync + 'static,
) -> io::Result<()> {
    TrayController::new(spec, notify)?.run()
}
