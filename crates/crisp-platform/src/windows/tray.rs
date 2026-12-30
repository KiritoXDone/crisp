//! A hidden top-level window receives Explorer broadcasts as well as icon
//! callbacks. TrackPopupMenuEx runs a nested message loop on this same thread.
use crate::{TrayAction, TrayEvent, TrayMenuState};
use std::{
    cell::{Cell, RefCell},
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::{null, null_mut},
    rc::{Rc, Weak},
    sync::Mutex,
};
use windows_sys::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Input::KeyboardAndMouse::GetDoubleClickTime, Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

const CLASS: *const u16 = w!("Crisp.Tray");
const ICON: u32 = WM_APP + 1;
const COMMAND: u32 = WM_APP + 2;
const HISTORY: u32 = 6;
const PAUSE: u32 = 9;

// Never send pointers through the message queue. Coalesce state while the
// owner is busy and keep stop sticky, even if an update races with shutdown.
struct Mailbox {
    generation: usize,
    hwnd: usize,
    update: Option<TrayMenuState>,
    keys: Option<Vec<crate::HotkeySpec>>,
    stop: bool,
}

static MAILBOX: Mutex<Mailbox> = Mutex::new(Mailbox {
    generation: 0,
    hwnd: 0,
    update: None,
    keys: None,
    stop: false,
});

pub(crate) fn post(generation: usize, state: Option<TrayMenuState>) {
    enqueue(generation, state, None);
}

pub(crate) fn post_hotkeys(generation: usize, specs: &[crate::HotkeySpec]) {
    enqueue(generation, None, Some(specs.to_vec()));
}

fn enqueue(generation: usize, state: Option<TrayMenuState>, keys: Option<Vec<crate::HotkeySpec>>) {
    let mut mail = MAILBOX.lock().unwrap_or_else(|e| e.into_inner());
    if mail.generation != generation || mail.hwnd == 0 || mail.stop {
        return;
    }
    let pending = mail.update.is_some() || mail.keys.is_some();
    if keys.is_some() {
        mail.keys = keys;
    } else if state.is_some() {
        mail.update = state;
    } else {
        mail.stop = true;
    }
    if !pending {
        // SAFETY: Drop invalidates the HWND under this lock before teardown.
        // The receiver also checks the generation if Windows recycles the HWND.
        unsafe { PostMessageW(mail.hwnd as HWND, COMMAND, generation, 0) };
    }
}

struct Menu(HMENU, RefCell<Vec<crate::HotkeySpec>>);

impl Menu {
    fn new(state: TrayMenuState) -> io::Result<Self> {
        // SAFETY: The newly allocated popup belongs exclusively to this guard.
        let menu = Self(unsafe { CreatePopupMenu() }, RefCell::default());
        if menu.0.is_null() {
            return Err(io::Error::last_os_error());
        }
        for (tag, text) in [
            (1, "Capture Region"),
            (2, "Capture Full Display"),
            (12, "Scroll Capture"),
            (13, "Record Region"),
            (3, "Recall Last Capture"),
            (4, "Translate Screen Region"),
            (5, "Whiteboard / Draw"),
            (0, ""),
            (HISTORY, "Clipboard History"),
            (7, "Top Staging Shelf"),
            (8, "Collage Studio"),
            (PAUSE, "Pause Clipboard History"),
            (0, ""),
            (10, "Settings && Permissions..."),
            (11, "Quit Crisp"),
        ] {
            let flags = if tag == 0 { MF_SEPARATOR } else { MF_STRING };
            let label: Vec<_> = text.encode_utf16().chain([0]).collect();
            // SAFETY: AppendMenuW copies the terminated label during the call.
            if unsafe { AppendMenuW(menu.0, flags, tag as usize, label.as_ptr()) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        menu.update(state)?;
        Ok(menu)
    }

    fn update(&self, state: TrayMenuState) -> io::Result<()> {
        let history = format!("Clipboard History ({})", state.history_count);
        let keys = self.1.borrow();
        for (id, tag, title) in [
            (1, 1, "Capture Region"),
            (2, 2, "Capture Full Display"),
            (3, HISTORY, history.as_str()),
            (4, 12, "Scroll Capture"),
            (5, 13, "Record Region"),
            (6, 4, "Translate Screen Region"),
            (7, 3, "Recall Last Capture"),
            (8, 7, "Top Staging Shelf"),
            (9, 8, "Collage Studio"),
            (10, 5, "Whiteboard / Draw"),
            (11, 10, "Settings && Permissions..."),
        ] {
            let mut label = title.to_owned();
            if let Some(key) = keys.iter().find(|spec| spec.id == id) {
                label.push('\t');
                label.push_str(&crate::format_hotkey(key.modifiers, key.key));
            }
            let wide: Vec<_> = label.encode_utf16().chain([0]).collect();
            // SAFETY: ModifyMenuW copies the terminated string into this live menu.
            if unsafe {
                ModifyMenuW(
                    self.0,
                    tag,
                    MF_BYCOMMAND
                        | MF_STRING
                        | if state.capture_disabled && matches!(tag, 1 | 2 | 12) {
                            MF_GRAYED
                        } else {
                            0
                        },
                    tag as usize,
                    wide.as_ptr(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        let checked = if state.history_paused {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        };
        // SAFETY: PAUSE is a valid command in this owned menu.
        if unsafe { CheckMenuItem(self.0, PAUSE, MF_BYCOMMAND | checked) } == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: This standalone popup was never attached to a window.
            unsafe { DestroyMenu(self.0) };
        }
    }
}

thread_local! {
    // Release the borrow before dispatch. Nested menu messages need to be
    // able to update the checkmark or cancel tracking during a callback.
    static CURRENT: RefCell<Weak<Window>> = const { RefCell::new(Weak::new()) };
}

pub(crate) struct Window {
    pub(crate) generation: usize,
    instance: HINSTANCE,
    icon: NOTIFYICONDATAW,
    taskbar_created: u32,
    menu: Menu,
    state: Cell<TrayMenuState>,
    tracking: Cell<bool>,
    stopped: Cell<bool>,
    last_click: Cell<Option<u32>>,
    on_open: Box<dyn Fn()>,
    notify: Box<dyn Fn(TrayEvent)>,
}

impl Window {
    pub(crate) fn new(
        state: TrayMenuState,
        on_open: impl Fn() + 'static,
        notify: impl Fn(TrayEvent) + 'static,
    ) -> io::Result<Rc<Self>> {
        let window = Self::create(state, on_open, notify)?;
        window.add_icon()?;
        Ok(window)
    }

    fn create(
        state: TrayMenuState,
        on_open: impl Fn() + 'static,
        notify: impl Fn(TrayEvent) + 'static,
    ) -> io::Result<Rc<Self>> {
        let menu = Menu::new(state)?;
        // SAFETY: All names are static UTF-16 strings or integer resources.
        // LoadIconW returns shared icons that must not be destroyed by us.
        let (instance, taskbar_created, icon) = unsafe {
            let instance = GetModuleHandleW(null());
            let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
            let mut icon = LoadIconW(instance, std::ptr::without_provenance(1));
            if icon.is_null() {
                icon = LoadIconW(null_mut(), IDI_APPLICATION);
            }
            (instance, taskbar_created, icon)
        };
        if instance.is_null() || taskbar_created == 0 || icon.is_null() {
            return Err(io::Error::last_os_error());
        }
        let class = WNDCLASSW {
            hInstance: instance,
            lpfnWndProc: Some(window_proc),
            lpszClassName: CLASS,
            ..Default::default()
        };
        // SAFETY: The private class is registered once per live controller.
        // A hidden, unowned popup receives TaskbarCreated unlike HWND_MESSAGE.
        let hwnd = unsafe {
            if RegisterClassW(&class) == 0 {
                return Err(io::Error::last_os_error());
            }
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                CLASS,
                w!("Crisp"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                let error = io::Error::last_os_error();
                UnregisterClassW(CLASS, instance);
                return Err(error);
            }
            hwnd
        };
        let generation = {
            let mut mail = MAILBOX.lock().unwrap_or_else(|e| e.into_inner());
            let Some(generation) = mail.generation.checked_add(1) else {
                drop(mail);
                // SAFETY: The window and its class have not been published.
                unsafe {
                    DestroyWindow(hwnd);
                    UnregisterClassW(CLASS, instance);
                }
                return Err(io::Error::other("tray generation exhausted"));
            };
            mail.generation = generation;
            mail.hwnd = hwnd as usize;
            generation
        };
        let mut tip = [0; 128];
        for (unit, c) in tip.iter_mut().zip("Crisp".encode_utf16()) {
            *unit = c;
        }
        let window = Rc::new(Self {
            generation,
            instance,
            icon: NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: ICON,
                hIcon: icon,
                szTip: tip,
                ..Default::default()
            },
            taskbar_created,
            menu,
            state: Cell::new(state),
            tracking: Cell::new(false),
            stopped: Cell::new(false),
            last_click: Cell::new(None),
            on_open: Box::new(on_open),
            notify: Box::new(notify),
        });
        CURRENT.set(Rc::downgrade(&window));
        Ok(window)
    }

    fn add_icon(&self) -> io::Result<()> {
        // SAFETY: The sized record refers to our live window and shared icon.
        if unsafe { Shell_NotifyIconW(NIM_ADD, &self.icon) } == 0 {
            return Err(io::Error::other("could not add Crisp notification icon"));
        }
        Ok(())
    }

    pub(crate) fn run(&self) -> io::Result<()> {
        let mut msg = MSG::default();
        while !self.stopped.get() {
            // A saturated queue can reject PostMessageW. Drain pending work
            // before waiting again, even if the wake itself was lost.
            self.commands();
            if self.stopped.get() {
                break;
            }
            // SAFETY: Dispatch only messages retrieved on the window's owner
            // thread, with storage valid until DispatchMessageW returns.
            unsafe {
                match GetMessageW(&mut msg, null_mut(), 0, 0) {
                    -1 => return Err(io::Error::last_os_error()),
                    0 => break,
                    _ => {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
        Ok(())
    }

    fn commands(&self) {
        let (update, keys, stop) = {
            let mut mail = MAILBOX.lock().unwrap_or_else(|e| e.into_inner());
            (mail.update.take(), mail.keys.take(), mail.stop)
        };
        if stop {
            self.stopped.set(true);
            if self.tracking.get() {
                // SAFETY: Our popup is tracking on this same thread.
                unsafe { EndMenu() };
            }
        } else if update.is_some() || keys.is_some() {
            if let Some(keys) = keys {
                self.menu.1.replace(keys);
            }
            let state = update.unwrap_or(self.state.get());
            self.state.set(state);
            let _ = self.menu.update(state);
        }
    }

    fn select(&self, action: TrayAction) {
        if action == TrayAction::Quit {
            self.stopped.set(true);
        }
        (self.notify)(self.state.get().requested(action));
    }

    fn popup(&self) {
        let mut point = POINT::default();
        // SAFETY: The cursor query writes one POINT supplied by the caller.
        if unsafe { GetCursorPos(&mut point) } == 0 {
            return;
        }
        (self.on_open)();
        self.tracking.set(true);
        let hwnd = self.icon.hWnd;
        // SAFETY: The window and popup remain owned across nested dispatch.
        // Foreground ownership and WM_NULL allow normal outside-click dismissal.
        let tag = unsafe {
            SetForegroundWindow(hwnd);
            let tag = TrackPopupMenuEx(
                self.menu.0,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                hwnd,
                null(),
            );
            PostMessageW(hwnd, WM_NULL, 0, 0);
            tag
        };
        self.tracking.set(false);
        if !self.stopped.get()
            && let Some(action) = TrayAction::from_tag(tag)
        {
            self.select(action);
        }
    }

    fn dispatch(&self, msg: u32, w: WPARAM, l: LPARAM) -> bool {
        match msg {
            COMMAND if w == self.generation => self.commands(),
            WM_CLOSE => post(self.generation, None),
            id if id == self.taskbar_created => {
                let _ = self.add_icon();
            }
            ICON if w == self.icon.uID as usize && !self.tracking.get() => match l as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    // The first release already opened history on a double click.
                    // SAFETY: Both queries read scalar message/system timing.
                    let (now, interval) =
                        unsafe { (GetMessageTime() as u32, GetDoubleClickTime()) };
                    if self
                        .last_click
                        .get()
                        .is_none_or(|last| now.wrapping_sub(last) > interval)
                    {
                        self.last_click.set(Some(now));
                        self.select(TrayAction::OpenHistory);
                    }
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => self.popup(),
                _ => {}
            },
            _ => return false,
        }
        true
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let handled = catch_unwind(AssertUnwindSafe(|| {
        let current = CURRENT.with(|slot| slot.borrow().upgrade());
        current.is_some_and(|window| window.icon.hWnd == hwnd && window.dispatch(msg, w, l))
    }));
    if handled.unwrap_or(true) {
        return 0;
    }
    // SAFETY: Forward untouched Win32 arguments, including creation messages.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = CURRENT.try_with(|slot| slot.replace(Weak::new()));
        {
            let mut mail = MAILBOX.lock().unwrap_or_else(|e| e.into_inner());
            mail.hwnd = 0;
            mail.update = None;
            mail.keys = None;
            mail.stop = false;
        }
        // SAFETY: The last Rc drops on the owner thread. In-flight callbacks
        // can no longer upgrade the weak reference during native destruction.
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &self.icon);
            DestroyWindow(self.icon.hWnd);
            UnregisterClassW(CLASS, self.instance);
        }
    }
}

#[test]
fn hidden_window_rejects_stale_commands_and_releases_callbacks() {
    // Exercise the real message queue without needing an Explorer session.
    let old = Window::create(Default::default(), || {}, |_| {}).unwrap();
    let stale = old.generation;
    post(stale, None);
    drop(old);
    let events = Rc::new(RefCell::new(Vec::new()));
    let recorded = events.clone();
    let current = Window::create(
        Default::default(),
        || {},
        move |e| recorded.borrow_mut().push(e),
    )
    .unwrap();
    let confirmed = TrayMenuState {
        history_count: u64::MAX,
        capture_disabled: false,
        history_paused: true,
    };
    let generation = current.generation;
    std::thread::spawn(move || {
        post(generation, Some(confirmed));
        post(stale, Some(Default::default()));
        post(stale, None);
    })
    .join()
    .unwrap();
    current.commands();
    assert!(!current.stopped.get());
    current.select(TrayAction::TogglePause);
    assert_eq!(current.state.get(), confirmed);
    assert_eq!(
        events.borrow().as_slice(),
        &[confirmed.requested(TrayAction::TogglePause)]
    );
    // SAFETY: The menu and both command IDs belong to the live test window.
    unsafe {
        assert_ne!(
            GetMenuState(current.menu.0, PAUSE, MF_BYCOMMAND) & MF_CHECKED,
            0
        );
        let mut label = [0; 64];
        let len = GetMenuStringW(
            current.menu.0,
            HISTORY,
            label.as_mut_ptr(),
            64,
            MF_BYCOMMAND,
        );
        assert_eq!(
            String::from_utf16_lossy(&label[..len as usize]),
            format!("Clipboard History ({})", u64::MAX)
        );
    }
    // SAFETY: Both messages are sent to the owned test window. WM_CLOSE
    // exercises the same stop request as a worker without a visible tray.
    unsafe {
        assert_ne!(
            PostMessageW(current.icon.hWnd, ICON, 1, WM_LBUTTONUP as LPARAM),
            0
        );
        assert_ne!(PostMessageW(current.icon.hWnd, WM_CLOSE, 0, 0), 0);
    }
    current.run().unwrap();
    assert_eq!(
        events.borrow().last(),
        Some(&confirmed.requested(TrayAction::OpenHistory))
    );
    drop(current);
    assert_eq!(Rc::strong_count(&events), 1);
}
