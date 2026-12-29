//! Picker values are expressed in sRGB even on a Display P3 surface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ColorFormat {
    #[default]
    Hex,
    Rgb,
    Hsl,
    Oklch,
}

impl ColorFormat {
    pub fn next(self) -> Self {
        match self {
            Self::Hex => Self::Rgb,
            Self::Rgb => Self::Hsl,
            Self::Hsl => Self::Oklch,
            Self::Oklch => Self::Hex,
        }
    }

    pub fn format(self, rgb: [u8; 3]) -> String {
        let [r, g, b] = rgb;
        match self {
            Self::Hex => format!("#{r:02X}{g:02X}{b:02X}"),
            Self::Rgb => format!("rgb({r}, {g}, {b})"),
            Self::Hsl => {
                let [h, s, l] = hsl(rgb);
                let tenth = |v: f64| (v * 10.).round() / 10.;
                format!("hsl({}, {}%, {}%)", h.round() % 360., tenth(s), tenth(l))
            }
            Self::Oklch => {
                let [l, c, h] = oklch(rgb);
                let percent = (l * 10000.).round() / 100.;
                if c == 0. {
                    format!("oklch({percent}% 0 0)")
                } else {
                    format!("oklch({percent}% {c:.4} {h:.1})")
                }
            }
        }
    }
}

/// Hue in degrees, saturation and lightness in percent.
pub fn hsl(rgb: [u8; 3]) -> [f64; 3] {
    let [r, g, b] = rgb.map(|v| f64::from(v) / 255.);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let l = (max + min) / 2.;
    if d == 0. {
        return [0., 0., l * 100.];
    }
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.)
    } else if max == g {
        (b - r) / d + 2.
    } else {
        (r - g) / d + 4.
    };
    [h * 60., d / (1. - (2. * l - 1.).abs()) * 100., l * 100.]
}

fn linear(channel: u8) -> f64 {
    let v = f64::from(channel) / 255.;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Linear sRGB → LMS → OKLab, in polar form. Neutrals have no hue.
pub fn oklch(rgb: [u8; 3]) -> [f64; 3] {
    let [r, g, b] = rgb.map(linear);
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    let lightness = 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s;
    let a = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
    let b = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
    if a.hypot(b) < 1e-7 {
        [lightness, 0., 0.]
    } else {
        [
            lightness,
            a.hypot(b),
            b.atan2(a).to_degrees().rem_euclid(360.),
        ]
    }
}

// The transfer curve is common to both spaces. A lookup avoids powf in
// the inner loop when converting the full-resolution export.
pub(crate) fn srgb(rgb: [u8; 3]) -> [u8; 3] {
    static LINEAR: std::sync::LazyLock<[f64; 256]> =
        std::sync::LazyLock::new(|| std::array::from_fn(|i| linear(i as u8)));
    static ENCODE: std::sync::LazyLock<[u8; 4097]> = std::sync::LazyLock::new(|| {
        std::array::from_fn(|i| {
            let v = i as f64 / 4096.;
            let c = if v <= 0.0031308 {
                12.92 * v
            } else {
                1.055 * v.powf(1. / 2.4) - 0.055
            };
            (255. * c).round() as u8
        })
    });
    let [r, g, b] = rgb.map(|v| LINEAR[v as usize]);
    [
        1.22494 * r - 0.22494 * g,
        -0.042057 * r + 1.042057 * g,
        -0.019638 * r - 0.078636 * g + 1.098274 * b,
    ]
    .map(|v| ENCODE[(4096. * v.clamp(0., 1.)).round() as usize])
}

impl super::EditorOverlay {
    pub(super) fn draw_loupe(&self, frame: &mut cpui::Frame<'_>, r: cpui::Rect) {
        use cpui::{Color, Font, Rect};
        let (x, y) = self.local(self.pointer);
        self.chrome.surface(frame, r);
        let center = Rect::new(r.x + 99., r.y + 48., 10., 10.);
        for j in -4..=4 {
            for i in -4..=4 {
                let [a, b, c] = self.source.sample((x + i as f32, y + j as f32));
                frame.rect(
                    Rect::new(
                        center.x + 10. * i as f32,
                        center.y + 10. * j as f32,
                        10.,
                        10.,
                    ),
                    Color::hex(u32::from_be_bytes([0, a, b, c])),
                );
            }
        }
        let px = 1. / frame.scale();
        for (r, color) in [(center.inset(-px, -px), 0), (center, 0xffffff)] {
            crate::overlay::subtract(r, r.inset(px, px), |edge| {
                frame.rect(edge, Color::hex(color))
            });
        }
        let coords = format!("{}, {}", self.pointer.x, self.pointer.y);
        for (text, y, ink) in [
            (self.picked_color(), 116., self.chrome.ink),
            (coords, 136., self.chrome.muted),
        ] {
            let font = Font::mono(12.);
            let x = r.x + (r.w - frame.measure(font, &text)) * 0.5;
            frame.text(font, (x, r.y + y), &text, ink, r);
        }
    }
}
