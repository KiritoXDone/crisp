//! One bounded request per authenticated connection. No direct platform,
//! clipboard history or capture access from CLI/MCP.
pub mod clip;
pub mod mcp;
pub mod media;
pub mod studio;
use crisp_core::SessionId;
use crisp_ipc::{self as ipc, Frame, Message};
use std::{
    io, thread,
    time::{Duration, Instant},
};

pub fn call(message: Message) -> io::Result<Message> {
    Ok(call_frame(message)?.message)
}

fn call_frame(message: Message) -> io::Result<Frame> {
    // A concurrent default launch can hold the singleton lock a moment
    // before its socket becomes connectable.
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut stream = loop {
        match ipc::connect() {
            Err(e)
                if message == Message::Activate
                    && Instant::now() < deadline
                    && matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            result => break result?,
        }
    };
    let delay = match &message {
        Message::CaptureWithMode(ipc::CaptureMode::DelayedMs(ms)) => {
            Duration::from_millis((*ms).into())
        }
        _ => Duration::ZERO,
    };
    let timeout = if matches!(
        message,
        Message::ExportMedia { .. }
            | Message::ExportApng { .. }
            | Message::RecordStop { .. }
            | Message::SyncControlRequest(ipc::SyncControlRequest::ProbePeer(_))
            | Message::ScrollCaptureStop
    ) {
        Duration::from_secs(310)
    } else {
        Duration::from_secs(60) + delay
    };
    ipc::set_timeout(&stream, Some(timeout))?;
    let request = Frame {
        request_id: 1,
        session_id: SessionId(0),
        message,
    };
    request.write(&mut stream)?;
    let response = ipc::read_until(&stream, Instant::now() + timeout)?;
    let prompt = matches!(
        request.message,
        Message::SyncControlRequest(ipc::SyncControlRequest::Pair { .. })
    ) && matches!(
        response.message,
        Message::SyncControlResponse(ipc::SyncControlResponse::SasPrompt { .. })
    );
    if response.request_id != request.request_id
        || (response.session_id != request.session_id) != prompt
    {
        return Err(io::Error::other("mismatched control response"));
    }
    Ok(response)
}

pub fn absolute(path: &str) -> io::Result<String> {
    Ok(std::path::absolute(path)?.to_string_lossy().into_owned())
}

pub fn preferences(mut args: &[&str]) -> io::Result<Message> {
    if args.is_empty() {
        return Ok(Message::UiPreferencesRequest);
    }
    let mut prefs = match call(Message::UiPreferencesRequest)? {
        Message::UiPreferencesState(prefs) => prefs,
        Message::Error(code) => {
            return Err(io::Error::other(format!(
                "Cannot load preferences ({code:?})"
            )));
        }
        _ => return Err(io::Error::other("unexpected preferences response")),
    };
    while !args.is_empty() {
        args = match args {
            ["--theme", name, rest @ ..] => {
                prefs.theme = match *name {
                    "system" => ipc::UiThemeDto::System,
                    "light" => ipc::UiThemeDto::Light,
                    "dark" => ipc::UiThemeDto::Dark,
                    _ => return Err(io::Error::other("expected --theme system|light|dark")),
                };
                rest
            }
            [layout @ ("--list" | "--cards"), rest @ ..] => {
                prefs.history_card_layout = *layout == "--cards";
                rest
            }
            ["--hide-tool", tool, rest @ ..] => {
                if !crisp_ui::editor::TOOLS
                    .iter()
                    .any(|(_, label)| *label != "Select" && label.eq_ignore_ascii_case(tool))
                {
                    return Err(io::Error::other("expected a hideable toolbar label"));
                }
                if !prefs
                    .hidden_tools
                    .iter()
                    .any(|item| item.eq_ignore_ascii_case(tool))
                {
                    prefs.hidden_tools.push(tool.to_ascii_lowercase());
                }
                rest
            }
            _ => return Err(io::Error::other(crate::USAGE)),
        };
    }
    Ok(Message::UpdateUiPreferences(prefs))
}

pub fn translation(args: &[&str]) -> io::Result<Message> {
    match args {
        ["--live"] => Ok(Message::QuickTranslateCapture),
        ["status"] => Ok(Message::TranslationStatus),
        ["config", rest @ ..] => {
            let mut options = ipc::TranslationSettingsDto::default();
            let mut args = rest;
            while !args.is_empty() {
                match args {
                    ["--reset", tail @ ..] => {
                        options.reset = true;
                        args = tail;
                    }
                    [flag, value, tail @ ..] if !value.starts_with("--") => {
                        match *flag {
                            "--provider" => options.provider = Some((*value).into()),
                            "--endpoint" => options.endpoint = Some((*value).into()),
                            "--model" => options.model = Some((*value).into()),
                            "--api-key-file" => options.api_key_file = Some(absolute(value)?),
                            "--api-key-env" => options.api_key_env = Some((*value).into()),
                            "--pack-dir" => options.pack_dir = Some(absolute(value)?),
                            _ => return Err(io::Error::other(crate::USAGE)),
                        }
                        args = tail;
                    }
                    _ => return Err(io::Error::other(crate::USAGE)),
                }
            }
            Ok(Message::TranslationConfig(options))
        }
        ["--provider", provider, target, text]
        | ["--provider", provider, target, text, "--side-by-side"] => {
            Ok(Message::TranslateWithProvider {
                spans: lines(text)?,
                target_lang: (*target).into(),
                provider: (*provider).into(),
                side_by_side: args.len() == 5,
            })
        }
        [target, text] | [target, text, "--side-by-side"] if !target.starts_with("--") => {
            Ok(Message::TranslateRequest {
                spans: lines(text)?,
                target_lang: (*target).into(),
                side_by_side: args.len() == 3,
            })
        }
        _ => Err(io::Error::other(crate::USAGE)),
    }
}

pub fn lines(text: &str) -> io::Result<Vec<ipc::OcrHighlightDto>> {
    let count = text.lines().count();
    if !(1..=ipc::MAX_SPANS).contains(&count) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(text
        .lines()
        .enumerate()
        .map(|(i, line)| ipc::OcrHighlightDto {
            text: line.into(),
            x: 0.,
            y: i as f64 / count as f64,
            w: 1.,
            h: 0.8 / count as f64,
            confidence: 1.,
        })
        .collect())
}

fn path_json(native: &str, wsl: bool) -> io::Result<serde_json::Value> {
    if wsl {
        let path = crisp_clipboard::PathStyle::Wsl.render(native)?;
        let native_path = native.strip_prefix(r"\\?\").unwrap_or(native);
        Ok(serde_json::json!({"path":path,"native_path":native_path}))
    } else {
        Ok(serde_json::json!({"path":native}))
    }
}

#[test]
fn bridge_paths_are_two_renderings_of_one_local_file() {
    let native = r"C:\Users\李\shot.png";
    assert_eq!(
        path_json(native, true).unwrap(),
        serde_json::json!({"path":"/mnt/c/Users/李/shot.png","native_path":native})
    );
    assert_eq!(
        path_json(native, false).unwrap(),
        serde_json::json!({"path":native})
    );
    assert!(path_json(r"\\server\share\shot.png", true).is_err());
}

pub fn run(message: Message) -> io::Result<()> {
    let recall = matches!(message, Message::CaptureRecall { .. });
    let live = matches!(
        message,
        Message::ScrollCaptureStart { .. }
            | Message::RecordStart { .. }
            | Message::QuickTranslateCapture
    );
    let auto = matches!(
        message,
        Message::ScrollCaptureStart {
            auto_scroll: true,
            ..
        }
    );
    let response = call_frame(message)?;
    match response.message {
        Message::TranslationInfo(info) => println!("{info}"),
        Message::TranslationError(error) => return Err(io::Error::other(error)),
        Message::TranslateResponse { blocks, markdown } => println!(
            "{}",
            serde_json::json!({"blocks":blocks,"markdown":markdown})
        ),
        Message::MathResponse { expressions } => {
            println!("{}", serde_json::json!({"expressions":expressions}))
        }
        Message::MathSvgResponse(items) => {
            let (expressions, svg): (Vec<_>, Vec<_>) = items.into_iter().unzip();
            println!(
                "{}",
                serde_json::json!({"expressions":expressions,"svg":svg})
            );
        }
        Message::ScrollCaptureStatus {
            frames,
            height,
            active,
            output_path,
        } => println!(
            "{}",
            serde_json::json!({"frames":frames,"height":height,"active":active,"output_path":output_path})
        ),
        Message::RecordStatus {
            frames,
            duration_ms,
            active,
            output_path,
        } => println!(
            "{}",
            serde_json::json!({"frames":frames,"duration_ms":duration_ms,"active":active,"output_path":output_path})
        ),
        Message::OwnedImagePath(path) => println!(
            "{}",
            path_json(
                &path,
                cfg!(windows) && std::env::var("CRISP_WSL_PATHS").as_deref() == Ok("1")
            )?
        ),
        Message::ShelfState(s) => println!("{}", serde_json::to_string(&s)?),
        Message::PinWorkspaceResponse(s) => println!("{}", serde_json::to_string(&s)?),
        Message::SyncControlResponse(ipc::SyncControlResponse::SasPrompt { peer_id_hex, sas }) => {
            println!(
                "{}",
                serde_json::json!({"SasPrompt":{"peer_id_hex":peer_id_hex,"sas":sas,
                "challenge_id":format!("{:016x}",response.session_id.0)}})
            );
        }
        Message::SyncControlResponse(ipc::SyncControlResponse::RouteStatus {
            enabled,
            device_id_hex,
            listen_addrs,
            paired_count,
            tailscale_available,
        }) => {
            println!(
                "{}",
                serde_json::json!({"Status":{"enabled":enabled,"device_id_hex":device_id_hex,
                "listen_addr":listen_addrs.first(),"listen_addrs":listen_addrs,"paired_count":paired_count,
                "tailscale_available":tailscale_available}})
            );
        }
        Message::SyncControlResponse(ipc::SyncControlResponse::RoutePeers(peers)) => {
            let rows = peers
                .into_iter()
                .map(|entry| {
                    let mut row = serde_json::to_value(entry.peer)?;
                    row["active_route"] = serde_json::json!(
                        entry.routes.iter().find(|r| r.active).map(|r| &r.address)
                    );
                    row["routes"] = serde_json::to_value(entry.routes)?;
                    Ok(row)
                })
                .collect::<serde_json::Result<Vec<_>>>()?;
            println!("{}", serde_json::json!({"Peers":rows}));
        }
        Message::SyncControlResponse(s) => println!("{}", serde_json::to_string(&s)?),
        Message::SettingsResponse(s) => println!("{}", serde_json::to_string(&s)?),
        Message::UiPreferencesState(s) => println!("{}", serde_json::to_string(&s)?),
        Message::HistoryOrgResponse(s) => println!("{}", serde_json::to_string(&s)?),
        Message::VisionResponse(s) => println!("{}", serde_json::to_string(&s)?),
        Message::ClipboardStatusResponse(s) => println!("{}", serde_json::to_string(&s)?),
        Message::HistorySearchResults(s) => println!("{}", serde_json::to_string(&s)?),
        Message::HistoryActionResult(s) => println!("{}", serde_json::to_string(&s)?),
        Message::PinOpened(id) => println!("pin_id={id}"),
        Message::OverlayResult(s) => println!("{}", serde_json::to_string(&s)?),
        Message::Pong => println!("pong"),
        Message::StatusResponse(s) => println!(
            "agent_pid={} ui_pid={} leases={} mapped={} released={} clean_exits={} failed_exits={} handoff_ns={} release_ns={}",
            s.agent_pid,
            s.ui_pid.unwrap_or(0),
            s.leases,
            s.mapped,
            s.released,
            s.clean_exits,
            s.failed_exits,
            s.last_handoff_ns,
            s.last_release_ns,
        ),
        Message::Error(ipc::ErrorCode::PermissionDenied) if live => {
            let hint = if auto {
                "Check Screen Recording and input permissions, or retry without --auto to scroll manually."
            } else {
                "Check Screen Recording permission for Crisp."
            };
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("NeedsPermission (PermissionDenied). {hint}"),
            ));
        }
        Message::Error(ipc::ErrorCode::Unsupported) if auto => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Unsupported capture or wheel input. Retry without --auto to scroll manually.",
            ));
        }
        Message::Error(ipc::ErrorCode::InvalidRequest) if recall => {
            return Err(io::Error::other("No readable capture at this offset"));
        }
        Message::Error(code) => {
            return Err(io::Error::other(format!("{code:?}")));
        }
        _ => return Err(io::Error::other("unexpected control response")),
    }
    Ok(())
}
