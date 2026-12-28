use cpui::{App, Color, Context, Frame, Offscreen, Rect, Sizing, Theme, Ui};

#[derive(Default)]
struct Borders {
    damage: Vec<Rect>,
    drawn: Vec<Rect>,
}

impl App for Borders {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.custom_area(0, Sizing::FILL, Sizing::FILL)
            .opaque()
            .damage(&self.damage);
    }

    fn paint(&mut self, _: u32, frame: &mut Frame<'_>, rect: Rect) {
        let (x, y, w, h) = frame.damage_rect();
        self.drawn
            .push(Rect::new(x as f32, y as f32, w as f32, h as f32));
        frame.rect(rect, Color::hex(0x123456));
    }
}

#[test]
fn overlapping_strips_do_not_trigger_the_sixty_percent_fallback() {
    let mut ctx = Context::new(Theme::dark());
    let mut target = Offscreen::new(512., 288., 1.).unwrap();
    let mut app = Borders::default();
    ctx.frame(&mut target, &mut app);
    app.drawn.clear();
    app.damage = vec![Rect::new(0., 0., 410., 2.), Rect::new(0., 0., 2., 231.)];
    ctx.frame(&mut target, &mut app);
    assert_eq!(app.drawn.len(), 2);
    assert_eq!(app.drawn.iter().map(|r| r.w * r.h).sum::<f32>(), 1278.);

    // A full region must remain disjoint even when coalescing extra rectangles.
    app.drawn.clear();
    app.damage = (0..18)
        .map(|i| Rect::new((i * 20) as f32, 40., 3., 2.))
        .collect();
    ctx.frame(&mut target, &mut app);
    assert_eq!(app.drawn.len(), 16);
    for (i, a) in app.drawn.iter().enumerate() {
        assert!(app.drawn[..i].iter().all(|b| {
            let r = a.intersect(*b);
            r.w <= 0. || r.h <= 0.
        }));
    }
    assert!(
        app.damage
            .iter()
            .all(|a| app.drawn.iter().any(|b| a.intersect(*b) == *a))
    );
}

#[test]
fn native_overlay_policy_is_explicit() {
    let normal = cpui::Options::new("Normal");
    assert!(normal.focused && !normal.nonactivating && normal.layer_overlay.is_none());
    let overlay = normal.nonactivating().layer_overlay(Some(7));
    assert!(overlay.nonactivating && !overlay.focused && overlay.skip_taskbar);
    assert_eq!(overlay.layer_overlay, Some(Some(7)));
}
