//! Optional observations for synthetic scenarios. Never log UI text, input
//! arguments, selectors, URLs or the contents of a batch.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::panic::Location;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[cfg(feature = "boundary-audit")]
use iptv_runtime::boundary_delay::pending_delays;
use nsh_core::NodeId;
use nsh_testing::Screen;

#[cfg(not(feature = "boundary-audit"))]
fn pending_delays() -> usize {
    0
}

pub(super) struct Audit {
    file: File,
    scenario: String,
    before: Option<Snapshot>,
    settle: Option<SettleAudit>,
}

struct Snapshot {
    action: &'static str,
    visible: Vec<(NodeId, Arc<str>)>,
}

impl Audit {
    pub(super) fn open(controlled: bool) -> std::io::Result<Option<Self>> {
        // The Linux isolated-test parent supplies a fresh counter per scenario.
        // This also sees starts hidden behind shared fixture helpers.
        if !controlled && let Some(path) = std::env::var_os("IPTV_RS_TEST_UNCONTROLLED_STARTS") {
            OpenOptions::new()
                .append(true)
                .open(path)?
                .write_all(b"1")?;
        }
        let Some(dir) = std::env::var_os("IPTV_TEST_STABILITY_DIR").filter(|p| !p.is_empty())
        else {
            return Ok(None);
        };
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir)?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(format!("{}.jsonl", std::process::id())))?;
        let scenario = std::env::var("IPTV_TEST_SCENARIO").unwrap_or_else(|_| {
            std::thread::current()
                .name()
                .unwrap_or("unknown")
                .to_owned()
        });
        let mut audit = Self {
            file,
            scenario,
            before: None,
            settle: SettleAudit::from_env(),
        };
        if controlled {
            audit.emit("controlled_start", 0, None, pending_delays())?;
        } else {
            audit.emit("uncontrolled_start", 3, None, pending_delays())?;
        }
        Ok(Some(audit))
    }

    fn emit(
        &mut self,
        action: &str,
        category: u8,
        site: Option<&Location<'_>>,
        pending: usize,
    ) -> std::io::Result<()> {
        let row = serde_json::json!({
            "scenario": self.scenario, "action": action, "category": category,
            "site": site.map(|loc| format!("{}:{}", loc.file(), loc.line())),
            "pending_delays": pending,
            "seed": std::env::var("IPTV_TEST_BOUNDARY_DELAY_SEED").ok(),
            "maximum_ms": std::env::var("IPTV_TEST_BOUNDARY_DELAY_MS").ok(),
            "operation": std::env::var("IPTV_TEST_BOUNDARY_DELAY_OPERATION").ok(),
        });
        self.file.write_all(format!("{row}\n").as_bytes())
    }

    pub(super) fn snapshot(&mut self, screen: &Screen, action: &'static str) {
        let visible = screen
            .layout_nodes()
            .into_iter()
            .filter(|node| !node.hidden)
            .filter_map(|node| Some((node.id, node.test_id?)))
            .collect();
        self.before = Some(Snapshot { action, visible });
    }

    pub(super) fn clear(&mut self) {
        self.before = None;
    }

    #[track_caller]
    pub(super) fn wait(&mut self, screen: &Screen, selector: &str) {
        let Some(before) = self.before.take() else {
            return;
        };
        if let Some(id) = selector.strip_prefix("id:")
            && let Ok(node) = screen.id(selector)
            && before
                .visible
                .iter()
                .any(|(old, name)| *old == node && &**name == id)
        {
            self.emit(before.action, 4, Some(Location::caller()), pending_delays())
                .expect("record pre-existing wait target");
        }
    }

    #[track_caller]
    pub(super) fn check_pending(&mut self, action: &str, category: u8) {
        self.clear();
        let pending = pending_delays();
        if pending != 0 {
            self.emit(action, category, Some(Location::caller()), pending)
                .expect("record pending boundary delays");
        }
    }
}

impl Drop for Audit {
    fn drop(&mut self) {
        self.finish_settle();
        let pending = pending_delays();
        if pending != 0
            && let Err(err) = self.emit("teardown", 2, None, pending)
        {
            eprintln!("failed to record teardown audit: {err}");
        }
    }
}

// ---------------------------------------------------------------------------
// Settle exits (opt in with `IPTV_TEST_SETTLE_AUDIT`, report only).
//
// NSH ends a step by `settle()`, which returns true when the engine said it
// was idle and also when it was not idle but no batch came for QUIET, and
// false at the SETTLE limit; `done()` drops that bool and nothing else says
// which way it ended. So the wrapper times each step, reads the app clock and
// the applied batch count around it, and (with `=probe`) asks the engine
// whether it is idle right after the step. A row records those readings and
// the exit they allow; `exit` is `undetermined` where they do not decide.
// Rows carry the action name and the scenario only.
// ---------------------------------------------------------------------------

/// NSH's `QUIET` (`nsh-testing/src/headless/mod.rs`): a step that ended by the
/// quiet fallback waited at least this long in real time. Private upstream, so
/// `settle_exit_*` in `headless_contract.rs` pins both numbers to NSH.
const SETTLE_QUIET: Duration = Duration::from_millis(100);
/// How long a probe's answer is waited for when its row is written (probe mode
/// only): an engine that has not answered by then was still busy.
const PROBE_GRACE: Duration = Duration::from_millis(50);
/// NSH's `SETTLE`: the limit of one `settle()`.
const SETTLE_LIMIT: Duration = Duration::from_secs(2);

/// Why a step is judged to have ended, from the readings in a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Exit {
    Idle,
    Quiet,
    Limit,
    Undetermined,
}

impl Exit {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Quiet => "quiet",
            Self::Limit => "limit",
            Self::Undetermined => "undetermined",
        }
    }
}

/// What the readings say about a step's exit, and what they rest on.
/// `busy_after` is the engine's answer to a flush sent as the step returned:
/// `Some(true)` for not idle, `None` when no probe ran or it was not answered.
pub(super) fn exit_of(elapsed: Duration, busy_after: Option<bool>) -> (Exit, &'static str) {
    if elapsed >= SETTLE_LIMIT {
        // One settle waits this long only at its limit; several settles in
        // one step (a dialog answered) can add up to it, which is rare.
        (Exit::Limit, "over_limit")
    } else if elapsed < SETTLE_QUIET {
        // The quiet fallback waits QUIET in real time, so this was not it.
        (Exit::Idle, "under_quiet")
    } else {
        match busy_after {
            Some(true) => (Exit::Quiet, "probe_busy"),
            Some(false) => (Exit::Idle, "probe_idle"),
            None => (Exit::Undetermined, "unprobed"),
        }
    }
}

struct SettleAudit {
    probe: bool,
    pending: Option<PendingStep>,
}

struct PendingStep {
    action: &'static str,
    elapsed: Duration,
    clock: Duration,
    batches: u64,
    ended: Instant,
    answer: Option<mpsc::Receiver<(bool, Instant)>>,
}

/// Readings taken before a step.
pub(super) struct StepStart {
    wall: Instant,
    clock: nsh_core::time::Instant,
    applied: u64,
}

impl SettleAudit {
    fn from_env() -> Option<Self> {
        let mode = std::env::var("IPTV_TEST_SETTLE_AUDIT").ok()?;
        match mode.as_str() {
            "" | "0" => None,
            "probe" => Some(Self {
                probe: true,
                pending: None,
            }),
            _ => Some(Self {
                probe: false,
                pending: None,
            }),
        }
    }
}

impl Audit {
    /// Takes the readings before a step, when the settle audit is on.
    pub(super) fn step_start(&mut self, inner: &nsh_testing::Headless) -> Option<StepStart> {
        self.settle.as_ref()?;
        self.finish_settle();
        Some(StepStart {
            wall: Instant::now(),
            clock: inner.clock().now(),
            applied: inner.applied(),
        })
    }

    /// Takes the readings after a step. With the probe on it also sends the
    /// engine a flush and does not wait for the answer: the test thread loses
    /// no time, and the answer is read when the next step starts.
    pub(super) fn step_end(
        &mut self,
        inner: &nsh_testing::Headless,
        action: &'static str,
        start: StepStart,
    ) {
        let ended = Instant::now();
        let Some(settle) = self.settle.as_mut() else {
            return;
        };
        let answer = settle.probe.then(|| {
            let (tx, rx) = mpsc::channel();
            inner.engine().control().flush(move |idle| {
                let _ = tx.send((!idle, Instant::now()));
            });
            rx
        });
        settle.pending = Some(PendingStep {
            action,
            elapsed: ended.duration_since(start.wall),
            clock: inner.clock().now().saturating_duration_since(start.clock),
            batches: inner.applied().saturating_sub(start.applied),
            ended,
            answer,
        });
    }

    /// Writes the row of the last step, once its probe has answered or the
    /// next step (or the end of the scenario) comes.
    fn finish_settle(&mut self) {
        let Some(step) = self.settle.as_mut().and_then(|s| s.pending.take()) else {
            return;
        };
        let answered = step
            .answer
            .as_ref()
            .and_then(|rx| rx.recv_timeout(PROBE_GRACE).ok());
        let busy_after = answered.map(|(busy, _)| busy);
        let (exit, basis) = exit_of(step.elapsed, busy_after);
        let row = serde_json::json!({
            "section": "settle", "scenario": self.scenario, "action": step.action,
            "elapsed_us": u64::try_from(step.elapsed.as_micros()).unwrap_or(u64::MAX),
            "clock_us": u64::try_from(step.clock.as_micros()).unwrap_or(u64::MAX),
            "batches": step.batches,
            "probe_busy": busy_after,
            "probe_us": answered.map(|(_, at)| {
                u64::try_from(at.saturating_duration_since(step.ended).as_micros()).unwrap_or(u64::MAX)
            }),
            "exit": exit.as_str(), "basis": basis,
        });
        if let Err(err) = self.file.write_all(format!("{row}\n").as_bytes()) {
            eprintln!("failed to record settle audit: {err}");
        }
    }
}
