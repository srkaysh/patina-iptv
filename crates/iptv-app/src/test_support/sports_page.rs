//! Fixed synthetic schedule driving the actual Sports view without a library.

use std::rc::Rc;

use base64::Engine as _;
use iptv_core::{
    live::Identity,
    sports::{
        Event, EventKey, EventStatus, Interval, LeagueKey, Team, TeamKey, WatchOption, WatchStatus,
    },
};
use iptv_nav::Action;
use iptv_presentation::sports::{GroupKey, PanelOutcome, RowKey};
use iptv_runtime::sports::GuideCoverage;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use crate::{
    kit::facts::{Kit, TouchHook},
    screens::sports_view::{self, Preview},
    shell::menu_view,
    shell::ports::{LiveNoticePort, LiveTaskPort},
    stores::fakes::menu::{FakeMenuPort, hooks as menu_hooks},
    stores::menu::{MenuHooks, MenuStore},
    stores::sports::{Choice, Hooks, Snapshot, SportsControl, SportsStore},
};

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;
// Wednesday, December 9, 2026 at 23:00 UTC (18:00 EST).
const NOW: i64 = 1_796_857_200;

pub(super) fn mount(kit: Kit, touch: TouchHook, state: super::State) -> impl IntoElement {
    use super::State;

    let bye = matches!(state, State::SportsBye);
    let (league, duration, listing_separator) = match state {
        State::SportsBye => ("nfl", 135 * 60, " at "),
        State::SportsFootballOverlap => ("nfl", 3 * HOUR, " at "),
        State::SportsSoccerOverlap => ("premier-league", 2 * HOUR, " v "),
        _ => ("nba", 135 * 60, " at "),
    };
    let league = LeagueKey(league.to_owned());
    let make_team = |details| team(&league, details);
    let days = if bye { 9 } else { 3 };
    let window = interval(NOW - 90 * 60, NOW + days * DAY + 4 * HOUR);
    let today = interval(NOW - HOUR, NOW + 6 * HOUR);
    let owner = Owner::current();
    let sports = stored(None::<SportsStore>);
    let menu = MenuStore::new(
        0,
        FakeMenuPort::default(),
        LiveTaskPort,
        LiveNoticePort,
        MenuHooks {
            sports_rows: Rc::new(move |panel| sports.get()?.panel_rows(panel)),
            sports_closed: Rc::new(move || {
                if let Some(store) = sports.get() {
                    store.panel_closed();
                }
            }),
            sports_choose: Rc::new(move |panel, item| {
                sports
                    .get()
                    .map_or(PanelOutcome::Close, |store| store.panel_choose(panel, item))
            }),
            ..menu_hooks()
        },
    );
    let hooks = Hooks {
        open_panel: Rc::new(move |panel| {
            menu.open_sports(panel, false);
        }),
        close_panel: Rc::new(move || {
            if menu.sports_panel().is_some() {
                menu.close_silent();
            }
        }),
        agenda: crate::kit::layout::sports_agenda,
        rail_items: Rc::new(|| {
            iptv_presentation::browse::rail_items_with_sports(
                iptv_presentation::browse::VodAvailability {
                    shown: true,
                    any: true,
                    live_only: false,
                },
                true,
            )
        }),
        spawn: Rc::new(move |task| owner.run(|| drop(spawn(task)))),
        team_image: matches!(state, State::SportsLogos | State::SportsOverlap)
            .then(|| Rc::new(|team, _| signal(generated_logo(&team))) as Rc<_>),
        ..Hooks::default()
    };
    let store = SportsStore::new(
        hooks,
        crate::stores::surfaces::SurfacesStore::new(),
        NOW,
        today,
        window,
    );
    sports.replace(Some(store));
    let standard = [
        (
            "northport-lake",
            ("Northport", "NP"),
            ("Lake City", "LC"),
            NOW - HOUR,
            EventStatus::Live,
            "Arena 1",
        ),
        (
            "bayview-valley",
            ("Bayview", "BV"),
            ("Red Valley", "RV"),
            NOW - 15 * 60,
            EventStatus::Live,
            "Arena 6",
        ),
        (
            "east-milltown",
            ("East Bay", "EB"),
            ("Milltown City Mariners", "MT"),
            NOW + 7 * HOUR / 2,
            EventStatus::Scheduled,
            "Arena 4",
        ),
        (
            "northport-summit",
            ("Northport", "NP"),
            ("Summit", "SU"),
            NOW + 3 * DAY + 90 * 60,
            EventStatus::Scheduled,
            "Arena 3",
        ),
    ];
    let mut snapshot = Snapshot {
        guide: GuideCoverage::Complete,
        complete_fixture_windows: [(league.clone(), window)].into(),
        ..Snapshot::default()
    };
    let rematch = matches!(state, State::SportsOverlap | State::SportsFootballOverlap).then_some((
        "lake-northport",
        ("Lake City", "LC"),
        ("Northport", "NP"),
        NOW + 45 * 60,
        EventStatus::Scheduled,
        "Arena 2",
    ));
    // Keep these raw listings in the snapshot to exercise timeline layout at
    // the overlap that the production projection now consolidates.
    let soccer = [
        (
            "eastmere-wrenfield",
            ("Eastmere Athletic", "EA"),
            ("Wrenfield Wanderers", "WW"),
            NOW - 50 * 60,
            EventStatus::Live,
            "Matchday Extra 1",
        ),
        (
            "eastmere-wrenfield-later",
            ("Eastmere Athletic", "EA"),
            ("Wrenfield Wanderers", "WW"),
            NOW - 25 * 60,
            EventStatus::Live,
            "Harbor Sports",
        ),
        (
            "thornwick-calderby",
            ("Thornwick United", "TU"),
            ("Calderby Rovers", "CR"),
            NOW - 50 * 60,
            EventStatus::Live,
            "Pinnacle Network",
        ),
        (
            "thornwick-west-halden",
            ("Thornwick United", "TU"),
            ("West Halden United", "WH"),
            NOW - 40 * 60,
            EventStatus::Live,
            "Crown Sports Main Event",
        ),
    ];
    let soccer_state = matches!(state, State::SportsSoccerOverlap);
    let (fixture, focused_team, focused_game, other_favorite) = if soccer_state {
        (
            soccer,
            ("Thornwick United", "TU"),
            "thornwick-calderby",
            ("Eastmere Athletic", "EA"),
        )
    } else {
        (
            standard,
            ("Northport", "NP"),
            "northport-lake",
            ("Bayview", "BV"),
        )
    };
    let focused_team = make_team(focused_team).key;
    if matches!(
        state,
        State::SportsOverlap | State::SportsFootballOverlap | State::SportsSoccerOverlap
    ) {
        snapshot.follows.teams = [focused_team.clone(), make_team(other_favorite).key].into();
    }
    for (id, home, away, start, status, channel) in fixture.into_iter().chain(rematch) {
        let key = EventKey(id.to_owned());
        let extent = interval(start, start + duration);
        let airing = if id == "northport-lake" && league.0 == "nba" {
            interval(start, start + 105 * 60)
        } else {
            extent
        };
        if id == "thornwick-calderby" {
            snapshot.fixture_events.insert(key.clone());
        }
        snapshot.events.push(Event {
            key: key.clone(),
            league: league.clone(),
            participants: vec![make_team(home), make_team(away)],
            interval: Some(extent),
            scores: (status == EventStatus::Live && league.0 == "nba").then_some([68, 64]),
            status,
        });
        snapshot.options.push(Choice {
            option: WatchOption {
                event: key,
                channel: Identity {
                    source: 1,
                    incarnation: "fixture".to_owned(),
                    channel: channel.to_owned(),
                },
                airing,
                revision: "fixture".to_owned(),
                name: channel.to_owned(),
                status: if soccer_state && id != "thornwick-calderby" {
                    WatchStatus::Possible
                } else {
                    WatchStatus::Confirmed
                },
            },
            source: "Fixture".to_owned(),
            in_schedule: true,
            start_over: status == EventStatus::Live,
            plays: 0,
            number: Some(100 + snapshot.options.len() as u32),
            listing: Some(format!("{}{listing_separator}{}", home.0, away.0)),
        });
    }
    if matches!(state, State::SportsOverlap) {
        snapshot.events.push(Event {
            key: EventKey("northport-pine".to_owned()),
            league: league.clone(),
            participants: vec![
                team(&league, ("Northport", "NP")),
                team(&league, ("Pine Ridge", "PR")),
            ],
            interval: Some(interval(NOW - 90 * 60, NOW - 65 * 60)),
            scores: None,
            status: EventStatus::Final,
        });
    }
    if matches!(state, State::SportsLogos) {
        snapshot.events.extend((0..2).map(|index| Event {
            key: EventKey(format!("unmatched-{index}")),
            league: league.clone(),
            participants: Vec::new(),
            interval: Some(interval(NOW, NOW + HOUR)),
            scores: None,
            status: EventStatus::Live,
        }));
    }
    if bye {
        // A saved team with no game this week, and its next game after it.
        let harbor = make_team(("Harbor City", "HC"));
        let key = EventKey("harbor-bayview".to_owned());
        let kickoff = interval(NOW + 8 * DAY, NOW + 8 * DAY + 3 * HOUR);
        snapshot.events.push(Event {
            key: key.clone(),
            league: league.clone(),
            participants: vec![harbor.clone(), make_team(("Bayview", "BV"))],
            interval: Some(kickoff),
            scores: None,
            status: EventStatus::Scheduled,
        });
        snapshot.options.push(Choice {
            option: WatchOption {
                event: key,
                channel: Identity {
                    source: 1,
                    incarnation: "fixture".to_owned(),
                    channel: "Arena 9".to_owned(),
                },
                airing: kickoff,
                revision: "fixture".to_owned(),
                name: "Arena 9".to_owned(),
                status: WatchStatus::Confirmed,
            },
            source: "Fixture".to_owned(),
            in_schedule: true,
            start_over: false,
            plays: 0,
            number: Some(109),
            listing: Some("Harbor City at Bayview".to_owned()),
        });
        let mut teams: Vec<Team> = snapshot
            .events
            .iter()
            .flat_map(|event| event.participants.iter().cloned())
            .collect();
        teams.dedup_by(|a, b| a.key == b.key);
        snapshot.directory = [(league.clone(), teams)].into();
        snapshot.follows.teams = [harbor.key].into();
    }
    if matches!(state, State::SportsDetails) {
        snapshot.broadcast_networks.insert(
            EventKey(focused_game.into()),
            "Arena Sports · City TV".into(),
        );
    }
    if matches!(
        state,
        State::SportsTeamChannels | State::SportsPreferredChannel
    ) {
        for (i, team) in snapshot
            .events
            .iter()
            .flat_map(|event| &event.participants)
            .enumerate()
        {
            let channel = Identity {
                source: 1,
                incarnation: "generated".into(),
                channel: format!("demo-{i}"),
            };
            snapshot
                .detected_channels
                .insert(team.key.clone(), channel.clone());
            snapshot.team_feeds.push(iptv_runtime::sports::TeamFeed {
                channel,
                name: format!("Arena {}", i + 1),
                source: "Generated".into(),
                team: Some(team.key.clone()),
            });
        }
    }
    store.publish(Some(snapshot));
    store.show(true);
    if matches!(state, State::SportsScores) {
        store.control(SportsControl::Scores);
    }
    store.select_group(GroupKey::League(league.clone()));
    store.focus_event(
        Some(&RowKey::Team(focused_team.clone())),
        &EventKey(focused_game.to_owned()),
    );
    if matches!(state, State::SportsDetails) {
        store.key(Action::ShowMenu);
    }
    if matches!(state, State::SportsPreferredChannel) {
        menu.open_sports(
            iptv_presentation::sports::Panel::PreferredChannel {
                team: focused_team,
                page: 0,
            },
            false,
        );
    }
    if matches!(state, State::SportsTeamChannels) {
        menu.open_sports(
            iptv_presentation::sports::Panel::TeamChannels(league),
            false,
        );
    }
    for (key, action) in [
        ("left", Action::MoveLeft),
        ("right", Action::MoveRight),
        ("up", Action::MoveUp),
        ("down", Action::MoveDown),
        ("home", Action::JumpToNow),
        ("escape", Action::Back),
        ("enter", Action::Select),
        ("m", Action::ShowMenu),
    ] {
        on_key(key, move |_| {
            if menu.is_menu_open() {
                menu.key_menu(action);
            } else {
                store.key(action);
            }
        });
    }
    effect(move || {
        menu.track_sports();
        untracked(|| menu.sync_rows());
    });
    let sports_layer = sports_view::layer(
        store,
        kit,
        touch,
        Preview {
            layout: || crate::guide::panels::guide_header_for(crate::kit::scale::text_factor()),
            playing: || true,
            label: || "Arena 1".to_owned(),
            fixture: Some(
                format!(
                    "data:image/webp;base64,{}",
                    base64::engine::general_purpose::STANDARD
                        .encode(include_bytes!("fixtures/arena.webp"))
                )
                .into(),
            ),
        },
        || false,
    );
    view()
        .absolute()
        .inset_0()
        .child(sports_layer)
        .child(menu_view::layer(
            menu,
            kit,
            touch,
            || false,
            || false,
            || false,
            || 8.0,
        ))
}

fn generated_logo(team: &TeamKey) -> Option<ImageSrc> {
    let northport = match team.0.as_str() {
        "nba/northport" => true,
        "nba/lake city" => false,
        "nba/east bay" => return Some("asset:/generated/missing-team-logo.png".into()),
        _ => return None,
    };
    let color = if northport {
        [129, 201, 255, 255]
    } else {
        [121, 217, 184, 255]
    };
    let mut pixels = Vec::with_capacity(32 * 32 * 4);
    for y in 0_i32..32 {
        for x in 0_i32..32 {
            let filled = if northport {
                (5..27).contains(&y)
                    && (x - 16).abs() <= (y - 2) / 2
                    && (x - 16).abs() >= (y - 10) / 2
            } else {
                (5..27).contains(&x) && (8..24).contains(&y) && (y - x / 4).rem_euclid(8) < 4
            };
            pixels.extend(if filled { color } else { [0; 4] });
        }
    }
    Some(ImageSrc::rgba(32, 32, pixels))
}

fn interval(start: i64, end: i64) -> Interval {
    Interval::new(start, end).expect("fixed fixture schedule is ordered")
}

fn team(league: &LeagueKey, (name, initials): (&str, &str)) -> Team {
    let name_key = name.to_lowercase();
    let key = if league.0 == "nfl" {
        format!("nfl:{}", name_key.replace(' ', "-"))
    } else {
        format!("{}/{name_key}", league.0)
    };
    Team {
        key: TeamKey(key),
        name: name.to_owned(),
        initials: initials.to_owned(),
        short_name: None,
    }
}
