//! The clock on the current guide schedule: the parts of the app's clock
//! ([`crate::kit::clock`]) that read the schedule the library installed.

use std::time::Duration;

use iptv_core::guide;

use crate::kit::clock::{label, now_minute_in, shown_secs, wall_unix};
use crate::wiring::runtime_owner::schedule;

/// The guide minute it is now on the current schedule (not reactive: views
/// read [`iptv_presentation::guide::Focus::now`], which the tick keeps equal to this).
pub fn now_minute() -> i32 {
    now_minute_in(&*schedule())
}

/// Unix seconds now on the current schedule: the wall clock, or the guide
/// minute when the schedule does not follow it.
pub(crate) fn now() -> i64 {
    let schedule = schedule();
    if !schedule.follows_wall_clock() {
        guide::unix_of(&*schedule, now_minute_in(&*schedule))
    } else {
        wall_unix()
    }
}

/// Guide `minute` as local wall-clock time on the current schedule, with
/// the weekday and date when it is not today.
pub fn clock(minute: i32) -> String {
    let s = schedule();
    let now = guide::unix_of(&*s, now_minute());
    label(guide::unix_of(&*s, minute), now)
}

/// Time until just after the next guide minute boundary.
pub(crate) fn next_tick() -> Duration {
    let secs = guide::secs_to_next_minute(&*schedule(), wall_unix(), shown_secs());
    Duration::from_millis(secs * 1000 + 20)
}
