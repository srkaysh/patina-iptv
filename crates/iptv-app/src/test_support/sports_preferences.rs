//! When the saved Sports preferences reach the hub.

use std::sync::atomic::{AtomicBool, Ordering};

static RESTORED: AtomicBool = AtomicBool::new(false);

/// Whether the saved Sports preferences have reached the hub in this process.
/// Until they have, OK takes a feed as if none were saved.
pub fn restored() -> bool {
    RESTORED.load(Ordering::Acquire)
}

pub(crate) fn record_restored() {
    RESTORED.store(true, Ordering::Release);
}
