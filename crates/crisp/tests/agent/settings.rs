//! Run the coordinator with an IPC-only stand-in for the settings window.
//! Re-enter this test in each child so we can exercise the real worker and
//! private handshake without a display, global environment changes or test
//! commands in the shipping binary.
use super::super::{Agent, Event, Peer, Startup};
use crisp_core::SessionId;
use crisp_ipc::{
    self as ipc, Frame, Message, TranslationSettingsDto, UiLanguageDto, UiPreferencesDto,
    UiThemeDto,
};
use std::{env, io, path::Path, process, sync::mpsc, time::Duration};

const TEST: &str = "agent::vision::settings::interactive_settings";
const ROLE: &str = "CRISP_TEST_SETTINGS_ROLE";

#[test]
fn interactive_settings() -> io::Result<()> {
    match env::var(ROLE).as_deref() {
        Ok("ui") => return settings_window(),
        Ok("vision") => return crate::workers::run("vision", &[]),
        Ok("agent") => return coordinator(),
        _ => {}
    }
    let dir = super::super::history::private_tempdir()?;
    let mut command = process::Command::new(env::current_exe()?);
    for (key, _) in env::vars_os() {
        if key.to_string_lossy().starts_with("CRISP_TRANSLATE_") {
            command.env_remove(key);
        }
    }
    assert!(
        command
            .args(["--exact", TEST])
            .env(ROLE, "agent")
            .env("CRISP_DATA_DIR", dir.path())
            .env("CRISP_TEST_KEY", "credential-must-stay-local")
            .status()?
            .success()
    );
    let saved: UiPreferencesDto =
        serde_json::from_slice(&std::fs::read(dir.path().join("ui_prefs.json"))?)?;
    assert_eq!(saved, prefs(UiThemeDto::DistantHills, UiLanguageDto::En));
    assert!(!dir.path().join("history.sqlite3").exists());
    Ok(())
}

fn coordinator() -> io::Result<()> {
    let (events, receiver) = mpsc::sync_channel(16);
    let data = super::super::data_dir()?;
    let mut agent = Agent::new(Default::default(), events, data);
    let spawn = |role: &str| Peer::spawn_with(["--exact", TEST], Some((ROLE, Path::new(role))));
    let mut host = spawn("ui")?;
    host.negotiate(agent.config, agent.events.clone())?;
    let session = host.session;
    agent.desktop.host = Some(host);
    #[cfg(feature = "vision")]
    {
        agent.vision.peer = Some(spawn("vision")?);
    }
    loop {
        match receiver.recv_timeout(Duration::from_secs(30)).unwrap() {
            Event::Reply(id, frame) if id == session => {
                let saved = match &frame.message {
                    Message::UpdateUiPreferences(prefs) => {
                        Some(Message::UiPreferencesState(prefs.clone()))
                    }
                    _ => None,
                };
                agent.desktop_reply(frame)?;
                if let Some(saved) = saved {
                    assert_eq!(agent.preferences()?, saved);
                }
            }
            Event::Reply(id, frame) if Some(id) == agent.vision.session() => {
                agent.vision_reply(frame)?;
            }
            Event::Disconnected(id) if id == session => break,
            _ => panic!("unexpected channel event"),
        }
    }
    agent.stop_all(Message::Shutdown);
    assert_eq!(agent.stats.clean_exits, 1);
    Ok(())
}

fn prefs(theme: UiThemeDto, language: UiLanguageDto) -> UiPreferencesDto {
    UiPreferencesDto {
        theme,
        language,
        history_card_layout: true,
        hidden_tools: vec!["pen".into()],
        ..Default::default()
    }
}

fn connect_window() -> io::Result<(ipc::Channel, SessionId)> {
    let mut channel = ipc::inherited()?;
    ipc::set_timeout(&channel, Some(Duration::from_secs(25)))?;
    Frame {
        request_id: 0,
        session_id: SessionId(0),
        message: Message::Hello(process::id()),
    }
    .write(&mut channel)?;
    let hello = Frame::read(&mut channel)?;
    assert!(matches!(hello.message, Message::Negotiated(_)));
    Ok((channel, hello.session_id))
}

#[test]
fn desktop_startup() -> io::Result<()> {
    if env::var(ROLE).as_deref() == Ok("desktop") {
        let (mut channel, session) = connect_window()?;
        for expected in [
            Message::WelcomeOpen,
            Message::WelcomeOpen,
            Message::HistoryOpen,
            Message::HistoryOpen,
            Message::Shutdown,
        ] {
            loop {
                let frame = Frame::read(&mut channel)?;
                assert_eq!(frame.session_id, session);
                if frame.message != Message::HistoryChanged {
                    assert_eq!(frame.message, expected);
                    break;
                }
            }
        }
        return Ok(());
    }

    let dir = super::super::history::private_tempdir()?;
    let (events, _receiver) = mpsc::sync_channel(16);
    let mut agent = Agent::new(Default::default(), events, dir.path().into());
    agent.start_desktop(Startup::Agent, false)?;
    assert!(agent.desktop.host.is_none());
    agent.start_desktop(Startup::Login, false)?;
    assert!(agent.desktop.host.is_none());
    assert!(agent.setup_pending && agent.paused);

    let mut host = Peer::spawn_with(
        ["--exact", "agent::vision::settings::desktop_startup"],
        Some((ROLE, Path::new("desktop"))),
    )?;
    host.negotiate(agent.config, agent.events.clone())?;
    agent.desktop.host = Some(host);
    agent.start_desktop(Startup::Desktop, false)?;
    assert!(agent.paused);
    agent.open_history()?;
    let mut prefs = UiPreferencesDto::default();
    prefs.controls.setup_complete = true;
    agent.save_preferences(&prefs)?;
    assert!(!agent.paused);
    agent.open_history()?;
    // Login honors the saved decision and never emits a window request.
    agent.start_desktop(Startup::Login, false)?;
    assert!(!agent.setup_pending && !agent.paused);
    // Cold start reads the saved decision. Explicit daemon mode stays quiet.
    agent.start_desktop(Startup::Agent, false)?;
    agent.start_desktop(Startup::Desktop, false)?;
    agent.stop_all(Message::Shutdown);
    assert_eq!(agent.stats.clean_exits, 1);
    Ok(())
}

/// Feed the coordinator real monitor events, then exercise the explicit CLI
/// path. An apparently empty Desktop can still have visible setup or history.
#[cfg(unix)]
#[test]
fn system_pressure_keeps_desktop_alive_until_explicit_pressure() -> io::Result<()> {
    use super::super::Client;

    if env::var(ROLE).as_deref() == Ok("pressure") {
        let (channel, session) = connect_window()?;
        for expected in [
            Message::EvictWhenIdle,
            Message::EvictWhenIdle,
            Message::MemoryPressure,
        ] {
            let frame = Frame::read(&channel)?;
            assert_eq!(frame.session_id, session);
            assert_eq!(frame.message, expected);
        }
        return Ok(());
    }

    let dir = super::super::history::private_tempdir()?;
    let (events, receiver) = mpsc::sync_channel(16);
    let (_controls, commands) = mpsc::channel();
    let mut agent = Agent::new(Default::default(), events.clone(), dir.path().into());
    let mut host = Peer::spawn_with(
        [
            "--exact",
            "agent::vision::settings::system_pressure_keeps_desktop_alive_until_explicit_pressure",
        ],
        Some((ROLE, Path::new("pressure"))),
    )?;
    host.negotiate(agent.config, events.clone())?;
    let pid = host.child.id();
    agent.desktop.host = Some(host);
    events.send(Event::Pressure).unwrap();
    events.send(Event::Pressure).unwrap();
    let request = |request_id, message| -> io::Result<_> {
        let (channel, reply) = ipc::Channel::pair()?;
        events
            .send(Event::Request(Client {
                channel,
                request: Frame {
                    request_id,
                    session_id: SessionId(0),
                    message,
                },
            }))
            .unwrap();
        Ok(reply)
    };
    let before = request(1, Message::StatusRequest)?;
    let after = request(2, Message::MemoryPressure)?;
    let _exit = request(3, Message::Shutdown)?;
    agent.serve(receiver, commands)?;
    for (channel, expected_pid, exits) in [(before, Some(pid), 0), (after, None, 1)] {
        let Message::StatusResponse(state) = Frame::read(&channel)?.message else {
            panic!("missing status reply");
        };
        assert_eq!(state.ui_pid, expected_pid);
        assert_eq!(state.clean_exits, exits);
        assert_eq!(state.failed_exits, 0);
    }
    Ok(())
}

#[cfg(feature = "vision")]
#[test]
fn system_pressure_preserves_the_vision_result_and_reclaims_the_worker() -> io::Result<()> {
    let dir = super::super::history::private_tempdir()?;
    let (events, receiver) = mpsc::sync_channel(16);
    let mut agent = Agent::new(Default::default(), events, dir.path().into());
    agent.vision.peer = Some(Peer::spawn_with(
        ["--exact", TEST],
        Some((ROLE, Path::new("vision"))),
    )?);
    let (tx, result) = mpsc::channel();
    agent.vision_text(
        Message::MathRequest {
            spans: vec![ipc::OcrHighlightDto {
                text: "x+1".into(),
                x: 0.,
                y: 0.,
                w: 0.24,
                h: 0.12,
                confidence: 1.,
            }],
        },
        Box::new(move |_, reply| tx.send(reply).unwrap()),
    );
    agent.reclaim_idle();
    let Event::Reply(session, frame) = receiver.recv_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("worker disconnected before returning the expression");
    };
    assert_eq!(agent.vision.session(), Some(session));
    agent.vision_reply(frame)?;
    let Message::MathResponse { expressions } = result.try_recv().unwrap() else {
        panic!("expected the expression from the vision worker");
    };
    assert_eq!(expressions[0].latex, "x + 1");
    assert!(agent.vision.session().is_none());
    Ok(())
}

fn settings_window() -> io::Result<()> {
    let (mut channel, session_id) = connect_window()?;
    let mut request_id = 100;
    let mut request = |message| -> io::Result<Message> {
        request_id += 1;
        Frame {
            request_id,
            session_id,
            message,
        }
        .write(&mut channel)?;
        let reply = Frame::read(&mut channel)?;
        assert_eq!(
            (reply.request_id, reply.session_id),
            (request_id, session_id)
        );
        Ok(reply.message)
    };
    for state in [
        prefs(UiThemeDto::RicePaper, UiLanguageDto::ZhCn),
        prefs(UiThemeDto::DistantHills, UiLanguageDto::En),
    ] {
        assert_eq!(
            request(Message::UpdateUiPreferences(state.clone()))?,
            Message::UiPreferencesState(state)
        );
    }
    let config = Message::TranslationConfig(TranslationSettingsDto {
        provider: Some("openai".into()),
        api_key_env: Some("CRISP_TEST_KEY".into()),
        ..Default::default()
    });
    if cfg!(feature = "vision") {
        let info = |msg| {
            let Message::TranslationInfo(json) = msg else {
                panic!("expected translation info")
            };
            assert!(!json.contains("credential-must-stay-local"));
            serde_json::from_str::<serde_json::Value>(&json).unwrap()
        };
        // The picker uses the private UI session and does not write drafts.
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let endpoint = format!("http://{}/prefix/v1/responses", listener.local_addr()?);
        let serve = std::thread::spawn(move || -> io::Result<()> {
            use std::io::{BufRead, BufReader, Write};
            let (mut socket, _) = listener.accept()?;
            socket.set_read_timeout(Some(Duration::from_secs(3)))?;
            let mut reader = BufReader::new(&socket);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut headers)?, 0);
            }
            assert!(headers.starts_with("GET /prefix/v1/models HTTP/1.1\r\n"));
            assert!(headers.contains("\r\nAuthorization: Bearer credential-must-stay-local\r\n"));
            let text = r#"{"data":[{"id":"network-model"},{"id":"credential-must-stay-local"}]}"#;
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{text}",
                text.len()
            )
        });
        let lookup = ipc::TranslationModelsRequestDto {
            provider: "responses".into(),
            endpoint,
            use_saved_key: false,
            key: Some("credential-must-stay-local".into()),
        };
        assert!(serde_json::to_string(&lookup).is_err());
        assert_eq!(
            request(Message::TranslationModelsRequest(lookup))?,
            Message::TranslationModels(ipc::TranslationModelsDto {
                ids: vec!["network-model".into()],
                truncated: false
            })
        );
        serve.join().unwrap()?;
        assert!(!super::super::data_dir()?.join("translate.json").exists());
        // A pin can cancel and ask again without saving anything. A stale
        // prompt from a second window must never override the offline choice.
        // This test runs the worker on a Rust test thread. Use a preserved
        // code block here; Apple Translation needs the executable's main thread.
        let source = "~~~\npwd\n~~~";
        let translate = Message::TranslateRequest {
            spans: vec![ipc::OcrHighlightDto {
                text: source.into(),
                x: 0.,
                y: 0.,
                w: 1.,
                h: 1.,
                confidence: 1.,
            }],
            target_lang: "zh".into(),
            side_by_side: true,
        };
        let Message::TranslationChoiceRequired(input) = request(translate.clone())? else {
            panic!("first translation must wait for a service choice");
        };
        assert_eq!(input.spans[0].text, source);
        assert_eq!(input.target_lang, "zh");
        assert!(input.side_by_side);
        assert_eq!(
            request(translate.clone())?,
            Message::TranslationChoiceRequired(input.clone())
        );
        assert!(!super::super::data_dir()?.join("translate.json").exists());
        let reply = request(Message::TranslateFirst {
            input: input.clone(),
            choice: ipc::FirstTranslationChoice::Offline,
        })?;
        assert!(
            matches!(&reply, Message::TranslateResponse { blocks, .. } if blocks[0].translated == source)
        );
        assert!(matches!(
            request(Message::TranslateFirst {
                input,
                choice: ipc::FirstTranslationChoice::Bilibili,
            })?,
            Message::TranslationError(_)
        ));
        assert_eq!(reply, request(translate)?);
        // The private desktop session, agent and vision worker must all agree
        // on the new key-only message. No reply may echo the value.
        let written = info(request(Message::TranslationKey(ipc::TranslationKeyDto {
            provider: "deepl".into(),
            endpoint: "https://example.test/v2/translate".into(),
            model: None,
            key: "credential-must-stay-local".into(),
        }))?);
        assert_eq!(written["provider"], "deepl");
        let managed = std::path::PathBuf::from(written["api_key_file"].as_str().unwrap());
        assert!(managed.is_file());
        assert_eq!(info(request(config)?)["provider"], "openai");
        assert!(
            !managed.exists(),
            "a provider switch left the managed key behind"
        );
        assert_eq!(
            info(request(Message::TranslationStatus)?)["config"]["provider"],
            "openai"
        );
        // The UI sends a sparse patch. Editing only a model preserves the
        // saved reference, whereas explicitly empty fields restore defaults.
        let changed = info(request(Message::TranslationConfig(
            TranslationSettingsDto {
                model: Some("org/test:tiny".into()),
                ..Default::default()
            },
        ))?);
        assert_eq!(changed["model"], "org/test:tiny");
        assert_eq!(changed["api_key_env"], "CRISP_TEST_KEY");
        let cleared = info(request(Message::TranslationConfig(
            TranslationSettingsDto {
                api_key_env: Some(String::new()),
                model: Some(String::new()),
                ..Default::default()
            },
        ))?);
        assert!(cleared["model"].is_null());
        assert!(cleared["api_key_env"].is_null());
        assert_eq!(cleared["provider"], "openai");
        assert_eq!(
            info(request(Message::TranslationStatus)?)["config"],
            cleared
        );
        assert!(matches!(
            request(Message::TranslationConfig(TranslationSettingsDto {
                provider: Some("unknown".into()),
                ..Default::default()
            }))?,
            Message::TranslationError(_)
        ));
        assert_eq!(
            info(request(Message::TranslationConfig(
                TranslationSettingsDto {
                    reset: true,
                    ..Default::default()
                }
            ))?)["provider"],
            "auto"
        );
    } else {
        for msg in [Message::TranslationStatus, config] {
            assert_eq!(request(msg)?, Message::Error(ipc::ErrorCode::Unsupported));
        }
    }
    Ok(())
}

/// The UI selected an older thumbnail. A newer capture arrives before
/// the request is handled. Check the pixels that actually reach the editor.
#[test]
fn recent_capture_survives_a_concurrent_insert() -> io::Result<()> {
    use crisp_clipboard::{ClipboardSnapshot, NativeRepresentation, Platform};
    use crisp_history::Origin;

    if env::var(ROLE).as_deref() == Ok("recents") {
        let (channel, session_id) = connect_window()?;
        let request = Frame {
            session_id,
            request_id: 100,
            message: Message::RecentCaptures,
        };
        request.write(&channel)?;
        let Message::HistorySearchResults(page) = Frame::read(&channel)?.message else {
            panic!("missing recent captures");
        };
        assert_eq!(page.hits.len(), usize::from(ipc::RECENT_CAPTURES));
        for hit in &page.hits {
            assert_eq!(hit.origin, ipc::HistoryOriginDto::Capture);
            assert!(Path::new(hit.thumbnail_path.as_ref().unwrap()).is_file());
        }
        let chosen = page.hits[1].event_id;
        Frame {
            request_id: 101,
            session_id,
            message: Message::ReopenCapture(chosen),
        }
        .write(&channel)?;
        assert_eq!(Frame::read(&channel)?.message, Message::HistoryChanged);
        assert!(matches!(
            Frame::read(&channel)?.message,
            Message::OverlayOpen {
                display_count: 1,
                ..
            }
        ));
        assert_eq!(
            Frame::read(&channel)?.message,
            Message::CaptureRecall { offset: 2 }
        );
        let frame = Frame::read(&channel)?;
        let Message::SnapshotReady(desc) = frame.message else {
            panic!("no editor frame");
        };
        let image = ipc::ReadOnlySnapshot::receive(&channel, &desc)?;
        frame
            .reply(Message::SnapshotMapped(desc.key()))
            .write(&channel)?;
        assert_eq!(&image.pixels()[..4], &[6, 72, 33, 255]);
        drop(image);
        frame
            .reply(Message::SnapshotReleased(desc.key()))
            .write(&channel)?;
        assert_eq!(Frame::read(&channel)?.message, Message::Pong);
        return Ok(());
    }

    let dir = super::super::history::private_tempdir()?;
    let (events, receiver) = mpsc::sync_channel(16);
    let mut agent = Agent::new(Default::default(), events, dir.path().into());
    let add = |agent: &mut Agent, code, origin| -> io::Result<()> {
        let mut image = crate::image::Image {
            size: crisp_core::SizeU32 {
                width: 1,
                height: 1,
            },
            pixels: memmap2::MmapMut::map_anon(4)?,
        };
        image.pixels.copy_from_slice(&[code, 72, 33, 255]);
        let snapshot = ClipboardSnapshot {
            native: vec![NativeRepresentation::new(
                Platform::MacOs,
                0,
                "public.png",
                image.thumbnail()?.into(),
            )],
        };
        agent.record(origin, &Default::default(), &snapshot, &[])?;
        Ok(())
    };
    for pixel in 1..=7 {
        add(&mut agent, pixel, Origin::Capture)?;
    }
    add(&mut agent, 88, Origin::Clipboard)?;
    let mut peer = Peer::spawn_with(
        [
            "--exact",
            "agent::vision::settings::recent_capture_survives_a_concurrent_insert",
        ],
        Some((ROLE, Path::new("recents"))),
    )?;
    peer.negotiate(agent.config, agent.events.clone())?;
    let session = peer.session;
    agent.desktop.host = Some(peer);
    loop {
        match receiver.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Reply(id, frame) if id == session => {
                if matches!(frame.message, Message::ReopenCapture(_)) {
                    add(&mut agent, 8, Origin::Capture)?;
                }
                agent.desktop_reply(frame)?;
            }
            Event::Disconnected(id) if id == session => break,
            _ => panic!("unexpected recent capture event"),
        }
    }
    agent.stop_all(Message::Shutdown);
    assert_eq!(agent.stats.clean_exits, 1);
    assert_eq!((agent.stats.mapped, agent.stats.released), (1, 1));
    Ok(())
}
