//! A probe owns no UI or snapshot data. Dropping the editor disconnects its
//! queues without waiting for an OS accessibility call to finish.
use super::*;
use crisp_capture::{DetectionId, has_visual_boundary};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};

pub type ElementProbe = Box<dyn Fn(PointI32, Duration) -> Vec<RectI32> + Send + Sync>;
pub(super) const TIMEOUT: Duration = Duration::from_millis(250);
const PROBE_BUDGET: Duration = Duration::from_millis(60);
const DEBOUNCE: Duration = Duration::from_millis(16);

type Target = Option<(u64, RectI32)>;
type WindowProbe = Box<dyn Fn(PointI32, Duration, Target) -> Vec<RectI32> + Send + Sync>;
type Request = Option<(DetectionId, PointI32, Instant, Target)>;
pub(super) struct Probe {
    requests: Sender<Request>,
    results: Receiver<(DetectionId, Vec<RectI32>)>,
}

impl Probe {
    pub(super) fn submit(&self, id: DetectionId, point: PointI32, now: Instant, target: Target) {
        let _ = self.requests.send(Some((id, point, now, target)));
    }

    pub(super) fn cancel(&self) {
        let _ = self.requests.send(None);
    }
}

impl EditorOverlay {
    pub fn set_element_probe(&mut self, probe: ElementProbe, waker: cpui::Waker) -> io::Result<()> {
        self.set_window_probe(Box::new(move |p, budget, _| probe(p, budget)), waker)
    }

    pub fn set_window_probe(&mut self, probe: WindowProbe, waker: cpui::Waker) -> io::Result<()> {
        let (requests, rx) = mpsc::channel::<Request>();
        let (tx, results) = mpsc::channel();
        std::thread::Builder::new()
            .name("crisp-hover".into())
            .spawn(move || {
                while let Ok(mut request) = rx.recv() {
                    // Only inspect the last point after the cursor settles.
                    loop {
                        match rx.recv_timeout(DEBOUNCE) {
                            Ok(newer) => request = newer,
                            Err(RecvTimeoutError::Disconnected) => return,
                            Err(RecvTimeoutError::Timeout) => break,
                        }
                    }
                    let Some((id, point, started, target)) = request else {
                        continue;
                    };
                    let Some(remaining) = TIMEOUT.checked_sub(started.elapsed()) else {
                        continue;
                    };
                    let rects = probe(point, remaining.min(PROBE_BUDGET), target);
                    if !rects.is_empty() && started.elapsed() <= TIMEOUT {
                        if tx.send((id, rects)).is_err() {
                            break;
                        }
                        waker.wake();
                    }
                }
            })?;
        self.probe = Some(Probe { requests, results });
        Ok(())
    }

    pub fn poll_elements(&mut self) -> bool {
        let Some(probe) = &self.probe else {
            return false;
        };
        let before = self.candidate();
        for (id, rects) in probe.results.try_iter() {
            if self.gesture.is_some()
                || self.active_snap_mode() != UiSnapMode::Smart
                || self.candidate().is_none()
            {
                continue;
            }
            let now = Instant::now();
            let scale = self.descriptor().scale;
            let limit = |n| scale.scale_floor(n).unwrap_or(n).max(1) as u32;
            for bounds in rects {
                // Keep compact controls, including borderless buttons. Large
                // semantic layout groups need actual edges in this capture.
                if bounds.size.width < limit(8)
                    || bounds.size.height < limit(8)
                    || (bounds.size.width > limit(240)
                        && bounds.size.height > limit(120)
                        && !self.frozen_frame().is_some_and(|frame| {
                            has_visual_boundary(frame, self.document.canvas().origin, bounds)
                        }))
                {
                    continue;
                }
                self.session.offer(
                    id,
                    Candidate {
                        source: Detection::Accessibility,
                        bounds,
                    },
                    now,
                );
            }
        }
        self.candidate() != before
    }
}
