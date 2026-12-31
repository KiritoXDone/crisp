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
        let dir = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap();
        let board = MacPasteboard::unique();
        let child = Command::new(BIN)
            .args(["agent", "--warm-idle-ms", "800"])
            .env("CRISP_RUNTIME_DIR", dir.path())
            .env_remove("CRISP_DATA_DIR")
            .env_remove("CRISP_NO_CLIPBOARD")
            .env_remove("CRISP_TRANSLATE_PROVIDER")
            .env_remove("CRISP_TRANSLATE_ENDPOINT")
            .env_remove("CRISP_TRANSLATE_MODEL")
            .env_remove("CRISP_TRANSLATE_PACK_DIR")
            .env_remove("CRISP_TRANSLATE_API_KEY_FILE")
            .env_remove("CRISP_TRANSLATE_API_KEY")
            .env(
                "CRISP_TEST_TRANSLATE_TOKEN",
                "private-translation-credential",
            )
            .env("CRISP_PASTEBOARD_NAME", board.name())
            .spawn()
            .unwrap();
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

    fn run(&self, args: &[&str]) -> String {
        let out = self.command(args).output().unwrap();
        assert!(out.status.success(), "{args:?} {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.run(args)).unwrap()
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

#[test]
fn private_monitor_search_privacy_and_native_restore() {
    let mut agent = Agent::start();
    agent.seed();
    for term in ["图", "截图", "微信"] {
        let page = agent.json(&["clip", "search", term, "--limit", "1"]);
        assert_eq!(page["hits"][0]["preview_text"], "微信截图 RustExample");
        assert_eq!(page["next_cursor"]["id"], 1);
    }
    assert_eq!(
        agent.json(&["clip", "search", "Exam", "--substring"])["hits"][0]["event_id"],
        1
    );
    agent.copy("secret", true);
    thread::sleep(Duration::from_millis(250));
    assert_eq!(agent.json(&["clip", "pause"])["paused"], true);
    agent.copy("paused", false);
    thread::sleep(Duration::from_millis(250));
    agent.copy("racing resume", false);
    agent.run(&["clip", "resume"]);
    thread::sleep(Duration::from_millis(200));
    assert_eq!(agent.json(&["clip", "list"])["total_events"], 1);
    agent.run(&["clip", "fav", "1"]);
    agent.run(&["clip", "pin", "1"]);
    assert_eq!(
        agent.json(&["clip", "search", "截图", "--favorites"])["hits"][0]["pinned"],
        true
    );
    agent.run(&["clip", "paste", "1"]);
    let rich = agent.board.read().unwrap();
    assert_eq!(rich.native.len(), 2);
    assert_eq!(
        &rich.native[1].bytes[..],
        "<b>微信截图 RustExample</b>".as_bytes()
    );
    agent.run(&["clip", "paste", "1", "--plain"]);
    let plain = agent.board.read().unwrap();
    assert_eq!(plain.native.len(), 1);
    assert_eq!(
        &plain.native[0].bytes[..],
        "微信截图 RustExample".as_bytes()
    );
    thread::sleep(Duration::from_millis(200));
    let page = agent.json(&["clip", "list"]);
    assert_eq!(page["total_events"], 1);
    assert_eq!(page["hits"][0]["use_count"], 2);
    agent.run(&["clip", "delete", "1"]);
    agent.run(&["clip", "prune"]);
    assert_eq!(agent.json(&["clip", "status"])["total_events"], 0);
}

#[cfg(feature = "vision")]
fn fixtures(dir: &std::path::Path) -> (String, String) {
    let tool = dir.join("fixtures");
    let fixture_src =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/vision_fixture.m");
    assert!(
        Command::new("clang")
            .arg("-fobjc-arc")
            .arg(&fixture_src)
            .args([
                "-framework",
                "Foundation",
                "-framework",
                "CoreGraphics",
                "-framework",
                "CoreText",
                "-framework",
                "CoreImage",
                "-framework",
                "ImageIO",
                "-o"
            ])
            .arg(&tool)
            .status()
            .unwrap()
            .success()
    );
    let table = dir.join("table.png");
    let qr = dir.join("codes.png");
    assert!(
        Command::new(tool)
            .arg(&table)
            .arg(&qr)
            .status()
            .unwrap()
            .success()
    );
    (table.to_str().unwrap().into(), qr.to_str().unwrap().into())
}

#[cfg(feature = "vision")]
#[test]
fn native_redaction_worker_sees_only_the_selected_column_and_returns_no_ocr_text() {
    use crisp_core::{Generation, PointI32, RectI32, SizeU32};
    use crisp_ipc::{self as ipc, Frame, Message, VisionJobKind};
    use std::{fs::File, io::BufReader};

    // The left column contains "Email", the right contains its value. Each
    // job starts from the very same padded, signed-origin display lease.
    let dir = tempfile::tempdir().unwrap();
    let (table, _) = fixtures(dir.path());
    let mut reader = png::Decoder::new(BufReader::new(File::open(table).unwrap()))
        .read_info()
        .unwrap();
    let mut d = ipc::probe::descriptor(Generation(1));
    d.physical_origin = PointI32 { x: -1400, y: -200 };
    (d.width, d.height) = reader.info().size();
    d.stride = (d.width + 8) * 4;
    d.byte_len = u64::from(d.stride) * u64::from(d.height);
    let full = ipc::Snapshot::create(d, |pixels| {
        for dst in pixels.chunks_exact_mut(d.stride as usize) {
            let row = reader.next_row().unwrap().unwrap();
            let src = row.data();
            assert_eq!(src.len(), 4 * d.width as usize);
            dst[..src.len()].copy_from_slice(src);
            for p in dst.as_chunks_mut::<4>().0 {
                p.swap(0, 2);
            }
        }
    })
    .unwrap();
    let mut leases = ipc::Leases::default();
    leases.issue(full).unwrap();
    leases.mapped(d.key()).unwrap();

    let (mut worker, mut channel) = ipc::spawn_worker(
        Command::new(BIN)
            .args(["worker", "vision"])
            .env("CRISP_DATA_DIR", dir.path()),
    )
    .unwrap();
    ipc::set_timeout(&channel, Some(Duration::from_secs(30))).unwrap();
    assert_eq!(
        Frame::read(&mut channel).unwrap().message,
        Message::Hello(worker.id())
    );
    let session_id = ipc::new_session().unwrap();
    let send = |message| Frame {
        request_id: 0,
        session_id,
        message,
    };
    send(Message::Negotiated(25_000))
        .write(&mut channel)
        .unwrap();
    for (job_id, x, detected) in [(2, -1400, false), (3, -750, true)] {
        let crop = leases
            .forward_region(
                d.key(),
                Generation(job_id),
                RectI32 {
                    origin: PointI32 { x, y: 70 },
                    size: SizeU32 {
                        width: if detected { 750 } else { 650 },
                        height: 210,
                    },
                },
            )
            .unwrap();
        let desc = crop.desc();
        let job = Frame {
            request_id: job_id,
            session_id,
            message: Message::VisionRequest {
                job_id,
                kind: VisionJobKind::PiiOnly,
                languages: vec![],
            },
        };
        job.write(&mut channel).unwrap();
        job.reply(Message::SnapshotReady(desc))
            .write(&mut channel)
            .unwrap();
        crop.send(&channel, &worker).unwrap();
        assert_eq!(
            Frame::read(&mut channel).unwrap(),
            job.reply(Message::SnapshotMapped(desc.key()))
        );
        let reply = Frame::read(&mut channel).unwrap();
        assert_eq!(reply.session_id, session_id);
        let Message::VisionResponse(result) = reply.message else {
            panic!("expected a PII result")
        };
        assert_eq!(result.job_id, job_id);
        assert!(
            result.spans.is_empty() && result.qrs.is_empty() && result.markdown_table.is_none()
        );
        assert_eq!(result.pii_boxes.len(), usize::from(detected));
        if let Some(b) = result.pii_boxes.first() {
            assert_eq!(b.kind, "Email");
            assert!(b.preserved_label.is_none());
            // The address starts near the left edge of this crop, even
            // though it starts halfway across the original display.
            assert!(b.x < 0.15 && b.w > 0.45);
        }
        assert_eq!(
            Frame::read(&mut channel).unwrap(),
            job.reply(Message::SnapshotReleased(desc.key()))
        );
    }
    leases.release(d.key()).unwrap();
    send(Message::Shutdown).write(&mut channel).unwrap();
    assert!(worker.wait().unwrap().success());
}

#[cfg(feature = "vision")]
#[test]
fn vision_uses_a_disposable_worker_and_releases_both_leases() {
    let agent = Agent::start();
    let (table, qr) = fixtures(agent.dir.path());
    let children = || {
        Command::new("pgrep")
            .args(["-P", &agent.child.id().to_string()])
            .output()
            .unwrap()
            .stdout
    };
    assert!(children().is_empty());
    let result = agent.json(&["ocr", &table]);
    assert_eq!(
        result["markdown_table"].as_str().unwrap().to_lowercase(),
        "| project | 城市名称 |\n| --- | --- |\n| email | alice@example.com |\n| status | ready |",
        "{result}"
    );
    assert!(
        result["pii_boxes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["kind"] == "Email" && p["x"].as_f64().unwrap() > 0.45)
    );
    let pid = children();
    assert!(!pid.is_empty());
    let codes = agent.json(&["ocr", &qr]);
    assert_eq!(children(), pid);
    let qrs = codes["qrs"].as_array().unwrap();
    assert_eq!(qrs.len(), 2);
    for payload in [
        "https://example.com/crisp",
        "WIFI:T:WPA;S:CrispNet;P:s3cret99;;",
    ] {
        assert!(qrs.iter().any(|q| q["raw"] == payload && q["kind"] == "Qr"));
    }
    assert!(
        agent
            .run(&["status"])
            .contains("leases=0 mapped=2 released=2")
    );
    until(|| children().is_empty());
    assert!(!agent.dir.path().join("data/history.sqlite3").exists());
    let result = agent.json(&["capture", "--file", &table, "--action", "ocr"]);
    assert_eq!(result["event_id"], 1);
    let page = agent.json(&["clip", "search", "城市"]);
    let bbox = &page["hits"][0]["ocr_highlights"][0];
    assert_eq!(bbox["text"], "城市名称");
    assert!(bbox["x"].as_f64().unwrap() > 0.45);
    assert!(!children().is_empty());
    agent.run(&["pressure"]);
    assert!(children().is_empty());
}

fn png(path: &std::path::Path) {
    let file = std::fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, 320, 240);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&vec![255; 320 * 240 * 4]).unwrap();
    writer.finish().unwrap();
}

#[cfg(feature = "media")]
#[test]
fn media_exports_one_animation_and_exits() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input.png");
    let output = dir.path().join("output.png");
    png(&input);
    let mut job = Command::new(BIN);
    job.args(["worker", "media", "apng"])
        .arg(&output)
        .arg("40")
        .arg(&input)
        .arg(&input);
    assert!(job.status().unwrap().success());
    let reader = png::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(output).unwrap(),
    ))
    .read_info()
    .unwrap();
    assert_eq!(reader.info().animation_control.unwrap().num_frames, 2);
    assert!(!job.output().unwrap().status.success());
    let agent = Agent::start();
    let output = dir.path().join("managed.png");
    let path = input.to_str().unwrap();
    agent.run(&["media", "apng", output.to_str().unwrap(), "40", path, path]);
    assert!(output.is_file());
    assert!(
        Command::new("pgrep")
            .args(["-P", &agent.child.id().to_string()])
            .output()
            .unwrap()
            .stdout
            .is_empty()
    );
}

#[test]
fn interactive_secure_export_pin_and_private_clipboard() {
    let mut agent = Agent::start();
    let input = agent.dir.path().join("editor.png");
    png(&input);
    let path = input.to_str().unwrap();
    let import = |action| agent.json(&["capture", "--file", path, "--action", action]);
    let result = import("pin");
    assert_eq!(result["event_id"], 1);
    let id = result["message"]
        .as_str()
        .unwrap()
        .strip_prefix("pin_id=")
        .unwrap();
    until(|| {
        agent
            .run(&["status"])
            .contains("leases=1 mapped=2 released=1")
    });
    assert_eq!(
        agent.json(&["clip", "list"])["hits"][0]["origin"],
        "Capture"
    );
    agent.run(&["pin", "--close", id]);
    until(|| {
        agent
            .run(&["status"])
            .contains("leases=0 mapped=2 released=2")
    });
    let result = import("save");
    let saved = std::fs::read(result["saved_path"].as_str().unwrap()).unwrap();
    assert!(crisp_document::is_flat_png(
        &saved,
        crisp_core::SizeU32 {
            width: 320,
            height: 240
        }
    ));
    let result = import("path");
    let projected = result["pasted_path"].as_str().unwrap();
    assert_eq!(std::fs::read(projected).unwrap(), saved);
    let pasted = agent.board.read().unwrap();
    assert_eq!(pasted.native[0].bytes.as_ref(), saved);
    assert!(pasted.native[1].bytes.starts_with(b"II*"));
    assert_eq!(pasted.native[2].bytes.as_ref(), projected.as_bytes());
    assert_eq!(agent.json(&["clip", "status"])["smart_paste_owned"], true);
    assert!(input.exists());
    agent.copy("external", false);
    until(|| agent.json(&["clip", "status"])["smart_paste_owned"] == false);
    assert_eq!(
        agent
            .board
            .read()
            .unwrap()
            .plain_text(&[])
            .unwrap()
            .as_deref(),
        Some("external")
    );
    for args in [vec!["pin", path], vec!["pin", "--text", "测试"]] {
        let result = agent.run(&args);
        let id = result.trim().strip_prefix("pin_id=").unwrap();
        agent.run(&["pin", "--close", id]);
    }
    until(|| agent.run(&["status"]).contains("leases=0"));
    assert!(!agent.run(&["history"]).contains("ui_pid=0 "));
    agent.run(&["pressure"]);
    assert!(agent.run(&["status"]).contains("ui_pid=0 leases=0"));
}

#[test]
fn mcp_enforces_each_grant_on_every_call() {
    use serde_json::json;
    use std::{
        io::{BufRead, BufReader, Write},
        process::Stdio,
    };
    let mut agent = Agent::start();
    agent.seed();
    let mut server = agent
        .command(&["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut input = server.stdin.take().unwrap();
        let mut output = BufReader::new(server.stdout.take().unwrap());
        let mut seq = 0;
        let mut call = |method: &str, params: Value| {
            seq += 1;
            let request = json!({"jsonrpc":"2.0","method":method,"params":params,"id":seq});
            writeln!(input, "{request}").unwrap();
            input.flush().unwrap();
            let mut line = String::new();
            assert!(output.read_line(&mut line).unwrap() > 0);
            let response = serde_json::from_str::<Value>(&line).unwrap();
            assert_eq!(response["id"], seq);
            assert_eq!(response["jsonrpc"], "2.0");
            if method == "initialize" {
                writeln!(
                    input,
                    "{}",
                    json!({"jsonrpc":"2.0","method":"notifications/initialized"})
                )
                .unwrap();
            }
            response
        };
        let init = call("initialize", json!({"protocolVersion":"2025-03-26"}));
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        let list = call("tools/list", json!({}));
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 4);
        let mut tool =
            |name: &str, args: Value| call("tools/call", json!({"name":name,"arguments":args}));
        let status = tool("crisp_status", json!({}));
        assert_eq!(
            status["result"]["structuredContent"]["agent_pid"],
            agent.child.id()
        );
        let history = json!({"query":"截图","limit":2});
        let denied =
            |reply: Value| assert_eq!(reply["error"]["message"], "PermissionDenied", "{reply}");
        denied(tool("crisp_history_search", history.clone()));
        denied(tool("crisp_capture", json!({})));
        denied(tool("crisp_ocr", json!({"path":"/no-such-file.png"})));
        assert!(tool("grant", json!({"capability":"history"}))["error"].is_object());
        agent.run(&["mcp", "grant", "history"]);
        let page = tool("crisp_history_search", history.clone());
        assert_eq!(
            page["result"]["structuredContent"]["hits"][0]["preview_text"],
            "微信截图 RustExample"
        );
        denied(tool("crisp_capture", json!({"capability":"history"})));
        denied(tool("crisp_ocr", json!({})));
        agent.run(&["mcp", "revoke", "history"]);
        denied(tool("crisp_history_search", history));
        agent.run(&["mcp", "grant", "ocr"]);
        let private = agent.dir.path().join("data/history.sqlite3");
        denied(tool("crisp_ocr", json!({"path":private})));
        let alias = agent.dir.path().join("outside.png");
        std::os::unix::fs::symlink(&private, &alias).unwrap();
        denied(tool("crisp_ocr", json!({"path":alias})));
        #[cfg(feature = "vision")]
        {
            let file = agent.dir.path().join("blank.png");
            png(&file);
            assert_eq!(
                tool("crisp_ocr", json!({"path":file}))["result"]["isError"],
                false
            );
        }
        agent.run(&["mcp", "revoke", "ocr"]);
        denied(tool("crisp_ocr", json!({})));
    }
    assert!(server.wait().unwrap().success());
}

#[cfg(feature = "vision")]
#[test]
fn worker_death_reclaims_an_outstanding_lease_and_allows_retry() {
    use std::process::Stdio;
    let agent = Agent::start();
    let input = agent.dir.path().join("worker.png");
    png(&input);
    let path = input.to_str().unwrap();
    agent.json(&["ocr", path]);
    let children = Command::new("pgrep")
        .args(["-P", &agent.child.id().to_string()])
        .output()
        .unwrap();
    let pid = String::from_utf8(children.stdout).unwrap();
    let signal = |sig: &str| {
        assert!(
            Command::new("kill")
                .args([sig, pid.trim()])
                .status()
                .unwrap()
                .success()
        )
    };
    signal("-STOP");
    let job = agent
        .command(&["ocr", path])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    until(|| agent.run(&["status"]).contains("leases=1 "));
    let busy = agent.command(&["ocr", path]).output().unwrap();
    assert!(!busy.status.success() && String::from_utf8_lossy(&busy.stderr).contains("Busy"));
    signal("-KILL");
    let failed = job.wait_with_output().unwrap();
    assert!(
        !failed.status.success()
            && String::from_utf8_lossy(&failed.stderr).contains("CaptureFailed")
    );
    assert!(agent.run(&["status"]).contains("leases=0 "));
    agent.json(&["ocr", path]);
    assert!(
        agent
            .run(&["status"])
            .contains("leases=0 mapped=2 released=2")
    );
}

#[test]
fn delayed_capture_remains_cancellable_without_screen_access() {
    let agent = Agent::start();
    let mut pending = agent
        .command(&["capture", "--live", "--mode", "delay-ms", "120000"])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Both jobs have a two-minute delay. Whichever arrives second must see Busy.
    let mut other = agent
        .command(&["capture", "--live", "--mode", "delay-ms", "120000"])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    until(|| pending.try_wait().unwrap().is_some() || other.try_wait().unwrap().is_some());
    agent.run(&["pressure"]);
    let mut errors = [pending, other]
        .map(|child| String::from_utf8(child.wait_with_output().unwrap().stderr).unwrap());
    errors.sort();
    assert!(
        errors[0].contains("Busy") && errors[1].contains("Cancelled"),
        "{errors:?}"
    );
    assert!(
        agent
            .run(&["status"])
            .contains("ui_pid=0 leases=0 mapped=0")
    );
}

#[cfg(feature = "vision")]
#[test]
fn translation_config_reloads_in_the_worker_and_keeps_credentials_private() {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
    };
    let agent = Agent::start();
    let status = agent.json(&["translate", "status"]);
    assert_eq!(status["config"]["provider"], "auto");
    assert_eq!(status["needs_choice"], true);
    // Piped translation keeps its local fallback and cannot dismiss the GUI's
    // first-use choice. An explicit one-off provider also leaves it untouched.
    assert!(agent.json(&["translate", "zh", "Hello"])["markdown"].is_string());
    assert!(
        agent.json(&["translate", "--provider", "glossary", "zh", "Hello"])["markdown"].is_string()
    );
    assert!(!agent.dir.path().join("data/translate.json").exists());
    // Unconfigured protocols never probe a provider on the user's behalf.
    for protocol in [
        "bilibili",
        "ollama",
        "openai",
        "responses",
        "messages",
        "deepl",
    ] {
        assert_eq!(
            status["providers"][protocol], "NeedsUserGesture",
            "{protocol}"
        );
    }
    assert!(status["providers"]["apple"].is_string());
    assert_eq!(status["providers"]["glossary"], "Available");
    assert_eq!(status["providers"]["bergamot"], "Unsupported");
    assert_eq!(status["http_probe"], false);
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/api/chat", server.local_addr().unwrap());
    let thread = thread::spawn(move || {
        for openai in [false, true] {
            let (mut conn, _) = server.accept().unwrap();
            let mut input = BufReader::new(&conn);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert!(input.read_line(&mut headers).unwrap() > 0);
            }
            let len = headers
                .lines()
                .find_map(|s| s.strip_prefix("Content-Length: "))
                .unwrap()
                .parse()
                .unwrap();
            let mut data = vec![0; len];
            input.read_exact(&mut data).unwrap();
            let body: Value = serde_json::from_slice(&data).unwrap();
            assert!(!body.to_string().contains("private-translation-credential"));
            let response = if openai {
                assert!(headers.starts_with("POST /v1/chat/completions "));
                assert!(
                    headers.contains("Authorization: Bearer private-translation-credential\r\n")
                );
                "HTTP/1.1 401 Denied\r\nContent-Length: 30\r\n\r\nprivate-translation-credential"
                    .to_owned()
            } else {
                assert!(headers.starts_with("POST /api/chat "));
                assert!(!headers.contains("Authorization:"));
                assert_eq!(body["model"], "test-model");
                assert_eq!(body["messages"][1]["content"], "Hello [[CRISP_0]] world");
                let response = r#"{"message":{"content":"模型译文 [[CRISP_0]] 世界"}}"#;
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{response}",
                    response.len()
                )
            };
            conn.write_all(response.as_bytes()).unwrap();
        }
    });
    let config = agent.json(&[
        "translate",
        "config",
        "--provider",
        "ollama",
        "--endpoint",
        &endpoint,
        "--model",
        "test-model",
    ]);
    assert_eq!(config["provider"], "ollama");
    let saved = agent.dir.path().join("data/translate.json");
    assert_eq!(
        saved.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        agent.json(&["translate", "--provider", "glossary", "zh", "Hello"])["markdown"],
        "你好"
    );
    let result = agent.json(&["translate", "zh", "Hello `cargo test` world"]);
    assert_eq!(result["markdown"], "模型译文 `cargo test` 世界");
    assert_eq!(result["blocks"][0]["translated"], result["markdown"]);
    let config = agent.run(&[
        "translate",
        "config",
        "--provider",
        "openai",
        "--endpoint",
        &endpoint.replace("/api/chat", "/v1/chat/completions"),
        "--api-key-env",
        "CRISP_TEST_TRANSLATE_TOKEN",
    ]);
    let error = agent
        .command(&["translate", "en", "Hello"])
        .output()
        .unwrap();
    assert!(!error.status.success());
    assert!(String::from_utf8_lossy(&error.stderr).contains("401"));
    thread.join().unwrap();
    for output in [
        config,
        agent.run(&["translate", "status"]),
        std::fs::read_to_string(saved).unwrap(),
        String::from_utf8(error.stderr).unwrap(),
        String::from_utf8(error.stdout).unwrap(),
    ] {
        assert!(!output.contains("private-translation-credential"));
    }
    assert!(
        !agent
            .command(&["translate", "config", "--endpoint", "http://example.org/"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let changed = agent.json(&[
        "translate",
        "config",
        "--endpoint",
        "http://localhost:1234/v1/chat/completions",
    ]);
    assert!(changed["api_key_env"].is_null() && changed["api_key_file"].is_null());
    assert_eq!(
        agent.json(&["translate", "config", "--reset"])["provider"],
        "auto"
    );
    assert!(!agent.dir.path().join("data/history.sqlite3").exists());
}
