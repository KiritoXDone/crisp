//! Keep the requested bindings even when another application owns a chord.
//! Registration is retried on every update and on the next agent startup.
use super::{Agent, Event, Sender};
use crisp_ipc::{
    CaptureMode, HotkeyActionDto as Action, HotkeyBindingDto as Binding, HotkeysStateDto as State,
    MAX_SHORTCUT_ALIASES, Message, SHORTCUT_SEPARATOR,
};
use crisp_platform::{
    HotkeyAction as Native, HotkeyHandle, HotkeyKey, HotkeySpec, Modifiers, format_hotkey,
    parse_hotkey, register_hotkeys,
};
use std::{
    io::{self, Read, Write},
    path::Path,
};

const ACTIONS: [(Action, Native); 11] = [
    (Action::CaptureRegion, Native::CaptureRegion),
    (Action::CaptureFullDisplay, Native::CaptureFullDisplay),
    (Action::ClipboardHistory, Native::ClipboardHistory),
    (Action::ScrollCapture, Native::ScrollCapture),
    (Action::RecordRegion, Native::RecordRegion),
    (Action::QuickTranslate, Native::QuickTranslate),
    (Action::RecallLast, Native::RecallLast),
    (Action::Shelf, Native::Shelf),
    (Action::Collage, Native::Collage),
    (Action::Draw, Native::Draw),
    (Action::Settings, Native::Settings),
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
        .map(|&(action, _)| Binding {
            action,
            shortcut: action
                .default_letter()
                .map(|c| format_hotkey(mods, HotkeyKey::Letter(c))),
        })
        .collect()
}

// The primary keeps its stable tray ID. Each additional accelerator has
// its own OS registration, all resolving to the same command.
fn action_for(id: u32) -> Option<Action> {
    let index = id.checked_sub(1)? as usize;
    (index < ACTIONS.len() * MAX_SHORTCUT_ALIASES).then(|| ACTIONS[index % ACTIONS.len()].0)
}

fn canonical_keys(spec: &str) -> Option<String> {
    let mut keys = Vec::new();
    for token in spec.split(SHORTCUT_SEPARATOR) {
        let (m, k) = parse_hotkey(token)?;
        if keys.len() >= MAX_SHORTCUT_ALIASES
            || !(m.has_accelerator() || matches!(k, HotkeyKey::Function(_)))
        {
            return None;
        }
        let canonical = format_hotkey(m, k);
        if keys.contains(&canonical) {
            return None;
        }
        keys.push(canonical);
    }
    Some(keys.join(SHORTCUT_SEPARATOR))
}

fn overlaps(a: &Binding, b: &Binding) -> bool {
    match (&a.shortcut, &b.shortcut) {
        (Some(a), Some(b)) => a
            .split(SHORTCUT_SEPARATOR)
            .any(|key| b.split(SHORTCUT_SEPARATOR).any(|k| k == key)),
        _ => false,
    }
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
            Some(spec) => match canonical_keys(spec) {
                Some(keys) => Some(keys),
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
            if let Some(j) = bindings[..i].iter().position(|o| overlaps(o, b)) {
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

pub(super) fn command(action: Action) -> Message {
    match action {
        Action::CaptureRegion => Message::CaptureWithMode(CaptureMode::Region),
        Action::CaptureFullDisplay => Message::CaptureWithMode(CaptureMode::FullMonitor),
        Action::ClipboardHistory => Message::HistoryOpen,
        Action::ScrollCapture => Message::CaptureSelectScroll,
        Action::RecordRegion => Message::CaptureSelectRecord,
        Action::QuickTranslate => Message::QuickTranslateCapture,
        Action::RecallLast => Message::CaptureRecall { offset: 0 },
        Action::Shelf => Message::ShelfOpen,
        Action::Collage => Message::CollageOpen(vec![]),
        Action::Draw => Message::FullScreenDrawOpen,
        Action::Settings => Message::SettingsOpen,
    }
}

fn register(specs: &[HotkeySpec], events: &Sender) -> io::Result<HotkeyHandle> {
    let events = events.clone();
    register_hotkeys(specs, move |key| {
        let Some(action) = action_for(key.id) else {
            return;
        };
        let message = command(action);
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
    let failure = |spec: HotkeySpec, e: &io::Error| {
        let action = action_for(spec.id).expect("validated action id");
        let key = format_hotkey(spec.modifiers, spec.key);
        format!("{action:?} ({key}): {e}")
    };
    let mut errors = Vec::new();
    let mut good = Vec::new();
    for spec in specs {
        match register(&[spec], &events) {
            Ok(_) => good.push(spec),
            Err(e) => errors.push(failure(spec, &e)),
        }
    }
    if !good.is_empty() {
        match register(&good, &events) {
            Ok(keys) => *handle = Some(keys),
            Err(e) => {
                for spec in good {
                    errors.push(failure(spec, &e));
                }
            }
        }
    }
    errors
}

#[derive(Default)]
pub(super) struct Hotkeys {
    state: Option<State>,
    unavailable: Vec<String>,
    enabled: bool,
    suspended: bool,
    recorder: bool,
    #[cfg(not(target_os = "macos"))]
    handle: Option<HotkeyHandle>,
}

impl Agent {
    pub(super) fn shortcut_recorder(&mut self, active: bool) {
        if self.hotkeys.recorder == active {
            return;
        }
        self.hotkeys.recorder = active;
        if self.hotkeys.enabled && !self.hotkeys.suspended {
            // Re-read the saved set on exit. Saving or clearing the editor
            // may have changed it while the OS registrations were on hold.
            self.hotkeys.state = None;
            let _ = self.hotkey_request(&Message::HotkeysRequest);
        }
    }

    pub(super) fn update_shortcuts(&mut self, suspended: bool, capture_disabled: bool) {
        if self.hotkeys.suspended != suspended || self.capture_disabled != capture_disabled {
            if self.capture_disabled != capture_disabled {
                self.capture_disabled = capture_disabled;
                self.changed();
            }
            self.hotkeys.suspended = suspended;
            if self.hotkeys.enabled {
                self.hotkeys.state = None;
                let _ = self.hotkey_request(&Message::HotkeysRequest);
            }
        }
    }

    pub(super) fn enable_hotkeys(&mut self, suspended: bool) {
        self.hotkeys.suspended = suspended;
        self.hotkeys.enabled = true;
        let _ = self.hotkey_request(&Message::HotkeysRequest);
    }

    fn active_shortcuts(&self, state: &State) -> Vec<HotkeySpec> {
        if self.hotkeys.suspended || self.hotkeys.recorder {
            return Vec::new();
        }
        state
            .bindings
            .iter()
            .zip(ACTIONS)
            .filter(|(binding, _)| !(self.capture_disabled && binding.action.requires_capture()))
            .flat_map(|(binding, (_, action))| {
                binding
                    .shortcut
                    .as_deref()
                    .into_iter()
                    .flat_map(|keys| keys.split(SHORTCUT_SEPARATOR))
                    .enumerate()
                    .filter_map(move |(index, chord)| {
                        let (mods, key) = parse_hotkey(chord)?;
                        let mut spec = action.spec(mods, key);
                        spec.id += (index * ACTIONS.len()) as u32;
                        Some(spec)
                    })
            })
            .collect()
    }

    fn register_bindings(&mut self, state: &State) -> Vec<String> {
        if self.hotkeys.enabled {
            let specs = self.active_shortcuts(state);
            if let Some(tray) = self.tray {
                let primary: Vec<_> = specs
                    .iter()
                    .copied()
                    .filter(|s| s.id <= ACTIONS.len() as u32)
                    .collect();
                tray.update_hotkeys(&primary);
            }
            let events = self.events.clone();
            #[cfg(target_os = "macos")]
            let errors =
                crisp_platform::on_hotkey_thread(move |handle| replace(handle, specs, events))
                    .unwrap_or_else(|e| vec![e.to_string()]);
            #[cfg(not(target_os = "macos"))]
            let errors = replace(&mut self.hotkeys.handle, specs, events);
            return errors;
        }
        Vec::new()
    }

    fn install(&mut self, mut state: State) {
        self.hotkeys.unavailable = self.register_bindings(&state);
        state.errors.extend_from_slice(&self.hotkeys.unavailable);
        state.errors.truncate(crisp_ipc::MAX_HOTKEYS);
        self.hotkeys.state = Some(state);
    }

    // Stage the proposed keymap before touching the OS. If an accelerator
    // was taken by another application, keep both the original registration
    // and the file. Existing unavailable shortcuts do not block other edits.
    fn save_bindings(
        &mut self,
        changes: &[Binding],
        mut register: impl FnMut(&mut Self, &State) -> Vec<String>,
    ) -> io::Result<()> {
        let old = self.hotkeys.state.as_ref().unwrap().clone();
        let mut next = validate(&old.bindings, changes);
        super::private_dir(&self.data)?;
        let mut file = tempfile::NamedTempFile::new_in(&self.data)?;
        serde_json::to_writer_pretty(&mut file, &next.bindings)?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        let errors = register(self, &next);
        // Only failures of the installed set are exempt. In particular the
        // error reported on the last rejected attempt is not an exemption.
        if errors.iter().any(|e| !self.hotkeys.unavailable.contains(e)) {
            let mut restored = old;
            self.hotkeys.unavailable = register(self, &restored);
            restored.errors = errors;
            restored.errors.extend_from_slice(&self.hotkeys.unavailable);
            restored.errors.truncate(crisp_ipc::MAX_HOTKEYS);
            self.hotkeys.state = Some(restored);
            return Ok(());
        }
        if let Err(error) = file.persist(self.data.join(FILE)) {
            self.hotkeys.unavailable = register(self, &old);
            return Err(error.error);
        }
        self.hotkeys.unavailable = errors;
        next.errors.extend_from_slice(&self.hotkeys.unavailable);
        next.errors.truncate(crisp_ipc::MAX_HOTKEYS);
        self.hotkeys.state = Some(next);
        Ok(())
    }

    pub(super) fn hotkey_request(&mut self, message: &Message) -> io::Result<Message> {
        if self.hotkeys.state.is_none() {
            self.install(load(&self.data).unwrap_or_else(|e| State {
                bindings: defaults(),
                errors: vec![format!("{FILE}: {e}")],
            }));
        }
        if let Message::HotkeysUpdate(changes) = message {
            self.save_bindings(changes, Self::register_bindings)?;
        }
        Ok(Message::HotkeysState(
            self.hotkeys.state.as_ref().unwrap().clone(),
        ))
    }
}

#[test]
fn screenshot_toggle_blocks_requests_and_restores_custom_bindings() -> io::Result<()> {
    let root = super::history::private_tempdir()?;
    let (events, _receiver) = std::sync::mpsc::sync_channel(2);
    let mut agent = Agent::new(Default::default(), events, root.path().to_path_buf());
    let Message::HotkeysState(state) = agent.hotkey_request(&Message::HotkeysUpdate(vec![
        Binding {
            action: Action::CaptureRegion,
            shortcut: Some("Alt+F8".into()),
        },
        Binding {
            action: Action::QuickTranslate,
            shortcut: Some("Alt+F9".into()),
        },
        Binding {
            action: Action::RecallLast,
            shortcut: Some("Alt+F10".into()),
        },
    ]))?
    else {
        unreachable!()
    };
    let original = agent.active_shortcuts(&state);
    let mut prefs = crisp_ipc::UiPreferencesDto::default();
    prefs.controls.disable_capture = true;
    agent.save_preferences(&prefs)?;
    assert_eq!(
        agent.preferences()?,
        Message::UiPreferencesState(prefs.clone())
    );
    assert_eq!(
        agent
            .active_shortcuts(&state)
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        [3, 5, 6, 7]
    );
    for request in [
        Message::CaptureWithMode(CaptureMode::Region),
        Message::CaptureWithMode(CaptureMode::FullMonitor),
        Message::CaptureSelectScroll,
    ] {
        assert_eq!(
            agent.desktop_request(&request),
            Message::Error(crisp_ipc::ErrorCode::Unsupported)
        );
    }
    prefs.controls.disable_capture = false;
    agent.save_preferences(&prefs)?;
    assert_eq!(agent.active_shortcuts(&load(root.path())?), original);
    Ok(())
}

#[test]
fn rejected_registration_keeps_previous_bindings_on_disk_and_in_the_tray() -> io::Result<()> {
    let root = super::history::private_tempdir()?;
    let (events, _rx) = std::sync::mpsc::sync_channel(2);
    let mut agent = Agent::new(Default::default(), events, root.path().to_owned());
    let bind = |s: &str| Binding {
        action: Action::CaptureRegion,
        shortcut: Some(s.into()),
    };
    agent.hotkey_request(&Message::HotkeysUpdate(vec![bind("Alt+F8")]))?;
    let old = load(root.path())?;
    let mut attempts = Vec::new();
    for _ in 0..2 {
        agent.save_bindings(&[bind("Alt+F9")], |_, candidate| {
            attempts.push(candidate.bindings[0].clone());
            if candidate.bindings[0] == bind("Alt+F9") {
                vec!["unavailable".into()]
            } else {
                vec![]
            }
        })?;
    }
    assert_eq!(
        attempts,
        [
            bind("Alt+F9"),
            bind("Alt+F8"),
            bind("Alt+F9"),
            bind("Alt+F8")
        ]
    );
    let state = agent.hotkeys.state.as_ref().unwrap();
    assert_eq!(state.bindings, old.bindings);
    assert_eq!(state.errors, ["unavailable"]);
    assert_eq!(load(root.path())?, old);
    Ok(())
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

#[test]
fn aliases_survive_reload_and_give_the_recorder_temporary_exclusive_input() -> io::Result<()> {
    let root = super::history::private_tempdir()?;
    let (events, _rx) = std::sync::mpsc::sync_channel(2);
    let mut agent = Agent::new(Default::default(), events, root.path().to_owned());
    let action = Action::CaptureRegion;
    let bind = |s: &str| Binding {
        action,
        shortcut: Some(s.into()),
    };
    let Message::HotkeysState(saved) =
        agent.hotkey_request(&Message::HotkeysUpdate(vec![bind(
            "Alt+A || F7 || Option+F8",
        )]))?
    else {
        unreachable!()
    };
    let loaded = load(root.path())?;
    assert_eq!(saved, loaded);
    assert_eq!(
        loaded.bindings[0].shortcut.as_deref(),
        Some("Alt+A || F7 || Alt+F8")
    );
    let specs = agent.active_shortcuts(&loaded);
    for (index, spec) in specs.iter().take(3).enumerate() {
        assert_eq!(spec.id as usize, 1 + index * ACTIONS.len());
        assert_eq!(action_for(spec.id), Some(action));
    }
    assert_eq!(specs.len(), 7);
    assert_eq!(action_for(0), None);
    assert_eq!(action_for(u32::MAX), None);
    let conflict = validate(
        &saved.bindings,
        &[Binding {
            action: Action::ClipboardHistory,
            shortcut: Some("F5 || F7".into()),
        }],
    );
    assert_eq!(conflict.bindings, saved.bindings);
    assert_eq!(conflict.errors.len(), 1);
    for invalid in [
        "F7 || F7",
        "Alt+R || Option+R",
        "F2 || A",
        "F3 || F4 || F5 || F6 || F7",
    ] {
        let state = validate(&saved.bindings, &[bind(invalid)]);
        assert_eq!(state.bindings, saved.bindings);
        assert_eq!(state.errors.len(), 1);
    }
    agent.shortcut_recorder(true);
    assert!(agent.active_shortcuts(&saved).is_empty());
    agent.stop_desktop(None);
    assert_eq!(agent.active_shortcuts(&saved), specs);
    agent.update_shortcuts(true, false);
    agent.shortcut_recorder(true);
    agent.stop_desktop(None);
    assert!(agent.active_shortcuts(&saved).is_empty());
    Ok(())
}
