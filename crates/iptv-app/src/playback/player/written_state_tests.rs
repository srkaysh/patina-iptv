//! What each start leaves written about "what plays on a surface" (step C2),
//! and what Stop leaves after it. Tests only, passing on the base: they pin
//! today's writes so that moving them to one place changes none of them
//! unless a commit says so. A field a start does not set is pinned as unset
//! (the Live-TV window's `channel_target`). Synthetic data only.
//!
//! Test stability (`docs/test-stability.md`): every wait is on a state, none
//! on a window of time (no sleeps, no `assert_quiet`); the seeded harness
//! runs on a manual clock, so there is no real-time race; no shared global
//! state beyond the harness's own lock, which the seeded runner takes.

use nsh_core::prelude::*;

use crate::Playback;
use crate::playback::player::Player;
use crate::stores::fakes::playback_controllers_tests::{
    FixtureStores, sample_job, sample_vod,
    seeded::{SeedOptions, SeededEnv, run_seeded_async},
};

/// The signals that hold "what plays", read together. Keys and targets are
/// compared by their key text: the incarnation is the fixture's.
#[derive(Debug, PartialEq, Eq)]
struct Written {
    playing: Option<usize>,
    playback: Playback,
    key: Option<String>,
    target: Option<String>,
    vod: Option<String>,
    recorded: Option<i64>,
    early: bool,
    startup: Option<String>,
    tile_channel: Option<usize>,
    tile_key: Option<String>,
    tile_target: Option<String>,
}

impl Written {
    /// Nothing plays and nothing is written: the state before a start and
    /// after Stop.
    fn nothing() -> Self {
        Self {
            playing: None,
            playback: Playback::Live,
            key: None,
            target: None,
            vod: None,
            recorded: None,
            early: false,
            startup: None,
            tile_channel: None,
            tile_key: None,
            tile_target: None,
        }
    }
}

fn written(fx: &FixtureStores) -> Written {
    written_of(fx.owner, fx.player)
}

fn written_of(ui: Owner, player: Player) -> Written {
    let main = player.main();
    let tile = player.stream(1);
    Written {
        playing: crate::root::player::playing_untracked(ui),
        playback: crate::root::player::playback_untracked(ui),
        key: main.key.get_untracked(),
        target: main.channel_target.get_untracked().map(|t| t.key),
        vod: player
            .vod
            .with_untracked(|v| v.as_ref().map(|(v, _)| v.key.id.clone())),
        recorded: player
            .recorded
            .with_untracked(|r| r.as_ref().map(|(job, _)| job.id.0)),
        early: player.early.with_untracked(Option::is_some),
        startup: player.startup_channel.get_untracked(),
        tile_channel: tile.play.row_untracked(),
        tile_key: tile.key.get_untracked(),
        tile_target: tile.channel_target.get_untracked().map(|t| t.key),
    }
}

fn catch_up() -> Playback {
    Playback::CatchUp {
        start: 3_600,
        offset: 0,
        window: None,
    }
}

fn provide_epoch(fx: &FixtureStores) {
    fx.owner
        .run(|| crate::root::live_tune::LiveTuneEpoch::new(0).provide());
}

fn run(test: impl FnOnce(SeededEnv, FixtureStores) + Send + 'static) {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(std::rc::Rc::clone(&env.runtime));
            provide_epoch(&fx);
            test(env, fx);
        })
    });
}

#[test]
fn a_live_tune_writes_the_row_the_key_and_the_target_and_stop_clears_only_the_row() {
    run(|env, fx| {
        let ui = fx.owner;
        assert_eq!(written(&fx), Written::nothing());
        crate::root::live_tune::tune(
            ui,
            1,
            Playback::Live,
            crate::kit::tune_ticket::TuneGroup::Current,
        );
        assert_eq!(
            written(&fx),
            Written {
                playing: Some(1),
                key: Some(env.beta_key.clone()),
                target: Some(env.beta_key.clone()),
                ..Written::nothing()
            },
            "a live tune: row, key and target; no vod, recording, early or tile"
        );
        crate::playback::player_keys::stopped(ui);
        assert_eq!(
            written(&fx),
            Written {
                key: Some(env.beta_key.clone()),
                target: Some(env.beta_key.clone()),
                ..Written::nothing()
            },
            "the viewer's Stop clears the row; the key and the target stay (Last channel)"
        );
        fx.dispose();
    });
}

#[test]
fn a_catch_up_start_writes_the_mode_with_the_row_and_stop_leaves_the_mode() {
    run(|env, fx| {
        let ui = fx.owner;
        let alpha = env.runtime.schedule().channel_key(0).expect("alpha's key");
        let begun = super::begin_main(ui, 0, catch_up(), || {}).expect("a player");
        assert_eq!(begun.previous, 0);
        assert_eq!(
            written(&fx),
            Written {
                playing: Some(0),
                playback: catch_up(),
                key: Some(alpha.clone()),
                target: Some(alpha.clone()),
                ..Written::nothing()
            },
            "a catch-up start: the mode with the row, key and target"
        );
        crate::playback::player_keys::stopped(ui);
        assert_eq!(
            written(&fx),
            Written {
                playing: None,
                playback: catch_up(),
                key: Some(alpha.clone()),
                target: Some(alpha.clone()),
                ..Written::nothing()
            },
            "Stop clears the row only: the mode stays CatchUp until the next start sets it"
        );
        fx.dispose();
    });
}

/// What was written when the title was published: the synthetic title has no
/// provider authority, so the start settles (and clears it) after it
/// publishes; the effect sees the state at the publication.
fn published_with_title(fx: &FixtureStores) -> std::rc::Rc<std::cell::RefCell<Vec<Written>>> {
    let (ui, player) = (fx.owner, fx.player);
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let out = std::rc::Rc::clone(&seen);
    ui.run(move || {
        effect(move || {
            if player.vod.with(Option::is_some) {
                out.borrow_mut().push(untracked(|| written_of(ui, player)));
            }
        });
    });
    seen
}

#[test]
fn a_movie_start_clears_the_channel_and_writes_the_title() {
    run(|env, fx| {
        let ui = fx.owner;
        crate::root::live_tune::tune(
            ui,
            1,
            Playback::Live,
            crate::kit::tune_ticket::TuneGroup::Current,
        );
        assert_eq!(written(&fx).key, Some(env.beta_key.clone()));
        let seen = published_with_title(&fx);
        let (movie, source) = sample_vod("A movie");
        super::play_vod(ui, movie, source, true);
        assert_eq!(
            seen.borrow().first(),
            Some(&Written {
                vod: Some("m-1".to_owned()),
                ..Written::nothing()
            }),
            "a movie replaces the channel: no row, key or target, the mode back at Live"
        );
        fx.dispose();
    });
}

#[test]
fn a_recording_start_clears_the_channel_writes_the_job_and_stop_clears_it() {
    run(|env, fx| {
        let ui = fx.owner;
        crate::root::live_tune::tune(
            ui,
            1,
            Playback::Live,
            crate::kit::tune_ticket::TuneGroup::Current,
        );
        assert_eq!(written(&fx).key, Some(env.beta_key.clone()));
        let (job, source) = sample_job("A recording");
        super::play_recording(ui, job, source, 0);
        assert_eq!(
            written(&fx),
            Written {
                recorded: Some(1),
                ..Written::nothing()
            },
            "a recording replaces the channel: no row, key or target"
        );
        super::stop(ui);
        assert_eq!(written(&fx), Written::nothing());
        fx.dispose();
    });
}

#[test]
fn a_recording_start_after_a_movie_clears_the_movie() {
    run(|_, fx| {
        let ui = fx.owner;
        let seen = published_with_title(&fx);
        let (movie, source) = sample_vod("A movie");
        super::play_vod(ui, movie, source, true);
        assert!(!seen.borrow().is_empty(), "the movie was published");
        let (job, source) = sample_job("A recording");
        super::play_recording(ui, job, source, 0);
        assert_eq!(
            written(&fx),
            Written {
                recorded: Some(1),
                ..Written::nothing()
            },
            "the recording start clears the movie"
        );
        fx.dispose();
    });
}

#[test]
fn a_window_start_writes_the_surface_row_and_key_but_no_target() {
    if !crate::host::PLAYER_POPUPS {
        return;
    }
    run(|env, fx| {
        let ui = fx.owner;
        crate::playback::player_windows::open(ui, 1);
        assert_eq!(
            written(&fx),
            Written {
                tile_channel: Some(1),
                tile_key: Some(env.beta_key.clone()),
                // A8: the Live-TV window start commits no channel target.
                tile_target: None,
                ..Written::nothing()
            },
            "a window: the surface's row and key, never surface 0's, and no target"
        );
        fx.dispose();
    });
}

#[test]
fn an_early_start_writes_no_row_and_adopting_it_adds_the_row_the_key_and_the_target() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(std::rc::Rc::clone(&env.runtime));
            provide_epoch(&fx);
            let ui = fx.owner;
            env.runtime
                .save_last_channel(Some(env.source_id), &env.beta_key);
            let last = env.runtime.load_last_watched(Some(env.source_id));
            assert!(super::resume::early(ui, &env.stored, last).await);
            let after_early = written(&fx);
            assert_eq!(after_early.playing, None, "no row before the guide");
            assert_eq!(after_early.key, None, "no key before adoption");
            assert_eq!(after_early.target, None);
            assert!(after_early.early, "the early stream is written");
            assert!(after_early.startup.is_some(), "the startup name is written");

            assert!(super::resume::adopt(ui));
            let adopted = written(&fx);
            assert_eq!(adopted.playing, Some(1), "adoption writes the row");
            assert_eq!(adopted.key, Some(env.beta_key.clone()));
            assert_eq!(adopted.target, Some(env.beta_key.clone()));
            assert!(!adopted.early, "adoption clears the early stream");
            assert_eq!(
                adopted.startup, after_early.startup,
                "adoption leaves the startup name until the first picture"
            );
            fx.dispose();
        })
    });
}

#[test]
fn a_guide_refresh_moves_the_row_and_keeps_the_key() {
    run(|env, fx| {
        let ui = fx.owner;
        crate::root::live_tune::tune(
            ui,
            1,
            Playback::Live,
            crate::kit::tune_ticket::TuneGroup::Current,
        );
        // The guide reordered: the committed key stays and the row it had is
        // stale until `follow_playing` finds it again by the key.
        crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPlaying(Some(0)));
        super::follow_playing(ui);
        assert_eq!(
            written(&fx),
            Written {
                playing: Some(1),
                key: Some(env.beta_key.clone()),
                target: Some(env.beta_key.clone()),
                ..Written::nothing()
            },
            "the row follows the key; the key and target stay"
        );
        // A row that is already right is not written again.
        let writes = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = std::rc::Rc::clone(&writes);
        fx.owner.run(move || {
            effect(move || {
                crate::root::player::playing(ui);
                seen.set(seen.get() + 1);
            });
        });
        let before = writes.get();
        super::follow_playing(ui);
        assert_eq!(writes.get(), before, "no rewrite when the row is right");
        fx.dispose();
    });
}

#[test]
fn a_player_windows_store_reads_its_parents_stream_for_its_surface() {
    run(|_, fx| {
        let ui = fx.owner;
        let (window, local) = ui.run(|| {
            crate::root::player::build_secondary_player_store_with(
                ui,
                1,
                crate::stores::player::PlayerListener::default(),
            )
        });
        let _ = local;
        let read = || window.playing_untracked();
        assert_eq!(read(), None);
        fx.player.stream(1).play.set_row(Some(1));
        assert_eq!(
            read(),
            Some(1),
            "the window's row is its surface's channel in the parent's stream"
        );
        fx.player.stream(1).play.set_row(None);
        assert_eq!(read(), None);
        fx.dispose();
    });
}
