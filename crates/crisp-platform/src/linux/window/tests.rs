use super::*;
use std::{sync::mpsc, time::Duration};
use x11rb::wrapper::ConnectionExt as _;

#[test]
fn class_fallback_requires_an_exact_name() {
    for (class, expected) in [
        ("com.mitchellh.ghostty", "ghostty"),
        ("org.alacritty.Alacritty", "alacritty"),
        ("net.kovidgoyal.kitty", "kitty"),
        ("org.wezfurlong.wezterm", "wezterm"),
        ("Code", "Code"),
        ("Cursor", "Cursor"),
        ("Slack", "Slack"),
        ("Google-chrome", "Google-chrome"),
        ("Ghostty Chat", "Ghostty Chat"),
        ("chat/kitty", ""),
    ] {
        assert_eq!(identity(0, class.into()), expected);
    }
    let pid = std::process::id();
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap();
    assert_eq!(identity(pid, "ghostty".into()), comm.trim_end_matches('\n'));
}

fn child(c: &RustConnection, parent: Window, x: i16, y: i16, class: WindowClass) -> Window {
    let id = c.generate_id().unwrap();
    c.create_window(
        0,
        id,
        parent,
        x,
        y,
        64,
        64,
        0,
        class,
        0,
        &CreateWindowAux::new().override_redirect(1),
    )
    .unwrap()
    .check()
    .unwrap();
    c.map_window(id).unwrap().check().unwrap();
    id
}

#[test]
fn private_ewmh_tree_enumerates_and_reports_foreground_changes()
-> Result<(), Box<dyn std::error::Error>> {
    let Ok((c, screen)) = connect_x11() else {
        return Ok(());
    };
    let (observer, index) = connect_x11()?;
    let mut desktop = Desktop::new(observer, index)?;
    // Simulate a WM under a private off-screen parent. No changes to the
    // user's root properties, stacking order, or focus are necessary.
    let root = child(
        &c,
        c.setup().roots[screen].root,
        -512,
        -512,
        WindowClass::INPUT_OUTPUT,
    );
    desktop.root = root;
    let a = &desktop.atoms;
    let window = |parent, x, y| child(&c, parent, x, y, WindowClass::INPUT_OUTPUT);
    let bottom = window(root, -10, 2);
    let top = window(window(root, 20, 30), 3, 4);
    let hidden = window(root, 1, 1);
    let outside = window(root, 80, 0);
    let unmapped = window(root, 0, 0);
    let input = child(&c, root, 0, 0, WindowClass::INPUT_ONLY);
    let stale = c.generate_id()?;
    c.unmap_window(unmapped)?.check()?;
    let set = PropMode::REPLACE;
    c.change_property32(
        set,
        root,
        a._NET_CLIENT_LIST_STACKING,
        AtomEnum::WINDOW,
        &[bottom, hidden, top, outside, unmapped, input, stale],
    )?
    .check()?;
    c.change_property32(
        set,
        hidden,
        a._NET_WM_STATE,
        AtomEnum::ATOM,
        &[a._NET_WM_STATE_HIDDEN],
    )?
    .check()?;
    c.change_property32(
        set,
        bottom,
        a._NET_WM_PID,
        AtomEnum::CARDINAL,
        &[std::process::id()],
    )?
    .check()?;
    c.change_property8(set, bottom, AtomEnum::WM_NAME, AtomEnum::STRING, b"Caf\xe9")?
        .check()?;
    c.change_property8(
        set,
        bottom,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        b"instance\0\0",
    )?
    .check()?;
    c.change_property8(
        set,
        top,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        b"terminal\0Alacritty\0",
    )?
    .check()?;
    c.change_property8(set, top, AtomEnum::WM_NAME, AtomEnum::STRING, b"legacy")?
        .check()?;
    c.change_property8(set, top, a._NET_WM_NAME, a.UTF8_STRING, "截图".as_bytes())?
        .check()?;

    let screen = RectI32 {
        origin: PointI32::default(),
        size: SizeU32 {
            width: 64,
            height: 64,
        },
    };
    let windows = desktop.windows(&[screen])?;
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].id, u64::from(top));
    assert_eq!(windows[0].bounds.origin, PointI32 { x: 23, y: 34 });
    assert_eq!(windows[0].title, "截图");
    assert_eq!(windows[0].owner_name, "Alacritty");
    assert_eq!(windows[1].id, u64::from(bottom));
    assert_eq!(windows[1].bounds.origin.x, -10);
    assert_eq!(windows[1].title, "Café");
    assert_eq!(windows[1].owner_name, "instance");
    assert_eq!(windows[1].pid, std::process::id());

    let active = a._NET_ACTIVE_WINDOW;
    assert!(desktop.frontmost()?.is_none());
    let (tx, rx) = mpsc::channel();
    let watcher = desktop.watch(move |app| {
        let _ = tx.send(app);
    })?;
    c.change_property32(set, root, active, AtomEnum::WINDOW, &[top])?
        .check()?;
    let app = rx.recv_timeout(Duration::from_secs(2))?;
    assert_eq!(app.bundle_id_or_exe, "Alacritty");
    assert_eq!(app.title, "截图");
    c.delete_property(root, active)?.check()?;
    let unknown = rx.recv_timeout(Duration::from_secs(2))?;
    assert!(unknown.bundle_id_or_exe.is_empty());
    assert_eq!(unknown.pid, 0);
    drop(watcher);
    assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    Ok(())
}

#[test]
fn only_the_original_x11_client_receives_an_activation_request()
-> Result<(), Box<dyn std::error::Error>> {
    let Ok((c, screen)) = connect_x11() else {
        return Ok(());
    };
    let (observer, index) = connect_x11()?;
    let mut desktop = Desktop::new(observer, index)?;
    let root = child(
        &c,
        c.setup().roots[screen].root,
        -512,
        -512,
        WindowClass::INPUT_OUTPUT,
    );
    desktop.root = root;
    let client = child(&c, root, 0, 0, WindowClass::INPUT_OUTPUT);
    let active = desktop.atoms._NET_ACTIVE_WINDOW;
    let owner = desktop.atoms._NET_WM_PID;
    let pid = std::process::id();
    let set = PropMode::REPLACE;
    c.change_property32(set, root, active, AtomEnum::WINDOW, &[client])?
        .check()?;
    assert!(desktop.capture()?.is_none());
    let set_pid = |value| -> Result<(), ReplyError> {
        c.change_property32(set, client, owner, AtomEnum::CARDINAL, &[value])?
            .check()
    };
    set_pid(pid)?;
    let (app, mut target) = desktop.capture()?.unwrap();
    assert_eq!(app.pid, pid);
    assert_eq!(target.exe, std::env::current_exe()?);
    c.delete_property(root, active)?.check()?;

    // Act as the window manager on our own off-screen parent only.
    c.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_REDIRECT),
    )?
    .check()?;
    let missing = |target: &CapturedX11Focus, expected| {
        assert_eq!(
            desktop.restore(target, expected).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    };
    missing(&target, 0);
    set_pid(pid + 1)?;
    missing(&target, pid);
    set_pid(pid)?;
    target.started ^= 1;
    missing(&target, pid);
    target.started ^= 1;
    let original = std::mem::take(&mut target.exe);
    missing(&target, pid);
    target.exe = original;
    c.sync()?;
    assert!(c.poll_for_event()?.is_none());
    desktop.restore(&target, pid)?;
    c.sync()?;
    let Some(Event::ClientMessage(msg)) = c.poll_for_event()? else {
        panic!("missing activation request");
    };
    assert_eq!((msg.window, msg.type_, msg.format), (client, active, 32));
    assert_eq!(msg.data.as_data32(), [2, 0, 0, 0, 0]);
    c.destroy_window(client)?.check()?;
    missing(&target, pid);
    c.sync()?;
    assert!(c.poll_for_event()?.is_none());
    Ok(())
}
