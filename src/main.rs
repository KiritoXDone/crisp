#![forbid(unsafe_code)]

mod agent;
mod cli;
mod image;
#[cfg(feature = "sync")]
mod sync_data;
mod workers;

use crisp_core::LifecycleConfig;
use crisp_ipc::{CaptureCommitAction as Action, CaptureMode as Mode, ControlListener, Message};
use std::{env, io, process::ExitCode, time::Duration};

const USAGE: &str = "Usage: crisp [COMMAND]
  agent [--vault] [--tray] [--warm-idle-ms N] [--data-dir PATH] [--no-clipboard]
  ui [--managed|--interactive]
  capture                         Synthetic 5K transport probe
  capture --live [--mode region|monitor|all|delay-ms N]
  capture --file INPUT.png --action copy|path|pin|ocr|save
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
  sync status|peers|enable|disable|pair ADDR|accept|confirm ADDR yes|no|unpair ID
  settings | shelf [add ID|remove ID|clear] | draw [close]
  prefs [--theme system|light|dark] [--cards|--list] [--hide-tool NAME]
  collage [h|v|horizontal|vertical|grid|bento OUTPUT.png INPUT.png ...]
  pdf OUTPUT.pdf [--page fit|a4|letter] [--split-height N] INPUT.png ...
  batch-export OUTPUT_DIR [--scale-percent N | --max-dim N] INPUT.png ...
  split INPUT.png SLICES vertical|horizontal OUTPUT_DIR
  pin workspace list|save NAME|restore NAME
  pin INPUT.png | pin --file PATH | pin --text TEXT | pin --close ID
  translate --live | translate en|zh TEXT [--side-by-side] | math TEXT [--svg]
  ocr INPUT.png
  media gif|apng|webp|h264|hevc OUTPUT FRAME_MS INPUT.png ... [--trim START_MS END_MS]
  record start FORMAT OUTPUT FPS X Y W H | record status|stop [--trim START_MS END_MS]
  scroll start X Y W H [--auto] | scroll status|stop
  worker vision [--idle-ms N] | worker media [FORMAT OUTPUT FRAME_MS INPUT.png ...]
  worker sync
  Vault uses CRISP_VAULT_PASSPHRASE or CRISP_VAULT_PASSPHRASE_FILE
  Sync requires --features sync and MP4 requires --features hardware-mp4
  mcp [grant|revoke capture|history|ocr]
  ping | status | pressure | shutdown";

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

fn dispatch(args: &[&str]) -> io::Result<()> {
    match args {
        [] => match ControlListener::bind() {
            Ok(listener) => agent::run(listener, &[]),
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => cli::run(Message::Activate),
            Err(e) => Err(e),
        },
        ["agent", options @ ..] => agent::run(ControlListener::bind()?, options),
        ["ui"] => crisp_ui::run().map_err(|e| io::Error::other(e.to_string())),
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
        ["media", args @ ..] => cli::run(cli::media::export(args)?),
        ["record" | "scroll", ..] => cli::run(cli::media::live(args)?),
        ["translate", "--live"] => cli::run(Message::QuickTranslateCapture),
        ["translate", target, text] | ["translate", target, text, "--side-by-side"] => {
            cli::run(Message::TranslateRequest {
                spans: cli::lines(text)?,
                target_lang: (*target).into(),
                side_by_side: args.len() == 4,
            })
        }
        ["math", text] => cli::run(Message::MathRequest {
            spans: cli::lines(text)?,
        }),
        ["math", text, "--svg"] => cli::run(Message::MathSvgRequest(cli::lines(text)?)),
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
                ["confirm", address, answer @ ("yes" | "no")] => ConfirmSas {
                    address: (*address).into(),
                    accepted: *answer == "yes",
                },
                ["unpair", id] => Unpair((*id).into()),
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
