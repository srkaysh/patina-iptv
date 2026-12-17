use iptv_core::sports::identity::EventLinks;
use iptv_core::sports::{Event, EventKey, Interval, TeamKey};
use std::collections::BTreeSet;

use crate::guide::Move;

use super::{GroupKey, Row, RowKey, lineup::live_now};

/// Identity and UTC anchor of a focused game across data and viewport changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Focus {
    /// Selected guide group.
    pub group: GroupKey,
    /// The row on which the event was focused.
    pub row: Option<RowKey>,
    /// The underlying game, potentially shared by other rows.
    pub event: Option<EventKey>,
    /// The requested time for vertical movement and recovery if the game disappears.
    pub anchor: i64,
    interval: Option<Interval>,
    original: Option<(RowKey, EventKey)>,
}

impl Focus {
    /// Focus starts at the group until its data is available.
    pub fn new(group: GroupKey, anchor: i64) -> Self {
        Self {
            group,
            row: None,
            event: None,
            anchor,
            interval: None,
            original: None,
        }
    }

    /// Select a visible game through the pointer, row navigation, or an explicit jump.
    pub fn select(&mut self, row: &Row<'_>, event: &Event) {
        if let Some(event) = row
            .events
            .iter()
            .find(|candidate| candidate.key == event.key)
        {
            self.set(row, event);
            if let Some(interval) = event.interval {
                self.anchor = interval.start();
            }
        }
    }

    /// On entry, select the first eligible followed row in display order.
    pub fn select_followed(
        &mut self,
        rows: &[Row<'_>],
        followed: &BTreeSet<TeamKey>,
        now: i64,
    ) -> bool {
        for row in rows {
            if !row.key.team().is_some_and(|team| followed.contains(team)) {
                continue;
            }
            let playable_times = row.events.iter().copied().filter_map(|event| {
                if !event.status.offers_reminder() {
                    return None;
                }
                Some((event, event.interval?))
            });
            let live_or_next = playable_times
                .filter(|(event, interval)| {
                    interval.end() > now || live_now(event.status, Some(*interval), now)
                })
                .min_by_key(|(_, interval)| interval.start());
            if let Some((event, interval)) = live_or_next {
                self.select(row, event);
                self.anchor = now.max(interval.start());
                return true;
            }
            if row.absence.is_some() {
                self.select_row(row);
                return true;
            }
        }
        false
    }

    /// Retains the event in its original row when possible. If the event disappears,
    /// falls back within the original row and then the group.
    pub fn reconcile(&mut self, rows: &[Row<'_>]) {
        self.reconcile_current(rows, None);
    }

    /// Remaps visible focus through the owner's current game projection.
    /// Keeps the original selection so a revoked link can restore it.
    pub fn reconcile_with_links(&mut self, rows: &[Row<'_>], links: &EventLinks) {
        self.reconcile_current(rows, Some(links));
    }

    fn reconcile_current(&mut self, rows: &[Row<'_>], links: Option<&EventLinks>) {
        let mut preferred_row = self.row.as_ref();
        let mut selected = self.event.as_ref();
        if let (Some(links), Some((origin_row, origin_event))) = (links, &self.original) {
            let current = links.game_of(origin_event);
            if selected != Some(current) {
                preferred_row = Some(origin_row);
                selected = Some(current);
            }
        }
        let focused_row = rows.iter().find(|row| Some(&row.key) == preferred_row);
        let retained = focused_row
            .and_then(|row| event_in_rows(std::slice::from_ref(row), selected))
            .or_else(|| {
                let (original_row, _) = self.original.as_ref()?;
                let row = rows.iter().find(|row| &row.key == original_row)?;
                event_in_rows(std::slice::from_ref(row), selected)
            })
            .or_else(|| event_in_rows(rows, selected));
        if let Some((row, event)) = retained {
            if let Some(interval) = event.interval
                && self.interval.map(Interval::start) != Some(interval.start())
            {
                self.anchor = interval.start();
            }
            self.retain(row, event);
            return;
        }
        if let Some(row) = focused_row
            && let Some(event) = nearest(row, self.anchor)
        {
            self.set(row, event);
            return;
        }
        // An empty team row holds focus by its own identity.
        if let Some(row) = focused_row.filter(|row| row.absence.is_some()) {
            self.set_row(row);
            return;
        }
        self.focus_at(rows, self.anchor);
    }

    /// Focuses a row with a certified absence.
    pub fn select_row(&mut self, row: &Row<'_>) {
        if row.absence.is_some() {
            self.set_row(row);
        }
    }

    fn set_row(&mut self, row: &Row<'_>) {
        self.row = Some(row.key.clone());
        self.event = None;
        self.interval = None;
        self.original = None;
    }

    /// Moves within the row in time order or to the closest event on the adjacent row.
    pub fn step(&mut self, rows: &[Row<'_>], direction: Move) -> bool {
        self.reconcile(rows);
        let Some((index, row)) = rows
            .iter()
            .enumerate()
            .find(|(_, row)| Some(&row.key) == self.row.as_ref())
        else {
            return false;
        };

        match direction {
            Move::Left | Move::Right => {
                let Some(index) = row
                    .events
                    .iter()
                    .position(|event| Some(&event.key) == self.event.as_ref())
                else {
                    return false;
                };
                let next = if direction == Move::Left {
                    index.checked_sub(1)
                } else {
                    index.checked_add(1)
                };
                let Some(event) = next.and_then(|index| row.events.get(index)) else {
                    return false;
                };
                self.select(row, event);
            }
            Move::Up | Move::Down => {
                let next = if direction == Move::Up {
                    index.checked_sub(1)
                } else {
                    index.checked_add(1)
                };
                let Some(row) = next.and_then(|index| rows.get(index)) else {
                    return false;
                };
                match nearest(row, self.anchor) {
                    Some(event) => self.set(row, event),
                    None if row.absence.is_some() => self.set_row(row),
                    None => return false,
                }
            }
        }
        true
    }

    /// Restores the real-time anchor and focuses the nearest game, where available.
    pub fn now(&mut self, rows: &[Row<'_>], now: i64) {
        self.focus_at(rows, now);
    }

    fn focus_at(&mut self, rows: &[Row<'_>], anchor: i64) {
        self.anchor = anchor;
        let nearest = rows
            .iter()
            .filter_map(|row| nearest(row, anchor).map(|event| (row, event)))
            .min_by_key(|(_, event)| distance(event, anchor));
        if let Some((row, event)) = nearest {
            self.set(row, event);
        } else if let Some(row) = rows.iter().find(|row| row.absence.is_some()) {
            self.set_row(row);
        } else {
            self.row = None;
            self.event = None;
            self.interval = None;
            self.original = None;
        }
    }

    fn set(&mut self, row: &Row<'_>, event: &Event) {
        self.original = Some((row.key.clone(), event.key.clone()));
        self.retain(row, event);
    }

    fn retain(&mut self, row: &Row<'_>, event: &Event) {
        self.row = Some(row.key.clone());
        self.event = Some(event.key.clone());
        self.interval = event.interval;
    }
}

fn nearest<'a>(row: &Row<'a>, anchor: i64) -> Option<&'a Event> {
    row.events
        .iter()
        .copied()
        .min_by_key(|event| distance(event, anchor))
}

fn distance(event: &Event, anchor: i64) -> u64 {
    event.interval.map_or(u64::MAX, |interval| {
        if anchor < interval.start() {
            anchor.abs_diff(interval.start())
        } else {
            anchor.abs_diff(anchor.min(interval.end() - 1))
        }
    })
}

fn event_in_rows<'r, 'e>(
    rows: &'r [Row<'e>],
    key: Option<&EventKey>,
) -> Option<(&'r Row<'e>, &'e Event)> {
    let key = key?;
    rows.iter().find_map(|row| {
        row.events
            .iter()
            .copied()
            .find(|event| &event.key == key)
            .map(|event| (row, event))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sports::rows;
    use iptv_core::sports::identity::{EventRecord, LinkAuthority, VerifiedLink};
    use iptv_core::sports::{EventStatus, FixtureRef, LeagueKey, Team, TeamKey};

    fn fixture(key: &str, interval: Option<Interval>) -> Event {
        Event {
            key: EventKey(key.into()),
            league: LeagueKey("generated-league".into()),
            participants: vec![Team {
                key: TeamKey("generated-team".into()),
                name: "Generated Team".into(),
                initials: "GT".into(),
                short_name: None,
            }],
            interval,
            status: EventStatus::Scheduled,
            scores: None,
        }
    }

    #[test]
    fn reconcile_retains_event_when_it_moves_between_timed_and_tbd_rows() {
        let mut events = [
            fixture("generated-game-a", Interval::new(100, 200)),
            fixture("generated-game-b", Interval::new(400, 500)),
            fixture("generated-game-c", None),
        ];
        let opponent = TeamKey("synthetic-opponent".into());
        events[0].participants.push(Team {
            key: opponent.clone(),
            name: "Synthetic Opponent".into(),
            initials: "SO".into(),
            short_name: None,
        });
        let mut focus = Focus::new(GroupKey::Today, 140);
        assert!(focus.step(&rows(&events), Move::Down));
        assert_eq!(focus.row, Some(RowKey::Team(opponent.clone())));
        assert_eq!(focus.event.as_ref(), Some(&events[0].key));

        events[0].interval = None;
        focus.reconcile(&rows(&events));
        assert_eq!(focus.event.as_ref(), Some(&events[0].key));
        assert_eq!(focus.row, Some(RowKey::Unscheduled));
        assert_eq!(focus.anchor, 140);

        events[0].interval = Interval::new(300, 400);
        focus.reconcile(&rows(&events));
        assert_eq!(focus.event.as_ref(), Some(&events[0].key));
        assert_eq!(focus.row, Some(RowKey::Team(opponent)));
        assert_eq!(focus.anchor, 300);
    }

    #[test]
    fn focus_follows_game_aliases_and_returns_to_the_unlinked_original() {
        let mut original = fixture("later-observation", Interval::new(150, 220));
        original.participants[0].key = TeamKey("observed-team".into());
        let canonical = fixture("earlier-observation", Interval::new(100, 160));
        let other = fixture("another-game", Interval::new(180, 270));
        let records = [
            EventRecord {
                key: original.key.clone(),
                persisted_at: Some(20),
            },
            EventRecord {
                key: canonical.key.clone(),
                persisted_at: Some(10),
            },
            EventRecord {
                key: other.key.clone(),
                persisted_at: None,
            },
        ];
        let linked = EventLinks::from_verified(
            &records,
            &[VerifiedLink {
                first: original.key.clone(),
                second: canonical.key.clone(),
                revision: "generated-guide-revision".into(),
                authority: LinkAuthority::Fixture(FixtureRef {
                    provider: "generated-provider".into(),
                    sport: "basketball".into(),
                    league: "generated-league".into(),
                    event: "shared-fixture".into(),
                }),
            }],
        );
        let unlinked = EventLinks::from_verified(&records, &[]);
        let projected = unlinked
            .clone()
            .with_projection([(original.key.clone(), canonical.key.clone())].into());
        for links in [linked, projected] {
            let original_row = RowKey::Team(original.participants[0].key.clone());
            let mut focus = Focus::new(GroupKey::Today, 150);
            focus.reconcile_with_links(&rows(std::slice::from_ref(&original)), &unlinked);
            assert_eq!(focus.event.as_ref(), Some(&original.key));

            let published = [canonical.clone(), other.clone()];
            focus.reconcile_with_links(&rows(&published), &links);
            assert_eq!(focus.event.as_ref(), Some(&canonical.key));
            assert_eq!(focus.anchor, 100);
            focus.reconcile(&rows(&published));

            let split = [canonical.clone(), original.clone(), other.clone()];
            focus.reconcile_with_links(&rows(&split), &unlinked);
            assert_eq!(focus.event.as_ref(), Some(&original.key));
            assert_eq!(focus.row, Some(original_row));
            assert_eq!(focus.anchor, 150);

            focus.reconcile_with_links(&rows(&published), &links);
            assert!(focus.step(&rows(&published), Move::Right));
            focus.reconcile_with_links(&rows(&split), &unlinked);
            assert_eq!(focus.event.as_ref(), Some(&other.key));
        }
    }

    fn team(key: &str) -> Team {
        Team {
            key: TeamKey(key.into()),
            name: key.into(),
            initials: key[..2].to_uppercase(),
            short_name: None,
        }
    }

    fn game(key: &str, teams: &[&str], start: i64, status: EventStatus) -> Event {
        Event {
            key: EventKey(key.into()),
            league: LeagueKey("generated-league".into()),
            participants: teams.iter().map(|key| team(key)).collect(),
            interval: Interval::new(start, start + 100),
            status,
            scores: None,
        }
    }

    fn bye(key: &str) -> crate::sports::Absence {
        crate::sports::Absence {
            team: team(key),
            league: LeagueKey("nfl".into()),
            interval: Interval::new(0, 200).unwrap(),
            reason: crate::sports::AbsenceReason::CertifiedBye,
        }
    }

    fn order(
        events: &[Event],
        byes: &[crate::sports::Absence],
        favorites: &[&str],
        now: i64,
    ) -> Vec<String> {
        let mut rows = crate::sports::rows_with_absences(events, byes);
        let favorites = favorites.iter().map(|key| TeamKey((*key).into())).collect();
        crate::sports::order_rows(&mut rows, &favorites, now);
        rows.iter()
            .map(|row| match &row.key {
                RowKey::Team(team) => team.0.clone(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn entering_a_followed_row_skips_a_game_that_is_final_postponed_or_canceled() {
        // Characterizes the status set in `select_followed` before it moves
        // to `EventStatus` (logic plan wave 2).
        let followed: BTreeSet<TeamKey> = [TeamKey("alder".into())].into();
        for (status, selects) in [
            (EventStatus::Scheduled, true),
            (EventStatus::Live, true),
            (EventStatus::Unknown, true),
            (EventStatus::Final, false),
            (EventStatus::Postponed, false),
            (EventStatus::Canceled, false),
        ] {
            let events = [game("generated-game", &["alder", "birch"], 500, status)];
            let rows = crate::sports::rows_with_absences(&events, &[]);
            let mut focus = Focus::new(GroupKey::Following, 100);
            assert_eq!(
                focus.select_followed(&rows, &followed, 100),
                selects,
                "{status:?}"
            );
        }
    }

    #[test]
    fn rows_put_the_fans_teams_first_then_live_then_kickoff_then_bye_weeks() {
        let events = [
            game("later", &["alder", "birch"], 500, EventStatus::Scheduled),
            game("live", &["cedar", "dogwood"], 50, EventStatus::Live),
            game("soon", &["elm", "fir"], 200, EventStatus::Scheduled),
            game("saved", &["gum", "hazel"], 400, EventStatus::Scheduled),
        ];
        let byes = [bye("ivy"), bye("juniper")];
        assert_eq!(
            order(&events, &byes, &["juniper", "hazel"], 100),
            [
                "hazel", "juniper", "cedar", "dogwood", "elm", "fir", "gum", "alder", "birch",
                "ivy"
            ]
        );
    }

    #[test]
    fn matchday_orders_finished_rows_by_kickoff_and_ignores_scores() {
        let league = LeagueKey("premier-league".into());
        let mut events = [
            game("final-later", &["alder"], 500, EventStatus::Final),
            game("final-earlier", &["cedar"], 100, EventStatus::Final),
            game("upcoming", &["birch"], 900, EventStatus::Scheduled),
            game("live", &["dogwood"], 700, EventStatus::Live),
        ];
        for event in &mut events {
            event.league = league.clone();
        }
        let expected = ["dogwood", "birch", "cedar", "alder"];
        assert_eq!(order(&events, &[], &[], 750), expected);
        events[0].scores = Some([8, 0]);
        events[1].scores = Some([0, 1]);
        assert_eq!(order(&events, &[], &[], 750), expected);
    }

    /// The status says more than the clock (owner decision 28).
    #[test]
    fn rows_count_as_playing_by_their_status_before_their_slot() {
        // Each game starts at its number; a later kickoff is at 900.
        let next = game("next", &["birch"], 900, EventStatus::Scheduled);
        for status in [EventStatus::Postponed, EventStatus::Canceled] {
            let off = game("off", &["alder"], 700, status);
            assert_eq!(
                order(&[next.clone(), off], &[], &[], 750),
                ["birch", "alder"]
            );
        }
        let over = game("over", &["cedar"], 100, EventStatus::Live);
        assert_eq!(order(&[over, next], &[], &[], 750), ["cedar", "birch"]);
    }

    #[test]
    fn two_saved_teams_playing_now_both_come_first_in_kickoff_order() {
        let events = [
            game("second", &["alder", "birch"], 80, EventStatus::Live),
            game("first", &["cedar", "dogwood"], 20, EventStatus::Live),
            game("other", &["elm", "fir"], 10, EventStatus::Live),
        ];
        assert_eq!(
            order(&events, &[], &["alder", "dogwood"], 90),
            ["dogwood", "alder", "elm", "fir", "cedar", "birch"]
        );
    }

    #[test]
    fn focus_starts_on_the_first_bye_when_the_group_has_no_games() {
        let byes = [bye("alder"), bye("birch")];
        let bye_rows = crate::sports::rows_with_absences(&[], &byes);
        let mut focus = Focus::new(GroupKey::Following, 100);

        focus.reconcile(&bye_rows);
        assert_eq!(focus.row.as_ref(), Some(&bye_rows[0].key));
        assert_eq!(focus.event, None);
        assert!(focus.step(&bye_rows, Move::Down));
        assert_eq!(focus.row.as_ref(), Some(&bye_rows[1].key));

        focus.now(&bye_rows, 200);
        assert_eq!(focus.row.as_ref(), Some(&bye_rows[0].key));
        assert_eq!(focus.anchor, 200);
    }

    #[test]
    fn a_bye_weeks_row_takes_focus_from_the_rows_beside_it() {
        let events = [
            game("first", &["alder"], 100, EventStatus::Scheduled),
            game("second", &["cedar"], 300, EventStatus::Scheduled),
        ];
        let byes = [bye("birch")];
        let rows = crate::sports::rows_with_absences(&events, &byes);
        let mut focus = Focus::new(GroupKey::Today, 100);
        focus.select(&rows[0], &events[0]);
        assert!(focus.step(&rows, Move::Down));
        assert_eq!(focus.row, Some(RowKey::Team(TeamKey("birch".into()))));
        assert_eq!(focus.event, None);
        focus.reconcile(&rows);
        assert_eq!(focus.row, Some(RowKey::Team(TeamKey("birch".into()))));
        assert!(!focus.step(&rows, Move::Right), "a bye week has no games");
        assert!(focus.step(&rows, Move::Down));
        assert_eq!(focus.event, Some(EventKey("second".into())));
        assert!(focus.step(&rows, Move::Up));
        assert!(focus.step(&rows, Move::Up));
        assert_eq!(focus.event, Some(EventKey("first".into())));
    }

    #[test]
    fn a_covered_roster_without_games_can_be_navigated_by_team() {
        use crate::sports::{Absence, AbsenceReason, rows_with_absences};

        let league = LeagueKey("ncaaf".into());
        let absences: Vec<_> = (0..138)
            .map(|index| Absence {
                team: team(&format!("generated-{index:03}")),
                league: league.clone(),
                interval: Interval::new(0, 200).unwrap(),
                reason: AbsenceReason::NoGame,
            })
            .collect();
        let rows = rows_with_absences(&[], &absences);
        let mut focus = Focus::new(GroupKey::League(league), 100);
        focus.reconcile(&rows);
        assert_eq!(focus.row.as_ref(), Some(&rows[0].key));
        for row in &rows[1..] {
            assert!(focus.step(&rows, Move::Down));
            assert_eq!(focus.row.as_ref(), Some(&row.key));
        }
        assert!(focus.event.is_none());
        assert!(!focus.step(&rows, Move::Down));
    }

    #[test]
    fn entering_a_followed_row_takes_a_live_game_past_its_slot() {
        let followed: BTreeSet<TeamKey> = [TeamKey("alder".into())].into();
        let events = [game("generated-game", &["alder"], 100, EventStatus::Live)];
        let rows = crate::sports::rows_with_absences(&events, &[]);
        let mut focus = Focus::new(GroupKey::Following, 750);
        assert!(focus.select_followed(&rows, &followed, 750));
        assert_eq!(focus.event.as_ref(), Some(&events[0].key));
    }

    /// Today the hub ignores an unreported game once its slot ends.
    #[test]
    fn an_unreported_game_past_its_slot_is_not_playing_in_the_hub() {
        let followed: BTreeSet<TeamKey> = [TeamKey("alder".into())].into();
        for status in [EventStatus::Scheduled, EventStatus::Unknown] {
            let events = [game("generated-game", &["alder"], 100, status)];
            let rows = crate::sports::rows_with_absences(&events, &[]);
            let mut focus = Focus::new(GroupKey::Following, 750);
            assert!(!focus.select_followed(&rows, &followed, 750), "{status:?}");
        }
        let over = game("over", &["cedar"], 100, EventStatus::Scheduled);
        let next = game("next", &["birch"], 900, EventStatus::Scheduled);
        assert_eq!(order(&[over, next], &[], &[], 750), ["birch", "cedar"]);
    }
}
