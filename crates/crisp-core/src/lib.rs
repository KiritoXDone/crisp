//! Platform-independent contracts. Coordinates are physical desktop pixels.
#![forbid(unsafe_code)]
pub mod sync_route;
pub mod translation;

use serde::{Deserialize, Serialize};
use std::{num::NonZeroU32, time::Duration};

macro_rules! id {
    ($name:ident) => {
        #[derive(
            Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub u64);
    };
}

id!(EventId);
id!(SessionId);
id!(SnapshotId);
id!(Generation);

/// A history category. Queue order, folders and tags are separate views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryCollection {
    All,
    Images,
    Text,
    Favorites,
}

impl Generation {
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointI32 {
    pub x: i32,
    pub y: i32,
}

impl PointI32 {
    pub fn checked_offset(self, dx: i32, dy: i32) -> Option<Self> {
        Some(Self {
            x: self.x.checked_add(dx)?,
            y: self.y.checked_add(dy)?,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SizeU32 {
    pub width: u32,
    pub height: u32,
}

impl SizeU32 {
    pub fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub fn byte_len(self, format: PixelFormat) -> Option<usize> {
        (self.width as usize)
            .checked_mul(self.height as usize)?
            .checked_mul(format.bytes_per_pixel() as usize)
    }
}

/// Canvas proportions shared by the screenshot editor and export validator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AspectPreset {
    #[default]
    Auto,
    Ratio16x9,
    Ratio4x3,
    Ratio1x1,
}

/// Half-open rectangle. Empty or overflowing rectangles never overlap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RectI32 {
    pub origin: PointI32,
    pub size: SizeU32,
}

impl RectI32 {
    pub fn end(self) -> Option<PointI32> {
        Some(PointI32 {
            x: self.origin.x.checked_add_unsigned(self.size.width)?,
            y: self.origin.y.checked_add_unsigned(self.size.height)?,
        })
    }

    pub fn contains(self, point: PointI32) -> bool {
        self.end().is_some_and(|end| {
            self.origin.x <= point.x
                && point.x < end.x
                && self.origin.y <= point.y
                && point.y < end.y
        })
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let (a, b) = (self.end()?, other.end()?);
        let x = self.origin.x.max(other.origin.x);
        let y = self.origin.y.max(other.origin.y);
        let right = a.x.min(b.x);
        let bottom = a.y.min(b.y);
        (x < right && y < bottom).then(|| Self {
            origin: PointI32 { x, y },
            size: SizeU32 {
                width: right.abs_diff(x),
                height: bottom.abs_diff(y),
            },
        })
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.intersection(other).is_some()
    }
}

/// Positive display scale. Also rejects zero on deserialization.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rational {
    pub numerator: NonZeroU32,
    pub denominator: NonZeroU32,
}

impl Rational {
    pub const ONE: Self = Self {
        numerator: NonZeroU32::MIN,
        denominator: NonZeroU32::MIN,
    };

    pub fn new(numerator: u32, denominator: u32) -> Option<Self> {
        Some(Self {
            numerator: NonZeroU32::new(numerator)?,
            denominator: NonZeroU32::new(denominator)?,
        })
    }

    pub fn scale_floor(self, pixels: i32) -> Option<i32> {
        (i64::from(pixels) * i64::from(self.numerator.get()))
            .div_euclid(i64::from(self.denominator.get()))
            .try_into()
            .ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PixelFormat {
    Bgra8,
    Rgba8,
    Rgba16Float,
}

impl PixelFormat {
    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Bgra8 | Self::Rgba8 => 4,
            Self::Rgba16Float => 8,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorSpaceRef {
    Srgb,
    DisplayP3,
    ExtendedLinearSrgb,
    Icc([u8; 32]),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Availability {
    Available,
    NeedsPermission,
    NeedsUserGesture,
    NeedsCompositorIntegration,
    #[default]
    Unsupported,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformCapabilities {
    pub screen_capture: Availability,
    pub fullscreen_overlay: Availability,
    pub clipboard_monitor: Availability,
    pub global_hotkeys: Availability,
    pub smart_terminal_paste: Availability,
    pub offline_ocr: Availability,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardExclusionFlags {
    pub exclude_history: bool,
    pub exclude_sync: bool,
    pub concealed: bool,
    pub transient: bool,
    pub auto_generated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacyPolicy {
    pub allow_history: bool,
    pub allow_sync: bool,
}

impl Default for PrivacyPolicy {
    fn default() -> Self {
        Self {
            allow_history: true,
            allow_sync: false,
        }
    }
}

impl PrivacyPolicy {
    pub fn restrict(self, markers: ClipboardExclusionFlags) -> Self {
        let private = markers.concealed || markers.transient || markers.auto_generated;
        Self {
            allow_history: self.allow_history && !private && !markers.exclude_history,
            allow_sync: self.allow_sync && !private && !markers.exclude_sync,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipboardProjectionMode {
    #[default]
    ImageOnly,
    Terminal,
    FileManager,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LifecycleConfig {
    pub warm_idle: Duration,
    pub pressure_eviction: Duration,
}

impl Default for LifecycleConfig {
    fn default() -> Self {
        Self {
            warm_idle: Duration::from_secs(25),
            pressure_eviction: Duration::from_secs(2),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_signed_geometry() {
        let rect = RectI32 {
            origin: PointI32 { x: -100, y: -8 },
            size: SizeU32 {
                width: 120,
                height: 20,
            },
        };
        let second = RectI32 {
            origin: PointI32::default(),
            ..rect
        };
        let overlap = rect.intersection(second).unwrap();
        assert_eq!(
            overlap.size,
            SizeU32 {
                width: 20,
                height: 12
            }
        );
        assert_eq!(Some(overlap), second.intersection(rect));
        assert!(rect.contains(rect.origin));
        assert!(!rect.contains(rect.end().unwrap()));
        assert!(!rect.overlaps(RectI32 {
            origin: rect.end().unwrap(),
            ..rect
        }));
        assert!(!rect.overlaps(RectI32::default()));
        let invalid = RectI32 {
            origin: PointI32 { x: i32::MAX, y: 0 },
            ..rect
        };
        assert!(invalid.end().is_none());
        assert!(invalid.origin.checked_offset(1, 0).is_none());
        assert!(!invalid.overlaps(invalid));
    }

    #[test]
    fn ids_scales_and_sizes_do_not_wrap() {
        assert_eq!(Generation(1).next(), Some(Generation(2)));
        assert!(Generation(u64::MAX).next().is_none());
        assert!(Rational::new(0, 1).is_none());
        assert!(Rational::new(1, 0).is_none());
        let scale = Rational::new(3, 2).unwrap();
        assert_eq!(scale.scale_floor(-7), Some(-11));
        assert_eq!(scale.scale_floor(i32::MAX), None);
        assert_eq!(
            SizeU32 {
                width: u32::MAX,
                height: u32::MAX
            }
            .byte_len(PixelFormat::Rgba16Float),
            None
        );
    }

    #[test]
    fn exclusions_remain_independent() {
        let policy = PrivacyPolicy {
            allow_history: true,
            allow_sync: true,
        };
        let history = ClipboardExclusionFlags {
            exclude_history: true,
            ..Default::default()
        };
        let sync = ClipboardExclusionFlags {
            exclude_sync: true,
            ..Default::default()
        };
        assert_eq!(
            policy.restrict(history),
            PrivacyPolicy {
                allow_history: false,
                allow_sync: true
            }
        );
        assert_eq!(policy.restrict(sync), PrivacyPolicy::default());
        assert!(!PrivacyPolicy::default().restrict(history).allow_sync);
        let concealed = ClipboardExclusionFlags {
            concealed: true,
            ..Default::default()
        };
        assert_eq!(
            policy.restrict(concealed),
            PrivacyPolicy {
                allow_history: false,
                allow_sync: false
            }
        );
    }

    #[test]
    fn defaults_require_explicit_opt_in() {
        assert_eq!(
            PrivacyPolicy::default(),
            PrivacyPolicy {
                allow_history: true,
                allow_sync: false
            }
        );
        assert_eq!(
            ClipboardProjectionMode::default(),
            ClipboardProjectionMode::ImageOnly
        );
        assert_eq!(
            PlatformCapabilities::default().screen_capture,
            Availability::Unsupported
        );
        assert_eq!(
            LifecycleConfig::default().warm_idle,
            Duration::from_secs(25)
        );
        assert_eq!(
            LifecycleConfig::default().pressure_eviction,
            Duration::from_secs(2)
        );
    }

    #[test]
    fn all_marker_combinations_only_restrict_the_callers_policy() {
        for bits in 0u8..128 {
            let policy = PrivacyPolicy {
                allow_history: bits & 1 != 0,
                allow_sync: bits & 2 != 0,
            };
            let markers = ClipboardExclusionFlags {
                exclude_history: bits & 4 != 0,
                exclude_sync: bits & 8 != 0,
                concealed: bits & 16 != 0,
                transient: bits & 32 != 0,
                auto_generated: bits & 64 != 0,
            };
            let restricted = policy.restrict(markers);
            assert_eq!(
                restricted.allow_history,
                bits & 1 != 0 && bits & (4 | 16 | 32 | 64) == 0
            );
            assert_eq!(
                restricted.allow_sync,
                bits & 2 != 0 && bits & (8 | 16 | 32 | 64) == 0
            );
            assert_eq!(restricted.restrict(markers), restricted);
        }
    }

    #[test]
    fn desktop_extent_preserves_signed_origins_and_exclusive_edges() {
        let desktop = RectI32 {
            origin: PointI32 { x: i32::MIN, y: -1 },
            size: SizeU32 {
                width: u32::MAX,
                height: 2,
            },
        };
        assert_eq!(desktop.intersection(desktop), Some(desktop));
        assert!(desktop.contains(PointI32 {
            x: i32::MAX - 1,
            y: 0
        }));
        assert!(!desktop.contains(PointI32 { x: i32::MAX, y: 0 }));
        assert_eq!(desktop.origin.checked_offset(-1, 0), None);
        assert_eq!(Rational::ONE.scale_floor(i32::MIN), Some(i32::MIN));
        assert_eq!(Rational::new(1, 3).unwrap().scale_floor(-1), Some(-1));
    }

    #[test]
    fn physical_frame_sizes_account_for_format_and_empty_extents() {
        let size = SizeU32 {
            width: 5120,
            height: 2880,
        };
        assert_eq!(size.byte_len(PixelFormat::Bgra8), Some(58_982_400));
        assert_eq!(size.byte_len(PixelFormat::Rgba8), Some(58_982_400));
        assert_eq!(size.byte_len(PixelFormat::Rgba16Float), Some(117_964_800));
        assert!(SizeU32 { width: 0, ..size }.is_empty());
        assert!(SizeU32 { height: 0, ..size }.is_empty());
        assert_ne!(ColorSpaceRef::Icc([1; 32]), ColorSpaceRef::Icc([0; 32]));
    }
}
