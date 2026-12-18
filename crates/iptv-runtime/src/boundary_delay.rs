//! Real-time cancellable boundary delays for deterministic race testing.
//!
//! Controlled by environment variables inherited by `isolated!` child processes:
//!
//! - `IPTV_TEST_BOUNDARY_DELAY_MS`: real-time delay in milliseconds. Unset or
//!   empty disables delays (unless `IPTV_TEST_BOUNDARY_DELAY_LOG` is also set
//!   with `IPTV_TEST_BOUNDARY_DELAY_MS=0`, which records zero-delay hits for
//!   baseline comparisons without sleeping).
//! - `IPTV_TEST_BOUNDARY_DELAY_SCENARIO`: optional scenario selector (exact
//!   match, trailing `::` prefix, or `*` wildcard; comma-separated).
//! - `IPTV_TEST_BOUNDARY_DELAY_OPERATION`: optional operation/seam selector
//!   (e.g. `source_preparation`, `cast`, `store_results`, `file_picks`,
//!   `import_publication`, `dns`; comma-separated, `*` wildcard).
//! - `IPTV_TEST_BOUNDARY_DELAY_PHASE`: optional phase selector (e.g.
//!   `reauthorize`, `cast_return`, `native.load`; comma-separated, `*` wildcard).
//! - `IPTV_TEST_BOUNDARY_DELAY_SURFACE`: optional numeric surface selector
//!   (e.g. `0`, `1`).
//! - `IPTV_TEST_BOUNDARY_DELAY_OCCURRENCE`: optional 1-based occurrence index,
//!   counted **after** matching scenario, operation, phase, and surface.
//! - `IPTV_TEST_BOUNDARY_DELAY`: optional compact comma-separated spec
//!   (`ms=250,operation=source_preparation,phase=reauthorize,surface=0,occurrence=1,scenario=...`);
//!   explicit `IPTV_TEST_BOUNDARY_DELAY_*` variables override fields in this spec.
//! - `IPTV_TEST_BOUNDARY_DELAY_LOG`: optional file or directory path where each
//!   armed delay writes a JSONL hit record (`scenario`, `operation`, `phase`,
//!   `surface`, `occurrence`, `delay_ms`, `armed_at_ms`, `outcome`).

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

/// Scenario name environment variable set by `isolated!` (for both `cargo test`
/// and `cargo-nextest`).
pub const SCENARIO_ENV: &str = "IPTV_TEST_SCENARIO";
/// Delay duration in milliseconds.
pub const DELAY_MS_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY_MS";
/// Compact structured spec (`key=value,...`).
pub const SPEC_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY";
/// Scenario selector.
pub const SCENARIO_SELECTOR_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY_SCENARIO";
/// Operation/seam selector.
pub const OPERATION_SELECTOR_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY_OPERATION";
/// Phase selector.
pub const PHASE_SELECTOR_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY_PHASE";
/// Surface selector.
pub const SURFACE_SELECTOR_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY_SURFACE";
/// 1-based occurrence selector (evaluated after scenario/operation/phase/surface).
pub const OCCURRENCE_SELECTOR_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY_OCCURRENCE";
/// JSONL log file or directory path.
pub const LOG_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY_LOG";

/// Configuration for the boundary delay switch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    /// Whether the switch is active (either `delay_ms > 0` or a zero-delay
    /// baseline with `log_path.is_some()`).
    pub enabled: bool,
    /// Real-time delay in milliseconds.
    pub delay_ms: u64,
    /// Optional deterministic jitter seed.
    pub seed: Option<u64>,
    /// Current scenario name (recorded in logs and matched against `scenario`).
    pub current_scenario: Option<String>,
    /// Optional scenario filter patterns.
    pub scenario: Vec<String>,
    /// Optional operation filter patterns.
    pub operation: Vec<String>,
    /// Optional phase filter patterns.
    pub phase: Vec<String>,
    /// Optional surface index filter.
    pub surface: Option<usize>,
    /// Optional 1-based occurrence filter (counted after matching all other selectors).
    pub occurrence: Option<usize>,
    /// Optional file or directory path for JSONL hit records.
    pub log_path: Option<PathBuf>,
}

impl Config {
    /// Parse configuration from the current process environment.
    pub fn from_env() -> Self {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Parse configuration from a custom key-value lookup (used by unit tests).
    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut cfg = Self {
            seed: lookup("IPTV_TEST_BOUNDARY_DELAY_SEED")
                .filter(|value| !value.trim().is_empty())
                .map(|value| {
                    value
                        .trim()
                        .parse()
                        .expect("IPTV_TEST_BOUNDARY_DELAY_SEED must be an unsigned integer")
                }),
            ..Self::default()
        };
        let mut delay_specified = false;

        if let Some(spec) = lookup(SPEC_ENV) {
            for part in spec.split(',') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let Some((key, value)) = part.split_once('=') else {
                    continue;
                };
                let key = key.trim();
                let value = value.trim();
                if value.is_empty() {
                    continue;
                }
                match key {
                    "ms" | "delay_ms" => {
                        if let Ok(ms) = value.parse::<u64>() {
                            cfg.delay_ms = ms;
                            delay_specified = true;
                        }
                    }
                    "scenario" => cfg.scenario = split_patterns(value),
                    "operation" | "seam" => cfg.operation = split_patterns(value),
                    "phase" => cfg.phase = split_patterns(value),
                    "surface" => cfg.surface = value.parse::<usize>().ok(),
                    "occurrence" => {
                        cfg.occurrence = value.parse::<usize>().ok().filter(|&n| n >= 1);
                    }
                    "log" => cfg.log_path = Some(PathBuf::from(value)),
                    _ => {}
                }
            }
        }

        if let Some(raw) = lookup(DELAY_MS_ENV) {
            let trimmed = raw.trim();
            if !trimmed.is_empty()
                && let Ok(ms) = trimmed.parse::<u64>()
            {
                cfg.delay_ms = ms;
                delay_specified = true;
            }
        }
        if let Some(raw) = lookup(SCENARIO_SELECTOR_ENV)
            && !raw.trim().is_empty()
        {
            cfg.scenario = split_patterns(&raw);
        }
        if let Some(raw) = lookup(OPERATION_SELECTOR_ENV)
            && !raw.trim().is_empty()
        {
            cfg.operation = split_patterns(&raw);
        }
        if let Some(raw) = lookup(PHASE_SELECTOR_ENV)
            && !raw.trim().is_empty()
        {
            cfg.phase = split_patterns(&raw);
        }
        if let Some(raw) = lookup(SURFACE_SELECTOR_ENV)
            && let Ok(surface) = raw.trim().parse::<usize>()
        {
            cfg.surface = Some(surface);
        }
        if let Some(raw) = lookup(OCCURRENCE_SELECTOR_ENV)
            && let Ok(occ) = raw.trim().parse::<usize>()
            && occ >= 1
        {
            cfg.occurrence = Some(occ);
        }
        if let Some(raw) = lookup(LOG_ENV)
            && !raw.trim().is_empty()
        {
            cfg.log_path = Some(PathBuf::from(raw.trim()));
        }

        cfg.current_scenario = lookup(SCENARIO_ENV)
            .or_else(|| lookup("IPTV_RS_TEST_CHILD"))
            .or_else(|| lookup("NEXTEST_TEST_NAME"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        // Active when a positive delay is requested, or when delay_ms=0 is
        // paired with a log path (zero-delay baseline hit recording).
        cfg.enabled = cfg.delay_ms > 0 || (delay_specified && cfg.log_path.is_some());
        cfg
    }
}

fn split_patterns(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn matches_pattern(pattern: &str, value: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if pattern.ends_with("::") {
        return value.starts_with(pattern);
    }
    if let Some((prefix, suffix)) = pattern.split_once('*') {
        return value.starts_with(prefix)
            && value.ends_with(suffix)
            && value.len() >= prefix.len() + suffix.len();
    }
    value == pattern
}

fn matches_any(patterns: &[String], value: &str) -> bool {
    patterns.is_empty() || patterns.iter().any(|p| matches_pattern(p, value))
}

type OccurrenceKey = (String, String, Option<usize>);

struct PendingHold {
    operation: String,
    phase: String,
    entered: std::sync::Arc<std::sync::atomic::AtomicBool>,
    release: tokio::sync::oneshot::Receiver<()>,
}

impl PendingHold {
    async fn wait(self) {
        // A job parked on a hold holds no token in the work ledger.
        let _hold = iptv_import::work_ledger::hold();
        self.entered.store(true, Ordering::SeqCst);
        let _ = self.release.await;
    }
}

/// Deterministic test gate pausing the next matching boundary hook until
/// [`BoundaryHold::release`] (or drop), without relying on wall-clock timers.
pub struct BoundaryHold {
    entered: std::sync::Arc<std::sync::atomic::AtomicBool>,
    release: Option<tokio::sync::oneshot::Sender<()>>,
}

impl BoundaryHold {
    /// Returns whether the held boundary hook has been reached.
    pub fn is_entered(&self) -> bool {
        self.entered.load(Ordering::SeqCst)
    }

    /// Release the held boundary hook so execution continues.
    pub fn release(mut self) {
        if let Some(tx) = self.release.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for BoundaryHold {
    fn drop(&mut self) {
        if let Some(tx) = self.release.take() {
            let _ = tx.send(());
        }
    }
}

/// Stateful controller for matching, counting occurrences, delaying, and
/// recording JSONL hit records.
pub struct Controller {
    config: Config,
    pending: AtomicUsize,
    matched_count: AtomicUsize,
    per_key_counts: Mutex<HashMap<OccurrenceKey, usize>>,
    log_lock: Mutex<()>,
    source_prep_phases: Mutex<SourcePrepPhases>,
    holds: Mutex<Vec<PendingHold>>,
    #[cfg(feature = "native")]
    timer: crate::native::execution::RealTimeTimer,
}

impl Controller {
    /// Create a controller from explicit configuration.
    pub fn new(config: Config) -> Self {
        Self {
            config,
            pending: AtomicUsize::new(0),
            matched_count: AtomicUsize::new(0),
            per_key_counts: Mutex::new(HashMap::new()),
            log_lock: Mutex::new(()),
            source_prep_phases: Mutex::new(SourcePrepPhases::default()),
            holds: Mutex::new(Vec::new()),
            #[cfg(feature = "native")]
            timer: crate::native::execution::RealTimeTimer::new(),
        }
    }

    /// Create a controller from the current process environment.
    pub fn from_env() -> Self {
        Self::new(Config::from_env())
    }

    /// Returns whether the controller is active.
    pub fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    /// Arm a delay if `(operation, phase, surface)` matches the configured
    /// selectors and occurrence.
    fn arm(&self, operation: &str, phase: &str, surface: Option<usize>) -> Option<Armed<'_>> {
        if !self.config.enabled {
            return None;
        }
        if !self.config.scenario.is_empty() {
            let scenario = self.config.current_scenario.as_deref().unwrap_or("");
            if !matches_any(&self.config.scenario, scenario) {
                return None;
            }
        }
        if !matches_any(&self.config.operation, operation) {
            return None;
        }
        if !matches_any(&self.config.phase, phase) {
            return None;
        }
        if let Some(expected_surface) = self.config.surface
            && surface != Some(expected_surface)
        {
            return None;
        }

        // Select operation + phase (+ scenario + surface) BEFORE counting occurrences.
        let occurrence = if let Some(target_occurrence) = self.config.occurrence {
            let count = self.matched_count.fetch_add(1, Ordering::AcqRel) + 1;
            if count != target_occurrence {
                return None;
            }
            count
        } else {
            let mut counts = self
                .per_key_counts
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let entry = counts
                .entry((operation.to_owned(), phase.to_owned(), surface))
                .or_insert(0);
            *entry += 1;
            *entry
        };

        let armed_at_ms = crate::time::since_epoch().as_millis() as u64;

        let delay_ms = self.config.delay_ms;
        #[cfg(feature = "native")]
        let delay_ms = crate::native::jitter::delay_ms(
            delay_ms,
            self.config.seed,
            self.config.current_scenario.as_deref(),
            operation,
            phase,
            surface,
            occurrence,
        );
        self.pending.fetch_add(1, Ordering::Relaxed);
        Some(Armed {
            controller: self,
            delay_ms,
            record: Some(Record {
                scenario: self.config.current_scenario.clone(),
                operation: operation.to_owned(),
                phase: phase.to_owned(),
                surface,
                occurrence,
                delay_ms,
                armed_at_ms,
            }),
        })
    }

    /// Register a deterministic hold for the next `(operation, phase)` hook.
    pub fn hold_next(&self, operation: &str, phase: &str) -> BoundaryHold {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let entered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.holds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(PendingHold {
                operation: operation.to_owned(),
                phase: phase.to_owned(),
                entered: entered.clone(),
                release: rx,
            });
        BoundaryHold {
            entered,
            release: Some(tx),
        }
    }

    fn take_hold(&self, operation: &str, phase: &str) -> Option<PendingHold> {
        let mut holds = self.holds.lock().unwrap_or_else(PoisonError::into_inner);
        let pos = holds
            .iter()
            .position(|h| h.operation == operation && h.phase == phase)?;
        Some(holds.remove(pos))
    }

    /// Await an async, cancellable real-time delay if this call matches.
    pub async fn wait(&self, operation: &str, phase: &str, surface: Option<usize>) {
        let hold = self.take_hold(operation, phase);
        let armed = self.arm(operation, phase, surface);
        if let Some(hold) = hold {
            hold.wait().await;
        }
        let Some(armed) = armed else {
            return;
        };
        if armed.delay_ms > 0 {
            self.sleep_real_time(Duration::from_millis(armed.delay_ms))
                .await;
        }
        armed.complete();
    }

    /// Await an async real-time delay that also cancels cleanly when `cancel`
    /// resolves, recording `"cancelled"` without blocking.
    pub async fn wait_cancellable<F>(
        &self,
        operation: &str,
        phase: &str,
        surface: Option<usize>,
        cancel: F,
    ) where
        F: Future<Output = ()>,
    {
        let hold = self.take_hold(operation, phase);
        let armed = self.arm(operation, phase, surface);
        tokio::pin!(cancel);
        if let Some(hold) = hold {
            let _hold = iptv_import::work_ledger::hold();
            hold.entered.store(true, Ordering::SeqCst);
            let mut release = hold.release;
            let cancelled = std::future::poll_fn(|cx| {
                if cancel.as_mut().poll(cx).is_ready() {
                    return std::task::Poll::Ready(true);
                }
                if std::pin::Pin::new(&mut release).poll(cx).is_ready() {
                    return std::task::Poll::Ready(false);
                }
                std::task::Poll::Pending
            })
            .await;
            if cancelled {
                return;
            }
        }
        let Some(armed) = armed else {
            return;
        };
        if armed.delay_ms == 0 {
            armed.complete();
            return;
        }
        let sleep = self.sleep_real_time(Duration::from_millis(armed.delay_ms));
        tokio::pin!(sleep);
        let completed = std::future::poll_fn(|cx| {
            if cancel.as_mut().poll(cx).is_ready() {
                return std::task::Poll::Ready(false);
            }
            if sleep.as_mut().poll(cx).is_ready() {
                return std::task::Poll::Ready(true);
            }
            std::task::Poll::Pending
        })
        .await;
        if completed {
            armed.complete();
        }
        // If `!completed`, `armed` drops here and records `"cancelled"`.
    }

    fn write_record(&self, record: Record, outcome: &'static str) {
        let Some(base_path) = self.config.log_path.as_deref() else {
            return;
        };
        let path = resolve_log_path(base_path, record.scenario.as_deref());
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut obj = serde_json::Map::new();
        if let Some(seed) = self.config.seed {
            obj.insert("seed".into(), serde_json::Value::from(seed));
        }
        if let Some(scenario) = record.scenario {
            obj.insert("scenario".into(), serde_json::Value::String(scenario));
        }
        obj.insert(
            "operation".into(),
            serde_json::Value::String(record.operation),
        );
        obj.insert("phase".into(), serde_json::Value::String(record.phase));
        if let Some(surface) = record.surface {
            obj.insert("surface".into(), serde_json::Value::from(surface));
        }
        obj.insert(
            "occurrence".into(),
            serde_json::Value::from(record.occurrence),
        );
        obj.insert("delay_ms".into(), serde_json::Value::from(record.delay_ms));
        obj.insert(
            "armed_at_ms".into(),
            serde_json::Value::from(record.armed_at_ms),
        );
        obj.insert("outcome".into(), serde_json::Value::String(outcome.into()));

        let line = format!("{}\n", serde_json::Value::Object(obj));
        let _guard = self.log_lock.lock().unwrap_or_else(PoisonError::into_inner);
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
            let _ = file.write_all(line.as_bytes());
        }
    }

    #[cfg(feature = "native")]
    async fn sleep_real_time(&self, duration: Duration) {
        self.timer.sleep(duration).await;
    }

    #[cfg(not(feature = "native"))]
    async fn sleep_real_time(&self, _duration: Duration) {}
}

fn resolve_log_path(base: &Path, scenario: Option<&str>) -> PathBuf {
    let raw = base.to_string_lossy();
    let is_dir_hint =
        base.is_dir() || raw.ends_with('/') || raw.ends_with(std::path::MAIN_SEPARATOR);
    if is_dir_hint {
        let stem = scenario
            .map(|s| s.replace("::", "-").replace(['/', '\\', ' '], "_"))
            .unwrap_or_else(|| format!("pid-{}", std::process::id()));
        base.join(format!("{stem}.jsonl"))
    } else {
        base.to_path_buf()
    }
}

struct Record {
    scenario: Option<String>,
    operation: String,
    phase: String,
    surface: Option<usize>,
    occurrence: usize,
    delay_ms: u64,
    armed_at_ms: u64,
}

struct Armed<'a> {
    controller: &'a Controller,
    delay_ms: u64,
    record: Option<Record>,
}

impl Armed<'_> {
    fn complete(mut self) {
        if let Some(record) = self.record.take() {
            self.controller.write_record(record, "completed");
        }
    }
}

impl Drop for Armed<'_> {
    fn drop(&mut self) {
        self.controller.pending.fetch_sub(1, Ordering::Relaxed);
        if let Some(record) = self.record.take() {
            self.controller.write_record(record, "cancelled");
        }
    }
}

static GLOBAL: OnceLock<Controller> = OnceLock::new();

/// Number of currently armed runtime delays in this process, for diagnostics only.
pub fn pending_delays() -> usize {
    GLOBAL
        .get()
        .map_or(0, |controller| controller.pending.load(Ordering::Relaxed))
}

fn global() -> &'static Controller {
    GLOBAL.get_or_init(Controller::from_env)
}

/// Pause the next `(operation, phase)` boundary hook deterministically until
/// [`BoundaryHold::release`] (or drop).
pub fn hold_next(operation: &str, phase: &str) -> BoundaryHold {
    global().hold_next(operation, phase)
}

/// Wait for an explicit hold without registering an environment-controlled delay.
pub async fn wait_for_hold(operation: &str, phase: &str) {
    if let Some(hold) = global().take_hold(operation, phase) {
        hold.wait().await;
    }
}

/// Await an async, cancellable real-time boundary delay using the process-wide
/// environment configuration.
pub async fn wait(operation: &str, phase: &str, surface: Option<usize>) {
    global().wait(operation, phase, surface).await;
}

/// Await an async real-time boundary delay using the process-wide environment
/// configuration, cancelling cleanly when `cancel` resolves.
pub async fn wait_cancellable<F>(operation: &str, phase: &str, surface: Option<usize>, cancel: F)
where
    F: Future<Output = ()>,
{
    global()
        .wait_cancellable(operation, phase, surface, cancel)
        .await;
}

// ---------------------------------------------------------------------------
// Source-preparation phase tagging (distinguishes initial tune, local return
// after casting, iPad reauthorization, and multiview tiles on the same surface).
// ---------------------------------------------------------------------------

#[derive(Default)]
struct SourcePrepPhases {
    pending_hint: HashMap<usize, &'static str>,
    session_phase: HashMap<(usize, u64), &'static str>,
    staged: HashMap<usize, &'static str>,
}

fn source_prep_phases() -> &'static Mutex<SourcePrepPhases> {
    &global().source_prep_phases
}

/// RAII guard that tags the next `open(surface, session)` call on `surface`
/// with `phase` and cleans up if the call returns early without opening.
pub struct SourcePrepHint {
    surface: usize,
}

impl Drop for SourcePrepHint {
    fn drop(&mut self) {
        source_prep_phases()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pending_hint
            .remove(&self.surface);
    }
}

/// Tag the next playback `open` on `surface` with a specific source-preparation
/// phase (e.g. `"cast_return"` or `"reauthorize"`).
pub fn source_preparation_hint(surface: usize, phase: &'static str) -> SourcePrepHint {
    source_prep_phases()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .pending_hint
        .insert(surface, phase);
    SourcePrepHint { surface }
}

/// Bind any pending source-preparation phase hint for `surface` to `(surface, session)`.
pub fn bind_source_preparation_session(surface: usize, session: u64) {
    let mut state = source_prep_phases()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(phase) = state.pending_hint.remove(&surface) {
        state.session_phase.insert((surface, session), phase);
    } else {
        state.session_phase.remove(&(surface, session));
    }
}

/// Stage the resolved source-preparation phase for the imminent
/// `prepare_live_source` / `prepare_independent_source` call on `surface`.
pub fn stage_source_preparation_phase(surface: usize, session: u64, default_phase: &'static str) {
    let mut state = source_prep_phases()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let phase = state
        .session_phase
        .remove(&(surface, session))
        .unwrap_or(default_phase);
    state.staged.insert(surface, phase);
}

/// Consume the staged source-preparation phase for `surface`, falling back to
/// `default_phase` when called outside the UI shell.
pub(crate) fn take_staged_source_preparation_phase(
    surface: usize,
    default_phase: &'static str,
) -> &'static str {
    source_prep_phases()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .staged
        .remove(&surface)
        .unwrap_or(default_phase)
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;

    fn map_lookup<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    fn read_jsonl(path: &Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn disabled_when_unset_and_enabled_for_zero_delay_with_log() {
        let disabled = Config::from_lookup(map_lookup(&[]));
        assert!(!disabled.enabled);
        let blank = Config::from_lookup(map_lookup(&[("IPTV_TEST_BOUNDARY_DELAY_SEED", "  ")]));
        assert_eq!(blank.seed, None);

        let zero_no_log = Config::from_lookup(map_lookup(&[(DELAY_MS_ENV, "0")]));
        assert!(!zero_no_log.enabled);

        let zero_with_log = Config::from_lookup(map_lookup(&[
            (DELAY_MS_ENV, "0"),
            (LOG_ENV, "/tmp/hits.jsonl"),
        ]));
        assert!(zero_with_log.enabled);
        assert_eq!(zero_with_log.delay_ms, 0);
    }

    #[test]
    fn selects_operation_and_phase_before_counting_occurrences() {
        let dir = tempfile::tempdir().unwrap();
        let log_file = dir.path().join("hits.jsonl");
        let cfg = Config::from_lookup(map_lookup(&[
            (DELAY_MS_ENV, "10"),
            (OPERATION_SELECTOR_ENV, "cast"),
            (PHASE_SELECTOR_ENV, "native.load"),
            (OCCURRENCE_SELECTOR_ENV, "1"),
            (SCENARIO_ENV, "casting::airplay_handoff"),
            (LOG_ENV, log_file.to_str().unwrap()),
        ]));
        let controller = Controller::new(cfg);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            // Unrelated operation/phase calls must not consume occurrence 1.
            controller.wait("source_preparation", "live", Some(0)).await;
            controller.wait("cast", "network.load", None).await;
            controller.wait("cast", "native.prepare", None).await;
            // First native.load matches occurrence 1.
            controller.wait("cast", "native.load", None).await;
            // Second native.load is occurrence 2 -> not armed.
            controller.wait("cast", "native.load", None).await;
        });

        let records = read_jsonl(&log_file);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["scenario"], "casting::airplay_handoff");
        assert_eq!(records[0]["operation"], "cast");
        assert_eq!(records[0]["phase"], "native.load");
        assert_eq!(records[0]["occurrence"], 1);
        assert_eq!(records[0]["delay_ms"], 10);
        assert_eq!(records[0]["outcome"], "completed");
    }

    #[test]
    fn cancellation_records_cancelled_immediately_without_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let log_file = dir.path().join("cancel.jsonl");
        let cfg = Config::from_lookup(map_lookup(&[
            (
                SPEC_ENV,
                "ms=5000,operation=source_preparation,phase=reauthorize,surface=0,occurrence=1",
            ),
            (SCENARIO_ENV, "ipad_windows::reauthorize"),
            (LOG_ENV, log_file.to_str().unwrap()),
        ]));
        let controller = Controller::new(cfg);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let started = std::time::Instant::now();
        rt.block_on(async {
            let notify = tokio::sync::Notify::new();
            let delay = controller.wait_cancellable(
                "source_preparation",
                "reauthorize",
                Some(0),
                notify.notified(),
            );
            tokio::pin!(delay);
            // Poll once so the delay arms, then cancel immediately.
            let cancel_soon = async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                notify.notify_one();
            };
            tokio::join!(delay, cancel_soon);
        });
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "cancellation must not wait for the full 5s delay"
        );

        let records = read_jsonl(&log_file);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["operation"], "source_preparation");
        assert_eq!(records[0]["phase"], "reauthorize");
        assert_eq!(records[0]["surface"], 0);
        assert_eq!(records[0]["occurrence"], 1);
        assert_eq!(records[0]["delay_ms"], 5000);
        assert_eq!(records[0]["outcome"], "cancelled");
    }

    #[test]
    fn pending_count_tracks_completion_and_cancellation() {
        let controller = Controller::new(Config::from_lookup(map_lookup(&[
            (DELAY_MS_ENV, "100"),
            ("IPTV_TEST_BOUNDARY_DELAY_SEED", "42"),
        ])));
        let first = controller.arm("cast", "load", None).unwrap();
        let second = controller.arm("store_results", "read", None).unwrap();
        assert_eq!(controller.pending.load(Ordering::Relaxed), 2);
        first.complete();
        assert_eq!(controller.pending.load(Ordering::Relaxed), 1);
        drop(second);
        assert_eq!(controller.pending.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn dropping_wait_future_records_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let log_file = dir.path().join("drop.jsonl");
        let cfg = Config::from_lookup(map_lookup(&[
            (DELAY_MS_ENV, "5000"),
            (OPERATION_SELECTOR_ENV, "cast"),
            (PHASE_SELECTOR_ENV, "network.allow"),
            (LOG_ENV, log_file.to_str().unwrap()),
        ]));
        let controller = Controller::new(cfg);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let started = std::time::Instant::now();
        rt.block_on(async {
            let _ = tokio::time::timeout(
                Duration::from_millis(20),
                controller.wait("cast", "network.allow", None),
            )
            .await;
        });
        assert!(started.elapsed() < Duration::from_secs(1));

        let records = read_jsonl(&log_file);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["phase"], "network.allow");
        assert_eq!(records[0]["outcome"], "cancelled");
    }

    #[test]
    fn directory_log_writes_per_scenario_jsonl_file() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::from_lookup(map_lookup(&[
            (DELAY_MS_ENV, "0"),
            (OPERATION_SELECTOR_ENV, "source_preparation"),
            (SCENARIO_ENV, "multiview_menu::second_tile"),
            (LOG_ENV, dir.path().to_str().unwrap()),
        ]));
        let controller = Controller::new(cfg);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            controller
                .wait("source_preparation", "multiview_tile", Some(1))
                .await;
        });

        let expected = dir.path().join("multiview_menu-second_tile.jsonl");
        let records = read_jsonl(&expected);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["surface"], 1);
        assert_eq!(records[0]["phase"], "multiview_tile");
        assert_eq!(records[0]["delay_ms"], 0);
        assert_eq!(records[0]["outcome"], "completed");
    }
}
