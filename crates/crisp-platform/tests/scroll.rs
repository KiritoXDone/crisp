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
fn wheel_requires_wayland_integration_or_explicit_manual_scrolling() {
    use crisp_core::Availability;
    use crisp_platform::CaptureError;
    let expected = if ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|s| !s.is_empty()))
    {
        Availability::NeedsCompositorIntegration
    } else {
        Availability::Unsupported
    };
    assert!(matches!(scroll_wheel(PointI32::default(), -120),
        Err(CaptureError::Unavailable(access)) if access == expected));
}
