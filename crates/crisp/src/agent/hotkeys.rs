//! Keep the requested bindings even when another application owns a chord.
//! Registration is retried on every update and on the next agent startup.
use super::{Agent, Event, Sender};
use crisp_ipc::{
    CaptureMode, HotkeyActionDto as Action, HotkeyBindingDto as Binding, HotkeysStateDto as State,
    Message,
};
use crisp_platform::{
    HotkeyAction as Native, HotkeyHandle, HotkeyKey, HotkeySpec, Modifiers, format_hotkey,
    parse_hotkey, register_hotkeys,
};
use std::{
    io::{self, Read, Write},
    path::Path,
};

const ACTIONS: [(Action, Native, Option<char>); 6] = [
    (Action::CaptureRegion, Native::CaptureRegion, Some('A')),
    (
        Action::CaptureFullDisplay,
        Native::CaptureFullDisplay,
        Some('S'),
    ),
    (
        Action::ClipboardHistory,
        Native::ClipboardHistory,
        Some('V'),
    ),
    (Action::ScrollCapture, Native::ScrollCapture, Some('L')),
    (Action::RecordRegion, Native::RecordRegion, Some('R')),
    (Action::QuickTranslate, Native::QuickTranslate, None),
];
const FILE: &str = "hotkeys.json";

fn defaults() -> Vec<Binding> {
    let mods = Modifiers {
        cmd_or_ctrl: true,
        alt: true,
        ..Default::default()
    };
    ACTIONS
        .iter()
        .map(|&(action, _, key)| Binding {
            action,
            shortcut: key.map(|c| format_hotkey(mods, HotkeyKey::Letter(c))),
        })
        .collect()
}

fn validate(old: &[Binding], changes: &[Binding]) -> State {
    let mut bindings = old.to_vec();
    let mut errors = Vec::new();
    if changes.is_empty() {
        bindings = defaults();
    }
    for (index, change) in changes.iter().enumerate() {
        let action = change.action;
        if changes[..index].iter().any(|b| b.action == action) {
            errors.push(format!("{action:?}: duplicate action"));
            continue;
        }
        let slot = bindings.iter_mut().find(|b| b.action == action).unwrap();
        slot.shortcut = match &change.shortcut {
            None => None,
            Some(spec) => match parse_hotkey(spec) {
                Some((m, k))
                    if m.cmd_or_ctrl
                        || m.alt
                        || m.super_key
                        || matches!(k, HotkeyKey::Function(_)) =>
                {
                    Some(format_hotkey(m, k))
                }
                _ => {
                    errors.push(format!("{action:?}: invalid global shortcut"));
                    continue;
                }
            },
        };
    }
    // Resolve the final set so swaps work. Existing owners win. Restoring
    // one rejected binding can introduce a second conflict, so recheck.
    for _ in 0..bindings.len() {
        let mut conflict = None;
        for (i, b) in bindings.iter().enumerate() {
            if b.shortcut.is_some()
                && let Some(j) = bindings[..i].iter().position(|o| o.shortcut == b.shortcut)
            {
                conflict = Some(if *b == old[i] { j } else { i });
                break;
            }
        }
        let Some(i) = conflict else { break };
        errors.push(format!("{:?}: duplicate shortcut", bindings[i].action));
        bindings[i] = old[i].clone();
    }
    State { bindings, errors }
}

fn load(dir: &Path) -> io::Result<State> {
    let file = match crisp_ipc::local_file::open_input(&dir.join(FILE)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(State {
                bindings: defaults(),
                errors: vec![],
            });
        }
        other => other?,
    };
    if file.metadata()?.len() > 8192 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(8193).read_to_end(&mut bytes)?;
    let bindings: Vec<Binding> = serde_json::from_slice(&bytes)?;
    if bindings.len() > crisp_ipc::MAX_HOTKEYS {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(validate(&defaults(), &bindings))
}

fn register(specs: &[HotkeySpec], events: &Sender) -> io::Result<HotkeyHandle> {
    let events = events.clone();
    register_hotkeys(specs, move |key| {
        let message = match key.id {
            1 => Message::CaptureWithMode(CaptureMode::Region),
            2 => Message::CaptureWithMode(CaptureMode::FullMonitor),
            3 => Message::HistoryOpen,
            4 => Message::CaptureSelectScroll,
            5 => Message::CaptureSelectRecord,
            6 => Message::QuickTranslateCapture,
            _ => return,
        };
        let _ = events.try_send(Event::Tray(message));
    })
}

fn replace(
    handle: &mut Option<HotkeyHandle>,
    specs: Vec<HotkeySpec>,
    events: Sender,
) -> Vec<String> {
    *handle = None;
    if specs.is_empty() {
        return Vec::new();
    }
    if let Ok(keys) = register(&specs, &events) {
        *handle = Some(keys);
        return Vec::new();
    }
    // Native registration is transactional. Probe individually only on
    // failure, then install the survivors as one listener group.
    let mut errors = Vec::new();
    let mut good = Vec::new();
    for spec in specs {
        match register(&[spec], &events) {
            Ok(_) => good.push(spec),
            Err(e) => errors.push(format!("{:?}: {e}", ACTIONS[spec.id as usize - 1].0)),
        }
    }
    if !good.is_empty() {
        match register(&good, &events) {
            Ok(keys) => *handle = Some(keys),
            Err(e) => {
                for spec in good {
                    errors.push(format!("{:?}: {e}", ACTIONS[spec.id as usize - 1].0));
                }
            }
        }
    }
    errors
}

#[derive(Default)]
pub(super) struct Hotkeys {
    state: Option<State>,
    enabled: bool,
    #[cfg(not(target_os = "macos"))]
    handle: Option<HotkeyHandle>,
}

impl Agent {
    pub(super) fn enable_hotkeys(&mut self) {
        self.hotkeys.enabled = true;
        let _ = self.hotkey_request(&Message::HotkeysRequest);
    }

    fn install(&mut self, mut state: State) {
        if self.hotkeys.enabled {
            let specs: Vec<_> = state
                .bindings
                .iter()
                .zip(ACTIONS)
                .filter_map(|(binding, (_, action, _))| {
                    let (mods, key) = parse_hotkey(binding.shortcut.as_deref()?)?;
                    Some(action.spec(mods, key))
                })
                .collect();
            if let Some(tray) = self.tray {
                tray.update_hotkeys(&specs);
            }
            let events = self.events.clone();
            #[cfg(target_os = "macos")]
            let errors =
                crisp_platform::on_hotkey_thread(move |handle| replace(handle, specs, events))
                    .unwrap_or_else(|e| vec![e.to_string()]);
            #[cfg(not(target_os = "macos"))]
            let errors = replace(&mut self.hotkeys.handle, specs, events);
            state.errors.extend(errors);
        }
        state.errors.truncate(crisp_ipc::MAX_HOTKEYS);
        self.hotkeys.state = Some(state);
    }

    pub(super) fn hotkey_request(&mut self, message: &Message) -> io::Result<Message> {
        if self.hotkeys.state.is_none() {
            self.install(load(&self.data).unwrap_or_else(|e| State {
                bindings: defaults(),
                errors: vec![format!("{FILE}: {e}")],
            }));
        }
        if let Message::HotkeysUpdate(changes) = message {
            let next = validate(&self.hotkeys.state.as_ref().unwrap().bindings, changes);
            super::private_dir(&self.data)?;
            let mut file = tempfile::NamedTempFile::new_in(&self.data)?;
            serde_json::to_writer_pretty(&mut file, &next.bindings)?;
            file.write_all(b"\n")?;
            file.as_file().sync_all()?;
            file.persist(self.data.join(FILE)).map_err(|e| e.error)?;
            self.install(next);
        }
        Ok(Message::HotkeysState(
            self.hotkeys.state.as_ref().unwrap().clone(),
        ))
    }
}

#[test]
fn batch_swaps_keep_unrelated_valid_edits_when_one_chord_conflicts() {
    let old = defaults();
    let mut edits = old.clone();
    edits[0].shortcut.clone_from(&old[1].shortcut);
    edits[1].shortcut.clone_from(&old[0].shortcut);
    edits[3].shortcut = Some("Alt+F12".into());
    edits[4].shortcut = Some("Option+F12".into());
    edits[5].shortcut = Some("Shift+Alt+Space".into());
    let state = validate(&old, &edits);
    assert_eq!(state.errors.len(), 1);
    assert_eq!(state.bindings[..4], edits[..4]);
    assert_eq!(state.bindings[4], old[4]);
    assert_eq!(
        state.bindings[5].shortcut.as_deref(),
        Some("Alt+Shift+Space")
    );
}
