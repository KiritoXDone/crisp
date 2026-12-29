//! Only the agent writes the pasteboard. Promised formats are read on a
//! separate thread so a slow provider cannot hold up agent RPC or eviction.
#![forbid(unsafe_code)]

use super::Sender;
use crisp_clipboard::{
    Bytes, ClipboardBackend, ClipboardSnapshot, ForegroundAppIdentity, NativeRepresentation,
    PasteOutcome, PathStyle, Platform, Screenshot, SmartPasteCoordinator, TempPngStore,
};
use crisp_core::{Availability, ClipboardProjectionMode, SnapshotId};
use crisp_platform::{FrontmostApp, Native, Platform as _};
use std::{
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

#[cfg(target_os = "linux")]
use crisp_clipboard::linux::X11Clipboard as Board;
#[cfg(target_os = "macos")]
use crisp_clipboard::macos::MacPasteboard as Board;
#[cfg(windows)]
use crisp_clipboard::windows::WinClipboard as Board;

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
    paused: Arc<std::sync::atomic::AtomicBool>,
    _watcher: Option<crisp_platform::ForegroundWatcher>,
}

impl Clipboard {
    pub fn start(data: &Path, events: Sender) -> io::Result<Self> {
        use super::Event;
        use std::{thread, time::Duration};
        #[cfg(target_os = "macos")]
        let (board, projection, open_reader) = {
            let name = std::env::var("CRISP_PASTEBOARD_NAME").ok();
            let open = move || name.as_deref().map_or_else(Board::general, Board::named);
            (open(), open(), open)
        };
        #[cfg(windows)]
        let (board, projection, open_reader) = (Board, Board, || Board);
        #[cfg(target_os = "linux")]
        let (board, projection, open_reader) = {
            // Every handle must observe the same XFixes generation counter.
            let owner = Board::new()?;
            (owner.clone(), owner.clone(), move || owner)
        };
        let mut seen = board.change_count()?;
        let ignored = Arc::new(AtomicU64::new(seen));
        let written = Arc::downgrade(&ignored);
        let paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let suspended = paused.clone();
        let mut directory = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directory.mode(0o700);
        }
        directory.recursive(true).create(data.join("tmp-pngs"))?;
        let notify = events.clone();
        let watcher = crisp_platform::watch_foreground(move |_| {
            let _ = notify.try_send(Event::Foreground);
        })
        .map_err(|e| eprintln!("foreground notifications unavailable, polling: {e}"))
        .ok();
        let availability = if cfg!(target_os = "linux") && watcher.is_none() {
            Availability::NeedsCompositorIntegration
        } else {
            Availability::Available
        };
        let style = if cfg!(windows) && std::env::var("CRISP_WSL_PATHS").as_deref() == Ok("1") {
            PathStyle::Wsl
        } else {
            PathStyle::Native
        };
        let smart = SmartPasteCoordinator::new(
            projection,
            TempPngStore::new(data.join("tmp-pngs"))?,
            availability,
            style,
        );
        thread::Builder::new()
            .name("pasteboard".into())
            .spawn(move || {
                let reader = open_reader();
                let mut retry = None;
                let mut delay = 80;
                loop {
                    thread::sleep(Duration::from_millis(80));
                    // Do not keep an X11 selection alive after the agent drops its board.
                    let Some(ignored) = written.upgrade() else {
                        break;
                    };
                    let Ok(current) = reader.change_count() else {
                        continue;
                    };
                    if current == seen {
                        retry = None;
                        continue;
                    }
                    if suspended.load(Ordering::Acquire)
                        || current == ignored.load(Ordering::Acquire)
                    {
                        seen = current;
                        retry = None;
                        continue;
                    }
                    // A delayed provider must not change the recorded source or
                    // turn a denied generation into an allowed one on retry.
                    let source = match retry.take() {
                        Some((seq, source, due)) if current == seq => {
                            if std::time::Instant::now() < due {
                                retry = Some((seq, source, due));
                                continue;
                            }
                            source
                        }
                        _ => {
                            delay = 80;
                            identity(Native.frontmost().ok().flatten())
                        }
                    };
                    if source.is_password_manager() {
                        seen = current;
                        continue;
                    }
                    let snapshot = match reader.read() {
                        Ok(snapshot) if reader.change_count().ok() == Some(current) => snapshot,
                        _ => {
                            delay = (delay * 2).min(640);
                            retry = Some((
                                current,
                                source,
                                std::time::Instant::now() + Duration::from_millis(delay),
                            ));
                            continue;
                        }
                    };
                    seen = current;
                    if suspended.load(Ordering::Acquire)
                        || current == ignored.load(Ordering::Acquire)
                    {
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
    pub fn checkpoint(&self, paused: bool) -> io::Result<()> {
        if paused {
            self.paused.store(true, Ordering::Release);
        } else {
            self.ignored
                .store(self.board.change_count()?, Ordering::Release);
            self.paused.store(false, Ordering::Release);
        }
        Ok(())
    }

    pub fn external(&mut self, sequence: u64) -> bool {
        let _ = self.smart.ownership();
        let ignored = self.ignored.load(Ordering::Acquire);
        if cfg!(windows) {
            // Win32's unsigned 32-bit sequence can wrap.
            (sequence as u32).wrapping_sub(ignored as u32) as i32 > 0
        } else {
            sequence > ignored
        }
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
            #[cfg(target_os = "macos")]
            native_image: image.tiff()?,
            #[cfg(windows)]
            native_image: image.dibv5()?,
            #[cfg(target_os = "linux")]
            native_image: image.bmp()?,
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

    pub fn restore(&mut self, mut snapshot: ClipboardSnapshot, plain: bool) -> io::Result<()> {
        prepare_restore(&mut snapshot, self.board.platform(), plain)?;
        let generation = self
            .board
            .write(&snapshot, Some(self.board.change_count()?))?
            .ok_or_else(|| io::Error::other("clipboard ownership changed"))?;
        self.ignored.store(generation, Ordering::Release);
        self.smart.ownership()?;
        Ok(())
    }
}

fn prepare_restore(
    snapshot: &mut ClipboardSnapshot,
    platform: Platform,
    plain: bool,
) -> io::Result<()> {
    if plain {
        let text = snapshot
            .plain_text(&[])?
            .ok_or_else(|| io::Error::other("no plain text"))?;
        snapshot.native = vec![NativeRepresentation::plain_text(platform, &text)];
    } else if platform != Platform::MacOs {
        // The history loader currently reconstructs every native item with
        // a MacOs tag. Preserve local format names and adapt the portable
        // UTIs produced by text rules, pins and sync.
        for rep in &mut snapshot.native {
            if rep.platform == platform {
                continue;
            }
            rep.platform = platform;
            let windows = platform == Platform::Windows;
            match rep.format.as_str() {
                "public.utf8-plain-text" if rep.item_index == 0 => {
                    let text = std::str::from_utf8(&rep.bytes).map_err(io::Error::other)?;
                    *rep = NativeRepresentation::plain_text(platform, text);
                }
                "public.png" => rep.format = if windows { "PNG" } else { "image/png" }.into(),
                "public.rtf" => {
                    rep.format = if windows {
                        "Rich Text Format"
                    } else {
                        "text/rtf"
                    }
                    .into()
                }
                "public.html" if !windows => rep.format = "text/html".into(),
                _ => {}
            }
        }
    }
    if snapshot.native.is_empty() {
        return Err(io::Error::other("empty clipboard event"));
    }
    Ok(())
}

#[test]
fn restore_selects_native_text_and_preserves_local_formats() -> io::Result<()> {
    for platform in [Platform::MacOs, Platform::Windows, Platform::X11] {
        let mut clip = ClipboardSnapshot {
            native: vec![NativeRepresentation::new(
                Platform::MacOs,
                0,
                "public.html",
                Bytes::from_static("<b>图📷</b>".as_bytes()),
            )],
        };
        prepare_restore(&mut clip, platform, true)?;
        assert_eq!(
            clip.native,
            [NativeRepresentation::plain_text(platform, "图📷")]
        );
        let mut from_history = clip.clone();
        from_history.native[0].platform = Platform::MacOs;
        prepare_restore(&mut from_history, platform, false)?;
        assert_eq!(from_history, clip);
        let mut transformed = ClipboardSnapshot {
            native: vec![NativeRepresentation::plain_text(Platform::MacOs, "图📷")],
        };
        prepare_restore(&mut transformed, platform, false)?;
        assert_eq!(transformed, clip);
    }
    Ok(())
}
