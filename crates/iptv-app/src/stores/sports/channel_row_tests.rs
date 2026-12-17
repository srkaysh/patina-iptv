//! What a Sports channel row does in the game panel, characterized as the
//! store answers it (logic plan wave 2, rows L-045 to L-047). Synthetic data
//! only; the store's clock is fixed at `NOW`.

use super::{Choice, Hooks, Snapshot, SportsStore};
use iptv_core::sports::{Event, EventKey, EventStatus, Interval, LeagueKey, Team, TeamKey};
use iptv_core::sports::{WatchOption, WatchStatus};
use iptv_presentation::menu::{MenuItem, Row, SportsItem};
use iptv_presentation::sports::{Panel, PanelTag};
use nsh_core::element::{Runtime, create_root};
use std::rc::Rc;

const NOW: i64 = 1_800_000_000;

fn interval(start: i64, end: i64) -> Interval {
    Interval::new(NOW + start, NOW + end).expect("generated fixture interval")
}

/// One game and one channel that lists it.
#[derive(Clone, Copy)]
struct Case {
    event: EventStatus,
    /// The fixture's start, relative to now.
    kickoff: i64,
    status: WatchStatus,
    in_schedule: bool,
    /// Whether the channel's airing contains now.
    on_air: bool,
    confirmed: bool,
}

const UPCOMING: Case = Case {
    event: EventStatus::Scheduled,
    kickoff: 600,
    status: WatchStatus::Confirmed,
    in_schedule: true,
    on_air: false,
    confirmed: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Does {
    Watch,
    Switch,
    Info,
    NotListed,
}

/// The channel's row: what it does, its tag and its hint.
fn row(case: Case) -> (Does, Option<PanelTag>, Option<String>) {
    let event = Event {
        key: EventKey("generated-game".into()),
        league: LeagueKey("generated-league".into()),
        participants: vec![Team {
            key: TeamKey("juniper".into()),
            name: "Juniper".into(),
            initials: "JU".into(),
            short_name: None,
        }],
        interval: Some(interval(case.kickoff, case.kickoff + 3_600)),
        status: case.event,
        scores: None,
    };
    let airing = if case.on_air {
        interval(-900, 3_600)
    } else {
        interval(300, 3_600)
    };
    let choice = Choice {
        option: WatchOption {
            event: event.key.clone(),
            channel: iptv_core::live::Identity {
                source: 1,
                incarnation: "generated-lineup".into(),
                channel: "generated-channel".into(),
            },
            airing,
            revision: "revision-1".into(),
            name: "Generated channel".into(),
            status: case.status,
        },
        source: "Generated lineup".into(),
        in_schedule: case.in_schedule,
        start_over: false,
        plays: 0,
        number: Some(7),
        listing: Some("Generated listing".into()),
    };
    let confirmed = case.confirmed;
    let hooks = Hooks {
        channel_available: Rc::new(|_| Some(true)),
        confirmed: Rc::new(move |_| confirmed),
        ..Hooks::default()
    };
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, row) = create_root(|| {
        let store = SportsStore::new(
            hooks,
            crate::stores::surfaces::SurfacesStore::new(),
            NOW,
            interval(-7_200, 7_200),
            interval(-7_200, 21_600),
        );
        store.show(true);
        store.publish(Some(Snapshot {
            events: vec![event.clone()],
            options: vec![choice],
            ..Snapshot::default()
        }));
        store
            .panel_rows(&Panel::Game {
                event: event.key.clone(),
                team: None,
                channel_page: 0,
            })
            .expect("the game's panel")
            .rows
            .into_iter()
            .find_map(|(row, line)| {
                let Row::Action {
                    item: MenuItem::Sports(item),
                    ..
                } = row
                else {
                    return None;
                };
                let does = match item {
                    SportsItem::Watch(_) => Does::Watch,
                    SportsItem::Switch(_) => Does::Switch,
                    SportsItem::ChannelInfo(_) => Does::Info,
                    _ => return None,
                };
                Some((does, line.tag, line.hint))
            })
            .unwrap_or((Does::NotListed, None, None))
    });
    owner.dispose();
    row
}

#[test]
fn a_row_watches_switches_or_only_informs() {
    use Does::{Info, Switch, Watch};
    use EventStatus::{Canceled, Final, Live, Postponed, Scheduled, Unknown};
    use WatchStatus::{Confirmed, Possible, Stale};
    // (event, kickoff, channel status, in schedule, airing on, does)
    let cases = [
        // A verified channel plays before an upcoming game, or while its
        // airing is on.
        (Scheduled, 600, Confirmed, true, false, Watch),
        (Scheduled, 0, Confirmed, true, false, Watch),
        (Unknown, 600, Confirmed, true, false, Watch),
        (Live, 600, Confirmed, true, false, Watch),
        (Scheduled, -1, Confirmed, true, false, Info),
        (Live, -600, Confirmed, true, true, Watch),
        // A called-off or finished game is not upcoming.
        (Canceled, 600, Confirmed, true, false, Info),
        (Postponed, 600, Confirmed, true, false, Info),
        (Canceled, 600, Confirmed, true, true, Watch),
        (Canceled, -600, Confirmed, true, true, Watch),
        // A possible channel plays only while its airing is on.
        (Scheduled, 600, Possible, true, false, Info),
        (Live, -600, Possible, true, true, Watch),
        // Nothing else plays.
        (Live, -600, Stale, true, true, Info),
        // Off the current guide: a switch only when it confirms the game now.
        (Live, -600, Confirmed, false, true, Switch),
        (Live, -600, Confirmed, false, false, Info),
        (Live, -600, Possible, false, true, Info),
        (Final, -7_000, Confirmed, false, false, Does::NotListed),
    ];
    for (index, (event, kickoff, status, in_schedule, on_air, expected)) in
        cases.into_iter().enumerate()
    {
        let (does, ..) = row(Case {
            event,
            kickoff,
            status,
            in_schedule,
            on_air,
            confirmed: false,
        });
        assert_eq!(does, expected, "case {index}");
    }
}

/// "OK to watch this channel now" is promised only before a kickoff: never for
/// a called-off game.
#[test]
fn a_row_promises_a_kickoff_only_for_a_game_still_to_start() {
    let hint = |event, kickoff| {
        row(Case {
            event,
            kickoff,
            on_air: true,
            ..UPCOMING
        })
        .2
        .expect("a hint")
    };
    let now_playing = "OK to watch this channel now";
    let full_screen = "OK to watch full screen";
    assert_eq!(hint(EventStatus::Scheduled, 600), now_playing);
    assert_eq!(hint(EventStatus::Scheduled, 0), now_playing);
    assert_eq!(hint(EventStatus::Scheduled, -1), full_screen);
    assert_eq!(hint(EventStatus::Canceled, 600), full_screen);
    assert_eq!(hint(EventStatus::Postponed, 600), full_screen);
}

/// The panel's tag: the viewer's answer is named before the guide's proof.
#[test]
fn a_rows_tag_names_the_viewers_answer_first() {
    let tag = |status, confirmed| {
        row(Case {
            status,
            confirmed,
            on_air: true,
            ..UPCOMING
        })
        .1
    };
    assert_eq!(tag(WatchStatus::Confirmed, false), Some(PanelTag::Verified));
    assert_eq!(tag(WatchStatus::Confirmed, true), Some(PanelTag::Confirmed));
    assert_eq!(tag(WatchStatus::Possible, true), Some(PanelTag::Confirmed));
    assert_eq!(
        tag(WatchStatus::Possible, false),
        Some(PanelTag::NotVerified)
    );
}
