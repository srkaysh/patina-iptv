use iptv_core::sports::{Event, EventStatus, Interval};

use super::lineup::live_now;

/// The prototype's minimum time skipped by a single break.
const MINIMUM_GAP_SECONDS: i64 = 90 * 60;
/// Display extent equivalent to roughly eighteen points at the reference zoom.
const BREAK_SECONDS: i64 = 5 * 60;
/// Keep a live fixture's current area and next ruler caption clear.
const LIVE_BUFFER_SECONDS: i64 = 15 * 60;
const NOW_BUFFER_SECONDS: i64 = 30 * 60;

/// Evidence for empty time in the currently selected group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Coverage {
    /// Local-only, stale, partial or unsupported fixture coverage.
    #[default]
    Unverified,
    /// Compress space between listed games for browsing only.
    ListedGames,
    /// Verified fresh and complete coverage of all fixtures in this interval.
    FreshComplete(Interval),
}

/// Common time coordinates for Sports rows, ruler and pointer hit testing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timeline {
    window: Interval,
    breaks: Vec<Interval>,
}

impl Timeline {
    /// Projects a common ruler from all fixtures before visibility filters apply.
    pub fn new(window: Interval, now: i64, coverage: Coverage, events: &[Event]) -> Self {
        Self::with_protected(window, now, coverage, events, &[])
    }

    /// Uses internal occupancy only to veto whole gaps. It never exposes an
    /// actual finish or a score-derived timestamp as a displayed gap boundary.
    pub fn with_protected(
        window: Interval,
        now: i64,
        coverage: Coverage,
        events: &[Event],
        protected: &[Interval],
    ) -> Self {
        let mut projection = Self {
            window,
            breaks: Vec::new(),
        };
        if coverage == Coverage::Unverified {
            return projection;
        }

        let fixtures = events
            .iter()
            .filter(|event| event.status != EventStatus::Canceled || event.interval.is_some());
        let mut occupied = Vec::new();
        for event in fixtures.clone() {
            if let Some(interval) = event.interval {
                occupied.push(interval);
            } else if matches!(coverage, Coverage::FreshComplete(_)) {
                return projection;
            }
        }

        let live_overrun = fixtures
            .filter(|event| live_now(event.status, event.interval, now))
            .filter_map(|event| {
                let interval = event.interval?;
                (interval.start() <= now).then(|| {
                    Interval::new(interval.start(), now.saturating_add(LIVE_BUFFER_SECONDS))
                })?
            })
            .collect::<Vec<_>>();

        occupied.retain(|interval| interval.overlaps(window));
        occupied.sort_unstable();
        let mut previous_end = window.start();
        for interval in occupied {
            let gap_start = match coverage {
                Coverage::ListedGames if previous_end <= now && now < interval.start() => {
                    now.saturating_add(NOW_BUFFER_SECONDS).max(previous_end)
                }
                _ => previous_end,
            };
            if let Some(gap) = Interval::new(gap_start, interval.start())
                && gap_start > window.start()
                && gap.duration() >= MINIMUM_GAP_SECONDS
                && match coverage {
                    Coverage::FreshComplete(complete) => {
                        complete.start() <= gap.start()
                            && gap.end() <= complete.end()
                            && !gap.contains(now)
                    }
                    _ => true,
                }
                && !protected
                    .iter()
                    .chain(&live_overrun)
                    .any(|interval| interval.overlaps(gap))
            {
                projection.breaks.push(gap);
            }
            previous_end = previous_end.max(interval.end());
        }
        projection
    }

    /// Actual UTC span before gap compression.
    pub fn window(&self) -> Interval {
        self.window
    }

    /// Display duration in seconds at the selected linear time-to-pixel scale.
    pub fn duration(&self) -> i64 {
        self.window.duration() - self.breaks.iter().map(skipped).sum::<i64>()
    }

    /// Omitted UTC intervals, in ruler order. Their endpoints remain projectable.
    pub fn breaks(&self) -> impl Iterator<Item = Interval> + '_ {
        self.breaks.iter().copied()
    }

    /// Position in display seconds, or None for an omitted or out-of-window instant.
    pub fn offset(&self, instant: i64) -> Option<i64> {
        if instant < self.window.start() || instant > self.window.end() {
            return None;
        }

        let mut offset = instant - self.window.start();
        for gap in &self.breaks {
            if instant <= gap.start() {
                break;
            }
            if instant < gap.end() {
                return None;
            }
            offset -= skipped(gap);
        }
        Some(offset)
    }

    /// Resolves a ruler or pointer coordinate. The body of a break has no instant.
    pub fn instant(&self, offset: i64) -> Option<i64> {
        if !(0..=self.duration()).contains(&offset) {
            return None;
        }

        let mut projected = offset;
        for gap in &self.breaks {
            let start = gap.start() - self.window.start();
            if projected <= start {
                break;
            }
            if projected < start + BREAK_SECONDS {
                return None;
            }
            projected += skipped(gap);
        }
        Some(self.window.start() + projected)
    }
}

fn skipped(gap: &Interval) -> i64 {
    gap.duration() - BREAK_SECONDS
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_core::sports::{EventKey, LeagueKey};

    fn fixture(key: &str, start: i64, status: EventStatus) -> Event {
        Event {
            key: EventKey(key.into()),
            league: LeagueKey("generated-league".into()),
            participants: Vec::new(),
            interval: Interval::new(start, start + 100),
            status,
            scores: None,
        }
    }

    #[test]
    fn listed_games_keep_now_and_compact_gaps_across_the_group() {
        let hour = 3_600;
        let now = hour;
        let start = 3 * 24 * hour;
        let window = Interval::new(0, start + 24 * hour).unwrap();
        let events = [
            fixture("generated-game-a", start, EventStatus::Scheduled),
            fixture("generated-game-b", start + 45 * 60, EventStatus::Scheduled),
            fixture(
                "generated-game-c",
                start + 24 * hour - 100,
                EventStatus::Scheduled,
            ),
        ];
        let timeline = Timeline::new(window, now, Coverage::ListedGames, &events);
        let breaks = timeline.breaks().collect::<Vec<_>>();
        assert_eq!(breaks.len(), 2);
        assert_eq!(
            breaks[0],
            Interval::new(now + NOW_BUFFER_SECONDS, start).unwrap()
        );
        assert_eq!(breaks[1].start(), start + 45 * 60 + 100);
        assert_eq!(timeline.offset(now), Some(now));
        assert_eq!(
            timeline.offset(start),
            Some(now + NOW_BUFFER_SECONDS + BREAK_SECONDS)
        );
        assert_eq!(
            timeline.offset(start + 45 * 60),
            timeline.offset(start).map(|at| at + 45 * 60)
        );
        assert_eq!(
            timeline.instant(timeline.offset(start).unwrap()),
            Some(start)
        );
    }

    #[test]
    fn canceled_fixture_occupies_time_only_while_it_has_a_grid_cell() {
        let window = Interval::new(0, 30_000).unwrap();
        let coverage = Coverage::FreshComplete(window);
        let mut events = [
            fixture("generated-game-a", 100, EventStatus::Scheduled),
            fixture("generated-game-b", 9_000, EventStatus::Canceled),
            fixture("generated-game-c", 20_000, EventStatus::Scheduled),
        ];
        let timeline = Timeline::new(window, 50, coverage, &events);
        assert_eq!(timeline.breaks().count(), 2);
        let canceled = timeline.offset(9_050).unwrap();
        assert_eq!(timeline.instant(canceled), Some(9_050));

        events[1].interval = None;
        let timeline = Timeline::new(window, 50, coverage, &events);
        assert_eq!(timeline.breaks().count(), 1);
        assert!(timeline.offset(9_050).is_none());
    }

    #[test]
    fn an_unreported_game_past_its_slot_occupies_time_as_a_live_one() {
        let window = Interval::new(0, 30_000).unwrap();
        let breaks = |status| {
            let events = [
                fixture("generated-game-a", 100, status),
                fixture("generated-game-b", 8_000, EventStatus::Scheduled),
            ];
            Timeline::new(window, 10_000, Coverage::FreshComplete(window), &events)
                .breaks()
                .collect::<Vec<_>>()
        };
        assert_eq!(breaks(EventStatus::Scheduled), breaks(EventStatus::Live));
    }
}
