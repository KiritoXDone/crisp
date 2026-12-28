//! Windows Graphics Capture R16G16B16A16_FLOAT (linear scRGB) to opaque SDR.
//! Caller supplies the current SDR reference white in nits. One scRGB unit is 80 nits.

use std::io;

fn linear(bits: u16) -> f32 {
    let exponent = (bits >> 10) & 31;
    let fraction = u32::from(bits & 1023);
    if bits >> 15 != 0 || exponent == 31 {
        return 0.;
    }
    if exponent == 0 {
        return fraction as f32 / 16_777_216.;
    }
    f32::from_bits(((u32::from(exponent) + 112) << 23) | (fraction << 13))
}

fn srgb(v: f32) -> u8 {
    let encoded = if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    };
    (encoded * 255.).round() as u8
}

/// Convert one row (or contiguous frame). Each input channel holds IEEE binary16
/// bits. A continuous exponential shoulder above 80% white scales all channels
/// equally to preserve hue. Invalid FP values and negative light map to zero.
pub fn tone_map_rgba16_float(
    source: &[[u16; 4]],
    bgra: &mut [[u8; 4]],
    white_nits: f32,
) -> io::Result<()> {
    if source.len() != bgra.len() || !(1.0..=10_000.).contains(&white_nits) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid row or SDR white",
        ));
    }
    for (&[r, g, b, _], out) in source.iter().zip(bgra) {
        let rgb = [b, g, r].map(|bits| linear(bits) * (80. / white_nits));
        let peak = rgb.into_iter().fold(0., f32::max);
        let scale = if peak > 0.8 {
            (1. - 0.2 * ((0.8 - peak) / 0.2).exp()) / peak
        } else {
            1.
        };
        let [b, g, r] = rgb.map(|c| srgb(c * scale));
        *out = [b, g, r, 255];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_patches_and_nonfinite_samples() {
        let mut out = [[0; 4]; 4];
        tone_map_rgba16_float(
            &[
                [0x3800, 0x3400, 0x3000, 0], // 0.5, 0.25, 0.125
                [0x4000, 0x3c00, 0x3800, 0], // HDR red, green and blue in 4:2:1
                [0xfc00, 0x7e00, 0x7c00, 0],
                [0x3c00; 4],
            ],
            &mut out,
            80.,
        )
        .unwrap();
        assert_eq!(
            out,
            [
                [99, 137, 188, 255],
                [137, 187, 255, 255],
                [0, 0, 0, 255],
                [247, 247, 247, 255]
            ]
        );
        assert_eq!(linear(1), 2f32.powi(-24));
        assert_eq!(linear(0x7bff), 65504.);
        assert_eq!(linear(0xbc00), 0.);
        assert!(tone_map_rgba16_float(&[], &mut out, 80.).is_err());
        assert!(tone_map_rgba16_float(&[], &mut [], f32::NAN).is_err());
    }

    #[test]
    fn reference_white_and_monotone_greys() {
        let mut last = 0;
        for value in 0..=0x7bff {
            let mut out = [[0; 4]];
            tone_map_rgba16_float(&[[value; 4]], &mut out, 160.).unwrap();
            let [b, g, r, a] = out[0];
            assert_eq!((b, g, a), (r, r, 255));
            assert!(r >= last);
            if value == 0x3c00 {
                assert_eq!(r, 188);
            }
            last = r;
        }
        assert_eq!(last, 255);
    }
}
