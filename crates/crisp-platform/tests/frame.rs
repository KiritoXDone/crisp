use crisp_core::{Availability, ColorSpaceRef, PointI32, Rational, RectI32, SizeU32};
use crisp_platform::{CaptureError, DisplayInfo, Native, Platform, RegionFrameCapturer};
use std::io;

fn rect(x: i32, y: i32, width: u32, height: u32) -> RectI32 {
    RectI32 {
        origin: PointI32 { x, y },
        size: SizeU32 { width, height },
    }
}

fn display() -> DisplayInfo {
    DisplayInfo {
        id: 99,
        bounds: rect(-20, -10, 40, 20),
        scale: Rational::ONE,
        color_space: ColorSpaceRef::Srgb,
        refresh_hz: None,
        is_primary: false,
    }
}

#[test]
fn rejects_bad_layouts_before_acquiring_a_frame() {
    let small = rect(-20, -10, 2, 2);
    let mut buffer = [0xac; 64];
    for (region, stride, len) in [
        (rect(-21, 0, 1, 1), 4, 4),
        (rect(0, -11, 1, 1), 4, 4),
        (rect(19, 0, 2, 1), 8, 8),
        (rect(0, 9, 1, 2), 4, 8),
        (rect(0, 0, 0, 1), 4, 4),
        (rect(0, 0, 1, 0), 4, 0),
        (rect(i32::MAX, 0, 1, 1), 4, 4),
        (rect(0, i32::MAX, 1, 1), 4, 4),
        (rect(0, 0, u32::MAX, 1), 4, 4),
        (small, 4, 16),
        (small, 9, 18),
        (small, 8, 15),
        (small, 16, 31),
        (small, u32::MAX - 3, 64),
    ] {
        let result =
            RegionFrameCapturer.capture_region(&display(), region, &mut buffer[..len], stride);
        assert!(
            matches!(result, Err(CaptureError::Acquisition(e)) if e.kind() == io::ErrorKind::InvalidInput),
            "region={region:?} stride={stride} len={len}"
        );
        assert_eq!(buffer, [0xac; 64]);
    }
    let huge = rect(i32::MIN, 0, 1 << 30, 1);
    let info = DisplayInfo {
        bounds: huge,
        ..display()
    };
    assert!(
        matches!(RegionFrameCapturer.capture_region(&info, huge, &mut buffer, 4),
        Err(CaptureError::Acquisition(e)) if e.kind() == io::ErrorKind::InvalidInput)
    );
}

#[test]
fn valid_region_respects_preflight_and_rejects_stale_displays() {
    let access = Native.capabilities().screen_capture;
    let mut dest = [0xab; 24];
    let result =
        RegionFrameCapturer::new().capture_region(&display(), rect(18, 8, 2, 2), &mut dest, 12);
    if access == Availability::Available {
        assert!(matches!(result, Err(CaptureError::Acquisition(_))));
    } else {
        assert!(matches!(result, Err(CaptureError::Unavailable(reason)) if reason == access));
    }
    assert_eq!(dest, [0xab; 24]);
}

#[test]
#[ignore = "requires an authorized, awake display and reads two small regions"]
fn capture_edges_into_reused_padded_rows() {
    assert_eq!(
        Native.capabilities().screen_capture,
        Availability::Available,
        "live crop requires an awake display with screen capture access"
    );
    let display = Native.displays().unwrap()[0];
    let end = display.bounds.end().unwrap();
    let mut dest = [0xab; 40];
    for origin in [display.bounds.origin, end.checked_offset(-3, -2).unwrap()] {
        RegionFrameCapturer
            .capture_region(&display, rect(origin.x, origin.y, 3, 2), &mut dest, 16)
            .unwrap();
        for row in dest[..32].as_chunks::<16>().0 {
            assert!(row[..12].as_chunks::<4>().0.iter().all(|p| p[3] == 255));
            assert_eq!(row[12..], [0xab; 4]);
        }
        assert_eq!(dest[32..], [0xab; 8]);
    }
}
