use std::io;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Modifiers {
    /// Command on macOS, Control on Windows and X11.
    pub cmd_or_ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// Command on macOS, the Windows logo key on Windows, Mod4 on X11.
    pub super_key: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyKey {
    /// ASCII letter, case insensitive. Carbon uses ANSI physical key positions.
    Letter(char),
    Digit(u8),
    /// F1 through F20.
    Function(u8),
    Space,
    Tab,
    Enter,
    Escape,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeySpec {
    pub id: u32,
    pub modifiers: Modifiers,
    pub key: HotkeyKey,
}

/// Conventional IDs for agent actions. Callers can also assign custom IDs.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    CaptureRegion = 1,
    CaptureFullDisplay = 2,
    ClipboardHistory = 3,
}

impl HotkeyAction {
    pub fn spec(self, modifiers: Modifiers, key: HotkeyKey) -> HotkeySpec {
        HotkeySpec {
            id: self as u32,
            modifiers,
            key,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyEvent {
    pub id: u32,
}

#[repr(C)]
pub(crate) struct Encoded {
    pub id: u32,
    pub modifiers: u32,
    pub key: u32,
}

#[cfg(any(target_os = "macos", test))]
fn carbon(spec: HotkeySpec) -> Option<Encoded> {
    use HotkeyKey::*;
    // HIToolbox/Events.h: kVK_ANSI_A..Z, kVK_ANSI_0..9 and kVK_F1..20.
    const LETTERS: [u32; 26] = [
        0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16,
        6,
    ];
    const DIGITS: [u32; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
    const FUNCTION: [u32; 20] = [
        122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90,
    ];
    let key = match spec.key {
        Letter(c) if c.is_ascii_alphabetic() => {
            LETTERS[(c.to_ascii_uppercase() as u8 - b'A') as usize]
        }
        Digit(n) => *DIGITS.get(n as usize)?,
        Function(n) => *FUNCTION.get(n.checked_sub(1)? as usize)?,
        Space => 49,
        Tab => 48,
        Enter => 36,
        Escape => 53,
        _ => return None,
    };
    let m = spec.modifiers;
    let modifiers = (u32::from(m.cmd_or_ctrl || m.super_key) << 8)
        | (u32::from(m.shift) << 9)
        | (u32::from(m.alt) << 11);
    Some(Encoded {
        id: spec.id,
        modifiers,
        key,
    })
}

#[cfg(any(windows, test))]
fn win32(spec: HotkeySpec) -> Option<Encoded> {
    use HotkeyKey::*;
    let key = match spec.key {
        Letter(c) if c.is_ascii_alphabetic() => c.to_ascii_uppercase() as u32,
        Digit(n @ 0..=9) => u32::from(b'0' + n),
        Function(n @ 1..=20) => 0x70 + u32::from(n - 1),
        Space => 0x20,
        Tab => 0x09,
        Enter => 0x0d,
        Escape => 0x1b,
        _ => return None,
    };
    let m = spec.modifiers;
    // MOD_ALT | MOD_CONTROL | MOD_SHIFT | MOD_WIN
    let modifiers = u32::from(m.alt)
        | (u32::from(m.cmd_or_ctrl) << 1)
        | (u32::from(m.shift) << 2)
        | (u32::from(m.super_key) << 3);
    Some(Encoded {
        id: spec.id,
        modifiers,
        key,
    })
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn x11_encode(spec: HotkeySpec) -> Option<Encoded> {
    use HotkeyKey::*;
    // Core X11 keysyms are independent of the server's keyboard layout.
    let key = match spec.key {
        Letter(c) if c.is_ascii_alphabetic() => c.to_ascii_lowercase() as u32,
        Digit(n @ 0..=9) => u32::from(b'0' + n),
        Function(n @ 1..=20) => 0xffbe + u32::from(n - 1),
        Space => 0x20,
        Tab => 0xff09,
        Enter => 0xff0d,
        Escape => 0xff1b,
        _ => return None,
    };
    let m = spec.modifiers;
    // Shift | Control | Mod1 (Alt) | Mod4 (Super).
    let modifiers = u32::from(m.shift)
        | (u32::from(m.cmd_or_ctrl) << 2)
        | (u32::from(m.alt) << 3)
        | (u32::from(m.super_key) << 6);
    Some(Encoded {
        id: spec.id,
        modifiers,
        key,
    })
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn x11_keycode(first: u8, width: u8, table: &[u32], symbol: u32) -> Option<u8> {
    let width = usize::from(width);
    if first == 0 || width == 0 || !table.len().is_multiple_of(width) || symbol == 0 {
        return None;
    }
    // Prefer the primary level to a duplicate in another group. Some
    // layouts expose digits only at shifted levels or only uppercase Latin.
    let upper = u8::try_from(symbol)
        .ok()
        .filter(u8::is_ascii_lowercase)
        .map(|c| u32::from(c.to_ascii_uppercase()));
    let matches = |&sym: &u32| sym == symbol || Some(sym) == upper;
    let mut rows = table.chunks_exact(width);
    let index = rows
        .clone()
        .position(|row| matches(&row[0]))
        .or_else(|| rows.position(|row| row.iter().any(matches)))?;
    first.checked_add(index.try_into().ok()?)
}

pub(crate) fn encode(
    specs: &[HotkeySpec],
    convert: fn(HotkeySpec) -> Option<Encoded>,
) -> io::Result<Vec<Encoded>> {
    use std::collections::HashSet;
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid or duplicate hotkey");
    if specs.is_empty() || specs.len() > 0xbfff {
        return Err(invalid());
    }
    let mut ids = HashSet::new();
    let mut chords = HashSet::new();
    specs
        .iter()
        .map(|&s| {
            let encoded = convert(s).ok_or_else(invalid)?;
            if !ids.insert(s.id) || !chords.insert((encoded.modifiers, encoded.key)) {
                return Err(invalid());
            }
            Ok(encoded)
        })
        .collect()
}

/// Keep this handle alive for as long as the registration should be active.
#[must_use]
pub struct HotkeyHandle {
    #[cfg(target_os = "macos")]
    group: std::ptr::NonNull<std::ffi::c_void>,
    #[cfg(windows)]
    _thread: crate::windows::events::MessageThread,
    #[cfg(target_os = "linux")]
    _thread: crate::linux::events::EventThread,
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn crisp_register_hotkeys(
        specs: *const Encoded,
        count: usize,
        notify: &block2::Block<dyn Fn(u32)>,
        status: *mut i32,
    ) -> *mut std::ffi::c_void;
    fn crisp_unregister_hotkeys(group: *mut std::ffi::c_void);
}

impl Drop for HotkeyHandle {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        // SAFETY: The non-Send handle owns this retained group on the main thread.
        unsafe {
            crisp_unregister_hotkeys(self.group.as_ptr())
        }
    }
}

/// Register the entire set or roll it back. macOS requires registration on
/// the main thread and an active application event loop for delivery.
pub fn register_hotkeys(
    specs: &[HotkeySpec],
    notify: impl Fn(HotkeyEvent) + Send + Sync + 'static,
) -> io::Result<HotkeyHandle> {
    #[cfg(target_os = "macos")]
    {
        let keys = encode(specs, carbon)?;
        let block = block2::RcBlock::new(move |id| {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                notify(HotkeyEvent { id })
            }));
        });
        let mut status = 0;
        // SAFETY: Carbon reads the C records synchronously and the group copies
        // the owned callback. The adapter checks thread affinity before setup.
        let raw = unsafe { crisp_register_hotkeys(keys.as_ptr(), keys.len(), &block, &mut status) };
        let group = std::ptr::NonNull::new(raw).ok_or_else(|| {
            io::Error::other(format!(
                "Carbon hotkey registration failed (OSStatus {status})"
            ))
        })?;
        Ok(HotkeyHandle { group })
    }
    #[cfg(windows)]
    {
        Ok(HotkeyHandle {
            _thread: crate::windows::events::hotkeys(encode(specs, win32)?, notify)?,
        })
    }
    #[cfg(target_os = "linux")]
    {
        Ok(HotkeyHandle {
            _thread: crate::linux::hotkey::register(specs, notify)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use HotkeyKey::*;

    #[test]
    fn native_keycodes_and_modifiers() {
        let spec = HotkeyAction::CaptureRegion.spec(
            Modifiers {
                cmd_or_ctrl: true,
                shift: true,
                ..Default::default()
            },
            Letter('s'),
        );
        let mac = carbon(spec).unwrap();
        let win = win32(spec).unwrap();
        assert_eq!((mac.id, mac.modifiers, mac.key), (1, 0x300, 1));
        assert_eq!((win.id, win.modifiers, win.key), (1, 6, 0x53));
        let modifiers = Modifiers {
            alt: true,
            super_key: true,
            ..Default::default()
        };
        for (key, mac, win) in [
            (Letter('V'), 9, 86),
            (Digit(5), 23, 53),
            (Function(12), 111, 123),
            (Function(20), 90, 131),
            (Space, 49, 32),
        ] {
            let spec = HotkeyAction::ClipboardHistory.spec(modifiers, key);
            let a = carbon(spec).unwrap();
            let b = win32(spec).unwrap();
            assert_eq!((a.modifiers, a.key), (0x900, mac));
            assert_eq!((b.modifiers, b.key), (9, win));
        }
    }

    #[test]
    fn x11_keysyms_and_modifiers_cover_the_supported_chords() {
        let modifiers = Modifiers {
            cmd_or_ctrl: true,
            alt: true,
            shift: true,
            super_key: true,
        };
        let check = |key, symbol| {
            let spec = HotkeyAction::ClipboardHistory.spec(modifiers, key);
            let encoded = x11_encode(spec).unwrap();
            assert_eq!(
                (encoded.id, encoded.modifiers, encoded.key),
                (3, 0x4d, symbol)
            );
        };
        for c in 'A'..='Z' {
            check(Letter(c), c.to_ascii_lowercase() as u32);
        }
        for n in 0..=9 {
            check(Digit(n), u32::from(b'0' + n));
        }
        for n in 1..=20 {
            check(Function(n), 0xffbd + u32::from(n));
        }
        for (key, symbol) in [
            (Space, 32),
            (Tab, 0xff09),
            (Enter, 0xff0d),
            (Escape, 0xff1b),
        ] {
            check(key, symbol);
        }
    }

    #[test]
    fn x11_layout_prefers_primary_levels_and_never_grabs_any_key() {
        let table = [0, 0x61, 0x26, 0x31, 0x61, 0x41, 0x42, 0];
        assert_eq!(x11_keycode(8, 2, &table, 0x61), Some(10));
        assert_eq!(x11_keycode(8, 2, &table, 0x31), Some(9));
        assert_eq!(x11_keycode(8, 2, &table, 0x62), Some(11));
        assert_eq!(x11_keycode(8, 2, &table, 0xffd1), None);
        assert_eq!(x11_keycode(8, 2, &table, 0), None);
        for (first, width) in [(0, 2), (8, 0), (8, 3), (255, 2)] {
            assert_eq!(x11_keycode(first, width, &table, 0x61), None);
        }
    }

    #[test]
    fn reject_invalid_and_ambiguous_registrations() {
        let spec = HotkeyAction::CaptureRegion.spec(Modifiers::default(), Letter('X'));
        for convert in [carbon, win32, x11_encode] {
            for key in [Letter('图'), Digit(10), Function(0), Function(21)] {
                assert!(encode(&[HotkeySpec { key, ..spec }], convert).is_err());
            }
            assert!(encode(&[], convert).is_err());
            assert!(encode(&[spec, HotkeySpec { key: Space, ..spec }], convert).is_err());
            assert!(
                encode(
                    &[
                        spec,
                        HotkeySpec {
                            id: 2,
                            key: Letter('x'),
                            ..spec
                        }
                    ],
                    convert
                )
                .is_err()
            );
        }
    }
}
