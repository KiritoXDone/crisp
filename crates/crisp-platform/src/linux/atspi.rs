//! One-shot AT-SPI geometry queries on the existing hover worker. No cache,
//! event subscriptions, application text, or activation of absent services.
#![forbid(unsafe_code)]
use super::portal::{
    self,
    bus::{Method, PassiveBus, Reader},
};
use crisp_core::{PointI32, Rational, RectI32, SizeU32};
use std::{
    io,
    time::{Duration, Instant},
};

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
const INVALID: io::ErrorKind = io::ErrorKind::InvalidData;
const ACTIVE: u32 = 1 << 1;
const SHOWING: u32 = 1 << 25;
const VISIBLE: u32 = 1 << 30;
const UNAVAILABLE: u32 = (1 << 6) | (1 << 15) | (1 << 27); // defunct, iconified, stale

fn connect(deadline: Instant) -> io::Result<PassiveBus> {
    let left = || deadline.saturating_duration_since(Instant::now());
    let address = match std::env::var("AT_SPI_BUS_ADDRESS") {
        Ok(address) => address,
        Err(_) => {
            let mut session = PassiveBus::open(portal::connect(left())?, deadline)?;
            let body = session.query(
                Method {
                    destination: "org.a11y.Bus",
                    path: "/org/a11y/bus",
                    interface: "org.a11y.Bus",
                    member: "GetAddress",
                },
                "",
                &[],
                "s",
            )?;
            Reader::new(&body).string(false)?.to_owned()
        }
    };
    PassiveBus::open(
        portal::connect_address(Some(&address), None, left())?,
        deadline,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Object<'a> {
    name: &'a str,
    path: &'a str,
}

impl<'a> Object<'a> {
    fn read(reader: &mut Reader<'a>) -> io::Result<Self> {
        let name = reader.string(false)?;
        let path = reader.string(false)?;
        // Only follow unique peers and AT-SPI paths. Null references end a hit path.
        if !name.starts_with(':')
            || name.len() > 255
            || !path.starts_with("/org/a11y/atspi/accessible/")
            || path.len() > 1024
        {
            return Err(INVALID.into());
        }
        Ok(Self { name, path })
    }

    fn method(self, interface: &'a str, member: &'a str) -> Method<'a> {
        Method {
            destination: self.name,
            path: self.path,
            interface,
            member,
        }
    }

    fn children(self, bus: &mut PassiveBus) -> io::Result<Vec<u8>> {
        bus.query(self.method(ACCESSIBLE, "GetChildren"), "", &[], "a(so)")
    }

    fn state(self, bus: &mut PassiveBus) -> io::Result<u32> {
        let data = bus.query(self.method(ACCESSIBLE, "GetState"), "", &[], "au")?;
        state(&data)
    }

    fn bounds(self, bus: &mut PassiveBus) -> io::Result<RectI32> {
        // ATSPI_COORD_TYPE_SCREEN, never assume a window-relative fallback.
        let data = bus.query(self.method(COMPONENT, "GetExtents"), "u", &[0; 4], "(iiii)")?;
        extents(&data)
    }
}

fn state(data: &[u8]) -> io::Result<u32> {
    let mut reader = Reader::new(data);
    if reader.u32()? != 8 || data.len() != 12 {
        return Err(INVALID.into());
    }
    reader.u32()
}

fn showing(bits: u32) -> bool {
    bits & UNAVAILABLE == 0 && bits & (VISIBLE | SHOWING) == VISIBLE | SHOWING
}

fn extents(data: &[u8]) -> io::Result<RectI32> {
    let mut reader = Reader::new(data);
    let mut int = || reader.u32().map(|n| n as i32);
    let rect = RectI32 {
        origin: PointI32 {
            x: int()?,
            y: int()?,
        },
        size: SizeU32 {
            width: int()?.try_into().map_err(|_| INVALID)?,
            height: int()?.try_into().map_err(|_| INVALID)?,
        },
    };
    if data.len() != 16
        || rect.size.is_empty()
        || rect.end().is_none()
        || rect.origin.x == i32::MIN
        || rect.origin.y == i32::MIN
    {
        return Err(INVALID.into());
    }
    Ok(rect)
}

fn children(data: &[u8]) -> io::Result<Vec<Object<'_>>> {
    let size = Reader::new(data).u32()? as usize;
    if size.checked_add(8) != Some(data.len()) {
        return Err(INVALID.into());
    }
    let mut objects = Vec::new();
    let mut pos = 8;
    while pos < data.len() {
        if objects.len() == 64 {
            return Err(INVALID.into());
        }
        let mut reader = Reader::new(&data[pos..]);
        objects.push(Object::read(&mut reader)?);
        pos = (data.len() - reader.remaining()).next_multiple_of(8);
    }
    Ok(objects)
}

fn physical(rect: RectI32, scale: Rational) -> Option<RectI32> {
    let edge = |p: PointI32| {
        Some(PointI32 {
            x: scale.scale_floor(p.x)?,
            y: scale.scale_floor(p.y)?,
        })
    };
    let origin = edge(rect.origin)?;
    let end = edge(rect.end()?)?;
    Some(RectI32 {
        origin,
        size: SizeU32 {
            width: end.x.abs_diff(origin.x),
            height: end.y.abs_diff(origin.y),
        },
    })
}

fn trace(
    bus: &mut PassiveBus,
    frame: Object<'_>,
    point: PointI32,
    scale: Rational,
    mut clip: RectI32,
) -> Vec<RectI32> {
    let inverse = Rational {
        numerator: scale.denominator,
        denominator: scale.numerator,
    };
    let (Some(x), Some(y)) = (inverse.scale_floor(point.x), inverse.scale_floor(point.y)) else {
        return vec![];
    };
    let args = [x.to_le_bytes(), y.to_le_bytes(), [0; 4]].concat();
    let mut result = Vec::new();
    let mut current: Option<(String, String)> = None;
    for _ in 0..16 {
        let node = match &current {
            None => frame,
            Some((name, path)) => Object { name, path },
        };
        let Ok(data) = bus.query(
            node.method(COMPONENT, "GetAccessibleAtPoint"),
            "iiu",
            &args,
            "(so)",
        ) else {
            break;
        };
        let Ok(child) = Object::read(&mut Reader::new(&data)) else {
            break;
        };
        if child == node || !child.state(bus).is_ok_and(showing) {
            break;
        }
        let Some(bounds) = child
            .bounds(bus)
            .ok()
            .and_then(|r| physical(r, scale))
            .and_then(|r| clip.intersection(r))
            .filter(|r| r.contains(point))
        else {
            break;
        };
        if clip != bounds {
            result.push(bounds);
        }
        clip = bounds;
        current = Some((child.name.to_owned(), child.path.to_owned()));
    }
    result
}

fn query(point: PointI32, deadline: Instant, target: Option<RectI32>) -> io::Result<Vec<RectI32>> {
    let mut bus = connect(deadline)?;
    let registry = Object {
        name: "org.a11y.atspi.Registry",
        path: "/org/a11y/atspi/accessible/root",
    };
    let apps = registry.children(&mut bus)?;
    let display = if super::is_wayland() {
        use crate::{Native, Platform};
        // Never take ownership of the UI's inherited WAYLAND_SOCKET.
        if super::inherited_socket() {
            return Err(INVALID.into());
        }
        let mut displays = Native
            .displays()?
            .into_iter()
            .filter(|d| d.bounds.contains(point));
        let display = displays.next().ok_or(INVALID)?;
        if displays.next().is_some() {
            return Err(INVALID.into());
        }
        Some(display)
    } else {
        None
    };
    // Without a frozen X11 window the only toolkit scale hint available
    // is the session default. Prefer the actual captured bounds whenever possible.
    let default_scale = display.as_ref().map_or_else(
        || {
            std::env::var("GDK_SCALE")
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|&v| v <= 8)
                .and_then(|v| Rational::new(v, 1))
                .unwrap_or(Rational::ONE)
        },
        |d| d.scale,
    );
    // The registry is not in stacking order. Never pick the first of
    // several maximized windows matching the same frozen geometry.
    let mut candidate = None;
    let mut visible_frames = 0;
    for app in children(&apps)? {
        let Ok(windows) = app.children(&mut bus) else {
            visible_frames += 1; // Unknown peer rules out the single-frame fallback.
            continue;
        };
        for frame in children(&windows)? {
            let Ok(bits) = frame.state(&mut bus) else {
                visible_frames += 1;
                continue;
            };
            if !showing(bits) {
                continue;
            }
            visible_frames += 1;
            let Ok(rect) = frame.bounds(&mut bus) else {
                continue;
            };
            // X11 AT-SPI providers may report toolkit units. Validate against
            // all four frozen edges before accepting a non-native scale.
            let scale = if let Some(bounds) = target {
                if bounds.size.width < rect.size.width
                    || bounds.size.width > rect.size.width.saturating_mul(8)
                {
                    continue;
                }
                Rational::new(bounds.size.width, rect.size.width).ok_or(INVALID)?
            } else {
                default_scale
            };
            let Some(bounds) = physical(rect, scale) else {
                continue;
            };
            if !bounds.contains(point) || target.is_some_and(|t| t != bounds) {
                continue;
            }
            // Wayland toolkits without screen coordinates often return (0,0)
            // for every window. Only accept that origin for a full output.
            if display
                .as_ref()
                .is_some_and(|d| bounds.origin == PointI32::default() && bounds != d.bounds)
            {
                continue;
            }
            let active = bits & ACTIVE != 0;
            if target.is_none() && !active && !display.as_ref().is_some_and(|d| bounds == d.bounds)
            {
                continue;
            }
            if candidate.is_some() {
                return Ok(vec![]);
            }
            candidate = Some((
                frame.name.to_owned(),
                frame.path.to_owned(),
                scale,
                bounds,
                active,
            ));
        }
    }
    let Some((name, path, scale, bounds, active)) = candidate else {
        return Ok(vec![]);
    };
    // On a headless Wayland seat without a keyboard GTK may omit ACTIVE.
    // Only trust an unanchored inactive frame if it alone fills the output.
    if target.is_none() && !active && visible_frames != 1 {
        return Ok(vec![]);
    }
    Ok(trace(
        &mut bus,
        Object {
            name: &name,
            path: &path,
        },
        point,
        scale,
        bounds,
    ))
}

pub(crate) fn elements(
    point: PointI32,
    start: Instant,
    timeout: Duration,
    target: Option<(u64, RectI32)>,
) -> Vec<RectI32> {
    if target.is_some_and(|(id, bounds)| id == 0 || !bounds.contains(point)) {
        return vec![];
    }
    query(
        point,
        start + timeout.min(Duration::from_millis(200)),
        target.map(|(_, bounds)| bounds),
    )
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(values: &[i32]) -> Vec<u8> {
        values.iter().flat_map(|n| n.to_le_bytes()).collect()
    }

    #[test]
    fn only_showing_live_controls() {
        let visible = VISIBLE | SHOWING;
        assert!(showing(state(&words(&[8, visible as i32, 0])).unwrap()));
        for bits in [
            0,
            VISIBLE,
            SHOWING,
            visible | 64,
            visible | (1 << 15),
            visible | (1 << 27),
        ] {
            assert!(!showing(bits));
        }
        assert!(state(&words(&[8, visible as i32])).is_err());
    }

    #[test]
    fn signed_screen_edges_and_fractional_scaling() {
        let rect = extents(&words(&[-3, 7, 3, 5])).unwrap();
        assert_eq!(
            physical(rect, Rational::new(3, 2).unwrap()),
            Some(extents(&words(&[-5, 10, 5, 8])).unwrap())
        );
        for invalid in [
            [i32::MIN, 1, 10, 4],
            [0, 0, -3, 2],
            [0, 0, 2, 0],
            [1, 2, i32::MAX, 8],
        ] {
            assert!(extents(&words(&invalid)).is_err());
        }
        assert!(
            physical(
                extents(&words(&[1, 0, i32::MAX - 1, 3])).unwrap(),
                Rational::new(2, 1).unwrap()
            )
            .is_none()
        );
    }

    #[test]
    fn aligned_bounded_references_reject_null_and_truncation() {
        let mut data = vec![0; 8];
        for count in 1..=65 {
            data.resize(data.len().next_multiple_of(8), 0);
            for field in [":1.7", "/org/a11y/atspi/accessible/123"] {
                data.resize(data.len().next_multiple_of(4), 0);
                data.extend((field.len() as u32).to_le_bytes());
                data.extend(field.as_bytes());
                data.push(0);
            }
            let len = (data.len() - 8) as u32;
            data[..4].copy_from_slice(&len.to_le_bytes());
            if count == 65 {
                assert!(children(&data).is_err());
            } else {
                assert_eq!(children(&data).unwrap().len(), count);
                assert!(children(&data[..data.len() - 1]).is_err());
                data[12] = b'a';
                assert!(children(&data).is_err());
                data[12] = b':';
            }
        }
    }

    #[test]
    fn hung_bus_authentication_obeys_the_original_deadline() {
        use std::os::unix::net::UnixStream;
        let (client, _peer) = UnixStream::pair().unwrap();
        let socket = super::super::socket::Socket::new(client, Duration::from_secs(2)).unwrap();
        let start = Instant::now();
        assert!(
            matches!(PassiveBus::open(socket, start + Duration::from_millis(10)), Err(e) if e.kind() == io::ErrorKind::TimedOut)
        );
        assert!(start.elapsed() < Duration::from_secs(1));
    }
}
