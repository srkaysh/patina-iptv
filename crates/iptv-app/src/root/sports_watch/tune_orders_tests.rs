//! Characterization of the order in which playback tells the tune and the
//! Sports watch that a selection ended (tune-prep, round 2). They pin what
//! the code does today, before the player reports to the tune through a
//! hook; they must pass on #1080's head and keep passing after each move.
//!
//! Each test taps the moment the watch's pending choice is taken (the
//! selection outcome reaching Sports) with an effect on `Watch.pending`:
//! the effect runs when the outcome is delivered, inside `notify`'s batch,
//! so it sees the tune state and the player's selection as they are then.
//!
//! Test-only file, mounted from `sports_watch.rs`; synthetic data only.

use std::{
    rc::Rc,
    sync::{Arc, Mutex},
};

use iptv_presentation::playback::LiveHistoryTiming;
use nsh_core::prelude::*;

use super::*;
use crate::root::live_tune::LiveTuneEpoch;
use crate::stores::fakes::playback_controllers_tests::{
    FixtureStores, record_effect,
    seeded::{SeedOptions, run_seeded_async},
};
use crate::stores::shared::SharedCommand;
use crate::{Playback, root::player::PlayerCommand};

/// What the tap sees each time `Watch.pending` changes: whether a pending
/// game choice remains, whether the tune still treats the choice as current
/// (`LiveTuneEpoch::continues`), and whether the player's selection is still
/// starting (read while the outcome is delivered, so
/// a borrow still held by the player would panic here).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    pending: bool,
    tune_continues: bool,
    starting: bool,
}

fn sample_game(event_id: &str, channel: Identity) -> Game {
    let t = now();
    let event = EventKey(event_id.into());
    let option = WatchOption {
        event: event.clone(),
        channel,
        name: "Channel".into(),
        status: iptv_core::sports::WatchStatus::Confirmed,
        airing: iptv_core::sports::Interval::new(t - 600, t + 3_600).expect("valid interval"),
        revision: "rev-1".into(),
    };
    Game {
        event,
        title: "Team A vs Team B".into(),
        speech: None,
        matchup: None,
        option,
        guide_reason: None,
        fixture_replay: None,
        candidates: Vec::new(),
        from_hub: true,
    }
}

fn generated_vod() -> iptv_core::vod::Playing {
    use iptv_core::vod::{Card, Details, Key, Kind, Playing, Progress};

    let key = Key {
        source: 1,
        kind: Kind::Movie,
        id: "generated-movie".into(),
    };
    Playing {
        key: key.clone(),
        parent: None,
        title: "Generated movie".into(),
        progress: Progress::default(),
        details: Details {
            backdrop: None,
            trailer: None,
            incarnation: "generated-source".into(),
            item: Card {
                key,
                name: "Generated movie".into(),
                source_name: "Generated playlist".into(),
                categories: Vec::new(),
                poster: None,
                plot: None,
                year: None,
                rating_x10: None,
                duration_secs: None,
                progress: Progress::default(),
            },
            episodes: Vec::new(),
            resume_episode: None,
        },
        last_saved_ms: None,
        ended: false,
    }
}

#[derive(Clone, Copy, Debug)]
enum Leave {
    /// `player::stop`: `stop_current` ends the selection first, `close`
    /// tells the tune afterwards.
    Stop,
    /// `player::play_vod`: `leave_live_for_on_demand` tells the tune first
    /// (`leave_selection`), then ends the selection.
    PlayVod,
    /// `player::stop_surface` on a tile (surface 1): not the main surface's
    /// tune, so `close` must not tell it.
    Tile,
}

/// A Sports game is starting on the main surface (the player's selection is
/// starting it, its game pending in the watch), over a channel that played.
/// Leaves live the given way and returns what the tap saw, in order, from the
/// moment the pending choice went.
fn leave_with_a_starting_game(leave: Leave) -> (Vec<Seen>, Seen) {
    let seen = Arc::new(Mutex::new((Vec::new(), None)));
    let out = Arc::clone(&seen);
    run_seeded_async(SeedOptions::default(), move |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
            let epoch = ui.run(|| {
                let epoch = LiveTuneEpoch::new(0);
                epoch.provide();
                crate::root::sports_tune::provide(ui);
                provide(ui);
                epoch
            });
            let schedule = env.runtime.schedule();
            let ch0_key = schedule.channel_key(0).expect("seeded channel 0 key");
            let ch1_id = iptv_guide::combined::live_identity(&*schedule, 1)
                .expect("seeded channel 1 identity");
            drop(schedule);

            // Channel 0 plays and is ready.
            fx.player_store.command(PlayerCommand::SetPlaying(Some(0)));
            fx.player_store
                .command(PlayerCommand::SetPlayback(Playback::Live));
            fx.player.main().key.set(Some(ch0_key));
            fx.player.main().health.update(|h| {
                h.start(true, 1_000);
                h.resolved(1_001);
                h.on_state(iptv_core::playback::PlayerState::Ready, 1_002);
            });

            // A game on channel 1 starts, registered before dispatch.
            let register = registration(
                ui,
                Selection {
                    game: sample_game("game-starting", ch1_id),
                    ask: false,
                    overlap: false,
                    fullscreen: None,
                    replay: false,
                },
            );
            let mut started = None;
            crate::root::live_tune::tune_registered(
                ui,
                1,
                Playback::Live,
                LiveHistoryTiming::OnFirstReady,
                |id| {
                    started = Some(id);
                    register(id);
                },
            );
            let id = started.expect("registered tune id");
            let watch = state(ui).expect("sports watch state");
            assert!(watch.pending.with_untracked(|slot| slot.is_some()));
            assert_eq!(
                fx.player.starting_selection(),
                Some(id),
                "the selection is starting it"
            );
            assert!(epoch.continues(id), "the tune is current");

            // The tap: runs once now (pending still set), then at each change.
            let player = fx.player;
            let tap = record_effect(ui, move || Seen {
                pending: watch.pending.with(|slot| slot.is_some()),
                tune_continues: untracked(|| epoch.continues(id)),
                starting: untracked(|| player.starting_selection().is_some()),
            });
            assert_eq!(tap.borrow().len(), 1, "the tap's first run");

            match leave {
                Leave::Stop => crate::playback::player::stop(ui),
                Leave::Tile => crate::playback::player::stop_surface(ui, 1),
                Leave::PlayVod => crate::playback::player::play_vod(
                    ui,
                    generated_vod(),
                    iptv_core::playback::PlaySource::new("https://example.test/movie.mp4"),
                    false,
                ),
            }
            let after = Seen {
                pending: watch.pending.with_untracked(|slot| slot.is_some()),
                tune_continues: untracked(|| epoch.continues(id)),
                starting: untracked(|| player.starting_selection().is_some()),
            };
            *out.lock().unwrap() = (tap.borrow().clone(), Some(after));
            fx.dispose();
        })
    });
    let (changes, after) = seen.lock().unwrap().clone();
    (changes, after.expect("the scenario ran"))
}

fn gone(tune_continues: bool) -> Seen {
    Seen {
        pending: false,
        tune_continues,
        starting: false,
    }
}

/// `player::stop` (the viewer's Stop, via `stop_current`): the selection
/// ends first, so Sports hears the outcome while the tune still treats the
/// game as current; `close` retires the tune afterwards.
#[test]
fn stop_delivers_the_outcome_before_the_tune_is_retired() {
    let (changes, after) = leave_with_a_starting_game(Leave::Stop);
    assert_eq!(
        changes[1..],
        [gone(true)],
        "at the outcome the tune is still current, the selection already ended"
    );
    assert_eq!(after, gone(false), "afterwards the tune is retired");
}

/// `player::play_vod` (`leave_live_for_on_demand` -> `leave_selection`): the
/// tune is told first, so Sports hears the outcome with the tune retired.
/// The opposite of Stop's order (tune-pilot F7).
#[test]
fn playing_on_demand_retires_the_tune_before_the_outcome_is_delivered() {
    let (changes, after) = leave_with_a_starting_game(Leave::PlayVod);
    assert_eq!(
        changes[1..],
        [gone(false)],
        "at the outcome the tune is already retired"
    );
    assert_eq!(after, gone(false));
}

/// Closing a tile never tells the main surface's tune (`close` checks the
/// epoch's surface): the main game keeps starting and stays pending.
#[test]
fn closing_a_tile_leaves_the_main_games_tune_and_selection_alone() {
    let (changes, after) = leave_with_a_starting_game(Leave::Tile);
    assert_eq!(changes.len(), 1, "nothing changed for Sports: {changes:?}");
    assert_eq!(
        after,
        Seen {
            pending: true,
            tune_continues: true,
            starting: true,
        }
    );
}
