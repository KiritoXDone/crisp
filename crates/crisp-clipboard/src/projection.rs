use crate::{
    Bytes, ClipboardBackend, ClipboardSnapshot, ForegroundAppIdentity, IdeFocus,
    NativeRepresentation, Platform, TempPngStore,
};
use crisp_core::{Availability, ClipboardProjectionMode as Mode, Generation, SnapshotId};
use std::{
    io,
    path::{Path, PathBuf},
};

impl ForegroundAppIdentity {
    fn is_ide(&self) -> bool {
        match &self.bundle_id {
            Some(id) => matches!(
                id.to_ascii_lowercase().as_str(),
                "com.microsoft.vscode"
                    | "com.microsoft.vscodeinsiders"
                    | "com.todesktop.230313mzl4w4u92"
                    | "com.cursor.cursor"
            ),
            None => matches!(
                self.executable_stem().as_str(),
                "cursor"
                    | "code"
                    | "code - insiders"
                    | "vs code"
                    | "visual studio code"
                    | "visual studio code - insiders"
            ),
        }
    }

    pub fn projection(&self) -> Mode {
        // Bundle IDs take precedence over ambiguous names such as the desktop
        // Claude/Codex apps. Never infer terminal focus from a title or substring.
        let terminal = match &self.bundle_id {
            Some(id) => matches!(
                id.to_ascii_lowercase().as_str(),
                "com.mitchellh.ghostty"
                    | "com.googlecode.iterm2"
                    | "com.apple.terminal"
                    | "org.alacritty"
                    | "net.kovidgoyal.kitty"
                    | "com.github.wez.wezterm"
            ),
            None => matches!(
                self.executable_stem().as_str(),
                "ghostty"
                    | "iterm"
                    | "iterm2"
                    | "terminal"
                    | "windowsterminal"
                    | "windows terminal"
                    | "wt"
                    | "alacritty"
                    | "kitty"
                    | "wezterm"
                    | "wezterm-gui"
                    | "claude code"
                    | "claude-code"
                    | "codex cli"
                    | "codex-cli"
            ),
        };
        if terminal || (self.terminal_focus.is_some() && self.is_ide()) {
            Mode::Terminal
        } else {
            Mode::ImageOnly
        }
    }
}

/// Encoded images of the same sanitized screenshot. Supply TIFF on macOS,
/// CF_DIBV5 bytes on Windows and BMP on Linux. No unrelated clipboard formats
/// are carried over when removing the terminal projection.
#[derive(Clone)]
pub struct Screenshot {
    pub id: SnapshotId,
    pub png: Bytes,
    pub native_image: Bytes,
}

impl Screenshot {
    fn project(&self, platform: Platform, path: Option<&str>) -> ClipboardSnapshot {
        let (png, native) = match platform {
            Platform::MacOs => ("public.png", "public.tiff"),
            Platform::Windows => ("PNG", "CF_DIBV5"),
            Platform::X11 | Platform::Wayland => ("image/png", "image/bmp"),
        };
        let rep = |format: &str, bytes| NativeRepresentation::new(platform, 0, format, bytes);
        let mut formats = vec![
            rep(png, self.png.clone()),
            rep(native, self.native_image.clone()),
        ];
        if let Some(path) = path {
            // Publish the exclusion before the text so a partial Win32 write
            // can never leave an unmarked temporary path behind.
            if platform == Platform::Windows {
                formats.push(rep(
                    crate::privacy::EXCLUDE_MONITORING,
                    Bytes::from_static(&[0; 4]),
                ));
            }
            formats.push(NativeRepresentation::plain_text(platform, path));
            if platform == Platform::MacOs {
                // AppKit stages the entire item. Preserve PNG/TIFF/text order.
                formats.push(rep(crate::privacy::TRANSIENT, Bytes::new()));
            }
        }
        ClipboardSnapshot { native: formats }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PathStyle {
    #[default]
    Native,
    Wsl,
}

impl PathStyle {
    pub fn render(self, path: &str) -> io::Result<String> {
        if path.chars().any(char::is_control) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "control character in path",
            ));
        }
        if self == Self::Native {
            return Ok(path.to_owned());
        }
        let path = path.strip_prefix(r"\\?\").unwrap_or(path);
        let [drive, b':', b'\\' | b'/', ..] = path.as_bytes() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "WSL requires an absolute drive path",
            ));
        };
        if !drive.is_ascii_alphabetic() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid WSL drive",
            ));
        }
        Ok(format!(
            "/mnt/{}/{}",
            drive.to_ascii_lowercase() as char,
            path[3..].replace('\\', "/")
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipboardOwnershipToken {
    pub screenshot_id: SnapshotId,
    pub generation: Generation,
    pub change_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteOutcome {
    Published(ClipboardOwnershipToken),
    Unchanged,
    NotOwned,
}

struct Owned {
    screenshot: Screenshot,
    token: ClipboardOwnershipToken,
    published_text: Option<String>,
    path: Option<PathBuf>,
    revoke_pending: bool,
}

pub struct SmartPasteCoordinator<B> {
    backend: B,
    store: TempPngStore,
    availability: Availability,
    style: PathStyle,
    generation: Generation,
    owned: Option<Owned>,
    rules: Vec<crate::PasteRule>,
}

impl<B: ClipboardBackend> SmartPasteCoordinator<B> {
    pub fn new(
        backend: B,
        store: TempPngStore,
        availability: Availability,
        style: PathStyle,
    ) -> Self {
        let style = if backend.platform() == Platform::Windows {
            style
        } else {
            PathStyle::Native
        };
        Self {
            backend,
            store,
            availability,
            style,
            generation: Generation(0),
            owned: None,
            rules: Vec::new(),
        }
    }

    pub fn availability(&self) -> Availability {
        self.availability
    }

    /// Invoke on every OS sequence notification, including our own. Also retry
    /// a failed path removal when polling without another foreground change.
    pub fn ownership(&mut self) -> io::Result<Option<ClipboardOwnershipToken>> {
        if self.owned.as_ref().is_some_and(|o| o.revoke_pending) {
            self.reproject(Mode::ImageOnly)?;
            return Ok(self.owned.as_ref().map(|o| o.token));
        }
        self.verified_token()
    }

    fn verified_token(&mut self) -> io::Result<Option<ClipboardOwnershipToken>> {
        let Some(owned) = &self.owned else {
            return Ok(None);
        };
        let token = owned.token;
        if self.backend.change_count()? != token.change_count {
            self.owned = None;
            return Ok(None);
        }
        Ok(Some(token))
    }

    fn request_revocation(&mut self) {
        if let Some(owned) = &mut self.owned {
            owned.revoke_pending = owned.published_text.is_some();
        }
    }

    /// Remove any temporary path and relinquish the claim at shutdown.
    /// On contention the caller can retry without overwriting a newer copy.
    pub fn revoke_projection(&mut self) -> io::Result<PasteOutcome> {
        let outcome = self.reproject(Mode::ImageOnly)?;
        self.owned = None;
        Ok(outcome)
    }

    /// Return only the text actually published under the current ownership token.
    pub fn projected_path(&mut self) -> io::Result<Option<&str>> {
        self.ownership()?;
        Ok(self
            .owned
            .as_ref()
            .and_then(|o| o.published_text.as_deref()))
    }

    /// Apply local image projection rules on copies and foreground changes.
    /// Re-evaluate the active app after replacing rules. Explicit gestures
    /// remain independent of automatic projection.
    pub fn set_paste_rules(&mut self, rules: Vec<crate::PasteRule>) {
        self.rules = rules;
    }

    fn automatic_mode(&self, app: &ForegroundAppIdentity) -> Mode {
        if self.availability == Availability::Available {
            crate::rules::image_mode(app, &self.rules)
        } else {
            Mode::ImageOnly
        }
    }

    pub fn copy_screenshot(
        &mut self,
        screenshot: Screenshot,
        app: &ForegroundAppIdentity,
    ) -> io::Result<PasteOutcome> {
        if screenshot.png.is_empty() || screenshot.native_image.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "both image formats required",
            ));
        }
        self.request_revocation();
        let expected = self.backend.change_count()?;
        self.publish(screenshot, self.automatic_mode(app), None, expected)
    }

    /// Call for app activations AND IDE focus changes within the same app.
    pub fn on_foreground_changed(
        &mut self,
        app: &ForegroundAppIdentity,
    ) -> io::Result<PasteOutcome> {
        self.reproject(self.automatic_mode(app))
    }

    pub fn explicit_paste_image(&mut self) -> io::Result<PasteOutcome> {
        self.reproject(Mode::ImageOnly)
    }

    pub fn explicit_paste_path(&mut self) -> io::Result<PasteOutcome> {
        self.reproject(Mode::Terminal)
    }

    /// Direct extension gesture, including restricted Wayland. The adapter can
    /// leave the global clipboard image-only and send this path to the terminal.
    pub fn bridge_path(
        &mut self,
        token: ClipboardOwnershipToken,
        app: &ForegroundAppIdentity,
    ) -> io::Result<Option<String>> {
        if self.ownership()? != Some(token)
            || app.terminal_focus != Some(IdeFocus::Extension)
            || !app.is_ide()
        {
            return Ok(None);
        }
        self.owned_image_path(token)
    }

    pub fn matches_png(&self, png: &[u8]) -> bool {
        self.owned
            .as_ref()
            .is_some_and(|owned| owned.screenshot.png.as_ref() == png)
    }

    /// Materialize a private file for an explicit local CLI gesture. Never
    /// project the path onto the pasteboard or weaken the IDE focus check.
    pub fn owned_image_path(
        &mut self,
        token: ClipboardOwnershipToken,
    ) -> io::Result<Option<String>> {
        self.materialize_owned_path(token, self.style)
    }

    /// Return a local filesystem path even when the terminal sees a WSL path.
    /// The CLI and extension need the native spelling to verify the file.
    pub fn owned_native_image_path(
        &mut self,
        token: ClipboardOwnershipToken,
    ) -> io::Result<Option<String>> {
        self.materialize_owned_path(token, PathStyle::Native)
    }

    fn materialize_owned_path(
        &mut self,
        token: ClipboardOwnershipToken,
        style: PathStyle,
    ) -> io::Result<Option<String>> {
        if self.ownership()? != Some(token) {
            return Ok(None);
        }
        let owned = self.owned.as_mut().expect("verified ownership");
        let path = self
            .store
            .materialize(&owned.screenshot.png, owned.path.as_deref())?;
        let text = style.render(path_text(&path)?)?;
        owned.path = Some(path);
        Ok((self.ownership()? == Some(token)).then_some(text))
    }

    fn reproject(&mut self, mode: Mode) -> io::Result<PasteOutcome> {
        if mode == Mode::ImageOnly {
            self.request_revocation();
        }
        let Some(token) = self.verified_token()? else {
            return Ok(PasteOutcome::NotOwned);
        };
        let owned = self.owned.as_ref().expect("verified ownership");
        let mode = if owned.revoke_pending {
            Mode::ImageOnly
        } else {
            mode
        };
        if mode == Mode::ImageOnly && owned.published_text.is_none() {
            return Ok(PasteOutcome::Unchanged);
        }
        self.publish(
            owned.screenshot.clone(),
            mode,
            owned.path.clone(),
            token.change_count,
        )
    }

    fn publish(
        &mut self,
        screenshot: Screenshot,
        mode: Mode,
        mut path: Option<PathBuf>,
        expected: u64,
    ) -> io::Result<PasteOutcome> {
        let platform = self.backend.platform();
        let text = if mode == Mode::Terminal {
            let next = self.store.materialize(&screenshot.png, path.as_deref())?;
            let text = self.style.render(path_text(&next)?)?;
            // Renew while switching between terminals without rewriting the clipboard.
            if self
                .owned
                .as_ref()
                .is_some_and(|o| o.published_text.as_ref() == Some(&text))
            {
                return Ok(if self.verified_token()?.is_some() {
                    PasteOutcome::Unchanged
                } else {
                    PasteOutcome::NotOwned
                });
            }
            path = Some(next);
            Some(text)
        } else {
            None
        };
        let snapshot = screenshot.project(platform, text.as_deref());
        let generation = self
            .generation
            .next()
            .ok_or_else(|| io::Error::other("clipboard generation exhausted"))?;
        let Some(change_count) = self.backend.write(&snapshot, Some(expected))? else {
            self.owned = None;
            return Ok(PasteOutcome::NotOwned);
        };
        let token = ClipboardOwnershipToken {
            screenshot_id: screenshot.id,
            generation,
            change_count,
        };
        self.generation = generation;
        self.owned = Some(Owned {
            screenshot,
            token,
            published_text: text,
            path,
            revoke_pending: false,
        });
        Ok(PasteOutcome::Published(token))
    }
}

fn path_text(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 PNG path"))
}
