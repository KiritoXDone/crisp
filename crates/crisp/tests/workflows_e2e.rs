#![forbid(unsafe_code)]
#![cfg(target_os = "macos")]

use crisp_clipboard::{
    Bytes, ClipboardBackend, ClipboardSnapshot, NativeRepresentation, Platform,
    macos::MacPasteboard,
};
use serde_json::Value;
use std::{
    os::unix::fs::PermissionsExt,
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

const BIN: &str = env!("CARGO_BIN_EXE_crisp");

#[track_caller]
fn until(mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(10), "timed out");
        thread::sleep(Duration::from_millis(25));
    }
}

struct Agent {
    child: Child,
    board: MacPasteboard,
    dir: tempfile::TempDir,
}

impl Agent {
    fn start() -> Self {
        Self::with_options(&[])
    }
    fn with_options(options: &[&str]) -> Self {
        Self::configured(options, |_| {})
    }
    fn configured(options: &[&str], configure: impl FnOnce(&mut Command)) -> Self {
        let dir = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap();
        let board = MacPasteboard::unique();
        let mut command = Command::new(BIN);
        command
            .args(["agent", "--warm-idle-ms", "1800"])
            .args(options)
            .env("CRISP_VAULT_PASSPHRASE", "temporary test credential")
            .env_remove("CRISP_VAULT_PASSPHRASE_FILE")
            .env("CRISP_TRANSLATE_PROVIDER", "glossary")
            .env_remove("CRISP_TRANSLATE_ENDPOINT")
            .env_remove("CRISP_TRANSLATE_MODEL")
            .env_remove("CRISP_SYNC_BIND_ADDRS")
            .env("CRISP_SYNC_BIND", "127.0.0.1:0")
            .env("CRISP_SYNC_DISCOVERY", "0")
            .env("CRISP_SYNC_TAILSCALE", "0")
            .env("PATH", "/usr/bin:/bin")
            .env("CRISP_RUNTIME_DIR", dir.path())
            .env_remove("CRISP_DATA_DIR")
            .env_remove("CRISP_NO_CLIPBOARD")
            .env("CRISP_PASTEBOARD_NAME", board.name());
        configure(&mut command);
        let child = command.spawn().unwrap();
        let mut me = Self { child, board, dir };
        until(|| {
            assert!(me.child.try_wait().unwrap().is_none());
            me.command(&["ping"]).output().unwrap().status.success()
        });
        assert!(!me.dir.path().join("data/history.sqlite3").exists());
        me
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.args(args)
            .env("CRISP_RUNTIME_DIR", self.dir.path())
            .env_remove("CRISP_DATA_DIR")
            .env("CRISP_PASTEBOARD_NAME", self.board.name());
        cmd
    }

    fn restart(&mut self, options: &[&str]) {
        self.restart_with(options, |_| {});
    }
    fn restart_with(&mut self, options: &[&str], configure: impl FnOnce(&mut Command)) {
        self.run(&["shutdown"]);
        assert!(self.child.wait().unwrap().success());
        let mut command = self.command(&["agent"]);
        command.args(options).env_remove("CRISP_NO_CLIPBOARD");
        configure(&mut command);
        self.child = command.spawn().unwrap();
        until(|| {
            assert!(self.child.try_wait().unwrap().is_none());
            self.command(&["ping"]).output().unwrap().status.success()
        });
    }

    fn run(&self, args: &[&str]) -> String {
        let out = self.command(args).output().unwrap();
        assert!(out.status.success(), "{args:?} {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.run(args)).unwrap()
    }

    fn request(&self, message: crisp_ipc::Message) -> crisp_ipc::Message {
        use crisp_ipc::{Channel, Frame};
        let stream = Channel::connect(self.dir.path().join("agent.sock")).unwrap();
        let request = Frame {
            request_id: 1,
            session_id: crisp_core::SessionId(0),
            message,
        };
        request.write(&stream).unwrap();
        let reply =
            crisp_ipc::read_until(&stream, Instant::now() + Duration::from_secs(10)).unwrap();
        assert_eq!(reply.request_id, request.request_id);
        assert_eq!(reply.session_id, request.session_id);
        reply.message
    }

    #[track_caller]
    fn fails(&self, args: &[&str]) -> String {
        let out = self.command(args).output().unwrap();
        assert!(
            !out.status.success() && out.stdout.is_empty(),
            "{args:?} {out:?}"
        );
        String::from_utf8(out.stderr).unwrap()
    }

    fn copy(&mut self, text: &str, concealed: bool) {
        let rep = |name: &str, data: &str| {
            NativeRepresentation::new(
                Platform::MacOs,
                0,
                name,
                Bytes::copy_from_slice(data.as_bytes()),
            )
        };
        let mut native = vec![
            rep("public.utf8-plain-text", text),
            rep("public.html", &format!("<b>{text}</b>")),
        ];
        if concealed {
            native.push(rep("org.nspasteboard.ConcealedType", "1"))
        }
        assert!(
            self.board
                .write(&ClipboardSnapshot { native }, None)
                .unwrap()
                .is_some()
        );
    }

    fn seed(&mut self) {
        self.copy("微信截图 RustExample", false);
        until(|| self.json(&["clip", "status"])["total_events"] == 1);
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.command(&["shutdown"]).output();
        for _ in 0..100 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn png(path: &std::path::Path) {
    png_size(path, 320, 240);
}

fn png_size(path: &std::path::Path, width: u32, height: u32) {
    let file = std::fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&vec![255; (width * height * 4) as usize])
        .unwrap();
    writer.finish().unwrap();
}

#[test]
fn agent_start_does_not_open_existing_history() {
    let mut a = Agent::start();
    let database = a.dir.path().join("data/history.sqlite3");
    std::fs::write(&database, b"unreadable history fixture").unwrap();
    a.restart(&[]);
    assert!(
        !a.command(&["clip", "list"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn preferences_survive_restart_without_starting_ui_or_history() {
    use std::fs;
    let options = ["--no-clipboard"];
    let mut a = Agent::with_options(&options);
    let data = a.dir.path().join("data");
    let path = data.join("ui_prefs.json");
    assert!(!path.exists());
    assert_eq!(a.json(&["prefs"])["theme"], "System");
    assert!(!path.exists());
    let prefs = a.json(&["prefs", "--theme", "dark", "--cards", "--hide-tool", "Pen"]);
    assert_eq!(
        prefs,
        serde_json::json!({
            "theme": "Dark", "history_card_layout": true, "hidden_tools": ["pen"], "language": "System"
        })
    );
    let saved = fs::read(&path).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&saved).unwrap(), prefs);
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
    assert!(a.run(&["status"]).contains("ui_pid=0"));
    a.restart(&options);
    assert_eq!(a.json(&["prefs"]), prefs);
    let changed = a.json(&[
        "prefs",
        "--theme",
        "distant-hills",
        "--lang",
        "zh",
        "--list",
        "--hide-tool",
        "pen",
        "--hide-tool",
        "Blur",
    ]);
    assert_eq!(
        changed,
        serde_json::json!({
            "theme": "DistantHills", "history_card_layout": false, "hidden_tools": ["pen", "blur"], "language": "ZhCn"
        })
    );
    a.fails(&["prefs", "--theme", "neon"]);
    a.fails(&["prefs", "--theme", "rice-paper", "--lang", "fr"]);
    a.fails(&["prefs", "--hide-tool", "Select"]);
    assert_eq!(a.json(&["prefs"]), changed);
    let manual = a.json(&["prefs", "--snap", "off"]);
    assert_eq!(manual["controls"]["snap_mode"], "Off");
    a.restart(&options);
    assert_eq!(a.json(&["prefs"]), manual);
    // A legacy settings file with other controls but no snap mode stays
    // readable. Editing one setting must preserve the existing keymap.
    let mut legacy = manual;
    legacy["controls"]
        .as_object_mut()
        .unwrap()
        .remove("snap_mode");
    legacy["controls"]["shortcuts"] = serde_json::json!([["capture.copy", "f7"]]);
    fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert_eq!(a.json(&["prefs"]), legacy);
    let window = a.json(&["prefs", "--snap", "window"]);
    assert_eq!(window["controls"]["snap_mode"], "Window");
    assert_eq!(
        window["controls"]["shortcuts"],
        legacy["controls"]["shortcuts"]
    );
    assert_eq!(a.json(&["prefs", "--snap", "smart"]), legacy);
    fs::write(&path, b"invalid JSON at boot").unwrap();
    a.restart(&options);
    assert!(a.run(&["status"]).contains("ui_pid=0"));
    fs::write(&path, saved).unwrap();
    assert_eq!(a.json(&["prefs"]), prefs);
    assert!(!data.join("history.sqlite3").exists());
    assert!(!data.join("writer.lock").exists());
    let opened = a.run(&["pin", "--file", path.to_str().unwrap()]);
    assert_eq!(a.json(&["prefs", "--theme", "light"])["theme"], "Light");
    a.run(&[
        "pin",
        "--close",
        opened.trim().strip_prefix("pin_id=").unwrap(),
    ]);
    assert!(!data.join("history.sqlite3").exists());
}

#[test]
fn organization_rules_and_queue_over_ipc() {
    let mut a = Agent::start();
    a.json(&[
        "clip",
        "rules",
        "set",
        "note",
        "copy",
        "*截图*",
        "tag:notes|folder:Shots",
    ]);
    a.copy("微信截图 secret", true);
    thread::sleep(Duration::from_millis(240));
    assert_eq!(a.json(&["clip", "status"])["total_events"], 0);
    a.seed();
    assert_eq!(a.json(&["clip", "folders"])["Folders"][0]["name"], "Shots");
    assert_eq!(
        a.json(&["clip", "folders", "create", "sub", "1"])["Folders"][1]["parent_id"],
        1
    );
    a.run(&["clip", "folders", "move", "1", "2"]);
    a.run(&["clip", "tags", "add", "1", "test"]);
    assert_eq!(
        a.json(&["clip", "list", "--folder", "2", "--tag", "test"])["hits"][0]["event_id"],
        1
    );
    a.run(&["clip", "tags", "remove", "1", "test"]);
    assert_eq!(
        a.json(&["clip", "list", "--tag", "test"])["hits"],
        serde_json::json!([])
    );
    assert_eq!(
        a.json(&["clip", "list", "--tag", "notes"])["hits"][0]["event_id"],
        1
    );
    a.run(&["clip", "folders", "delete", "2"]);
    assert_eq!(
        a.json(&["clip", "snippets", "set", "1", "wx"])["Snippets"][0]["shortcut"],
        "wx"
    );
    assert_eq!(a.json(&["clip", "snippets"])["Snippets"][0]["event_id"], 1);
    a.run(&["clip", "snippets", "remove", "1"]);
    assert_eq!(
        a.json(&["clip", "semantic", "微信截图 RustExample"])["SemanticHits"][0]["event_id"],
        1
    );
    assert_eq!(
        a.json(&["clip", "timeline", "1"])["Timeline"][0]["origin"],
        "Clipboard"
    );
    assert_eq!(
        a.json(&["clip", "formats", "1"])["Formats"][1]["format_name"],
        "public.html"
    );
    a.copy("second", false);
    until(|| a.json(&["clip", "status"])["total_events"] == 2);
    for id in ["1", "1", "2", "1"] {
        a.run(&["clip", "queue", "enqueue", id]);
    }
    a.run(&["clip", "paste", "1"]);
    let generation = a.board.change_count().unwrap();
    a.restart_with(&[], |command| {
        command.env("CRISP_NO_CLIPBOARD", "1");
    });
    a.fails(&["clip", "queue", "pop"]);
    assert_eq!(a.board.change_count().unwrap(), generation);
    assert_eq!(
        a.json(&["clip", "queue"])["Queue"],
        serde_json::json!([1, 1, 2, 1])
    );
    a.restart(&[]);
    assert_eq!(a.json(&["clip", "queue", "pop"])["QueueNext"], 1);
    assert_ne!(a.board.change_count().unwrap(), generation);
    assert_eq!(
        a.json(&["clip", "queue"])["Queue"],
        serde_json::json!([1, 2, 1])
    );
    assert_eq!(a.json(&["clip", "queue", "pop"])["QueueNext"], 1);
    assert_eq!(a.board.read().unwrap().native.len(), 2);
    a.run(&["clip", "rules", "set", "caps", "paste", "*", "uppercase"]);
    assert_eq!(a.json(&["clip", "queue", "next"])["QueueNext"], 2);
    assert_eq!(
        a.board.read().unwrap().plain_text(&[]).unwrap().unwrap(),
        "SECOND"
    );
    a.run(&["clip", "rules", "remove", "caps"]);
    assert_eq!(
        a.json(&["clip", "rules"])["ActionRules"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    a.run(&["clip", "queue", "clear"]);
    let generation = a.board.change_count().unwrap();
    assert!(a.json(&["clip", "queue", "pop"])["QueueNext"].is_null());
    assert_eq!(a.board.change_count().unwrap(), generation);
}

#[test]
fn every_transform_preserves_the_source() {
    let mut a = Agent::start();
    for (index, (kind, input, expected)) in [
        ("trim", "  Hello  ", "Hello"),
        ("plain-text", "<b>Hi</b>", "Hi"),
        ("json-pretty", r#"{"a":1}"#, "{\n  \"a\": 1\n}"),
        ("json-minify", "[ 1 ]", "[1]"),
        ("url-encode", "a b", "a%20b"),
        ("url-decode", "a%20b", "a b"),
        ("base64-encode", "abc", "YWJj"),
        ("base64-decode", "YWJj", "abc"),
        ("uppercase", "aB", "AB"),
        ("lowercase", "aB", "ab"),
        ("title-case", "hEllO you", "Hello You"),
    ]
    .into_iter()
    .enumerate()
    {
        a.copy(input, false);
        until(|| a.json(&["clip", "status"])["total_events"] == index + 1);
        assert_eq!(
            a.json(&["clip", "transform", &(index + 1).to_string(), kind])["Transformed"]["preview"],
            expected
        );
        assert_eq!(
            a.board.read().unwrap().plain_text(&[]).unwrap().unwrap(),
            input
        );
    }
}

#[test]
fn owned_path_never_reprojects_and_foreign_copy_revokes_it() {
    let mut a = Agent::start();
    let args = ["clip", "path", "--json"];
    assert!(!a.command(&args).output().unwrap().status.success());
    let file = a.dir.path().join("image.png");
    png(&file);
    a.run(&[
        "capture",
        "--file",
        file.to_str().unwrap(),
        "--action",
        "copy",
    ]);
    let before = a.board.change_count().unwrap();
    let v = a.json(&args);
    assert_eq!(v.as_object().unwrap().len(), 1);
    let path = std::path::Path::new(v["path"].as_str().unwrap());
    assert!(path.is_absolute() && path.is_file() && path.starts_with(a.dir.path()));
    // Exercise the actual extension and child CLI when Node is installed.
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .unwrap();
    let provider = Command::new("node")
        .current_dir(repo_root)
        .args([
            "-e",
            r#"
            const { CliPathProvider } = require("./tools/vscode/extension.js");
            new CliPathProvider(process.argv[1]).providePath().then(path => {
                if (!path) process.exitCode = 1;
                else process.stdout.write(path);
            });
        "#,
            BIN,
        ])
        .env("CRISP_RUNTIME_DIR", a.dir.path())
        .env_remove("CRISP_DATA_DIR")
        .env("CRISP_PASTEBOARD_NAME", a.board.name())
        .output();
    match provider {
        Ok(out) => {
            assert!(out.status.success(), "{out:?}");
            assert_eq!(out.stdout, path.as_os_str().as_encoded_bytes());
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => eprintln!("Node unavailable"),
        Err(e) => panic!("extension launch failed: {e}"),
    }
    assert_eq!(a.board.change_count().unwrap(), before);
    assert_eq!(
        std::fs::read(path).unwrap(),
        a.board.read().unwrap().native[0].bytes
    );
    a.copy("foreign", false);
    let out = a.command(&args).output().unwrap();
    assert!(!out.status.success() && out.stdout.is_empty());
}

#[test]
fn vault_uses_a_separate_encrypted_directory() {
    let mut a = Agent::with_options(&["--vault"]);
    let text = "private phrase ".repeat(1600);
    a.copy(&text, false);
    until(|| a.json(&["clip", "status"])["total_events"] == 1);
    a.run(&["clip", "paste", "1"]);
    assert_eq!(
        a.board.read().unwrap().plain_text(&[]).unwrap().unwrap(),
        text
    );
    assert!(a.dir.path().join("data/vault/vault.meta").exists());
    assert!(!a.dir.path().join("data/history.sqlite3").exists());
}

#[cfg(feature = "vision")]
#[test]
fn worker_translates_prose_and_preserves_code_and_renders_svg() {
    let a = Agent::start();
    let text = "Hello screenshot\n~~~rust\nlet hello = 1;\n~~~\nSave my_file";
    let result = a.json(&["translate", "zh", text, "--side-by-side"]);
    let markdown = result["markdown"].as_str().unwrap();
    assert!(
        markdown.contains("你好 截图")
            && markdown.contains("let hello = 1;")
            && markdown.contains("保存 my_file"),
        "{result}"
    );
    assert_eq!(
        a.json(&["translate", "en", "复制"])["blocks"][0]["translated"],
        "copy"
    );
    let math = a.json(&["math", "x² + y² = z²", "--svg"]);
    assert!(
        math["expressions"][0]["latex"]
            .as_str()
            .unwrap()
            .contains("x^2 + y^2 = z^2")
    );
    assert!(math["svg"][0].as_str().unwrap().starts_with("<svg "));
    assert_eq!(
        a.json(&["math", "x² + y² = z²"])["expressions"],
        math["expressions"]
    );
    assert!(a.run(&["status"]).contains("leases=0"));
    assert!(
        a.command(&["translate", "fr", "hello"])
            .output()
            .unwrap()
            .status
            .code()
            != Some(0)
    );
}

fn dimensions(path: &std::path::Path) -> (u32, u32) {
    let file = std::fs::File::open(path).unwrap();
    let reader = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .unwrap();
    (reader.info().width, reader.info().height)
}

fn check_pdf(path: &std::path::Path, pages: usize) -> String {
    let bytes = std::fs::read(path).unwrap();
    assert!(bytes.starts_with(b"%PDF-1.4\n"));
    assert!(bytes.ends_with(b"%%EOF\n"));
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains(&format!("/Count {pages} ")));
    assert_eq!(text.matches("/Type /Page ").count(), pages);
    let offset: usize = text.lines().rev().nth(1).unwrap().parse().unwrap();
    let xref = std::str::from_utf8(&bytes[offset..]).unwrap();
    assert!(xref.starts_with("xref\n"));
    for (i, line) in xref
        .lines()
        .skip(3)
        .take_while(|line| line.ends_with(" n "))
        .enumerate()
    {
        let start: usize = line[..10].parse().unwrap();
        assert!(bytes[start..].starts_with(format!("{} 0 obj\n", i + 1).as_bytes()));
    }
    text.into_owned()
}

#[test]
fn pdf_merges_or_splits_pngs_without_replacing_files() {
    use std::{fs, os::unix::fs::symlink};
    let a = Agent::start();
    let root = a.dir.path();
    let first = root.join("one.png");
    let tall = root.join("tall.png");
    png(&first);
    png_size(&tall, 80, 501);
    let (first, tall) = (first.to_str().unwrap(), tall.to_str().unwrap());
    let merged = root.join("merged.pdf");
    let output = merged.to_str().unwrap();
    let args = ["pdf", output, "--page", "a4", first, tall];
    assert_eq!(a.json(&args)["saved_path"], output);
    let pdf = check_pdf(&merged, 2);
    assert_eq!(
        pdf.matches("/MediaBox [0 0 595.280000 841.890000]").count(),
        2
    );
    assert!(
        pdf.find("/Width 320 /Height 240").unwrap() < pdf.find("/Width 80 /Height 501").unwrap()
    );
    let split = root.join("split.pdf");
    let path = split.to_str().unwrap();
    a.run(&[
        "pdf",
        path,
        "--split-height",
        "200",
        "--page",
        "letter",
        tall,
    ]);
    let pdf = check_pdf(&split, 3);
    assert_eq!(pdf.matches("/Height 200 ").count(), 2);
    assert!(pdf.contains("/Height 101 "));
    assert_eq!(
        pdf.matches("/MediaBox [0 0 612.000000 792.000000]").count(),
        3
    );

    let original = fs::read(&merged).unwrap();
    assert!(
        !a.command(&["pdf", output, first])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(fs::read(&merged).unwrap(), original);
    let trap = root.join("trap.pdf");
    let missing = root.join("must-stay-missing");
    symlink(&missing, &trap).unwrap();
    assert!(
        !a.command(&["pdf", trap.to_str().unwrap(), first])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(trap.is_symlink() && !missing.exists());
    fs::remove_file(&trap).unwrap();
    for invalid in [
        vec!["--split-height", "10", first, tall],
        vec![first, output],
    ] {
        assert!(
            !a.command(&["pdf", trap.to_str().unwrap()])
                .args(invalid)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(!trap.exists());
    }
}

#[test]
fn batch_export_scales_each_input_and_stages_before_publishing() {
    use std::fs;
    let a = Agent::start();
    let input = a.dir.path().join("source.png");
    let small = a.dir.path().join("small.png");
    png(&input);
    png_size(&small, 40, 24);
    let (input, small) = (input.to_str().unwrap(), small.to_str().unwrap());
    let out = a.dir.path().join("output");
    let dir = out.to_str().unwrap();
    let args = ["batch-export", dir, "--scale-percent", "50", input, small];
    assert_eq!(a.json(&args)["saved_path"], dir);
    let first = out.join("batch-0001.png");
    let second = out.join("batch-0002.png");
    assert_eq!(dimensions(&first), (160, 120));
    assert_eq!(dimensions(&second), (20, 12));
    let bytes = fs::read(&first).unwrap();
    let mut reader = png::Decoder::new(std::io::Cursor::new(&bytes))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut pixels).unwrap();
    reader.finish().unwrap();
    assert!(pixels.iter().all(|&v| v == 255));
    a.fails(&args);
    assert_eq!(fs::read(&first).unwrap(), bytes);
    fs::remove_file(&first).unwrap();
    fs::remove_file(&second).unwrap();
    a.fails(&["batch-export", dir, "--scale-percent", "101", input]);
    a.fails(&["batch-export", dir, input, "does-not-exist.png"]);
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
    a.run(&["batch-export", dir, "--max-dim", "80", input, small]);
    assert_eq!(dimensions(&first), (80, 60));
    assert_eq!(dimensions(&second), (40, 24));
}

#[test]
fn studio_layouts_and_split_match_physical_dimensions() {
    let a = Agent::start();
    let input = a.dir.path().join("in.png");
    png(&input);
    let path = input.to_str().unwrap();
    for (i, (layout, expected)) in [
        ("horizontal", (960, 240)),
        ("grid", (640, 480)),
        ("bento", (480, 240)),
        ("v;gap=5;padding=10;radius=6;backdrop=Sunset", (340, 750)),
    ]
    .into_iter()
    .enumerate()
    {
        let output = a.dir.path().join(format!("{i}.png"));
        let args = [
            "collage",
            layout,
            output.to_str().unwrap(),
            path,
            path,
            path,
        ];
        a.run(&args);
        assert_eq!(dimensions(&output), expected);
        assert!(!a.command(&args).output().unwrap().status.success());
    }
    let dir = a.dir.path().join("slices");
    a.run(&["split", path, "3", "vertical", dir.to_str().unwrap()]);
    for (n, width) in [(1, 107), (2, 107), (3, 106)] {
        assert_eq!(
            dimensions(&dir.join(format!("slice-{n:04}.png"))),
            (width, 240)
        );
    }
}

#[test]
fn chosen_png_destination_survives_the_ui_agent_round_trip() {
    use crisp_ipc::{CaptureCommitAction, Message};
    let agent = Agent::start();
    let source = agent.dir.path().join("source.png");
    png_size(&source, 173, 108);
    let output = agent.dir.path().join("截图 1.png");
    let save = |dest: &std::path::Path| {
        agent.request(Message::ImportPng {
            path: source.to_str().unwrap().into(),
            action: CaptureCommitAction::SavePng(Some(dest.to_str().unwrap().into())),
        })
    };
    // Submit each new import immediately, with no sleep or status barrier
    // between a successful reply and reuse of the interactive host.
    let paths: Vec<_> = (2..=9)
        .map(|i| agent.dir.path().join(format!("截图 {i}.png")))
        .collect();
    let replies: Vec<_> = paths.iter().map(|dest| save(dest)).collect();
    let last = save(&output);
    for (dest, reply) in paths.iter().zip(replies) {
        let Message::OverlayResult(result) = reply else {
            panic!("back-to-back save failed: {reply:?}")
        };
        assert_eq!(result.saved_path.as_deref(), dest.to_str());
        assert_eq!(dimensions(dest), (173, 108));
    }
    let Message::OverlayResult(result) = last else {
        panic!("PNG save failed: {last:?}")
    };
    assert_eq!(result.saved_path.as_deref(), output.to_str());
    assert_eq!(dimensions(&output), (173, 108));
    assert!(!agent.dir.path().join("data/captures").exists());
    // A concurrent writer must never be overwritten, even after a successful picker.
    std::fs::write(&output, b"another app").unwrap();
    assert_eq!(
        save(&output),
        Message::Error(crisp_ipc::ErrorCode::InvalidRequest)
    );
    assert_eq!(std::fs::read(&output).unwrap(), b"another app");
}

#[test]
fn full_transform_is_published_to_an_isolated_system_pasteboard() {
    use crisp_ipc::{HistoryActionDto, Message, TextTransformKind};
    let mut agent = Agent::start();
    let text = format!("{}\n📷   完整结尾", "word ".repeat(4100));
    agent.copy(&text, false);
    until(|| agent.json(&["clip", "status"])["total_events"] == 1);
    let id = agent.json(&["clip", "list"])["hits"][0]["event_id"]
        .as_u64()
        .unwrap();
    let response = agent.request(Message::HistoryAction(HistoryActionDto::CopyTransformed {
        event_id: crisp_core::EventId(id),
        transform: TextTransformKind::SingleLine,
    }));
    assert!(matches!(response, Message::HistoryActionResult(r) if r.ok));
    let copied = agent.board.read().unwrap();
    assert_eq!(
        copied.plain_text(&[]).unwrap().unwrap(),
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    );
    assert_eq!(agent.json(&["clip", "status"])["total_events"], 1);
}

#[test]
fn recall_maps_the_saved_capture_without_reopening_export_files() {
    let a = Agent::start();
    assert!(a.fails(&["recall"]).contains("No readable capture"));
    assert!(a.run(&["status"]).contains("ui_pid=0"));
    let path = a.dir.path().join("source.png");
    let mut encoder = png::Encoder::new(std::fs::File::create(&path).unwrap(), 320, 240);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    let mut state = 42_u32;
    let pixels = (0..320 * 240 * 3)
        .map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 24) as u8
        })
        .collect::<Vec<_>>();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    let input = path.to_str().unwrap();
    let result = a.json(&["capture", "--file", input, "--action", "save"]);
    let saved = result["saved_path"].as_str().unwrap();
    assert!(std::fs::metadata(saved).unwrap().len() > 16 * 1024);
    std::fs::remove_file(saved).unwrap();
    a.run(&["pin", input]);
    until(|| a.run(&["status"]).contains("leases=1 mapped=2 "));
    std::fs::remove_file(path).unwrap();
    a.run(&["pressure"]);
    a.fails(&["recall", "1"]);
    a.fails(&["recall", "256"]);
    let status = a.run(&["recall", "0"]);
    assert!(status.contains("leases=1") && !status.contains("ui_pid=0"));
    until(|| a.run(&["status"]).contains("leases=1 mapped=3 "));
    assert!(a.fails(&["recall"]).contains("Busy"));
    assert!(a.fails(&["translate", "--live"]).contains("Busy"));
    assert_eq!(a.json(&["clip", "status"])["total_events"], 2);
    assert!(a.run(&["pressure"]).contains("ui_pid=0 leases=0"));
}

#[test]
fn live_translation_reports_missing_screen_recording_access() {
    use crisp_platform::{Native, Platform};
    // Never start a real capture on an authorized development machine.
    if Native.capabilities().screen_capture == crisp_core::Availability::NeedsPermission {
        let a = Agent::start();
        let error = a.fails(&["translate", "--live"]);
        assert!(error.contains("NeedsPermission") && error.contains("Screen Recording"));
        assert!(a.run(&["status"]).contains("ui_pid=0 leases=0"));
    }
}

#[test]
fn file_pins_track_distinct_ids_without_copying_the_original() {
    let a = Agent::start();
    let source = a.dir.path().join("报告 notes.txt");
    let path = source.to_str().unwrap();
    let args = ["pin", "--file", path];
    a.fails(&args);
    a.fails(&["pin", "--file", a.dir.path().to_str().unwrap()]);
    assert!(a.run(&["status"]).contains("ui_pid=0"));
    std::fs::write(&source, "original").unwrap();
    let first = a.run(&args);
    let second = a.run(&args);
    assert_ne!(first, second);
    assert!(!a.run(&["status"]).contains("ui_pid=0"));
    for reply in [first, second] {
        let id = reply.trim().strip_prefix("pin_id=").unwrap();
        assert_ne!(id, "0");
        let close = ["pin", "--close", id];
        assert_eq!(a.run(&close), "pong\n");
        until(|| !a.command(&close).output().unwrap().status.success());
    }
    assert_eq!(std::fs::read_to_string(source).unwrap(), "original");
    assert!(!a.dir.path().join("data/history.sqlite3").exists());
}

#[test]
fn shelf_and_workspace_survive_host_eviction() {
    let a = Agent::start();
    a.run(&["pin", "--text", "memo"]);
    let input = a.dir.path().join("in.png");
    png(&input);
    a.run(&["pin", input.to_str().unwrap()]);
    a.run(&["pin", "workspace", "save", "desk"]);
    assert_eq!(a.json(&["shelf", "add", "1"])[0]["preview_text"], "memo");
    a.run(&["pressure"]);
    assert_eq!(
        a.json(&["pin", "workspace", "list"])["Workspaces"][0],
        "desk"
    );
    assert_eq!(
        a.json(&["pin", "workspace", "restore", "desk"])["Ack"],
        "Restored 2 pins"
    );
    assert_eq!(a.json(&["shelf"])[0]["event_id"], 1);
    assert_eq!(a.json(&["shelf", "clear"]), serde_json::json!([]));
    a.run(&["pressure"]);
    assert!(a.run(&["status"]).contains("leases=0"));
}

#[cfg(feature = "media")]
#[test]
fn file_workers_trim_before_encoding_and_exit() {
    let a = Agent::start();
    let mut files = Vec::new();
    for i in 0..3 {
        let path = a.dir.path().join(format!("frame{i}.png"));
        let file = std::fs::File::create(&path).unwrap();
        let mut encoder = png::Encoder::new(file, 16, 16);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&[i * 70, 128, 32, 255].repeat(16 * 16))
            .unwrap();
        writer.finish().unwrap();
        files.push(path.to_str().unwrap().to_owned());
    }
    for format in ["gif", "apng", "webp"] {
        for direct in [false, true] {
            let output = a.dir.path().join(format!("out{direct}.{format}"));
            let mut args = vec![
                "media",
                format,
                output.to_str().unwrap(),
                "50",
                &files[0],
                &files[1],
                &files[2],
                "--trim",
                "50",
                "130",
            ];
            if direct {
                args.insert(0, "worker");
            }
            a.run(&args);
            let bytes = std::fs::read(&output).unwrap();
            match format {
                "gif" => {
                    assert!(bytes.starts_with(b"GIF89a"));
                    let times: Vec<_> = bytes
                        .windows(8)
                        .filter(|w| w.starts_with(&[0x21, 0xf9, 4]))
                        .map(|w| u16::from_le_bytes([w[4], w[5]]))
                        .collect();
                    assert_eq!(times.len(), 2);
                    assert_eq!(times.iter().sum::<u16>(), 8);
                }
                "apng" => {
                    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes))
                        .read_info()
                        .unwrap();
                    assert_eq!(decoder.info().animation_control.unwrap().num_frames, 2);
                    for (red, ms) in [(70, 50), (140, 30)] {
                        let mut rgba = [0; 16 * 16 * 4];
                        decoder.next_frame(&mut rgba).unwrap();
                        let control = decoder.info().frame_control.unwrap();
                        assert_eq!(
                            u32::from(control.delay_num) * 1000,
                            ms * u32::from(control.delay_den)
                        );
                        assert_eq!(rgba[0], red);
                    }
                }
                "webp" => {
                    assert_eq!(&bytes[8..12], b"WEBP");
                    let times: Vec<_> = bytes
                        .windows(24)
                        .filter(|w| w.starts_with(b"ANMF"))
                        .map(|w| w[20])
                        .collect();
                    assert_eq!(times, [50, 30]);
                }
                _ => unreachable!(),
            }
        }
    }
    assert!(
        Command::new("pgrep")
            .args(["-P", &a.child.id().to_string()])
            .output()
            .unwrap()
            .stdout
            .is_empty()
    );
}

#[cfg(feature = "media")]
#[test]
fn mp4_worker_respects_build_and_hardware_capability() {
    use crisp_media::HardwareVideoEncoder::{H264, Hevc};

    let a = Agent::start();
    let path = a.dir.path().join("frame.png");
    png(&path);
    let frame = path.to_str().unwrap();
    let size = crisp_core::SizeU32 {
        width: 320,
        height: 240,
    };
    for (codec, name, tag) in [(H264, "h264", b"avc1"), (Hevc, "hevc", b"hvc1")] {
        let output = a.dir.path().join(format!("{name}.mp4"));
        let result = a
            .command(&[
                "media",
                name,
                output.to_str().unwrap(),
                "40",
                frame,
                frame,
                frame,
                "--trim",
                "40",
                "120",
            ])
            .output()
            .unwrap();
        let available = codec.availability(size) == crisp_core::Availability::Available;
        eprintln!("{name} hardware available = {available}");
        if !available {
            assert!(!result.status.success() && !output.exists());
            assert!(String::from_utf8_lossy(&result.stderr).contains("Unsupported"));
            continue;
        }
        assert!(result.status.success(), "{result:?}");
        let bytes = std::fs::read(output).unwrap();
        assert_eq!(&bytes[4..8], b"ftyp");
        assert!(bytes.windows(4).any(|w| w == tag));
        let table = bytes.windows(4).position(|w| w == b"stsz").unwrap();
        assert_eq!(&bytes[table + 12..table + 16], &2u32.to_be_bytes());
    }
}

#[test]
fn idle_live_status_and_invalid_jobs_do_not_capture() {
    let a = Agent::start();
    for cmd in ["record", "scroll"] {
        assert_eq!(a.json(&[cmd, "status"])["active"], false);
        assert!(!a.command(&[cmd, "stop"]).output().unwrap().status.success());
    }
    assert!(
        !a.command(&["scroll", "start", "0", "0", "0", "1"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[cfg(not(feature = "sync"))]
#[test]
fn sync_is_opt_in() {
    let a = Agent::start();
    let out = a.command(&["sync", "status"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Unsupported"));
    assert!(!a.dir.path().join("data/sync").exists());
}

#[cfg(feature = "sync")]
#[test]
fn paired_loopback_sync_requires_two_confirmations_and_suppresses_echoes() {
    use std::process::Stdio;
    let mut a = Agent::start();
    let mut b = Agent::start();
    let status = a.json(&["sync", "status"]);
    assert_eq!(status["Status"]["enabled"], false);
    assert_eq!(status["Status"]["listen_addr"], Value::Null);
    assert_eq!(a.json(&["sync", "peers"])["Peers"], serde_json::json!([]));
    assert!(
        !a.command(&["sync", "pair", "127.0.0.1:1"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let enabled = a.json(&["sync", "enable"]);
    let addr = enabled["Status"]["listen_addr"].as_str().unwrap();
    assert!(addr.starts_with("127.0.0.1:"));
    let b_status = b.json(&["sync", "enable"]);
    assert!(
        !b.command(&["sync", "pair", "0.0.0.0:80"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let accept = a
        .command(&["sync", "accept"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let prompt = b.json(&["sync", "pair", addr]);
    let accepted = accept.wait_with_output().unwrap();
    assert!(accepted.status.success());
    let other: Value = serde_json::from_slice(&accepted.stdout).unwrap();
    let sas = prompt["SasPrompt"]["sas"].as_str().unwrap();
    assert_eq!(sas.len(), 6);
    assert_eq!(other["SasPrompt"]["sas"], sas);
    let peer = &other["SasPrompt"]["peer_id_hex"];
    assert_eq!(*peer, b_status["Status"]["device_id_hex"]);
    let local_token = other["SasPrompt"]["challenge_id"].as_str().unwrap();
    let remote_token = prompt["SasPrompt"]["challenge_id"].as_str().unwrap();
    assert_ne!(local_token, remote_token);
    for invalid in ["listen", remote_token] {
        assert!(
            !a.command(&["sync", "confirm", invalid, "yes"])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    let confirm = a
        .command(&["sync", "confirm", local_token, "yes"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    b.run(&["sync", "confirm", remote_token, "yes"]);
    assert!(confirm.wait_with_output().unwrap().status.success());
    assert!(
        !a.command(&["sync", "confirm", local_token, "yes"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(a.json(&["sync", "peers"])["Peers"][0]["paired"], true);
    assert_eq!(b.json(&["sync", "status"])["Status"]["paired_count"], 1);
    a.copy("private", true);
    thread::sleep(Duration::from_millis(270));
    assert_eq!(b.json(&["clip", "status"])["total_events"], 0);
    a.copy("paired", false);
    until(|| b.json(&["clip", "status"])["total_events"] == 1);
    assert_eq!(b.json(&["clip", "list"])["hits"][0]["origin"], "Remote");
    assert_eq!(
        b.board.read().unwrap().plain_text(&[]).unwrap().unwrap(),
        "paired"
    );
    b.copy("paired", false);
    until(|| b.json(&["clip", "status"])["total_events"] == 2);
    thread::sleep(Duration::from_millis(220));
    assert_eq!(a.json(&["clip", "status"])["total_events"], 1);
    let file = a.dir.path().join("image.png");
    png(&file);
    let path = file.to_str().unwrap();
    a.run(&["capture", "--file", path, "--action", "save"]);
    thread::sleep(Duration::from_millis(250));
    assert_eq!(b.json(&["clip", "status"])["total_events"], 2);
    a.run(&["capture", "--file", path, "--action", "path"]);
    until(|| b.json(&["clip", "status"])["total_events"] == 3);
    let image = b.board.read().unwrap();
    assert!(image.plain_text(&[]).unwrap().is_none());
    assert!(image.native.iter().any(|n| n.format == "public.png"));
    assert_eq!(b.json(&["clip", "list"])["hits"][0]["origin"], "Remote");
    // Leave a TCP handshake stalled across both a status and a trust change.
    let _stalled = std::net::TcpStream::connect(addr).unwrap();
    thread::sleep(Duration::from_millis(150));
    let start = std::time::Instant::now();
    assert_eq!(a.json(&["sync", "status"])["Status"]["paired_count"], 1);
    a.run(&["sync", "unpair", peer.as_str().unwrap()]);
    assert!(start.elapsed() < Duration::from_secs(4));
    assert_eq!(a.json(&["sync", "status"])["Status"]["paired_count"], 0);
    a.run(&["sync", "disable"]);
    b.run(&["sync", "disable"]);
    assert_eq!(a.json(&["sync", "status"])["Status"]["enabled"], false);
}

#[test]
fn idle_fifo_never_blocks_import_or_pin() {
    let agent = Agent::start();
    let fifo = agent.dir.path().join("input.png");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let path = fifo.to_str().unwrap();
    for args in [
        &["pin", path][..],
        &["capture", "--file", path, "--action", "save"][..],
    ] {
        let mut request = agent.command(args).spawn().unwrap();
        let start = Instant::now();
        while request.try_wait().unwrap().is_none() {
            if start.elapsed() > Duration::from_secs(3) {
                let _ = request.kill();
                let _ = request.wait();
                panic!("coordinator blocked on FIFO");
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!request.wait().unwrap().success());
        agent.run(&["ping"]);
    }
}

#[test]
fn clean_shutdown_revokes_owned_image_path() {
    let mut agent = Agent::start();
    let path = agent.dir.path().join("source.png");
    png(&path);
    agent.run(&[
        "capture",
        "--file",
        path.to_str().unwrap(),
        "--action",
        "path",
    ]);
    assert!(
        agent
            .board
            .read()
            .unwrap()
            .plain_text(&[])
            .unwrap()
            .is_some()
    );
    agent.restart(&[]);
    let clip = agent.board.read().unwrap();
    assert!(clip.plain_text(&[]).unwrap().is_none());
    assert!(clip.native.iter().any(|rep| rep.format == "public.png"));
}

#[cfg(feature = "sync")]
mod routes {
    use super::*;
    use std::{
        net::{SocketAddr, TcpListener, UdpSocket},
        process::Stdio,
    };

    fn configure(cmd: &mut Command, addrs: &str) {
        cmd.env("CRISP_SYNC_BIND_ADDRS", addrs)
            .env("CRISP_SYNC_LAN_TIMEOUT_MS", "450")
            .env("CRISP_SYNC_LAN_RETRY_MS", "1800")
            .env("CRISP_SYNC_DISCOVERY", "0")
            .env("CRISP_SYNC_TAILSCALE", "0");
    }

    fn listeners(agent: &Agent) -> [String; 2] {
        let status = agent.json(&["sync", "enable"]);
        let list = &status["Status"]["listen_addrs"];
        assert_eq!(list[0], status["Status"]["listen_addr"]);
        serde_json::from_value(list.clone()).unwrap()
    }

    fn pair(a: &Agent, b: &Agent, addr: &str) -> String {
        let accept = b
            .command(&["sync", "accept"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let first = a.json(&["sync", "pair", addr]);
        let accepted = accept.wait_with_output().unwrap();
        assert!(accepted.status.success());
        let second: Value = serde_json::from_slice(&accepted.stdout).unwrap();
        let (first, second) = (&first["SasPrompt"], &second["SasPrompt"]);
        let sas = first["sas"].as_str().unwrap();
        assert_eq!(sas.len(), 6);
        assert!(sas.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(second["sas"], sas);
        let confirm = b
            .command(&[
                "sync",
                "confirm",
                second["challenge_id"].as_str().unwrap(),
                "yes",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        a.run(&[
            "sync",
            "confirm",
            first["challenge_id"].as_str().unwrap(),
            "yes",
        ]);
        assert!(confirm.wait_with_output().unwrap().status.success());
        let id = first["peer_id_hex"].as_str().unwrap();
        assert_eq!(b.json(&["sync", "status"])["Status"]["device_id_hex"], id);
        assert_eq!(
            a.json(&["sync", "peers"])["Peers"][0]["routes"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            b.json(&["sync", "peers"])["Peers"][0]["routes"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        id.to_owned()
    }

    fn check_controls(a: &Agent, id: &str, primary: &str) {
        let spare = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = spare.local_addr().unwrap().to_string();
        a.run(&["sync", "route", "add", id, &addr]);
        let peers = a.json(&["sync", "peers"]);
        let routes = peers["Peers"][0]["routes"].as_array().unwrap();
        assert_eq!(routes.len(), 3);
        assert!(
            routes
                .iter()
                .any(|r| r["address"] == addr && r["source"] == "Manual")
        );
        a.fails(&["sync", "route", "add", id, &addr]);
        a.fails(&["sync", "route", "add", id, "8.8.8.8:80"]);
        a.run(&["sync", "route", "remove", id, &addr]);
        let probe = a.json(&["sync", "probe", id]);
        let report = &probe["ProbeResult"];
        assert_eq!(report["selected_address"], primary, "{report}");
        assert_eq!(report["selected_via_tailscale"], false);
        let routes = report["routes"].as_array().unwrap();
        assert_eq!(routes.len(), 2);
        assert!(
            routes
                .iter()
                .all(|r| r["reachable"] == true && r["rtt_ms"].is_number())
        );
        assert_eq!(a.json(&["clip", "status"])["total_events"], 0);
    }

    fn exchange(a: &mut Agent, b: &mut Agent, text: &str, width: u32, addr: &str, tail: bool) {
        let previous = b.json(&["clip", "status"])["total_events"]
            .as_u64()
            .unwrap();
        let generation = b.board.change_count().unwrap();
        let path = a.dir.path().join("routes.png");
        png_size(&path, width, 11);
        let png = std::fs::read(path).unwrap();
        let html = format!("<b>{text}</b>");
        let data = [
            ("public.utf8-plain-text", text.as_bytes()),
            ("public.html", html.as_bytes()),
            ("public.png", png.as_slice()),
        ];
        let native = data
            .iter()
            .map(|(name, bytes)| {
                NativeRepresentation::new(Platform::MacOs, 0, *name, Bytes::copy_from_slice(bytes))
            })
            .collect();
        a.board
            .write(&ClipboardSnapshot { native }, None)
            .unwrap()
            .unwrap();
        // AppKit increments changeCount before it finishes publishing the
        // new items. A read mid-replacement can invalidate the old UTIs.
        // The receiving agent serializes status requests with sync_remote,
        // so its next reply is a barrier for the native write.
        until(|| b.board.change_count().unwrap() != generation);
        assert_eq!(b.json(&["clip", "status"])["total_events"], previous + 1);
        let snapshot = b.board.read().unwrap();
        for (name, bytes) in data {
            assert!(
                snapshot
                    .native
                    .iter()
                    .any(|r| r.format == name && r.bytes.as_ref() == bytes),
                "missing or inaccurate {name} after {text}"
            );
        }
        let peers = a.json(&["sync", "peers"]);
        let peer = &peers["Peers"][0];
        assert_eq!(peer["active_route"], addr, "{peers}");
        assert_eq!(peer["address"], addr);
        assert_eq!(peer["via_tailscale"], tail);
        let active: Vec<_> = peer["routes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["active"] == true)
            .collect();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0]["address"], addr);
        assert_eq!(b.json(&["clip", "list"])["hits"][0]["origin"], "Remote");
        eprintln!(
            "verified {text} on {addr} with UTF-8, HTML and {} PNG bytes",
            png.len()
        );
    }

    #[test]
    fn multi_listener_loopback_route_controls_and_failover() {
        let new = || Agent::configured(&[], |cmd| configure(cmd, "127.0.0.1:0,[::1]:0"));
        let (mut a, mut b) = (new(), new());
        listeners(&a);
        let [lan, backup] = listeners(&b);
        let id = pair(&a, &b, &lan);
        check_controls(&a, &id, &lan);
        exchange(&mut a, &mut b, "IPv4", 5, &lan, false);
        b.restart_with(&[], |cmd| configure(cmd, &backup));
        b.run(&["sync", "enable"]);
        exchange(&mut a, &mut b, "IPv6", 6, &backup, false);
        a.run(&["sync", "route", "remove", &id, &lan]);
        a.fails(&["sync", "route", "remove", &id, &backup]);
    }

    #[test]
    fn real_local_lan_tailscale_failover_and_automatic_recovery() {
        let ips = crisp_sync::discover_local_ips();
        let find = |kind| {
            ips.iter()
                .find(|ip| ip.is_ipv4() && crisp_sync::classify_ip(**ip) == Some(kind))
        };
        let (Some(lan), Some(tail)) = (
            find(crisp_sync::RouteKind::Lan),
            find(crisp_sync::RouteKind::Tailscale),
        ) else {
            eprintln!("SKIP real dual-interface E2E requires local LAN and Tailscale IPv4");
            return;
        };
        let both = format!("{tail}:0,{lan}:0");
        let new = || Agent::configured(&[], |cmd| configure(cmd, &both));
        let (mut a, mut b) = (new(), new());
        let aa = listeners(&a);
        let bb = listeners(&b);
        for addrs in [&aa, &bb] {
            assert_eq!(addrs[0].parse::<SocketAddr>().unwrap().ip(), *lan);
            assert_eq!(addrs[1].parse::<SocketAddr>().unwrap().ip(), *tail);
        }
        let [primary, backup] = bb;
        let id = pair(&a, &b, &primary);
        check_controls(&a, &id, &primary);
        eprintln!(
            "dual-interface agents {aa:?} and [{primary}, {backup}] compared six SAS digits and selected LAN"
        );
        exchange(&mut a, &mut b, "real LAN", 7, &primary, false);
        b.restart_with(&[], |cmd| configure(cmd, &backup));
        let status = b.json(&["sync", "enable"]);
        assert_eq!(
            status["Status"]["listen_addrs"],
            serde_json::json!([backup])
        );
        assert_eq!(status["Status"]["device_id_hex"], id);
        exchange(&mut a, &mut b, "real Tailscale failover", 8, &backup, true);
        let observer = TcpListener::bind(&primary).unwrap();
        observer.set_nonblocking(true).unwrap();
        exchange(&mut a, &mut b, "sticky Tailscale", 9, &backup, true);
        assert_eq!(
            observer.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        drop(observer);
        b.restart_with(&[], |cmd| configure(cmd, &format!("{backup},{primary}")));
        assert_eq!(listeners(&b), [primary.clone(), backup]);
        thread::sleep(Duration::from_millis(1850));
        // No probe or route edit between restoring B and A's next clipboard push.
        exchange(
            &mut a,
            &mut b,
            "automatic LAN recovery",
            10,
            &primary,
            false,
        );
        assert_eq!(a.json(&["clip", "status"])["total_events"], 4);
        assert_eq!(b.json(&["clip", "status"])["total_events"], 4);
    }

    #[test]
    fn automatic_binding_uses_local_endpoints_with_a_restricted_path() {
        let a = Agent::configured(&[], |cmd| {
            cmd.env_remove("CRISP_SYNC_BIND")
                .env_remove("CRISP_SYNC_TAILSCALE");
        });
        let ips = crisp_sync::discover_local_ips();
        let status = a.json(&["sync", "enable"]);
        let listeners: Vec<SocketAddr> =
            serde_json::from_value(status["Status"]["listen_addrs"].clone()).unwrap();
        if ips.is_empty() {
            assert_eq!(listeners.len(), 1);
            assert!(listeners[0].ip().is_loopback());
        } else {
            assert_eq!(listeners.iter().map(|a| a.ip()).collect::<Vec<_>>(), ips);
        }
        assert!(
            listeners
                .iter()
                .all(|a| a.port() != 0 && crisp_sync::validate_bind_addr(*a).is_ok())
        );
        if crisp_sync::discover_tailscale_peers().availability
            == crisp_core::Availability::Available
            && std::path::Path::new("/Applications/Tailscale.app/Contents/MacOS/Tailscale")
                .is_file()
        {
            assert_eq!(status["Status"]["tailscale_available"], true);
        }
        a.run(&["sync", "disable"]);
    }

    #[test]
    fn disabled_sync_opens_no_tcp_or_udp_and_discovery_never_pairs() {
        let tcp = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let udp = UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let a = Agent::configured(&[], |cmd| {
            cmd.env("CRISP_SYNC_BIND", tcp.to_string())
                .env("CRISP_SYNC_DISCOVERY", "1")
                .env("CRISP_SYNC_DISCOVERY_ADDR", udp.to_string());
        });
        let free = || TcpListener::bind(tcp).is_ok() && UdpSocket::bind(udp).is_ok();
        assert!(free());
        assert_eq!(
            a.json(&["sync", "status"])["Status"]["listen_addrs"],
            serde_json::json!([])
        );
        assert!(free());
        a.run(&["sync", "enable"]);
        assert!(TcpListener::bind(tcp).is_err());
        assert!(UdpSocket::bind(udp).is_err());
        let beacon = crisp_sync::LanAnnouncement {
            version: 1,
            device_id: crisp_sync::DeviceId([8; 32]),
            name: "Unverified".into(),
            lan_addrs: vec!["127.0.0.1:41738".parse().unwrap()],
        };
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.send_to(&beacon.encode().unwrap(), udp).unwrap();
        until(|| a.json(&["sync", "peers"])["Peers"][0]["name"] == "Unverified");
        assert_eq!(a.json(&["sync", "peers"])["Peers"][0]["paired"], false);
        assert_eq!(a.json(&["sync", "status"])["Status"]["paired_count"], 0);
        a.run(&["sync", "disable"]);
        until(free);
        assert_eq!(a.json(&["sync", "peers"])["Peers"], serde_json::json!([]));
    }
}
