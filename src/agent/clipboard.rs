//! Only the agent writes the pasteboard. Promised formats are read on a
//! separate thread so a slow provider cannot hold up agent RPC or eviction.
use super::Sender;
use crisp_clipboard::{
    Bytes, ClipboardBackend, ClipboardSnapshot, ForegroundAppIdentity, NativeRepresentation,
    PasteOutcome, Platform, SmartPasteCoordinator,
};
#[cfg(target_os = "macos")]
use crisp_clipboard::{PathStyle, Screenshot, TempPngStore};
use crisp_core::{ClipboardProjectionMode, SnapshotId};
use crisp_platform::{FrontmostApp, Native, Platform as _};
use std::{
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

#[cfg(not(target_os = "macos"))]
use crisp_clipboard::MemoryClipboard as Board;
#[cfg(target_os = "macos")]
use crisp_clipboard::macos::MacPasteboard as Board;

pub fn identity(app: Option<FrontmostApp>) -> ForegroundAppIdentity {
    let mut id = ForegroundAppIdentity::default();
    if let Some(app) = app {
        if cfg!(target_os = "macos") {
            id.bundle_id = Some(app.bundle_id_or_exe);
        } else {
            id.executable = app.bundle_id_or_exe;
        }
    }
    id
}

pub struct Clipboard {
    board: Board,
    smart: SmartPasteCoordinator<Board>,
    ignored: Arc<AtomicU64>,
    pub last_app: Option<String>,
    #[cfg(target_os = "macos")]
    paused: Arc<std::sync::atomic::AtomicBool>,
    _watcher: Option<crisp_platform::ForegroundWatcher>,
}

impl Clipboard {
    #[cfg(not(target_os = "macos"))]
    pub fn start(_: &Path, _: Sender) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(target_os = "macos")]
    pub fn start(data: &Path, events: Sender) -> io::Result<Self> {
        use super::Event;
        use std::{env, thread, time::Duration};
        let name = env::var("CRISP_PASTEBOARD_NAME").ok();
        let open = || name.as_deref().map_or_else(Board::general, Board::named);
        let board = open();
        let mut seen = board.change_count()?;
        let ignored = Arc::new(AtomicU64::new(seen));
        let written = ignored.clone();
        let paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let suspended = paused.clone();
        let mut directory = std::fs::DirBuilder::new();
        use std::os::unix::fs::DirBuilderExt;
        directory
            .mode(0o700)
            .recursive(true)
            .create(data.join("tmp-pngs"))?;
        let smart = SmartPasteCoordinator::new(
            open(),
            TempPngStore::new(data.join("tmp-pngs"))?,
            crisp_core::Availability::Available,
            PathStyle::Native,
        );
        let notify = events.clone();
        let watcher = crisp_platform::watch_foreground(move |_| {
            let _ = notify.try_send(Event::Foreground);
        })
        .map_err(|e| eprintln!("foreground notifications unavailable, polling: {e}"))
        .ok();
        thread::Builder::new()
            .name("pasteboard".into())
            .spawn(move || {
                let reader = name.as_deref().map_or_else(Board::general, Board::named);
                loop {
                    thread::sleep(Duration::from_millis(80));
                    let Ok(current) = reader.change_count() else {
                        continue;
                    };
                    if current == seen {
                        continue;
                    }
                    seen = current;
                    if suspended.load(Ordering::Acquire)
                        || current == written.load(Ordering::Acquire)
                    {
                        continue;
                    }
                    let source = identity(Native.frontmost().ok().flatten());
                    if source.is_password_manager() {
                        continue;
                    }
                    let Ok(snapshot) = reader.read() else {
                        continue;
                    };
                    if reader.change_count().ok() != Some(current) {
                        continue;
                    }
                    if events
                        .send(Event::Copied(current, source, snapshot))
                        .is_err()
                    {
                        break;
                    }
                }
            })?;
        Ok(Self {
            board,
            smart,
            ignored,
            paused,
            last_app: None,
            _watcher: watcher,
        })
    }

    // Do not import our own projections or the generation that was current
    // when monitoring resumed, even if its read completed after the action.
    pub fn checkpoint(&self, _paused: bool) -> io::Result<()> {
        self.ignored
            .store(self.board.change_count()?, Ordering::Release);
        #[cfg(target_os = "macos")]
        self.paused.store(_paused, Ordering::Release);
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub fn external(&mut self, sequence: u64) -> bool {
        let _ = self.smart.ownership();
        sequence > self.ignored.load(Ordering::Acquire)
    }

    pub fn materialize_owned(&mut self, png: &[u8]) -> io::Result<()> {
        if let Some(token) = self.smart.ownership()?
            && self.smart.matches_png(png)
        {
            self.smart.owned_image_path(token)?;
        }
        Ok(())
    }

    pub fn path(&mut self) -> io::Result<String> {
        let token = self.smart.ownership()?.ok_or(io::ErrorKind::NotFound)?;
        self.smart
            .owned_image_path(token)?
            .ok_or(io::ErrorKind::NotFound.into())
    }

    pub fn set_rules(&mut self, rules: Vec<crisp_clipboard::PasteRule>) -> io::Result<()> {
        self.smart.set_paste_rules(rules);
        self.last_app = None;
        self.refresh()
    }

    pub fn status(&mut self) -> io::Result<(bool, ClipboardProjectionMode)> {
        Ok((
            self.smart.ownership()?.is_some(),
            if self.smart.projected_path()?.is_some() {
                ClipboardProjectionMode::Terminal
            } else {
                ClipboardProjectionMode::ImageOnly
            },
        ))
    }

    fn published(&self, outcome: PasteOutcome) -> io::Result<()> {
        match outcome {
            PasteOutcome::Published(token) => {
                self.ignored.store(token.change_count, Ordering::Release)
            }
            PasteOutcome::NotOwned => return Err(io::Error::other("clipboard ownership changed")),
            PasteOutcome::Unchanged => {}
        }
        Ok(())
    }

    pub(super) fn foreground(&mut self) -> ForegroundAppIdentity {
        let app = Native.frontmost().ok().flatten();
        self.last_app = app.as_ref().map(|a| a.bundle_id_or_exe.clone());
        identity(app)
    }

    pub fn refresh(&mut self) -> io::Result<()> {
        if self.smart.ownership()?.is_some() {
            let last = self.last_app.take();
            let id = self.foreground();
            if last != self.last_app {
                let outcome = self.smart.on_foreground_changed(&id)?;
                self.published(outcome)?;
            }
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub fn copy_image(
        &mut self,
        id: SnapshotId,
        png: Bytes,
        image: &crate::image::Image,
        path: bool,
    ) -> io::Result<Option<String>> {
        let shot = Screenshot {
            id,
            png,
            native_image: image.tiff()?,
        };
        let app = self.foreground();
        let outcome = self.smart.copy_screenshot(shot, &app)?;
        self.published(outcome)?;
        if path {
            let outcome = self.smart.explicit_paste_path()?;
            self.published(outcome)?;
        }
        Ok(self.smart.projected_path()?.map(str::to_owned))
    }

    #[cfg(not(target_os = "macos"))]
    pub fn copy_image(
        &mut self,
        _: SnapshotId,
        _: Bytes,
        _: &crate::image::Image,
        _: bool,
    ) -> io::Result<Option<String>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn restore(&mut self, mut snapshot: ClipboardSnapshot, plain: bool) -> io::Result<()> {
        if plain {
            let text = snapshot
                .plain_text(&[])?
                .ok_or_else(|| io::Error::other("no plain text"))?;
            snapshot.native = vec![NativeRepresentation::new(
                Platform::MacOs,
                0,
                "public.utf8-plain-text",
                Bytes::from(text),
            )];
        }
        if snapshot.native.is_empty() {
            return Err(io::Error::other("empty clipboard event"));
        }
        let generation = self
            .board
            .write(&snapshot, Some(self.board.change_count()?))?
            .ok_or_else(|| io::Error::other("clipboard ownership changed"))?;
        self.ignored.store(generation, Ordering::Release);
        self.smart.ownership()?;
        Ok(())
    }
}
