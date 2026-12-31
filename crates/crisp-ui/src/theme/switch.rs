use cpui::{Element, Id, Rect, Switch, Ui};

const WIDTH: f32 = 32.;
const HEIGHT: f32 = 18.;
const INSET: f32 = 2.;
const THUMB: f32 = HEIGHT - 2. * INSET;

/// CPUI keeps the label, keyboard focus and accessibility on the same switch.
pub(crate) fn switch<'u, 'a>(
    ui: &'u mut Ui<'a>,
    on: &'u mut bool,
    text: &str,
) -> Element<'u, 'a, Switch<'u>> {
    ui.switch(on, text)
        .track_size(WIDTH, HEIGHT)
        .track_with(track)
}

fn track(ui: &mut Ui<'_>, id: Id, on: bool) {
    let progress = super::slide_value(ui, id, 0, f32::from(on));
    let off = crate::palette(ui).switch_off;
    ui.canvas(WIDTH, HEIGHT).pointer_events_none().paint(|p| {
        let track = Rect::new(0., 0., WIDTH, HEIGHT);
        let accent = p.theme().accent;
        p.rounded(track, HEIGHT / 2., off);
        p.rounded(track, HEIGHT / 2., accent.alpha(accent.a * progress));
        let x = INSET + (WIDTH - HEIGHT) * progress;
        p.rounded(
            Rect::new(x, INSET, THUMB, THUMB),
            THUMB / 2.,
            p.theme().switch_thumb_off,
        );
    });
}

#[test]
fn labelled_switch_honors_disabled_state_focus_and_reduced_feedback() {
    use cpui::accesskit::{Role, Toggled};
    use cpui::{App, Context, Key, MotionEffect, Offscreen};

    struct OptionRow {
        on: bool,
        disabled: bool,
    }
    impl App for OptionRow {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            switch(ui, &mut self.on, "Vertical cuts").disabled(self.disabled);
        }
    }

    let theme = super::daylight().with_motion_effect(MotionEffect::Feedback, false);
    let mut ctx = Context::new(theme);
    let mut screen = Offscreen::new(180., 48., 1.).unwrap();
    let mut row = OptionRow {
        on: false,
        disabled: true,
    };
    ctx.frame(&mut screen, &mut row);
    let tree = ctx.accessibility();
    let (id, node) = tree
        .nodes
        .iter()
        .find(|(_, n)| n.role() == Role::Switch)
        .unwrap();
    assert!(node.is_disabled());
    assert_eq!(node.label(), Some("Vertical cuts"));
    assert_eq!(node.toggled(), Some(Toggled::False));
    let bounds = node.bounds().unwrap();
    let y = ((bounds.y0 + bounds.y1) / 2.) as f32;
    ctx.input.pointer = Some((bounds.x1 as f32 - 4., y));
    ctx.input.pressed = true;
    ctx.input.released = true;
    ctx.frame(&mut screen, &mut row);
    assert!(!row.on);

    row.disabled = false;
    ctx.frame(&mut screen, &mut row);
    ctx.input.push_key(Key::Tab);
    ctx.frame(&mut screen, &mut row);
    assert_eq!(ctx.accessibility().focus, *id);
    ctx.input.push_key(Key::Enter);
    ctx.frame(&mut screen, &mut row);
    assert!(row.on);
    let frame = screen.snapshot();
    let x = bounds.x0 as usize + 23;
    assert_eq!(
        frame.pixels[y as usize * frame.width as usize + x],
        0xffffffff
    );

    ctx.input.pressed = true;
    ctx.input.released = true;
    ctx.frame(&mut screen, &mut row);
    assert!(!row.on, "the label is part of the switch's hit area");
}
