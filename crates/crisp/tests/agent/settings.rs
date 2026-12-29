//! Run the coordinator with an IPC-only stand-in for the settings window.
//! Re-enter this test in each child so we can exercise the real worker and
//! private handshake without a display, global environment changes or test
//! commands in the shipping binary.
use super::super::{Agent, Event, Peer};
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
    }
}

fn settings_window() -> io::Result<()> {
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
    let mut request_id = 100;
    let mut request = |message| -> io::Result<Message> {
        request_id += 1;
        Frame {
            request_id,
            session_id: hello.session_id,
            message,
        }
        .write(&mut channel)?;
        let reply = Frame::read(&mut channel)?;
        assert_eq!(
            (reply.request_id, reply.session_id),
            (request_id, hello.session_id)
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
        assert_eq!(info(request(config)?)["provider"], "openai");
        assert_eq!(
            info(request(Message::TranslationStatus)?)["config"]["provider"],
            "openai"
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
