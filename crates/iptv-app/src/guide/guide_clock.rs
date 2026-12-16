//! Keeps the guide's displayed minute in sync with the app clock.

use nsh_core::prelude::*;

use crate::host::reload_time_zone;
use crate::wiring::schedule_clock::{next_tick, now_minute};

/// Moves the guide's now when the minute changed.
pub fn tick(ui: nsh_core::prelude::Owner) {
    reload_time_zone();
    let now = now_minute();
    if crate::root::guide::focus_now(ui) != now {
        // The focus is on a row of the list on screen.
        let view = crate::guide::lists::view(ui);
        crate::root::guide::command(ui, crate::root::guide::GuideCommand::Tick { now, view });
    }
}

/// Ticks at every minute boundary of the current schedule's clock.
pub fn start(ui: nsh_core::prelude::Owner) {
    // Synthetic work-counter journeys exclude unrelated minute-boundary work.
    #[cfg(feature = "test-support")]
    if crate::wiring::performance_probe::enabled() {
        return;
    }
    let _task = set_timeout(next_tick(), move || {
        tick(ui);
        start(ui);
    });
}
