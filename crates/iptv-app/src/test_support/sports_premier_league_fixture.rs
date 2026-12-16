//! Shared fictional Premier League schedule and guide for headless journeys.

use std::fmt::Write as _;
use std::sync::{
    Arc, LazyLock, OnceLock,
    atomic::{AtomicI64, AtomicUsize, Ordering},
};
use std::time::Duration;

use iptv_core::sports::{
    Event, EventKey, EventStatus, FixtureRef, Interval, LeagueKey, Team, TeamKey, VenueRole,
    leagues::EmptyRows,
};
use iptv_import::CancelToken;
use iptv_runtime::network::NetFuture;
use iptv_runtime::sports::fixtures::{
    FixtureBatch, FixtureCoverage, FixtureError, FixtureProvider, FixtureRecord, FixtureWindow,
    SyntheticProvider,
};

const LEAGUE: &str = "premier-league";
const LEAGUE_NAME: &str = "Premier League";
const MINUTE: i64 = 60;
const DAY_MINUTES: i64 = 24 * 60;
const CHANNEL_COUNT: usize = 300;
/// How long the cache lets the controlled provider hold a request. The test
/// ends it by releasing or canceling it, so this only has to outlast the test.
const HELD_REQUEST_LIMIT: Duration = Duration::from_secs(600);

/// Selects matching fixture records, guide airings and archive capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PremierLeagueScenario {
    /// The `pl` matchday, including the moved fixture and the cup listing.
    Matchday,
    /// Matchday with a fictional cup and a saved club's next kickoff after replay expiry.
    ClubRows,
    /// The matchday with an early live archive and candidate-only finished archive.
    Playing,
    /// The `pl-break` schedule, complete with the next fixture in 12 days.
    Break,
    /// The same break with partial coverage, which cannot certify an absence.
    BreakPartial,
    /// A partial slate with another club's match and no Thornwick United fixture.
    BreakPartialMissing,
    /// The `pl-break-long` schedule with every next fixture outside two weeks.
    BreakLong,
    /// The `pl-messy` matchday, with long channel names and five verified feeds.
    Messy,
}

impl PremierLeagueScenario {
    /// Value for the app's `PATINA_TEST_SPORTS_FIXTURES` switch.
    pub fn fixture_name(self) -> &'static str {
        match self {
            Self::Matchday => "pl",
            Self::ClubRows => "pl-club-rows",
            Self::Playing => "pl-playing",
            Self::Break => "pl-break",
            Self::BreakPartial => "pl-break-partial",
            Self::BreakPartialMissing => "pl-break-partial-missing",
            Self::BreakLong => "pl-break-long",
            Self::Messy => "pl-messy",
        }
    }

    pub(super) fn from_fixture_name(name: &str) -> Option<Self> {
        [
            Self::Matchday,
            Self::ClubRows,
            Self::Playing,
            Self::Break,
            Self::BreakPartial,
            Self::BreakPartialMissing,
            Self::BreakLong,
            Self::Messy,
        ]
        .into_iter()
        .find(|scenario| scenario.fixture_name() == name)
    }

    /// Kick-off for the main matchday slot, relative to the manual test clock.
    pub fn kickoff(self, now: i64) -> i64 {
        let lead = if self == Self::Messy { 38 } else { 50 };
        (now.div_euclid(MINUTE) - lead) * MINUTE
    }

    fn is_break(self) -> bool {
        matches!(
            self,
            Self::Break | Self::BreakPartial | Self::BreakPartialMissing | Self::BreakLong
        )
    }

    pub(super) fn provider(self, now: i64) -> SyntheticProvider {
        let coverage = if matches!(self, Self::BreakPartial | Self::BreakPartialMissing) {
            FixtureCoverage::Partial
        } else {
            FixtureCoverage::Complete
        };
        SyntheticProvider::new(records(self, now), coverage)
    }
}

// Each headless journey opts into an isolated process and owns this latch.
static REQUESTS: AtomicUsize = AtomicUsize::new(0);
static RESPONSE: LazyLock<tokio::sync::watch::Sender<Option<bool>>> =
    LazyLock::new(|| tokio::sync::watch::channel(None).0);

/// Number of requests to the controlled synthetic provider in this process.
pub fn premier_league_fixture_requests() -> usize {
    REQUESTS.load(Ordering::SeqCst)
}

/// Releases pending synthetic requests with the slate or a transport error.
pub fn release_premier_league_fixtures(available: bool) {
    RESPONSE.send_replace(Some(available));
}

pub(super) fn fixture_provider(
    scenario: PremierLeagueScenario,
    now: i64,
) -> Arc<dyn FixtureProvider> {
    if scenario == PremierLeagueScenario::ClubRows {
        return Arc::new(ClubRowsProvider(*CLUB_DATE.get_or_init(|| now)));
    }
    // Keep the partial schedule's kickoff fixed when a journey relaunches.
    let now = if scenario == PremierLeagueScenario::BreakPartial {
        *PARTIAL_BREAK_DATE.get_or_init(|| now)
    } else {
        now
    };
    let provider = scenario.provider(now);
    if std::env::var_os("PATINA_TEST_PL_HUB_CONTROL").is_some() {
        Arc::new(ControlledProvider(provider))
    } else {
        Arc::new(provider)
    }
}

static CLUB_DATE: OnceLock<i64> = OnceLock::new();
static PARTIAL_BREAK_DATE: OnceLock<i64> = OnceLock::new();
static MOVED_BY: AtomicI64 = AtomicI64::new(0);
const DATE_REMOVED: i64 = i64::MIN;
const ORIGINAL_DATE_RETAINED: i64 = i64::MIN + 1;

/// Moves the saved club's fixture in the synthetic club-row scenario.
pub fn move_generated_club_fixture(seconds: Option<i64>) {
    MOVED_BY.store(seconds.unwrap_or(DATE_REMOVED), Ordering::SeqCst);
}

/// Postpones the saved club's fixture while the schedule retains its old kickoff.
pub fn postpone_generated_club_fixture() {
    MOVED_BY.store(ORIGINAL_DATE_RETAINED, Ordering::SeqCst);
}

struct ClubRowsProvider(i64);

impl FixtureProvider for ClubRowsProvider {
    fn leagues(&self) -> Vec<LeagueKey> {
        vec![LeagueKey(LEAGUE.to_owned())]
    }

    fn fixtures(
        &self,
        window: FixtureWindow,
        cancel: CancelToken,
    ) -> NetFuture<'_, Result<FixtureBatch, FixtureError>> {
        Box::pin(async move {
            let mut records = records(PremierLeagueScenario::ClubRows, self.0);
            if std::env::var_os("PATINA_TEST_PL_ABANDONED").is_some() {
                apply_abandoned_scoreboard(&mut records);
            }
            let moved_by = MOVED_BY.load(Ordering::SeqCst);
            if let Some(record) = records
                .iter_mut()
                .find(|record| record.event.key.0 == "generated/pl/moved")
            {
                if matches!(moved_by, DATE_REMOVED | ORIGINAL_DATE_RETAINED) {
                    if moved_by == DATE_REMOVED {
                        record.event.interval = None;
                    }
                    record.event.status = Postponed;
                } else {
                    record.event.interval = record.event.interval.and_then(|game| {
                        Interval::new(
                            game.start().saturating_add(moved_by),
                            game.end().saturating_add(moved_by),
                        )
                    });
                }
            }
            SyntheticProvider::new(records, FixtureCoverage::Complete)
                .fixtures(window, cancel)
                .await
        })
    }
}

// Preserve the generated club and fixture keys so the usual guide and follows
// are exercised with the provider parser's actual status and score.
fn apply_abandoned_scoreboard(records: &mut [FixtureRecord]) {
    let record = records
        .iter_mut()
        .find(|record| record.event.key.0 == "generated/pl/abbotsleigh")
        .expect("the synthetic Abbotsleigh fixture");
    let interval = record.event.interval.expect("the scheduled kickoff");
    let xmltv = iptv_epg::format_xmltv_time(interval.start());
    let date = format!(
        "{}-{}-{}T{}:{}:{}Z",
        &xmltv[..4],
        &xmltv[4..6],
        &xmltv[6..8],
        &xmltv[8..10],
        &xmltv[10..12],
        &xmltv[12..14],
    );
    let board = serde_json::json!({"events": [{
        "id": "abandoned",
        "date": date,
        "status": {"type": {"name": "STATUS_ABANDONED", "state": "post", "completed": true}},
        "competitions": [{
            "id": "abandoned",
            "competitors": [
                {"homeAway": "home", "score": 2, "team": {"id": "abb", "displayName": "Abbotsleigh"}},
                {"homeAway": "away", "score": 1, "team": {"id": "kpr", "displayName": "Kestrel Park Rangers"}}
            ]
        }]
    }]});
    let window = FixtureWindow::new(record.event.league.clone(), interval).unwrap();
    let batch =
        iptv_runtime::sports::fixtures::parse_scoreboard(board.to_string().as_bytes(), &window)
            .unwrap();
    record.event.status = batch.records[0].event.status;
    record.event.scores = batch.records[0].event.scores;
}

struct ControlledProvider(SyntheticProvider);

impl FixtureProvider for ControlledProvider {
    fn leagues(&self) -> Vec<LeagueKey> {
        self.0.leagues()
    }

    /// The test holds a request until it releases it, and the startup it waits
    /// through first can outlast the cache's own limit on a loaded runner.
    fn request_deadline(&self) -> Duration {
        HELD_REQUEST_LIMIT
    }

    fn fixtures(
        &self,
        window: FixtureWindow,
        cancel: CancelToken,
    ) -> NetFuture<'_, Result<FixtureBatch, FixtureError>> {
        Box::pin(async move {
            REQUESTS.fetch_add(1, Ordering::SeqCst);
            let mut response = RESPONSE.subscribe();
            let available = tokio::select! {
                _ = cancel.canceled() => return Err(FixtureError::Canceled),
                value = response.wait_for(Option::is_some) => value.ok().and_then(|value| *value),
            };
            if available == Some(true) {
                self.0.fixtures(window, cancel).await
            } else {
                Err(FixtureError::Transport)
            }
        })
    }
}

/// The saved-team key for a fixture club, such as THU or WHU.
pub fn premier_league_team_key(code: &str) -> Option<TeamKey> {
    teams()
        .into_iter()
        .find(|team| team.initials == code)
        .map(|team| team.key)
}

fn teams() -> Vec<Team> {
    iptv_runtime::sports::listed_teams(&LeagueKey(LEAGUE.into()), EmptyRows::AllTeams)
}

fn club(teams: &[Team], code: &str) -> Team {
    teams
        .iter()
        .find(|team| team.initials == code)
        .unwrap_or_else(|| panic!("missing synthetic team {code}"))
        .clone()
}

struct Game {
    id: &'static str,
    clubs: [&'static str; 2],
    offset: i64,
    status: EventStatus,
    scores: Option<[u16; 2]>,
}

impl Game {
    const fn new(
        id: &'static str,
        clubs: [&'static str; 2],
        offset: i64,
        status: EventStatus,
        scores: Option<[u16; 2]>,
    ) -> Self {
        Self {
            id,
            clubs,
            offset,
            status,
            scores,
        }
    }

    fn record(&self, teams: &[Team], slot: i64) -> FixtureRecord {
        let start = slot + self.offset * MINUTE;
        FixtureRecord {
            identity: FixtureRef {
                provider: "espn".into(),
                sport: "soccer".into(),
                league: LEAGUE.into(),
                event: format!("generated-pl-{}", self.id),
            },
            event: Event {
                key: EventKey(format!("generated/pl/{}", self.id)),
                league: LeagueKey(LEAGUE.into()),
                participants: self.clubs.map(|code| club(teams, code)).into(),
                interval: Interval::new(start, start + 120 * MINUTE),
                status: self.status,
                scores: self.scores,
            },
            matchup_names: Vec::new(),
            matchup_abbreviations: Vec::new(),
            event_label: None,
            roles: vec![VenueRole::Home, VenueRole::Away],
            season: None,
            edition: None,
            broadcasts: Vec::new(),
            logos: Vec::new(),
            directory_logos: Vec::new(),
            completed_at: None,
        }
    }
}

use EventStatus::{Final, Live, Postponed, Scheduled};

const MATCHDAY: &[Game] = &[
    Game::new("thornwick", ["THU", "CAL"], 0, Live, Some([1, 0])),
    Game::new("eastmere", ["EAS", "WRE"], 0, Live, Some([0, 0])),
    Game::new("dunmoor", ["DUN", "NOR"], 0, Live, Some([2, 2])),
    Game::new("unlisted", ["RIV", "BAR"], 20, Live, Some([0, 1])),
    Game::new("saltmarsh", ["SAL", "THC"], 150, Scheduled, None),
    Game::new("abbotsleigh", ["ABB", "KPR"], -150, Final, Some([1, 1])),
    Game::new("saint-aldwyn", ["SAA", "SAR"], -150, Final, None),
    Game::new("moved", ["FHA", "WHU"], 9 * DAY_MINUTES, Scheduled, None),
];

const MESSY: &[Game] = &[
    Game::new("thornwick", ["THU", "CAL"], 0, Live, Some([1, 0])),
    Game::new("eastmere", ["EAS", "WRE"], 0, Live, Some([0, 0])),
    Game::new("dunmoor", ["DUN", "NOR"], 0, Live, Some([2, 2])),
    Game::new("riverhall", ["RIV", "BAR"], 0, Live, Some([0, 1])),
    Game::new("overrun", ["CAS", "LAN"], -97, Live, Some([2, 1])),
    Game::new("waterside", ["WAT", "MEW"], -97, Final, Some([1, 1])),
    Game::new("abbotsleigh", ["ABB", "KPR"], -187, Final, Some([0, 0])),
    Game::new("saint-aldwyn", ["SAA", "SAR"], -187, Final, Some([4, 4])),
    Game::new("score-unavailable", ["FHA", "SAL"], -165, Final, None),
    Game::new("saltmarsh", ["SAL", "THC"], 158, Scheduled, None),
    Game::new("postponed", ["WAT", "WHU"], 158, Postponed, None),
    Game::new("moved", ["FHA", "WHU"], 9 * DAY_MINUTES, Scheduled, None),
];

const MIDWEEK: [[&str; 2]; 6] = [
    ["CAL", "EAS"],
    ["THU", "THC"],
    ["SAA", "DUN"],
    ["SAR", "NOR"],
    ["RIV", "WAT"],
    ["MEW", "ABB"],
];

const BREAK_MATCHES: [[&str; 2]; 10] = [
    ["THU", "CAL"],
    ["THC", "SAL"],
    ["WHU", "FHA"],
    ["DUN", "NOR"],
    ["EAS", "WRE"],
    ["ABB", "KPR"],
    ["SAA", "SAR"],
    ["RIV", "BAR"],
    ["CAS", "LAN"],
    ["WAT", "MEW"],
];

fn records(scenario: PremierLeagueScenario, now: i64) -> Vec<FixtureRecord> {
    let teams = teams();
    let slot = scenario.kickoff(now);
    if scenario.is_break() {
        let days = match scenario {
            PremierLeagueScenario::BreakLong => 16,
            PremierLeagueScenario::BreakPartialMissing => 2,
            _ => 12,
        };
        let now = now.div_euclid(MINUTE) * MINUTE;
        return BREAK_MATCHES
            .iter()
            .filter(|clubs| {
                scenario != PremierLeagueScenario::BreakPartialMissing || !clubs.contains(&"THU")
            })
            .map(|&clubs| {
                Game::new(clubs[0], clubs, days * DAY_MINUTES, Scheduled, None).record(&teams, now)
            })
            .collect();
    }
    let slate = if scenario == PremierLeagueScenario::Messy {
        MESSY
    } else {
        MATCHDAY
    };
    let mut records: Vec<_> = slate.iter().map(|game| game.record(&teams, slot)).collect();
    if scenario == PremierLeagueScenario::ClubRows {
        records.push(
            Game::new(
                "next-abbotsleigh",
                ["ABB", "RIV"],
                3 * DAY_MINUTES,
                Scheduled,
                None,
            )
            .record(&teams, slot),
        );
    }
    if scenario == PremierLeagueScenario::Playing {
        records.retain(|record| {
            !matches!(
                record.event.key.0.as_str(),
                "generated/pl/unlisted" | "generated/pl/saint-aldwyn"
            )
        });
        records.push(Game::new("early", ["RIV", "BAR"], 45, Live, None).record(&teams, slot));
        records.push(
            Game::new("score-unavailable", ["FHA", "SAL"], -150, Final, None).record(&teams, slot),
        );
    }
    if scenario == PremierLeagueScenario::Messy {
        records.extend(MIDWEEK.iter().map(|&clubs| {
            Game::new(clubs[1], clubs, 3 * DAY_MINUTES + 240, Scheduled, None).record(&teams, slot)
        }));
    }
    records
}

struct Station {
    index: usize,
    id: &'static str,
    name: &'static str,
    decorated: Option<&'static str>,
    archive: bool,
}

const STATIONS: &[Station] = &[
    Station {
        index: 267,
        id: "crown-main",
        name: "Crown Sports Main Event",
        decorated: Some("Crown Sports Main Event International Football HD"),
        archive: true,
    },
    Station {
        index: 268,
        id: "crown-football",
        name: "Crown Sports Football",
        decorated: None,
        archive: false,
    },
    Station {
        index: 269,
        id: "crown-plus",
        name: "Crown Sports Football +1",
        decorated: None,
        archive: false,
    },
    Station {
        index: 270,
        id: "meridian-1",
        name: "Meridian Sport 1",
        decorated: None,
        archive: true,
    },
    Station {
        index: 271,
        id: "meridian-2",
        name: "Meridian Sport 2",
        decorated: Some("Meridian Sports International Football Replay and Highlights"),
        archive: false,
    },
    Station {
        index: 272,
        id: "extra-1",
        name: "Matchday Extra 1",
        decorated: None,
        archive: false,
    },
    Station {
        index: 273,
        id: "extra-2",
        name: "Matchday Extra 2",
        decorated: None,
        archive: false,
    },
    Station {
        index: 274,
        id: "extra-3",
        name: "Matchday Extra 3",
        decorated: None,
        archive: false,
    },
    Station {
        index: 275,
        id: "extra-4",
        name: "Matchday Extra 4",
        decorated: Some("Matchday Extra 4 International Football Multifeed 4K"),
        archive: false,
    },
    Station {
        index: 276,
        id: "pinnacle",
        name: "Pinnacle Network",
        decorated: Some("Pinnacle Network International Football Main Event HD Multi-Audio"),
        archive: false,
    },
    Station {
        index: 277,
        id: "harbor",
        name: "Harbor Sports",
        decorated: Some("Harbor Sports International Football Premier Match Centre 4K"),
        archive: false,
    },
    Station {
        index: 278,
        id: "harbor-2",
        name: "Harbor Sports 2",
        decorated: None,
        archive: false,
    },
    Station {
        index: 279,
        id: "extra-5",
        name: "Matchday Extra 5",
        decorated: Some("Matchday Extra 5 International Football Regional Studio HD"),
        archive: false,
    },
    Station {
        index: 280,
        id: "meridian-3",
        name: "Meridian Sport 3",
        decorated: None,
        archive: true,
    },
    Station {
        index: 281,
        id: "quarry",
        name: "Quarry Sports",
        decorated: None,
        archive: false,
    },
];

fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn programme(
    xml: &mut String,
    id: &str,
    title: &str,
    window: Interval,
    category: &str,
    live: bool,
) {
    let start = iptv_epg::format_xmltv_time(window.start());
    let stop = iptv_epg::format_xmltv_time(window.end());
    let title = xml_text(title);
    let live = if live { "<live/>" } else { "" };
    write!(
        xml,
        "<programme channel=\"{id}\" start=\"{start}\" stop=\"{stop}\">\
         <title>{title}</title><category>{category}</category>{live}</programme>"
    )
    .expect("write fixture XML");
}

fn fixtures_in_guide(xml: &mut String, scenario: PremierLeagueScenario, slot: i64, teams: &[Team]) {
    let mut listing = |channel: &str, title: &str, start, stop, category: &str, live| {
        let window = Interval::new(slot + start * MINUTE, slot + stop * MINUTE)
            .expect("positive fixture programme duration");
        programme(xml, channel, title, window, category, live);
    };
    if scenario.is_break() {
        for channel in ["crown-main", "crown-football", "meridian-1", "meridian-2"] {
            listing(
                channel,
                "International Football: Norland v Estmark",
                0,
                120,
                "Sports",
                true,
            );
        }
        listing(
            "crown-plus",
            "International Football: Norland v Estmark",
            60,
            180,
            "Sports",
            false,
        );
        listing(
            "meridian-2",
            "Premier League Classics",
            120,
            240,
            LEAGUE_NAME,
            false,
        );
        return;
    }
    for (start, stop, title, category) in [
        (-90, -60, "Darts: 6-4 Classic", "Sports"),
        (-60, -30, "Review 12-12", "News"),
        (-30, 0, "News at 10-30", "News"),
    ] {
        listing("quarry", title, start, stop, category, false);
    }
    for (channel, start, title) in [
        (
            "crown-main",
            -60,
            "Live: Premier League: Thornwick Utd v Calderby",
        ),
        (
            "pinnacle",
            0,
            "Premier League: Thornwick United v Calderby Rovers",
        ),
    ] {
        listing(channel, title, start, 120, LEAGUE_NAME, true);
    }
    listing(
        "extra-1",
        "Premier League: Eastmere v Wrens",
        if scenario == PremierLeagueScenario::Messy {
            -45
        } else {
            0
        },
        120,
        LEAGUE_NAME,
        true,
    );
    listing(
        "extra-2",
        "Live Premier League Football",
        0,
        120,
        LEAGUE_NAME,
        true,
    );
    listing(
        if scenario == PremierLeagueScenario::Messy {
            "meridian-3"
        } else {
            "harbor"
        },
        "Premier League: Dunmoor Forest v Northaven City",
        -75,
        120,
        LEAGUE_NAME,
        true,
    );
    let (title, cup) = if scenario == PremierLeagueScenario::ClubRows {
        (
            "County Shield: West Halden United v Pennyford Town",
            "County Shield",
        )
    } else {
        ("FA Cup: West Halden United v Pennyford Town", "FA Cup")
    };
    listing("meridian-2", title, 0, 120, cup, true);
    if scenario == PremierLeagueScenario::ClubRows {
        listing("meridian-3", title, 5, 125, cup, true);
    }
    listing(
        "crown-football",
        "Live: Saltmarsh Town v Thornwick City",
        120,
        278,
        LEAGUE_NAME,
        true,
    );
    listing(
        "crown-plus",
        "Saltmarsh Town v Thornwick City",
        180,
        338,
        LEAGUE_NAME,
        false,
    );
    if matches!(
        scenario,
        PremierLeagueScenario::Matchday
            | PremierLeagueScenario::ClubRows
            | PremierLeagueScenario::Playing
    ) {
        listing(
            "meridian-1",
            "Premier League: Abbotsleigh v KPR",
            -150,
            -30,
            LEAGUE_NAME,
            true,
        );
        if scenario == PremierLeagueScenario::Playing {
            listing(
                "meridian-3",
                "Premier League: Fenwick & Holme Albion v Saltmarsh Town",
                -225,
                -30,
                LEAGUE_NAME,
                true,
            );
            listing(
                "meridian-3",
                "Premier League: Riverhall Borough v Barrowfen Mariners",
                45,
                165,
                LEAGUE_NAME,
                true,
            );
        } else {
            listing(
                "meridian-2",
                "Premier League: Saint Aldwyn's International Athletic v Saint Aldwyn's International Rovers",
                -150,
                -30,
                LEAGUE_NAME,
                true,
            );
        }
        listing(
            "meridian-2",
            "Premier League Replay: Abbotsleigh v KPR",
            120,
            240,
            LEAGUE_NAME,
            false,
        );
        return;
    }
    for (channel, start) in [("extra-4", -25), ("harbor", -10), ("extra-5", 0)] {
        listing(
            channel,
            "Premier League: Thornwick United v Calderby Rovers",
            start,
            120,
            LEAGUE_NAME,
            true,
        );
    }
    for (channel, pair, start, stop) in [
        ("extra-3", ["RIV", "BAR"], 0, 120),
        ("crown-football", ["CAS", "LAN"], -97, 8),
        ("harbor-2", ["WAT", "MEW"], -97, 23),
        ("meridian-1", ["ABB", "KPR"], -187, -67),
        ("meridian-2", ["SAA", "SAR"], -187, -67),
        ("meridian-3", ["FHA", "SAL"], -200, -80),
    ]
    .into_iter()
    .chain(
        [
            "crown-main",
            "extra-1",
            "extra-2",
            "extra-3",
            "extra-4",
            "pinnacle",
        ]
        .into_iter()
        .zip(MIDWEEK)
        .map(|(channel, pair)| (channel, pair, 3 * DAY_MINUTES + 240, 3 * DAY_MINUTES + 360)),
    ) {
        let [home, away] = pair.map(|code| club(teams, code).name);
        listing(
            channel,
            &format!("Premier League: {home} v {away}"),
            start,
            stop,
            LEAGUE_NAME,
            true,
        );
    }
}

/// Generates 300 M3U channels and the XMLTV listings for the selected journey.
/// The supplied function provides a local stream URL for each zero-based index.
pub fn generated_premier_league_lineup(
    scenario: PremierLeagueScenario,
    now: i64,
    stream: impl Fn(usize) -> String,
) -> (String, String) {
    let mut playlist = String::from("#EXTM3U\n");
    let mut xml = String::from("<tv>");
    for index in 0..CHANNEL_COUNT {
        let station = STATIONS.iter().find(|station| station.index == index);
        let (id, name, group) = station.map_or_else(
            || {
                let name = if index == 0 {
                    "Local A".to_owned()
                } else {
                    format!("Generated Local {index:03}")
                };
                (format!("pl-{index}"), name, "Generated")
            },
            |station| {
                let name = if scenario == PremierLeagueScenario::Messy {
                    station.decorated.unwrap_or(station.name)
                } else {
                    station.name
                };
                (station.id.into(), name.into(), "Regional Sports")
            },
        );
        let archive = if scenario == PremierLeagueScenario::ClubRows && id == "meridian-1" {
            // The replay expires before the finished fixture's row does.
            " catchup=\"shift\" catchup-days=\"1\""
        } else if station.is_some_and(|station| station.archive) {
            " catchup=\"shift\" catchup-days=\"2\""
        } else {
            ""
        };
        writeln!(
            playlist,
            "#EXTINF:-1 tvg-id=\"{id}\" group-title=\"{group}\"{archive},{name}\n{}",
            stream(index)
        )
        .expect("write fixture lineup");
        if index == 0 || station.is_some() {
            let name = xml_text(&name);
            write!(
                xml,
                "<channel id=\"{id}\"><display-name>{name}</display-name></channel>"
            )
            .expect("write fixture station");
        }
    }
    programme(
        &mut xml,
        "pl-0",
        "Generated Evening News",
        Interval::new(now - 60 * MINUTE, now + 60 * MINUTE).expect("news fixture interval"),
        "News",
        false,
    );
    fixtures_in_guide(&mut xml, scenario, scenario.kickoff(now), &teams());
    xml.push_str("</tv>");
    (playlist, xml)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;
    use iptv_epg::{Broadcast, ParseOptions, XmltvProgram, parse_xmltv};
    use iptv_providers::{m3u::parse_m3u, model::Channel};
    use iptv_runtime::sports::fixtures::{FixtureProvider, FixtureWindow};

    const NOW: i64 = 1_800_036_000;

    fn read_lineup(scenario: PremierLeagueScenario) -> (Vec<Channel>, Vec<XmltvProgram>) {
        let (playlist, xml) = generated_premier_league_lineup(scenario, NOW, |index| {
            format!("http://127.0.0.1/pl/{index}.m3u8")
        });
        (
            parse_m3u(&playlist).channels.items,
            parse_xmltv(xml.as_bytes(), ParseOptions::default())
                .expect("parse generated guide")
                .programs,
        )
    }

    #[test]
    fn matchday_pairs_have_the_expected_guide_and_archive_options() {
        let (channels, programmes) = read_lineup(PremierLeagueScenario::Matchday);
        let kickoff = PremierLeagueScenario::Matchday.kickoff(NOW);
        assert_eq!(channels.len(), CHANNEL_COUNT);
        assert_eq!(channels[0].name, "Local A");
        assert!(channels[267].catch_up.is_some());
        assert!(channels[276].catch_up.is_none());
        assert!(channels[270].catch_up.is_some());
        assert!(channels[271].catch_up.is_none());
        for (channel, start, title) in [
            (
                "crown-main",
                kickoff - 60 * MINUTE,
                "Live: Premier League: Thornwick Utd v Calderby",
            ),
            (
                "pinnacle",
                kickoff,
                "Premier League: Thornwick United v Calderby Rovers",
            ),
            ("extra-1", kickoff, "Premier League: Eastmere v Wrens"),
            ("extra-2", kickoff, "Live Premier League Football"),
            (
                "harbor",
                kickoff - 75 * MINUTE,
                "Premier League: Dunmoor Forest v Northaven City",
            ),
            (
                "meridian-2",
                kickoff,
                "FA Cup: West Halden United v Pennyford Town",
            ),
        ] {
            assert!(
                programmes.iter().any(|entry| {
                    entry.channel == channel
                        && entry.title == title
                        && entry.start == start
                        && entry.broadcast == Broadcast::Live
                        && entry.stop.is_some_and(|end| end > kickoff)
                }),
                "{title} on {channel}"
            );
        }
        assert!(
            programmes
                .iter()
                .all(|entry| !entry.title.contains("Riverhall"))
        );

        let records = records(PremierLeagueScenario::Matchday, NOW);
        let moved = records
            .iter()
            .find(|entry| entry.identity.event == "generated-pl-moved")
            .expect("moved fixture");
        assert_eq!(
            moved.event.interval.unwrap().start(),
            kickoff + 9 * DAY_MINUTES * MINUTE
        );
        assert!(
            records
                .iter()
                .flat_map(|entry| &entry.event.participants)
                .all(|team| team.name != "Pennyford Town")
        );
        assert_eq!(
            premier_league_team_key("WHU"),
            Some(moved.event.participants[1].key.clone())
        );
    }

    #[test]
    fn messy_lineup_has_five_decorated_feeds_and_includes_finals_without_scores() {
        let (channels, programmes) = read_lineup(PremierLeagueScenario::Messy);
        let feeds: Vec<_> = programmes
            .iter()
            .filter(|entry| {
                entry.title.contains("Thornwick")
                    && entry.broadcast == Broadcast::Live
                    && entry.start <= NOW
                    && entry.stop.is_some_and(|end| end > NOW)
            })
            .collect();
        assert_eq!(feeds.len(), 5);
        for feed in feeds {
            assert!(
                channels.iter().any(|channel| {
                    channel.epg_id.as_deref() == Some(&feed.channel) && channel.name.len() > 38
                }),
                "{}",
                feed.channel
            );
        }
        let record = records(PremierLeagueScenario::Messy, NOW)
            .into_iter()
            .find(|entry| entry.identity.event == "generated-pl-score-unavailable")
            .expect("finished fixture without a score");
        assert_eq!(record.event.status, Final);
        assert_eq!(record.event.scores, None);
        assert!(channels[280].catch_up.is_some());
    }

    #[test]
    fn break_modes_offer_distinct_coverage_and_lookahead() {
        let day = DAY_MINUTES * MINUTE;
        let window = |days| {
            FixtureWindow::new(
                LeagueKey(LEAGUE.into()),
                Interval::new(NOW, NOW + days * day).unwrap(),
            )
            .expect("bounded fixture window")
        };
        for (scenario, coverage, games_within_two_weeks) in [
            (
                PremierLeagueScenario::Break,
                FixtureCoverage::Complete,
                BREAK_MATCHES.len(),
            ),
            (
                PremierLeagueScenario::BreakPartial,
                FixtureCoverage::Partial,
                BREAK_MATCHES.len(),
            ),
            (
                PremierLeagueScenario::BreakLong,
                FixtureCoverage::Complete,
                0,
            ),
        ] {
            let provider = scenario.provider(NOW);
            for (days, expected) in [(7, 0), (14, games_within_two_weeks)] {
                let batch = provider
                    .fixtures(window(days), Default::default())
                    .now_or_never()
                    .expect("synthetic provider is ready")
                    .expect("valid fixture batch");
                assert_eq!(batch.coverage, coverage, "{scenario:?}");
                assert_eq!(batch.records.len(), expected, "{scenario:?}");
            }
        }
    }
}
