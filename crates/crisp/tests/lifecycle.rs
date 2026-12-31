//! Each test uses its own private endpoint. No global environment mutation,
//! display server, keyboard events, or screen-capture permission needed.
#![forbid(unsafe_code)]
use crisp_core::SessionId;
use crisp_ipc::{Frame, Message};
use std::{
    collections::HashMap,
    process::{Child, Command, Output},
    thread,
    time::{Duration, Instant},
};

const BIN: &str = env!("CARGO_BIN_EXE_crisp");
type Stats = HashMap<String, u64>;

#[cfg(feature = "sync")]
#[path = "agent/sync_discovery.rs"]
mod sync_discovery;

struct Agent {
    dir: tempfile::TempDir,
    child: Child,
}

fn parse(output: Output) -> Stats {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .split_whitespace()
        .map(|part| {
            let (key, value) = part.split_once('=').unwrap();
            (key.to_owned(), value.parse().unwrap())
        })
        .collect()
}

fn until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for process transition"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

impl Agent {
    fn start(ttl: u32) -> Self {
        Self::configured(ttl, |_, _| {})
    }

    fn configured(ttl: u32, setup: impl FnOnce(&mut Command, &std::path::Path)) -> Self {
        Self::with_args(&["agent", "--warm-idle-ms", &ttl.to_string()], setup)
    }

    fn with_args(args: &[&str], setup: impl FnOnce(&mut Command, &std::path::Path)) -> Self {
        // Darwin's sockaddr_un is short. Its default TMPDIR can exceed it.
        #[cfg(unix)]
        let dir = {
            use std::os::unix::fs::PermissionsExt;
            tempfile::Builder::new()
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir_in("/tmp")
                .unwrap()
        };
        #[cfg(windows)]
        let dir = tempfile::tempdir().unwrap();
        let mut command = Command::new(BIN);
        command
            .args(args)
            .env_remove("CRISP_DATA_DIR")
            .env("CRISP_RUNTIME_DIR", dir.path());
        setup(&mut command, dir.path());
        let child = command.spawn().unwrap();
        let mut agent = Self { dir, child };
        until(|| {
            assert!(
                agent.child.try_wait().unwrap().is_none(),
                "agent exited on startup"
            );
            agent.command("ping").output().unwrap().stdout == b"pong\n"
        });
        agent
    }

    fn command(&self, subcommand: &str) -> Command {
        let mut command = Command::new(BIN);
        command.env("CRISP_RUNTIME_DIR", self.dir.path());
        if !subcommand.is_empty() {
            command.arg(subcommand);
        }
        command
    }

    fn run(&self, subcommand: &str) -> Stats {
        parse(self.command(subcommand).output().unwrap())
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.command("shutdown").output();
        for _ in 0..100 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn preferences_from_before_language_selection_follow_the_system() {
    use crisp_ipc::{UiLanguageDto, UiPreferencesDto, UiThemeDto};
    let prefs: UiPreferencesDto = serde_json::from_str(
        r#"{"theme":"Dark","history_card_layout":true,"hidden_tools":["pen"]}"#,
    )
    .unwrap();
    assert_eq!(prefs.theme, UiThemeDto::Dark);
    assert_eq!(prefs.language, UiLanguageDto::System);
    assert!(prefs.history_card_layout);
    assert_eq!(prefs.hidden_tools, ["pen"]);
}

#[test]
fn signing_in_is_silent_and_a_second_login_never_opens_history() {
    let agent = Agent::with_args(&["--autostart"], |cmd, _| {
        cmd.env("CRISP_NO_CLIPBOARD", "1");
    });
    let status = agent.run("status");
    assert_eq!(status["agent_pid"], u64::from(agent.child.id()));
    assert_eq!(status["ui_pid"], 0);
    let second = agent.command("--autostart").output().unwrap();
    assert!(second.status.success(), "{second:?}");
    assert_eq!(status, agent.run("status"));
}

#[cfg(unix)]
#[test]
fn login_item_round_trips_in_an_isolated_user_directory() {
    let home = tempfile::tempdir().unwrap();
    let toggle = |arg: &str| {
        let output = Command::new(BIN)
            .args(["autostart", arg])
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path())
            .env_remove("APPDIR")
            .env_remove("APPIMAGE")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    #[cfg(target_os = "macos")]
    let entry = home
        .path()
        .join("Library/LaunchAgents/com.kiritoxdone.crisp.login.plist");
    #[cfg(target_os = "linux")]
    let entry = home.path().join("autostart/crisp.desktop");
    assert_eq!(toggle("status"), "disabled");
    assert_eq!(toggle("enable"), "enabled");
    assert_eq!(toggle("enable"), "enabled");
    assert_eq!(toggle("status"), "enabled");
    assert!(
        std::fs::read_to_string(&entry)
            .unwrap()
            .contains("--autostart")
    );
    assert_eq!(toggle("disable"), "disabled");
    assert!(!entry.exists());
    assert_eq!(toggle("disable"), "disabled");
}

#[test]
fn full_5k_handoff_reuses_ui_and_releases_every_lease() {
    let agent = Agent::start(25_000);
    let cold = agent.run("status");
    assert_eq!(cold["agent_pid"], u64::from(agent.child.id()));
    assert_eq!(cold["ui_pid"], 0);
    let first = agent.run("capture");
    assert_ne!(first["ui_pid"], 0);
    assert_eq!(first["leases"], 0);
    assert_eq!((first["mapped"], first["released"]), (1, 1));
    assert!(first["handoff_ns"] > 0 && first["release_ns"] >= first["handoff_ns"]);
    let second = agent.run("capture");
    assert_eq!(first["ui_pid"], second["ui_pid"]);
    assert_eq!(
        (second["mapped"], second["released"], second["leases"]),
        (2, 2, 0)
    );
    assert_eq!(agent.run("status"), second);
}

#[cfg(unix)]
#[test]
fn kill_with_outstanding_lease_then_recover() {
    let agent = Agent::start(25_000);
    let pid = agent.run("capture")["ui_pid"];
    let signal = |sig| {
        assert!(
            Command::new("kill")
                .arg(sig)
                .arg(pid.to_string())
                .status()
                .unwrap()
                .success()
        );
    };
    // Suspend a real warm child before issuing the next descriptor. Wait
    // for the agent to publish the lease before killing its recipient.
    signal("-STOP");
    let capture = agent
        .command("capture")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    until(|| agent.run("status")["leases"] == 1);
    let busy = agent.command("capture").output().unwrap();
    assert!(!busy.status.success() && String::from_utf8_lossy(&busy.stderr).contains("Busy"));
    signal("-KILL");
    let failed = capture.wait_with_output().unwrap();
    assert!(
        !failed.status.success()
            && String::from_utf8_lossy(&failed.stderr).contains("UiDisconnected")
    );
    let cold = agent.run("status");
    assert_eq!(
        (cold["ui_pid"], cold["leases"], cold["failed_exits"]),
        (0, 0, 1)
    );
    let next = agent.run("capture");
    assert_ne!(next["ui_pid"], pid);
    assert_eq!(
        (next["mapped"], next["released"], next["leases"]),
        (2, 2, 0)
    );
}

#[test]
fn idle_exits_without_polling_and_pressure_evicts_immediately() {
    let agent = Agent::start(350);
    let warm = agent.run("capture");
    thread::sleep(Duration::from_millis(100));
    assert_eq!(agent.run("status")["ui_pid"], warm["ui_pid"]);
    thread::sleep(Duration::from_millis(400));
    until(|| agent.run("status")["ui_pid"] == 0);
    assert_eq!(agent.run("status")["clean_exits"], 1);
    let long_ttl = Agent::start(25_000);
    assert_ne!(long_ttl.run("capture")["ui_pid"], 0);
    let start = Instant::now();
    let cold = long_ttl.run("pressure");
    assert!(start.elapsed() <= Duration::from_secs(2));
    assert_eq!(
        (cold["ui_pid"], cold["leases"], cold["clean_exits"]),
        (0, 0, 1)
    );
}

#[test]
fn existing_instance_activates_and_privileged_commands_fail_closed() {
    let agent = Agent::start(25_000);
    let status = agent.run("");
    assert_eq!(status["agent_pid"], u64::from(agent.child.id()));
    assert_ne!(status["ui_pid"], 0);
    for (cmd, code) in [("clip", "Unsupported"), ("mcp", "PermissionDenied")] {
        let output = agent.command(cmd).output().unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(code));
    }
    assert_eq!(agent.run("status")["mapped"], 0);
}

#[test]
fn ui_exits_on_agent_disconnect() {
    let (mut child, mut socket) =
        crisp_ipc::spawn_ui(Command::new(BIN).args(["ui", "--managed"])).unwrap();
    crisp_ipc::set_timeout(&socket, Some(Duration::from_secs(3))).unwrap();
    assert_eq!(
        Frame::read(&mut socket).unwrap().message,
        Message::Hello(child.id())
    );
    Frame {
        request_id: 0,
        session_id: SessionId(1),
        message: Message::Negotiated(25_000),
    }
    .write(&mut socket)
    .unwrap();
    drop(socket);
    until(|| child.try_wait().unwrap().is_some());
    assert!(child.wait().unwrap().success());
}

#[test]
fn worker_features_are_enforced() {
    for (name, enabled) in [
        ("vision", cfg!(feature = "vision")),
        ("media", cfg!(feature = "media")),
        ("sync", cfg!(feature = "sync")),
    ] {
        let output = Command::new(BIN)
            .args(["worker", name])
            .env("CRISP_WARM_IDLE_MS", "10")
            .output()
            .unwrap();
        assert_eq!(output.status.success(), enabled, "{output:?}");
        if !enabled {
            assert!(String::from_utf8_lossy(&output.stderr).contains("disabled"));
        }
    }
}

#[cfg(unix)]
#[test]
fn pressure_cancels_a_lease_even_when_the_ui_is_suspended() {
    let agent = Agent::start(25_000);
    let pid = agent.run("capture")["ui_pid"];
    assert!(
        Command::new("kill")
            .args(["-STOP", &pid.to_string()])
            .status()
            .unwrap()
            .success()
    );
    let capture = agent
        .command("capture")
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    until(|| agent.run("status")["leases"] == 1);
    let start = Instant::now();
    let cold = agent.run("pressure");
    assert!(start.elapsed() <= Duration::from_secs(2));
    assert_eq!((cold["ui_pid"], cold["leases"]), (0, 0));
    let result = capture.wait_with_output().unwrap();
    assert!(
        !result.status.success() && String::from_utf8_lossy(&result.stderr).contains("Cancelled")
    );
    assert_eq!(agent.run("capture")["released"], 2);
}

#[cfg(unix)]
#[test]
fn malformed_control_connections_do_not_disturb_the_agent() {
    use crisp_ipc::{Envelope, MAX_FRAME, VERSION};
    use std::{io::Write, os::unix::net::UnixStream};
    let agent = Agent::start(25_000);
    for (kind, payload_len) in [(10, MAX_FRAME as u32), (0xffff, 0)] {
        let mut connection = UnixStream::connect(agent.dir.path().join("agent.sock")).unwrap();
        connection
            .write_all(
                &Envelope {
                    version: VERSION,
                    kind,
                    request_id: 1,
                    session_id: 0,
                    payload_len,
                }
                .encode(),
            )
            .unwrap();
        drop(connection);
        assert_eq!(agent.run("status")["ui_pid"], 0);
    }
}

#[cfg(unix)]
#[test]
fn tighten_default_data_dir_only_repairs_a_real_default_directory() {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };
    for (link, explicit) in [(false, false), (true, false), (false, true)] {
        let agent = Agent::configured(500, |command, root| {
            let target = root.join(if link { "target" } else { "data" });
            fs::create_dir(&target).unwrap();
            fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
            if link {
                symlink(&target, root.join("data")).unwrap();
            }
            if explicit {
                command.arg("--data-dir").arg(&target);
            }
        });
        let data = agent.dir.path().join("data");
        let expected = !link && !explicit;
        let save = agent
            .command("prefs")
            .args(["--theme", "dark"])
            .output()
            .unwrap();
        assert_eq!(save.status.success(), expected, "{save:?}");
        assert_eq!(data.join("ui_prefs.json").exists(), expected);
        assert_eq!(
            data.metadata().unwrap().permissions().mode() & 0o777,
            if expected { 0o700 } else { 0o755 }
        );
        assert_eq!(data.is_symlink(), link);
    }
}

#[test]
fn hotkeys_round_trip_change_validate_and_reset_on_a_running_agent() {
    use crisp_ipc::{HotkeyActionDto::*, HotkeysStateDto};
    let mut agent = Agent::start(500);
    let request = |agent: &Agent, args: &[&str]| -> HotkeysStateDto {
        let out = agent.command("hotkeys").args(args).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let initial = request(&agent, &[]);
    assert_eq!(initial.bindings.len(), 11);
    assert_eq!(initial.bindings[10].action, Settings);
    assert_eq!(initial.bindings[5].action, QuickTranslate);
    assert!(initial.bindings[5].shortcut.is_none());
    let saved = request(&agent, &["set", "translate", "shift+option+F12"]);
    assert_eq!(saved.bindings[5].shortcut.as_deref(), Some("Alt+Shift+F12"));
    assert!(saved.errors.is_empty());
    for conflict in ["Alt+Shift+f12", "Alt+XX", "A", "Ctrl++A"] {
        let rejected = request(&agent, &["set", "ScrollCapture", conflict]);
        assert_eq!(rejected.bindings, saved.bindings);
        assert!(rejected.errors.iter().any(|e| e.contains("ScrollCapture")));
    }
    let path = agent.dir.path().join("data/hotkeys.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert_eq!(
        serde_json::from_slice::<Vec<crisp_ipc::HotkeyBindingDto>>(&std::fs::read(path).unwrap())
            .unwrap(),
        saved.bindings
    );
    agent.run("shutdown");
    assert!(agent.child.wait().unwrap().success());
    agent.child = agent
        .command("agent")
        .env_remove("CRISP_DATA_DIR")
        .spawn()
        .unwrap();
    until(|| agent.command("ping").output().unwrap().stdout == b"pong\n");
    assert_eq!(request(&agent, &["list"]), saved);
    assert!(
        request(&agent, &["set", "region", "-"]).bindings[0]
            .shortcut
            .is_none()
    );
    assert_eq!(request(&agent, &["reset"]), initial);
}

#[cfg(feature = "vision")]
#[test]
fn qr_scan_skips_ocr_and_never_records_or_opens_the_payload() {
    let agent = Agent::configured(500, |cmd, root| {
        let broken = root.join("broken-pack");
        std::fs::create_dir(&broken).unwrap();
        std::fs::write(broken.join("manifest.json"), b"invalid").unwrap();
        cmd.arg("--no-clipboard").env("CRISP_OCR_PACK_DIR", broken);
    });
    let image = agent.dir.path().join("code.png");
    std::fs::write(&image, include_bytes!("qr.png")).unwrap();
    for command in ["qr", "ocr"] {
        let output = agent.command(command).arg(&image).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let dto: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(dto["qrs"].as_array().unwrap().len(), 1);
        assert_eq!(dto["qrs"][0]["raw"], "WIFI:S:Guest;T:WPA;P:test123;;");
        assert_eq!(dto["qrs"][0]["summary"], "Wi-Fi Guest");
        assert_eq!(dto["spans"], serde_json::json!([]));
        assert!(dto["pii_boxes"].as_array().unwrap().is_empty());
    }
    let stats = agent.run("status");
    assert_eq!(stats["leases"], 0);
    assert_eq!(stats["released"], 2);
    assert!(!agent.dir.path().join("data/history.sqlite3").exists());
}
