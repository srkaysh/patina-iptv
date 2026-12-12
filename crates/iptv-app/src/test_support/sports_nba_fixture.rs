//! Dense, synthetic NBA schedule and the corresponding local lineup.

use std::fmt::Write as _;

use iptv_core::sports::{
    Event, EventKey, EventStatus, FixtureRef, Interval, LeagueKey, Team, TeamKey,
};
use iptv_runtime::sports::fixtures::{FixtureRecord, Role};

const MINUTE: i64 = 60;
const DAY: i64 = 24 * 60 * MINUTE;

type Club = (&'static str, &'static str, &'static str);

const NORTHPORT: Club = ("northport", "Northport", "NP");
const LAKE_CITY: Club = ("lake-city", "Lake City", "LC");
const BAYVIEW: Club = ("bayview", "Bayview", "BV");
const GLIMMERS: Club = ("briar-glimmers", "Briar Harbor Glimmers", "BHG");

struct Game {
    id: &'static str,
    clubs: [Club; 2],
    /// Tip-off offset in minutes from the clock at 19:15 UTC.
    tip: i64,
}

const LIVE: [Game; 11] = [
    Game {
        id: "northport",
        clubs: [NORTHPORT, LAKE_CITY],
        tip: -45,
    },
    Game {
        id: "east-bay",
        clubs: [
            ("east-bay", "East Bay", "EB"),
            ("red-valley", "Red Valley", "RV"),
        ],
        tip: -25,
    },
    Game {
        id: "summit",
        clubs: [("summit", "Summit", "SU"), ("milltown", "Milltown", "MT")],
        tip: -10,
    },
    Game {
        id: "overtime",
        clubs: [
            (
                "silver-junction",
                "Silver Junction Metro Thunderbirds",
                "SJT",
            ),
            ("outer-banks", "Outer Banks Lighthouses", "OBL"),
        ],
        tip: -150,
    },
    Game {
        id: "copper-glen",
        clubs: [
            ("copper-glen", "Copper Glen Kestrels", "CGK"),
            ("spring-bend", "Spring Bend Archers", "SBA"),
        ],
        tip: -35,
    },
    Game {
        id: "fern-point",
        clubs: [
            ("fern-point", "Fern Point Foxes", "FPF"),
            ("maple-dunes", "Maple Dunes Rovers", "MDR"),
        ],
        tip: -35,
    },
    Game {
        id: "stone-creek",
        clubs: [
            ("stone-creek", "Stone Creek Navigators", "SCN"),
            ("sage-springs", "Sage Springs Arrows", "SSA"),
        ],
        tip: -30,
    },
    Game {
        id: "pine-bluff",
        clubs: [
            ("pine-bluff", "Pine Bluff Lanterns", "PBL"),
            ("sunset-reef", "Sunset Reef Comets", "SRC"),
        ],
        tip: -30,
    },
    Game {
        id: "winter-falls",
        clubs: [
            ("winter-falls", "Winter Falls Owls", "WFO"),
            ("aspen-mesa", "Aspen Mesa Pilots", "AMP"),
        ],
        tip: -15,
    },
    Game {
        id: "iron-hollow",
        clubs: [
            ("iron-hollow", "Iron Hollow Falcons", "IHF"),
            ("opal-ridge", "Opal Ridge Drifters", "ORD"),
        ],
        tip: -15,
    },
    Game {
        id: "cedar-ridge",
        clubs: [
            ("cedar-ridge", "Cedar Ridge Kites", "CRK"),
            ("moss-hills", "Moss Hills Pioneers", "MHP"),
        ],
        tip: -5,
    },
];

const MORE: [(Game, EventStatus, Option<[u16; 2]>); 5] = [
    (
        Game {
            id: "northport-tomorrow",
            clubs: [GLIMMERS, NORTHPORT],
            tip: 1_370,
        },
        EventStatus::Scheduled,
        None,
    ),
    (
        Game {
            id: "bayview-tomorrow",
            clubs: [LAKE_CITY, BAYVIEW],
            tip: 1_370,
        },
        EventStatus::Scheduled,
        None,
    ),
    (
        Game {
            id: "postponed",
            clubs: [
                ("clover-cove", "Clover Cove Narwhals", "CCN"),
                ("quartz-bluff", "Quartz Bluff Climbers", "QBC"),
            ],
            tip: 30,
        },
        EventStatus::Postponed,
        None,
    ),
    (
        Game {
            id: "harvest-final",
            clubs: [
                ("harvest-bay", "Harvest Bay Meteors", "HBM"),
                ("marble-vale", "Marble Vale Herons", "MVH"),
            ],
            tip: -245,
        },
        EventStatus::Final,
        Some([108, 99]),
    ),
    (
        Game {
            id: "juniper-final",
            clubs: [
                ("juniper-ridge", "Juniper Ridge Egrets", "JRE"),
                ("lilac-shore", "Lilac Shore Ravens", "LSR"),
            ],
            tip: -225,
        },
        EventStatus::Final,
        Some([91, 87]),
    ),
];

fn record(game: &Game, now: i64, status: EventStatus, scores: Option<[u16; 2]>) -> FixtureRecord {
    let start = now + game.tip * MINUTE;
    FixtureRecord {
        identity: FixtureRef {
            provider: "espn".into(),
            sport: "basketball".into(),
            league: "nba".into(),
            event: format!("generated-{}", game.id),
        },
        event: Event {
            key: EventKey(format!("generated/nba/{}", game.id)),
            league: LeagueKey("nba".into()),
            participants: game
                .clubs
                .map(|(slug, name, initials)| Team {
                    key: TeamKey(format!("nba:{slug}")),
                    name: name.into(),
                    initials: initials.into(),
                    short_name: None,
                })
                .into(),
            interval: Interval::new(start, start + 120 * MINUTE),
            status,
            scores,
        },
        matchup_names: Vec::new(),
        matchup_abbreviations: Vec::new(),
        event_label: None,
        roles: vec![Role::Away, Role::Home],
        season: None,
        edition: None,
        broadcasts: Vec::new(),
        logos: Vec::new(),
        directory_logos: Vec::new(),
        completed_at: None,
    }
}

pub(super) fn records(now: i64) -> Vec<FixtureRecord> {
    let today = now.div_euclid(DAY) * DAY;
    let at_1915 = today + (19 * 60 + 15) * MINUTE;
    LIVE.iter()
        .map(|game| record(game, at_1915, EventStatus::Live, None))
        .chain(
            MORE.iter()
                .map(|(game, status, scores)| record(game, at_1915, *status, *scores)),
        )
        .collect()
}

fn programme(xml: &mut String, channel: usize, title: &str, start: i64, end: i64, category: &str) {
    let start = iptv_epg::format_xmltv_time(start);
    let end = iptv_epg::format_xmltv_time(end);
    let live = if category == "NBA" && !title.ends_with("(R)") {
        "<live/>"
    } else {
        ""
    };
    write!(
        xml,
        "<programme channel=\"nba-{channel}\" start=\"{start}\" stop=\"{end}\">\
         <title>{title}</title><category>{category}</category>{live}</programme>"
    )
    .unwrap();
}

/// Playlist and XMLTV for the native NBA app scenarios, with regional feeds deep in the lineup.
pub fn generated_nba_lineup(now: i64, stream: impl Fn(usize) -> String) -> (String, String) {
    let mut playlist = String::from("#EXTM3U\n");
    let mut xml = String::from("<tv>");
    for channel in 0..300 {
        let (name, group) = match channel {
            0 => ("Local A".to_owned(), "Generated"),
            267 => ("Northport Regional HD".to_owned(), "Regional"),
            268..=271 => (format!("Northport Multifeed {channel} HD"), "Regional"),
            272 => ("East Bay Metro HD".to_owned(), "Regional"),
            273 => ("Red Valley Regional HD".to_owned(), "Regional"),
            274 => ("Summit Valley Regional HD".to_owned(), "Regional"),
            275 => (
                "Silver Junction Metropolitan Community Sports HD".to_owned(),
                "Regional",
            ),
            276..=282 => (format!("Regional Court {channel} HD"), "Regional"),
            283 => ("Northport Encore HD".to_owned(), "Regional"),
            _ => (format!("Generated Local {channel:03}"), "Generated"),
        };
        let archive = if (267..=271).contains(&channel) {
            " catchup=\"shift\" catchup-days=\"2\""
        } else {
            ""
        };
        writeln!(
            playlist,
            "#EXTINF:-1 tvg-id=\"nba-{channel}\" group-title=\"{group}\"{archive},{name}\n{}",
            stream(channel)
        )
        .unwrap();
        if channel == 0 || (267..=283).contains(&channel) {
            write!(
                xml,
                "<channel id=\"nba-{channel}\"><display-name>{name}</display-name></channel>"
            )
            .unwrap();
        }
    }
    programme(
        &mut xml,
        0,
        "Generated Evening News",
        now - 60 * MINUTE,
        now + 60 * MINUTE,
        "News",
    );
    for (index, game) in LIVE.iter().enumerate() {
        let [(_, away, _), (_, home, _)] = game.clubs;
        let start = now + game.tip * MINUTE;
        let title = format!("LIVE NBA: {away} at {home}");
        let end = if index == 3 {
            now + 20 * MINUTE
        } else {
            start + 140 * MINUTE
        };
        match index {
            0 => {
                for channel in 267..=271 {
                    programme(&mut xml, channel, &title, start, end, "NBA");
                }
                programme(
                    &mut xml,
                    283,
                    "NBA: Northport at Lake City replay (R)",
                    start,
                    end,
                    "NBA",
                );
            }
            1 => {
                programme(&mut xml, 272, &title, start - 20 * MINUTE, end, "NBA");
                programme(&mut xml, 273, &title, start, end, "NBA");
            }
            2 => programme(&mut xml, 274, "NBA Basketball", start, end, "NBA"),
            _ => programme(&mut xml, 272 + index, &title, start, end, "NBA"),
        }
    }
    programme(
        &mut xml,
        275,
        "Silver Junction Postgame",
        now + 10 * MINUTE,
        now + 50 * MINUTE,
        "Sports",
    );
    let tomorrow = now + MORE[0].0.tip * MINUTE;
    programme(
        &mut xml,
        267,
        "NBA: Briar Harbor Glimmers at Northport",
        tomorrow,
        tomorrow + 140 * MINUTE,
        "NBA",
    );
    xml.push_str("</tv>");
    (playlist, xml)
}
