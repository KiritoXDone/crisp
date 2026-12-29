//! Passive grabs deliver only the registered chords on a private X11 connection.
use super::{RustConnection, connect_x11, events::EventThread};
use crate::{
    HotkeyEvent, HotkeySpec,
    hotkey::{encode, x11_encode, x11_keycode},
};
use std::{collections::HashMap, io};
use x11rb::{
    connection::Connection as _,
    errors::ReplyError,
    protocol::{Event, xproto::*},
    wrapper::ConnectionExt as _,
};

struct Grabs {
    conn: RustConnection,
    root: Window,
    keys: HashMap<(Keycode, ModMask), u32>,
}

impl Grabs {
    fn grab(&mut self, code: Keycode, modifiers: ModMask, id: u32) -> Result<(), ReplyError> {
        for locks in [
            ModMask::default(),
            ModMask::LOCK,
            ModMask::M2,
            ModMask::LOCK | ModMask::M2,
        ] {
            let mask = modifiers | locks;
            self.conn
                .grab_key(
                    false,
                    self.root,
                    mask,
                    code,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )?
                .check()?;
            self.keys.insert((code, mask), id);
        }
        Ok(())
    }

    fn event(&self, event: Event) -> Option<HotkeyEvent> {
        let Event::KeyPress(key) = event else {
            return None;
        };
        if key.response_type != KEY_PRESS_EVENT || key.event != self.root {
            return None;
        }
        // Only the low byte contains keyboard modifiers. Mouse buttons
        // can be held during a capture shortcut.
        let mask = ModMask::from(u16::from(key.state) & 0xff);
        let &id = self.keys.get(&(key.detail, mask))?;
        Some(HotkeyEvent { id })
    }
}

impl Drop for Grabs {
    fn drop(&mut self) {
        // This also rolls back a partially installed set on any error,
        // including failure to spawn the listener.
        for &(code, mask) in self.keys.keys() {
            let _ = self.conn.ungrab_key(code, self.root, mask);
        }
        let _ = self.conn.flush();
        // A new connection may immediately try the same chords.
        let _ = self.conn.sync();
    }
}

pub(crate) fn register(
    specs: &[HotkeySpec],
    notify: impl Fn(HotkeyEvent) + Send + Sync + 'static,
) -> io::Result<EventThread> {
    let (conn, screen) = connect_x11()?;
    let keys = encode(specs, x11_encode)?;
    let setup = conn.setup();
    let root = setup.roots[screen].root;
    let first = setup.min_keycode;
    let count = setup
        .max_keycode
        .checked_sub(first)
        .and_then(|n| n.checked_add(1))
        .ok_or_else(|| io::Error::other("invalid X11 keycode range"))?;
    let mapping = conn
        .get_keyboard_mapping(first, count)
        .map_err(io::Error::other)?
        .reply()
        .map_err(io::Error::other)?;
    let mut grabs = Grabs {
        conn,
        root,
        keys: HashMap::new(),
    };
    for key in keys {
        let code = x11_keycode(
            first,
            mapping.keysyms_per_keycode,
            &mapping.keysyms,
            key.key,
        )
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unmapped X11 hotkey"))?;
        let modifiers = ModMask::from(key.modifiers as u16);
        if grabs.keys.contains_key(&(code, modifiers)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "duplicate X11 chord",
            ));
        }
        grabs
            .grab(code, modifiers, key.id)
            .map_err(io::Error::other)?;
    }
    EventThread::start("hotkeys", move |listener| {
        let _ = listener.listen(&grabs.conn, |event| {
            if let Some(key) = grabs.event(event) {
                notify(key);
            }
        });
    })
}

#[test]
fn registered_chords_accept_both_locks_but_not_synthetic_presses() {
    let Ok((conn, _)) = connect_x11() else { return };
    // Exercise real grabs on a private unmapped window, isolated from any
    // shortcuts the desktop may already own.
    let root = conn.generate_id().unwrap();
    let code = conn.setup().min_keycode;
    conn.create_window(
        0,
        root,
        conn.setup().roots[0].root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new(),
    )
    .unwrap()
    .check()
    .unwrap();
    let mut grabs = Grabs {
        conn,
        root,
        keys: HashMap::new(),
    };
    grabs.grab(code, ModMask::CONTROL, u32::MAX).unwrap();
    for locks in [
        KeyButMask::default(),
        KeyButMask::LOCK,
        KeyButMask::MOD2,
        KeyButMask::LOCK | KeyButMask::MOD2,
    ] {
        let mut key = KeyPressEvent {
            response_type: KEY_PRESS_EVENT,
            detail: code,
            event: root,
            state: KeyButMask::CONTROL | locks | KeyButMask::BUTTON1,
            ..Default::default()
        };
        assert_eq!(
            grabs.event(Event::KeyPress(key)),
            Some(HotkeyEvent { id: u32::MAX })
        );
        key.response_type |= 0x80;
        assert_eq!(grabs.event(Event::KeyPress(key)), None);
    }
}
