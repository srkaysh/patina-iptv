//! Baseline pins for `playback/player/resume.rs`.

use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use iptv_library::{SourceId, StoredSource};
use iptv_presentation::panels::Shown;
use iptv_providers::model::{M3uSourceConfig, Source, SourceConfig};
use iptv_providers::secret::SecretUrl;
use iptv_runtime::model::LastWatched;

use super::seeded::{SEEDED_DB_KEY, SeedOptions, run_seeded_async};
use super::{FixtureStores, record_effect, with_fixture};
use crate::playback::player::resume;
use crate::root::{self, player::PlayerCommand};
use crate::wiring::runtime_owner::with_runtime;
use crate::{Playback, ViewMode};

fn dummy_stored_source() -> StoredSource {
    StoredSource {
        id: SourceId(1),
        incarnation: "inc-1".to_owned(),
        source: Source {
            name: "Synthetic".to_owned(),
            config: SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new("http://127.0.0.1:8089/playlist.m3u"),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        },
        position: 0,
        created_at: 0,
        updated_at: 0,
    }
}

fn record() -> Option<LastWatched> {
    Some(LastWatched {
        channel: "generated".to_owned(),
        group: None,
    })
}

/// What the runtime hands the early resume for a playlist alone.
fn saved(runtime: &iptv_runtime::Runtime, source: SourceId) -> Option<LastWatched> {
    runtime.load_last_watched(Some(source))
}

#[test]
fn resume_idle_queries_and_adopt_return_false_without_early_stream() {
    with_fixture(|fx| {
        let ui = fx.owner;
        let playing_trace = record_effect(ui, move || resume::playing(ui));
        let source_trace = record_effect(ui, move || resume::source(ui).is_some());
        assert_eq!(*playing_trace.borrow(), vec![false]);
        assert_eq!(*source_trace.borrow(), vec![false]);
        assert!(!resume::adopt(ui));

        // Mutating unrelated player signals does not re-run resume::playing or source.
        root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
        assert_eq!(playing_trace.borrow().len(), 1);
        assert_eq!(source_trace.borrow().len(), 1);

        fx.dispose();
    });
}

#[test]
fn resume_early_returns_false_immediately_when_already_playing() {
    with_fixture(|fx| {
        let ui = fx.owner;
        root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
        let stored = dummy_stored_source();

        // When a channel is already playing, resume::early short-circuits synchronously
        // to false without touching playback state or entering fullscreen.
        let mut fut = Box::pin(resume::early(ui, &stored, record()));
        let poll = fut.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        assert_eq!(poll, Poll::Ready(false));
        assert!(!resume::playing(ui));
        assert_eq!(resume::source(ui), None);

        fx.dispose();
    });
}

#[test]
fn resume_early_resolves_seeded_last_channel_and_enters_fullscreen() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            env.runtime
                .save_last_channel(Some(env.source_id), &env.beta_key);
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            // Start from CatchUp so SetPlayback(Live) is also observed in the trace.
            root::player::command(
                ui,
                PlayerCommand::SetPlayback(Playback::CatchUp {
                    window: None,
                    start: 60,
                    offset: 0,
                }),
            );
            assert_eq!(root::chrome::mode_untracked(ui), ViewMode::Guide);

            let trace = record_effect(ui, move || {
                (
                    root::player::playback(ui),
                    resume::playing(ui),
                    root::chrome::mode(ui),
                )
            });
            trace.borrow_mut().clear();

            let started = resume::early(ui, &env.stored, saved(&env.runtime, env.source_id)).await;
            assert!(
                started,
                "expected resume::early to start seeded Beta channel"
            );

            // Expected unbatched write order in resume::early:
            // 1. SetPlayback(Playback::Live)
            // 2. early.set(Some(...))
            // 3. ChromeCommand::ApplyMode(EnterFullscreen)
            assert_eq!(
                *trace.borrow(),
                vec![
                    (Playback::Live, false, ViewMode::Guide),
                    (Playback::Live, true, ViewMode::Guide),
                    (Playback::Live, true, ViewMode::Fullscreen),
                ]
            );
            let early = resume::source(ui).expect("early stream populated");
            assert_eq!(early.key, env.beta_key);
            assert_eq!(early.source_id, env.source_id.0);
            assert!(fx.player.main().health.with_untracked(|h| h.session()) > 0);
            assert!(fx.player.main().health.with_untracked(|h| {
                matches!(
                    h.phase(),
                    iptv_presentation::playback_health::Phase::Resolving
                        | iptv_presentation::playback_health::Phase::Loading
                )
            }));

            // Second call returns false because resume flag was cleared.
            assert!(!resume::early(ui, &env.stored, saved(&env.runtime, env.source_id)).await);

            fx.dispose();
        })
    });
}

#[test]
fn resume_adopt_batches_key_history_playing_and_early_clear_then_shows_banner() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            env.runtime
                .save_last_channel(Some(env.source_id), &env.beta_key);
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            assert!(resume::early(ui, &env.stored, saved(&env.runtime, env.source_id)).await);
            assert!(resume::playing(ui));
            assert_eq!(root::chrome::mode_untracked(ui), ViewMode::Fullscreen);

            let main = fx.player.main();
            let trace = record_effect(ui, move || {
                (
                    main.key.get(),
                    root::player::playing(ui),
                    resume::playing(ui),
                    root::panels::shown(ui) != Shown::Hidden,
                )
            });
            trace.borrow_mut().clear();

            let token = main.token.get_untracked();
            let session = main.health.with_untracked(|h| h.session());
            // A newer saved choice makes an accidental rewrite of Beta visible.
            env.runtime
                .save_last_channel(Some(env.source_id), &env.alpha_key);
            assert!(resume::adopt(ui));
            let expected_target =
                iptv_runtime::Runtime::playback_authority(&*env.runtime.schedule(), 1)
                    .expect("seeded beta authority")
                    .channel_target(env.beta_key.clone());
            assert_eq!(
                main.channel_target.get_untracked(),
                Some(expected_target),
                "adopt_early must populate main.channel_target for cold-start adoption"
            );

            // Expected grouping in resume::adopt:
            // 1. One atomic batch(|| ...) updating main.key, history, SetPlaying(Some(1)), early=None
            // 2. Separate panels::show_playing(ui) showing the banner in fullscreen
            assert_eq!(
                *trace.borrow(),
                vec![
                    (Some(env.beta_key.clone()), Some(1), false, false),
                    (Some(env.beta_key.clone()), Some(1), false, true),
                ]
            );
            assert_eq!(root::panels::shown(ui), Shown::Banner);
            assert_eq!(main.token.get_untracked(), token);
            assert_eq!(main.health.with_untracked(|h| h.session()), session);
            assert_eq!(
                env.runtime.load_last_channel(Some(env.source_id)),
                Some(env.alpha_key.clone())
            );
            assert!(!resume::adopt(ui));

            // Previous must remember the adopted channel on the next tune.
            ui.run(|| root::live_tune::LiveTuneEpoch::new(0).provide());
            root::live_tune::tune(
                ui,
                0,
                Playback::Live,
                crate::kit::tune_ticket::TuneGroup::Current,
            );
            assert_eq!(fx.player.previous_key(), Some(env.beta_key));
            fx.player.reset_watch_history();
            assert_eq!(fx.player.previous_key(), None);
            assert_eq!(main.key.get_untracked(), Some(env.alpha_key));

            fx.dispose();
        })
    });
}

#[test]
fn resume_adopt_missing_channel_clears_early_stops_and_returns_to_browse() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            env.runtime
                .save_last_channel(Some(env.source_id), &env.beta_key);
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            assert!(resume::early(ui, &env.stored, saved(&env.runtime, env.source_id)).await);
            assert!(resume::playing(ui));
            assert_eq!(root::chrome::mode_untracked(ui), ViewMode::Fullscreen);

            // Switch to an empty schedule so the early channel is no longer in the guide.
            let empty_dir = tempfile::tempdir().unwrap();
            let empty_rt = Rc::new(iptv_runtime::Runtime::new(iptv_runtime::Ports::new(
                empty_dir.path().to_path_buf(),
                |_| Ok(iptv_runtime::model::DatabaseKey::from_bytes(SEEDED_DB_KEY)),
            )));
            let adopted = with_runtime(empty_rt, || resume::adopt(ui));
            assert!(adopted);
            assert!(!resume::playing(ui));
            assert_eq!(resume::source(ui), None);
            assert_eq!(fx.player.main().source.get_untracked(), None);
            assert!(fx.player.main().health.with_untracked(|h| {
                matches!(h.phase(), iptv_presentation::playback_health::Phase::Idle)
            }));
            assert_eq!(root::chrome::mode_untracked(ui), ViewMode::Guide);

            fx.dispose();
        })
    });
}
