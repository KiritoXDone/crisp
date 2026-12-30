//! Appearance is independent of the history database. Only an explicit
//! preference request or a new interactive host needs to read the file.
use super::Agent;
use crisp_ipc::{Message, UiPreferencesDto};
use std::{
    fs,
    io::{self, Read, Write},
};

const FILE: &str = "ui_prefs.json";

impl Agent {
    pub(super) fn preferences(&self) -> io::Result<Message> {
        let path = self.data.join(FILE);
        let prefs = match path.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => UiPreferencesDto::default(),
            Err(e) => return Err(e),
            Ok(meta) if meta.is_file() && meta.len() <= 64 * 1024 => {
                let mut bytes = Vec::new();
                fs::File::open(path)?
                    .take(64 * 1024 + 1)
                    .read_to_end(&mut bytes)?;
                let prefs: UiPreferencesDto = serde_json::from_slice(&bytes)?;
                prefs.validate()?;
                prefs
            }
            Ok(_) => return Err(io::Error::other("invalid ui_prefs.json")),
        };
        Ok(Message::UiPreferencesState(prefs))
    }

    pub(super) fn save_preferences(&mut self, prefs: &UiPreferencesDto) -> io::Result<Message> {
        prefs.validate()?;
        let finish_setup = prefs.controls.setup_complete
            && (self.setup_pending
                || !matches!(self.preferences(), Ok(Message::UiPreferencesState(previous)) if previous.controls.setup_complete));
        super::private_dir(&self.data)?;
        let mut file = tempfile::NamedTempFile::new_in(&self.data)?;
        serde_json::to_writer_pretty(&mut file, prefs)?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        file.persist(self.data.join(FILE)).map_err(|e| e.error)?;
        if finish_setup {
            self.history_request(&Message::HistoryAction(
                crisp_ipc::HistoryActionDto::SetPaused(prefs.controls.pause_on_start),
            ))?;
            self.setup_pending = false;
        }
        self.update_shortcuts(
            self.setup_pending || prefs.controls.disable_global_shortcuts,
            prefs.controls.disable_capture,
        );
        Ok(Message::UiPreferencesState(prefs.clone()))
    }
}
