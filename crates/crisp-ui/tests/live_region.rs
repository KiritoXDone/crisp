#![forbid(unsafe_code)]
use cpui::{Context, Offscreen, Theme};
use crisp_core::{PointI32, Rational, RectI32, SizeU32};
use crisp_ipc::{LiveRegionFrameDto, LiveRegionKind};
use crisp_ui::viewfinder::Viewfinder;

#[test]
fn viewfinder_keeps_countdown_and_all_controls_outside_the_recorded_pixels() {
    for (num, den) in [(1, 1), (5, 4), (2, 1)] {
        let scale = num as f32 / den as f32;
        let region = RectI32 {
            origin: PointI32 { x: -831, y: 111 },
            size: SizeU32 {
                width: 290,
                height: 180,
            },
        };
        let mut dto = LiveRegionFrameDto {
            active: true,
            region,
            kind: LiveRegionKind::Recording,
            countdown_secs: 3,
            paused: false,
        };
        let mut view = Viewfinder::new(dto, Rational::new(num, den).unwrap());
        let options = view.options();
        assert!(
            options.nonactivating
                && options.transparent
                && options.click_through
                && options.always_on_top
        );
        assert!(!options.decorations && !options.focused && !options.resizable);
        let (x, y) = options.physical_position.unwrap_or_else(|| {
            let (x, y) = options.position.unwrap();
            ((x * scale).round() as i32, (y * scale).round() as i32)
        });
        let (dx, dy) = (
            (region.origin.x - x) as usize,
            (region.origin.y - y) as usize,
        );
        let mut ctx = Context::new(Theme::dark());
        let mut screen = Offscreen::new_transparent(options.size.0, options.size.1, scale).unwrap();
        for (countdown, paused, kind) in [
            (3, false, LiveRegionKind::Recording),
            (1, false, LiveRegionKind::Recording),
            (0, false, LiveRegionKind::Recording),
            (0, true, LiveRegionKind::Recording),
            (0, false, LiveRegionKind::Scroll),
        ] {
            dto.countdown_secs = countdown;
            dto.paused = paused;
            dto.kind = kind;
            view.update(dto);
            assert!(!ctx.frame(&mut screen, &mut view).focus_window);
            let pixels = screen.snapshot();
            let rows = pixels.pixels.chunks_exact(pixels.width as usize);
            let inside = rows
                .clone()
                .skip(dy)
                .take(180)
                .flat_map(|r| &r[dx..dx + 290]);
            assert_eq!(inside.filter(|p| **p >> 24 != 0).count(), 0);
            let label = rows.clone().take((20. * scale) as usize).flatten();
            assert_eq!(
                label.filter(|p| **p >> 24 != 0).count() > 0,
                countdown > 0 || paused
            );
            assert!(rows.take(dy).flatten().any(|p| p >> 24 != 0));
        }
        dto.active = false;
        dto.region = RectI32::default();
        view.update(dto);
        assert!(!view.active());
        assert!(ctx.frame(&mut screen, &mut view).close_window);
    }
}
