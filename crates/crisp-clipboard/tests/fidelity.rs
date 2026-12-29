#![forbid(unsafe_code)]

use crisp_clipboard::*;
use crisp_core::{ClipboardExclusionFlags, PrivacyPolicy};

const BOTH: PrivacyPolicy = PrivacyPolicy {
    allow_history: true,
    allow_sync: true,
};

fn rep(platform: Platform, item: usize, name: &str, bytes: &[u8]) -> NativeRepresentation {
    NativeRepresentation::new(platform, item, name, payload(bytes).unwrap())
}

#[test]
fn windows_global_exclusion_overrides_both_independent_channel_markers() {
    let source = ForegroundAppIdentity::default();
    for bits in 0u8..32 {
        let mut snapshot = ClipboardSnapshot::default();
        if bits & 1 != 0 {
            snapshot.native.push(rep(
                Platform::Windows,
                0,
                "ExcludeClipboardContentFromMonitorProcessing",
                &[],
            ));
        }
        snapshot.native.extend([
            rep(
                Platform::Windows,
                0,
                "CanIncludeInClipboardHistory",
                &u32::from(bits & 2 == 0).to_le_bytes(),
            ),
            rep(
                Platform::Windows,
                1,
                "CanUploadToCloudClipboard",
                &u32::from(bits & 4 == 0).to_le_bytes(),
            ),
        ]);
        let base = PrivacyPolicy {
            allow_history: bits & 8 != 0,
            allow_sync: bits & 16 != 0,
        };
        assert_eq!(
            snapshot.exclusion_flags(),
            ClipboardExclusionFlags {
                exclude_history: bits & 3 != 0,
                exclude_sync: bits & 5 != 0,
                ..Default::default()
            }
        );
        assert_eq!(
            snapshot.privacy_policy(base, &source),
            PrivacyPolicy {
                allow_history: base.allow_history && bits & 3 == 0,
                allow_sync: base.allow_sync && bits & 5 == 0,
            }
        );
    }
}

#[test]
fn windows_exclusions_follow_case_insensitive_registration() {
    for (name, history, sync) in [
        ("excludeclipboardcontentfrommonitorprocessing", true, true),
        ("CANINCLUDEINCLIPBOARDHISTORY", true, false),
        ("CanUploadToCloudClipBoard", false, true),
    ] {
        let snapshot = ClipboardSnapshot {
            native: vec![rep(Platform::Windows, 0, name, &[0; 4])],
        };
        let flags = snapshot.exclusion_flags();
        assert_eq!((flags.exclude_history, flags.exclude_sync), (history, sync));
        assert_eq!(snapshot.native[0].format, name);
    }
}

#[test]
fn strict_platform_names_malformed_dwords_and_conflicting_items() {
    let mut snapshot = ClipboardSnapshot {
        native: vec![
            rep(Platform::X11, 0, "CanUploadToCloudClipboard", &[0; 4]),
            rep(Platform::Windows, 0, "org.nspasteboard.ConcealedType", &[]),
            rep(
                Platform::MacOs,
                0,
                "org.nspasteboard.ConcealedType.fake",
                &[],
            ),
        ],
    };
    assert_eq!(
        snapshot.exclusion_flags(),
        ClipboardExclusionFlags::default()
    );
    for malformed in [
        &[][..],
        b"1",
        &[0, 0, 0, 1],
        &[1, 0, 0, 0, 0],
        &[2, 0, 0, 0],
    ] {
        snapshot.native.push(rep(
            Platform::Windows,
            1,
            "CanUploadToCloudClipboard",
            malformed,
        ));
        snapshot.native.push(rep(
            Platform::Windows,
            2,
            "CanUploadToCloudClipboard",
            &1u32.to_le_bytes(),
        ));
        assert_eq!(
            snapshot.exclusion_flags(),
            ClipboardExclusionFlags {
                exclude_sync: true,
                ..Default::default()
            }
        );
        snapshot.native.truncate(3);
    }
}

#[test]
fn linux_password_hints_require_a_secret_value_and_survive_text_transforms() {
    for platform in [Platform::X11, Platform::Wayland] {
        for name in [
            "x-kde-passwordManagerHint",
            "application/x-kde-passwordManagerHint",
        ] {
            let mut snapshot = ClipboardSnapshot {
                native: vec![NativeRepresentation::plain_text(platform, "private")],
            };
            for value in [
                &b""[..],
                b"public",
                b"not secret",
                b"secrets",
                b"secret\0",
                b"\xff",
            ] {
                snapshot.native.push(rep(platform, 0, name, value));
                assert_eq!(
                    snapshot.exclusion_flags(),
                    ClipboardExclusionFlags::default()
                );
                assert_eq!(snapshot.privacy_policy(BOTH, &Default::default()), BOTH);
                snapshot.native.pop();
            }
            for value in [&b"secret"[..], b"\t SeCrEt\r\n", b"SECRET"] {
                snapshot.native.extend([
                    rep(platform, 0, name, b"public"),
                    rep(platform, 1, name, value),
                    rep(platform, 2, name, b"public"),
                ]);
                let plain = snapshot.with_plain_text(platform, "PRIVATE").unwrap();
                assert_eq!(plain.native[1..], [rep(platform, 0, name, value)]);
                for data in [&snapshot, &plain] {
                    assert!(data.exclusion_flags().concealed);
                    let policy = data.privacy_policy(BOTH, &Default::default());
                    assert!(!policy.allow_history && !policy.allow_sync);
                }
                assert!(
                    snapshot
                        .with_plain_text(Platform::MacOs, "PRIVATE")
                        .is_err()
                );
                snapshot.native.truncate(1);
            }
        }
    }
    let unrelated = ClipboardSnapshot {
        native: vec![
            rep(Platform::MacOs, 0, "x-kde-passwordManagerHint", b"secret"),
            rep(Platform::Windows, 0, "x-kde-passwordManagerHint", b"secret"),
            rep(
                Platform::X11,
                0,
                "x-kde-passwordManagerHint.fake",
                b"secret",
            ),
        ],
    };
    assert_eq!(unrelated.privacy_policy(BOTH, &Default::default()), BOTH);
}

#[test]
fn mac_markers_and_password_managers_suppress_both_channels() {
    for (i, marker) in ["ConcealedType", "TransientType", "AutoGeneratedType"]
        .iter()
        .enumerate()
    {
        let snapshot = ClipboardSnapshot {
            native: vec![
                rep(Platform::MacOs, 0, "public.utf8-plain-text", b"private"),
                rep(
                    Platform::MacOs,
                    1,
                    &format!("org.nspasteboard.{marker}"),
                    &[],
                ),
            ],
        };
        let flags = snapshot.exclusion_flags();
        assert_eq!(
            [flags.concealed, flags.transient, flags.auto_generated],
            [i == 0, i == 1, i == 2]
        );
        let policy = snapshot.privacy_policy(BOTH, &Default::default());
        assert!(!policy.allow_history && !policy.allow_sync);
    }
    let snapshot = ClipboardSnapshot::default();
    for executable in [
        "1Password",
        "Bitwarden.exe",
        r"C:\Apps\KeePassXC.exe",
        "Keychain Access.app",
        "/Applications/Passwords",
        "Dashlane",
        "LastPass",
        "Enpass",
        "Proton Pass",
    ] {
        let source = ForegroundAppIdentity {
            executable: executable.to_owned(),
            ..Default::default()
        };
        let policy = snapshot.privacy_policy(BOTH, &source);
        assert!(!policy.allow_history && !policy.allow_sync, "{executable}");
    }
    for id in [
        "com.1password.1password",
        "com.agilebits.onepassword7",
        "com.bitwarden.desktop",
        "org.keepassxc.KeePassXC",
        "com.apple.keychainaccess",
        "com.apple.Passwords",
    ] {
        let source = ForegroundAppIdentity {
            bundle_id: Some(id.to_owned()),
            ..Default::default()
        };
        let policy = snapshot.privacy_policy(BOTH, &source);
        assert!(!policy.allow_history && !policy.allow_sync, "{id}");
    }
    let source = ForegroundAppIdentity {
        window_title: "1Password".into(),
        ..Default::default()
    };
    assert_eq!(snapshot.privacy_policy(BOTH, &source), BOTH);
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

#[test]
fn native_plain_text_encodes_and_decodes_non_bmp_characters() {
    let text = "截图📷";
    for (platform, name) in [
        (Platform::MacOs, "public.utf8-plain-text"),
        (Platform::X11, "text/plain;charset=utf-8"),
        (Platform::Wayland, "text/plain;charset=utf-8"),
        (Platform::Windows, "CF_UNICODETEXT"),
    ] {
        let mut rep = NativeRepresentation::plain_text(platform, text);
        assert_eq!(rep.format, name);
        if platform == Platform::Windows {
            assert_eq!(rep.bytes, wide("截图📷\0"));
            rep.bytes = [rep.bytes.as_ref(), &[0, 216, 0]].concat().into();
        } else {
            assert_eq!(rep.bytes, text.as_bytes());
        }
        let snapshot = ClipboardSnapshot { native: vec![rep] };
        assert_eq!(snapshot.plain_text(&[]).unwrap().as_deref(), Some(text));
    }
}

#[test]
fn multi_format_native_bytes_order_and_transfer_survive_derivation() {
    let mut files = vec![0; 20];
    files[0] = 20;
    files[16] = 1;
    files.extend(wide("C:\\图.png\0D:\\📷.jpg\0\0"));
    let rtf = br"{\rtf1\ansi Hello}";
    let mut custom = rep(Platform::Windows, 1, "FileContents", &[0, 128, 255]);
    custom.transfer = Transfer::VirtualFile {
        descriptor_index: 1,
    };
    let snapshot = ClipboardSnapshot {
        native: vec![
            rep(Platform::Windows, 0, "CF_UNICODETEXT", &wide("截图📷\0")),
            rep(Platform::Windows, 0, "Rich Text Format", rtf),
            rep(Platform::Windows, 0, "CF_HDROP", &files),
            rep(
                Platform::Windows,
                0,
                "CF_DIBV5",
                &[124, 0, 0, 0, 25, 0, 0, 0, 254, 255, 255, 255],
            ),
            custom,
        ],
    };
    let mut board = MemoryClipboard::new(Platform::Windows);
    board.write(&snapshot, None).unwrap();
    let derived = board.read().unwrap().derive();
    assert_eq!(derived.len(), 2);
    assert_eq!(derived[0].plain_text.as_deref(), Some("截图📷"));
    assert_eq!(derived[0].rtf.as_deref(), Some(rtf.as_slice()));
    assert_eq!(derived[0].file_paths, ["C:\\图.png", "D:\\📷.jpg"]);
    assert_eq!(derived[0].searchable_text, "截图📷\nC:\\图.png\nD:\\📷.jpg");
    assert_eq!(derived[0].images[0].dimensions, Some((25, 2)));
    assert_eq!(board.read().unwrap(), snapshot);
}

#[test]
fn cf_html_byte_offsets_and_html_fallback_are_checked() {
    let fragment = "<b>截图 &amp; 📷</b>";
    let header = |start: usize, end: usize| {
        format!("Version:1.0\r\nStartFragment:{start:010}\r\nEndFragment:{end:010}\r\n<html>前")
    };
    let start = header(0, 0).len();
    let html = format!(
        "{}{fragment}</html>\0",
        header(start, start + fragment.len())
    );
    let snapshot = ClipboardSnapshot {
        native: vec![
            rep(Platform::Windows, 0, "HTML Format", html.as_bytes()),
            rep(
                Platform::MacOs,
                1,
                "public.html",
                b"before<!--StartFragment-->ok<!--EndFragment-->after",
            ),
            rep(
                Platform::X11,
                2,
                "text/uri-list",
                b"# files\r\nfile:///tmp/a%20b.png\r\nfile://remote/bad\r\nfile://localhost/tmp/c",
            ),
        ],
    };
    let derived = snapshot.derive();
    assert_eq!(derived[0].html_fragment.as_deref(), Some(fragment));
    assert_eq!(derived[0].searchable_text, "截图 & 📷");
    assert_eq!(derived[1].plain_text.as_deref(), Some("ok"));
    assert_eq!(
        snapshot
            .plain_text(&[Transform::Uppercase])
            .unwrap()
            .as_deref(),
        Some("截图 & 📷\nOK")
    );
    assert_eq!(derived[2].file_paths, ["/tmp/a b.png", "/tmp/c"]);
    for bad in [
        header(start - 1, start),
        header(start, 1),
        header(start, usize::MAX),
    ] {
        let snapshot = ClipboardSnapshot {
            native: vec![
                rep(Platform::Windows, 0, "HTML Format", bad.as_bytes()),
                rep(Platform::Windows, 0, "CF_UNICODETEXT", &[0, 216]),
                rep(Platform::Windows, 0, "CF_HDROP", &[255; 18]),
            ],
        };
        let derived = snapshot.derive();
        assert_eq!(derived[0], DerivedRepresentation::default());
    }
}

#[test]
fn text_transform_pipeline_and_invalid_inputs() {
    use Transform::*;
    assert_eq!(
        transform(
            " <div>图&amp;A<script>x</script><br>B</div> ",
            &[StripHtml, Trim, Lowercase]
        )
        .unwrap(),
        "图&a\nb"
    );
    assert_eq!(transform("straße", &[Uppercase]).unwrap(), "STRASSE");
    let json = r#"{"z":[1,2],"a":123456789012345678901234567890}"#;
    let pretty = transform(json, &[JsonPretty]).unwrap();
    assert!(pretty.contains('\n'));
    assert_eq!(transform(&pretty, &[JsonMinify]).unwrap(), json);
    assert_eq!(transform("a+b /~", &[UrlEncode]).unwrap(), "a%2Bb%20%2F~");
    assert_eq!(transform("hello", &[Base64Encode]).unwrap(), "aGVsbG8=");
    assert_eq!(
        transform(
            "  剪贴板 📷  ",
            &[Trim, UrlEncode, Base64Encode, Base64Decode, UrlDecode]
        )
        .unwrap(),
        "剪贴板 📷"
    );
    for (s, step) in [
        ("bad", JsonPretty),
        ("%", UrlDecode),
        ("%0g", UrlDecode),
        ("%FF", UrlDecode),
        ("***", Base64Decode),
        ("/w==", Base64Decode),
    ] {
        assert!(transform(s, &[step]).is_err());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn private_appkit_multi_item_roundtrip_and_concealment() {
    use crisp_clipboard::macos::MacPasteboard;
    let mut board = MacPasteboard::unique();
    let observer = MacPasteboard::named(&board.name());
    let rep = |i, name, bytes| {
        NativeRepresentation::new(Platform::MacOs, i, name, Bytes::from_static(bytes))
    };
    let snapshot = ClipboardSnapshot {
        native: vec![
            rep(0, "public.utf8-plain-text", "剪贴板".as_bytes()),
            rep(0, "public.html", "<b>剪贴板</b>".as_bytes()),
            rep(1, "org.example.binary", &[0, 255, 5]),
            rep(1, "org.nspasteboard.ConcealedType", &[]),
        ],
    };
    let before = observer.change_count().unwrap();
    let count = board.write(&snapshot, Some(before)).unwrap().unwrap();
    assert_ne!(before, count);
    assert_eq!(observer.change_count().unwrap(), count);
    let read = observer.read().unwrap();
    assert_eq!(read, snapshot);
    assert!(read.exclusion_flags().concealed);
    assert_eq!(
        board
            .write(&ClipboardSnapshot::default(), Some(before))
            .unwrap(),
        None
    );
    let mut invalid = snapshot.clone();
    invalid.native[0].item_index = 99;
    assert!(board.write(&invalid, Some(count)).is_err());
    assert_eq!(observer.change_count().unwrap(), count);
    assert_eq!(observer.read().unwrap(), snapshot);
}

#[test]
fn plain_and_transformed_writes_keep_only_text_and_explicit_privacy_markers() {
    for (platform, name) in [
        (
            Platform::Windows,
            "ExcludeClipboardContentFromMonitorProcessing",
        ),
        (Platform::Windows, "CANINCLUDEINCLIPBOARDHISTORY"),
        (Platform::Windows, "CanUploadToCloudClipboard"),
        (Platform::MacOs, "org.nspasteboard.ConcealedType"),
        (Platform::MacOs, "org.nspasteboard.TransientType"),
        (Platform::MacOs, "org.nspasteboard.AutoGeneratedType"),
    ] {
        let original = ClipboardSnapshot {
            native: vec![
                NativeRepresentation::plain_text(platform, "private"),
                rep(platform, 0, "text/html", b"rich"),
                rep(platform, 1, name, &[0; 4]),
                rep(platform, 2, name, &1u32.to_le_bytes()),
            ],
        };
        let text = original
            .plain_text(&[Transform::Uppercase])
            .unwrap()
            .unwrap();
        let result = original.with_plain_text(platform, &text).unwrap();
        assert_eq!(result.native.len(), 2);
        assert_eq!(
            result.native[0],
            NativeRepresentation::plain_text(platform, "PRIVATE")
        );
        assert_eq!(result.native[1], rep(platform, 0, name, &[0; 4]));
        assert_eq!(result.exclusion_flags(), original.exclusion_flags());
        assert!(original.with_plain_text(Platform::X11, &text).is_err());
    }
}
