#[cfg(not(windows))]
use crisp_platform::{TrayController, TraySpec};

#[cfg(not(windows))]
#[test]
fn headless_threads_cannot_open_a_tray() {
    std::thread::spawn(|| {
        let attempt = TrayController::new(TraySpec::default(), |_| {});
        #[cfg(target_os = "macos")]
        assert!(attempt.is_err());
        #[cfg(not(target_os = "macos"))]
        assert!(matches!(attempt, Err(e) if e.kind() == std::io::ErrorKind::Unsupported));
    })
    .join()
    .unwrap();
}
