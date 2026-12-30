use super::*;
use cpui::Color;

#[derive(Clone, Copy)]
pub(super) enum Drag {
    Start,
    End,
    Head,
}

const PAD: f32 = 10.;

impl TrimPreview {
    pub(super) fn trim_to(&mut self, drag: Drag, ms: u64) {
        let times = &self.meta.timestamps_ms;
        let i = times.partition_point(|&t| t < ms);
        let bound = times.get(i).copied().unwrap_or(self.meta.duration_ms);
        let previous = i.checked_sub(1).map_or(0, |i| times[i]);
        let snap = if bound.abs_diff(ms) < previous.abs_diff(ms) {
            bound
        } else {
            previous
        };
        match drag {
            Drag::Head => self.seek(self.frame_at(ms)),
            Drag::Start => {
                let last = self.frame_at(self.end - 1);
                self.start = snap.min(times[last as usize]).min(self.end - 1);
                self.seek(self.limits().0);
            }
            Drag::End => {
                let first = self.limits().0 as usize;
                let min = times.partition_point(|&t| t <= times[first]);
                self.end = snap.max(times.get(min).copied().unwrap_or(self.meta.duration_ms));
                self.seek(self.limits().1);
            }
        }
    }

    pub(super) fn timeline(&mut self, ui: &mut Ui<'_>, l: Locale) {
        let pointer = ui.input().pointer;
        let dragging = ui.input().down;
        let cancelled = ui.input().cancel || self.exporting;
        let duration = self.meta.duration_ms;
        let mut changed = false;
        ui.canvas(Sizing::FILL, 48.)
            .aria_label(t(l, "裁剪时间线", "Trim timeline"))
            .track_pointer()
            .paint(|p| {
                let response = p.response();
                let width = (p.size().0 - 2. * PAD).max(1.);
                let x = |ms: u64| PAD + width * (ms as f64 / duration as f64) as f32;
                if !cancelled && let Some((px, py)) = pointer {
                    let at = px - response.rect().x;
                    let y = py - response.rect().y;
                    if response.press_started() {
                        // The head has its own lane, even on a one-frame selection.
                        let left = (at - x(self.start)).abs();
                        let right = (at - x(self.end)).abs();
                        self.drag = Some(if y < 12. || left.min(right) > 10. {
                            Drag::Head
                        } else if left <= right {
                            Drag::Start
                        } else {
                            Drag::End
                        });
                    }
                    if let Some(drag) = self.drag {
                        let before = (self.index, self.trim());
                        let fraction = ((at - PAD) / width).clamp(0., 1.);
                        self.trim_to(drag, (fraction as f64 * duration as f64).round() as u64);
                        changed = before != (self.index, self.trim());
                    }
                }
                let colors = *p.theme();
                let (a, b, c) = (x(self.start), x(self.end), x(self.time()));
                p.rounded(Rect::new(PAD, 15., width, 26.), 5., colors.border);
                p.rounded(Rect::new(a, 15., b - a, 26.), 4., colors.accent.alpha(0.24));
                for i in 0..=40 {
                    let u = PAD + i as f32 * width / 40.;
                    let h = if i % 5 == 0 { 12. } else { 6. };
                    p.rect(
                        Rect::new(u, 28. - h * 0.5, 1., h),
                        colors.foreground.alpha(0.36),
                    );
                }
                for y in [14., 40.] {
                    p.rect(Rect::new(a, y, b - a, 2.), colors.accent);
                }
                for u in [a, b] {
                    p.rounded(Rect::new(u - 6., 12., 12., 32.), 4., colors.accent);
                    p.rounded(
                        Rect::new(u - 1., 22., 2., 12.),
                        1.,
                        colors.accent_foreground,
                    );
                }
                let red = Color::hex(0xf44f5e);
                p.rounded(Rect::new(c - 5., 1., 10., 9.), 3., red);
                p.rect(Rect::new(c - 1., 8., 2., 37.), red);
            });
        if !dragging || cancelled {
            self.drag = None;
        }
        if changed {
            ui.request_repaint();
        }
    }
}
