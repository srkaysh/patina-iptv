//! Optional observations for synthetic scenarios. Never log UI text, input
//! arguments, selectors, URLs or the contents of a batch.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::panic::Location;
use std::path::PathBuf;
use std::sync::Arc;

#[cfg(feature = "boundary-audit")]
use iptv_runtime::boundary_delay::pending_delays;
use iptv_runtime::work_ledger;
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
        let pending = pending_delays();
        if pending != 0
            && let Err(err) = self.emit("teardown", 2, None, pending)
        {
            eprintln!("failed to record teardown audit: {err}");
        }
    }
}

/// The off-engine work ledger's report (`iptv_runtime::work_ledger`), kept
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
