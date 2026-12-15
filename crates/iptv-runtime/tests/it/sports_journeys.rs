//! Guide-backed Sports publication, proof and persistence through the runtime entry points.
use crate::{common, support::block_on};
use iptv_core::organization::BlockKind;
use iptv_core::sports::{Interval, LeagueKey, TeamKey, WatchStatus};
use iptv_epg::{Broadcast, ChannelKey, EpgRef, FeedId, MatchKind, ProgramData, StoreOptions};
use iptv_guide::EpgSchedule;
use iptv_import::{EpgImport, EpgSourceConfig, GuideSink, ListedChannel};
use iptv_providers::{
    ContentId, SecretUrl,
    model::{CatchUp, CatchUpKind},
};
use iptv_runtime::inspection::{ChannelRef, InspectionControl, InspectionError};
use iptv_runtime::sports::{FollowState, GuideCoverage, SportsFollow, SportsSnapshot};
use iptv_runtime::{Ports, Runtime, model::DatabaseKey};
use iptv_store_sqlite::{
    EpgFeedMeta, EpgOverride, EpgStage, EpgWindow, GuideSource, SourceId, Store,
};
use std::rc::Rc;
use std::sync::Arc;

const NOW: i64 = 1_794_009_600;
const HOUR: i64 = 3_600;
const FEED: FeedId = FeedId(1);
const KEY: [u8; 32] = [0x65; 32];
const ARENA: [&str; 2] = ["generated-1", "generated-2"];
const FIRST: &str = "NBA: Northport vs Lake City";
const NBA_BASKETBALL: &str = "NBA Basketball: Northport vs. Lake City";
const NFL_FOOTBALL: &str = "NFL Football: Ridgefield vs. High Plains";
const NEXT: &str = "NBA: Northport vs Summit";
const NON_SPORT: &str = "Generated Documentary";
const CONSOLIDATION_CASES: [(&str, &str, &str); 2] = [
    (
        "nfl",
        "NFL: Ridgefield at High Plains",
        "NFL: Ridgefield at New Harbor",
    ),
    (
        "premier-league",
        "Premier League: Thornwick United v Calderby Rovers",
        "Premier League: Thornwick United v West Halden United",
    ),
];

type Listing<'a> = (&'a str, i64, Option<i64>, &'a str);

struct AiringMetadata<'a> {
    channel: &'a str,
    sub_title: Option<&'a str>,
    description: Option<&'a str>,
    category: Option<&'a str>,
    broadcast: Broadcast,
}

struct App {
    owner: Rc<Runtime>,
    store: Store,
    source: SourceId,
    catalog: common::Catalog,
    directory: tempfile::TempDir,
}

fn feed() -> GuideSource {
    GuideSource {
        feed: FEED,
        provider_index: None,
        url: SecretUrl::new("https://generated.invalid/guide.xml"),
        name: None,
        enabled: true,
        shift_minutes: 0,
    }
}

impl App {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open_encrypted(
            directory.path().join("iptv.sqlite"),
            &DatabaseKey::from_bytes(KEY),
        )
        .unwrap();
        store.set_clock(|| NOW);
        let source = store
            .add_source(&common::m3u_source("Generated Sports lineup"))
            .unwrap();
        let mut catalog = common::catalog(2, 1, "generated");
        for (i, channel) in catalog.channels.iter_mut().enumerate() {
            channel.id = ContentId::from_stored(ARENA[i]);
            channel.name = format!("Generated Arena {}", i + 1);
            channel.epg_id = Some(ARENA[i].into());
            channel.catch_up = Some(CatchUp {
                kind: CatchUpKind::Append,
                days: Some(3),
                source: Some("?start={utc}&duration={duration}".into()),
                correction_secs: 0,
            });
        }
        common::replace(&mut store, source, &catalog);
        store.set_guide_sources(source, &[feed()]).unwrap();
        let mut ports = Ports::new(directory.path().into(), |_| {
            Ok(DatabaseKey::from_bytes(KEY))
        });
        ports.sports_reminder_delivery = iptv_core::sports::reminders::Delivery::Foreground;
        let owner = Rc::new(Runtime::new(ports));
        owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
        owner.start_services();
        Self {
            owner,
            store,
            source,
            catalog,
            directory,
        }
    }

    fn publish(
        &mut self,
        listings: &[Listing<'_>],
        matched: impl IntoIterator<Item = MatchKind>,
        observed: i64,
    ) {
        self.publish_with_guide(listings, matched, observed, None, &[]);
    }

    fn publish_with_guide(
        &mut self,
        listings: &[Listing<'_>],
        matched: impl IntoIterator<Item = MatchKind>,
        observed: i64,
        other_stations: Option<&[&str]>,
        metadata: &[AiringMetadata<'_>],
    ) {
        let mut stage = EpgStage::create_in_store(&self.store, self.directory.path()).unwrap();
        stage
            .begin_feed(FEED, 1, StoreOptions::default(), observed)
            .unwrap();
        for &(channel, start, stop, title) in listings {
            let metadata = metadata.iter().find(|item| item.channel == channel);
            stage
                .program(
                    channel,
                    &ProgramData {
                        start,
                        stop,
                        title,
                        sub_title: metadata.and_then(|item| item.sub_title),
                        desc: metadata.and_then(|item| item.description),
                        category: metadata.and_then(|item| item.category),
                        broadcast: metadata.map_or_else(
                            || {
                                if [FIRST, NEXT, NBA_BASKETBALL, NFL_FOOTBALL].contains(&title) {
                                    Broadcast::Live
                                } else {
                                    Broadcast::Unknown
                                }
                            },
                            |item| item.broadcast,
                        ),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        stage.finish_feed().unwrap();
        let channels = self
            .catalog
            .channels
            .iter()
            .map(|channel| channel.id.as_str());
        let mut import = EpgImport {
            bindings: channels
                .clone()
                .zip(matched)
                .map(|(channel, kind)| {
                    (
                        ChannelKey::new(channel),
                        EpgRef {
                            source: FEED,
                            epg_id: channel.into(),
                            kind,
                        },
                    )
                })
                .collect(),
            listed: vec![(
                FEED,
                channels
                    .map(|name| ListedChannel {
                        id: name.into(),
                        name: Some(name.into()),
                    })
                    .collect(),
            )],
            ..Default::default()
        };
        let meta = EpgFeedMeta {
            config: EpgSourceConfig::new(FEED, feed().url),
            fetched_at: observed,
            etag: None,
            last_modified: None,
            bytes: 1024,
        };
        let mut metas = vec![meta];
        if let Some(stations) = other_stations {
            let other = GuideSource {
                feed: FeedId(2),
                url: SecretUrl::new("https://generated.invalid/other-guide.xml"),
                ..feed()
            };
            self.store
                .set_guide_sources(self.source, &[feed(), other.clone()])
                .unwrap();
            stage
                .begin_feed(other.feed, 0, StoreOptions::default(), observed)
                .unwrap();
            stage.finish_feed().unwrap();
            import.listed.push((
                other.feed,
                stations
                    .iter()
                    .map(|&id| ListedChannel {
                        id: id.into(),
                        name: None,
                    })
                    .collect(),
            ));
            metas.push(EpgFeedMeta {
                config: EpgSourceConfig::new(other.feed, other.url),
                ..metas[0].clone()
            });
        }
        self.store
            .replace_epg(self.source, &mut stage, &import, &metas, 0)
            .unwrap();
        let results: Vec<_> = metas.iter().map(|meta| (meta.config.id, None)).collect();
        self.store
            .record_epg_feed_results(self.source, &results)
            .unwrap();
        let epg = self
            .store
            .load_epg(self.source, &EpgWindow::from(NOW, 4))
            .unwrap();
        let stored = self.store.source(self.source).unwrap().unwrap();
        let schedule =
            EpgSchedule::from_catalog(&self.catalog.groups, &self.catalog.channels, epg, NOW)
                .with_source_authority(Some(Arc::new(Runtime::stored_source_authority(&stored))));
        iptv_runtime::stored::note_shown(&self.owner, Some(self.source));
        self.owner.set_test_schedule(Rc::new(schedule));
    }

    fn query(&self, now: i64) -> SportsSnapshot {
        block_on(self.owner.query_sports(
            Interval::new(NOW, NOW + 2 * HOUR).unwrap(),
            now,
            InspectionControl::default(),
        ))
        .unwrap()
    }

    fn publish_matchups(&mut self, listings: &[Listing<'_>]) {
        let metadata: Vec<_> = listings
            .iter()
            .map(|&(channel, _, _, _)| AiringMetadata {
                channel,
                sub_title: None,
                description: None,
                category: None,
                broadcast: Broadcast::Live,
            })
            .collect();
        self.publish_with_guide(listings, [MatchKind::TvgId; 2], NOW, None, &metadata);
    }
}
impl Drop for App {
    fn drop(&mut self) {
        assert!(self.owner.drain_services());
    }
}

mod recording;

#[test]
fn live_listing_verification_follows_the_program_displayed_at_a_subminute_boundary() {
    let mut app = App::new();
    let handoff = NOW + HOUR + 30;
    app.publish(
        &[
            (ARENA[0], NOW, Some(handoff), FIRST),
            (ARENA[0], handoff, Some(NOW + 2 * HOUR), NON_SPORT),
        ],
        [MatchKind::TvgId; 2],
        NOW,
    );
    let now = handoff - 15;
    let snapshot = app.query(now);
    let choice = &snapshot.options[0];
    assert!(choice.option.confirms_live(&choice.option.event, now));
    // Sports knows the exact end even when the guide displays the next listing.
    assert!(app.owner.sports_can_start_over(choice, now));
    let row = app.owner.sports_option_current_row(choice).unwrap();
    let schedule = app.owner.schedule();
    let minute = iptv_core::guide::now_minute(&*schedule, now, 0);
    assert_eq!(
        schedule.listing(row, schedule.program_at(row, minute)),
        Some(iptv_core::guide::Listing::Title(NON_SPORT.into())),
    );
    assert!(
        app.owner
            .sports_has_verified_live_listing(&snapshot, row, minute - 1, now - 60)
    );
    assert!(
        !app.owner
            .sports_has_verified_live_listing(&snapshot, row, minute, now)
    );
}

#[test]
fn replay_rechecks_the_same_channel_and_exact_airing_after_a_guide_refresh() {
    let mut app = App::new();
    let now = NOW + 120;
    let publish = |app: &mut App, start| {
        app.publish(
            &[
                (ARENA[0], start, Some(NOW + HOUR), FIRST),
                (ARENA[1], NOW, Some(NOW + HOUR), NON_SPORT),
            ],
            [MatchKind::TvgId; 2],
            NOW,
        );
    };
    let verify = |app: &App, choice| {
        block_on(
            app.owner
                .revalidate_sports_archive(choice, now, InspectionControl::default()),
        )
    };
    publish(&mut app, NOW + 15);
    let choice = app.query(now).options[0].clone();
    let first = verify(&app, choice.clone()).unwrap();
    assert_eq!(app.owner.sports_archive_row(&first, now), Ok((0, 0)));

    app.catalog.channels.swap(0, 1);
    publish(&mut app, NOW + 15);
    let moved = verify(&app, choice.clone()).unwrap();
    assert_eq!(app.owner.sports_archive_row(&moved, now), Ok((1, 0)));

    // The replacement has the same title, channel and projected guide minute.
    publish(&mut app, NOW + 16);
    assert!(matches!(
        verify(&app, choice),
        Err(InspectionError::StaleEvidence)
    ));
    let fresh = verify(&app, app.query(now).options[0].clone()).unwrap();
    assert_eq!(app.owner.sports_archive_row(&fresh, now), Ok((1, 0)));
}

#[test]
fn ordinary_programs_do_not_crowd_out_games_on_later_guide_channels() {
    const CHANNELS: usize = 64;
    const HALF_HOUR: i64 = HOUR / 2;
    const PROGRAMS: i64 = 8 * 24 * 2;

    let mut app = App::new();
    let mut catalog = common::catalog(CHANNELS, 1, "generated");
    let stations: Vec<_> = (0..CHANNELS)
        .map(|number| format!("generated-{number:03}"))
        .collect();
    for (station, channel) in stations.iter().zip(&mut catalog.channels) {
        channel.id = ContentId::from_stored(station);
        channel.name = format!("Station {station}");
        channel.epg_id = Some(station.clone());
    }
    common::replace(&mut app.store, app.source, &catalog);
    app.catalog = catalog;
    let last = stations.last().unwrap().as_str();
    let listings: Vec<_> = stations
        .iter()
        .flat_map(|station| {
            (0..PROGRAMS).map(move |slot| {
                let start = NOW + slot * HALF_HOUR;
                let title = if station == last && slot == 0 {
                    FIRST
                } else {
                    NON_SPORT
                };
                (station.as_str(), start, Some(start + HALF_HOUR), title)
            })
        })
        .collect();
    app.publish(&listings, [MatchKind::TvgId; CHANNELS], NOW);

    let snapshot = block_on(app.owner.query_sports(
        Interval::new(NOW + 1, NOW + PROGRAMS * HALF_HOUR).unwrap(),
        NOW + 1,
        InspectionControl::default(),
    ))
    .unwrap();
    assert_eq!(snapshot.coverage, GuideCoverage::Complete);
    assert_eq!(snapshot.events.len(), 1);
    assert_eq!(snapshot.options.len(), 1);
    assert_eq!(snapshot.options[0].option.channel.channel, last);
    assert_eq!(snapshot.options[0].option.airing.start(), NOW);
    assert_eq!(snapshot.options[0].option.status, WatchStatus::Confirmed);
}

#[test]
fn paused_leagues_are_omitted_from_sports_guide_search_and_follows() {
    let mut app = App::new();
    for league in ["nba", "mlb", "nhl", "world-cup", "soccer", "other-sports"] {
        app.store
            .set_sports_follow(
                &iptv_library::inspection::SportsPreference::League(league.into()),
                true,
            )
            .unwrap();
    }

    let followed = [LeagueKey("nba".into())].into();
    for (title, category, sub_title) in [
        ("MLB: Copper Coast vs Pine Island", "Sports", None),
        ("NHL: Copper Coast vs Pine Island", "Sports", None),
        ("PGA Tour: Copper Coast Open", "Sports", None),
        (
            "College basketball: Copper Coast vs Pine Island",
            "Sports",
            None,
        ),
        ("Copper Coast vs Pine Island", "Sports", None),
        ("Soccer: Copper Coast vs Pine Island", "Soccer", None),
        (
            "FIFA World Cup: Copper Coast vs Pine Island",
            "Soccer",
            None,
        ),
        (
            "Soccer: Copper Coast vs Pine Island",
            "FIFA World Cup",
            None,
        ),
        (
            "Soccer: Copper Coast vs Pine Island",
            "Soccer",
            Some("FIFA World Cup: Copper Coast vs Pine Island"),
        ),
    ] {
        app.publish_with_guide(
            &[
                (ARENA[0], NOW, Some(NOW + 2 * HOUR), FIRST),
                (ARENA[1], NOW, Some(NOW + 2 * HOUR), title),
            ],
            [MatchKind::TvgId; 2],
            NOW,
            None,
            &[AiringMetadata {
                channel: ARENA[1],
                sub_title,
                description: Some("Generated sports fixture"),
                category: Some(category),
                broadcast: Broadcast::Unknown,
            }],
        );

        let snapshot = app.query(NOW + 1);
        assert_eq!(snapshot.search("northport").len(), 1);
        assert!(snapshot.search("copper coast").is_empty(), "{title}");
        assert_eq!(snapshot.events.len(), 1, "{title}");
        assert_eq!(snapshot.options.len(), 1, "{title}");
        assert_eq!(snapshot.follows.leagues, followed);
    }
    assert_eq!(
        block_on(app.owner.list_sports_follows()).unwrap().leagues,
        followed
    );
    assert_eq!(app.store.sports_follows().unwrap().len(), 6);
}

#[test]
fn enabled_leagues_keep_local_guide_listings() {
    let mut app = App::new();
    for (title, category, league) in [
        (FIRST, "Basketball", "nba"),
        (NFL_FOOTBALL, "American football", "nfl"),
        (
            "College football: Copper Coast vs Pine Island",
            "Football",
            "ncaaf",
        ),
        (
            "Premier League: Copper Coast vs Pine Island",
            "Soccer",
            "premier-league",
        ),
        (
            "Soccer: Copper Coast vs Pine Island",
            "Premier League",
            "premier-league",
        ),
    ] {
        app.publish_with_guide(
            &[(ARENA[0], NOW, Some(NOW + 2 * HOUR), title)],
            [MatchKind::TvgId; 2],
            NOW,
            None,
            &[AiringMetadata {
                channel: ARENA[0],
                sub_title: None,
                description: None,
                category: Some(category),
                broadcast: Broadcast::Live,
            }],
        );

        let snapshot = app.query(NOW + 1);
        assert_eq!(snapshot.events.len(), 1, "{title} / {category}");
        assert_eq!(snapshot.events[0].league.0, league, "{title} / {category}");
        assert_eq!(snapshot.options.len(), 1, "{title} / {category}");
    }
}

#[test]
fn same_team_alternate_channels_keep_airing_proof_and_scoped_revocation() {
    let mut app = App::new();
    app.publish(
        &[
            (ARENA[0], NOW, Some(NOW + HOUR), FIRST),
            (ARENA[0], NOW + HOUR, Some(NOW + 2 * HOUR), NON_SPORT),
            (ARENA[1], NOW, Some(NOW + HOUR), NON_SPORT),
            (ARENA[1], NOW + HOUR, Some(NOW + 2 * HOUR), NEXT),
        ],
        [MatchKind::TvgId; 2],
        NOW,
    );
    let snapshot = app.query(NOW + 1);
    assert_eq!(snapshot.coverage, GuideCoverage::Complete);
    assert_eq!(snapshot.search("northport").len(), 2);
    let first = snapshot.search("lake")[0];
    let second = snapshot.search("summit")[0];
    let pick = |event: &iptv_core::sports::Event| {
        snapshot
            .options
            .iter()
            .find(|option| option.option.event == event.key)
            .unwrap()
    };
    let first_choice = pick(first);
    let next_choice = pick(second);
    assert_eq!(first_choice.option.status, WatchStatus::Confirmed);
    assert_eq!(next_choice.option.status, WatchStatus::Confirmed);
    assert_ne!(first_choice.option.channel, next_choice.option.channel);
    let first_admission = block_on(app.owner.revalidate_sports(
        first_choice.clone(),
        NOW + 1,
        InspectionControl::default(),
    ))
    .unwrap();
    let later = NOW + HOUR + 1;
    let next_admission = block_on(app.owner.revalidate_sports(
        next_choice.clone(),
        later,
        InspectionControl::default(),
    ))
    .unwrap();
    assert_eq!(app.owner.sports_live_row(&first_admission, NOW + 1), Ok(0));
    assert_eq!(
        app.owner.sports_live_row(&first_admission, later),
        Err(InspectionError::StaleEvidence)
    );
    assert_eq!(app.owner.sports_live_row(&next_admission, later), Ok(1));
    assert!(app.owner.sports_can_start_over(next_choice, later));
    assert_eq!(
        app.owner.sports_archive_row(&first_admission, later),
        Ok((0, 0))
    );
    let saved = app.owner.dismiss_sports_option(first_choice);
    assert_eq!(
        app.owner.sports_live_row(&first_admission, NOW + 1),
        Err(InspectionError::StaleEvidence)
    );
    block_on(saved).unwrap();
    assert_eq!(app.owner.sports_live_row(&next_admission, later), Ok(1));
    assert!(matches!(
        block_on(app.owner.revalidate_sports(
            first_choice.clone(),
            NOW + 1,
            InspectionControl::default()
        )),
        Err(InspectionError::PermissionDenied)
    ));
    assert_eq!(
        app.query(later)
            .options
            .iter()
            .find(|option| option.option.event == first.key)
            .unwrap()
            .option
            .status,
        WatchStatus::Restricted
    );
    iptv_runtime::stored::note_shown(&app.owner, Some(SourceId(app.source.0 + 999)));
    assert_eq!(
        app.owner.sports_live_row(&next_admission, later),
        Err(InspectionError::ChannelMissing)
    );
}

#[test]
fn renaming_a_timeshifted_station_preserves_its_display_name_and_abstention() {
    let mut app = App::new();
    app.catalog.channels[0].name = "Generated Arena +1".into();
    common::replace(&mut app.store, app.source, &app.catalog);
    app.publish(
        &[
            (ARENA[0], NOW, Some(NOW + 2 * HOUR), FIRST),
            (ARENA[1], NOW, Some(NOW + 2 * HOUR), FIRST),
        ],
        [MatchKind::TvgId; 2],
        NOW,
    );
    let shifted = |snapshot: &SportsSnapshot| {
        snapshot
            .options
            .iter()
            .find(|option| option.option.channel.channel == ARENA[0])
            .unwrap()
            .clone()
    };
    let before = shifted(&app.query(NOW + 1));
    assert_eq!(before.option.status, WatchStatus::Possible);

    let channel = ContentId::from_stored(ARENA[0]);
    app.store
        .rename_channel(app.source, &channel, Some("My Generated Arena"))
        .unwrap();
    let snapshot = app.query(NOW + 1);
    let after = shifted(&snapshot);
    assert_eq!(after.option.name, "My Generated Arena");
    assert_eq!(after.option.status, WatchStatus::Possible);
    assert_eq!(after.option.event, before.option.event);
    assert_eq!(after.option.revision, before.option.revision);
    assert!(snapshot.options.iter().any(|option| {
        option.option.channel.channel == ARENA[1] && option.option.status == WatchStatus::Confirmed
    }));
    assert!(matches!(
        block_on(
            app.owner
                .revalidate_sports(after, NOW + 1, InspectionControl::default())
        ),
        Err(InspectionError::StaleEvidence)
    ));
}

#[test]
fn an_unrelated_guide_namespace_does_not_need_bound_programs_to_rule_out_a_conflict() {
    let mut app = App::new();
    let listings = [
        (ARENA[0], NOW, Some(NOW + 2 * HOUR), FIRST),
        (ARENA[1], NOW, Some(NOW + 2 * HOUR), NON_SPORT),
    ];
    let match_kinds = [MatchKind::TvgId; 2];

    app.publish_with_guide(
        &listings,
        match_kinds,
        NOW,
        Some(&["generated-unrelated"]),
        &[],
    );
    assert_eq!(
        app.query(NOW + 1).options[0].option.status,
        WatchStatus::Confirmed
    );

    app.publish_with_guide(&listings, match_kinds, NOW, Some(&[ARENA[0]]), &[]);
    assert_eq!(
        app.query(NOW + 1).options[0].option.status,
        WatchStatus::Possible,
        "the same station ID in an enabled feed is an ambiguous binding"
    );

    app.publish(&listings, match_kinds, NOW);
    assert_eq!(
        app.query(NOW + 1).options[0].option.status,
        WatchStatus::Possible,
        "an enabled feed with no accepted namespace cannot rule out a collision"
    );
}

#[test]
fn inferred_and_trimmed_ends_and_conflicting_manual_bindings_abstain() {
    let mut app = App::new();
    let listings = [
        (ARENA[0], NOW, None, FIRST),
        (ARENA[0], NOW + HOUR, Some(NOW + 2 * HOUR), NON_SPORT),
        (
            ARENA[1],
            NOW,
            Some(NOW + HOUR + 120),
            "NBA: East Bay vs Summit",
        ),
        (ARENA[1], NOW + HOUR, Some(NOW + 2 * HOUR), NON_SPORT),
    ];
    app.publish(&listings, [MatchKind::TvgId; 2], NOW);
    let weak = app.query(NOW + 1);
    assert_eq!(weak.coverage, GuideCoverage::Unknown);
    assert_eq!(weak.options.len(), 2);
    assert!(
        weak.options
            .iter()
            .all(|option| option.option.status == WatchStatus::Possible)
    );
    assert!(matches!(
        block_on(app.owner.revalidate_sports(
            weak.options[0].clone(),
            NOW + 1,
            InspectionControl::default()
        )),
        Err(InspectionError::StaleEvidence)
    ));

    let id = ContentId::from_stored(ARENA[0]);
    app.store
        .set_epg_override(app.source, &id, Some(&EpgOverride::Disabled))
        .unwrap();
    let disabled = app.query(NOW + 1);
    assert_eq!(
        disabled.options.len(),
        1,
        "pending no-guide choice revokes the old binding"
    );
    app.store
        .set_epg_override(
            app.source,
            &id,
            Some(&EpgOverride::for_feed(FEED, ARENA[0])),
        )
        .unwrap();
    let fixed = [
        (ARENA[0], NOW, Some(NOW + HOUR), FIRST),
        (ARENA[0], NOW + HOUR, Some(NOW + 2 * HOUR), NON_SPORT),
        (ARENA[1], NOW, Some(NOW + 2 * HOUR), NON_SPORT),
    ];
    app.publish(&fixed, [MatchKind::Override, MatchKind::TvgId], NOW);
    assert_eq!(
        app.query(NOW + 1).options[0].option.status,
        WatchStatus::Confirmed
    );
    app.store
        .set_epg_override(
            app.source,
            &id,
            Some(&EpgOverride::for_feed(FEED, "generated-station-not-loaded")),
        )
        .unwrap();
    assert!(
        app.query(NOW + 1).options.is_empty(),
        "prior binding is superseded by explicit remap"
    );
}

#[test]
fn frozen_guide_does_not_renew_watch_and_follow_survives_backup() {
    let mut app = App::new();
    let listings = [
        (ARENA[0], NOW, Some(NOW + 2 * HOUR), FIRST),
        (ARENA[1], NOW, Some(NOW + 2 * HOUR), NON_SPORT),
    ];
    app.publish(&listings, [MatchKind::TvgId; 2], NOW);
    let team = TeamKey("nba:northport".into());
    let follows = block_on(
        app.owner
            .set_sports_follow(SportsFollow::Team(team.clone()), FollowState::Following),
    )
    .unwrap();
    assert!(follows.teams.contains(&team));
    let later = NOW + 48 * HOUR;
    app.store.set_clock(|| NOW + 48 * HOUR);
    app.publish(&listings, [MatchKind::TvgId; 2], later);
    let frozen = app.query(later);
    assert_eq!(frozen.coverage, GuideCoverage::Stale);
    assert_eq!(frozen.options[0].option.status, WatchStatus::Stale);
    assert!(frozen.follows.teams.contains(&team));

    let backup = app.directory.path().join("generated-backup.sqlite");
    app.store.snapshot_to(&backup).unwrap();
    let backup = Store::open(backup).unwrap();
    assert_eq!(
        backup.sports_follows().unwrap(),
        vec![iptv_runtime::inspection::SportsPreference::Team(team.0)]
    );
    let loaded = backup
        .load_epg(app.source, &EpgWindow::from(NOW, 4))
        .unwrap();
    assert_eq!(
        loaded
            .programs(&ChannelKey::new(ARENA[0]), NOW, NOW + 2 * HOUR)
            .count(),
        0
    );
}

#[test]
fn complete_eligible_empty_is_distinct_from_an_all_blocked_lineup() {
    let mut app = App::new();
    app.publish(
        &[
            (ARENA[0], NOW, Some(NOW + 2 * HOUR), NON_SPORT),
            (ARENA[1], NOW, Some(NOW + 2 * HOUR), NON_SPORT),
        ],
        [MatchKind::TvgId; 2],
        NOW,
    );
    let local = app.query(NOW + 1);
    assert_eq!(local.coverage, GuideCoverage::Complete);
    assert!(local.events.is_empty());
    for channel in ARENA {
        app.store
            .set_guide_block(app.source, BlockKind::Channel, channel, true)
            .unwrap();
    }
    let blocked = app.query(NOW + 1);
    assert_eq!(blocked.coverage, GuideCoverage::Unknown);
    assert!(blocked.events.is_empty());

    let result = app.owner.inspect_channel(
        ChannelRef {
            source: app.source,
            content: ContentId::from_stored(ARENA[0]),
        },
        InspectionControl::default(),
    );
    assert!(
        block_on(result).is_ok(),
        "Sports hard-block filtering is narrower than generic inspection"
    );
}

#[test]
fn foreground_reminder_uses_current_event_and_preference_and_duplicate_taps_never_tune() {
    use iptv_core::sports::reminders::Delivery;
    use iptv_runtime::{LocalTask, RuntimeEvent};
    use std::cell::RefCell;
    use std::collections::VecDeque;

    let mut app = App::new();
    app.publish(
        &[
            (ARENA[0], NOW, Some(NOW + HOUR), NON_SPORT),
            (ARENA[0], NOW + HOUR, Some(NOW + 2 * HOUR), FIRST),
            (ARENA[1], NOW, Some(NOW + 2 * HOUR), NON_SPORT),
        ],
        [MatchKind::TvgId; 2],
        NOW,
    );
    let now = NOW + HOUR - 60;
    let window = Interval::new(NOW, NOW + 2 * HOUR).unwrap();
    let snapshot = app.query(now);
    let event = snapshot.search("lake")[0];
    let task_queue: Rc<RefCell<VecDeque<LocalTask>>> = Default::default();
    let enqueue = task_queue.clone();
    app.owner.bind_tasks(
        move |task| enqueue.borrow_mut().push_back(task),
        |_| Box::pin(std::future::ready(())),
    );
    let deliveries: Rc<RefCell<Vec<_>>> = Default::default();
    let seen = deliveries.clone();
    app.owner.bind(move |event| {
        if let RuntimeEvent::SportsReminderDue(alarm) = event {
            seen.borrow_mut().push(alarm);
        }
    });
    assert_eq!(app.owner.sports_reminder_delivery(), Delivery::Foreground);
    let game = event.interval.unwrap();
    let original = block_on(
        app.owner
            .upsert_sports_reminder(event.key.clone(), 120, game, now),
    )
    .unwrap();
    let edited = block_on(
        app.owner
            .upsert_sports_reminder(event.key.clone(), 180, game, now),
    )
    .unwrap();
    assert_eq!(original.key, edited.key);
    assert_eq!(edited.revision, original.revision + 1);
    assert_eq!(
        block_on(app.owner.list_sports_reminders()).unwrap(),
        vec![edited.clone()]
    );
    let original_schedule = app.owner.schedule();

    app.owner.schedule_sports_reminders(&snapshot, now);
    run_reminder_tasks(&task_queue);
    let alarm = deliveries.borrow()[0].clone();
    assert_eq!(alarm.revision, edited.revision);
    assert_eq!(alarm.event, event.key);
    assert_eq!(alarm.kickoff, NOW + HOUR);
    app.owner.quiesce_sports_reminders();
    app.owner.schedule_sports_reminders(&snapshot, now);
    run_reminder_tasks(&task_queue);
    assert_eq!(deliveries.borrow().len(), 1);

    let from_tap = block_on(app.owner.resolve_sports_reminder_tap(
        alarm.clone(),
        window,
        now,
        InspectionControl::default(),
    ))
    .unwrap()
    .unwrap();
    assert_eq!(from_tap.key, event.key);
    assert!(Rc::ptr_eq(&original_schedule, &app.owner.schedule()));
    block_on(app.owner.cancel_sports_reminder(edited.key)).unwrap();
    assert!(
        block_on(app.owner.resolve_sports_reminder_tap(
            alarm,
            window,
            now,
            InspectionControl::default(),
        ))
        .unwrap()
        .is_none(),
        "a canceled preference must retire old taps"
    );
}

#[test]
fn consolidated_matchups_pool_staggered_channels_and_keep_airing_dismissals() {
    for (_, title, _) in CONSOLIDATION_CASES {
        let mut app = App::new();
        let start = NOW;
        let now = start + HOUR;
        for offset in [10, 25, 59, 70] {
            let later = start + offset * 60;
            app.publish_matchups(&[
                (ARENA[0], start, Some(start + 2 * HOUR), title),
                (ARENA[1], later, Some(later + 2 * HOUR), title),
            ]);
            let snapshot = app.query(now);
            assert_eq!(snapshot.events.len(), 1, "{title}, offset {offset}");
            let event = &snapshot.events[0];
            assert_eq!(event.interval.unwrap().start(), start);
            assert_eq!(snapshot.search(&event.participants[0].name), vec![event]);
            assert_eq!(snapshot.options.len(), 2);
            for choice in &snapshot.options {
                assert_eq!(choice.option.event, event.key);
                assert_eq!(choice.option.status, WatchStatus::Confirmed);
                assert!(
                    block_on(app.owner.revalidate_sports(
                        choice.clone(),
                        now,
                        InspectionControl::default(),
                    ))
                    .is_ok()
                );
            }
        }
        let before = app.query(now);
        let later = before
            .options
            .iter()
            .find(|choice| choice.option.channel.channel == ARENA[1])
            .unwrap();
        block_on(app.owner.dismiss_sports_option(later)).unwrap();
        let after = app.query(now);
        assert_eq!(after.events, before.events);
        for choice in &after.options {
            let status = if choice.option.channel.channel == ARENA[1] {
                WatchStatus::Restricted
            } else {
                WatchStatus::Confirmed
            };
            assert_eq!(choice.option.status, status);
        }
    }
}

#[test]
fn saved_notification_revalidates_the_original_preference_after_projection() {
    let mut app = App::new();
    let start = NOW + HOUR;
    let first = (ARENA[0], start, Some(start + HOUR), FIRST);
    let later = (ARENA[1], start + 25 * 60, Some(start + 2 * HOUR), FIRST);
    app.publish_matchups(&[later]);
    let before = app.query(NOW);
    let original = &before.events[0];
    let game = original.interval.unwrap();
    let saved = block_on(
        app.owner
            .upsert_sports_reminder(original.key.clone(), 120, game, NOW),
    )
    .unwrap();
    app.publish_matchups(&[first, later]);
    let window = Interval::new(NOW, NOW + 3 * HOUR).unwrap();
    let prepare = || {
        block_on(app.owner.prepare_saved_sports_reminder_tap(
            saved.key.clone(),
            window,
            NOW,
            InspectionControl::default(),
        ))
        .unwrap()
        .expect("saved notification can open before delivery")
    };

    let pending = prepare();
    let edited = block_on(
        app.owner
            .upsert_sports_reminder(original.key.clone(), 180, game, NOW),
    )
    .unwrap();
    assert_eq!(edited.key, saved.key);
    assert_ne!(edited.revision, saved.revision);
    let (snapshot, event) = block_on(pending.finish()).unwrap().unwrap();
    assert_eq!(event, original.key);
    let projected = snapshot
        .links
        .projected(&event)
        .expect("consolidated event");
    assert_ne!(projected, &event);
    assert!(
        snapshot
            .events
            .iter()
            .any(|candidate| &candidate.key == projected)
    );

    let pending = prepare();
    block_on(app.owner.cancel_sports_reminder(saved.key.clone())).unwrap();
    let recreated =
        block_on(
            app.owner
                .upsert_sports_reminder(original.key.clone(), 180, game, NOW),
        )
        .unwrap();
    assert_ne!(recreated.key, saved.key);
    assert!(block_on(pending.finish()).unwrap().is_none());

    let control = InspectionControl::default();
    control.cancel.cancel();
    assert!(
        block_on(
            app.owner
                .prepare_saved_sports_reminder_tap(saved.key, window, NOW, control)
        )
        .unwrap()
        .is_none(),
        "a missing preference stops before the cancellable inspection"
    );
}

#[test]
fn premier_league_guide_sources_are_manual_only() {
    use iptv_core::sports::{Event, EventKey, EventStatus, FixtureRef, Team, VenueRole};
    use iptv_runtime::sports::GuideCandidateReason;
    use iptv_runtime::sports::fixtures::{
        FixtureConsent, FixtureCoverage, FixtureRecord, FixtureWindow, SyntheticProvider,
    };

    let mut app = App::new();
    let league = LeagueKey("premier-league".into());
    let team = |id, name: &str, initials: &str| Team {
        key: TeamKey::fixture("espn", "soccer", &league.0, id),
        name: name.into(),
        initials: initials.into(),
        short_name: None,
    };
    let followed = team("991003", "West Halden United", "WHU").key;
    let cup = "FA Cup: West Halden United v Pennyford Town";
    let league_only = "Live Premier League Football";
    let kickoff = NOW + HOUR / 2;
    let end = NOW + 2 * HOUR;
    let now = kickoff + 60;
    app.publish_matchups(&[
        (ARENA[0], kickoff, Some(end), league_only),
        (ARENA[1], kickoff, Some(end), cup),
    ]);
    let scope = FixtureWindow::new(league.clone(), Interval::new(NOW, end).unwrap()).unwrap();
    let event = Event {
        key: EventKey("generated-league-fixture".into()),
        league: league.clone(),
        participants: vec![
            team("991001", "Thornwick United", "THU"),
            team("991005", "Calderby Rovers", "CAL"),
        ],
        interval: Interval::new(kickoff, end),
        status: EventStatus::Live,
        scores: None,
    };
    let record = FixtureRecord {
        identity: FixtureRef {
            provider: "generated-schedule".into(),
            league: league.0,
            sport: "soccer".into(),
            event: "generated-match".into(),
        },
        event: event.clone(),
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
    };
    app.owner
        .set_synthetic_sports_provider(Some(Arc::new(SyntheticProvider::new(
            vec![record],
            FixtureCoverage::Complete,
        ))));
    app.owner.set_sports_fixtures_visible(true);
    app.owner
        .set_sports_fixture_consent(FixtureConsent::OptedIn);
    block_on(app.owner.refresh_sports_fixtures(scope, now)).unwrap();

    assert!(app.query(now).guide_cup_airings(&followed).is_empty());
    block_on(
        app.owner
            .set_sports_follow(SportsFollow::Team(followed.clone()), FollowState::Following),
    )
    .unwrap();
    let snapshot = app.query(now);
    assert_eq!(snapshot.events, [event]);
    let [choice] = snapshot.options.as_slice() else {
        panic!("expected only the league fixture's unverified candidate");
    };
    assert_eq!(choice.option.channel.channel, ARENA[0]);
    assert_eq!(choice.option.status, WatchStatus::Possible);
    assert_eq!(
        choice.guide_candidate_reason(),
        Some(GuideCandidateReason::LeagueOnly)
    );
    assert_eq!(choice.listing_title(), Some(league_only));
    let mut unproven = choice.clone();
    unproven.option.status = WatchStatus::Confirmed;
    assert!(matches!(
        block_on(
            app.owner
                .revalidate_sports(unproven, now, InspectionControl::default())
        ),
        Err(InspectionError::StaleEvidence)
    ));

    let [guide_cup] = snapshot.guide_cup_airings(&followed) else {
        panic!("expected the followed club's guide-only cup listing");
    };
    assert_eq!(guide_cup.competition, "FA Cup");
    assert_eq!(guide_cup.title, cup);
    assert_eq!(guide_cup.channel.channel, ARENA[1]);
    assert_eq!(guide_cup.airing.start(), kickoff);

    for rejected in [
        "FA Cup Replay: West Halden United v Pennyford Town",
        "FA Cup: FT: West Halden United 2 Pennyford Town 1",
    ] {
        app.publish_matchups(&[(ARENA[1], kickoff, Some(end), rejected)]);
        let snapshot = app.query(now);
        assert!(
            snapshot.guide_cup_airings(&followed).is_empty(),
            "{rejected}"
        );
        assert!(snapshot.options.is_empty(), "{rejected}");
    }
}

#[test]
fn consolidated_matchups_keep_a_fixture_and_leave_the_conflict_in_the_guide() {
    use iptv_core::sports::{EventKey, EventStatus, FixtureRef, VenueRole};
    use iptv_runtime::sports::fixtures::{
        FixtureConsent, FixtureCoverage, FixtureRecord, FixtureWindow, SyntheticProvider,
    };

    for (league, title, conflict) in CONSOLIDATION_CASES {
        let mut app = App::new();
        let now = NOW + HOUR;
        // The verified guide listing begins earlier than the provider kickoff.
        let listings = [
            (ARENA[0], NOW, Some(NOW + 2 * HOUR), title),
            (ARENA[1], NOW + 60, Some(NOW + 2 * HOUR), conflict),
        ];
        app.publish_matchups(&listings[..1]);
        let previous = app.query(now);
        let mut event = previous.events[0].clone();
        let prior_key = event.key.clone();
        event.key = EventKey(format!("generated-{league}-fixture"));
        event.interval = Interval::new(NOW + 5 * 60, NOW + 2 * HOUR);
        event.status = EventStatus::Live;
        event.scores = Some([2, 0]);
        let roles = if league == "nfl" {
            [VenueRole::Away, VenueRole::Home]
        } else {
            [VenueRole::Home, VenueRole::Away]
        };
        let record = FixtureRecord {
            identity: FixtureRef {
                provider: "generated-schedule".into(),
                league: league.into(),
                sport: "generated-team-sport".into(),
                event: "generated-match".into(),
            },
            event: event.clone(),
            matchup_names: Vec::new(),
            matchup_abbreviations: Vec::new(),
            event_label: None,
            roles: roles.to_vec(),
            season: None,
            edition: None,
            broadcasts: Vec::new(),
            logos: Vec::new(),
            directory_logos: Vec::new(),
            completed_at: None,
        };
        app.publish_matchups(&listings);
        let guide_only = app.query(now);
        assert_eq!(guide_only.events.len(), 1, "earlier verified listing wins");
        assert_eq!(guide_only.events[0].key, prior_key);

        app.owner
            .set_synthetic_sports_provider(Some(Arc::new(SyntheticProvider::new(
                vec![record],
                FixtureCoverage::Complete,
            ))));
        app.owner
            .set_sports_fixture_consent(FixtureConsent::OptedIn);
        app.owner.set_sports_fixtures_visible(true);
        let scope = FixtureWindow::new(
            LeagueKey(league.into()),
            Interval::new(NOW, NOW + 2 * HOUR).unwrap(),
        )
        .unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(app.owner.refresh_sports_fixtures(scope, now))
            .unwrap();

        let joined = app.query(now);
        assert_eq!(joined.events, vec![event.clone()]);
        assert_eq!(joined.venue_roles(&event.key), roles);
        assert!(joined.venue_roles(&prior_key).is_empty());
        assert_eq!(joined.links.projected(&prior_key), Some(&event.key));
        assert_eq!(joined.links.canonical(&prior_key), None);
        assert_eq!(joined.options.len(), 1);
        assert_eq!(joined.options[0].option.channel.channel, ARENA[0]);
        let loaded = app
            .store
            .load_epg(app.source, &EpgWindow::from(NOW, 4))
            .unwrap();
        assert!(
            loaded
                .programs(&ChannelKey::new(ARENA[1]), NOW, NOW + 2 * HOUR)
                .any(|program| program.title() == conflict)
        );
    }
}

#[test]
fn consolidated_matchups_keep_an_unknown_opponents_channel_unverified() {
    for ((_, title, _), partial) in CONSOLIDATION_CASES.into_iter().zip([
        "NFL: Ridgefield at TBA",
        "Premier League: Thornwick United v TBA",
    ]) {
        let mut app = App::new();
        app.publish_matchups(&[
            (ARENA[0], NOW, Some(NOW + 2 * HOUR), partial),
            (ARENA[1], NOW + 60, Some(NOW + 2 * HOUR), title),
        ]);
        let snapshot = app.query(NOW + HOUR);
        let [event] = snapshot.events.as_slice() else {
            panic!("expected one game for {partial}");
        };
        assert_eq!(event.participants.len(), 2);
        assert_eq!(event.interval.unwrap().start(), NOW + 60);
        assert_eq!(snapshot.options.len(), 2);
        for choice in &snapshot.options {
            assert_eq!(choice.option.event, event.key);
            assert_eq!(
                choice.option.status,
                if choice.option.channel.channel == ARENA[0] {
                    WatchStatus::Possible
                } else {
                    WatchStatus::Confirmed
                }
            );
        }
    }
}

#[test]
fn consolidated_matchups_deliver_a_reminder_for_the_later_listing_once() {
    use iptv_runtime::{LocalTask, RuntimeEvent};
    use std::cell::RefCell;
    use std::collections::VecDeque;

    for (_, title, _) in CONSOLIDATION_CASES {
        let mut app = App::new();
        let kickoff = NOW + HOUR;
        let later = kickoff + 25 * 60;
        let now = kickoff - 60;
        let first_listing = (ARENA[0], kickoff, Some(kickoff + HOUR), title);
        let later_listing = (ARENA[1], later, Some(later + HOUR), title);
        app.publish_matchups(&[later_listing]);
        let before = app.query(now);
        let event = &before.events[0];
        let original = block_on(app.owner.upsert_sports_reminder(
            event.key.clone(),
            120,
            event.interval.unwrap(),
            now,
        ))
        .unwrap();
        app.publish_matchups(&[first_listing, later_listing]);
        let after = app.query(now);
        assert_eq!(after.events.len(), 1);
        let canonical = &after.events[0].key;
        assert_ne!(canonical, &original.event);
        assert_eq!(after.links.projected(&original.event), Some(canonical));

        let tasks: Rc<RefCell<VecDeque<LocalTask>>> = Default::default();
        let enqueue = tasks.clone();
        app.owner.bind_tasks(
            move |task| enqueue.borrow_mut().push_back(task),
            |_| Box::pin(std::future::ready(())),
        );
        let deliveries: Rc<RefCell<Vec<_>>> = Default::default();
        let seen = deliveries.clone();
        app.owner.bind(move |event| {
            if let RuntimeEvent::SportsReminderDue(alarm) = event {
                seen.borrow_mut().push(alarm);
            }
        });
        for _ in 0..2 {
            app.owner.schedule_sports_reminders(&after, now);
            run_reminder_tasks(&tasks);
            app.owner.quiesce_sports_reminders();
        }
        app.publish_matchups(&[first_listing]);
        let after = app.query(now);
        assert_eq!(after.links.projected(&original.event), Some(canonical));
        let additional = block_on(app.owner.upsert_sports_reminder(
            canonical.clone(),
            120,
            after.events[0].interval.unwrap(),
            now,
        ))
        .unwrap();
        app.owner.schedule_sports_reminders(&after, now);
        run_reminder_tasks(&tasks);
        let delivered = deliveries.borrow();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].key, original.key);
        assert_eq!(delivered[0].kickoff, kickoff);
        let tapped = block_on(app.owner.resolve_sports_reminder_tap(
            delivered[0].clone(),
            Interval::new(NOW, NOW + 2 * HOUR).unwrap(),
            now,
            InspectionControl::default(),
        ))
        .unwrap()
        .unwrap();
        assert_eq!(&tapped.key, canonical);
        block_on(
            app.owner
                .cancel_sports_reminders(vec![original.key, additional.key]),
        )
        .unwrap();
        assert!(
            block_on(app.owner.list_sports_reminders())
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn relaunch_rebuilds_the_kickoff_wake_after_an_advance_receipt() {
    kickoff_after_advance(KickoffEdit::None);
}

#[test]
fn kickoff_rechecks_the_preference_even_if_the_timer_plan_is_still_active() {
    kickoff_after_advance(KickoffEdit::Cancel);
}

#[test]
fn kickoff_survives_saving_an_unrelated_reminder_at_the_wake() {
    kickoff_after_advance(KickoffEdit::UnrelatedSave);
}

#[test]
fn kickoff_rechecks_a_rescheduled_time_before_publishing_the_old_matchup() {
    kickoff_after_advance(KickoffEdit::MoveKickoff);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KickoffEdit {
    None,
    Cancel,
    UnrelatedSave,
    MoveKickoff,
}

fn kickoff_after_advance(edit: KickoffEdit) {
    use iptv_core::sports::{EventKey, reminders::Delivery};
    use iptv_runtime::{LocalTask, RuntimeEvent};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::time::Duration;

    let mut app = App::new();
    let kickoff = NOW + HOUR;
    let now = kickoff - 60;
    app.publish(
        &[(ARENA[0], kickoff, Some(NOW + 2 * HOUR), FIRST)],
        [MatchKind::TvgId; 2],
        NOW,
    );
    let snapshot = app.query(now);
    let event = snapshot.search("lake")[0];
    let reminder = block_on(app.owner.upsert_sports_reminder(
        event.key.clone(),
        600,
        event.interval.unwrap(),
        now,
    ))
    .unwrap();
    let alarm = reminder.alarm(event, now, Delivery::Foreground).unwrap();
    assert!(app.store.claim_sports_alarm(&alarm).unwrap());

    let mut ports = Ports::new(app.directory.path().into(), |_| {
        Ok(DatabaseKey::from_bytes(KEY))
    });
    ports.sports_reminder_delivery = Delivery::Foreground;
    let owner = Rc::new(Runtime::new(ports));
    owner.set_test_schedule(app.owner.schedule());
    assert!(app.owner.drain_services());
    app.owner = owner;
    iptv_runtime::stored::note_shown(&app.owner, Some(app.source));
    app.owner.start_services();

    let tasks: Rc<RefCell<VecDeque<LocalTask>>> = Default::default();
    let enqueue = Rc::clone(&tasks);
    let db_path = app.directory.path().join("iptv.sqlite");
    let owner = Rc::downgrade(&app.owner);
    app.owner.bind_tasks(
        move |task| enqueue.borrow_mut().push_back(task),
        move |delay| {
            assert!((Duration::from_secs(30)..=Duration::from_secs(60)).contains(&delay));
            if edit == KickoffEdit::Cancel {
                // A store change outside this plan must be noticed even
                // though its cancellation token has not been invalidated.
                Store::open_encrypted(&db_path, &DatabaseKey::from_bytes(KEY))
                    .unwrap()
                    .cancel_sports_reminder(&reminder.key)
                    .unwrap();
            } else if edit == KickoffEdit::MoveKickoff {
                // The new schedule is durable, but its UI publication and
                // replacement wake have not reached this owner yet.
                Store::open_encrypted(&db_path, &DatabaseKey::from_bytes(KEY))
                    .unwrap()
                    .reconcile_sports_reminders(kickoff, |event| {
                        (event == &reminder.event)
                            .then(|| Interval::new(kickoff + HOUR, kickoff + 2 * HOUR).unwrap())
                    })
                    .unwrap();
            } else if edit == KickoffEdit::UnrelatedSave {
                block_on(owner.upgrade().unwrap().upsert_sports_reminder(
                    EventKey("generated-unrelated-game".into()),
                    600,
                    Interval::new(kickoff + HOUR, kickoff + 2 * HOUR).unwrap(),
                    kickoff,
                ))
                .unwrap();
            }
            Box::pin(std::future::ready(()))
        },
    );
    let kickoffs = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&kickoffs);
    app.owner.bind(move |event| match event {
        RuntimeEvent::SportsReminderDue(_) => panic!("the advance receipt is durable"),
        RuntimeEvent::SportsReminderKickoff(kickoff) => seen.borrow_mut().push(kickoff),
        _ => {}
    });

    app.owner.schedule_sports_reminders(&snapshot, now);
    run_reminder_tasks(&tasks);
    let kickoffs = kickoffs.borrow();
    if matches!(edit, KickoffEdit::Cancel | KickoffEdit::MoveKickoff) {
        assert!(
            kickoffs.is_empty(),
            "the saved kickoff was retired before delivery"
        );
    } else {
        assert_eq!(
            kickoffs.len(),
            1,
            "the saved game should deliver kickoff once"
        );
        let notice = &kickoffs[0];
        assert_eq!(notice.key, alarm.key);
        assert_eq!(notice.event.participants, event.participants);
        assert!(notice.choice.option.confirms_live(&event.key, kickoff));
    }
}

fn run_reminder_tasks(
    tasks: &std::cell::RefCell<std::collections::VecDeque<iptv_runtime::LocalTask>>,
) {
    loop {
        let next = tasks.borrow_mut().pop_front();
        let Some(timer) = next else { return };
        block_on(timer);
    }
}

#[test]
fn partial_espn_games_keep_exact_local_watch_and_name_only_hints_separate() {
    verify_partial_espn_fixture(
        "nba",
        "basketball",
        NBA_BASKETBALL,
        "NBA 7: Northport vs Lake City",
        ["LC", "Northport"],
    );
    verify_partial_espn_fixture(
        "nfl",
        "football",
        NFL_FOOTBALL,
        "NFL 7: Ridgefield vs High Plains",
        ["HP", "Ridgefield"],
    );
}

#[test]
fn espn_broadcasters_suggest_eligible_lineup_feeds_without_watch_authority() {
    use iptv_core::sports::{
        BroadcastOffer, Event, EventKey, EventStatus, FixtureRef, LeagueKey, Team,
    };
    use iptv_runtime::sports::fixtures::{
        FixtureConsent, FixtureCoverage, FixtureRecord, FixtureWindow, SyntheticProvider,
    };

    let mut app = App::new();
    let stations = [
        (ARENA[0], "NBA Northport HD", None),
        ("team-copy", "NBA Northport SD", None),
        ("team-away", "NBA Lake City", None),
        ("affiliate-hd", "US | Generated North English HD", None),
        ("affiliate-sd", "US | Generated North English SD", None),
        (
            "affiliate-other-language",
            "US | Generated North Español HD",
            None,
        ),
        (
            "affiliate-other-region",
            "US | Generated South English HD",
            None,
        ),
        ("spanish", "Generated Mundo Español HD", None),
        ("other-audio", "Generated Mundo English HD", None),
        (
            "dual-es",
            "Generated Dual HD",
            Some("Generated Dual Español"),
        ),
        (
            "dual-en",
            "Generated Dual HD",
            Some("Generated Dual English"),
        ),
        (
            "empty-event-slot",
            "Generated Mundo Event 7",
            Some("Generated Mundo Español"),
        ),
        ("home", "Generated Cast Home HD", None),
        ("away", "Generated Cast Away HD", None),
        ("conflicting-game", "Generated Conflict HD", None),
        ("conflicting-copy", "Generated Conflict SD", None),
        ("paused-game", "Generated Baseball HD", None),
        (
            "verified-copy",
            "NBA Northport UHD",
            Some("Generated First Run"),
        ),
        (
            "local-market",
            "Generated Channel 11",
            Some("US | Generated Local"),
        ),
        ("other-market", "CA | Generated Local", None),
        (
            "named-event-slot",
            "Sports | NBA 8: Northport vs Lake City",
            None,
        ),
        (
            "hidden",
            "Generated Hidden Feed",
            Some("Generated Mundo Español"),
        ),
        (
            "blocked",
            "Generated Blocked Feed",
            Some("Generated Mundo Español"),
        ),
    ];
    app.catalog = common::catalog(stations.len(), 1, "generated");
    app.catalog.groups[0].name = "NBA".into();
    for (channel, (id, name, epg_name)) in app.catalog.channels.iter_mut().zip(stations) {
        channel.id = ContentId::from_stored(id);
        channel.name = name.into();
        channel.epg_id = Some(id.into());
        channel.epg_name = epg_name.map(str::to_owned);
    }
    common::replace(&mut app.store, app.source, &app.catalog);
    app.store
        .set_hidden(app.source, &ContentId::from_stored("hidden"), true)
        .unwrap();
    app.store
        .set_guide_block(app.source, BlockKind::Channel, "blocked", true)
        .unwrap();

    let kickoff = NOW + 15 * 60;
    app.publish_with_guide(
        &[
            (ARENA[0], kickoff, Some(NOW + 2 * HOUR), FIRST),
            ("affiliate-hd", NOW, Some(kickoff), NON_SPORT),
            ("named-event-slot", NOW, Some(kickoff), NON_SPORT),
            ("conflicting-game", kickoff, Some(NOW + 2 * HOUR), NEXT),
            (
                "paused-game",
                kickoff,
                Some(NOW + 2 * HOUR),
                "MLB: Copper Coast vs Pine Island",
            ),
        ],
        std::iter::repeat_n(MatchKind::TvgId, stations.len()),
        NOW,
        None,
        &[AiringMetadata {
            channel: "paused-game",
            sub_title: None,
            description: None,
            category: Some("Baseball"),
            broadcast: Broadcast::Live,
        }],
    );
    let league = LeagueKey("nba".into());
    let key = EventKey("generated-broadcast-game".into());
    let record = FixtureRecord {
        identity: FixtureRef {
            provider: "espn".into(),
            sport: "basketball".into(),
            league: league.0.clone(),
            event: key.0.clone(),
        },
        event: Event {
            key: key.clone(),
            league: league.clone(),
            participants: [("northport", "Northport"), ("lake-city", "Lake City")]
                .map(|(id, name)| Team {
                    key: TeamKey(format!("nba:{id}")),
                    name: name.into(),
                    initials: String::new(),
                    short_name: None,
                })
                .into(),
            interval: Interval::new(kickoff, NOW + 2 * HOUR),
            status: EventStatus::Live,
            scores: None,
        },
        matchup_names: Vec::new(),
        matchup_abbreviations: Vec::new(),
        event_label: None,
        roles: Vec::new(),
        season: None,
        edition: None,
        broadcasts: [
            (
                "Generated Arena Network",
                Some("Generated North"),
                "en",
                "Home",
            ),
            ("Generated Mundo", None, "es", "National"),
            ("Generated Dual", None, "en", "National"),
            ("Generated Dual", None, "es", "National"),
            ("Generated Cast", None, "en", "Home"),
            ("Generated Conflict", None, "en", "National"),
            ("Generated Baseball", None, "en", "National"),
            ("Generated First Run", None, "en", "National"),
            ("Generated Local", None, "en", "United States"),
        ]
        .map(|(network, affiliate, language, region)| BroadcastOffer {
            network: network.into(),
            affiliate: affiliate.map(str::to_owned),
            language: Some(language.into()),
            region: Some(region.into()),
        })
        .into(),
        logos: Vec::new(),
        directory_logos: Vec::new(),
        completed_at: None,
    };
    app.owner
        .set_synthetic_sports_provider(Some(Arc::new(SyntheticProvider::new(
            vec![record],
            FixtureCoverage::Partial,
        ))));
    app.owner
        .set_sports_fixture_consent(FixtureConsent::OptedIn);
    app.owner.set_sports_fixtures_visible(true);
    let scope = FixtureWindow::new(league, Interval::new(NOW, NOW + 2 * HOUR).unwrap()).unwrap();
    let now = kickoff + 1;
    block_on(app.owner.refresh_sports_fixtures(scope, now)).unwrap();

    let snapshot = app.query(now);
    assert!(snapshot.events.iter().all(|event| event.league.0 == "nba"));
    assert!(
        snapshot
            .options
            .iter()
            .all(|choice| choice.option.channel.channel != "paused-game")
    );
    let event = snapshot.links.canonical(&key).unwrap();
    let choices: Vec<_> = snapshot
        .options
        .iter()
        .filter(|choice| &choice.option.event == event)
        .collect();
    assert_eq!(choices[0].option.status, WatchStatus::Confirmed);
    assert_eq!(choices[0].option.channel.channel, ARENA[0]);
    let suggested: std::collections::BTreeSet<_> = choices[1..]
        .iter()
        .map(|choice| choice.option.channel.channel.as_str())
        .collect();
    assert_eq!(
        suggested,
        std::collections::BTreeSet::from([
            "affiliate-hd",
            "dual-en",
            "dual-es",
            "home",
            "local-market",
            "named-event-slot",
            "spanish",
            "team-away",
        ])
    );
    assert_eq!(suggested.len(), choices.len() - 1);
    for choice in &choices[1..] {
        assert_eq!(choice.option.status, WatchStatus::Possible);
        assert!(!choice.can_dismiss());
        assert!(matches!(
            block_on(app.owner.revalidate_sports(
                (*choice).clone(),
                now,
                InspectionControl::default()
            )),
            Err(InspectionError::StaleEvidence)
        ));
    }
    let persisted = Store::open_encrypted(
        app.directory.path().join("iptv.sqlite"),
        &DatabaseKey::from_bytes(KEY),
    )
    .unwrap();
    let approvals = persisted.sports_fixture_approvals().unwrap();
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0].airing.channel.content.as_str(), ARENA[0]);

    app.owner
        .set_sports_fixture_consent(FixtureConsent::Disabled);
    let without_fixtures = app.query(now);
    assert!(without_fixtures.options.iter().all(|choice| {
        choice.option.channel.channel != "affiliate-hd"
            && choice.option.channel.channel != "named-event-slot"
            && choice.option.channel.channel != "team-away"
    }));
}

#[test]
fn duplicate_guide_listings_share_a_game_without_verifying_a_feed() {
    let mut app = App::new();
    let later_game = NOW + 3 * 24 * HOUR;
    app.publish(
        &[
            (ARENA[0], NOW, Some(NOW + HOUR), FIRST),
            (ARENA[1], NOW, None, FIRST),
            (ARENA[0], NOW + 90 * 60, Some(NOW + 2 * HOUR), FIRST),
            (ARENA[1], NOW + HOUR, Some(NOW + 2 * HOUR), NON_SPORT),
            (ARENA[0], later_game, Some(later_game + HOUR), FIRST),
        ],
        [MatchKind::TvgId; 2],
        NOW,
    );

    let now = NOW + 60;
    let snapshot = block_on(app.owner.query_sports(
        Interval::new(NOW, later_game + 2 * HOUR).unwrap(),
        now,
        InspectionControl::default(),
    ))
    .unwrap();
    assert_eq!(snapshot.events.len(), 3, "keep the separate later listings");
    assert_eq!(snapshot.search("Northport").len(), 3);
    assert_eq!(snapshot.events[2].interval.unwrap().start(), later_game);
    let game = &snapshot.events[0];
    let choices: Vec<_> = snapshot
        .options
        .iter()
        .filter(|choice| choice.option.event == game.key)
        .collect();
    assert_eq!(choices.len(), 2);
    assert_eq!(choices[0].option.status, WatchStatus::Confirmed);
    let possible = choices
        .iter()
        .find(|choice| choice.option.channel.channel == ARENA[1])
        .unwrap();
    assert_eq!(possible.option.status, WatchStatus::Possible);
    assert!(
        block_on(app.owner.revalidate_sports(
            (*possible).clone(),
            now,
            InspectionControl::default()
        ))
        .is_err()
    );
    let verified = choices
        .iter()
        .find(|choice| choice.option.channel.channel == ARENA[0])
        .unwrap();
    assert_eq!(verified.option.status, WatchStatus::Confirmed);
}

fn verify_partial_espn_fixture(
    league: &str,
    sport: &str,
    airing_title: &str,
    channel_label: &str,
    aliases: [&str; 2],
) {
    use iptv_core::sports::{Event, EventKey, EventStatus, FixtureRef, LeagueKey, Team};
    use iptv_runtime::sports::fixtures::{
        FixtureConsent, FixtureCoverage, FixtureRecord, FixtureWindow, SyntheticProvider,
    };

    let mut app = App::new();
    app.catalog.channels[1].name = channel_label.to_owned();
    common::replace(&mut app.store, app.source, &app.catalog);
    app.publish(
        &[(ARENA[0], NOW, Some(NOW + 2 * HOUR), airing_title)],
        [MatchKind::TvgId; 2],
        NOW,
    );
    let now = NOW + 60;
    let prior = app.query(now);
    let local_choice = prior
        .options
        .iter()
        .find(|choice| choice.option.status == WatchStatus::Confirmed)
        .unwrap();
    let local_key = local_choice.option.event.clone();
    let local_admission = block_on(app.owner.revalidate_sports(
        local_choice.clone(),
        now,
        InspectionControl::default(),
    ))
    .unwrap();
    let league = LeagueKey(league.into());
    let fixture = |id: &str, offset| FixtureRecord {
        identity: FixtureRef {
            provider: "espn".into(),
            sport: sport.into(),
            league: league.0.clone(),
            event: id.into(),
        },
        event: Event {
            key: EventKey(id.into()),
            league: league.clone(),
            participants: ["provider-away", "provider-home"]
                .into_iter()
                .zip(aliases)
                .map(|(key, name)| Team {
                    key: TeamKey(key.into()),
                    name: name.into(),
                    initials: name.into(),
                    short_name: None,
                })
                .collect(),
            interval: Interval::new(NOW + offset, NOW + 2 * HOUR + offset),
            status: EventStatus::Live,
            scores: Some([7, 12]),
        },
        matchup_names: Vec::new(),
        matchup_abbreviations: Vec::new(),
        event_label: None,
        roles: Vec::new(),
        season: None,
        edition: None,
        broadcasts: Vec::new(),
        logos: Vec::new(),
        directory_logos: Vec::new(),
        completed_at: None,
    };
    let first = fixture("generated-first", 120);
    let remote_key = first.event.key.clone();
    let scope =
        FixtureWindow::new(league.clone(), Interval::new(NOW, NOW + 2 * HOUR).unwrap()).unwrap();
    let publish_fixtures = |owner: &Runtime, records| {
        owner.set_synthetic_sports_provider(Some(Arc::new(SyntheticProvider::new(
            records,
            FixtureCoverage::Partial,
        ))));
        owner.set_sports_fixture_consent(FixtureConsent::OptedIn);
        owner.set_sports_fixtures_visible(true);
        block_on(owner.refresh_sports_fixtures(scope.clone(), now)).unwrap();
    };
    publish_fixtures(&app.owner, vec![first.clone()]);
    let joined = app.query(now);
    assert_eq!(joined.fixture_coverage, FixtureCoverage::Partial);
    assert_eq!(joined.events.len(), 1);
    assert_eq!(joined.links.canonical(&remote_key), Some(&local_key));
    assert!(joined.fixture_event_keys().contains(&local_key));
    let game = joined
        .events
        .iter()
        .find(|event| event.key == local_key)
        .unwrap();
    assert_eq!(game.scores, Some([12, 7]));
    let official = first.event.interval.unwrap();
    assert_eq!(game.interval.unwrap().start(), official.start());
    assert_eq!(
        joined.reminder_time(game),
        first
            .event
            .interval
            .map(iptv_runtime::sports::ReminderTime::Kickoff)
    );
    assert_eq!(
        prior.reminder_time(&prior.events[0]),
        prior.events[0]
            .interval
            .map(iptv_runtime::sports::ReminderTime::Airing)
    );
    let confirmed = joined
        .options
        .iter()
        .find(|choice| {
            choice.option.event == local_key && choice.option.status == WatchStatus::Confirmed
        })
        .unwrap();
    assert!(confirmed.can_dismiss());
    assert_eq!(confirmed.option.airing.start(), NOW);
    let queue: Rc<std::cell::RefCell<std::collections::VecDeque<iptv_runtime::LocalTask>>> =
        Default::default();
    let enqueue = queue.clone();
    app.owner.bind_tasks(
        move |task| enqueue.borrow_mut().push_back(task),
        |_| Box::pin(std::future::ready(())),
    );
    let alarms = Rc::new(std::cell::RefCell::new(Vec::new()));
    let posted = alarms.clone();
    app.owner.bind(move |event| {
        if let iptv_runtime::RuntimeEvent::SportsReminderDue(alarm) = event {
            posted.borrow_mut().push(alarm);
        }
    });
    block_on(
        app.owner
            .upsert_sports_reminder(local_key.clone(), 120, official, now),
    )
    .unwrap();
    app.owner.schedule_sports_reminders(&joined, now);
    run_reminder_tasks(&queue);
    let alarm = alarms.borrow_mut().pop().expect("an advance notice is due");
    assert_eq!(alarm.kickoff, official.start());
    let notice = block_on(app.owner.resolve_sports_reminder_notice(
        alarm,
        scope.interval(),
        now,
        InspectionControl::default(),
    ))
    .unwrap()
    .unwrap();
    assert_eq!(
        notice.time,
        iptv_runtime::sports::ReminderTime::Kickoff(official)
    );

    let approval = block_on(app.owner.revalidate_sports(
        confirmed.clone(),
        now,
        InspectionControl::default(),
    ))
    .unwrap();
    assert!(app.owner.sports_live_row(&approval, now).is_ok());
    let hint = joined
        .options
        .iter()
        .find(|choice| {
            choice.option.event == local_key && choice.option.channel.channel == ARENA[1]
        })
        .unwrap();
    assert_eq!(hint.option.status, WatchStatus::Possible);
    assert!(!hint.can_dismiss());
    assert!(!app.owner.sports_can_start_over(hint, now));
    assert!(matches!(
        block_on(
            app.owner
                .revalidate_sports(hint.clone(), now, InspectionControl::default())
        ),
        Err(InspectionError::StaleEvidence)
    ));
    let persisted = Store::open_encrypted(
        app.directory.path().join("iptv.sqlite"),
        &DatabaseKey::from_bytes(KEY),
    )
    .unwrap();
    let saved = persisted.sports_fixture_approvals().unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].review_revision, "auto-espn-v1");
    assert_eq!(saved[0].airing.event, local_key.0);

    // A guide-only proof and its sealed admission must also lose authority
    // when there are now two plausible fixtures, even without a guide edit.
    publish_fixtures(
        &app.owner,
        vec![first.clone(), fixture("generated-conflict", 180)],
    );
    assert!(matches!(
        block_on(app.owner.revalidate_sports(
            local_choice.clone(),
            now,
            InspectionControl::default()
        )),
        Err(InspectionError::StaleEvidence)
    ));
    assert!(matches!(
        app.owner.sports_live_row(&local_admission, now),
        Err(InspectionError::StaleEvidence)
    ));
    publish_fixtures(&app.owner, vec![first.clone()]);

    app.publish(
        &[
            (ARENA[0], NOW, Some(NOW + 2 * HOUR), airing_title),
            (ARENA[1], NOW + 60, None, airing_title),
            (ARENA[1], NOW + HOUR, Some(NOW + 2 * HOUR), NON_SPORT),
        ],
        [MatchKind::TvgId; 2],
        NOW,
    );
    let with_possible = app.query(now);
    assert_eq!(with_possible.events.len(), 1);
    assert!(with_possible.options.iter().any(|choice| {
        choice.option.event == local_key
            && choice.option.channel.channel == ARENA[1]
            && choice.option.status == WatchStatus::Possible
            && choice.can_dismiss()
    }));

    app.publish(
        &[
            (ARENA[0], NOW, Some(NOW + 2 * HOUR), airing_title),
            (ARENA[1], NOW + 60, Some(NOW + 2 * HOUR + 60), airing_title),
        ],
        [MatchKind::TvgId; 2],
        NOW,
    );
    let corroborated = app.query(now);
    assert_eq!(corroborated.events.len(), 1);
    let displayed = &corroborated.events[0].key;
    assert_eq!(corroborated.links.canonical(&local_key), Some(displayed));
    assert_eq!(corroborated.links.canonical(&remote_key), Some(displayed));
    assert_eq!(corroborated.events[0].scores, Some([12, 7]));
    assert_eq!(corroborated.options.len(), 2);
    for choice in &corroborated.options {
        assert_eq!(&choice.option.event, displayed);
        assert_eq!(choice.option.status, WatchStatus::Confirmed);
        assert!(
            block_on(app.owner.revalidate_sports(
                choice.clone(),
                now,
                InspectionControl::default()
            ))
            .is_ok()
        );
    }

    let second = fixture("generated-second", 180);
    let second_key = second.event.key.clone();
    let previous = corroborated.options[0].clone();
    publish_fixtures(&app.owner, vec![first, second]);
    assert!(matches!(
        block_on(
            app.owner
                .revalidate_sports(previous, now, InspectionControl::default())
        ),
        Err(InspectionError::StaleEvidence)
    ));
    let ambiguous = app.query(now);
    assert_eq!(ambiguous.links.canonical(&remote_key), Some(&remote_key));
    assert_eq!(ambiguous.links.canonical(&second_key), Some(&second_key));
    assert!(
        !ambiguous.options.iter().any(|choice| {
            choice.option.event == remote_key || choice.option.event == second_key
        })
    );
    assert!(
        ambiguous
            .options
            .iter()
            .all(|choice| { choice.option.status != WatchStatus::Confirmed })
    );
    // A direct provider result can use a different event key from the same
    // exact guide airing. The original airing dismissal must still govern.
    app.owner
        .set_sports_fixture_consent(FixtureConsent::Disabled);
    let guide = app.query(now);
    let prior = guide
        .options
        .iter()
        .find(|choice| {
            choice.option.channel.channel == ARENA[0]
                && choice.option.status == WatchStatus::Confirmed
        })
        .unwrap();
    let mut direct = fixture("generated-direct", 12 * 60);
    direct.identity.provider = "generated-independent".into();
    let direct_key = direct.event.key.clone();
    publish_fixtures(&app.owner, vec![direct]);
    let projected = app.query(now);
    let replacement = projected
        .options
        .iter()
        .find(|choice| {
            choice.option.event == direct_key
                && choice.option.channel.channel == ARENA[0]
                && choice.option.status == WatchStatus::Confirmed
        })
        .unwrap();
    let approved = block_on(app.owner.revalidate_sports(
        replacement.clone(),
        now,
        InspectionControl::default(),
    ))
    .unwrap();
    block_on(app.owner.dismiss_sports_option(prior)).unwrap();
    assert!(matches!(
        app.owner.sports_live_row(&approved, now),
        Err(InspectionError::StaleEvidence)
    ));
    let refreshed = app.query(now);
    assert!(refreshed.options.iter().any(|choice| {
        choice.option.event == direct_key
            && choice.option.channel.channel == ARENA[0]
            && choice.option.status == WatchStatus::Restricted
    }));
}

#[test]
fn reviewed_fixture_link_is_reversible_and_never_transfers_a_local_dismissal() {
    use iptv_core::sports::{Event, EventKey, EventStatus, FixtureRef, LeagueKey, Team};
    use iptv_runtime::sports::fixtures::{
        FixtureConsent, FixtureCoverage, FixtureLinkApproval, FixtureRecord, FixtureWindow, Role,
        SyntheticProvider,
    };
    use iptv_runtime::{LocalTask, RuntimeEvent};
    use std::cell::RefCell;
    use std::collections::VecDeque;

    let mut app = App::new();
    let kickoff = NOW + HOUR;
    app.publish(
        &[
            (ARENA[0], kickoff, Some(NOW + 2 * HOUR), FIRST),
            (ARENA[1], NOW, Some(NOW + 2 * HOUR), NON_SPORT),
        ],
        [MatchKind::TvgId; 2],
        NOW,
    );
    let now = kickoff - 60;
    let window = Interval::new(NOW, NOW + 2 * HOUR).unwrap();
    let local = app.query(now);
    let choice = local.options[0].clone();
    let local_key = choice.option.event.clone();
    let remote_key = EventKey("generated-remote-fixture".into());
    let remote_teams = [
        TeamKey("generated-remote-a".into()),
        TeamKey("generated-remote-b".into()),
    ];
    let identity = FixtureRef {
        provider: "generated-reviewed-schedule".into(),
        sport: "basketball".into(),
        league: "nba".into(),
        event: "generated-record".into(),
    };
    let fixture = FixtureRecord {
        identity: identity.clone(),
        event: Event {
            key: remote_key.clone(),
            league: LeagueKey("nba".into()),
            participants: [
                Team {
                    key: remote_teams[1].clone(),
                    name: "Generated Overseas Name".into(),
                    initials: "GO".into(),
                    short_name: None,
                },
                Team {
                    key: remote_teams[0].clone(),
                    name: "Generated Regional Name".into(),
                    initials: "GR".into(),
                    short_name: None,
                },
            ]
            .into(),
            interval: Interval::new(kickoff, NOW + 2 * HOUR),
            status: EventStatus::Scheduled,
            scores: Some([3, 0]),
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
    };
    app.owner
        .set_synthetic_sports_provider(Some(Arc::new(SyntheticProvider::new(
            vec![fixture.clone()],
            FixtureCoverage::Complete,
        ))));
    app.owner
        .set_sports_fixture_consent(FixtureConsent::OptedIn);
    app.owner.set_sports_fixtures_visible(true);
    let scope = FixtureWindow::new(
        LeagueKey("nba".into()),
        Interval::new(NOW, NOW + 2 * HOUR).unwrap(),
    )
    .unwrap();
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    executor
        .block_on(app.owner.refresh_sports_fixtures(scope.clone(), now))
        .unwrap();
    let separate = app.query(now);
    assert_eq!(
        separate.events.len(),
        2,
        "the names and time alone cannot join records"
    );
    assert_eq!(separate.links.canonical(&remote_key), Some(&remote_key));
    let game = separate
        .events
        .iter()
        .find(|event| event.key == remote_key)
        .unwrap()
        .interval
        .unwrap();
    let reminder = block_on(
        app.owner
            .upsert_sports_reminder(remote_key.clone(), 120, game, now),
    )
    .unwrap();
    let tasks: Rc<RefCell<VecDeque<LocalTask>>> = Default::default();
    let enqueue = tasks.clone();
    app.owner.bind_tasks(
        move |task| enqueue.borrow_mut().push_back(task),
        |_| Box::pin(std::future::ready(())),
    );
    let delivered: Rc<RefCell<Vec<_>>> = Default::default();
    let seen = delivered.clone();
    app.owner.bind(move |event| {
        if let RuntimeEvent::SportsReminderDue(alarm) = event {
            seen.borrow_mut().push(alarm);
        }
    });

    let reviewed = FixtureLinkApproval::new(
        identity,
        &choice,
        remote_teams,
        "generated-review-v1".into(),
    )
    .unwrap();
    block_on(app.owner.replace_synthetic_sports_links(vec![reviewed])).unwrap();
    let joined = app.query(now);
    assert_eq!(joined.events.len(), 1);
    assert_eq!(joined.links.canonical(&remote_key), Some(&local_key));
    assert_eq!(joined.links.original_records().count(), 2);
    assert_eq!(
        joined.events[0].scores,
        Some([0, 3]),
        "display scores follow the local participant order"
    );
    assert_eq!(joined.search("overseas")[0].key, local_key);
    assert_eq!(joined.search("lake city")[0].key, local_key);

    app.owner.schedule_sports_reminders(&joined, now);
    run_reminder_tasks(&tasks);
    let delivered = delivered.borrow();
    assert_eq!(
        delivered.len(),
        1,
        "a persisted original reminder survives a verified redirect"
    );
    let alarm = delivered[0].clone();
    assert_eq!(alarm.key, reminder.key);
    assert_eq!(alarm.event, remote_key);
    assert_eq!(alarm.kickoff, kickoff);
    let notice = block_on(app.owner.resolve_sports_reminder_notice(
        alarm.clone(),
        window,
        now,
        InspectionControl::default(),
    ))
    .unwrap()
    .unwrap();
    assert_eq!(
        notice.time,
        iptv_runtime::sports::ReminderTime::Kickoff(game)
    );
    assert_eq!(notice.event.key, local_key);
    let tap = |alarm| {
        block_on(app.owner.resolve_sports_reminder_tap(
            alarm,
            window,
            now,
            InspectionControl::default(),
        ))
        .unwrap()
        .map(|event| event.key)
    };
    assert_eq!(tap(alarm.clone()), Some(local_key.clone()));
    block_on(app.owner.dismiss_sports_option(&joined.options[0])).unwrap();
    let dismissed = app.query(now);
    assert_eq!(dismissed.links.canonical(&remote_key), Some(&local_key));
    assert_eq!(dismissed.options[0].option.status, WatchStatus::Restricted);

    let archive = app
        .directory
        .path()
        .join("generated-reviewed-fixture-backup.sqlite");
    app.store.snapshot_to(&archive).unwrap();
    let backup = Store::open(archive).unwrap();
    let reviews = backup.sports_fixture_approvals().unwrap();
    assert_eq!(reviews.len(), 1);
    assert_eq!(reviews[0].airing.event, local_key.0);
    assert!(backup.sports_dismissed(&reviews[0].airing).unwrap());

    app.owner
        .set_sports_fixture_consent(FixtureConsent::Disabled);
    let offline = app.query(now);
    assert_eq!(offline.events.len(), 1);
    assert_eq!(offline.links.canonical(&remote_key), None);
    assert_eq!(
        tap(alarm.clone()),
        None,
        "inactive provider data cannot retain tap authority"
    );
    assert_eq!(offline.options[0].option.status, WatchStatus::Restricted);
    app.owner
        .set_sports_fixture_consent(FixtureConsent::OptedIn);
    executor
        .block_on(app.owner.refresh_sports_fixtures(scope.clone(), now))
        .unwrap();
    assert_eq!(
        app.query(now).links.canonical(&remote_key),
        Some(&local_key)
    );

    block_on(app.owner.replace_synthetic_sports_links(Vec::new())).unwrap();
    let split = app.query(now);
    assert_eq!(split.events.len(), 2);
    assert_eq!(split.links.canonical(&remote_key), Some(&remote_key));
    assert_eq!(split.options.len(), 1);
    assert_eq!(split.options[0].option.event, local_key);
    assert_eq!(split.options[0].option.status, WatchStatus::Restricted);
    assert_eq!(split.search("overseas")[0].key, remote_key);
    assert_eq!(
        tap(alarm.clone()),
        Some(remote_key.clone()),
        "the original event is reachable when its link is revoked"
    );
    let stale_at = now + 16 * 60;
    let stale = app.query(stale_at);
    assert_eq!(stale.fixture_coverage, FixtureCoverage::Stale);
    assert!(stale.events.iter().any(|event| event.key == remote_key));
    assert!(
        block_on(app.owner.resolve_sports_reminder_notice(
            alarm.clone(),
            window,
            stale_at,
            InspectionControl::default(),
        ))
        .unwrap()
        .is_none(),
        "retained fixture-only data cannot authorize a native notice"
    );

    let mut time_to_be_announced = fixture;
    time_to_be_announced.event.interval = None;
    time_to_be_announced.event.status = EventStatus::Unknown;
    app.owner
        .set_synthetic_sports_provider(Some(Arc::new(SyntheticProvider::new(
            vec![time_to_be_announced],
            FixtureCoverage::Complete,
        ))));
    app.owner
        .set_sports_fixture_consent(FixtureConsent::OptedIn);
    app.owner.set_sports_fixtures_visible(true);
    executor
        .block_on(app.owner.refresh_sports_fixtures(scope, now))
        .unwrap();
    assert_eq!(
        tap(alarm),
        Some(remote_key),
        "an existing tap still resolves a fixture which lost its kickoff time"
    );
    let saved = block_on(app.owner.list_sports_reminders()).unwrap();
    assert_eq!(saved, vec![reminder]);
}

#[test]
fn broadcast_end_changes_leave_event_geometry_unchanged_and_invalidate_the_exact_watch_option() {
    let mut app = App::new();
    let publish = |app: &mut App, end| {
        app.publish(
            &[
                (ARENA[0], NOW, Some(end), FIRST),
                (ARENA[1], NOW, Some(NOW + 2 * HOUR), NON_SPORT),
            ],
            [MatchKind::TvgId; 2],
            NOW,
        );
    };
    publish(&mut app, NOW + HOUR);
    let earlier = app.query(NOW + 1);
    publish(&mut app, NOW + 2 * HOUR);
    let longer = app.query(NOW + 1);
    assert_eq!(earlier.events[0].key, longer.events[0].key);
    assert_eq!(earlier.events[0].interval, longer.events[0].interval);
    assert_ne!(
        earlier.options[0].option.airing,
        longer.options[0].option.airing
    );
    assert!(matches!(
        block_on(app.owner.revalidate_sports(
            earlier.options[0].clone(),
            NOW + 1,
            InspectionControl::default()
        )),
        Err(InspectionError::StaleEvidence)
    ));
}
#[test]
fn fixture_retrieval_rechecks_the_stored_listing_and_fresh_schedule() {
    use chrono::{DateTime, Utc};
    use iptv_core::sports::LeagueKey;
    use iptv_runtime::sports::fixtures::{
        FixtureConsent, FixtureCoverage, FixtureWindow, SyntheticProvider, parse_scoreboard,
    };
    use serde_json::json;

    let mut app = App::new();
    let kickoff = NOW + 15 * 60;
    let airing_start = kickoff - 12 * 60;
    let airing_end = NOW + 2 * HOUR;
    let now = kickoff + 60;
    let title = "Copperville @ Brine County Main Court";
    let filler = "Arena Next Game: Copperville @ Brine County";
    app.publish(
        &[
            (ARENA[0], airing_start, Some(airing_end), title),
            (ARENA[1], airing_start, Some(airing_end), filler),
        ],
        [MatchKind::TvgId; 2],
        NOW,
    );

    let scope = FixtureWindow::new(
        LeagueKey("nba".into()),
        Interval::new(NOW, airing_end).unwrap(),
    )
    .unwrap();
    let fixture = |id: &str, minutes: i64| {
        let date = DateTime::<Utc>::from_timestamp(kickoff + minutes * 60, 0)
            .unwrap()
            .to_rfc3339();
        let document = json!({
            "events": [{
                "id": id,
                "date": date,
                "status": { "type": { "state": "in" } },
                "competitions": [{
                    "id": id,
                    "competitors": [
                        {
                            "homeAway": "away",
                            "team": {
                                "id": "generated-copper",
                                "displayName": "Copperville Badgers",
                                "location": "Copperville"
                            }
                        },
                        {
                            "homeAway": "home",
                            "team": {
                                "id": "generated-brine",
                                "displayName": "Brine County Herons",
                                "location": "Brine County"
                            }
                        }
                    ]
                }]
            }]
        });
        let mut result = parse_scoreboard(document.to_string().as_bytes(), &scope).unwrap();
        assert_eq!(result.records.len(), 1);
        let mut record = result.records.pop().unwrap();
        record.identity.provider = "espn".into();
        record
    };
    let first = fixture("generated-first", 0);
    let first_key = first.event.key.clone();
    let duplicate = fixture("generated-second", 4);
    let second_key = duplicate.event.key.clone();
    let publish_fixtures = |owner: &Runtime, records| {
        owner.set_synthetic_sports_provider(Some(Arc::new(SyntheticProvider::new(
            records,
            FixtureCoverage::Complete,
        ))));
        owner.set_sports_fixtures_visible(true);
        owner.set_sports_fixture_consent(FixtureConsent::OptedIn);
        block_on(owner.refresh_sports_fixtures(scope.clone(), now)).unwrap();
    };

    publish_fixtures(&app.owner, vec![first.clone()]);
    let snapshot = app.query(now);
    let event = snapshot.links.canonical(&first_key).unwrap_or(&first_key);
    let confirmed: Vec<_> = snapshot
        .options
        .iter()
        .filter(|choice| choice.option.status == WatchStatus::Confirmed)
        .collect();
    let [choice] = confirmed.as_slice() else {
        panic!("expected one legitimate confirmation, got {confirmed:?}");
    };
    assert_eq!(&choice.option.event, event);
    assert_eq!(choice.option.channel.channel, ARENA[0]);
    assert_eq!(
        choice.option.airing,
        Interval::new(airing_start, airing_end).unwrap()
    );
    let admitted = block_on(app.owner.revalidate_sports(
        (*choice).clone(),
        now,
        InspectionControl::default(),
    ))
    .unwrap();
    assert!(app.owner.sports_live_row(&admitted, now).is_ok());

    // A new fixture introduces ambiguity while the same guide is still shown.
    publish_fixtures(&app.owner, vec![first.clone(), duplicate]);
    assert!(matches!(
        app.owner.sports_live_row(&admitted, now),
        Err(InspectionError::StaleEvidence)
    ));
    assert!(matches!(
        block_on(
            app.owner
                .revalidate_sports((*choice).clone(), now, InspectionControl::default(),)
        ),
        Err(InspectionError::StaleEvidence)
    ));
    let ambiguous = app.query(now);
    assert_eq!(ambiguous.events.len(), 1);
    assert_eq!(ambiguous.events[0].key, first_key);
    assert_eq!(ambiguous.links.canonical(&second_key), Some(&second_key));
    assert_eq!(ambiguous.suppressed_fixtures()[0].key, second_key);
    assert!(
        ambiguous
            .options
            .iter()
            .all(|choice| choice.option.status != WatchStatus::Confirmed)
    );

    // The title names one team. Only the explicitly live listing may use
    // the bounded description to supply the other team for Watch.
    publish_fixtures(&app.owner, vec![first]);
    let publish_described = |app: &mut App, description| {
        app.publish_with_guide(
            &[
                (
                    ARENA[0],
                    airing_start,
                    Some(airing_end),
                    "CB vs Brine County",
                ),
                (
                    ARENA[1],
                    airing_start,
                    Some(airing_end),
                    "CB vs Brine County",
                ),
            ],
            [MatchKind::TvgId; 2],
            NOW,
            None,
            &[
                AiringMetadata {
                    channel: ARENA[0],
                    sub_title: None,
                    description: Some(description),
                    category: None,
                    broadcast: Broadcast::Live,
                },
                AiringMetadata {
                    channel: ARENA[1],
                    sub_title: None,
                    description: Some(description),
                    category: None,
                    broadcast: Broadcast::Unknown,
                },
            ],
        );
    };
    publish_described(&mut app, "Copperville meets Brine County on the main court");
    let described = app.query(now);
    let live = described
        .options
        .iter()
        .find(|choice| choice.option.channel.channel == ARENA[0])
        .unwrap();
    let unmarked = described
        .options
        .iter()
        .find(|choice| choice.option.channel.channel == ARENA[1])
        .unwrap();
    assert_eq!(live.option.status, WatchStatus::Confirmed);
    assert_eq!(unmarked.option.status, WatchStatus::Possible);
    assert!(
        block_on(
            app.owner
                .revalidate_sports(live.clone(), now, InspectionControl::default())
        )
        .is_ok()
    );

    // A text-only change must invalidate the proof even though title, times,
    // flags and station identity still match.
    publish_described(&mut app, "The next teams will be announced before tipoff");
    assert!(matches!(
        block_on(
            app.owner
                .revalidate_sports(live.clone(), now, InspectionControl::default())
        ),
        Err(InspectionError::StaleEvidence)
    ));
    let oversized = format!(
        "Copperville meets Brine County {}",
        "generated ".repeat(110)
    );
    publish_described(&mut app, &oversized);
    assert!(
        app.query(now)
            .options
            .iter()
            .all(|choice| { choice.option.status != WatchStatus::Confirmed })
    );

    // A long programme prefix can leave one side unresolved even though
    // the complete title independently names both participants.
    app.publish(
        &[(
            ARENA[0],
            airing_start,
            Some(airing_end),
            "Week Seven Regional Championship Main Court Copperville vs Brine County",
        )],
        [MatchKind::TvgId; 2],
        NOW,
    );
    let qualified = app.query(now);
    assert!(qualified.options.iter().any(|choice| {
        choice.option.channel.channel == ARENA[0] && choice.option.status == WatchStatus::Confirmed
    }));
}

#[test]
fn fixture_matching_uses_subtitles_and_revalidates_them() {
    use chrono::{DateTime, Utc};
    use iptv_core::sports::LeagueKey;
    use iptv_runtime::sports::fixtures::{
        FixtureConsent, FixtureCoverage, FixtureWindow, SyntheticProvider, parse_scoreboard,
    };
    use serde_json::json;

    const GENERIC: &str = "Generated Arena Coverage";
    const BADGERS: &str = "Copperville Badgers at Brine County Herons";
    const SWANS: &str = "Mossbridge Swans at Fableport Cranes";
    let mut app = App::new();
    let end = NOW + 2 * HOUR;
    let now = NOW + 60;
    let scope =
        FixtureWindow::new(LeagueKey("nba".into()), Interval::new(NOW, end).unwrap()).unwrap();
    let date = DateTime::<Utc>::from_timestamp(NOW, 0)
        .unwrap()
        .to_rfc3339();
    let event = |id, away, home| {
        json!({
            "id": id,
            "date": date,
            "status": {"type": {"state": "in"}},
            "competitions": [{
                "id": id,
                "competitors": [
                    {"homeAway": "away", "team": {"id": format!("{id}-away"), "displayName": away}},
                    {"homeAway": "home", "team": {"id": format!("{id}-home"), "displayName": home}}
                ]
            }]
        })
    };
    let data = json!({
        "events": [
            event("generated-badgers", "Copperville Badgers", "Brine County Herons"),
            event("generated-swans", "Mossbridge Swans", "Fableport Cranes"),
        ]
    });
    let mut result = parse_scoreboard(data.to_string().as_bytes(), &scope).unwrap();
    for record in &mut result.records {
        record.identity.provider = "espn".into();
    }
    let first = result.records[0].event.key.clone();
    let second = result.records[1].event.key.clone();
    app.owner
        .set_synthetic_sports_provider(Some(Arc::new(SyntheticProvider::new(
            result.records,
            FixtureCoverage::Complete,
        ))));
    app.owner.set_sports_fixtures_visible(true);
    app.owner
        .set_sports_fixture_consent(FixtureConsent::OptedIn);
    block_on(app.owner.refresh_sports_fixtures(scope, now)).unwrap();

    let unlisted = app.query(now);
    assert!(unlisted.events.iter().any(|event| event.key == first));
    assert!(
        unlisted
            .options
            .iter()
            .all(|choice| choice.option.status != WatchStatus::Confirmed)
    );

    let publish = |app: &mut App, title, sub_title| {
        app.publish_with_guide(
            &[(ARENA[0], NOW, Some(end), title)],
            [MatchKind::TvgId],
            NOW,
            None,
            &[AiringMetadata {
                channel: ARENA[0],
                sub_title,
                description: None,
                category: None,
                broadcast: Broadcast::Live,
            }],
        );
    };
    publish(&mut app, GENERIC, Some(BADGERS));
    let original = app.query(now);
    let [choice] = original.options.as_slice() else {
        panic!(
            "expected one watch option from the subtitle, got {:?}",
            original.options
        );
    };
    assert_eq!(choice.option.event, first);
    assert_eq!(choice.option.status, WatchStatus::Confirmed);
    let admission = block_on(app.owner.revalidate_sports(
        choice.clone(),
        now,
        InspectionControl::default(),
    ))
    .unwrap();
    assert!(app.owner.sports_live_row(&admission, now).is_ok());
    assert!(app.owner.sports_can_start_over(choice, now));

    publish(&mut app, GENERIC, Some(SWANS));
    let refreshed = app.query(now);
    let [current] = refreshed.options.as_slice() else {
        panic!("expected the new matchup's watch option");
    };
    assert_eq!(current.option.event, second);
    assert_eq!(current.option.status, WatchStatus::Confirmed);
    assert!(matches!(
        block_on(
            app.owner
                .revalidate_sports(choice.clone(), now, InspectionControl::default())
        ),
        Err(InspectionError::StaleEvidence)
    ));
    assert!(!app.owner.sports_can_start_over(choice, now));
    assert!(matches!(
        app.owner.sports_live_row(&admission, now),
        Err(InspectionError::StaleEvidence)
    ));

    for (title, subtitle) in [
        ("NBA: Copperville Badgers at Brine County Herons", SWANS),
        ("NBA: Mossbridge Owls vs Fableport Cranes", BADGERS),
        (
            GENERIC,
            "Replay: Copperville Badgers at Brine County Herons",
        ),
    ] {
        publish(&mut app, title, Some(subtitle));
        assert!(
            app.query(now)
                .options
                .iter()
                .all(|choice| choice.option.status != WatchStatus::Confirmed),
            "{title} | {subtitle}"
        );
    }
    for subtitle in ["Coverage at the arena", "Generated Winter Classic"] {
        publish(&mut app, BADGERS, Some(subtitle));
        assert!(
            app.query(now).options.iter().any(|choice| {
                choice.option.event == first && choice.option.status == WatchStatus::Confirmed
            }),
            "{subtitle}"
        );
    }

    publish(&mut app, BADGERS, None);
    let title_only = app.query(now);
    let confirmed = title_only
        .options
        .iter()
        .find(|option| {
            option.option.event == first && option.option.status == WatchStatus::Confirmed
        })
        .unwrap();
    let replay = format!("Replay: {BADGERS} {}", "generated ".repeat(60));
    publish(&mut app, BADGERS, Some(&replay));
    assert!(matches!(
        block_on(
            app.owner
                .revalidate_sports(confirmed.clone(), now, InspectionControl::default())
        ),
        Err(InspectionError::StaleEvidence)
    ));
    assert!(
        app.query(now)
            .options
            .iter()
            .all(|choice| choice.option.status != WatchStatus::Confirmed)
    );
}

#[test]
fn coverage_report_counts_games_without_changing_the_sports_snapshot() {
    use chrono::{DateTime, Utc};
    use iptv_runtime::sports::coverage::report_fixture_batches;
    use iptv_runtime::sports::fixtures::{
        FixtureConsent, FixtureCoverage, FixtureWindow, SyntheticProvider, parse_scoreboard,
    };
    use serde_json::json;

    let mut app = App::new();
    app.catalog.channels[1].name = "Generated Arena Delayed".into();
    common::replace(&mut app.store, app.source, &app.catalog);
    let window = Interval::new(NOW, NOW + 2 * HOUR).unwrap();
    let padded = Interval::new(NOW - 1_800, window.end() + 900).unwrap();
    let first = NOW + 600;
    let second = NOW + HOUR;
    let third = NOW + HOUR + 600;
    let league = LeagueKey("nba".into());
    let scope = FixtureWindow::new(league.clone(), padded).unwrap();
    let generated_event = |id: &str, start, away, home| {
        let date = DateTime::<Utc>::from_timestamp(start, 0)
            .unwrap()
            .to_rfc3339();
        json!({
            "id": id,
            "date": date,
            "status": {"type": {"state": "pre"}},
            "competitions": [{
                "id": id,
                "competitors": [
                    {"homeAway": "away", "team": {"id": format!("{id}-away"), "displayName": away}},
                    {"homeAway": "home", "team": {"id": format!("{id}-home"), "displayName": home}}
                ]
            }]
        })
    };
    let scoreboard = json!({
        "events": [
            generated_event("generated-first", first, "Northport", "Lake City"),
            generated_event("generated-second", second, "Copperville", "Brine County"),
            generated_event("generated-third", third, "Mossbridge", "Fableport")
        ]
    });
    let mut batch = parse_scoreboard(scoreboard.to_string().as_bytes(), &scope).unwrap();
    for record in &mut batch.records {
        record.identity.provider = "espn".into();
    }

    app.publish(
        &[
            (ARENA[0], NOW - 300, Some(second), FIRST),
            (ARENA[1], NOW - 300, Some(second), FIRST),
            (
                ARENA[1],
                second,
                Some(third),
                "NBA: Copperville vs Brine County",
            ),
            (
                ARENA[0],
                third,
                Some(window.end()),
                "NBA: Clay Hills vs Redwood Harbor",
            ),
            (ARENA[1], third, Some(window.end()), "Soccer"),
        ],
        [MatchKind::TvgId; 2],
        NOW,
    );
    let another = app
        .store
        .add_source(&common::m3u_source("Generated empty lineup"))
        .unwrap();
    app.owner
        .set_synthetic_sports_provider(Some(Arc::new(SyntheticProvider::new(
            batch.records.clone(),
            FixtureCoverage::Partial,
        ))));
    app.owner
        .set_sports_fixture_consent(FixtureConsent::OptedIn);
    app.owner.set_sports_fixtures_visible(true);
    block_on(
        app.owner
            .refresh_sports_fixtures(FixtureWindow::new(league.clone(), window).unwrap(), NOW),
    )
    .unwrap();

    let before = app.query(NOW);
    let approvals = app.store.sports_fixture_approvals().unwrap();
    let output = report_fixture_batches(
        &app.directory.path().join("iptv.sqlite"),
        &DatabaseKey::from_bytes(KEY),
        window,
        padded,
        NOW,
        [(league.clone(), batch.clone())],
    )
    .unwrap();
    assert_eq!(approvals, app.store.sports_fixture_approvals().unwrap());
    assert_eq!(before, app.query(NOW));

    let rows: Vec<_> = output
        .lines()
        .skip(2)
        .map(|row| row.split('\t').collect::<Vec<_>>())
        .collect();
    assert_eq!(rows.len(), 3, "{output}");
    assert_eq!(rows[0][0], app.source.0.to_string());
    assert_eq!(
        &rows[0][4..],
        ["observed", "3", "2", "1", "1", "1", "1"],
        "{output}"
    );
    assert_eq!(rows[2][0], another.0.to_string());
    assert_eq!(
        &rows[2][4..],
        ["observed", "3", "0", "0", "0", "3", "0"],
        "{output}"
    );
    assert_eq!(
        &rows[1][1..],
        [
            "unattributed",
            "partial",
            "partial",
            "-",
            "-",
            "-",
            "-",
            "-",
            "-",
            "1"
        ],
        "{output}"
    );
    assert!(!output.contains("Generated"));
    assert!(!output.contains("https://"));
    print!("{output}");

    // A provider assignment can add possible feeds but cannot confirm an airing.
    use iptv_core::sports::mappings::{Item, Priority, Target};
    let extra = common::catalog(1, 1, "generated");
    common::replace(&mut app.store, another, &extra);
    let channel = block_on(app.owner.sports_mapping_catalog())
        .unwrap()
        .into_iter()
        .find(|entry| {
            entry.subject.source == another.0 && matches!(entry.subject.item, Item::Channel(_))
        })
        .unwrap();
    assert!(
        block_on(app.owner.set_sports_mapping(
            channel.subject,
            Target::League(league.clone()),
            Some(Priority::Preferred)
        ))
        .unwrap()
    );
    let full = Interval::new(NOW, NOW + 8 * HOUR).unwrap();
    let output = report_fixture_batches(
        &app.directory.path().join("iptv.sqlite"),
        &DatabaseKey::from_bytes(KEY),
        full,
        Interval::new(padded.start(), full.end() + 900).unwrap(),
        NOW,
        [(league, batch)],
    )
    .unwrap();
    let mapped = output
        .lines()
        .skip(2)
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .find(|row| row[0] == another.0.to_string() && row[1] == "nba")
        .unwrap();
    assert_eq!(mapped[7], "0", "{output}");
    assert_eq!(mapped[8], "3", "{output}");
}

fn status_fixture(
    id: &str,
    status: iptv_core::sports::EventStatus,
    interval: Interval,
) -> iptv_runtime::sports::fixtures::FixtureRecord {
    use iptv_core::sports::{Event, EventKey, FixtureRef, Team, VenueRole};
    use iptv_runtime::sports::fixtures::FixtureRecord;

    let league = LeagueKey("nba".into());
    FixtureRecord {
        identity: FixtureRef {
            provider: "espn".into(),
            sport: "basketball".into(),
            league: league.0.clone(),
            event: id.into(),
        },
        event: Event {
            key: EventKey(id.into()),
            league: league.clone(),
            participants: [
                ("generated-lake-city", "Lake City"),
                ("generated-northport", "Northport"),
            ]
            .into_iter()
            .map(|(key, name)| Team {
                key: TeamKey(key.into()),
                name: name.into(),
                initials: String::new(),
                short_name: None,
            })
            .collect(),
            interval: Some(interval),
            status,
            scores: None,
        },
        matchup_names: Vec::new(),
        matchup_abbreviations: Vec::new(),
        event_label: None,
        roles: vec![VenueRole::Away, VenueRole::Home],
        season: None,
        edition: None,
        broadcasts: Vec::new(),
        logos: Vec::new(),
        directory_logos: Vec::new(),
        completed_at: None,
    }
}

fn publish_status_fixtures(
    app: &App,
    fixtures: Vec<iptv_runtime::sports::fixtures::FixtureRecord>,
    now: i64,
) {
    use iptv_runtime::sports::fixtures::{
        FixtureConsent, FixtureCoverage, FixtureWindow, SyntheticProvider,
    };

    let league = LeagueKey("nba".into());
    app.owner
        .set_synthetic_sports_provider(Some(Arc::new(SyntheticProvider::new(
            fixtures,
            FixtureCoverage::Partial,
        ))));
    app.owner
        .set_sports_fixture_consent(FixtureConsent::OptedIn);
    app.owner.set_sports_fixtures_visible(true);
    let scope = FixtureWindow::new(league, Interval::new(NOW, NOW + 2 * HOUR).unwrap()).unwrap();
    block_on(app.owner.refresh_sports_fixtures(scope, now)).unwrap();
}

#[test]
fn a_live_fixture_outlasts_its_guide_listing() {
    use iptv_core::sports::EventStatus;

    let mut app = App::new();
    let end = NOW + HOUR;
    app.publish(
        &[(ARENA[0], NOW, Some(end), FIRST)],
        [MatchKind::TvgId; 2],
        NOW,
    );
    let now = end + 60;
    let fixture = status_fixture(
        "generated-status-fixture",
        EventStatus::Live,
        Interval::new(NOW, NOW + 2 * HOUR).unwrap(),
    );
    publish_status_fixtures(&app, vec![fixture], now);
    let snapshot = app.query(now);
    let statuses: Vec<_> = snapshot.events.iter().map(|event| event.status).collect();
    assert_eq!(statuses, [EventStatus::Live], "publish one live game");
    assert!(
        snapshot
            .options
            .iter()
            .all(|choice| !choice.option.airing.contains(now)),
        "the expired listing must not be offered as a current channel",
    );
}

#[test]
fn a_postponed_fixture_suppresses_its_reversed_guide_listing() {
    use iptv_core::sports::EventStatus;

    let mut app = App::new();
    let now = NOW - 60;
    app.publish(
        &[(ARENA[0], NOW, Some(NOW + 2 * HOUR), FIRST)],
        [MatchKind::TvgId; 2],
        now,
    );
    let fixture = status_fixture(
        "generated-status-fixture",
        EventStatus::Postponed,
        Interval::new(NOW, NOW + 2 * HOUR).unwrap(),
    );
    publish_status_fixtures(&app, vec![fixture], now);
    for (query_time, freshness) in [(now, "fresh"), (now + 16 * 60, "retained")] {
        let snapshot = app.query(query_time);
        let statuses: Vec<_> = snapshot.events.iter().map(|event| event.status).collect();
        assert_eq!(
            (statuses.as_slice(), snapshot.options.len()),
            ([EventStatus::Postponed].as_slice(), 0),
            "the stale guide slot must not supply a row or channel for a {freshness} postponement",
        );
    }
}

#[test]
fn a_rescheduled_fixture_only_gets_the_new_guide_listing() {
    use iptv_core::sports::EventStatus;

    let mut app = App::new();
    let now = NOW - 60;
    let new_kickoff = NOW + 110 * 60;
    let end = new_kickoff + HOUR;
    app.publish(
        &[
            (ARENA[0], NOW, Some(NOW + HOUR), FIRST),
            (ARENA[1], new_kickoff, Some(end), FIRST),
        ],
        [MatchKind::TvgId; 2],
        now,
    );
    let original = status_fixture(
        "generated-original-fixture",
        EventStatus::Postponed,
        Interval::new(NOW, NOW + HOUR).unwrap(),
    );
    let replacement = status_fixture(
        "generated-replacement-fixture",
        EventStatus::Scheduled,
        Interval::new(new_kickoff, end).unwrap(),
    );
    publish_status_fixtures(&app, vec![original, replacement], now);
    let snapshot = app.query(now);

    assert_eq!(snapshot.events.len(), 2);
    let [choice] = snapshot.options.as_slice() else {
        panic!("only the new kickoff can carry the guide listing");
    };
    assert_eq!(choice.option.airing.start(), new_kickoff);
    assert!(snapshot.events.iter().any(|event| {
        event.key == choice.option.event && event.status == EventStatus::Scheduled
    }));
}
