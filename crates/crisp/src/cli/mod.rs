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
            | Message::RecordPreviewExport(_)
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

pub fn hotkeys(args: &[&str]) -> io::Result<Message> {
    use ipc::HotkeyActionDto::*;
    Ok(match args {
        [] | ["list"] => Message::HotkeysRequest,
        ["reset"] => Message::HotkeysUpdate(Vec::new()),
        ["set", action, spec] => {
            let action = match action.to_ascii_lowercase().as_str() {
                "captureregion" | "region" => CaptureRegion,
                "capturefulldisplay" | "display" => CaptureFullDisplay,
                "clipboardhistory" | "history" => ClipboardHistory,
                "scrollcapture" | "scroll" => ScrollCapture,
                "recordregion" | "record" => RecordRegion,
                "quicktranslate" | "translate" => QuickTranslate,
                "recall" => RecallLast,
                "shelf" => Shelf,
                "collage" => Collage,
                "draw" => Draw,
                "settings" => Settings,
                _ => return Err(io::Error::other("unknown hotkey action")),
            };
            Message::HotkeysUpdate(vec![ipc::HotkeyBindingDto {
                action,
                shortcut: (*spec != "-").then(|| spec.to_string()),
            }])
        }
        _ => return Err(io::Error::other(crate::USAGE)),
    })
}

pub fn preferences(args: &[&str]) -> io::Result<Message> {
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
    apply_preferences(&mut prefs, args)?;
    Ok(Message::UpdateUiPreferences(prefs))
}

fn apply_preferences(prefs: &mut ipc::UiPreferencesDto, mut args: &[&str]) -> io::Result<()> {
    while !args.is_empty() {
        args = match args {
            ["--theme", name, rest @ ..] => {
                prefs.theme = match *name {
                    "system" => ipc::UiThemeDto::System,
                    "light" => ipc::UiThemeDto::Light,
                    "dark" => ipc::UiThemeDto::Dark,
                    "rice-paper" => ipc::UiThemeDto::RicePaper,
                    "distant-hills" => ipc::UiThemeDto::DistantHills,
                    _ => {
                        return Err(io::Error::other(
                            "expected --theme system|light|dark|rice-paper|distant-hills",
                        ));
                    }
                };
                rest
            }
            ["--lang", name, rest @ ..] => {
                prefs.language = match *name {
                    "system" => ipc::UiLanguageDto::System,
                    "zh" => ipc::UiLanguageDto::ZhCn,
                    "en" => ipc::UiLanguageDto::En,
                    _ => return Err(io::Error::other("expected --lang system|zh|en")),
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
                if let Some((_, position)) = prefs
                    .controls
                    .toolbar
                    .iter_mut()
                    .find(|(name, _)| name.eq_ignore_ascii_case(tool))
                {
                    *position = ipc::ToolbarPosition::Hidden;
                } else if !prefs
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
    Ok(())
}

#[test]
fn preferences_support_all_themes_and_languages_with_layout_and_tools() -> io::Result<()> {
    use ipc::{UiLanguageDto as Lang, UiThemeDto as Theme};

    assert_eq!(preferences(&[])?, Message::UiPreferencesRequest);
    let mut prefs = ipc::UiPreferencesDto::default();
    for (theme, expected) in [
        ("light", Theme::Light),
        ("dark", Theme::Dark),
        ("rice-paper", Theme::RicePaper),
        ("distant-hills", Theme::DistantHills),
        ("system", Theme::System),
    ] {
        apply_preferences(&mut prefs, &["--theme", theme])?;
        assert_eq!(prefs.theme, expected);
    }
    for (lang, expected) in [
        ("zh", Lang::ZhCn),
        ("en", Lang::En),
        ("system", Lang::System),
    ] {
        apply_preferences(&mut prefs, &["--lang", lang])?;
        assert_eq!(prefs.language, expected);
    }
    apply_preferences(
        &mut prefs,
        &["--lang", "zh", "--cards", "--hide-tool", "Pen"],
    )?;
    assert!(prefs.history_card_layout);
    apply_preferences(
        &mut prefs,
        &["--theme", "rice-paper", "--list", "--hide-tool", "pen"],
    )?;
    assert!(!prefs.history_card_layout);
    assert_eq!(prefs.hidden_tools, ["pen"]);
    assert_eq!(
        (prefs.theme, prefs.language),
        (Theme::RicePaper, Lang::ZhCn)
    );
    Ok(())
}

#[test]
fn preferences_reject_missing_or_unknown_values() {
    for args in [
        &["--theme"][..],
        &["--theme", "neon"],
        &["--lang"],
        &["--lang", "fr"],
        &["--hide-tool", "Select"],
        &["--unknown"],
    ] {
        assert!(
            apply_preferences(&mut Default::default(), args).is_err(),
            "{args:?}"
        );
    }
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
            | Message::RecordStartOptions(_)
            | Message::CaptureSelectScroll
            | Message::CaptureSelectRecord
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
        Message::HotkeysState(state) => println!("{}", serde_json::to_string(&state)?),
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
        Message::RecordPausedState {
            paused,
            countdown_secs,
            duration_ms,
        } => println!(
            "{}",
            serde_json::json!({"paused":paused,"countdown_secs":countdown_secs,"duration_ms":duration_ms})
        ),
        Message::RecordPreviewReady(meta) => println!("{}", serde_json::to_string(&meta)?),
        Message::RecordPreviewWithAudio(meta) => {
            let mut preview = serde_json::to_value(meta)?;
            preview["capture_audio"] = true.into();
            println!("{preview}");
        }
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
