//! A probe owns no UI or snapshot data. Dropping the editor disconnects its
//! queues without waiting for an OS accessibility call to finish.
use super::*;
use crisp_capture::DetectionId;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};

pub type ElementProbe = Box<dyn Fn(PointI32, Duration) -> Vec<RectI32> + Send + Sync>;
pub(super) const TIMEOUT: Duration = Duration::from_millis(250);
const PROBE_BUDGET: Duration = Duration::from_millis(60);
const DEBOUNCE: Duration = Duration::from_millis(16);

type Request = (DetectionId, PointI32, Instant);
pub(super) struct Probe {
    requests: Sender<Request>,
    results: Receiver<(DetectionId, Vec<RectI32>)>,
}

impl Probe {
    pub(super) fn submit(&self, id: DetectionId, point: PointI32, now: Instant) {
        let _ = self.requests.send((id, point, now));
    }
}

impl EditorOverlay {
    pub fn set_element_probe(&mut self, probe: ElementProbe, waker: cpui::Waker) -> io::Result<()> {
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
                    let (id, point, started) = request;
                    let Some(remaining) = TIMEOUT.checked_sub(started.elapsed()) else {
                        continue;
                    };
                    let rects = probe(point, remaining.min(PROBE_BUDGET));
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
            if self.gesture.is_some() {
                continue;
            }
            let now = Instant::now();
            for bounds in rects {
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
