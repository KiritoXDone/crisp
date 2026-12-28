//! Recognize a whole clipboard value, never a color embedded in prose.
pub fn parse_color_swatch(text: &str) -> Option<(u8, u8, u8, String)> {
    let text = text.trim();
    let [r, g, b] = if let Some(hex) = text.strip_prefix('#') {
        if !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        match hex.len() {
            3 => {
                let value = u16::from_str_radix(hex, 16).ok()?;
                [8, 4, 0].map(|shift| (((value >> shift) & 15) * 17) as u8)
            }
            6 | 8 => {
                let [_, r, g, b] = u32::from_str_radix(&hex[..6], 16).ok()?.to_be_bytes();
                // Preserve the explicit alpha in the label, even for an opaque chip.
                return Some((r, g, b, text.to_ascii_uppercase()));
            }
            _ => return None,
        }
    } else {
        let (name, args) = text.strip_suffix(')')?.split_once('(')?;
        let mut values = args.split(',').map(str::trim);
        let (a, b, c) = (values.next()?, values.next()?, values.next()?);
        if values.next().is_some() {
            return None;
        }
        if name.eq_ignore_ascii_case("rgb") {
            [a.parse().ok()?, b.parse().ok()?, c.parse().ok()?]
        } else if name.eq_ignore_ascii_case("hsl") {
            hsl(a, b, c)?
        } else {
            return None;
        }
    };
    Some((r, g, b, format!("#{r:02X}{g:02X}{b:02X}")))
}

fn hsl(hue: &str, saturation: &str, lightness: &str) -> Option<[u8; 3]> {
    let percent = |text: &str| {
        let n = text.strip_suffix('%')?.parse::<f64>().ok()?;
        (0.0..=100.).contains(&n).then_some(n / 100.)
    };
    let h = hue.parse::<f64>().ok()?;
    if !h.is_finite() {
        return None;
    }
    let s = percent(saturation)?;
    let l = percent(lightness)?;
    let chroma = (1. - (2. * l - 1.).abs()) * s;
    let sector = h.rem_euclid(360.) / 60.;
    let x = chroma * (1. - (sector % 2. - 1.).abs());
    let rgb = match sector as u8 {
        0 => [chroma, x, 0.],
        1 => [x, chroma, 0.],
        2 => [0., chroma, x],
        3 => [0., x, chroma],
        4 => [x, 0., chroma],
        _ => [chroma, 0., x],
    };
    Some(rgb.map(|v| ((v + l - chroma / 2.) * 255.).round() as u8))
}
