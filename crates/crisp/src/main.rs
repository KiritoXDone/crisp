#![forbid(unsafe_code)]

mod agent;
mod cli;
mod image;
#[cfg(feature = "sync")]
mod sync_data;
mod workers;

use agent::Startup;
use crisp_core::LifecycleConfig;
use crisp_ipc::{CaptureCommitAction as Action, CaptureMode as Mode, ControlListener, Message};
use std::{env, io, process::ExitCode, time::Duration};

const USAGE: &str = "Usage: crisp [COMMAND]
  agent [--vault] [--tray] [--hotkeys] [--warm-idle-ms N] [--data-dir PATH] [--no-clipboard]
  autostart [status|enable|disable]  Manage background launch at login
  ui                              Open clipboard history (setup on first launch)
  capture                         Synthetic 5K transport probe
  capture --live [--mode region|monitor|all|delay-ms N]
  capture --file INPUT.png --action copy|path|pin|ocr|qr|save
  recall [OFFSET]                 Reopen a capture (0 = latest)
  history
  clip status|pause|resume|prune
  clip list | clip search QUERY [--substring] [--favorites] [--limit N]
    Both accept --folder ID and --tag TAG
  clip paste ID [--plain]
  clip path|fav|pin|delete ID | clip path --json
  clip folders [create NAME [PARENT]|delete ID|move ID FOLDER|-]
  clip tags add|remove ID TAG | clip snippets [set ID KEY|remove ID]
  clip queue [enqueue ID|pop|clear|status] | clip semantic QUERY [--limit N]
  clip transform ID KIND | clip timeline|formats ID
  clip rules [set ID TRIGGER PATTERN ACTION [off]|remove ID]
  sync status|peers|enable|disable|pair ADDR|accept|confirm CHALLENGE_ID yes|no|unpair ID
  sync route add|remove DEVICE_ID ADDR
  sync probe DEVICE_ID
  settings | shelf [add ID|remove ID|clear] | draw [close]
  hotkeys [list|set ACTION SHORTCUT|-|reset]
  prefs [--theme system|light|dark|rice-paper|distant-hills] [--lang system|zh|en]
        [--snap smart|window|off] [--cards|--list] [--hide-tool NAME]
  collage [h|v|horizontal|vertical|grid|bento OUTPUT.png INPUT.png ...]
  pdf OUTPUT.pdf [--page fit|a4|letter] [--split-height N] INPUT.png ...
  batch-export OUTPUT_DIR [--scale-percent N | --max-dim N] INPUT.png ...
  split INPUT.png SLICES vertical|horizontal OUTPUT_DIR
  pin workspace list|save NAME|restore NAME
  pin INPUT.png | pin --file PATH | pin --text TEXT | pin --close ID
  translate --live | translate [--provider NAME] TARGET TEXT [--side-by-side]
  translate status | translate config [--reset] [--provider NAME] [--endpoint URL]
    [--model NAME] [--api-key-file PATH | --api-key-env VAR] [--pack-dir PATH]
    Providers: auto, apple, bergamot, firefox, bilibili, ollama, openai, responses, messages, deepl, glossary
    First interactive translation offers Bilibili (text only) or always offline (auto).
    Scripts use auto until a service is selected. --provider applies to one request.
  models [status|install ocr|en-zh|zh-en|translate|all [--from CACHE_DIR]]
  math TEXT [--svg]
  qr INPUT.png                    Scan QR codes locally without OCR
  ocr INPUT.png                   Offer local OCR setup in a terminal if needed
  media gif|apng|webp|h264|hevc OUTPUT FRAME_MS INPUT.png ... [--trim START_MS END_MS]
  record select | record start FORMAT OUTPUT|- FPS X Y W H [--countdown N] [--preview] [--audio]
    --audio captures system output only (supported MP4 encoders, off by default)
  record status|pause|resume|stop [--trim START_MS END_MS]
  record export FORMAT OUTPUT|- START_MS END_MS | record discard
  scroll select | scroll start X Y W H | scroll status|stop
  worker vision [--idle-ms N] | worker media [FORMAT OUTPUT FRAME_MS INPUT.png ...]
  worker sync
  Vault uses CRISP_VAULT_PASSPHRASE or CRISP_VAULT_PASSPHRASE_FILE
  Sync requires --features sync. MP4 uses --features hardware-mp4 (macOS/Windows)
  or --features linux-ffmpeg (Linux, external H.264 software encoder).
  mcp [grant|revoke capture|history|ocr]
  ping | status | pressure | shutdown";

fn record_extension(format: crisp_ipc::RecordFormat) -> &'static str {
    use crisp_ipc::RecordFormat::*;
    match format {
        Gif => "gif",
        Webp => "webp",
        Apng => "png",
        Mp4H264 | Mp4Hevc => "mp4",
    }
}

fn config(value: Option<&str>) -> io::Result<LifecycleConfig> {
    let mut config = LifecycleConfig::default();
    let from_env = env::var("CRISP_WARM_IDLE_MS").ok();
    if let Some(ms) = value.or(from_env.as_deref()) {
        let ms = ms
            .parse::<u32>()
            .ok()
            .filter(|ms| *ms != 0)
            .ok_or_else(|| io::Error::other("expected a positive 32-bit millisecond timeout"))?;
        config.warm_idle = Duration::from_millis(ms.into());
    }
    Ok(config)
}

#[cfg(any(target_os = "macos", test))]
fn finder_args<'a>(mut args: &'a [&'a str]) -> &'a [&'a str] {
    while let [arg, rest @ ..] = args
        && arg.starts_with("-psn_")
    {
        args = rest;
    }
    args
}

#[cfg(any(target_os = "macos", test))]
fn bundle_launch(exe: &std::path::Path, isolated: bool) -> bool {
    !isolated
        && exe.ends_with("Contents/MacOS/crisp")
        && exe.ancestors().nth(3).and_then(std::path::Path::extension) == Some("app".as_ref())
}

#[cfg(any(windows, test))]
fn windows_tray(runtime_dir: Option<&std::ffi::OsStr>) -> bool {
    runtime_dir.is_none()
}

fn start_at_login() -> io::Result<()> {
    #[cfg(windows)]
    {
        crisp_platform::autostart::detach_login_console();
        // Some Windows compatibility hosts accept a second first-instance
        // pipe. Check the authenticated agent before binding. The exclusive
        // bind below still arbitrates concurrent launches on Windows.
        if matches!(cli::call(Message::Ping), Ok(Message::Pong)) {
            return Ok(());
        }
    }
    let listener = match ControlListener::bind() {
        Ok(listener) => listener,
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Ok(()),
        Err(e) => return Err(e),
    };
    let options: &[&str] = if env::var_os("CRISP_RUNTIME_DIR").is_some() {
        &[]
    } else if cfg!(target_os = "linux") {
        &["--hotkeys"]
    } else {
        &["--tray"]
    };
    agent::run(listener, options, Startup::Login)
}

fn launch(open_ui: bool) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let tray = env::current_exe()
        .is_ok_and(|exe| bundle_launch(&exe, env::var_os("CRISP_RUNTIME_DIR").is_some()));
    #[cfg(windows)]
    let tray = windows_tray(env::var_os("CRISP_RUNTIME_DIR").as_deref());
    #[cfg(not(any(target_os = "macos", windows)))]
    let tray = false;
    let desktop = open_ui
        || tray
        || (cfg!(target_os = "linux")
            && env::var_os("CRISP_RUNTIME_DIR").is_none()
            && (env::var_os("DISPLAY").is_some() || env::var_os("WAYLAND_DISPLAY").is_some()));
    match ControlListener::bind() {
        Ok(listener) => agent::run(
            listener,
            if tray {
                &["--tray"]
            } else if desktop {
                &["--hotkeys"]
            } else {
                &[]
            },
            if desktop {
                Startup::Desktop
            } else {
                Startup::Agent
            },
        ),
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => cli::run(if desktop {
            Message::HistoryOpen
        } else {
            Message::Activate
        }),
        Err(e) => Err(e),
    }
}

#[cfg(feature = "vision")]
fn models(args: &[&str]) -> io::Result<()> {
    use crisp_vision::{BergamotPackProvider, OcrPackProvider, models};
    let dir = agent::data_dir()?;
    let cache = match args {
        ["install", _, "--from", path] => Some(std::path::absolute(path)?),
        ["install", _] => None,
        [] | ["status"] => {
            let managed = BergamotPackProvider::managed(&dir);
            let forward = managed.availability("en", "zh");
            let reverse = managed.availability("zh", "en");
            println!(
                "{}",
                serde_json::json!({
                    "can_install":models::CAN_INSTALL,
                    "ocr": OcrPackProvider::from_dir(dir.join("packs/ppocr")).availability(),
                    "en-zh":forward,
                    "zh-en":reverse,
                    "translate":if forward == reverse { forward } else { crisp_core::Availability::NeedsUserGesture }
                })
            );
            return Ok(());
        }
        _ => return Err(io::Error::other(USAGE)),
    };
    let kinds = match args[1] {
        "all" => &["ocr", "translate"][..],
        "ocr" | "en-zh" | "zh-en" | "translate" => &args[1..2],
        _ => return Err(io::Error::other(USAGE)),
    };
    for kind in kinds {
        models::install(&dir, kind, cache.as_deref())?;
    }
    models(&[])
}

#[cfg(feature = "vision")]
fn install_from_ui(kind: &str) -> io::Result<()> {
    // The UI can exit at any point after its last visible window closes. Let
    // a separate CLI process own the download, validation and staging files.
    use std::process::{Command, Stdio};
    let mut command = Command::new(env::current_exe()?);
    command
        .args(["models", "install", kind])
        .env("CRISP_DATA_DIR", agent::data_dir()?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    if command.status()?.success() {
        Ok(())
    } else {
        Err(io::Error::other("model setup failed"))
    }
}

fn dispatch(args: &[&str]) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let args = finder_args(args);
    #[cfg(any(
        feature = "vision",
        feature = "hardware-mp4",
        all(target_os = "linux", feature = "linux-ffmpeg")
    ))]
    if matches!(args, ["ui", "--interactive" | "--managed"]) {
        #[cfg(feature = "vision")]
        {
            crisp_ui::settings::install_ocr_probes(
                || crisp_vision::capabilities().ocr,
                crisp_vision::needs_ocr_install,
            );
            if crisp_vision::models::CAN_INSTALL {
                crisp_ui::settings::install_pack_manager(install_from_ui);
            }
        }
        #[cfg(any(
            feature = "hardware-mp4",
            all(target_os = "linux", feature = "linux-ffmpeg")
        ))]
        crisp_ui::editor::install_mp4_probe(workers::mp4_available);
        #[cfg(any(
            feature = "hardware-mp4",
            all(target_os = "linux", feature = "linux-ffmpeg")
        ))]
        crisp_ui::editor::install_audio_probe(|| {
            crisp_platform::system_audio_availability() == crisp_core::Availability::Available
                && crisp_media::system_audio_encoding_available()
        });
    }
    match args {
        [] => launch(false),
        ["agent", options @ ..] => agent::run(ControlListener::bind()?, options, Startup::Agent),
        ["--autostart"] => start_at_login(),
        ["autostart", args @ ..] => {
            use crisp_platform::autostart;
            let on = match args {
                [] | ["status"] => autostart::enabled()?,
                ["enable"] => autostart::set_enabled(true)?,
                ["disable"] => autostart::set_enabled(false)?,
                _ => return Err(io::Error::other(USAGE)),
            };
            println!("{}", if on { "enabled" } else { "disabled" });
            Ok(())
        }
        ["ui"] => match env::var("CRISP_OVERLAY") {
            Ok(mode) => crisp_ui::run_overlay(&mode).map_err(io::Error::other),
            Err(_) => launch(true),
        },
        ["ui", "--interactive"] => crisp_ui::run_interactive_host().map_err(io::Error::other),
        ["ui", "--managed"] => match crisp_ui::run_managed() {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::ConnectionReset
                ) =>
            {
                Ok(())
            }
            result => result,
        },
        ["worker", name, options @ ..] => workers::run(name, options),
        ["hotkeys", args @ ..] => cli::run(cli::hotkeys(args)?),
        ["media", args @ ..] => cli::run(cli::media::export(args)?),
        ["record" | "scroll", ..] => cli::run(cli::media::live(args)?),
        ["translate", args @ ..] => cli::run(cli::translation(args)?),
        #[cfg(feature = "vision")]
        ["models", args @ ..] => models(args),
        ["math", text] => cli::run(Message::MathRequest {
            spans: cli::lines(text)?,
        }),
        ["math", text, "--svg"] => cli::run(Message::MathSvgRequest(cli::lines(text)?)),
        ["qr", path] | ["capture", "--file", path, "--action", "qr"] => cli::run(Message::QrFile(
            std::path::absolute(path)?.to_string_lossy().into_owned(),
        )),
        ["ocr", path] => cli::run(Message::OcrFile(
            std::path::absolute(path)?.to_string_lossy().into_owned(),
        )),
        ["capture"] => cli::run(Message::CaptureRequest),
        ["recall"] => cli::run(Message::CaptureRecall { offset: 0 }),
        ["recall", n] => cli::run(Message::CaptureRecall {
            offset: n.parse().map_err(io::Error::other)?,
        }),
        ["capture", "--live"] | ["capture", "--live", "--mode", "region"] => {
            cli::run(Message::CaptureWithMode(Mode::Region))
        }
        ["capture", "--live", "--mode", "monitor"] => {
            cli::run(Message::CaptureWithMode(Mode::FullMonitor))
        }
        ["capture", "--live", "--mode", "all"] => {
            cli::run(Message::CaptureWithMode(Mode::AllMonitors))
        }
        ["capture", "--live", "--mode", "delay-ms", n] | ["capture", "--live", "--delay-ms", n] => {
            cli::run(Message::CaptureWithMode(Mode::DelayedMs(
                n.parse().map_err(io::Error::other)?,
            )))
        }
        ["capture", "--file", path, "--action", action] => cli::run(Message::ImportPng {
            path: std::path::absolute(path)?.to_string_lossy().into_owned(),
            action: match *action {
                "pin" => Action::Pin,
                "copy" => Action::CopyImage,
                "path" => Action::CopyPath,
                "save" => Action::SavePng(None),
                "ocr" => Action::RunOcr,
                _ => return Err(io::Error::other(USAGE)),
            },
        }),
        ["sync", args @ ..] => {
            use crisp_ipc::SyncControlRequest::*;
            cli::run(Message::SyncControlRequest(match args {
                ["status"] => Status,
                ["peers"] => ListPeers,
                ["enable"] => SetEnabled(true),
                ["disable"] => SetEnabled(false),
                ["pair", address] => Pair {
                    address: (*address).into(),
                },
                ["accept"] => Pair {
                    address: "listen".into(),
                },
                ["confirm", challenge, answer @ ("yes" | "no")]
                    if challenge.len() == 16
                        && challenge.bytes().all(|b| b.is_ascii_hexdigit()) =>
                {
                    ConfirmSas {
                        address: challenge.to_ascii_lowercase(),
                        accepted: *answer == "yes",
                    }
                }
                ["unpair", id] => Unpair((*id).into()),
                ["route", "add", id, addr] => AddRoute {
                    device_id_hex: (*id).into(),
                    address: (*addr).into(),
                },
                ["route", "remove", id, addr] => RemoveRoute {
                    device_id_hex: (*id).into(),
                    address: (*addr).into(),
                },
                ["probe", id] => ProbePeer((*id).into()),
                _ => return Err(io::Error::other(USAGE)),
            }))
        }
        ["settings"] => cli::run(Message::SettingsOpen),
        ["prefs", args @ ..] => cli::run(cli::preferences(args)?),
        ["shelf"] => cli::run(Message::ShelfOpen),
        ["shelf", "add", n] => cli::run(Message::ShelfAdd(crisp_core::EventId(
            n.parse().map_err(io::Error::other)?,
        ))),
        ["shelf", "remove", n] => cli::run(Message::ShelfRemove(crisp_core::EventId(
            n.parse().map_err(io::Error::other)?,
        ))),
        ["shelf", "clear"] => cli::run(Message::ShelfClear),
        ["draw"] => cli::run(Message::FullScreenDrawOpen),
        ["draw", "close"] => cli::run(Message::FullScreenDrawClose),
        ["pdf", output, args @ ..] => cli::run(cli::studio::pdf(output, args)?),
        ["batch-export", dir, args @ ..] => cli::run(cli::studio::batch(dir, args)?),
        ["collage"] => cli::run(Message::CollageOpen(vec![])),
        ["collage", layout, output, paths @ ..] => cli::run(Message::CollageExport {
            layout: (*layout).into(),
            output: cli::absolute(output)?,
            paths: paths
                .iter()
                .map(|p| cli::absolute(p))
                .collect::<io::Result<_>>()?,
        }),
        [
            "split",
            input,
            n,
            direction @ ("vertical" | "horizontal"),
            output,
        ] => cli::run(Message::SplitImageRequest {
            input: cli::absolute(input)?,
            slices: n.parse().map_err(io::Error::other)?,
            vertical: *direction == "vertical",
            output_dir: cli::absolute(output)?,
        }),
        ["pin", "workspace", args @ ..] => {
            use crisp_ipc::PinWorkspaceRequest::*;
            cli::run(Message::PinWorkspaceRequest(match args {
                ["list"] => List,
                ["save", name] => Save((*name).into()),
                ["restore", name] => Restore((*name).into()),
                _ => return Err(io::Error::other(USAGE)),
            }))
        }
        ["history"] => cli::run(Message::HistoryOpen),
        ["pin", "--file", path] => cli::run(Message::PinOpenFile(
            crisp_ipc::PinFileDto::from_path(&std::path::absolute(path)?)?,
        )),
        ["pin", "--text", text] => cli::run(Message::PinOpen(crisp_ipc::PinOpenDto {
            pin_id: 0,
            title: String::new(),
            text_snippet: Some((*text).into()),
            snapshot_desc: None,
            qr_payloads: vec![],
        })),
        ["pin", "--close", id] => {
            cli::run(Message::PinClose(id.parse().map_err(io::Error::other)?))
        }
        ["pin", file] => cli::run(Message::PinFile(
            std::path::absolute(file)?.to_string_lossy().into_owned(),
        )),
        ["clip", args @ ..] => cli::run(cli::clip::request(args)?),
        ["mcp"] => cli::mcp::serve(),
        ["mcp", action @ ("grant" | "revoke"), cap] => cli::mcp::change(action, cap),
        ["status"] => cli::run(Message::StatusRequest),
        ["ping"] => cli::run(Message::Ping),
        ["pressure"] => cli::run(Message::MemoryPressure),
        ["shutdown"] => cli::run(Message::Shutdown),
        ["--help" | "-h"] => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(io::Error::other(USAGE)),
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    if let Err(err) = dispatch(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
        eprintln!("crisp: {err}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn only_leading_finder_arguments_are_removed() {
        assert!(finder_args(&[]).is_empty());
        assert!(finder_args(&["-psn_0_12345"]).is_empty());
        assert_eq!(
            finder_args(&["-psn_0_1", "-psn_0_2", "agent", "--tray"]),
            ["agent", "--tray"]
        );
        let query = ["clip", "search", "-psn_0_3"];
        assert_eq!(finder_args(&query), query);
        assert_eq!(finder_args(&["-psn"]), ["-psn"]);
    }

    #[test]
    fn windows_launch_uses_the_tray_unless_runtime_is_overridden() {
        assert!(windows_tray(None));
        assert!(!windows_tray(Some(r"C:\isolated".as_ref())));
        assert!(!windows_tray(Some("".as_ref())));
    }

    #[test]
    fn automatic_tray_requires_a_bundle_and_no_runtime_override() {
        let exe = Path::new("/Applications/My Crisp.app/Contents/MacOS/crisp");
        assert!(bundle_launch(exe, false));
        assert!(!bundle_launch(exe, true));
        for path in [
            "/usr/local/bin/crisp",
            "/tmp/Contents/MacOS/crisp",
            "/tmp/Crisp.app/Contents/MacOS/helper",
            "/tmp/Crisp.app/Resources/Contents/MacOS/crisp",
            "/tmp/Crisp.app/Contents/bin/crisp",
        ] {
            assert!(!bundle_launch(Path::new(path), false), "{path}");
        }
    }
}
