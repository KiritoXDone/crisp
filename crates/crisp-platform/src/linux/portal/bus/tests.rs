use super::super::{Duration, MAX_PNG, open_png, session_bus};
use super::*;
use std::{
    os::unix::{fs::symlink, net::UnixStream},
    path::Path,
    thread,
};

const OWNER: &str = ":1.8";

fn send(peer: &mut UnixStream, reply: u32, sender: &str, path: &str, sig: &str, body: &[u8]) {
    frame(
        peer,
        if reply == 0 { 4 } else { 2 },
        reply,
        sender,
        path,
        sig,
        body,
    );
}

fn frame(
    peer: &mut UnixStream,
    kind: u8,
    reply: u32,
    sender: &str,
    path: &str,
    sig: &str,
    body: &[u8],
) {
    let mut data = vec![b'l', kind, 0, 1];
    data.extend((body.len() as u32).to_le_bytes());
    data.extend(99u32.to_le_bytes());
    data.extend([0; 4]);
    if reply != 0 {
        data.extend([5, 1, b'u', 0]);
        data.extend(reply.to_le_bytes());
        if kind == 3 {
            field(&mut data, 4, "org.freedesktop.DBus.Error.UnknownMethod");
        }
    } else {
        field(&mut data, 1, path);
        let (interface, member) = if sig == "ssv" {
            (SETTINGS, "SettingChanged")
        } else {
            (REQUEST, "Response")
        };
        field(&mut data, 2, interface);
        field(&mut data, 3, member);
    }
    field(&mut data, 7, sender);
    if !sig.is_empty() {
        field(&mut data, 8, sig);
    }
    let n = (data.len() - 16) as u32;
    data[12..16].copy_from_slice(&n.to_le_bytes());
    align(&mut data, 8);
    data.extend(body);
    for chunk in data.chunks(11) {
        peer.write_all(chunk).unwrap();
    }
}

fn probe() -> (Socket, UnixStream) {
    let (client, server) = UnixStream::pair().unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    (Socket::new(client, Duration::from_secs(2)).unwrap(), server)
}

fn hello(peer: &mut UnixStream) {
    let mut auth = vec![];
    while !auth.ends_with(b"\r\n") {
        let mut b = [0];
        peer.read_exact(&mut b).unwrap();
        auth.push(b[0]);
    }
    assert!(auth.starts_with(b"\0AUTH EXTERNAL "));
    peer.write_all(b"OK 0123456789abcdef0123456789abcdef\r\n")
        .unwrap();
    let mut begin = [0; 7];
    peer.read_exact(&mut begin).unwrap();
    assert_eq!(&begin, b"BEGIN\r\n");
    let hello = Message::read(peer).unwrap();
    assert_eq!(hello.interface, BUS);
    assert_eq!(hello.member, "Hello");
    send(peer, 1, BUS, "", "s", b"\x05\0\0\0:1.92\0");
}

fn handshake(peer: &mut UnixStream) {
    hello(peer);
    let get = Message::read(peer).unwrap();
    assert_eq!(get.path, ROOT);
    assert_eq!(get.member, "Get");
    assert_eq!(get.interface, "org.freedesktop.DBus.Properties");
    let mut args = Reader::new(&get.body);
    assert_eq!(args.string(false).unwrap(), SCREENSHOT);
    assert_eq!(args.string(false).unwrap(), "version");
    send(peer, 2, OWNER, "", "v", &[1, b'u', 0, 0, 2, 0, 0, 0]);
}

fn settings_request(peer: &mut UnixStream, subscribe: bool) {
    hello(peer);
    let sub = Message::read(peer).unwrap();
    assert_eq!(sub.interface, BUS);
    assert_eq!(sub.member, "AddMatch");
    let rule = Reader::new(&sub.body).string(false).unwrap();
    for filter in [
        "member='SettingChanged'",
        "arg0='org.gnome.desktop.wm.preferences'",
        "arg1='button-layout'",
    ] {
        assert!(rule.contains(filter), "{rule}");
    }
    if subscribe {
        send(peer, 2, BUS, "", "", &[]);
    } else {
        frame(peer, 3, 2, BUS, "", "", &[]);
    }
    let get = Message::read(peer).unwrap();
    assert_eq!(get.path, ROOT);
    assert_eq!(get.member, "ReadOne");
    assert_eq!(get.interface, "org.freedesktop.portal.Settings");
    assert_eq!(get.signature, "ss");
    let mut args = Reader::new(&get.body);
    assert_eq!(
        args.string(false).unwrap(),
        "org.gnome.desktop.wm.preferences"
    );
    assert_eq!(args.string(false).unwrap(), "button-layout");
}

#[test]
fn settings_observe_only_the_portal_owners_layout_without_probing_screenshot() {
    let (client, mut server) = probe();
    let mock = thread::spawn(move || {
        settings_request(&mut server, true);
        let mut initial = vec![];
        signature(&mut initial, "s");
        string(&mut initial, ":minimize,maximize,close");
        send(&mut server, 3, OWNER, "", "v", &initial);
        for (sender, path, namespace, key) in [
            (":1.7", ROOT, PREFERENCES, BUTTON_LAYOUT),
            (OWNER, "/other", PREFERENCES, BUTTON_LAYOUT),
            (OWNER, ROOT, "org.other", BUTTON_LAYOUT),
            (OWNER, ROOT, PREFERENCES, "other"),
            (OWNER, ROOT, PREFERENCES, BUTTON_LAYOUT),
        ] {
            let mut body = vec![];
            string(&mut body, namespace);
            string(&mut body, key);
            signature(&mut body, "s");
            string(&mut body, "close,minimize:maximize");
            send(&mut server, 0, sender, path, "ssv", &body);
        }
    });
    let mut layouts = Vec::new();
    let result = watch_layout(client, &mut |layout| layouts.push(layout.to_owned()));
    mock.join().unwrap();
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    assert_eq!(
        layouts,
        [":minimize,maximize,close", "close,minimize:maximize"]
    );
}

#[test]
fn legacy_settings_read_works_without_signals_and_missing_interfaces_return() {
    for missing in [false, true] {
        let (client, mut server) = probe();
        let mock = thread::spawn(move || {
            settings_request(&mut server, missing);
            frame(&mut server, 3, 3, OWNER, "", "", &[]);
            let old = Message::read(&mut server).unwrap();
            assert_eq!(old.interface, SETTINGS);
            assert_eq!(old.member, "Read");
            if missing {
                frame(&mut server, 3, 4, OWNER, "", "", &[]);
            } else {
                let mut body = vec![];
                signature(&mut body, "v");
                signature(&mut body, "s");
                string(&mut body, "close:");
                send(&mut server, 4, OWNER, "", "v", &body);
            }
            assert_eq!(server.read(&mut [0; 1]).unwrap(), 0);
        });
        let mut layouts = Vec::new();
        let result = watch_layout(client, &mut |layout| layouts.push(layout.to_owned()));
        mock.join().unwrap();
        if missing {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Unsupported);
            assert!(layouts.is_empty());
        } else {
            result.unwrap();
            assert_eq!(layouts, ["close:"]);
        }
    }
}

#[test]
fn layout_values_reject_bad_variants_truncation_and_extra_bytes() {
    let mut body = vec![];
    signature(&mut body, "s");
    string(&mut body, ":close");
    for n in 0..body.len() {
        assert!(layout_value(Reader::new(&body[..n])).is_err());
    }
    body.push(0);
    assert!(layout_value(Reader::new(&body)).is_err());
    body.pop();
    body[1] = b'u';
    assert!(layout_value(Reader::new(&body)).is_err());
}

#[test]
fn probing_only_reads_the_screenshot_interface_version() {
    let (client, mut server) = probe();
    let mock = thread::spawn(move || {
        handshake(&mut server);
        assert_eq!(server.read(&mut [0; 1]).unwrap(), 0);
    });
    drop(Portal::probe(client).unwrap());
    mock.join().unwrap();
}

#[test]
fn interactive_request_handles_early_response_and_ignores_wrong_owner_and_path() {
    for cancel in [true, false] {
        let (client, mut server) = probe();
        let mock = thread::spawn(move || {
            handshake(&mut server);
            let sub = Message::read(&mut server).unwrap();
            assert_eq!(sub.member, "AddMatch");
            let subscription = Reader::new(&sub.body).string(false).unwrap();
            send(&mut server, 3, BUS, "", "", &[]);
            let shot = Message::read(&mut server).unwrap();
            assert_eq!(shot.interface, SCREENSHOT);
            assert_eq!(shot.member, "Screenshot");
            assert_eq!(shot.signature, "sa{sv}");
            let mut r = Reader::new(&shot.body);
            assert_eq!(r.string(false).unwrap(), "");
            assert_eq!(r.u32().unwrap() as usize, shot.body.len() - 16);
            r.pos = 16;
            assert_eq!(r.string(false).unwrap(), "handle_token");
            assert_eq!(r.string(true).unwrap(), "s");
            let token = r.string(false).unwrap();
            assert!(token.starts_with("crisp_"));
            r.pos = r.pos.next_multiple_of(8);
            assert_eq!(r.string(false).unwrap(), "interactive");
            assert_eq!(r.string(true).unwrap(), "b");
            assert_eq!(r.u32().unwrap(), 1);
            let path = format!("{ROOT}/request/1_92/{token}");
            assert!(subscription.contains(&path));
            let mut handle = vec![];
            string(&mut handle, &path);
            let mut response = vec![0; 8];
            string(&mut response, "uri");
            signature(&mut response, "s");
            string(&mut response, "file:///tmp/Mock%20Shot.png");
            let len = (response.len() - 8) as u32;
            response[4..8].copy_from_slice(&len.to_le_bytes());
            if cancel {
                send(&mut server, 4, OWNER, "", "o", &handle);
                send(&mut server, 0, ":1.5", &path, "ua{sv}", &response);
                send(&mut server, 0, OWNER, ROOT, "ua{sv}", &response);
                send(
                    &mut server,
                    0,
                    OWNER,
                    &path,
                    "ua{sv}",
                    &[1, 0, 0, 0, 0, 0, 0, 0],
                );
            } else {
                send(&mut server, 0, OWNER, &path, "ua{sv}", &response);
                send(&mut server, 4, OWNER, "", "o", &handle);
            }
        });
        let uri = Portal::probe(client).unwrap().screenshot_uri();
        if cancel {
            assert_eq!(uri.unwrap_err().kind(), io::ErrorKind::Interrupted);
        } else {
            assert_eq!(uri.unwrap(), "file:///tmp/Mock%20Shot.png");
        }
        mock.join().unwrap();
    }
}

#[test]
fn bus_rejects_oversized_or_truncated_frames_and_limits_a_stalled_auth() {
    let mut fixed = [0; 16];
    fixed[0] = b'l';
    fixed[3] = 1;
    fixed[8] = 1;
    for index in [4, 12] {
        let mut bad = fixed;
        bad[index..index + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Message::read(&mut &bad[..]).is_err());
    }
    for n in 0..16 {
        assert!(Message::read(&mut &fixed[..n]).is_err());
    }
    let (mut client, _server) = probe();
    client.deadline = std::time::Instant::now() + Duration::from_millis(40);
    assert!(matches!(Portal::probe(client),Err(e) if e.kind()==io::ErrorKind::TimedOut));
}

#[test]
fn only_local_session_bus_addresses_are_supported() {
    assert_eq!(
        session_bus(Some("unix:path=/tmp/a%20b,guid=123"), None).unwrap(),
        (false, "/tmp/a b".into())
    );
    assert_eq!(
        session_bus(Some("unix:abstract=/tmp/dbus"), None).unwrap(),
        (true, "/tmp/dbus".into())
    );
    assert_eq!(
        session_bus(None, Some(Path::new("/run/user/501"))).unwrap(),
        (false, "/run/user/501/bus".into())
    );
    for addr in [
        "unix:path=relative",
        "unix:path=/tmp/%00",
        "tcp:host=localhost,port=4444",
    ] {
        assert!(session_bus(Some(addr), None).is_err());
    }
}

#[test]
fn portal_png_is_local_regular_bounded_and_opened_without_following_links() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shot 1.png");
    let uri = format!("file://{}/shot%201.png", dir.path().display());
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01".to_vec();
    png.resize(33, 0);
    std::fs::write(&path, &png).unwrap();
    let mut file = open_png(&uri).unwrap();
    let mut bytes = vec![];
    file.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, png);
    symlink(&path, dir.path().join("link.png")).unwrap();
    for bad in [
        "file://remote/foo.png",
        "https://host/image.png",
        "file:///tmp/%00.png",
        "file:///tmp/%99.png",
        "file:///tmp/%xz.png",
    ] {
        assert!(open_png(bad).is_err());
    }
    for suffix in [
        "link.png",
        "%2e/shot%201.png",
        "shot%201.png?x",
        "shot%201.png#x",
    ] {
        assert!(open_png(&format!("file://{}/{suffix}", dir.path().display())).is_err());
    }
    std::fs::write(&path, [0; 48]).unwrap();
    assert!(open_png(&uri).is_err());
    std::fs::write(&path, &png).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(MAX_PNG + 1)
        .unwrap();
    assert!(open_png(&uri).is_err());
}
