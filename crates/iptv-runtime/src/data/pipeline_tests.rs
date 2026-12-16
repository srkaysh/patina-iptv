//! The show pipeline, the organization commit, and last channel and resume,
//! each for a playlist alone and in All playlists.

use super::*;
use crate::imports::{Imported, Streams};
use crate::model::SourceId;
use crate::{Runtime, RuntimeEvent};
use iptv_core::organization::BlockKind;
use iptv_guide::combined::{epg_channel, qualified_key};
use iptv_guide::playback::{PlaybackContext, SourceAuthority};
use iptv_providers::model::{M3uSourceConfig, Source, SourceConfig};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

fn run(test: impl AsyncFnOnce(Rc<Runtime>)) {
    let directory = tempfile::tempdir().unwrap();
    let ports = crate::Ports::new(directory.path().into(), |_| {
        Ok(crate::model::DatabaseKey::from_bytes([0x59; 32]))
    });
    let owner = Rc::new(Runtime::new(ports));
    owner.bind_tasks(
        |task| drop(tokio::task::spawn_local(task)),
        |duration| Box::pin(tokio::time::sleep(duration)),
    );
    owner.start_services();
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&executor, async {
        tokio::time::timeout(Duration::from_secs(15), test(owner.clone()))
            .await
            .expect("pipeline scenario timed out");
    });
    assert!(owner.drain_services());
}

fn config() -> M3uSourceConfig {
    M3uSourceConfig {
        location: iptv_providers::SecretUrl::new("https://example.invalid/generated.m3u"),
        user_agent: None,
        referrer: None,
        origin: None,
    }
}

fn catalog() -> iptv_providers::m3u::M3uPlaylist {
    let mut parsed = iptv_providers::m3u::parse_m3u(
        "#EXTM3U\n#EXTINF:-1,One\nhttps://example.invalid/one.ts\n\
         #EXTINF:-1,Two\nhttps://example.invalid/two.ts\n",
    );
    for (channel, id) in parsed.channels.items.iter_mut().zip(["one", "two"]) {
        channel.id = iptv_providers::ContentId::from_stored(id.to_owned());
    }
    parsed
}

/// A stored playlist of channels `one` and `two`, with `one` blocked.
async fn playlist(owner: &Rc<Runtime>) -> SourceId {
    let id = owner
        .services()
        .call(|store| {
            let id = store.add_source(&Source {
                name: "Synthetic".into(),
                config: SourceConfig::M3u(config()),
            })?;
            let parsed = catalog();
            store.replace_catalog(id, &parsed.groups, &parsed.channels.items, &[], &[])?;
            store.set_guide_block(id, BlockKind::Channel, "one", true)?;
            Ok(id)
        })
        .await
        .unwrap();
    crate::library::install(owner, crate::library::snapshot(owner).await.unwrap());
    id
}

fn imported(source: SourceId, playback: Streams) -> Box<Imported> {
    let parsed = catalog();
    Box::new(Imported {
        groups: parsed.groups,
        channels: parsed.channels.items,
        playback,
        guide: Default::default(),
        now: crate::time::now_unix(),
        source,
        resume: false,
        #[cfg(feature = "test-support")]
        fresh_playlist: false,
    })
}

fn new_streams(source: SourceId) -> Streams {
    Streams::New(
        Some(PlaybackContext::m3u(&config())),
        Some(3),
        Arc::new(SourceAuthority::new(
            source.0,
            "generated".into(),
            SourceConfig::M3u(config()),
        )),
    )
}

fn channel(owner: &Runtime, source: SourceId, all: bool, id: &str) -> usize {
    let key = if all {
        qualified_key(source.0, id)
    } else {
        id.to_owned()
    };
    owner.schedule().find_channel(&key).expect("channel shown")
}

fn blocked(owner: &Runtime, source: SourceId, all: bool, id: &str) -> bool {
    owner
        .schedule()
        .channel_block(channel(owner, source, all, id))
        != iptv_core::organization::Block::None
}

fn assert_playback(owner: &Runtime, source: SourceId, all: bool) {
    let schedule = owner.schedule();
    let (part, _) = epg_channel(&*schedule, channel(owner, source, all, "two")).unwrap();
    assert!(part.playback().is_some());
    assert_eq!(part.source_authority().unwrap().incarnation(), "generated");
}

/// Runs `test` once for a playlist alone and once in All playlists.
fn both_modes(test: impl AsyncFn(Rc<Runtime>, SourceId, bool)) {
    for all in [false, true] {
        run(async |owner| {
            let source = playlist(&owner).await;
            owner.catalog.set_combined(all);
            test(owner, source, all).await;
        });
    }
}

#[test]
fn show_builds_the_organized_playable_guide_in_both_modes() {
    both_modes(async |owner, source, all| {
        let limits = Rc::new(RefCell::new(Vec::new()));
        let seen = limits.clone();
        owner.bind(move |event| {
            if let RuntimeEvent::AccountStreams(limit) = event {
                seen.borrow_mut().push(limit);
            }
        });
        let generation = schedule_view::generation(&owner);
        show(
            &owner,
            imported(source, new_streams(source)),
            generation,
            false,
        )
        .await;
        assert_eq!(owner.schedule().channel_count(), 2);
        assert!(blocked(&owner, source, all, "one"));
        assert!(!blocked(&owner, source, all, "two"));
        assert_playback(&owner, source, all);
        if all {
            assert_eq!(combined::connection_limit(&owner, source), Some(3));
        } else {
            assert_eq!(*limits.borrow(), [Some(3)]);
        }
        // A refreshed guide keeps the playback of the one it replaces.
        show(
            &owner,
            imported(source, Streams::Current),
            generation,
            false,
        )
        .await;
        assert!(blocked(&owner, source, all, "one"));
        assert_playback(&owner, source, all);
    });
}

#[test]
fn organization_commit_reaches_the_guide_in_both_modes() {
    both_modes(async |owner, source, all| {
        let generation = schedule_view::generation(&owner);
        show(
            &owner,
            imported(source, new_streams(source)),
            generation,
            false,
        )
        .await;
        assert!(!blocked(&owner, source, all, "two"));
        let (changed, mut changes) = tokio::sync::mpsc::unbounded_channel();
        owner.bind(move |event| {
            if matches!(event, RuntimeEvent::ScheduleChanged { .. }) {
                let _ = changed.send(());
            }
        });
        owner
            .services()
            .call(move |store| store.set_guide_block(source, BlockKind::Channel, "two", true))
            .await
            .unwrap();
        organization_changed(&owner, source);
        changes.recv().await.expect("organization installed");
        assert!(blocked(&owner, source, all, "one"));
        assert!(blocked(&owner, source, all, "two"));
        assert_playback(&owner, source, all);
    });
}

/// Older versions saved a bare channel key, first in one `last_channel` file
/// and later in one per playlist, and had no record for All playlists.
#[test]
fn files_saved_by_older_versions_resume_in_both_modes() {
    for name in ["last_channel", "last_channel-"] {
        run(async |owner| {
            let source = playlist(&owner).await;
            owner
                .services()
                .call(move |store| store.set_active_source(source))
                .await
                .unwrap();
            let name = match name {
                "last_channel" => name.to_owned(),
                per_playlist => format!("{per_playlist}{}", source.0),
            };
            std::fs::write(owner.services().directory().join(name), "one").unwrap();
            let alone = owner.load_last_watched(Some(source)).unwrap();
            assert_eq!((alone.channel.as_str(), alone.group), ("one", None));
            let all = crate::commands::combined_resume_key(&owner).await.unwrap();
            assert_eq!(all, Some(qualified_key(source.0, "one")));
            for all in [false, true] {
                let resumed = early_resume(&owner, source, all).await;
                assert_eq!(resumed, ("one".to_owned(), None));
            }
        });
    }
}

/// What the early resume of `source` is asked to start, in one mode.
async fn early_resume(
    owner: &Rc<Runtime>,
    source: SourceId,
    all: bool,
) -> (String, Option<String>) {
    let asked = Rc::new(RefCell::new(None));
    let seen = asked.clone();
    owner.bind(move |event| {
        if let RuntimeEvent::EarlyResume {
            source, last, done, ..
        } = event
        {
            let last = last.expect("a record to resume");
            *seen.borrow_mut() = Some((source.id, last.channel, last.group));
            let _ = done.send(false);
        }
    });
    owner.catalog.set_combined(all);
    if all {
        opening::resume_combined(owner, schedule_view::generation(owner)).await;
    } else {
        let stored = crate::library::load(owner, source).unwrap();
        opening::begin(owner, &stored).await;
    }
    let (id, channel, group) = asked.borrow_mut().take().expect("early resume asked");
    assert_eq!(id, source);
    (channel, group)
}

/// Both modes hand the shell the playlist's own channel key. The group stays
/// named as the guide about to be shown names it.
#[test]
fn a_remembered_tune_resumes_in_both_modes() {
    both_modes(async |owner, source, all| {
        let (key, group) = if all {
            (
                qualified_key(source.0, "two"),
                qualified_key(source.0, "news"),
            )
        } else {
            ("two".to_owned(), "news".to_owned())
        };
        owner.remember_last_watched(Some(source), &key, Some(&group));
        // The playlist's own record, whichever mode it was watched in.
        let own = owner.load_last_watched(Some(source)).unwrap();
        assert_eq!(
            (own.channel.as_str(), own.group.as_deref()),
            ("two", Some("news"))
        );
        assert_eq!(
            early_resume(&owner, source, all).await,
            ("two".to_owned(), Some(group))
        );
    });
}
