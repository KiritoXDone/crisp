#![forbid(unsafe_code)]

#[cfg(target_os = "macos")]
use crisp_clipboard::macos::MacPasteboard;
use crisp_clipboard::*;
use crisp_core::{Availability, SnapshotId};
use std::{
    fs, io,
    path::PathBuf,
    time::{Duration, SystemTime},
};
use tempfile::tempdir;

fn app(name: &str) -> ForegroundAppIdentity {
    ForegroundAppIdentity {
        executable: name.into(),
        ..Default::default()
    }
}

fn shot(id: u64) -> Screenshot {
    // One black pixel in PNG and TIFF. Mock backends treat the second blob as opaque.
    Screenshot {
        id: SnapshotId(id),
        png: Bytes::from_static(&[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 0, 0, 0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0,
            0, 2, 0, 1, 72, 175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ]),
        native_image: Bytes::from_static(&[
            73, 73, 42, 0, 8, 0, 0, 0, 8, 0, 0, 1, 4, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 1, 4, 0, 1, 0,
            0, 0, 1, 0, 0, 0, 2, 1, 4, 0, 1, 0, 0, 0, 8, 0, 0, 0, 3, 1, 4, 0, 1, 0, 0, 0, 1, 0, 0,
            0, 6, 1, 4, 0, 1, 0, 0, 0, 1, 0, 0, 0, 17, 1, 4, 0, 1, 0, 0, 0, 110, 0, 0, 0, 22, 1, 4,
            0, 1, 0, 0, 0, 1, 0, 0, 0, 23, 1, 4, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0,
        ]),
    }
}

fn assert_projection(board: &impl ClipboardBackend, terminal: bool) -> Option<PathBuf> {
    let snapshot = board.read().unwrap();
    let expected: &[&str] = match board.platform() {
        Platform::MacOs => &[
            "public.png",
            "public.tiff",
            "public.utf8-plain-text",
            "org.nspasteboard.TransientType",
        ],
        Platform::Windows => &[
            "PNG",
            "CF_DIBV5",
            "ExcludeClipboardContentFromMonitorProcessing",
            "CF_UNICODETEXT",
        ],
        _ => &["image/png", "image/bmp", "text/plain;charset=utf-8"],
    };
    let names: Vec<_> = snapshot.native.iter().map(|r| r.format.as_str()).collect();
    assert_eq!(names, if terminal { expected } else { &expected[..2] });
    if board.platform() == Platform::Windows {
        let flags = snapshot.exclusion_flags();
        assert_eq!(
            (flags.exclude_history, flags.exclude_sync),
            (terminal, terminal)
        );
    }
    assert_eq!(snapshot.native[0].bytes, shot(0).png);
    assert_eq!(snapshot.native[1].bytes, shot(0).native_image);
    let derived = snapshot.derive();
    assert_eq!(derived[0].images[0].dimensions, Some((1, 1)));
    let path = derived[0].plain_text.as_ref().map(PathBuf::from);
    assert_eq!(path.is_some(), terminal);
    if let Some(path) = &path {
        assert_eq!(fs::read(path).unwrap(), shot(0).png);
    }
    path
}

fn foreign(platform: Platform) -> ClipboardSnapshot {
    ClipboardSnapshot {
        native: vec![NativeRepresentation::new(
            platform,
            0,
            "org.example.foreign",
            Bytes::from_static(b"foreign copy"),
        )],
    }
}

fn verify_foreign_copy<B: ClipboardBackend>(owner: B, mut peer: B) {
    let parent = tempdir().unwrap();
    let store = TempPngStore::new(parent.path()).unwrap();
    let mut coordinator =
        SmartPasteCoordinator::new(owner, store, Availability::Available, PathStyle::Native);
    let PasteOutcome::Published(first) = coordinator
        .copy_screenshot(shot(17), &app("Ghostty"))
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(first.screenshot_id, SnapshotId(17));
    assert_eq!(first.change_count, peer.change_count().unwrap());
    assert_eq!(coordinator.ownership().unwrap(), Some(first));
    assert_projection(&peer, true);
    let PasteOutcome::Published(second) =
        coordinator.on_foreground_changed(&app("WeChat")).unwrap()
    else {
        panic!()
    };
    assert_eq!(second.generation, first.generation.next().unwrap());
    assert_eq!(second.screenshot_id, first.screenshot_id);
    assert_ne!(second.change_count, first.change_count);
    assert_projection(&peer, false);
    let other = foreign(peer.platform());
    let drift = peer.write(&other, None).unwrap().unwrap();
    assert_ne!(drift, second.change_count);
    assert_eq!(
        coordinator.on_foreground_changed(&app("Ghostty")).unwrap(),
        PasteOutcome::NotOwned
    );
    assert_eq!(coordinator.ownership().unwrap(), None);
    assert_eq!(
        coordinator.explicit_paste_path().unwrap(),
        PasteOutcome::NotOwned
    );
    assert_eq!(
        coordinator.explicit_paste_image().unwrap(),
        PasteOutcome::NotOwned
    );
    assert_eq!(peer.change_count().unwrap(), drift);
    assert_eq!(peer.read().unwrap(), other);

    // Even a manager restoring a byte-for-byte identical copy invalidates ownership.
    let PasteOutcome::Published(third) = coordinator
        .copy_screenshot(shot(18), &app("Slack"))
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(third.screenshot_id, SnapshotId(18));
    assert_eq!(third.generation, second.generation.next().unwrap());
    let same = peer.read().unwrap();
    let restored = peer.write(&same, None).unwrap().unwrap();
    assert_eq!(
        coordinator.on_foreground_changed(&app("Slack")).unwrap(),
        PasteOutcome::NotOwned
    );
    assert_eq!(
        coordinator.on_foreground_changed(&app("Ghostty")).unwrap(),
        PasteOutcome::NotOwned
    );
    assert_eq!(peer.change_count().unwrap(), restored);
    assert_eq!(peer.read().unwrap(), same);
}

/// Force a foreign write *after* the coordinator's ownership check, before commit.
struct Interleaving<B> {
    owner: B,
    competing: B,
    armed: bool,
}

impl<B: ClipboardBackend> ClipboardBackend for Interleaving<B> {
    fn platform(&self) -> Platform {
        self.owner.platform()
    }
    fn read(&self) -> io::Result<ClipboardSnapshot> {
        self.owner.read()
    }
    fn change_count(&self) -> io::Result<u64> {
        self.owner.change_count()
    }
    fn write(
        &mut self,
        snapshot: &ClipboardSnapshot,
        expected: Option<u64>,
    ) -> io::Result<Option<u64>> {
        if self.armed {
            assert!(
                self.competing
                    .write(&foreign(self.platform()), None)?
                    .is_some()
            );
        }
        self.armed = true;
        self.owner.write(snapshot, expected)
    }
}

fn verify_interleaving<B: ClipboardBackend>(owner: B, competing: B, observer: B) {
    let parent = tempdir().unwrap();
    let store = TempPngStore::new(parent.path()).unwrap();
    let mut coordinator = SmartPasteCoordinator::new(
        Interleaving {
            owner,
            competing,
            armed: false,
        },
        store,
        Availability::Available,
        PathStyle::Native,
    );
    coordinator.copy_screenshot(shot(1), &app("Slack")).unwrap();
    assert_eq!(
        coordinator.on_foreground_changed(&app("iTerm2")).unwrap(),
        PasteOutcome::NotOwned
    );
    assert_eq!(coordinator.ownership().unwrap(), None);
    assert_eq!(observer.read().unwrap(), foreign(observer.platform()));
}

#[test]
fn mock_foreign_writes_and_commit_races() {
    for platform in [
        Platform::MacOs,
        Platform::Windows,
        Platform::X11,
        Platform::Wayland,
    ] {
        let board = MemoryClipboard::new(platform);
        verify_foreign_copy(board.clone(), board.clone());
        verify_interleaving(board.clone(), board.clone(), board);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn concurrent_private_pasteboards_isolate_named_clients() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    const CLIENTS: usize = 4;
    const BATCHES: usize = 8;
    let arrivals = AtomicUsize::new(0);
    let names = std::thread::scope(|scope| {
        let jobs: Vec<_> = (0..CLIENTS)
            .map(|_| {
                scope.spawn(|| {
                    let mut boards = Vec::new();
                    for round in 1..=BATCHES {
                        // Start each batch together to exercise a same-tick allocation.
                        arrivals.fetch_add(1, Ordering::Relaxed);
                        for _ in 0..32768 {
                            if arrivals.load(Ordering::Relaxed) >= round * CLIENTS {
                                break;
                            }
                            std::hint::spin_loop();
                        }
                        boards.push(MacPasteboard::unique());
                    }
                    let mut names = Vec::new();
                    for (index, board) in boards.iter_mut().enumerate() {
                        let name = board.name();
                        let text = format!("{:?}-{index}", std::thread::current().id());
                        let item = ClipboardSnapshot {
                            native: vec![NativeRepresentation::plain_text(Platform::MacOs, &text)],
                        };
                        assert!(board.write(&item, None).unwrap().is_some());
                        assert_eq!(MacPasteboard::named(&name).read().unwrap(), item);
                        names.push(name);
                    }
                    names
                })
            })
            .collect();
        jobs.into_iter()
            .flat_map(|job| job.join().unwrap())
            .collect::<std::collections::HashSet<_>>()
    });
    assert_eq!(names.len(), BATCHES * CLIENTS);
}

#[cfg(target_os = "macos")]
#[test]
fn private_appkit_foreign_writes_and_commit_races() {
    let board = MacPasteboard::unique();
    let client = || MacPasteboard::named(&board.name());
    verify_foreign_copy(client(), client());
    verify_interleaving(client(), client(), client());
}

fn app_matrix<B: ClipboardBackend>(owner: B, observer: B) {
    let parent = tempdir().unwrap();
    let store = TempPngStore::new(parent.path()).unwrap();
    let directory = store.directory().to_owned();
    let mut coordinator =
        SmartPasteCoordinator::new(owner, store, Availability::Available, PathStyle::Native);
    for name in ["WeChat", "Slack", "Chrome"] {
        coordinator.copy_screenshot(shot(4), &app(name)).unwrap();
        assert_projection(&observer, false);
        assert!(!directory.exists());
    }

    let terminals = [
        "Ghostty",
        "iTerm2",
        "Terminal.app",
        "Windows Terminal",
        r"C:\Win\WindowsTerminal.exe",
        "Alacritty",
        "Kitty",
        "WezTerm",
        "/usr/bin/wezterm-gui",
        "Claude Code",
        "Codex CLI",
    ];
    let others = [
        "WeChat",
        "Feishu",
        "Lark",
        "Slack",
        "Chrome",
        "Safari",
        "Firefox",
        "Discord",
        "Claude.exe",
        "Codex.app",
        "Cursor Chat",
        "VS Code Editor",
        "my-terminal",
        "Ghostty Chat",
        "Unknown",
        "",
    ];
    for name in terminals {
        coordinator.on_foreground_changed(&app(name)).unwrap();
        let path = assert_projection(&observer, true).unwrap();
        for other in others {
            let mut target = app(other);
            target.window_title = "Ghostty — Codex CLI (terminalFocus)".into();
            target.terminal_focus = Some(IdeFocus::Extension);
            coordinator.on_foreground_changed(&target).unwrap();
            assert_projection(&observer, false);
            coordinator.on_foreground_changed(&app(name)).unwrap();
            assert_eq!(assert_projection(&observer, true).unwrap(), path);
        }
    }
    for (name, bundle) in [
        ("Cursor", None),
        ("Code.exe", None),
        ("VS Code", None),
        ("Electron", Some("com.microsoft.VSCode")),
        ("Cursor", Some("com.todesktop.230313mzl4w4u92")),
    ] {
        for source in [IdeFocus::Accessibility, IdeFocus::Extension] {
            let mut ide = app(name);
            ide.bundle_id = bundle.map(str::to_owned);
            ide.terminal_focus = Some(source);
            coordinator.on_foreground_changed(&ide).unwrap();
            assert_projection(&observer, true);
            ide.terminal_focus = None;
            ide.window_title = "Integrated Terminal".into();
            coordinator.on_foreground_changed(&ide).unwrap();
            assert_projection(&observer, false);
        }
    }
    for id in [
        "com.mitchellh.ghostty",
        "com.googlecode.iterm2",
        "com.apple.Terminal",
        "org.alacritty",
        "net.kovidgoyal.kitty",
        "com.github.wez.wezterm",
    ] {
        let mut target = app("");
        target.bundle_id = Some(id.into());
        coordinator.on_foreground_changed(&target).unwrap();
        assert_projection(&observer, true);
    }
    for id in ["com.google.Chrome", "com.openai.codex", "com.unknown.app"] {
        let mut target = app("ghostty");
        target.bundle_id = Some(id.into());
        coordinator.on_foreground_changed(&target).unwrap();
        assert_projection(&observer, false);
    }
    assert_eq!(directory.read_dir().unwrap().count(), 1);
}

#[test]
fn all_targets_and_focus_transitions_on_mock_clipboards() {
    for platform in [
        Platform::MacOs,
        Platform::Windows,
        Platform::X11,
        Platform::Wayland,
    ] {
        let board = MemoryClipboard::new(platform);
        app_matrix(board.clone(), board);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn private_appkit_all_targets_and_focus_transitions() {
    let board = MacPasteboard::unique();
    app_matrix(
        MacPasteboard::named(&board.name()),
        MacPasteboard::named(&board.name()),
    );
}

#[test]
fn explicit_fallback_including_restricted_wayland() {
    for availability in [
        Availability::NeedsCompositorIntegration,
        Availability::NeedsPermission,
        Availability::NeedsUserGesture,
        Availability::Unsupported,
    ] {
        let parent = tempdir().unwrap();
        let board = MemoryClipboard::new(Platform::Wayland);
        let store = TempPngStore::new(parent.path()).unwrap();
        let mut coordinator =
            SmartPasteCoordinator::new(board.clone(), store, availability, PathStyle::Native);
        assert_eq!(coordinator.availability(), availability);
        coordinator
            .copy_screenshot(shot(2), &app("Ghostty"))
            .unwrap();
        coordinator
            .on_foreground_changed(&app("Alacritty"))
            .unwrap();
        assert_projection(&board, false);
        coordinator.explicit_paste_path().unwrap();
        assert_projection(&board, true);
        coordinator.explicit_paste_image().unwrap();
        assert_projection(&board, false);
    }
}

#[test]
fn private_png_reused_renewed_rotated_and_pruned() {
    let parent = tempdir().unwrap();
    let board = MemoryClipboard::new(Platform::MacOs);
    let store = TempPngStore::new(parent.path()).unwrap();
    let root = store.directory().to_owned();
    let mut coordinator = SmartPasteCoordinator::new(
        board.clone(),
        store,
        Availability::Available,
        PathStyle::Native,
    );
    coordinator
        .copy_screenshot(shot(1), &app("WeChat"))
        .unwrap();
    coordinator.on_foreground_changed(&app("Slack")).unwrap();
    assert!(!root.exists());
    coordinator.on_foreground_changed(&app("Ghostty")).unwrap();
    let path = assert_projection(&board, true).unwrap();
    let count = board.change_count().unwrap();
    assert_eq!(path.parent().unwrap(), root);
    let name = path
        .file_stem()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("crisp-")
        .unwrap();
    assert!(name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(path.extension().unwrap(), "png");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(root.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    let old = SystemTime::now() - Duration::from_secs(23 * 3600);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert_eq!(
        coordinator.on_foreground_changed(&app("iTerm2")).unwrap(),
        PasteOutcome::Unchanged
    );
    assert_eq!(board.change_count().unwrap(), count);
    assert_eq!(assert_projection(&board, true).unwrap(), path);
    let renewed = path.metadata().unwrap().modified().unwrap();
    assert!(renewed > old + Duration::from_secs(22 * 3600));
    assert_eq!(root.read_dir().unwrap().count(), 1);
    assert_eq!(PNG_TTL, Duration::from_secs(86400));

    let maintenance = TempPngStore::new(parent.path()).unwrap();
    let unrelated = root.join("unrelated.png");
    fs::write(&unrelated, b"keep").unwrap();
    assert_eq!(
        maintenance
            .prune_expired(renewed + PNG_TTL - Duration::from_secs(1))
            .unwrap(),
        0
    );
    assert_eq!(maintenance.prune_expired(renewed + PNG_TTL).unwrap(), 1);
    assert!(!path.exists());
    assert!(unrelated.exists());
    coordinator.explicit_paste_path().unwrap();
    let next = assert_projection(&board, true).unwrap();
    assert_ne!(next, path);
    fs::File::options()
        .write(true)
        .open(&next)
        .unwrap()
        .set_modified(old - PNG_TTL)
        .unwrap();
    coordinator
        .copy_screenshot(shot(2), &app("Ghostty"))
        .unwrap();
    assert!(!next.exists());
    assert_ne!(next, assert_projection(&board, true).unwrap());
}

#[cfg(unix)]
#[test]
fn refuse_insecure_directories_and_symlinks() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let parent = tempdir().unwrap();
    let store = TempPngStore::new(parent.path()).unwrap();
    let dir = store.directory();
    fs::create_dir(dir).unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(TempPngStore::new(parent.path()).is_err());
    fs::remove_dir(dir).unwrap();
    symlink(parent.path(), dir).unwrap();
    assert!(TempPngStore::new(parent.path()).is_err());
    let board = MemoryClipboard::new(Platform::X11);
    let mut coordinator = SmartPasteCoordinator::new(
        board.clone(),
        store,
        Availability::Available,
        PathStyle::Native,
    );
    coordinator.copy_screenshot(shot(1), &app("Slack")).unwrap();
    assert!(coordinator.explicit_paste_path().is_err());
    assert_projection(&board, false);
}

#[test]
fn wsl_translation_is_opt_in_and_requires_a_drive() {
    let path = r"C:\Users\测试 One\crisp.png";
    assert_eq!(PathStyle::Native.render(path).unwrap(), path);
    assert_eq!(
        PathStyle::Wsl.render(path).unwrap(),
        "/mnt/c/Users/测试 One/crisp.png"
    );
    assert_eq!(
        PathStyle::Wsl.render(r"\\?\D:\tmp\a.png").unwrap(),
        "/mnt/d/tmp/a.png"
    );
    for invalid in [r"\\server\share", r"C:relative", "é:/x", "C:/x\ncmd"] {
        assert!(PathStyle::Wsl.render(invalid).is_err());
    }
}

#[test]
fn direct_bridge_requires_exact_token_and_fresh_ide_focus_without_publishing_text() {
    let parent = tempdir().unwrap();
    let mut board = MemoryClipboard::new(Platform::Wayland);
    let store = TempPngStore::new(parent.path()).unwrap();
    let root = store.directory().to_owned();
    let mut coordinator = SmartPasteCoordinator::new(
        board.clone(),
        store,
        Availability::NeedsCompositorIntegration,
        PathStyle::Native,
    );
    let mut cursor = app("Cursor");
    let PasteOutcome::Published(token) = coordinator.copy_screenshot(shot(1), &cursor).unwrap()
    else {
        panic!()
    };
    assert_eq!(coordinator.bridge_path(token, &cursor).unwrap(), None);
    let mut chat = app("WeChat");
    chat.terminal_focus = Some(IdeFocus::Extension);
    assert_eq!(coordinator.bridge_path(token, &chat).unwrap(), None);
    cursor.terminal_focus = Some(IdeFocus::Extension);
    for stale in [
        ClipboardOwnershipToken {
            screenshot_id: SnapshotId(0),
            ..token
        },
        ClipboardOwnershipToken {
            generation: token.generation.next().unwrap(),
            ..token
        },
        ClipboardOwnershipToken {
            change_count: token.change_count + 1,
            ..token
        },
    ] {
        assert_eq!(coordinator.bridge_path(stale, &cursor).unwrap(), None);
        assert_eq!(coordinator.owned_native_image_path(stale).unwrap(), None);
    }
    assert!(!root.exists());
    let path = coordinator.bridge_path(token, &cursor).unwrap().unwrap();
    assert_eq!(fs::read(path).unwrap(), shot(1).png);
    assert_eq!(board.change_count().unwrap(), token.change_count);
    assert_projection(&board, false);
    let other = foreign(board.platform());
    board.write(&other, None).unwrap();
    assert_eq!(coordinator.bridge_path(token, &cursor).unwrap(), None);
    assert_eq!(coordinator.owned_native_image_path(token).unwrap(), None);
    assert_eq!(coordinator.ownership().unwrap(), None);
    assert_eq!(board.read().unwrap(), other);
}

#[test]
fn failed_path_removal_retries_only_while_the_original_generation_is_current() -> io::Result<()> {
    use std::{cell::Cell, rc::Rc};
    struct Busy {
        board: MemoryClipboard,
        fail_query: Rc<Cell<bool>>,
        fail_write: Rc<Cell<bool>>,
    }
    impl ClipboardBackend for Busy {
        fn platform(&self) -> Platform {
            self.board.platform()
        }
        fn read(&self) -> io::Result<ClipboardSnapshot> {
            self.board.read()
        }
        fn change_count(&self) -> io::Result<u64> {
            if self.fail_query.replace(false) {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            self.board.change_count()
        }
        fn write(
            &mut self,
            snapshot: &ClipboardSnapshot,
            expected: Option<u64>,
        ) -> io::Result<Option<u64>> {
            if self.fail_write.replace(false) {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            assert!(expected.is_some());
            self.board.write(snapshot, expected)
        }
    }
    let dir = tempdir()?;
    let mut peer = MemoryClipboard::new(Platform::Windows);
    let query = Rc::new(Cell::new(false));
    let write = Rc::new(Cell::new(false));
    let mut owner = SmartPasteCoordinator::new(
        Busy {
            board: peer.clone(),
            fail_query: query.clone(),
            fail_write: write.clone(),
        },
        TempPngStore::new(dir.path())?,
        Availability::Available,
        PathStyle::Native,
    );
    for failure in [&query, &write] {
        let PasteOutcome::Published(first) = owner.copy_screenshot(shot(1), &app("Ghostty"))?
        else {
            panic!()
        };
        failure.set(true);
        assert!(owner.on_foreground_changed(&app("Slack")).is_err());
        assert_projection(&peer, true);
        assert_eq!(peer.change_count()?, first.change_count);
        let second = owner.ownership()?.unwrap();
        assert_eq!(second.generation, first.generation.next().unwrap());
        assert_projection(&peer, false);

        owner.explicit_paste_path()?;
        failure.set(true);
        assert!(owner.copy_screenshot(shot(2), &app("Slack")).is_err());
        let PasteOutcome::Published(revoked) = owner.revoke_projection()? else {
            panic!()
        };
        assert_eq!(revoked.screenshot_id, first.screenshot_id);
        assert_projection(&peer, false);
        assert_eq!(owner.ownership()?, None);

        owner.copy_screenshot(shot(3), &app("Ghostty"))?;
        failure.set(true);
        assert!(owner.revoke_projection().is_err());
        let external = foreign(peer.platform());
        let count = peer.write(&external, None)?;
        assert_eq!(owner.ownership()?, None);
        assert_eq!(owner.revoke_projection()?, PasteOutcome::NotOwned);
        assert_eq!(Some(peer.change_count()?), count);
        assert_eq!(peer.read()?, external);
    }
    Ok(())
}
