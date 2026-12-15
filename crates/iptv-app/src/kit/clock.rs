//! The app's clock: the guide's "now" (from the wall clock for real data,
//! from when the schedule was shown for synthetic data), local-time labels
//! and the next minute boundary.
//!
//! Local time comes from the host (`crate::host::offset_minutes`); natively
//! from the C library's `localtime_r` (`tm_gmtoff`), per
//! instant so labels across a daylight saving change are right. On Android
//! bionic resolves the device's time zone itself (the `persist.sys.timezone`
//! setting, with the system tzdata) and notices changes; on desktop Linux
//! glibc reads `TZ` or `/etc/localtime`, re-read each minute through
//! `tzset`. Windows uses chrono's per-instant system local-time conversion.
//! Other non-Unix targets fall back to UTC.

pub(crate) use crate::host::offset_minutes;
use nsh_core::time::Instant;
use std::cell::Cell;
use std::time::Duration;

use iptv_core::guide;

use crate::wiring::runtime_owner::schedule;

thread_local! {
    /// When the current schedule was shown (synthetic now starts there).
    static SHOWN: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Unix seconds now.
pub fn wall_unix() -> i64 {
    wall_time().as_secs() as i64
}

/// Wall time with subsecond precision for exact app deadlines.
pub(crate) fn wall_time() -> Duration {
    #[cfg(feature = "test-support")]
    if std::env::var_os("IPTV_TEST_USE_ENGINE_WALL_CLOCK").is_some() {
        return Duration::from_secs_f64((nsh_core::time::unix_ms() / 1_000.0).max(0.0));
    }
    crate::host::since_epoch().unwrap_or_default()
}

/// The current schedule was just shown.
pub(crate) fn mark_shown() {
    SHOWN.with(|s| s.set(Some(Instant::now())));
}

fn shown_secs() -> u64 {
    SHOWN.with(|s| {
        let at = s.get().unwrap_or_else(|| {
            let now = Instant::now();
            s.set(Some(now));
            now
        });
        at.elapsed().as_secs()
    })
}

/// The guide minute it is now on the current schedule (not reactive: views
/// read [`iptv_presentation::guide::Focus::now`], which the tick keeps equal to this).
pub fn now_minute() -> i32 {
    now_minute_in(&*schedule())
}

pub(crate) fn now_minute_in(schedule: &dyn guide::Schedule) -> i32 {
    minute_at(schedule, wall_unix())
}

pub(crate) fn minute_at(schedule: &dyn guide::Schedule, now: i64) -> i32 {
    guide::now_minute(schedule, now, shown_secs())
}

/// Format a duration in seconds as `H:MM:SS` or `M:SS`.
pub fn hms(secs: i32) -> String {
    let s = secs.max(0);
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Guide `minute` as local wall-clock time on the current schedule, with
/// the weekday and date when it is not today.
pub fn clock(minute: i32) -> String {
    let s = schedule();
    let now = guide::unix_of(&*s, now_minute());
    label(guide::unix_of(&*s, minute), now)
}

/// The local time of `unix` in the interface language and on the clock
/// the settings choose, with the weekday and day when it is not the day
/// of `now` (`14:05`, `Tue 10 · 2:05 PM`).
pub fn label(unix: i64, now: i64) -> String {
    iptv_presentation::clock::label(unix, now, offset_minutes, crate::kit::i18n::clock_style())
}

/// A calendar date without a time, for date selectors.
pub fn date_only(unix: i64) -> String {
    iptv_presentation::clock::date(unix, offset_minutes(unix), crate::kit::i18n::clock_style())
}

/// A local clock time without a date, respecting the chosen hour cycle.
pub fn time_only(unix: i64) -> String {
    iptv_presentation::clock::time_at(unix, offset_minutes(unix), crate::kit::i18n::clock_style())
}

const DAY: i64 = 86_400;

// Resolve a local timestamp with the offset at its destination.
fn unix_at_local(local: i64, offset: i64, offset_minutes: impl Fn(i64) -> i32) -> Option<i64> {
    let near = local.checked_sub(offset)?;
    local.checked_sub(i64::from(offset_minutes(near)) * 60)
}

/// The same local time a number of calendar days later.
pub(crate) fn local_days_after(unix: i64, days: u16) -> Option<i64> {
    let offset = i64::from(offset_minutes(unix)) * 60;
    let local = unix
        .checked_add(offset)?
        .checked_add(i64::from(days) * DAY)?;
    unix_at_local(local, offset, offset_minutes)
}

/// First instant of a local date, including days with no midnight or two midnights.
fn local_day_start(midnight: i64, offset_minutes: &impl Fn(i64) -> i32) -> Option<i64> {
    let offset = |at| i64::from(offset_minutes(at)) * 60;
    // Start with the offset before this date so a repeated midnight resolves
    // to its first occurrence, regardless of when the viewer opens Sports.
    let before = offset(midnight.checked_sub(DAY)?);
    let first = midnight.checked_sub(before)?;
    let observed = offset(first);
    if observed == before {
        return Some(first);
    }
    let adjusted = midnight.checked_sub(observed)?;
    if offset(adjusted) == observed {
        return Some(adjusted);
    }

    // Neither offset maps back to midnight. The forward jump lies between
    // the two candidates and may skip across midnight by a fraction of an hour.
    let (mut low, mut high) = (adjusted, first);
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        if mid.checked_add(offset(mid))? < midnight {
            low = mid;
        } else {
            high = mid;
        }
    }
    Some(high)
}

/// Local-day windows for Sports browsing and reminder revalidation.
pub(crate) fn sports_windows(
    now: i64,
    schedule: iptv_core::sports::leagues::Schedule,
) -> Option<(iptv_core::sports::Interval, iptv_core::sports::Interval)> {
    sports_windows_with_offset(now, schedule, offset_minutes)
}

fn sports_windows_with_offset(
    now: i64,
    schedule: iptv_core::sports::leagues::Schedule,
    offset_minutes: impl Fn(i64) -> i32,
) -> Option<(iptv_core::sports::Interval, iptv_core::sports::Interval)> {
    use iptv_core::sports::{Interval, leagues::Schedule};

    let offset = i64::from(offset_minutes(now)) * 60;
    let local_midnight = now.checked_add(offset)?.div_euclid(DAY).checked_mul(DAY)?;
    let midnight = |local| local_day_start(local, &offset_minutes);
    let start = midnight(local_midnight)?;
    let today = Interval::new(start, midnight(local_midnight.checked_add(DAY)?)?)?;
    // Include yesterday. Bound the request even when the UTC offset changes.
    let from = midnight(local_midnight.checked_sub(DAY)?)?;
    let horizon = i64::from(schedule.look_ahead_days_from_today) * DAY;
    let until = midnight(local_midnight.checked_add(horizon)?)?
        .min(from.checked_add(Schedule::MAX_QUERY_SECONDS)?);
    Some((today, Interval::new(from, until)?))
}

/// Time until just after the next guide minute boundary.
pub(crate) fn next_tick() -> Duration {
    let secs = guide::secs_to_next_minute(&*schedule(), wall_unix(), shown_secs());
    Duration::from_millis(secs * 1000 + 20)
}

/// Remote guide minute for an absolute kickoff in the current schedule.
pub(crate) fn minute_of(schedule: &dyn guide::Schedule, unix: i64) -> i32 {
    unix.saturating_sub(schedule.epoch_unix())
        .div_euclid(60)
        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_core::sports::leagues::Schedule;

    #[test]
    fn sports_midnight_gap_preserves_the_last_hour_and_joins_the_next_day() {
        // Santiago, 2025-09-07. The clock jumps from 23:59:59 to 01:00.
        let change = 1_757_217_600;
        let offset = |at| if at < change { -240 } else { -180 };
        let windows = |now| sports_windows_with_offset(now, Schedule::overview(), offset).unwrap();
        let (before, _) = windows(change - 1_800);
        let (after, query) = windows(change);
        assert!(before.contains(change - 1_800));
        assert_eq!(before.end(), change);
        assert_eq!(before.end(), after.start());
        assert_eq!(after.duration(), DAY - 3_600);
        assert_eq!(query.start(), before.start());
        assert_eq!(windows(after.end() - 1), (after, query));
    }

    #[test]
    fn sports_midnight_fold_includes_both_occurrences_in_one_day() {
        // Havana, 2025-11-02. Midnight occurs twice, one hour apart.
        let first = 1_762_056_000;
        let second = first + 3_600;
        let offset = |at| if at < second { -240 } else { -300 };
        let windows = |now| sports_windows_with_offset(now, Schedule::overview(), offset).unwrap();
        let (today, query) = windows(first + 1_800);
        assert_eq!(windows(second + 1_800), (today, query));
        assert_eq!(today.start(), first);
        assert_eq!(today.duration(), DAY + 3_600);
        assert_eq!(windows(first - 1).0.end(), first);
        assert_eq!(windows(today.end()).1.start(), first);
        assert_eq!(query.duration(), Schedule::MAX_QUERY_SECONDS);
    }

    #[test]
    fn sports_midnight_inside_a_gap_uses_the_first_representable_instant() {
        // Skip from 23:30 to 00:30. Neither offset maps midnight to the transition.
        let change = 20 * DAY - 1_800;
        let offset = |at| if at < change { 0 } else { 60 };
        let short = Schedule {
            look_ahead_days_from_today: 1,
            ..Schedule::DEFAULT
        };
        let (previous, query) = sports_windows_with_offset(change - 1, short, offset).unwrap();
        let (next, _) = sports_windows_with_offset(change, short, offset).unwrap();
        assert_eq!(previous.end(), change);
        assert_eq!(next.start(), change);
        assert_eq!(query.end(), change);
    }

    #[test]
    fn sports_request_includes_local_yesterday_and_caps_a_long_dst_window() {
        const DAY: i64 = 86_400;
        const HOUR: i64 = 3_600;
        let now = 20 * DAY + 18 * HOUR;
        let transition = 20 * DAY + 6 * HOUR;
        let offset = |at| if at < transition { -240 } else { -300 };
        let (today, request) = sports_windows_with_offset(now, Schedule::DEFAULT, offset).unwrap();
        assert_eq!(today.start(), 20 * DAY + 4 * HOUR);
        assert_eq!(today.duration(), DAY + HOUR);
        assert_eq!(request.start(), 19 * DAY + 4 * HOUR);
        assert_eq!(request.duration(), 14 * DAY);

        let short = Schedule {
            look_ahead_days_from_today: 8,
            ..Schedule::DEFAULT
        };
        let (_, request) = sports_windows_with_offset(now, short, offset).unwrap();
        assert_eq!(request.end(), 28 * DAY + 5 * HOUR);
    }
}
