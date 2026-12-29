//! A click-through live capture boundary. Only the pre-roll number is ever
//! drawn over the source. Reserve the pause label above the outside stroke.
use crate::{
    i18n::{Locale, t},
    overlay::{scaled, subtract},
};
use cpui::{App, Color, Font, Frame, Options, Rect, Sizing, Ui};
use crisp_core::{Rational, RectI32};
use crisp_ipc::{LiveRegionFrameDto, LiveRegionKind};

const MARGIN: f32 = 5.;
const LABEL: f32 = 22.;

pub struct Viewfinder {
    state: LiveRegionFrameDto,
    scale: f32,
    locale: Locale,
    placement: Option<(Rect, Rect)>,
}

impl Viewfinder {
    pub fn new(state: LiveRegionFrameDto, scale: Rational) -> Self {
        Self {
            state,
            scale: scale.numerator.get() as f32 / scale.denominator.get() as f32,
            locale: Locale::En,
            placement: None,
        }
    }

    pub fn region(&self) -> RectI32 {
        self.state.region
    }

    pub fn active(&self) -> bool {
        self.state.active
    }

    pub fn update(&mut self, state: LiveRegionFrameDto) {
        self.state = state;
    }

    fn margin(&self) -> (i32, i32) {
        (
            (MARGIN * self.scale).ceil() as i32,
            ((MARGIN + LABEL) * self.scale).ceil() as i32,
        )
    }

    pub fn options(&self) -> Options {
        let r = self.region();
        let (dx, dy) = self.margin();
        let x = r.origin.x.saturating_sub(dx);
        let y = r.origin.y.saturating_sub(dy);
        let window = Options::new("Crisp viewfinder")
            .size(
                (r.size.width as f32 + (2 * dx) as f32) / self.scale,
                (r.size.height as f32 + (dx + dy) as f32) / self.scale,
            )
            .nonactivating()
            .transparent(true)
            .decorations(false)
            .resizable(false)
            .always_on_top(true)
            .click_through(true);
        window.physical_position(x, y)
    }

    // The signed physical desktop and Quartz use different origins on
    // mixed-density displays. Convert the point inside the display first.
    #[cfg(target_os = "macos")]
    pub(crate) fn quartz_options(&self) -> std::io::Result<Options> {
        let (x, y) = crisp_platform::quartz_point(self.region().origin)?;
        let (dx, dy) = self.margin();
        Ok(self.options().position(
            x as f32 - dx as f32 / self.scale,
            y as f32 - dy as f32 / self.scale,
        ))
    }

    pub(crate) fn show(&mut self, ui: &mut Ui<'_>, tag: u32) {
        if !self.active() {
            ui.close_window();
            return;
        }
        if self.placement.is_none()
            && let (Some((x, y)), Some(monitor)) = (ui.window_position(), ui.window_monitor())
        {
            let (dx, dy) = self.margin();
            let size = self.region().size;
            let s = ui.scale_factor();
            self.placement = Some((
                Rect::new(
                    x + dx as f32 / s,
                    y + dy as f32 / s,
                    size.width as f32 / s,
                    size.height as f32 / s,
                ),
                monitor.work_area,
            ));
            ui.waker().wake();
        }
        self.locale = crate::locale(ui);
        let revision = u64::from(self.state.countdown_secs)
            | ((self.state.paused as u64) << 8)
            | ((self.state.kind as u64) << 9)
            | ((self.locale as u64) << 10);
        ui.custom_area(tag, Sizing::FILL, Sizing::FILL)
            .revision(revision);
    }

    // Prefer a free strip outside the region and never move a panel the
    // user has already dragged into place.
    pub(crate) fn hud_position(&self, (w, h): (f32, f32)) -> Option<(f32, f32)> {
        let (r, work) = self.placement?;
        let x = (r.x + (r.w - w) * 0.5).clamp(work.x, (work.right() - w).max(work.x));
        let y = (r.y + (r.h - h) * 0.5).clamp(work.y, (work.bottom() - h).max(work.y));
        Some(if r.bottom() + h + 8. <= work.bottom() {
            (x, r.bottom() + 8.)
        } else if r.y - h - 8. >= work.y {
            (x, r.y - h - 8.)
        } else if r.right() + w + 8. <= work.right() {
            (r.right() + 8., y)
        } else if r.x - w - 8. >= work.x {
            (r.x - w - 8., y)
        } else {
            (x, (work.bottom() - h - 8.).max(work.y))
        })
    }

    pub(crate) fn draw(&self, f: &mut Frame<'_>, area: Rect) {
        let state = self.state;
        let (dx, dy) = self.margin();
        let size = self.region().size;
        let r = scaled(
            Rect::new(dx as f32, dy as f32, size.width as f32, size.height as f32),
            f.scale(),
        );
        let accent = Color::hex(match (state.kind, state.paused) {
            (LiveRegionKind::Scroll, _) => 0x308aff,
            (_, true) => 0xf0a52b,
            _ => 0xff4855,
        });
        // Leave a device pixel clear even at a fractional desktop scale.
        let hole = r.inset(-1. / f.scale(), -1. / f.scale());
        subtract(hole.inset(-3., -3.), hole, |s| {
            f.rect(s, accent.alpha(0.22))
        });
        subtract(hole.inset(-1., -1.), hole, |s| f.rect(s, accent));
        let w = (hole.w * 0.4).min(16.);
        let h = (hole.h * 0.4).min(16.);
        for (x, u) in [
            (hole.x - 3., hole.x - 3.),
            (hole.right(), hole.right() + 3. - w),
        ] {
            for (y, v) in [
                (hole.y - 3., hole.y - 3.),
                (hole.bottom(), hole.bottom() + 3. - h),
            ] {
                f.rect(Rect::new(u, y, w, 3.), accent);
                f.rect(Rect::new(x, v, 3., h), accent);
            }
        }
        let (text, y, height, font) = if state.countdown_secs > 0 {
            (
                state.countdown_secs.to_string(),
                r.y + r.h * 0.5 - 29.,
                58.,
                Font::mono(34.),
            )
        } else if state.paused {
            (
                t(self.locale, "已暂停", "Paused").to_owned(),
                1.,
                20.,
                Font::ui(12.),
            )
        } else {
            return;
        };
        let width = f.measure(font, &text);
        let pill_w = (width + 26.).max(height).min(area.w);
        let pill = Rect::new((area.w - pill_w) * 0.5, y, pill_w, height);
        f.rounded(pill, height * 0.5, Color::hex(0x171c24).alpha(0.88));
        f.text(
            font,
            ((area.w - width) * 0.5, y + height * 0.68),
            &text,
            if state.paused {
                accent
            } else {
                Color::hex(0xffffff)
            },
            pill,
        );
    }
}

impl App for Viewfinder {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.show(ui, 0);
    }
    fn paint(&mut self, _: u32, f: &mut Frame<'_>, r: Rect) {
        self.draw(f, r);
    }
}
