use crisp_core::Availability;
use crisp_platform::{CaptureError, DragOutRequest, drag_out_availability, start_drag_out};
use std::{io, path::PathBuf};

fn request(path: impl Into<PathBuf>) -> DragOutRequest {
    DragOutRequest {
        file_path: path.into(),
        mime_type: "image/png".into(),
    }
}

#[test]
fn invalid_drags_never_reach_a_backend() {
    let dir = tempfile::tempdir().unwrap();
    for path in [
        PathBuf::from("relative.png"),
        dir.path().to_owned(),
        dir.path().join("bad\r\nfile.png"),
        dir.path().join("nul\0.png"),
        dir.path().join("del\u{7f}.png"),
    ] {
        let req = request(path);
        assert_eq!(
            req.validate().unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(matches!(
            start_drag_out(&req),
            Err(CaptureError::Acquisition(_))
        ));
        #[cfg(unix)]
        assert!(req.uri_list().is_err());
    }
    let req = request(dir.path().join("missing.png"));
    assert_eq!(req.validate().unwrap_err().kind(), io::ErrorKind::NotFound);
    #[cfg(unix)]
    assert!(req.uri_list().is_err());
    let mut req = request(std::env::current_exe().unwrap());
    for mime in [
        "",
        "png",
        "image/*",
        "image/",
        "/png",
        "a/b/c",
        "image/png\nfile",
    ] {
        req.mime_type = mime.into();
        assert_eq!(
            req.validate().unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}

#[cfg(unix)]
#[test]
fn xdnd_uri_has_one_escaped_local_file_and_a_crlf() {
    use std::ffi::OsString;
    #[cfg(target_os = "linux")]
    use std::os::unix::ffi::OsStringExt;
    let dir = tempfile::tempdir().unwrap();
    for (name, encoded) in [
        (
            OsString::from("图 #1%?+~.png"),
            "%E5%9B%BE%20%231%25%3F%2B~.png",
        ),
        (OsString::from("sample.txt"), "sample.txt"),
        #[cfg(target_os = "linux")]
        (OsString::from_vec(b"raw\xff.png".to_vec()), "raw%FF.png"),
    ] {
        let req = request(dir.path().join(name));
        std::fs::write(&req.file_path, []).unwrap();
        let uri = req.uri_list().unwrap();
        assert!(uri.starts_with("file:///"));
        assert!(uri.ends_with(&format!("/{encoded}\r\n")));
        assert_eq!(uri.lines().count(), 1);
        assert!(!uri.contains([' ', '#', '?']));
    }
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn cpui_gestures_delegate_only_on_the_bound_thread() {
    use crisp_platform::set_drag_out_handler;
    let file = tempfile::NamedTempFile::new().unwrap();
    let req = request(file.path());
    assert_eq!(drag_out_availability(), Availability::Available);
    assert!(
        set_drag_out_handler(Some(|r| {
            assert_eq!(r.mime_type, "image/png");
            Ok(())
        }))
        .is_none()
    );
    start_drag_out(&req).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            assert!(matches!(
                start_drag_out(&req),
                Err(CaptureError::Unavailable(Availability::NeedsUserGesture))
            ));
        });
    });
    assert!(set_drag_out_handler(None).is_some());
}

#[cfg(target_os = "linux")]
#[test]
fn unavailable_linux_drag_returns_the_probed_reason() {
    let access = drag_out_availability();
    if access != Availability::Available {
        let file = tempfile::NamedTempFile::new().unwrap();
        assert!(matches!(start_drag_out(&request(file.path())),
            Err(CaptureError::Unavailable(reason)) if reason == access));
    }
}
