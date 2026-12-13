//! Real-time cancellable boundary delay for the hermetic `.test` DNS resolver
//! (`operation = "dns"`).
//!
//! Mirrors `iptv_runtime::boundary_delay`'s environment variables and JSONL hit
//! record schema so `iptv-net` can run standalone unit tests and participate in
//! app-level sweeps without depending on `iptv-runtime`.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SCENARIO_ENV: &str = "IPTV_TEST_SCENARIO";
const DELAY_MS_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY_MS";
const SPEC_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY";
const SCENARIO_SELECTOR_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY_SCENARIO";
const OPERATION_SELECTOR_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY_OPERATION";
const PHASE_SELECTOR_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY_PHASE";
const SURFACE_SELECTOR_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY_SURFACE";
const OCCURRENCE_SELECTOR_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY_OCCURRENCE";
const LOG_ENV: &str = "IPTV_TEST_BOUNDARY_DELAY_LOG";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) enabled: bool,
    pub(crate) delay_ms: u64,
    /// Optional deterministic jitter seed.
    pub(crate) seed: Option<u64>,
    pub(crate) current_scenario: Option<String>,
    pub(crate) scenario: Vec<String>,
    pub(crate) operation: Vec<String>,
    pub(crate) phase: Vec<String>,
    pub(crate) surface: Option<usize>,
    pub(crate) occurrence: Option<usize>,
    pub(crate) log_path: Option<PathBuf>,
}

impl Config {
    pub(crate) fn from_env() -> Self {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub(crate) fn from_lookup<F>(lookup: F) -> Self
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

pub(crate) struct Controller {
    config: Config,
    matched_count: AtomicUsize,
    per_phase_counts: Mutex<HashMap<String, usize>>,
    log_lock: Mutex<()>,
}

impl Controller {
    pub(crate) fn new(config: Config) -> Self {
        Self {
            config,
            matched_count: AtomicUsize::new(0),
            per_phase_counts: Mutex::new(HashMap::new()),
            log_lock: Mutex::new(()),
        }
    }

    pub(crate) fn from_env() -> Self {
        Self::new(Config::from_env())
    }

    fn arm(&self, phase: &str) -> Option<Armed<'_>> {
        if !self.config.enabled {
            return None;
        }
        if !self.config.scenario.is_empty() {
            let scenario = self.config.current_scenario.as_deref().unwrap_or("");
            if !matches_any(&self.config.scenario, scenario) {
                return None;
            }
        }
        if !matches_any(&self.config.operation, "dns") {
            return None;
        }
        if !matches_any(&self.config.phase, phase) {
            return None;
        }
        if self.config.surface.is_some() {
            return None;
        }

        let occurrence = if let Some(target_occurrence) = self.config.occurrence {
            let count = self.matched_count.fetch_add(1, Ordering::AcqRel) + 1;
            if count != target_occurrence {
                return None;
            }
            count
        } else {
            let mut counts = self
                .per_phase_counts
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let entry = counts.entry(phase.to_owned()).or_insert(0);
            *entry += 1;
            *entry
        };

        let armed_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);

        let delay_ms = crate::jitter::delay_ms(
            self.config.delay_ms,
            self.config.seed,
            self.config.current_scenario.as_deref(),
            "dns",
            phase,
            None,
            occurrence,
        );
        Some(Armed {
            controller: self,
            delay_ms,
            record: Some(Record {
                scenario: self.config.current_scenario.clone(),
                phase: phase.to_owned(),
                occurrence,
                delay_ms,
                armed_at_ms,
            }),
        })
    }

    pub(crate) async fn wait(&self, phase: &str) {
        let Some(armed) = self.arm(phase) else {
            return;
        };
        if armed.delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(armed.delay_ms)).await;
        }
        armed.complete();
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

        let mut line = String::from("{");
        if let Some(seed) = self.config.seed {
            line.push_str(&format!("\"seed\":{seed},"));
        }
        if let Some(scenario) = record.scenario {
            line.push_str("\"scenario\":");
            push_json_string(&mut line, &scenario);
            line.push(',');
        }
        line.push_str("\"operation\":\"dns\",\"phase\":");
        push_json_string(&mut line, &record.phase);
        line.push_str(&format!(
            ",\"occurrence\":{},\"delay_ms\":{},\"armed_at_ms\":{},\"outcome\":\"{outcome}\"}}\n",
            record.occurrence, record.delay_ms, record.armed_at_ms
        ));

        let _guard = self.log_lock.lock().unwrap_or_else(PoisonError::into_inner);
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
            let _ = file.write_all(line.as_bytes());
        }
    }
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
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
    phase: String,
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
        if let Some(record) = self.record.take() {
            self.controller.write_record(record, "cancelled");
        }
    }
}

static GLOBAL: OnceLock<Controller> = OnceLock::new();

pub(crate) async fn wait(phase: &str) {
    GLOBAL.get_or_init(Controller::from_env).wait(phase).await;
}
