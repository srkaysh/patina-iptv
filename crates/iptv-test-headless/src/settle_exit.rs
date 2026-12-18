//! The pure part of the settle-exit audit: what a step's readings say about
//! how NSH's `settle()` ended it. Public (and hidden) so the contract tests
//! can test every branch; nothing here touches an engine.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// NSH's `QUIET` (`nsh-testing/src/headless/mod.rs`): a step that ended by the
/// quiet fallback waited at least this long in real time. Private upstream;
/// `headless_contract` reads NSH's source and fails if it differs.
pub const QUIET: Duration = Duration::from_millis(100);
/// NSH's `SETTLE`: the limit of one `settle()`. Guarded like [`QUIET`].
pub const LIMIT: Duration = Duration::from_secs(2);

/// Why a step is judged to have ended, from the readings in a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Idle,
    Quiet,
    Limit,
    Undetermined,
}

impl Exit {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Quiet => "quiet",
            Self::Limit => "limit",
            Self::Undetermined => "undetermined",
        }
    }
}

/// What the probe (a flush sent as the step returned) told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    /// No probe was sent (`IPTV_TEST_SETTLE_AUDIT=1`).
    None,
    /// Sent, and no answer came: the engine was still busy when the row was
    /// written (or had stopped).
    Unanswered,
    /// Answered: the engine was not idle.
    Busy,
    /// Answered: the engine was idle.
    Idle,
}

impl Probe {
    /// From the engine's answer (`Some(true)` is "not idle") to a probe that
    /// was sent.
    pub fn sent(busy: Option<bool>) -> Self {
        match busy {
            None => Self::Unanswered,
            Some(true) => Self::Busy,
            Some(false) => Self::Idle,
        }
    }
}

/// Actions that spend real time outside their last `settle()`: the system
/// clock's gesture frames (`drag` and `scroll` move one display frame per 10
/// points, `long_press` holds). The whole step's time says nothing about how
/// the final settle ended. A test guards the list against the wrapper's actions.
pub const GESTURES: [&str; 5] = [
    "drag",
    "drag_and_hold",
    "scroll",
    "long_press",
    "long_press_at",
];

/// What the readings say about a step's exit, and what they rest on.
///
/// The whole step's time is the only reading that spans the step, and it
/// includes more than the final settle. For a gesture it cannot say how the
/// final settle ended, so the step is `undetermined` at or past the limit,
/// whatever the probe answered.
pub fn exit_of(action: &str, elapsed: Duration, probe: Probe) -> (Exit, &'static str) {
    if elapsed >= LIMIT {
        if GESTURES.contains(&action) {
            // The gesture's own frames can take this long before the final
            // settle starts: the step's time cannot say how that one ended.
            (Exit::Undetermined, "gesture_time")
        } else {
            // One settle waits this long only at its limit, and this action
            // spends no time outside it. A step that settles more than once
            // (a dialog answered) can add up to it without any limit; none
            // was seen.
            (Exit::Limit, "over_limit")
        }
    } else if elapsed < QUIET {
        // The quiet fallback waits QUIET in real time, so this was not it.
        (Exit::Idle, "under_quiet")
    } else {
        match probe {
            Probe::Busy => (Exit::Quiet, "probe_busy"),
            Probe::Unanswered => (Exit::Quiet, "probe_unanswered"),
            Probe::Idle => (Exit::Idle, "probe_idle"),
            Probe::None => (Exit::Undetermined, "unprobed"),
        }
    }
}

static PROBES_SENT: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn count_probe() {
    PROBES_SENT.fetch_add(1, Ordering::SeqCst);
}

/// How many probes this process sent to an engine: the audit's only message
/// to it, so a run with the audit off or in `=1` mode must read zero.
pub fn probes_sent() -> usize {
    PROBES_SENT.load(Ordering::SeqCst)
}
