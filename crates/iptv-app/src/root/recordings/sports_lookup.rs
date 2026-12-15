//! Baseline only. Reuse the native Sports journey fixture with the private app lookup.
#[path = "../../../../iptv-store-sqlite/tests/common/mod.rs"]
mod common;
#[path = "../../../../iptv-runtime/tests/support/mod.rs"]
mod support;
use iptv_core::guide::{GroupName, Listing, Program, Schedule};
use iptv_core::sports::Interval;
use iptv_epg::{Broadcast, ChannelKey, EpgRef, FeedId, MatchKind, ProgramData, StoreOptions};
use iptv_guide::EpgSchedule;
use iptv_import::{EpgImport, EpgSourceConfig, GuideSink, ListedChannel};
use iptv_providers::{ContentId, SecretUrl};
use iptv_runtime::inspection::InspectionControl;
use iptv_runtime::sports::SportsOption;
use iptv_runtime::sports::SportsSnapshot;
use iptv_runtime::{Ports, Runtime, model::DatabaseKey};
use iptv_store_sqlite::{EpgFeedMeta, EpgStage, EpgWindow, GuideSource, SourceId, Store};
use std::rc::Rc;
use std::sync::Arc;
use support::block_on;

const NOW: i64 = 1_794_009_600;
const HOUR: i64 = 3_600;
const FEED: FeedId = FeedId(1);
const KEY: [u8; 32] = [0x65; 32];
const ARENA: [&str; 2] = ["generated-1", "generated-2"];
const FIRST: &str = "NBA: Northport vs Lake City";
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
        }
        common::replace(&mut store, source, &catalog);
        store.set_guide_sources(source, &[feed()]).unwrap();
        let ports = Ports::new(directory.path().into(), |_| {
            Ok(DatabaseKey::from_bytes(KEY))
        });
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

    fn publish(&mut self, channel: &str, start: i64) {
        let mut stage = EpgStage::create_in_store(&self.store, self.directory.path()).unwrap();
        stage
            .begin_feed(FEED, 1, StoreOptions::default(), NOW)
            .unwrap();
        stage
            .program(
                channel,
                &ProgramData {
                    start,
                    stop: Some(NOW + HOUR),
                    title: FIRST,
                    broadcast: Broadcast::Live,
                    ..Default::default()
                },
            )
            .unwrap();
        stage.finish_feed().unwrap();
        let channels = self
            .catalog
            .channels
            .iter()
            .map(|channel| channel.id.as_str());
        let import = EpgImport {
            bindings: channels
                .clone()
                .map(|channel| {
                    (
                        ChannelKey::new(channel),
                        EpgRef {
                            source: FEED,
                            epg_id: channel.into(),
                            kind: MatchKind::TvgId,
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
            fetched_at: NOW,
            etag: None,
            last_modified: None,
            bytes: 1024,
        };
        let metas = [meta];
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
}
impl Drop for App {
    fn drop(&mut self) {
        assert!(self.owner.drain_services());
    }
}

// A plain synthetic schedule lacks stored authority. Keep real row resolution
// and the real EPG cell, switching only the guide clock.
struct Elapsed(Rc<dyn Schedule>);
impl Schedule for Elapsed {
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        self.0.as_any()
    }
    fn epoch_unix(&self) -> i64 {
        self.0.epoch_unix()
    }
    fn follows_wall_clock(&self) -> bool {
        false
    }
    fn channel_count(&self) -> usize {
        self.0.channel_count()
    }
    fn group_count(&self) -> usize {
        self.0.group_count()
    }
    fn group_start(&self, group: usize) -> usize {
        self.0.group_start(group)
    }
    fn program_at(&self, row: usize, minute: i32) -> Program {
        self.0.program_at(row, minute)
    }
    fn programs_between(&self, row: usize, from: i32, minutes: i32) -> Vec<Program> {
        self.0.programs_between(row, from, minutes)
    }
    fn catchup_days(&self, row: usize) -> u8 {
        self.0.catchup_days(row)
    }
    fn channel_name(&self, row: usize) -> String {
        self.0.channel_name(row)
    }
    fn group_label(&self, group: usize) -> GroupName {
        self.0.group_label(group)
    }
    fn listing(&self, row: usize, program: Program) -> Option<Listing> {
        self.0.listing(row, program)
    }
    fn channel_key(&self, row: usize) -> Option<String> {
        self.0.channel_key(row)
    }
    fn find_channel(&self, key: &str) -> Option<usize> {
        self.0.find_channel(key)
    }
}

fn lookup(
    owner: &Runtime,
    choice: &SportsOption,
    wall: i64,
    shown: u64,
) -> Option<(usize, i32, i32)> {
    let elapsed = &crate::kit::clock::TEST_SHOWN_SECS;
    let before = elapsed.replace(Some(shown));
    let result =
        super::sports_origin(owner, choice, wall).map(|(o, m)| (o.channel, o.program_start, m));
    elapsed.set(before);
    result
}

#[test]
fn sports_recording_cell_and_exact_target_use_distinct_times() {
    let mut app = App::new();
    let wall = NOW + 181;
    let end = NOW + HOUR;
    for offset in [0, 59, 60] {
        app.publish(ARENA[0], NOW + offset);
        let choice = app.query(wall).options[0].clone();
        let target = app.owner.sports_recording_target(&choice).unwrap();
        assert_eq!(
            (target.original.start, target.original.end),
            (NOW + offset, end)
        );
        assert_eq!(
            lookup(&app.owner, &choice, wall, 125),
            Some((0, (offset / 60) as i32, 3)),
            "own cell at offset {offset}"
        );
        let admission = block_on(app.owner.revalidate_sports(
            choice.clone(),
            wall,
            InspectionControl::default(),
        ))
        .unwrap();
        assert_eq!(app.owner.sports_live_row(&admission, wall), Ok(0));
        assert!(app.owner.sports_live_row(&admission, end).is_err());
        assert!(app.store.recording_target_current(&target, wall).unwrap());
        // Fix the displayed cell at :00. A real :60 listing above owns its own next cell.
        app.publish(ARENA[0], NOW);
        assert!(app.owner.sports_live_row(&admission, wall).is_err());
        assert_eq!(
            app.store.recording_target_current(&target, wall).unwrap(),
            offset == 0
        );
        for (elapsed, minute) in [(false, 3), (true, 2)] {
            if elapsed {
                app.owner
                    .set_test_schedule(Rc::new(Elapsed(app.owner.schedule())));
            }
            assert_eq!(
                lookup(&app.owner, &choice, wall, 125),
                (offset < 60).then_some((0, 0, minute)),
                "offset {offset}, elapsed {elapsed}"
            );
            assert_eq!(lookup(&app.owner, &choice, end, 125), None);
        }
    }
}

#[test]
fn sports_recording_visibility_and_identity_follow_the_current_row() {
    let mut app = App::new();
    let wall = NOW + 181;
    app.publish(ARENA[0], NOW);
    let choice = app.query(wall).options[0].clone();
    let schedule = app.owner.schedule();
    let epg = schedule
        .as_any()
        .unwrap()
        .downcast_ref::<EpgSchedule>()
        .unwrap();
    let check = |visible: bool| {
        assert_eq!(
            lookup(&app.owner, &choice, wall, 125),
            visible.then_some((0, 0, 3))
        )
    };
    check(true);
    let mut org = iptv_guide::Organization::default();
    org.channels
        .push((ARENA[0].into(), "Generated".into(), true));
    epg.set_organization(org);
    check(false);
    let mut org = iptv_guide::Organization::default();
    org.groups.push((
        app.catalog.channels[0].groups[0].as_str().into(),
        "Generated".into(),
        true,
    ));
    epg.set_organization(org);
    check(false);
    let mut org = iptv_guide::Organization::default();
    org.blocks.members.insert(ARENA[0].into());
    epg.set_organization(org);
    check(false);
    let mut org = iptv_guide::Organization::default();
    org.blocks.channels.insert(ARENA[0].into());
    epg.set_organization(org);
    check(false);
    let mut org = iptv_guide::Organization::default();
    org.group_preferences.insert(
        app.catalog.channels[0].groups[0].as_str().into(),
        iptv_core::organization::GroupPreferences {
            epg_offset_minutes: 1,
            ..Default::default()
        },
    );
    epg.set_organization(org);
    assert_eq!(schedule.program_at(0, 3).start, 1);
    assert_eq!(app.owner.sports_option_current_row(&choice), Some(0));
    check(false);
    epg.set_organization(Default::default());
    check(true);
    let mut replaced = choice.clone();
    replaced.option.channel.incarnation = "other-generated-source".into();
    assert_eq!(lookup(&app.owner, &replaced, wall, 125), None);
    app.catalog.channels.swap(0, 1);
    app.publish(ARENA[0], NOW);
    assert_eq!(lookup(&app.owner, &choice, wall, 125), Some((1, 0, 3)));
    app.catalog.channels.remove(1);
    app.publish(ARENA[1], NOW);
    assert_eq!(lookup(&app.owner, &choice, wall, 125), None);
}
