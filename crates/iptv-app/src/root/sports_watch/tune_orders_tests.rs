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

/// What `starting_game` sets up.
struct Starting {
    fx: FixtureStores,
    epoch: LiveTuneEpoch,
    id: crate::kit::tune_ticket::TuneId,
    watch: Watch,
}

/// A Sports game is starting on the main surface (the player's selection is
/// starting it, its game pending in the watch), over channel 0 that played.
fn starting_game(
    env: &crate::stores::fakes::playback_controllers_tests::seeded::SeededEnv,
) -> Starting {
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
    let ch1_id =
        iptv_guide::combined::live_identity(&*schedule, 1).expect("seeded channel 1 identity");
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
    Starting {
        fx,
        epoch,
        id,
        watch,
    }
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
            let Starting {
                fx,
                epoch,
                id,
                watch,
            } = starting_game(&env);
            let ui = fx.owner;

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

/// `player::stop` (the viewer's Stop, via `stop_current`): Stop leaves live
/// the one way every exit does (`leave_live`): the tune retires first, so
/// Sports hears the outcome with the tune already retired. Before the
/// player's leave orders were one, Stop ended the selection first and
/// `close` retired the tune afterwards (the opposite of `play_vod`,
/// tune-pilot F7).
#[test]
fn stop_retires_the_tune_before_the_outcome_is_delivered() {
    let (changes, after) = leave_with_a_starting_game(Leave::Stop);
    assert_eq!(
        changes[1..],
        [gone(false)],
        "at the outcome the tune is already retired"
    );
    assert_eq!(after, gone(false));
}

/// `player::play_vod` (`leave_live_for_on_demand` -> `leave_selection`): the
/// same order as Stop, from a different caller; both leave through
/// `leave_live`.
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

/// The phase a surface ends in after its retry came due, with the main
/// surface holding a staged Sports choice or not (`recover.rs` `run_retry`).
/// `h.due` moves the surface to `Resolving` before the staged check, so a
/// main retry that the stage drops stays there, and one that goes on to open
/// (here: a channel that does not exist) ends `Failed`.
fn phase_after_a_due_retry(surface: usize, staged: bool) -> String {
    use iptv_presentation::playback_health::Phase;

    let phase = Arc::new(Mutex::new(String::new()));
    let out = Arc::clone(&phase);
    crate::stores::fakes::playback_controllers_tests::run_headless_timer(
        std::time::Duration::from_secs(15),
        move |rt| {
            let fx = FixtureStores::new(rt);
            let ui = fx.owner;
            let epoch = ui.run(|| {
                let epoch = LiveTuneEpoch::new(0);
                epoch.provide();
                crate::root::sports_tune::provide(ui);
                epoch
            });
            fx.player_store
                .command(PlayerCommand::SetPlayback(Playback::Live));
            fx.player_store.command(PlayerCommand::SetPlaying(Some(0)));
            let now = crate::root::shared::now_ms(ui);
            let mut main_session = 0;
            fx.player
                .main()
                .health
                .update(|h| main_session = h.start(true, now));
            if surface != 0 {
                fx.player.stream(surface).health.update(|h| {
                    h.start(true, now);
                });
            }
            if staged {
                crate::root::sports_tune::install_test_pending_select(ui, &epoch, 1, main_session)
                    .expect("staged choice");
                assert!(crate::root::sports_tune::staged_on_main(ui));
            }
            crate::playback::player::on_error(
                ui,
                surface,
                "ERROR_CODE_IO_NETWORK_CONNECTION_FAILED",
                Some(503),
            );
            let stream = fx.player.stream(surface);
            assert!(
                stream
                    .health
                    .with_untracked(|h| matches!(h.phase(), Phase::Retrying { .. })),
                "the error arms a retry"
            );
            drop(set_timeout(std::time::Duration::from_secs(14), move || {
                *out.lock().unwrap() = stream.health.with_untracked(|h| format!("{:?}", h.phase()));
            }));
            Box::new(move || {})
        },
    );
    phase.lock().unwrap().clone()
}

/// A staged main choice drops the main surface's due retry: it stays
/// `Resolving`, opening nothing (`recover.rs:94`).
#[test]
fn a_staged_main_choice_drops_the_main_surfaces_due_retry() {
    assert_eq!(phase_after_a_due_retry(0, true), "Resolving");
}

/// Control: without the stage the same retry goes on to open (and here
/// fails, the fixture having no channel).
#[test]
fn a_due_main_retry_opens_when_nothing_is_staged() {
    assert!(phase_after_a_due_retry(0, false).starts_with("Failed("));
}

/// The stage is the main surface's: a tile's due retry is not dropped.
#[test]
fn a_staged_main_choice_does_not_drop_a_tiles_due_retry() {
    let phase = phase_after_a_due_retry(1, true);
    assert_ne!(phase, "Resolving", "the tile's retry went on to open");
    assert!(!phase.starts_with("Retrying"), "and left Retrying: {phase}");
}

/// Channel 0 started by `play` and ready: the session is resolved and the
/// native player reports Ready through the player's own handler, so the
/// selection sees it and records the live history.
fn ready_on_main(fx: &FixtureStores) {
    let ui = fx.owner;
    let now = crate::root::shared::now_ms(ui);
    fx.player.main().health.update(|h| {
        h.resolved(now);
    });
    crate::playback::player::on_state(ui, 0, iptv_core::playback::PlayerState::Ready);
}

/// Go Live returns to the live stream of the channel that is playing, as
/// `TuneGroup::Continue`: the channel did not change, so the group saved for
/// it stays what it was (`record_live_history`: `changed || !keep_group`).
#[test]
fn go_live_keeps_the_group_saved_for_the_playing_channel() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
            ui.run(|| {
                LiveTuneEpoch::new(0).provide();
                crate::root::sports_tune::provide(ui);
            });
            let key = env
                .runtime
                .schedule()
                .channel_key(0)
                .expect("seeded channel 0 key");

            // Channel 0 plays live from the list's "All" entry: no group.
            crate::playback::tune_entry::tune_channel(
                ui,
                0,
                Playback::Live,
                crate::kit::tune_ticket::TuneGroup::Current,
            );
            ready_on_main(&fx);
            assert_eq!(
                crate::root::player::playing_untracked(ui),
                Some(0),
                "channel 0 plays"
            );
            // A group is saved for it that the list on screen does not show.
            env.runtime
                .save_last_watched(Some(env.source_id), &key, Some("group-x"));
            let saved = |why: &str| {
                env.runtime
                    .load_last_watched(Some(env.source_id))
                    .unwrap_or_else(|| panic!("{why}: a last channel is saved"))
            };
            assert_eq!(saved("before").group.as_deref(), Some("group-x"));

            // A catch-up of the same channel, then Go Live.
            fx.player_store
                .command(PlayerCommand::SetPlayback(Playback::CatchUp {
                    window: None,
                    start: 60,
                    offset: 0,
                }));
            let opens_before = fx.player.starting_selection();
            crate::playback::tune_entry::request_tune(
                ui,
                crate::kit::tune_ticket::TuneIntent::GoLive,
            );
            assert_ne!(
                fx.player.starting_selection(),
                opens_before,
                "Go Live tuned the channel again"
            );
            ready_on_main(&fx);
            let after = saved("after");
            assert_eq!(after.channel, key);
            assert_eq!(
                after.group.as_deref(),
                Some("group-x"),
                "Go Live keeps the saved group (TuneGroup::Continue)"
            );

            // Control: the same channel tuned again with `Current` saves the
            // list's group (none), so the check above would have seen it.
            fx.player_store
                .command(PlayerCommand::SetPlayback(Playback::Live));
            crate::playback::tune_entry::tune_channel(
                ui,
                0,
                Playback::Live,
                crate::kit::tune_ticket::TuneGroup::Current,
            );
            ready_on_main(&fx);
            assert_eq!(
                saved("control").group,
                None,
                "Current saves the list's group"
            );
            fx.dispose();
        })
    });
}

/// Last Channel returns to the previous live channel and records it as the
/// last watched, with the group the list shows after `show_channel`
/// (`TuneGroup::Current`). A mutation of that group to `Zap` or `Continue` is
/// equivalent here: `show_channel` puts the row in the list, and the channel
/// has changed, so both save the same group. Only the channel and the presence of
/// the list's group are pinned.
#[test]
fn last_channel_returns_to_the_previous_channel_and_records_it() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
            ui.run(|| {
                LiveTuneEpoch::new(0).provide();
                crate::root::sports_tune::provide(ui);
                provide(ui);
            });
            let (key0, key1) = {
                let schedule = env.runtime.schedule();
                (
                    schedule.channel_key(0).expect("seeded channel 0 key"),
                    schedule.channel_key(1).expect("seeded channel 1 key"),
                )
            };
            for channel in [0, 1] {
                crate::playback::tune_entry::tune_channel(
                    ui,
                    channel,
                    Playback::Live,
                    crate::kit::tune_ticket::TuneGroup::Current,
                );
                ready_on_main(&fx);
                assert_eq!(crate::root::player::playing_untracked(ui), Some(channel));
            }
            let last = |why: &str| {
                env.runtime
                    .load_last_watched(Some(env.source_id))
                    .unwrap_or_else(|| panic!("{why}: a last channel is saved"))
            };
            assert_eq!(last("before").channel, key1);

            crate::root::live_tune::previous_channel(ui);
            assert_eq!(
                crate::root::player::playing_untracked(ui),
                Some(0),
                "Last Channel tunes the previous channel"
            );
            ready_on_main(&fx);
            let after = last("after");
            assert_eq!(after.channel, key0, "and records it");
            assert!(
                after.group.is_some(),
                "with the group `show_channel` opened the list on"
            );
            fx.dispose();
        })
    });
}

/// What `notify`'s wrapper (`untracked(|| batch(..))`, `live_tune/selection.rs`)
/// guarantees, observed with a subscriber:
///
/// * **batch**: delivering a started outcome writes more than one signal of
///   the watch (the pending choice is taken, then the channel's games are
///   rewritten); a subscriber of both runs once, not once per write.
/// * **untracked**: what the delivery reads (the playback, the playing
///   channel) does not subscribe an effect that happens to deliver it.
/// * **wake after the outcome**: unobservable. `wake_deferred_tile_prompts`
///   only reads the queue and detaches a task (`spawn_in_app`); the task
///   runs after the synchronous delivery whichever order the two calls
///   have, so no state or call a test can see differs. What it guarantees
///   is covered indirectly: the task sees the post-outcome state.
#[test]
fn a_started_outcome_reaches_a_subscriber_of_the_watch_as_one_change() {
    use iptv_presentation::playback::Outcome;

    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let Starting { fx, id, watch, .. } = starting_game(&env);
            let ui = fx.owner;
            assert!(
                crate::root::live_tune::current_channel(ui).is_some(),
                "a channel is playing, so the outcome is delivered, not dropped"
            );
            let pending = record_effect(ui, move || watch.pending.with(|slot| slot.is_some()));
            let games = record_effect(ui, move || watch.games.with(|games| games.len()));
            let both = record_effect(ui, move || {
                (
                    watch.pending.with(|slot| slot.is_some()),
                    watch.games.with(|games| games.len()),
                )
            });

            crate::root::live_tune::notify(ui, Some(Outcome::Started(id)));

            assert_eq!(
                *pending.borrow(),
                [true, false],
                "the pending choice was taken"
            );
            assert_eq!(games.borrow().len(), 2, "and the games were rewritten");
            assert_eq!(
                both.borrow().len(),
                2,
                "a subscriber of both saw one change, not one per write: {:?}",
                both.borrow()
            );
            fx.dispose();
        })
    });
}

#[test]
fn delivering_an_outcome_inside_an_effect_does_not_subscribe_it() {
    use iptv_presentation::playback::Outcome;
    use std::cell::Cell;

    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let Starting { fx, id, .. } = starting_game(&env);
            let ui = fx.owner;
            let runs = Rc::new(Cell::new(0));
            let counted = Rc::clone(&runs);
            ui.run(move || {
                effect(move || {
                    counted.set(counted.get() + 1);
                    crate::root::live_tune::notify(ui, Some(Outcome::Started(id)));
                });
            });
            assert_eq!(runs.get(), 1, "the effect ran once");

            // What the delivery reads: the playback and the playing channel.
            fx.player_store
                .command(PlayerCommand::SetPlayback(Playback::CatchUp {
                    window: None,
                    start: 60,
                    offset: 0,
                }));
            fx.player_store.command(PlayerCommand::SetPlaying(Some(1)));
            assert_eq!(runs.get(), 1, "changing them did not re-run it");
            fx.dispose();
        })
    });
}
