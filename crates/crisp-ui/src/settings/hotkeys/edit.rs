//! Winc v0.4.0, winc-app/src/app/settings/shortcuts.rs, adapted for
//! native global accelerators and CPUI window scopes.
use super::*;

enum Problem {
    Invalid,
    Limit,
    Prefix,
    Conflict(&'static str),
    Transfer(Vec<&'static str>),
}

impl KeyEdit {
    fn problem(&self, rows: &[Row]) -> Option<Problem> {
        if self.invalid {
            return Some(Problem::Invalid);
        }
        let key = self.recorded?;
        if self.keys.contains(&key) {
            return None;
        }
        if self.keys.len() >= MAX_SHORTCUT_ALIASES {
            return Some(Problem::Limit);
        }
        if self.keys.iter().any(|other| other.conflicts(key)) {
            return Some(Problem::Prefix);
        }
        let mut owners = Vec::new();
        for row in rows {
            if row.target == self.target || !row.keys.iter().any(|other| other.conflicts(key)) {
                continue;
            }
            match (self.target, row.target) {
                (Target::Local(scope, _), Target::Local(other, _)) if scope != other => continue,
                (Target::Global(_), Target::Global(_)) | (Target::Local(..), Target::Local(..)) => {
                    owners.push(row.label)
                }
                // The OS registrations and window preferences have separate
                // transactions. Never silently clobber the other namespace.
                _ => return Some(Problem::Conflict(row.label)),
            }
        }
        (!owners.is_empty()).then_some(Problem::Transfer(owners))
    }

    pub(super) fn hint(&self, rows: &[Row], l: Locale) -> (String, bool) {
        let msg = match self.problem(rows) {
            Some(Problem::Invalid) => t(
                l,
                "此处请用修饰键组合或 F1–F20",
                "Use a modifier with a key, or F1–F20 here",
            )
            .to_owned(),
            Some(Problem::Limit) => t(
                l,
                "请先移除一个已有快捷键",
                "Remove one shortcut before adding another",
            )
            .to_owned(),
            Some(Problem::Prefix) => t(
                l,
                "请先移除与新键首段冲突的快捷键",
                "Remove the shortcut that conflicts with this prefix",
            )
            .to_owned(),
            Some(Problem::Conflict(owner)) => format!(
                "{}「{owner}」",
                t(l, "此快捷键已用于", "Already assigned to ")
            ),
            Some(Problem::Transfer(owners)) => {
                let key = self.recorded.unwrap();
                if l == Locale::ZhCn {
                    let owner = owners.join("」、「");
                    format!("保存后 {key} 将从「{owner}」改给此命令")
                } else {
                    let owner = owners.join("”, “");
                    format!("Saving moves {key} from “{owner}” to this command")
                }
            }
            None => {
                return (
                    t(
                        l,
                        "新的快捷键会加在已有的键之后",
                        "New shortcuts are added after the existing ones",
                    )
                    .to_owned(),
                    false,
                );
            }
        };
        (msg, true)
    }

    fn stroke(&mut self, key: Shortcut) {
        let next = match self.target {
            // The system only registers discrete accelerators. Do not
            // install a keyboard monitor to emulate a global sequence.
            Target::Global(_) => canonical(key).map(|_| Chord(key, None)),
            Target::Local(scope, _) => {
                let chord = Chord::next(self.recorded, key);
                let typing = chord.1.is_none()
                    && matches!(scope, "history" | "record" | "pin")
                    && !key.mods.cmd
                    && !key.mods.ctrl
                    && !key.mods.alt
                    && !matches!(key.key, KeyCode::Named(k) if (Key::F1..=Key::F20).contains(&k));
                (!typing
                    && !matches!(key.key, KeyCode::Named(Key::Escape | Key::Tab))
                    && chord.encode().is_some_and(|s| s.len() <= 48))
                .then_some(chord)
            }
        };
        self.invalid = next.is_none();
        self.recorded = next;
    }
}

impl Shortcuts {
    pub(super) fn capture(&mut self, ui: &mut Ui<'_>) -> Option<Part> {
        let edit = self.edit.as_mut()?;
        if !ui.window_focused() {
            return Some(Part::Cancel);
        }
        if !ui.input().preedit.is_empty() {
            return None;
        }
        if ui.input().shortcuts.is_empty() {
            if ui.take_key(Key::Escape) {
                return Some(Part::Cancel);
            }
            if ui.take_key(Key::Enter) {
                return Some(Part::Save);
            }
            return None;
        }
        for ix in 0..ui.input().shortcuts.len() {
            let key = ui.input().shortcuts[ix];
            if let KeyCode::Named(code) = key.key {
                ui.take_key(code);
            }
            if key == Shortcut::new(Key::Escape) {
                return Some(Part::Cancel);
            }
            if key == Shortcut::new(Key::Enter) {
                return Some(Part::Save);
            }
            edit.stroke(key);
        }
        None
    }

    pub(super) fn handle(
        &mut self,
        ui: &mut Ui<'_>,
        part: Part,
        rows: &[Row],
        prefs: &mut UiPreferencesDto,
        message: &mut Option<Message>,
    ) {
        match part {
            Part::Edit(target) | Part::Reset(target) => {
                let Some(row) = rows.iter().find(|row| row.target == target) else {
                    return;
                };
                let reset = matches!(part, Part::Reset(_));
                self.edit = Some(KeyEdit {
                    target,
                    keys: if reset { Vec::new() } else { row.keys.clone() },
                    recorded: if reset {
                        row.default.map(|key| Chord(key, None))
                    } else {
                        None
                    },
                    invalid: false,
                });
                self.reveal = true;
                self.recording = false;
                self.focus_query = false;
                ui.clear_focus();
                if reset && self.edit.as_ref().unwrap().problem(rows).is_none() {
                    self.save(rows, prefs, message, true);
                }
            }
            Part::Remove(i) => {
                if let Some(edit) = &mut self.edit
                    && i < edit.keys.len()
                {
                    edit.keys.remove(i);
                    edit.invalid = false;
                }
                ui.clear_focus();
            }
            Part::Cancel => self.cancel(),
            Part::Save => self.save(rows, prefs, message, false),
        }
    }

    fn save(
        &mut self,
        rows: &[Row],
        prefs: &mut UiPreferencesDto,
        message: &mut Option<Message>,
        reset: bool,
    ) {
        let Some(edit) = &self.edit else { return };
        if !matches!(edit.problem(rows), None | Some(Problem::Transfer(_))) {
            return;
        }
        let target = edit.target;
        let mut keys = edit.keys.clone();
        let added = edit.recorded.filter(|key| !keys.contains(key));
        keys.extend(added);
        self.cancel();
        let Some(row) = rows.iter().find(|r| r.target == target) else {
            return;
        };
        if !reset && keys == row.keys {
            return;
        }
        match target {
            Target::Global(action) => {
                let Some(state) = &mut self.state else { return };
                for b in &mut state.bindings {
                    if b.action == action {
                        b.shortcut = (!keys.is_empty()).then(|| {
                            keys.iter()
                                .filter_map(|chord| canonical(chord.0))
                                .collect::<Vec<_>>()
                                .join(SHORTCUT_SEPARATOR)
                        });
                    } else if let (Some(new), Some(text)) = (added, b.shortcut.as_deref()) {
                        let keep = text
                            .split(SHORTCUT_SEPARATOR)
                            .filter(|s| commands::global_key(s) != Some(new.0))
                            .collect::<Vec<_>>()
                            .join(SHORTCUT_SEPARATOR);
                        b.shortcut = (!keep.is_empty()).then_some(keep);
                    }
                }
                *message = Some(Message::HotkeysUpdate(state.bindings.clone()));
            }
            Target::Local(scope, id) => {
                // Move just the conflicting chord in the same save. Leave
                // other aliases in place, even when their rows were filtered.
                if let Some(new) = added {
                    for other in rows {
                        if let Target::Local(window, cmd) = other.target
                            && window == scope
                            && cmd != id
                            && other.keys.iter().any(|k| k.conflicts(new))
                        {
                            let retained: Vec<_> = other
                                .keys
                                .iter()
                                .copied()
                                .filter(|k| !k.conflicts(new))
                                .collect();
                            set_local(prefs, scope, cmd, &retained, other.default);
                        }
                    }
                }
                set_local(prefs, scope, id, &keys, row.default);
                *message = Some(Message::UpdateUiPreferences(prefs.clone()));
            }
        }
    }
}

fn set_local(
    prefs: &mut UiPreferencesDto,
    scope: &str,
    id: &str,
    keys: &[Chord],
    default: Option<Shortcut>,
) {
    let name = format!("{scope}.{id}");
    let overrides = &mut prefs.controls.shortcuts;
    overrides.retain(|(key, _)| key != &name);
    if !keys.iter().copied().eq(default.map(|k| Chord(k, None))) {
        let value = (!keys.is_empty()).then(|| {
            keys.iter()
                .map(|key| key.encode().expect("validated key"))
                .collect::<Vec<_>>()
                .join(SHORTCUT_SEPARATOR)
        });
        overrides.push((name, value));
    }
}
