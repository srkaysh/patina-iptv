//! Schedule evidence from a single published Sports projection.
use super::{Event, EventKey, Interval, LeagueKey, ReminderTime, TeamKey};
use iptv_core::sports::{EventStatus, leagues::Schedule};
use std::collections::{BTreeMap, BTreeSet};

/// Borrow the current projection for each decision. A failed refresh may retain
/// visible events while withdrawing coverage and official times.
#[derive(Clone, Copy)]
pub struct FixtureEvidence<'a> {
    /// Visible guide and schedule events.
    pub events: &'a [Event],
    /// Schedule events, including real matchups without named participants.
    pub fixture_events: &'a BTreeSet<EventKey>,
    /// Conflicting observations that still count against an absence.
    pub suppressed_fixtures: &'a [Event],
    /// Current official kickoff intervals by event.
    pub official_times: &'a BTreeMap<EventKey, Interval>,
    /// Only complete responses, scoped to their league.
    pub complete_windows: &'a BTreeMap<LeagueKey, Interval>,
}

impl<'a> FixtureEvidence<'a> {
    /// Prefer official timing to the guide airing.
    pub fn reminder_time(self, event: &Event) -> Option<ReminderTime> {
        self.official_times
            .get(&event.key)
            .copied()
            .map(ReminderTime::Kickoff)
            .or_else(|| event.interval.map(ReminderTime::Airing))
    }

    /// Exclude generic listings without participants from the schedule.
    pub fn guide_events(self) -> impl Iterator<Item = &'a Event> + 'a {
        self.events.iter().filter(move |event| {
            !event.participants.is_empty() || self.fixture_events.contains(&event.key)
        })
    }

    /// Whether the complete per-league response encloses the whole interval.
    pub fn covers(self, league: &LeagueKey, interval: Interval) -> bool {
        self.complete_windows.get(league).is_some_and(|covered| {
            covered.start() <= interval.start() && covered.end() >= interval.end()
        })
    }

    fn matchups(self, league: &LeagueKey, interval: Interval) -> impl Iterator<Item = &'a Event> {
        self.guide_events()
            .chain(self.suppressed_fixtures)
            .filter(move |event| {
                &event.league == league
                    && self
                        .reminder_time(event)
                        .is_none_or(|time| time.interval().overlaps(interval))
            })
    }

    /// A league-wide jump needs proof that even teamless matchups are absent.
    pub fn certifies_empty(self, league: &LeagueKey, interval: Interval) -> bool {
        self.covers(league, interval) && self.matchups(league, interval).next().is_none()
    }

    /// Unknown dates, postponed games and suppressed observations can all
    /// contradict a bye even when there is no playable game.
    pub fn certifies_absence(self, league: &LeagueKey, interval: Interval, team: &TeamKey) -> bool {
        self.covers(league, interval)
            && !self.matchups(league, interval).any(|event| {
                event
                    .participants
                    .iter()
                    .any(|entry| super::schedule_team_key(league, entry) == *team)
            })
    }

    /// Collect once per roster. Leagues offering an idle club's next fixture
    /// only count dated, active games here. An idle row alone cannot prove a bye.
    pub fn playing_teams(self, league: &LeagueKey, interval: Interval) -> BTreeSet<TeamKey> {
        let idle = Schedule::for_league(&league.0).next_fixture_for_idle_club;
        self.matchups(league, interval)
            .filter(|event| {
                !idle
                    || (event.interval.is_some()
                        && !matches!(event.status, EventStatus::Canceled | EventStatus::Postponed))
            })
            .flat_map(|event| &event.participants)
            .map(|team| super::schedule_team_key(league, team))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_core::sports::Team;

    fn span(start: i64, end: i64) -> Interval {
        Interval::new(start, end).unwrap()
    }

    fn game(league: &LeagueKey) -> Event {
        Event {
            key: EventKey("generated".into()),
            league: league.clone(),
            participants: vec![Team {
                key: TeamKey("generated:raw".into()),
                name: "Juniper".into(),
                initials: "JU".into(),
                short_name: None,
            }],
            interval: Some(span(100, 200)),
            status: EventStatus::Scheduled,
            scores: None,
        }
    }

    #[test]
    fn visible_matchup_uses_official_half_open_time_and_league_coverage() {
        let league = LeagueKey("generated".into());
        let other = LeagueKey("different".into());
        let game = game(&league);
        let team = &game.participants[0].key;
        let window = span(100, 200);
        for (start, end, absent) in [
            (50, 100, true),
            (50, 101, false),
            (199, 250, false),
            (200, 250, true),
        ] {
            let facts = FixtureEvidence {
                events: std::slice::from_ref(&game),
                fixture_events: &BTreeSet::new(),
                suppressed_fixtures: &[],
                official_times: &[(game.key.clone(), span(start, end))].into(),
                complete_windows: &[(league.clone(), window)].into(),
            };
            assert!(facts.covers(&league, window));
            assert!(!facts.covers(&league, span(99, 200)));
            assert!(!facts.covers(&league, span(100, 201)));
            assert!(!facts.certifies_empty(&other, window));
            assert_eq!(facts.certifies_empty(&league, window), absent);
            assert_eq!(facts.certifies_absence(&league, window, team), absent);
            assert_eq!(facts.playing_teams(&league, window).contains(team), !absent);
        }
    }

    #[test]
    fn suppressed_fixture_uses_its_own_interval() {
        let league = LeagueKey("generated".into());
        let game = game(&league);
        let team = &game.participants[0].key;
        let facts = FixtureEvidence {
            events: &[],
            fixture_events: &BTreeSet::new(),
            suppressed_fixtures: std::slice::from_ref(&game),
            official_times: &BTreeMap::new(),
            complete_windows: &[(league.clone(), span(0, 300))].into(),
        };
        assert!(facts.certifies_absence(&league, span(0, 100), team));
        assert!(!facts.certifies_absence(&league, span(0, 101), team));
        assert!(!facts.certifies_empty(&league, span(199, 300)));
        assert!(facts.certifies_empty(&league, span(200, 300)));
    }

    #[test]
    fn teamless_fixture_blocks_a_league_jump_but_generic_listing_does_not() {
        let league = LeagueKey("generated".into());
        let window = span(100, 200);
        let mut game = game(&league);
        game.participants.clear();
        let facts = FixtureEvidence {
            events: std::slice::from_ref(&game),
            fixture_events: &BTreeSet::new(),
            suppressed_fixtures: &[],
            official_times: &BTreeMap::new(),
            complete_windows: &[(league.clone(), window)].into(),
        };
        assert!(facts.certifies_empty(&league, window));
        let fixture = FixtureEvidence {
            fixture_events: &[game.key.clone()].into(),
            ..facts
        };
        assert!(!fixture.certifies_empty(&league, window));
        assert!(fixture.playing_teams(&league, window).is_empty());
    }

    #[test]
    fn an_idle_clubs_league_counts_a_dated_game_unless_it_is_called_off() {
        // Characterizes the called-off test in `playing_teams` for every
        // status before the status sets move to iptv-core.
        let league = LeagueKey("premier-league".into());
        let window = span(100, 200);
        for (status, playing) in [
            (EventStatus::Scheduled, true),
            (EventStatus::Live, true),
            (EventStatus::Final, true),
            (EventStatus::Unknown, true),
            (EventStatus::Postponed, false),
            (EventStatus::Canceled, false),
        ] {
            let game = Event {
                status,
                interval: Some(window),
                ..game(&league)
            };
            let team = &game.participants[0].key;
            let facts = FixtureEvidence {
                events: std::slice::from_ref(&game),
                fixture_events: &BTreeSet::new(),
                suppressed_fixtures: &[],
                official_times: &BTreeMap::new(),
                complete_windows: &[(league.clone(), window)].into(),
            };
            assert_eq!(
                facts.playing_teams(&league, window).contains(team),
                playing,
                "{status:?}"
            );
        }
    }

    #[test]
    fn an_idle_club_is_not_necessarily_on_a_bye() {
        let league = LeagueKey("premier-league".into());
        let window = span(100, 200);
        for (status, interval, playing) in [
            (EventStatus::Scheduled, Some(window), true),
            (EventStatus::Scheduled, None, false),
            (EventStatus::Canceled, Some(window), false),
            (EventStatus::Postponed, Some(window), false),
        ] {
            let game = Event {
                status,
                interval,
                ..game(&league)
            };
            let team = &game.participants[0].key;
            let facts = FixtureEvidence {
                events: std::slice::from_ref(&game),
                fixture_events: &BTreeSet::new(),
                suppressed_fixtures: &[],
                official_times: &BTreeMap::new(),
                complete_windows: &[(league.clone(), window)].into(),
            };
            assert!(!facts.certifies_absence(&league, window, team));
            assert_eq!(facts.playing_teams(&league, window).contains(team), playing);
        }
    }
}
