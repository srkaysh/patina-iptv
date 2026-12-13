//! Aggregate local guide coverage using the same resolution and Watch projection as Sports.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use iptv_core::live::Identity;
use iptv_core::sports::leagues::{EventShape, LEAGUES, matchup_for};
use iptv_core::sports::profile::{
    AiringClaim, AiringFlags, AiringInput, BoundProfile, ChannelInput, KickoffTiming,
    ValidatedProfile,
};
use iptv_core::sports::{AiringKind, Event, EventKey, Interval, LeagueKey, TeamKey, WatchStatus};
use iptv_import::CancelToken;
use iptv_library::SourceId;

use super::backtest::{self, BacktestClaim, BacktestSchedule};
use super::fixtures::{
    FixtureBatch, FixtureCoverage, FixtureProvider, FixtureWindow, Observations,
};
use super::retrieval::{Match, NameEvidence, Retrieval};
use super::{SportsSnapshot, broadcasters, directory, league_timing, local, source_query};
use crate::inspection::{
    InspectionError, InspectionResult, Query, SourceScope, SportsAiring, SportsEvidence,
    SportsReportCatalog, SportsReportRead,
};
use crate::model::DatabaseKey;
use crate::{Ports, Runtime};

const FOUR_DAYS: i64 = 4 * 86_400;

#[derive(Default, Debug, PartialEq, Eq)]
struct Counts {
    scheduled: u32,
    explained: u32,
    confirmed: u32,
    possible: u32,
    none: u32,
    unresolved: u32,
}

struct Row {
    source: SourceId,
    league: Option<LeagueKey>,
    schedule: Option<FixtureCoverage>,
    guide_complete: bool,
    watch_complete: bool,
    counts: Counts,
}

#[derive(Default)]
struct Schedule {
    windows: BTreeMap<LeagueKey, Option<FixtureBatch>>,
    displayed: BTreeSet<LeagueKey>,
}

impl Schedule {
    fn watch_observations(&self, window: Interval) -> Observations {
        let mut observed = Observations::default();
        for (league, batch) in &self.windows {
            if let Some(batch) = batch
                && super::league_enabled(&league.0)
            {
                observed.coverage.insert(league.clone(), batch.coverage);
                observed.records.extend(
                    batch
                        .records
                        .iter()
                        .filter(|record| {
                            record
                                .event
                                .interval
                                .is_none_or(|interval| interval.overlaps(window))
                        })
                        .cloned(),
                );
            }
        }
        observed
    }
}

/// Scores the existing encrypted guide against public schedule observations for the next four days.
/// Only the public fixture service is contacted. The catalog is opened read-only.
///
/// # Errors
///
/// Returns an error for an unavailable catalog, an unsupported league or an unreadable guide.
pub async fn report(
    leagues: &[String],
    profile: impl FnOnce() -> io::Result<(PathBuf, DatabaseKey)>,
) -> io::Result<String> {
    let leagues = report_leagues(leagues)?;
    let (directory, key) = profile()?;
    let store = SportsReportCatalog::open(&directory.join("iptv.sqlite"), &key)
        .map_err(|_| std::io::Error::other("cannot read the existing profile catalog"))?;
    let owner = Runtime::new(Ports::new(directory.clone(), move |_| Ok(key.clone())));
    let provider = super::fixtures::espn::Espn::new(owner.network().as_ref(), owner.services())
        .map_err(|_| std::io::Error::other("cannot initialize the public fixture client"))?
        .for_coverage();
    report_with_provider(
        &directory,
        &store,
        leagues,
        &provider,
        crate::time::now_unix(),
    )
    .await
}

async fn report_with_provider(
    directory: &Path,
    store: &SportsReportCatalog,
    (available, displayed): (BTreeSet<LeagueKey>, BTreeSet<LeagueKey>),
    provider: &impl FixtureProvider,
    now: i64,
) -> io::Result<String> {
    let end = now + FOUR_DAYS;
    let window = Interval::new(now, end).expect("four days is a positive interval");
    let padded = report_schedule_window(window, &available, league_timing);

    let mut schedule = Schedule {
        displayed,
        ..Schedule::default()
    };
    for league in available {
        let scope = FixtureWindow::new(league.clone(), padded).expect("bounded canonical league");
        let batch = provider.fixtures(scope, CancelToken::default()).await.ok();
        schedule.windows.insert(league, batch);
    }
    let unrestricted = unrestricted_live(directory)?;
    let rows = read_profile(store, &schedule, window, padded, now, unrestricted)
        .map_err(|_| std::io::Error::other("cannot score the cached guide"))?;
    Ok(format_report(window, &rows))
}

pub(super) fn report_schedule_window(
    window: Interval,
    leagues: &BTreeSet<LeagueKey>,
    timing_for: impl Fn(&str) -> KickoffTiming,
) -> Interval {
    let padding = leagues
        .iter()
        .map(|key| {
            let timing = timing_for(&key.0);
            timing.lead_padding() + i64::from(timing.tolerance)
        })
        .max()
        .unwrap_or(0);
    // Include lead-in listings and every kickoff that could compete for them.
    Interval::new(window.start() - padding, window.end() + padding)
        .expect("schedule includes the entire report window")
}

fn report_leagues(requested: &[String]) -> io::Result<(BTreeSet<LeagueKey>, BTreeSet<LeagueKey>)> {
    let available: BTreeSet<_> = LEAGUES
        .iter()
        .filter(|item| {
            item.shape == EventShape::TeamMatch && super::fixtures::espn_league(item.key).is_some()
        })
        .map(|item| LeagueKey(item.key.into()))
        .collect();
    let displayed: BTreeSet<_> = requested.iter().cloned().map(LeagueKey).collect();
    if !displayed.is_subset(&available) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "use league keys from: {}",
                available
                    .iter()
                    .map(|key| key.0.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    // A fixture in an unprinted league can make a generic guide title ambiguous.
    let displayed = if displayed.is_empty() {
        available.clone()
    } else {
        displayed
    };
    Ok((available, displayed))
}

fn unrestricted_live(directory: &Path) -> io::Result<bool> {
    let settings = match std::fs::read_to_string(directory.join(crate::settings::FILE)) {
        Ok(text) => {
            iptv_settings::Settings::from_json(&text)
                .map_err(|_| io::Error::other("cannot decode profile settings"))?
                .0
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => iptv_settings::Settings::new(),
        Err(_) => return Err(io::Error::other("cannot read profile settings")),
    };
    Ok(!crate::settings::flag(
        &settings,
        iptv_settings::keys::PARENTAL_LIVE_ENABLED,
    ))
}

fn guide_evidence(
    store: &SportsReportRead<'_>,
    query: &Query,
    window: Interval,
    now: i64,
    retrieval: &Retrieval<'_>,
    priority: impl FnMut(
        &crate::inspection::ChannelRef,
        &str,
        &[String],
        Option<&str>,
        Option<&str>,
        Option<&str>,
    ) -> u8,
) -> InspectionResult<SportsEvidence> {
    store.guide(
        query,
        window,
        now,
        |listing| retrieval.wants_description(listing),
        |title, subtitle, category, description, start| {
            retrieval.retains_listing(title, subtitle, category, description, start)
        },
        priority,
    )
}

fn read_profile(
    store: &SportsReportCatalog,
    schedule: &Schedule,
    window: Interval,
    padded: Interval,
    now: i64,
    unrestricted: bool,
) -> InspectionResult<Vec<Row>> {
    store.read(unrestricted, |store| {
        let observed = schedule.watch_observations(window);
        let retrieval = Retrieval::new(observed.fresh_records());
        let games = broadcasters::games(&observed, now);
        let (prefs, rules) = store.preferences()?;
        let index = super::mappings::Index::new(&rules);
        let active = broadcasters::active_targets(&games);
        let mut automatic = broadcasters::scan_priority(&games);
        let pinned: std::collections::HashSet<_> = prefs
            .team_channels
            .values()
            .map(|id| (id.source, id.incarnation.as_str(), id.channel.as_str()))
            .collect();
        let mut channels = BTreeMap::new();
        let evidence = guide_evidence(
            &store,
            &source_query(),
            window,
            now,
            &retrieval,
            |key, incarnation, groups, group, station, epg_id| {
                let bindings = index.resolve(key, incarnation, groups);
                let manual = super::mappings::scan_rank(&bindings, &active);
                if !bindings.is_empty() {
                    channels.insert(key.clone(), bindings);
                }
                if pinned.contains(&(key.source.0, incarnation, key.content.as_str())) {
                    0
                } else {
                    manual.unwrap_or_else(|| automatic(group, station, epg_id) + 5)
                }
            },
        )?;
        let plan = super::FeedPlan {
            preferred: prefs.team_channels,
            channels,
        };
        let (mut snapshot, hints) = super::project_guide(
            evidence,
            window,
            now,
            &retrieval,
            games,
            &plan,
            |dismissal| store.dismissed(dismissal),
        )?;
        if !observed.coverage.is_empty() {
            snapshot.fixture_approvals = store.approvals()?;
        }
        snapshot.window = Some(window);
        super::finish_snapshot(&mut snapshot, observed, hints, now);
        report_rows(&store, schedule, window, padded, now, &snapshot)
    })
}

fn report_rows(
    store: &SportsReportRead<'_>,
    schedule: &Schedule,
    window: Interval,
    padded: Interval,
    now: i64,
    snapshot: &SportsSnapshot,
) -> InspectionResult<Vec<Row>> {
    let retrieval = Retrieval::new(
        schedule
            .windows
            .values()
            .flatten()
            .flat_map(|batch| &batch.records),
    )
    .with_report_links(&snapshot.links);
    let mut rows = Vec::new();
    for (source, incarnation) in store.sources()? {
        let profile = ValidatedProfile::from_json(br#"{"schema":0,"rules":[]}"#)
            .and_then(|profile| profile.bind(source.0, &incarnation))
            .map_err(|_| InspectionError::Storage)?;
        let query = crate::inspection::Query {
            scope: SourceScope::Source(source),
            ..source_query()
        };
        let evidence =
            guide_evidence(store, &query, window, now, &retrieval, |_, _, _, _, _, _| 0)?;
        let mut claims: BTreeMap<Option<LeagueKey>, Vec<Claim>> = BTreeMap::new();
        for airing in &evidence.airings {
            if airing.from >= padded.start()
                && airing.fresh_until.is_some_and(|until| now < until)
                && let Some(claim) = claim_for(&profile, airing, &retrieval)
            {
                claims.entry(claim.league.clone()).or_default().push(claim);
            }
        }

        let choices = choice_statuses(snapshot, source, &incarnation);
        let watch_complete = snapshot.coverage == super::GuideCoverage::Complete;
        for league in &schedule.displayed {
            let batch = &schedule.windows[league];
            let listings = claims.remove(&Some(league.clone())).unwrap_or_default();
            let counts = batch.as_ref().map_or_else(Counts::default, |batch| {
                league_counts(
                    &profile,
                    batch,
                    BacktestSchedule {
                        window,
                        covered: &BTreeMap::from([(league.clone(), padded)]),
                        fixtures: &[],
                    },
                    &listings,
                    &choices,
                    snapshot,
                )
            });
            rows.push(Row {
                source,
                league: Some(league.clone()),
                schedule: batch.as_ref().map(|batch| batch.coverage),
                guide_complete: evidence.complete,
                watch_complete,
                counts,
            });
        }
        let unattributed = claims.remove(&None).unwrap_or_default();
        if !unattributed.is_empty() {
            let score = backtest::evaluate(
                &profile,
                BacktestSchedule {
                    window,
                    covered: &BTreeMap::new(),
                    fixtures: &[],
                },
                unattributed.iter().map(Claim::as_backtest),
            );
            if score.unresolved_airings == 0 {
                continue;
            }
            rows.push(Row {
                source,
                league: None,
                schedule: None,
                guide_complete: evidence.complete,
                watch_complete,
                counts: Counts {
                    unresolved: score.unresolved_airings,
                    ..Counts::default()
                },
            });
        }
    }
    Ok(rows)
}

struct Claim {
    channel: Identity,
    listed_start: i64,
    published_interval: Option<Interval>,
    claim: AiringClaim,
    league: Option<LeagueKey>,
    participants: Option<[TeamKey; 2]>,
}

impl Claim {
    fn as_backtest(&self) -> BacktestClaim<'_> {
        BacktestClaim {
            channel: &self.channel,
            listed_start: self.listed_start,
            published_interval: self.published_interval,
            claim: &self.claim,
            league: self.league.as_ref(),
            participants: self
                .participants
                .as_ref()
                .map(|[first, second]| [first, second]),
            channel_team: None,
        }
    }
}

fn claim_for(
    profile: &BoundProfile,
    airing: &SportsAiring,
    retrieval: &Retrieval<'_>,
) -> Option<Claim> {
    let matched = retrieval.find(
        &airing.title,
        airing.sub_title.as_deref(),
        &airing.category,
        airing.station_name.as_deref().unwrap_or_default(),
        airing.description.as_deref(),
        airing.from,
    );
    let (league_key, participants, names) = match matched {
        Match::Unique(record, names) => {
            let participants = match record.event.participants.as_slice() {
                [first, second] => Some([first.key.clone(), second.key.clone()]),
                _ => None,
            };
            (Some(record.event.league.clone()), participants, names)
        }
        Match::Postponed => return None,
        Match::Unknown | Match::Abstain => {
            let league_key = directory::parse(&airing.title, &airing.category, airing.broadcast)
                .map(|listing| listing.league)
                .filter(|key| {
                    super::fixtures::espn_league(&key.0)
                        .is_some_and(|item| item.shape == EventShape::TeamMatch)
                });
            (league_key, None, NameEvidence::Title)
        }
    };
    let kind =
        local::fixture_airing_kind(airing, names, league_key.as_ref().map(|key| key.0.as_str()));
    let channel = Identity {
        source: airing.channel.source.0,
        incarnation: airing.source_incarnation.clone(),
        channel: airing.channel.content.as_str().into(),
    };
    let claim = profile
        .for_channel(ChannelInput {
            identity: &channel,
            name: &airing.channel_name,
            groups: &[],
            guide_id: None,
        })?
        .interpret(AiringInput {
            title: &airing.title,
            description: airing.description.as_deref(),
            flags: AiringFlags {
                live: airing.broadcast == iptv_epg::Broadcast::Live,
                new: airing.broadcast == iptv_epg::Broadcast::New,
                replay: kind == AiringKind::Replay,
                filler: matches!(kind, AiringKind::Studio | AiringKind::Placeholder),
            },
            // The advertised start is the claim. Using the resolved game's kickoff
            // here would incorrectly explain shifted listings.
            kickoff: Some(airing.from),
        });
    let grammar = matchup_for(league_key.as_ref().map_or("", |key| &key.0)).grammar;
    // A time-shifted station can explain an aligned listing in the diagnostic
    // report. Its interval cannot establish an original lead-in.
    let shifted = airing
        .station_name
        .as_deref()
        .is_some_and(|station| local::shifted_edition(station, grammar));
    Some(Claim {
        channel,
        listed_start: airing.from,
        published_interval: Interval::new(airing.from, airing.to)
            .filter(|_| airing.explicit_end && !shifted),
        claim,
        league: league_key,
        participants: participants
            .filter(|_| names != NameEvidence::ScopedDescription || kind == AiringKind::FirstRun),
    })
}

#[cfg(test)]
pub(super) fn backtest_airing(
    profile: &BoundProfile,
    schedule: BacktestSchedule<'_>,
    airing: &SportsAiring,
    retrieval: &Retrieval<'_>,
) -> backtest::SourceBacktest {
    let claim = claim_for(profile, airing, retrieval);
    backtest::evaluate_report(
        profile,
        schedule,
        claim.iter().map(Claim::as_backtest),
        &Default::default(),
        |key| retrieval.timing(key),
    )
}

fn league_counts(
    profile: &BoundProfile,
    batch: &FixtureBatch,
    schedule: BacktestSchedule<'_>,
    listings: &[Claim],
    choices: &BTreeMap<&EventKey, WatchStatus>,
    snapshot: &SportsSnapshot,
) -> Counts {
    let fixtures: Vec<Event> = batch
        .records
        .iter()
        .map(|record| record.event.clone())
        .collect();
    let score = backtest::evaluate_report(
        profile,
        BacktestSchedule {
            fixtures: &fixtures,
            ..schedule
        },
        listings.iter().map(Claim::as_backtest),
        &snapshot.links,
        league_timing,
    );
    let eligible: BTreeSet<_> = fixtures
        .iter()
        .filter(|event| {
            schedule.covered.get(&event.league).is_some_and(|&covered| {
                backtest::eligible_event(
                    event,
                    schedule.window,
                    covered,
                    league_timing(&event.league.0),
                )
            })
        })
        .map(|event| snapshot.links.canonical(&event.key).unwrap_or(&event.key))
        .collect();
    let mut counts = Counts {
        scheduled: score.coverage.eligible,
        explained: score.coverage.explained,
        unresolved: score.unresolved_airings,
        ..Counts::default()
    };
    for event in eligible {
        match choices.get(event) {
            Some(WatchStatus::Confirmed) => counts.confirmed += 1,
            Some(WatchStatus::Possible) => counts.possible += 1,
            _ => counts.none += 1,
        }
    }
    counts
}

fn choice_statuses<'a>(
    snapshot: &'a SportsSnapshot,
    source: SourceId,
    incarnation: &str,
) -> BTreeMap<&'a EventKey, WatchStatus> {
    let mut selected = BTreeMap::new();
    for choice in &snapshot.options {
        let option = &choice.option;
        if option.channel.source != source.0 || option.channel.incarnation != incarnation {
            continue;
        }
        if !matches!(
            option.status,
            WatchStatus::Confirmed | WatchStatus::Possible
        ) {
            continue;
        }
        let fixture = choice
            .proof
            .as_ref()
            .and_then(|proof| proof.fixture.as_ref());
        let event = fixture.map_or(&option.event, |proof| &proof.event);
        let key = snapshot.links.canonical(event).unwrap_or(event);
        let status = selected.entry(key).or_insert(WatchStatus::Possible);
        if option.status == WatchStatus::Confirmed {
            *status = option.status;
        }
    }
    selected
}

fn format_report(window: Interval, rows: &[Row]) -> String {
    let mut out = format!(
        "Window (Unix UTC): {} to {}\n",
        window.start(),
        window.end()
    );
    out.push_str("source\tleague\tguide\twatch_input\tschedule\tscheduled\texplained\tconfirmed\tpossible_only\tnone\tunresolved\n");
    for row in rows {
        let key = row
            .league
            .as_ref()
            .map_or("unattributed", |league| league.0.as_str());
        let guide = if row.guide_complete {
            "complete"
        } else {
            "partial"
        };
        let watch = if row.watch_complete {
            "complete"
        } else {
            "partial"
        };
        let schedule = match row.schedule {
            Some(FixtureCoverage::Complete) => "complete",
            Some(FixtureCoverage::Partial) => "observed",
            _ => "-",
        };
        let counts = &row.counts;
        let mut metrics = "-\t-\t-\t-\t-\t-".to_owned();
        if row.schedule.is_some() {
            metrics = format!(
                "{}\t{}\t{}\t{}\t{}\t{}",
                counts.scheduled,
                counts.explained,
                counts.confirmed,
                counts.possible,
                counts.none,
                counts.unresolved
            );
        } else if row.league.is_none() {
            metrics = format!("-\t-\t-\t-\t-\t{}", counts.unresolved);
        }
        let _ = writeln!(
            out,
            "{}\t{key}\t{guide}\t{watch}\t{schedule}\t{metrics}",
            row.source.0
        );
    }
    out
}

/// Runs the report against generated fixture batches and an isolated test catalog.
///
/// # Errors
///
/// Returns a storage error if the test guide cannot be read.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn report_fixture_batches(
    path: &Path,
    key: &DatabaseKey,
    window: Interval,
    padded: Interval,
    now: i64,
    batches: impl IntoIterator<Item = (LeagueKey, FixtureBatch)>,
) -> InspectionResult<String> {
    let windows: BTreeMap<_, _> = batches
        .into_iter()
        .map(|(key, batch)| (key, Some(batch)))
        .collect();
    let schedule = Schedule {
        displayed: windows.keys().cloned().collect(),
        windows,
    };
    let store = SportsReportCatalog::open(path, key)?;
    let rows = read_profile(&store, &schedule, window, padded, now, true)?;
    Ok(format_report(window, &rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn invalid_league_is_rejected_before_profile_access() {
        let problem = report(&["generated-invalid-league".into()], || {
            panic!("invalid league cannot reach profile access");
        })
        .await
        .unwrap_err();
        assert_eq!(problem.kind(), io::ErrorKind::InvalidInput);
    }

    #[tokio::test]
    async fn report_checks_saved_protection_after_fetching_fixtures() {
        use crate::network::NetFuture;

        struct ReplacingSettings(PathBuf);

        impl FixtureProvider for ReplacingSettings {
            fn leagues(&self) -> Vec<LeagueKey> {
                vec![LeagueKey("nba".into())]
            }

            fn fixtures(
                &self,
                _: FixtureWindow,
                _: CancelToken,
            ) -> NetFuture<'_, Result<FixtureBatch, super::super::fixtures::FixtureError>>
            {
                Box::pin(async {
                    std::fs::write(&self.0, "incomplete generated settings").unwrap();
                    Ok(FixtureBatch {
                        records: Vec::new(),
                        coverage: FixtureCoverage::Partial,
                    })
                })
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("iptv.sqlite");
        let key = DatabaseKey::from_bytes([42; 32]);
        let ports = Ports::new(directory.path().to_owned(), |_| {
            Ok(DatabaseKey::from_bytes([42; 32]))
        });
        drop(crate::credential_store::open_database(&ports, &path).unwrap());
        let store = SportsReportCatalog::open(&path, &key).unwrap();
        let provider = ReplacingSettings(directory.path().join(crate::settings::FILE));
        let leagues = BTreeSet::from([LeagueKey("nba".into())]);
        let error = report_with_provider(
            directory.path(),
            &store,
            (leagues.clone(), leagues),
            &provider,
            1_765_540_800,
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "cannot decode profile settings");
    }

    #[test]
    fn verified_fixture_aliases_supply_names_while_counting_one_game() {
        use super::super::fixtures::parse_scoreboard;
        use iptv_core::sports::identity::{EventLinks, EventRecord, LinkAuthority, VerifiedLink};

        let league = LeagueKey("nba".into());
        let window = Interval::new(1_900_000_000, 1_900_010_000).unwrap();
        let padded =
            report_schedule_window(window, &BTreeSet::from([league.clone()]), league_timing);
        let scope = FixtureWindow::new(league, padded).unwrap();
        let date = chrono::DateTime::from_timestamp(window.start() + 60, 0)
            .unwrap()
            .to_rfc3339();
        let document = serde_json::json!({
            "events": [{
                "id": "generated-first",
                "date": date,
                "status": {"type": {"state": "pre"}},
                "competitions": [{
                    "id": "generated-first",
                    "competitors": [
                        {"homeAway": "away", "team": {"id": "generated-a", "displayName": "Copperville"}},
                        {"homeAway": "home", "team": {"id": "generated-b", "displayName": "Brine County"}}
                    ]
                }]
            }]
        });
        let mut batch = parse_scoreboard(document.to_string().as_bytes(), &scope).unwrap();
        let eligible = batch.records[0].clone();
        let mut alias = eligible.clone();
        alias.event.key = EventKey("generated-alias".into());
        alias.identity.event = "generated-alias".into();
        alias.event.interval = Interval::new(window.start() - 60, window.start() + 600);
        alias.event.participants[0].name = "Lake City".into();
        alias.event.participants[1].name = "Mossbridge".into();
        let verified = VerifiedLink {
            first: alias.event.key.clone(),
            second: eligible.event.key.clone(),
            authority: LinkAuthority::Fixture(eligible.identity.clone()),
            revision: "generated-review".into(),
        };
        let links = EventLinks::from_verified(
            &[
                EventRecord {
                    key: verified.first.clone(),
                    persisted_at: Some(1),
                },
                EventRecord {
                    key: verified.second.clone(),
                    persisted_at: None,
                },
            ],
            &[verified],
        );
        batch.records.insert(0, alias);
        let snapshot = SportsSnapshot {
            links,
            ..SportsSnapshot::default()
        };
        let retrieval = Retrieval::new(&batch.records).with_report_links(&snapshot.links);
        let Match::Unique(observation, _) = retrieval.find(
            "NBA: Lake City vs Mossbridge",
            None,
            "",
            "",
            None,
            window.start(),
        ) else {
            panic!("the alias's names should explain its verified game");
        };
        assert_eq!(observation.event.key.0, "generated-alias");
        let profile = ValidatedProfile::from_json(br#"{"schema":0,"rules":[]}"#)
            .unwrap()
            .bind(1, "generated-incarnation")
            .unwrap();
        let listing = Claim {
            channel: Identity {
                source: 1,
                incarnation: "generated-incarnation".into(),
                channel: "generated-channel".into(),
            },
            listed_start: window.start(),
            published_interval: None,
            claim: AiringClaim {
                kickoff: Some(window.start()),
                ..Default::default()
            },
            league: Some(observation.event.league.clone()),
            participants: Some(std::array::from_fn(|i| {
                observation.event.participants[i].key.clone()
            })),
        };
        let counts = league_counts(
            &profile,
            &batch,
            BacktestSchedule {
                window,
                covered: &BTreeMap::from([(observation.event.league.clone(), padded)]),
                fixtures: &[],
            },
            &[listing],
            &BTreeMap::new(),
            &snapshot,
        );
        assert_eq!(
            counts,
            Counts {
                scheduled: 1,
                explained: 1,
                none: 1,
                ..Counts::default()
            }
        );
    }

    #[test]
    fn league_selection_only_filters_output() {
        let (full_schedule, full_display) = report_leagues(&[]).unwrap();
        let (schedule, display) = report_leagues(&["nhl".into()]).unwrap();
        assert_eq!(schedule, full_schedule);
        assert_eq!(full_display, full_schedule);
        assert_eq!(display, [LeagueKey("nhl".into())].into());
    }

    #[test]
    fn profile_coverage_uses_saved_live_protection_without_grants() {
        let directory = tempfile::tempdir().unwrap();
        assert!(unrestricted_live(directory.path()).unwrap());
        let mut settings = iptv_settings::Settings::new();
        settings
            .set("parental.live_enabled", iptv_settings::Value::Bool(true))
            .unwrap();
        let encoded = settings.to_json_string();
        std::fs::write(directory.path().join(crate::settings::FILE), encoded).unwrap();
        assert!(!unrestricted_live(directory.path()).unwrap());
    }
}
