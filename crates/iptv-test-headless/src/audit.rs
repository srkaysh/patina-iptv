//! Optional observations for synthetic scenarios. Never log UI text, input
//! arguments, selectors, URLs or the contents of a batch.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::panic::Location;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::failure_context;
use crate::settle_exit::{self, Exit, Probe, exit_of};

#[cfg(feature = "boundary-audit")]
use iptv_import::work_ledger;
#[cfg(feature = "boundary-audit")]
use iptv_runtime::boundary_delay::pending_delays;
use nsh_core::NodeId;
use nsh_testing::Screen;

#[cfg(not(feature = "boundary-audit"))]
fn pending_delays() -> usize {
    0
}

/// Without `boundary-audit` the ledger is not linked (`iptv-import` is an
/// optional dependency of this crate): nothing is ever held.
#[cfg(not(feature = "boundary-audit"))]
mod work_ledger {
    pub(super) fn held_names() -> Vec<(String, usize)> {
        Vec::new()
    }

    pub(super) fn opted_out() -> Vec<(&'static str, usize)> {
        Vec::new()
    }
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
// the applied batch count around it, and with a probe mode asks the engine
// whether it is idle right after the step. A row records those readings and
// the exit they allow (`settle_exit::exit_of`); `exit` is `undetermined`
// where they do not decide. Rows carry the action name and the scenario only.
//
// Modes of `IPTV_TEST_SETTLE_AUDIT`:
//   `1`            readings only: no message is sent to the engine.
//   `probe`        also sends the engine a flush as the step returns. THIS
//                  CHANGES THE RUN: the flush makes the engine run what is
//                  queued for it (no clock move), and when the next step
//                  starts the test thread waits up to PROBE_GRACE (50 ms,
//                  real time, never scaled) for the answer. A probe not
//                  answered by then is `probe_unanswered`: the engine was
//                  still busy. Use it to collect data, not to prove a fix.
//   `probe-await`  as `probe`, but waits for the answer for as long as the
//                  engine lives, so a row never depends on timing. For the
//                  contract tests only: a test that parks the engine on the
//                  test thread would wait for ever.
//
// Only the end of each step is classified. `long_press` and `drag` settle
// more than once inside one step (press, hold, release), so an early quiet
// exit in the middle of a step is not seen.
// ---------------------------------------------------------------------------

/// How long a probe's answer is waited for when its row is written, in mode
/// `probe`: an engine that has not answered by then was still busy.
const PROBE_GRACE: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProbeMode {
    Off,
    Bounded,
    Await,
}

struct SettleAudit {
    probe: ProbeMode,
    pending: Option<PendingStep>,
    /// The exit of the last row written, for a later failure's message
    /// (`failure_context`).
    last: Option<(&'static str, Exit, &'static str)>,
}

struct PendingStep {
    action: &'static str,
    elapsed: Duration,
    clock: Duration,
    batches: u64,
    ended: Instant,
    answer: Option<mpsc::Receiver<(bool, Instant)>>,
    /// The probe's answer, when a failure read it before the row was written
    /// (`Audit::previous_step`): the row uses it.
    early: Option<(bool, Instant)>,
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
        let probe = match mode.as_str() {
            "" | "0" => return None,
            "probe" => ProbeMode::Bounded,
            "probe-await" => ProbeMode::Await,
            _ => ProbeMode::Off,
        };
        Some(Self {
            probe,
            pending: None,
            last: None,
        })
    }
}

/// The audit's only message to an engine. Nothing calls it unless a probe mode
/// is on; `settle_exit::probes_sent` counts the calls.
fn send_probe(inner: &nsh_testing::Headless) -> mpsc::Receiver<(bool, Instant)> {
    settle_exit::count_probe();
    let (tx, rx) = mpsc::channel();
    inner.engine().control().flush(move |idle| {
        let _ = tx.send((!idle, Instant::now()));
    });
    rx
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

    /// Takes the readings after a step. In a probe mode it also sends the
    /// engine a flush and does not wait for the answer here.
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
        let answer = (settle.probe != ProbeMode::Off).then(|| send_probe(inner));
        settle.pending = Some(PendingStep {
            action,
            elapsed: ended.duration_since(start.wall),
            clock: inner.clock().now().saturating_duration_since(start.clock),
            batches: inner.applied().saturating_sub(start.applied),
            ended,
            answer,
            early: None,
        });
    }

    /// Writes the row of the last step, once the next step (or the end of the
    /// scenario) comes.
    fn finish_settle(&mut self) {
        let Some(settle) = self.settle.as_mut() else {
            return;
        };
        let (mode, Some(step)) = (settle.probe, settle.pending.take()) else {
            return;
        };
        let answered = step.early.or_else(|| {
            step.answer.as_ref().and_then(|rx| match mode {
                ProbeMode::Await => rx.recv().ok(),
                _ => rx.recv_timeout(PROBE_GRACE).ok(),
            })
        });
        let probe = if step.answer.is_some() {
            Probe::sent(answered.map(|(busy, _)| busy))
        } else {
            Probe::None
        };
        let (exit, basis) = exit_of(step.elapsed, probe);
        settle.last = Some((step.action, exit, basis));
        let row = serde_json::json!({
            "section": "settle", "scenario": self.scenario, "action": step.action,
            "elapsed_us": u64::try_from(step.elapsed.as_micros()).unwrap_or(u64::MAX),
            "clock_us": u64::try_from(step.clock.as_micros()).unwrap_or(u64::MAX),
            "batches": step.batches,
            "probe_busy": answered.map(|(busy, _)| busy),
            "probe_unanswered": probe == Probe::Unanswered,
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

// ---------------------------------------------------------------------------
// Failure context (`failure_context`): what a failing step's error adds. It
// reads only what is here already and sends the engine nothing.
// ---------------------------------------------------------------------------

/// The names and counts of the off-engine work in flight now, or `None` when
/// the ledger is not compiled in (without `boundary-audit`).
pub(super) fn in_flight() -> Option<Vec<(String, usize)>> {
    cfg!(feature = "boundary-audit").then(work_ledger::held_names)
}

impl Audit {
    /// How the last action ended, as the settle audit recorded it.
    ///
    /// With `pending`, a step whose row is not written yet counts: its exit
    /// comes from its readings, and from its probe's answer only if that has
    /// already come (it is kept for the row). Not yet come, a step that its
    /// readings alone do not decide reads `probe_unread`. Without `pending`
    /// it is the last row written: an action that fails reads the step
    /// before it, not itself.
    pub(super) fn previous_step(&mut self, pending: bool) -> failure_context::Previous {
        use failure_context::Previous;
        let Some(settle) = self.settle.as_mut() else {
            return Previous::AuditOff;
        };
        if pending && let Some(step) = settle.pending.as_mut() {
            if step.early.is_none()
                && let Some(rx) = &step.answer
            {
                step.early = rx.try_recv().ok();
            }
            let probe = match (&step.answer, step.early) {
                (None, _) => Probe::None,
                (Some(_), Some((busy, _))) => Probe::sent(Some(busy)),
                (Some(_), None) => {
                    let (exit, basis) = exit_of(step.elapsed, Probe::None);
                    let basis = if exit == Exit::Undetermined {
                        failure_context::PROBE_UNREAD
                    } else {
                        basis
                    };
                    return Previous::Ended {
                        action: step.action,
                        exit,
                        basis,
                    };
                }
            };
            let (exit, basis) = exit_of(step.elapsed, probe);
            return Previous::Ended {
                action: step.action,
                exit,
                basis,
            };
        }
        match settle.last {
            Some((action, exit, basis)) => Previous::Ended {
                action,
                exit,
                basis,
            },
            None => Previous::NoStep,
        }
    }
}

/// The off-engine work ledger's report (`iptv_import::work_ledger`), kept
/// apart from [`Audit`]: it has its own switch and its own file, so it never
/// changes what the boundary audit writes. Report-only: nothing waits on the
/// tokens and nothing fails.
///
/// With `IPTV_TEST_WORK_LEDGER_DIR` set, every scenario action that has
/// tokens held writes one row naming them (operation and site, never data),
/// and the scenario's end writes a summary row.
pub(super) struct Tokens {
    file: File,
    scenario: String,
    actions: usize,
    with_tokens: usize,
}

impl Tokens {
    pub(super) fn open() -> std::io::Result<Option<Self>> {
        let Some(dir) = std::env::var_os("IPTV_TEST_WORK_LEDGER_DIR").filter(|p| !p.is_empty())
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
        Ok(Some(Self {
            file,
            scenario,
            actions: 0,
            with_tokens: 0,
        }))
    }

    /// An action is about to be sent: log the tokens held at this moment.
    /// `ordinal` counts the scenario's actions, so a row can be matched to
    /// the step that sent it.
    pub(super) fn action(&mut self, action: &'static str) {
        self.actions += 1;
        let held = work_ledger::held_names();
        if held.is_empty() {
            return;
        }
        self.with_tokens += 1;
        let row = serde_json::json!({
            "kind": "action", "scenario": self.scenario, "action": action,
            "ordinal": self.actions, "tokens": held,
        });
        self.write(&row);
    }

    fn write(&mut self, row: &serde_json::Value) {
        if let Err(err) = self.file.write_all(format!("{row}\n").as_bytes()) {
            eprintln!("failed to record the work ledger: {err}");
        }
    }
}

impl Drop for Tokens {
    fn drop(&mut self) {
        let row = serde_json::json!({
            "kind": "summary", "scenario": self.scenario, "actions": self.actions,
            "actions_with_tokens": self.with_tokens,
            "tokens_at_end": work_ledger::held_names(),
            "opted_out": work_ledger::opted_out(),
        });
        self.write(&row);
    }
}
