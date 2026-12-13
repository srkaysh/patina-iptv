//! Optional observations for synthetic scenarios. Never log UI text, input
//! arguments, selectors, URLs or the contents of a batch.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::panic::Location;
use std::path::PathBuf;
use std::sync::Arc;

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
