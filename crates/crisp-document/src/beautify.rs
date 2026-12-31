//! Reversible presentation settings. Colors in the settings are straight BGRA8.
//! All composition takes place in premultiplied BGRA8.

pub use crisp_core::AspectPreset;
use crisp_core::{RectI32, SizeU32};

use crate::{
    AnnotationDocument, Error, ExportInput, Image, SecureExport,
    composite::{canvas, draw_rounded, draw_shadow, validate_canvas},
    damage::rect,
    export::flatten,
    watermark,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub enum BackdropSpec {
    Solid([u8; 4]),
    /// Clockwise from the positive x-axis. Stops increase strictly in `[0, 1]`.
    LinearGradient {
        angle_deg: f32,
        stops: Vec<(f32, [u8; 4])>,
    },
    /// Normalized center. The optional second light sits opposite the center.
    RadialMesh {
        center: (f32, f32),
        inner: [u8; 4],
        outer: [u8; 4],
        accent: Option<[u8; 4]>,
    },
    #[default]
    Transparent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShadowSpec {
    pub offset_x: i32,
    pub offset_y: i32,
    /// Half-width of the separable box kernel, in pixels (0..=1024).
    pub blur_radius: u32,
    pub spread: i32,
    pub color: [u8; 4],
}

impl Default for ShadowSpec {
    fn default() -> Self {
        Self {
            offset_x: 0,
            offset_y: 10,
            blur_radius: 22,
            spread: 0,
            color: [27, 13, 10, 90],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatermarkCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// Single-line Unifont text. Scale 1 is 16 pixels high. Opacity is in `[0, 1]`.
#[derive(Clone, Debug, PartialEq)]
pub enum WatermarkSpec {
    Badge {
        text: String,
        corner: WatermarkCorner,
        opacity: f32,
        font_scale: u32,
    },
    /// Clockwise rotation around the canvas center. Spacing is the clear
    /// distance between consecutive text boxes before rotation.
    Tiled {
        text: String,
        angle_deg: f32,
        spacing_x: u32,
        spacing_y: u32,
        opacity: f32,
        font_scale: u32,
    },
}

/// Disabled by default. Enabled canvases are limited to 65,536 pixels per
/// edge and 2^28 pixels in total, including padding.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BeautifySpec {
    pub enabled: bool,
    pub padding: u32,
    pub corner_radius: u32,
    pub shadow: Option<ShadowSpec>,
    pub backdrop: BackdropSpec,
    pub aspect: AspectPreset,
    pub watermark: Option<WatermarkSpec>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeautifyPreset {
    Sunset,
    Ocean,
    Slate,
    Emerald,
    CleanLight,
    CleanDark,
}

impl BeautifyPreset {
    const PADDING: u32 = 48;

    /// Recompute a preset canvas from the original crop without allocating an
    /// image or exposing the watermark or presentation colors to the agent.
    pub fn canvas_size(
        size: SizeU32,
        padded: bool,
        aspect: AspectPreset,
    ) -> Result<SizeU32, Error> {
        let (canvas, _) = BeautifySpec {
            padding: if padded { Self::PADDING } else { 0 },
            aspect,
            ..Default::default()
        }
        .layout(size)?;
        validate_canvas(canvas)?;
        Ok(canvas)
    }

    pub fn backdrop(self) -> BackdropSpec {
        match self {
            Self::Sunset => BackdropSpec::LinearGradient {
                angle_deg: 135.0,
                stops: vec![
                    (0.0, [118, 210, 255, 255]),
                    (0.48, [128, 98, 250, 255]),
                    (1.0, [197, 65, 119, 255]),
                ],
            },
            Self::Ocean => BackdropSpec::RadialMesh {
                center: (0.18, 0.14),
                inner: [237, 232, 106, 255],
                outer: [132, 44, 21, 255],
                accent: Some([255, 121, 88, 255]),
            },
            Self::Slate => BackdropSpec::LinearGradient {
                angle_deg: 60.0,
                stops: vec![(0.0, [67, 45, 31, 255]), (1.0, [178, 157, 138, 255])],
            },
            Self::Emerald => BackdropSpec::RadialMesh {
                center: (0.75, 0.2),
                inner: [180, 248, 142, 255],
                outer: [62, 69, 2, 255],
                accent: Some([157, 179, 18, 255]),
            },
            Self::CleanLight => BackdropSpec::Solid([251, 248, 247, 255]),
            Self::CleanDark => BackdropSpec::Solid([34, 27, 24, 255]),
        }
    }

    pub fn spec(self) -> BeautifySpec {
        BeautifySpec {
            enabled: true,
            padding: Self::PADDING,
            corner_radius: 16,
            shadow: Some(ShadowSpec::default()),
            backdrop: self.backdrop(),
            ..BeautifySpec::default()
        }
    }
}

impl BeautifySpec {
    // Use the smallest integral multiple of the requested ratio. If a margin
    // is odd the extra pixel belongs to the right/bottom.
    fn layout(&self, size: SizeU32) -> Result<(SizeU32, RectI32), Error> {
        if size.is_empty() {
            return Err(Error::Geometry);
        }
        let padding = 2 * u64::from(self.padding);
        let mut w = u64::from(size.width) + padding;
        let mut h = u64::from(size.height) + padding;
        let (a, b) = match self.aspect {
            AspectPreset::Auto => (w, h),
            AspectPreset::Ratio16x9 => (16, 9),
            AspectPreset::Ratio4x3 => (4, 3),
            AspectPreset::Ratio1x1 => (1, 1),
        };
        let units = w.div_ceil(a).max(h.div_ceil(b));
        w = units * a;
        h = units * b;
        let width = u32::try_from(w).map_err(|_| Error::Geometry)?;
        let height = u32::try_from(h).map_err(|_| Error::Geometry)?;
        let frame = rect(
            ((width - size.width) / 2) as i32,
            ((height - size.height) / 2) as i32,
            size.width,
            size.height,
        );
        Ok((SizeU32 { width, height }, frame))
    }
}

/// Make an independent, origin-local presentation of an already flattened
/// image. For annotated documents, use [`export_secure_beautified`].
pub fn beautify(image: &Image, spec: &BeautifySpec) -> Result<Image, Error> {
    let size = image.bounds.size;
    if !spec.enabled {
        let bounds = rect(0, 0, size.width, size.height);
        let mut out = Image::new(bounds, false)?;
        for (y, row) in out.rows_mut(bounds).enumerate() {
            row.copy_from_slice(image.row(y as u32));
        }
        return Ok(out);
    }
    let (size, frame) = spec.layout(size)?;
    let mut out = canvas(size, &spec.backdrop)?;
    if let Some(shadow) = spec.shadow {
        draw_shadow(&mut out, frame, spec.corner_radius, shadow)?;
    }
    draw_rounded(&mut out, frame, spec.corner_radius, |x, y| {
        image.row(y)[x as usize]
    });
    if let Some(mark) = &spec.watermark {
        watermark::draw(&mut out, mark)?;
    }
    Ok(out)
}

/// Flatten enabled security masks before any presentation effect. Only the
/// flattened image crosses the composition boundary. The thumbnail and
/// surviving OCR coordinates refer to the final padded canvas.
pub fn export_secure_beautified(
    doc: &AnnotationDocument,
    input: ExportInput<'_>,
    spec: &BeautifySpec,
) -> Result<SecureExport, Error> {
    flatten(doc, input, spec.enabled.then_some(spec))
}
