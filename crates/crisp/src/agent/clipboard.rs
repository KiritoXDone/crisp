//! Only the agent writes the pasteboard. Promised formats are read on a
//! separate thread so a slow provider cannot hold up agent RPC or eviction.
#![forbid(unsafe_code)]

use super::Sender;
use crisp_clipboard::{
    Bytes, ClipboardBackend, ClipboardSnapshot, ForegroundAppIdentity, MemoryClipboard,
    NativeRepresentation, PasteRule, PathStyle, Platform, Screenshot, SmartPasteCoordinator,
    TempPngStore,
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
use crisp_clipboard::linux::LinuxClipboard as Board;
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
    projection: Option<Projection>,
    temp: std::path::PathBuf,
    availability: Availability,
    style: PathStyle,
    rules: Vec<PasteRule>,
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
        let (board, open_reader) = {
            let name = std::env::var("CRISP_PASTEBOARD_NAME").ok();
            let open = move || name.as_deref().map_or_else(Board::general, Board::named);
            (open(), open)
        };
        #[cfg(windows)]
        let (board, open_reader) = (Board, || Board);
        #[cfg(target_os = "linux")]
        let (board, open_reader) = {
            // Every handle must observe the same XFixes generation counter.
            let owner = Board::new()?;
            (owner.clone(), move || owner)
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
        let temp = data.join("tmp-pngs");
        TempPngStore::new(&temp)?;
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
            projection: None,
            temp,
            availability,
            style,
            rules: Vec::new(),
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
        let _ = self.verify();
        let ignored = self.ignored.load(Ordering::Acquire);
        if cfg!(windows) {
            // Win32's unsigned 32-bit sequence can wrap.
            (sequence as u32).wrapping_sub(ignored as u32) as i32 > 0
        } else {
            sequence > ignored
        }
    }

    fn verify(&mut self) -> io::Result<bool> {
        if let Some(projection) = &self.projection
            && self.board.change_count()? != projection.sequence
        {
            self.projection = None;
            self.last_app = None;
        }
        Ok(self.projection.is_some())
    }

    pub fn materialize_owned(&mut self, png: &[u8]) -> io::Result<()> {
        if self.verify()?
            && self
                .projection
                .as_ref()
                .is_some_and(|p| p.plan.matches_png(png))
        {
            self.path()?;
        }
        Ok(())
    }

    pub fn path(&mut self) -> io::Result<String> {
        self.verify()?;
        let plan = &mut self
            .projection
            .as_mut()
            .ok_or(io::ErrorKind::NotFound)?
            .plan;
        let token = plan.ownership()?.ok_or(io::ErrorKind::NotFound)?;
        let path = plan
            .owned_native_image_path(token)?
            .ok_or(io::ErrorKind::NotFound)?;
        self.verify()?
            .then_some(path)
            .ok_or(io::ErrorKind::NotFound.into())
    }

    pub fn set_rules(&mut self, rules: Vec<PasteRule>) -> io::Result<()> {
        self.rules = rules;
        if let Some(p) = &mut self.projection {
            p.plan.set_paste_rules(self.rules.clone());
            p.target = None;
        }
        self.refresh()
    }

    pub fn status(&mut self) -> io::Result<(bool, ClipboardProjectionMode)> {
        let owned = self.verify()?;
        let mode = if self.projection.as_ref().is_some_and(|p| p.path.is_some()) {
            ClipboardProjectionMode::Terminal
        } else {
            ClipboardProjectionMode::ImageOnly
        };
        Ok((owned, mode))
    }

    pub(super) fn foreground(&self) -> ForegroundAppIdentity {
        identity(Native.frontmost().ok().flatten())
    }

    pub fn refresh(&mut self) -> io::Result<()> {
        self.verify()?;
        if let Some(p) = &mut self.projection {
            let app = frontmost();
            if p.target.as_ref() != Some(&target(&app)) {
                p.plan.on_foreground_changed(&identity(app.clone()))?;
                p.publish(&mut self.board, None, app, false, frontmost)?;
                self.ignored.store(p.sequence, Ordering::Release);
                self.last_app = p.target.as_ref().and_then(|(_, name)| name.clone());
            }
        }
        Ok(())
    }

    pub fn revoke(&mut self) {
        for attempt in 0..3 {
            let Some(p) = &mut self.projection else {
                return;
            };
            if p.path.is_none() {
                return;
            }
            if self.board.change_count().is_ok_and(|n| n != p.sequence) {
                self.projection = None;
                return;
            }
            let result = p
                .plan
                .explicit_paste_image()
                .and_then(|_| p.publish(&mut self.board, None, None, false, frontmost));
            match result {
                Ok(()) => {
                    self.ignored.store(p.sequence, Ordering::Release);
                    return;
                }
                Err(e) if attempt == 2 => eprintln!("clipboard revocation: {e}"),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(30)),
            }
        }
    }

    pub fn copy_image(
        &mut self,
        id: SnapshotId,
        png: Bytes,
        image: &crate::image::Image,
        path: bool,
    ) -> io::Result<Option<String>> {
        let sequence = self.board.change_count()?;
        let staging = MemoryClipboard::new(self.board.platform());
        let mut plan = SmartPasteCoordinator::new(
            staging.clone(),
            TempPngStore::new(&self.temp)?,
            self.availability,
            self.style,
        );
        plan.set_paste_rules(self.rules.clone());
        let app = frontmost();
        // The staging board uses the same compact source for both image
        // slots. Only publish() expands the OS-specific bitmap.
        plan.copy_screenshot(
            Screenshot {
                id,
                native_image: png.clone(),
                png,
            },
            &identity(app.clone()),
        )?;
        if path {
            plan.explicit_paste_path()?;
        }
        let mut p = Projection {
            sequence,
            plan,
            staging,
            target: None,
            path: None,
        };
        p.publish(&mut self.board, Some(image), app, path, frontmost)?;
        self.ignored.store(p.sequence, Ordering::Release);
        self.last_app = p.target.as_ref().and_then(|(_, name)| name.clone());
        let path = p.path.clone();
        self.projection = Some(p);
        Ok(path)
    }

    pub fn copy_path(&mut self, path: &str) -> io::Result<()> {
        let text = NativeRepresentation::try_plain_text(self.board.platform(), path)?;
        self.restore(ClipboardSnapshot { native: vec![text] }, false)
    }

    pub(super) fn platform(&self) -> Platform {
        self.board.platform()
    }

    pub fn restore(&mut self, mut snapshot: ClipboardSnapshot, plain: bool) -> io::Result<()> {
        prepare_restore(&mut snapshot, self.board.platform(), plain)?;
        let generation = self
            .board
            .write(&snapshot, Some(self.board.change_count()?))?
            .ok_or_else(|| io::Error::other("clipboard ownership changed"))?;
        self.ignored.store(generation, Ordering::Release);
        self.projection = None;
        self.last_app = None;
        Ok(())
    }
}

type Target = (u32, Option<String>);
fn target(app: &Option<FrontmostApp>) -> Target {
    app.as_ref()
        .map(|a| (a.pid, Some(a.bundle_id_or_exe.clone())))
        .unwrap_or_default()
}
fn frontmost() -> Option<FrontmostApp> {
    Native.frontmost().ok().flatten()
}

// Stage policy and path materialization separately from OS publication. A
// failed write must not discard the last verified OS generation or its PNG.
struct Projection {
    plan: SmartPasteCoordinator<MemoryClipboard>,
    staging: MemoryClipboard,
    sequence: u64,
    target: Option<Target>,
    path: Option<String>,
}

impl Projection {
    fn publish(
        &mut self,
        board: &mut impl ClipboardBackend,
        initial: Option<&crate::image::Image>,
        app: Option<FrontmostApp>,
        explicit: bool,
        check: impl FnOnce() -> Option<FrontmostApp>,
    ) -> io::Result<()> {
        // The coordinator already encoded the path and platform markers in
        // their required order. Only expand the native bitmap for publication.
        let mut next = self.plan.projected_path()?.map(str::to_owned);
        let mut confirmed = Some(target(&app));
        if initial.is_some() || next != self.path {
            let mut clip = self.staging.read()?;
            let [png, native, ..] = clip.native.as_mut_slice() else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            let decoded;
            let image = match initial {
                Some(image) => image,
                None => {
                    decoded = crate::image::Image::decode(io::Cursor::new(&png.bytes))?;
                    &decoded
                }
            };
            #[cfg(target_os = "macos")]
            let bitmap = image.tiff()?;
            #[cfg(windows)]
            let bitmap = image.dibv5()?;
            #[cfg(target_os = "linux")]
            let bitmap = image.bmp()?;
            native.bytes = bitmap;
            // An explicit Copy Path gesture works everywhere. Automatic
            // publication requires the very same terminal at commit time.
            if !explicit && next.is_some() && target(&check()) != target(&app) {
                self.plan.explicit_paste_image()?;
                clip.native.truncate(2);
                next = None;
                confirmed = None;
            }
            self.sequence = board
                .write(&clip, Some(self.sequence))?
                .ok_or_else(|| io::Error::other("clipboard ownership changed"))?;
            self.path = next;
        }
        self.target = confirmed;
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
        *snapshot = snapshot.with_plain_text(platform, &text)?;
    } else if platform != Platform::MacOs {
        // Adapt portable UTIs from pins and older history entries.
        for rep in &mut snapshot.native {
            if rep.platform == platform {
                continue;
            }
            if rep.platform.is_privacy_marker(&rep.format)
                && !platform.is_privacy_marker(&rep.format)
            {
                return Err(io::ErrorKind::Unsupported.into());
            }
            rep.platform = platform;
            let windows = platform == Platform::Windows;
            match rep.format.as_str() {
                "public.utf8-plain-text" if rep.item_index == 0 => {
                    let text = std::str::from_utf8(&rep.bytes).map_err(io::Error::other)?;
                    *rep = NativeRepresentation::try_plain_text(platform, text)?;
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
    for platform in [
        Platform::MacOs,
        Platform::Windows,
        Platform::X11,
        Platform::Wayland,
    ] {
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

#[test]
fn text_transform_and_plain_restore_keep_private_markers() -> io::Result<()> {
    let platform = Platform::Windows;
    let mut clip = ClipboardSnapshot {
        native: vec![
            NativeRepresentation::plain_text(platform, "hello"),
            NativeRepresentation::new(
                platform,
                0,
                "CanUploadToCloudClipboard",
                Bytes::from_static(&[0; 4]),
            ),
            NativeRepresentation::new(
                platform,
                0,
                "ExcludeClipboardContentFromMonitorProcessing",
                Bytes::from_static(&[1, 0, 0, 0]),
            ),
        ],
    };
    let flags = clip.exclusion_flags();
    assert!(flags.exclude_sync && flags.exclude_history);
    clip = clip.with_plain_text(platform, "HELLO")?;
    assert_eq!(flags, clip.exclusion_flags());
    prepare_restore(&mut clip, platform, true)?;
    assert_eq!(flags, clip.exclusion_flags());
    assert_eq!(clip.plain_text(&[])?.as_deref(), Some("HELLO"));
    for (linux, other) in [
        (Platform::X11, Platform::Wayland),
        (Platform::Wayland, Platform::X11),
    ] {
        let mut secret = ClipboardSnapshot {
            native: vec![
                NativeRepresentation::new(linux, 0, "text/plain", Bytes::from_static(b"pw")),
                NativeRepresentation::new(
                    linux,
                    0,
                    "x-kde-passwordManagerHint",
                    Bytes::from_static(b"secret"),
                ),
            ],
        };
        assert!(secret.exclusion_flags().concealed);
        prepare_restore(&mut secret, other, false)?;
        assert!(secret.native.iter().all(|r| r.platform == other));
        assert_eq!(secret.native[0].format, "text/plain");
        assert!(secret.exclusion_flags().concealed);
        prepare_restore(&mut secret, linux, true)?;
        assert!(secret.native.iter().all(|r| r.platform == linux));
        assert_eq!(secret.plain_text(&[])?.as_deref(), Some("pw"));
        assert!(secret.exclusion_flags().concealed);
        assert_eq!(
            prepare_restore(&mut secret, Platform::Windows, false)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
    }
    Ok(())
}

#[test]
fn plain_restore_coalesces_marker_denials_and_rejects_unsupported_restrictions() -> io::Result<()> {
    let windows = Platform::Windows;
    let mut clip = ClipboardSnapshot {
        native: vec![
            NativeRepresentation::plain_text(windows, "text"),
            NativeRepresentation::new(
                windows,
                0,
                "CanUploadToCloudClipboard",
                Bytes::from_static(&[1, 0, 0, 0]),
            ),
            NativeRepresentation::new(
                windows,
                1,
                "CANUPLOADTOCLOUDCLIPBOARD",
                Bytes::from_static(&[1]),
            ),
        ],
    };
    prepare_restore(&mut clip, windows, true)?;
    assert_eq!(clip.native.len(), 2);
    assert_eq!(clip.native[1].bytes.as_ref(), &[0; 4]);
    let flags = clip.exclusion_flags();
    assert!(flags.exclude_sync && !flags.exclude_history);
    let original = clip.clone();
    assert_eq!(
        prepare_restore(&mut clip, Platform::MacOs, true)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Unsupported
    );
    assert_eq!(clip, original);
    Ok(())
}

#[test]
fn projection_rechecks_focus_and_retries_without_adopting_new_owners() -> io::Result<()> {
    for (platform, style) in [
        (Platform::MacOs, PathStyle::Native),
        (Platform::Windows, PathStyle::Native),
        #[cfg(windows)]
        (Platform::Windows, PathStyle::Wsl),
        (Platform::X11, PathStyle::Native),
        (Platform::Wayland, PathStyle::Native),
    ] {
        check_projection(platform, style)?;
    }
    Ok(())
}

#[cfg(test)]
fn check_projection(platform: Platform, style: PathStyle) -> io::Result<()> {
    struct Flaky {
        board: MemoryClipboard,
        fail: bool,
    }
    impl ClipboardBackend for Flaky {
        fn platform(&self) -> Platform {
            self.board.platform()
        }
        fn read(&self) -> io::Result<ClipboardSnapshot> {
            self.board.read()
        }
        fn change_count(&self) -> io::Result<u64> {
            self.board.change_count()
        }
        fn write(
            &mut self,
            snapshot: &ClipboardSnapshot,
            expected: Option<u64>,
        ) -> io::Result<Option<u64>> {
            if std::mem::take(&mut self.fail) {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            self.board.write(snapshot, expected)
        }
    }
    let tmp = tempfile::tempdir()?;
    let mut board = Flaky {
        board: MemoryClipboard::new(platform),
        fail: false,
    };
    let staging = MemoryClipboard::new(board.platform());
    let mut plan = SmartPasteCoordinator::new(
        staging.clone(),
        TempPngStore::new(tmp.path())?,
        Availability::Available,
        style,
    );
    let terminal = Some(FrontmostApp {
        pid: 1,
        bundle_id_or_exe: "com.apple.Terminal".into(),
        title: String::new(),
    });
    let image = crate::image::Image {
        size: crisp_core::SizeU32 {
            width: 1,
            height: 1,
        },
        pixels: memmap2::MmapMut::map_anon(4)?,
    };
    let png = Bytes::from(image.thumbnail()?);
    plan.copy_screenshot(
        Screenshot {
            id: SnapshotId(7),
            png: png.clone(),
            native_image: png.clone(),
        },
        &ForegroundAppIdentity {
            bundle_id: Some("com.apple.Terminal".into()),
            ..Default::default()
        },
    )?;
    let mut p = Projection {
        plan,
        staging,
        sequence: 0,
        path: None,
        target: None,
    };
    p.publish(&mut board, Some(&image), terminal.clone(), false, || None)?;
    assert!(board.read()?.plain_text(&[])?.is_none());
    assert!(
        p.staging
            .read()?
            .native
            .iter()
            .all(|item| item.bytes == png)
    );
    p.plan.explicit_paste_path()?;
    p.publish(&mut board, None, terminal.clone(), false, || {
        terminal.clone()
    })?;
    let published = board.read()?;
    assert_eq!(published.native[2..], p.staging.read()?.native[2..]);
    let token = p.plan.ownership()?.unwrap();
    let native_path = p.plan.owned_native_image_path(token)?.unwrap();
    assert_eq!(std::fs::read(&native_path)?, png);
    assert_eq!(
        published.plain_text(&[])?,
        Some(style.render(&native_path)?)
    );
    if platform == Platform::Windows {
        assert_eq!(
            published
                .native
                .iter()
                .map(|rep| rep.format.as_str())
                .collect::<Vec<_>>(),
            [
                "PNG",
                "CF_DIBV5",
                "ExcludeClipboardContentFromMonitorProcessing",
                "CF_UNICODETEXT"
            ]
        );
        let flags = published.exclusion_flags();
        assert!(flags.exclude_history && flags.exclude_sync);
    }
    p.plan.explicit_paste_image()?;
    board.fail = true;
    assert!(p.publish(&mut board, None, None, false, || None).is_err());
    assert_eq!(p.target, Some(target(&terminal)));
    assert!(p.path.is_some());
    p.publish(&mut board, None, None, false, || None)?;
    assert!(board.read()?.plain_text(&[])?.is_none());
    assert_eq!(board.read()?.native.len(), 2);
    board.write(&ClipboardSnapshot::default(), None)?;
    p.plan.explicit_paste_path()?;
    assert!(
        p.publish(&mut board, None, terminal.clone(), false, || terminal)
            .is_err()
    );
    assert!(board.read()?.native.is_empty());
    Ok(())
}
