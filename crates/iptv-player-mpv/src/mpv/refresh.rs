//! Fullscreen refresh matching. The UI samples the window and playback;
//! one worker serializes all OS mode changes, including restoration.
use crate::RefreshPolicy;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use super::linux_refresh::Backend;
#[cfg(target_os = "macos")]
use super::mac_refresh::Backend;
#[cfg(windows)]
use super::win_refresh::Backend;

pub(super) trait Modes {
    type Saved: Send;

    /// Only apply an advertised mode at the same resolution.
    fn apply(&mut self, output: &str, fps: f64, current: &dyn Fn() -> bool) -> Option<Self::Saved>;
    fn applied(saved: &Self::Saved) -> f64;
    /// Restore only if the same output is still in the mode we set.
    fn restore(&mut self, saved: Self::Saved) -> bool;
}

const DWELL: Duration = Duration::from_secs(7);

fn standard(fps: f64) -> Option<f64> {
    [
        24000.0 / 1001.0,
        24.0,
        25.0,
        30000.0 / 1001.0,
        30.0,
        50.0,
        60000.0 / 1001.0,
        60.0,
    ]
    .into_iter()
    .find(|&rate| (rate - fps).abs() < rate * 0.00045)
}

fn compatible(fps: f64, hz: f64) -> bool {
    let n = (hz / fps).round();
    hz.is_finite() && n >= 1.0 && (hz - fps * n).abs() < hz * 0.00045
}

/// Preserve a compatible mode, including high refresh multiples. Otherwise
/// prefer the lowest compatible mode >= 48 Hz, then native film cadence.
/// Compare relative error so 59.94 and 60 never collapse to the same rate.
pub(super) fn select(
    fps: f64,
    current: f64,
    available: impl IntoIterator<Item = f64>,
) -> Option<f64> {
    let fps = standard(fps)?;
    let matches = |hz| compatible(fps, hz);
    if !current.is_finite() || current <= 0.0 || matches(current) {
        return None;
    }
    available
        .into_iter()
        .filter(|&hz| matches(hz) && (hz >= 47.9 || fps <= 24.0))
        .min_by(|a, b| (*a < 47.9).cmp(&(*b < 47.9)).then(a.total_cmp(b)))
}

#[derive(Clone, PartialEq, Debug)]
struct Target {
    output: String,
    fps: f64,
}

#[derive(Default)]
struct Dwell {
    candidate: Option<(i64, Option<Target>, Instant)>,
    requested: Option<Target>,
    retry: bool,
}

impl Dwell {
    /// None means unchanged. A paused or buffering stream may hold a
    /// switch, but cannot start one or count toward the dwell.
    fn update(
        &mut self,
        now: Instant,
        output: Option<String>,
        token: i64,
        playing: bool,
        fps: f64,
    ) -> Option<Option<Target>> {
        let mut next = self.requested.clone();
        if next
            .as_ref()
            .is_some_and(|t| Some(&t.output) != output.as_ref())
        {
            next = None;
        }
        if let Some(output) = output.filter(|_| playing) {
            // Sustained unsupported cadence releases a previous tune's
            // mode. A single noisy sample should never flash the screen.
            let target = standard(fps).map(|fps| Target { output, fps });
            match &self.candidate {
                Some((id, previous, since)) if token == *id && previous == &target => {
                    if now.duration_since(*since) >= DWELL {
                        // An interrupted lookup can be retried after a
                        // fresh dwell, even on the same output and rate.
                        if std::mem::take(&mut self.retry) && target.is_some() && target == next {
                            return Some(target);
                        }
                        next = target;
                    }
                }
                _ => self.candidate = Some((token, target, now)),
            }
        } else {
            self.candidate = None;
        }
        if self.requested == next {
            return None;
        }
        self.retry = false;
        self.requested = next.clone();
        Some(next)
    }
}

// The UI owns the only strong reference. A superseded request or a
// closed window cannot start a switch after a slow display query.
struct Change {
    target: Target,
    valid: Weak<()>,
}

#[derive(Default)]
pub(super) struct Controller {
    policy: RefreshPolicy,
    dwell: Dwell,
    current: Option<Arc<()>>,
    worker: Option<(Sender<Option<Change>>, Receiver<()>)>,
}

impl Controller {
    pub(super) fn enabled(&self) -> bool {
        self.policy != RefreshPolicy::Off
    }

    pub(super) fn set_policy(&mut self, policy: RefreshPolicy) {
        self.policy = policy;
        if policy == RefreshPolicy::Hold {
            self.cancel_pending();
        }
        if policy != RefreshPolicy::Match {
            self.dwell.candidate = None;
        }
        if policy == RefreshPolicy::Off {
            self.sample(None, 0, false, 0.0);
        }
    }

    fn cancel_pending(&mut self) {
        // Retain the restore obligation. A weak reference exists only
        // while a worker is still processing this request.
        if let Some(current) = self.current.take()
            && Arc::weak_count(&current) > 0
        {
            self.dwell.retry = true;
        }
    }

    pub(super) fn sample(&mut self, output: Option<String>, token: i64, playing: bool, fps: f64) {
        self.sample_at(Instant::now(), output, token, playing, fps);
    }

    fn sample_at(
        &mut self,
        now: Instant,
        output: Option<String>,
        token: i64,
        playing: bool,
        fps: f64,
    ) {
        if !playing {
            self.cancel_pending();
        }
        let playing = playing && self.policy == RefreshPolicy::Match;
        let Some(target) = self.dwell.update(now, output, token, playing, fps) else {
            return;
        };
        if self.worker.is_none() {
            let (tx, rx) = mpsc::channel();
            let (done, stopped) = mpsc::channel();
            let started = std::thread::Builder::new()
                .name("display-mode".into())
                .spawn(move || {
                    run::<Backend>(Default::default(), rx);
                    let _ = done.send(());
                });
            if started.is_err() {
                return;
            }
            self.worker = Some((tx, stopped));
        }
        if let Some((tx, _)) = &self.worker {
            self.current = None;
            let change = target.map(|target| {
                let valid = Arc::downgrade(self.current.insert(Arc::new(())));
                Change { target, valid }
            });
            let _ = tx.send(change);
        }
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        if let Some((tx, stopped)) = self.worker.take() {
            self.current = None;
            drop(tx);
            // Give restoration a chance at shutdown. Never indefinitely
            // wait on a display server or a synchronous window message.
            let _ = stopped.recv_timeout(Duration::from_millis(750));
        }
    }
}

fn run<B: Modes>(mut backend: B, rx: Receiver<Option<Change>>) {
    let mut saved: Option<(String, B::Saved)> = None;
    let mut relinquished = false;
    while let Ok(change) = rx.recv() {
        let Some(Change { target, valid }) = change else {
            if let Some((_, mode)) = saved.take() {
                backend.restore(mode);
            }
            relinquished = false;
            continue;
        };
        let current = || valid.strong_count() != 0;
        if !current() || relinquished {
            continue;
        }
        if let Some((output, mode)) = &saved
            && *output == target.output
            && compatible(target.fps, B::applied(mode))
        {
            continue;
        }
        if let Some((_, mode)) = saved.take()
            && !backend.restore(mode)
        {
            // The viewer changed the output. Stand down until fullscreen ends.
            relinquished = true;
            continue;
        }
        if current()
            && let Some(mode) = backend.apply(&target.output, target.fps, &current)
        {
            saved = Some((target.output, mode));
        }
    }
    if let Some((_, mode)) = saved {
        backend.restore(mode);
    }
}

#[cfg(test)]
mod tests;
