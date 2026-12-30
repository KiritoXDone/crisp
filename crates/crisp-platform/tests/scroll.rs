use crisp_core::PointI32;
use crisp_platform::scroll_wheel;

#[cfg(target_os = "macos")]
#[test]
fn wheel_preflights_ax_even_for_a_noop() {
    use crisp_core::Availability;
    use crisp_platform::{CaptureError, accessibility_availability};
    let point = PointI32 {
        x: i32::MAX,
        y: i32::MIN,
    };
    match accessibility_availability() {
        Availability::NeedsPermission => {
            for delta in [0, -120, i32::MAX] {
                assert!(matches!(
                    scroll_wheel(point, delta),
                    Err(CaptureError::Unavailable(Availability::NeedsPermission))
                ));
            }
        }
        Availability::Available => {
            scroll_wheel(point, 0).unwrap();
            assert!(matches!(
                scroll_wheel(point, 120),
                Err(CaptureError::Acquisition(_))
            ));
        }
        access => panic!("unexpected AX state {access:?}"),
    }
}

#[cfg(windows)]
#[test]
fn wheel_never_targets_a_gap_in_the_desktop() {
    let point = PointI32 {
        x: i32::MAX,
        y: i32::MIN,
    };
    scroll_wheel(point, 0).unwrap();
    assert!(scroll_wheel(point, i32::MIN).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn wheel_fails_closed_on_wayland_and_outside_x11_outputs() {
    use crisp_core::Availability;
    use crisp_platform::CaptureError;
    let point = PointI32 {
        x: i32::MAX,
        y: i32::MIN,
    };
    if ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|s| !s.is_empty()))
    {
        for delta in [0, -120] {
            assert!(matches!(
                scroll_wheel(point, delta),
                Err(CaptureError::Unavailable(
                    Availability::NeedsCompositorIntegration
                ))
            ));
        }
        return;
    }
    match (scroll_wheel(point, 0), scroll_wheel(point, i32::MIN)) {
        (
            Err(CaptureError::Unavailable(Availability::Unsupported)),
            Err(CaptureError::Unavailable(Availability::Unsupported)),
        ) => (),
        (Ok(()), Err(CaptureError::Acquisition(e))) => {
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput)
        }
        result => panic!("inconsistent XTEST preflight or off-screen wheel result {result:?}"),
    }
}
