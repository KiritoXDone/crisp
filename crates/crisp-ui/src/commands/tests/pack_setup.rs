//! Isolate the process-wide probes and installer from other window tests.
use super::*;
use crate::{
    editor::{EditorOutcome, EditorOverlay},
    overlay::Overlay,
};
use crisp_core::{Availability, Generation};
use crisp_ipc::{CaptureCommitAction, PinOpenDto};
use std::{
    process::Command,
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    thread,
    time::Instant,
};

static MISSING: AtomicBool = AtomicBool::new(true);
static CALLS: AtomicUsize = AtomicUsize::new(0);
static RELEASE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

fn install(kind: &str) -> std::io::Result<()> {
    assert_eq!(kind, "ocr");
    if CALLS.fetch_add(1, SeqCst) == 0 {
        return Err(std::io::Error::other("network failure"));
    }
    let (lock, released) = &RELEASE;
    let (ready, _) = released
        .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(10), |ready| {
            !*ready
        })
        .unwrap();
    assert!(*ready);
    MISSING.store(false, SeqCst);
    Ok(())
}

fn fixture(w: u32, h: u32) -> Overlay {
    let mut desc = crisp_ipc::probe::descriptor(Generation(1));
    (desc.width, desc.height, desc.stride, desc.byte_len) = (w, h, w * 4, u64::from(w * h * 4));
    Overlay::fixture_for(desc).unwrap()
}

fn pin(w: u32, h: u32) -> Window<PinWindowState> {
    let source = fixture(w, h);
    let view = PinWindowState::from_overlay(
        PinOpenDto {
            pin_id: 12,
            title: String::new(),
            snapshot_desc: Some(source.desc()),
            text_snippet: None,
            qr_payloads: vec![],
        },
        Some(source),
    )
    .unwrap();
    let mut s = Window::new(view, &[("pin.ocr", "f5")], |pin, ui, controls| {
        let keys = Keys::new(ui, controls, "pin");
        pin.declare(ui, 0, keys);
    });
    s.screen = Offscreen::new(w as f32, h as f32, 1.).unwrap();
    s.frame();
    s
}

fn wait_for<V: 'static>(s: &mut Window<V>, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        s.frame();
        if s.ctx
            .accessibility()
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some(label))
        {
            return;
        }
        assert!(Instant::now() < deadline, "missing {label}");
        thread::yield_now();
    }
}

fn spawned_isolated_test() -> bool {
    if std::env::var_os("CRISP_PACK_SETUP_TEST").is_none() {
        #[cfg(unix)]
        let root = tempfile::tempdir_in("/tmp").unwrap();
        #[cfg(not(unix))]
        let root = tempfile::tempdir().unwrap();
        let result = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", thread::current().name().unwrap()])
            .env("CRISP_PACK_SETUP_TEST", "1")
            .env("CRISP_RUNTIME_DIR", root.path().join("agent"))
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return true;
    }
    false
}

#[test]
fn consent_retry_and_shared_install_keep_the_original_operation() {
    if spawned_isolated_test() {
        return;
    }
    crate::settings::install_ocr_probes(|| Availability::Unsupported, || MISSING.load(SeqCst));
    let mut view = EditorOverlay::from_overlay(fixture(920, 640), vec![]).unwrap();
    let mut prefs = UiPreferencesDto::default();
    prefs.controls.shortcuts = ["ocr", "translate", "qr"]
        .iter()
        .enumerate()
        .map(|(i, id)| (format!("capture.action:{id}"), Some(format!("f{}", i + 3))))
        .collect();
    prefs.language = crisp_ipc::UiLanguageDto::En;
    view.apply_preferences(&prefs);
    view.select_monitor();
    let selection = view.selection();
    let mut s = Window::new(view, &[], |view, ui, _| view.declare(ui, 0));
    s.press(Key::F3);
    s.frame();
    s.click("Close");
    assert!(!s.app.view.has_outcome());
    crate::settings::install_pack_manager(install);
    s.press(Key::F5);
    assert_eq!(s.app.view.take_outcome(), Some(EditorOutcome::ScanQr));
    s.press(Key::F3);
    s.frame();
    s.click("Cancel");
    s.press(Key::F4);
    s.frame();
    s.press(Key::Escape);
    assert!(!s.app.view.has_outcome());
    assert_eq!(s.app.view.selection(), selection);
    let mut small = pin(300, 160);
    small.press(Key::F5);
    small.frame();
    small.press(Key::Escape);
    assert!(small.app.view.is_open());
    assert_eq!(CALLS.load(SeqCst), 0);
    s.press(Key::F3);
    s.frame();
    small.press(Key::F5);
    small.frame();
    s.click("Install and continue");
    wait_for(&mut s, "Retry");
    assert_eq!(CALLS.load(SeqCst), 1);
    assert!(!s.app.view.has_outcome());
    assert_eq!(s.app.view.selection(), selection);
    s.click("Retry");
    wait_for(&mut s, "Continue in background");
    small.click("Install and continue");
    wait_for(&mut small, "Continue in background");
    small.click("Continue in background");
    assert!(small.app.view.is_open());
    assert!(!s.app.view.has_outcome());
    *RELEASE.0.lock().unwrap() = true;
    RELEASE.1.notify_all();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !s.app.view.has_outcome() {
        s.frame();
        assert!(Instant::now() < deadline);
    }
    assert_eq!(
        s.app.view.take_outcome(),
        Some(EditorOutcome::Commit(CaptureCommitAction::RunOcr))
    );
    assert_eq!(s.app.view.selection(), selection);
    assert_eq!(CALLS.load(SeqCst), 2, "only one retry across two windows");
    s.frame();
    assert!(!s.app.view.has_outcome());
    // A second use with an available provider goes straight to recognition.
    s.press(Key::F3);
    assert_eq!(
        s.app.view.take_outcome(),
        Some(EditorOutcome::Commit(CaptureCommitAction::RunOcr))
    );
    MISSING.store(true, SeqCst);
    s.press(Key::F4);
    s.frame();
    s.click("Install and continue");
    while !s.app.view.has_outcome() {
        s.frame();
        assert!(Instant::now() < deadline);
    }
    assert_eq!(
        s.app.view.take_outcome(),
        Some(EditorOutcome::QuickTranslate)
    );
    assert_eq!(s.app.view.selection(), selection);
}

#[test]
fn offline_setup_only_installs_the_requested_direction_and_resumes_locally() {
    use crate::vision_prompt::TranslationPrompt;
    use crisp_ipc::{OcrHighlightDto, TranslationInputDto};
    if spawned_isolated_test() {
        return;
    }
    static REQUESTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut input = TranslationInputDto {
        spans: vec![OcrHighlightDto {
            text: "The train will arrive tomorrow.".into(),
            x: 0.1,
            y: 0.2,
            w: 0.7,
            h: 0.3,
            confidence: 1.,
        }],
        target_lang: "zh".into(),
        side_by_side: true,
    };
    let mut small = pin(300, 160);
    small
        .app
        .view
        .prompt_translation(TranslationPrompt::install(input.clone()));
    wait_for(&mut small, "Close");
    small.click("Close");
    assert!(small.app.view.take_command().is_none());

    crate::settings::install_pack_manager(|kind| {
        let mut calls = REQUESTS.lock().unwrap();
        calls.push(kind.to_owned());
        if calls.len() == 1 {
            return Err(std::io::ErrorKind::NotConnected.into());
        }
        Ok(())
    });
    for mut window in [small, pin(920, 640)] {
        window
            .app
            .view
            .prompt_translation(TranslationPrompt::install(input.clone()));
        wait_for(&mut window, "Install and continue");
        window.press(Key::Escape);
        window.frame();
        assert!(window.app.view.is_open() && window.app.view.take_command().is_none());
        let count = REQUESTS.lock().unwrap().len();
        window
            .app
            .view
            .prompt_translation(TranslationPrompt::install(input.clone()));
        wait_for(&mut window, "Install and continue");
        assert_eq!(REQUESTS.lock().unwrap().len(), count);
        window.click("Install and continue");
        if count == 0 {
            wait_for(&mut window, "Retry");
            assert!(window.app.view.take_command().is_none());
            window.click("Retry");
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let request = loop {
            window.frame();
            if let Some(command) = window.app.view.take_command() {
                break command;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        };
        let PinCommand::Send(Message::TranslateWithProvider {
            provider,
            spans,
            target_lang,
            side_by_side,
        }) = request
        else {
            panic!("expected a local-only retry")
        };
        assert_eq!(provider, "firefox");
        assert_eq!(spans, input.spans);
        assert_eq!(target_lang, input.target_lang);
        assert_eq!(side_by_side, input.side_by_side);
        window.frame();
        assert!(window.app.view.take_command().is_none());
        input.spans[0].text = "明天火车会到。".into();
        input.target_lang = "en".into();
        input.side_by_side = false;
    }
    assert_eq!(*REQUESTS.lock().unwrap(), ["en-zh", "en-zh", "zh-en"]);
}
