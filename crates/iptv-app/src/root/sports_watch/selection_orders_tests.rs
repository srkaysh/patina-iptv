//! Characterization of the player's selection, before it leaves the player
//! (tune PR 5a, tests only). Each test drives a real start through
//! `live_tune` and the player's own handlers (`on_state`, `on_error`,
//! `retry`, `reauthorize`, `stop`) and records what the viewer's windows
//! see, in order: the saved last channel and Last Channel's target (the
//! viewing history), the Sports watch's pending choice (the moment a choice
//! ends or starts, delivered by `live_tune::notify`), the selection's
//! `starting` and the tune's `continues`. They hold on master and must hold
//! unchanged after the selection moves into the tune store.
//!
//! What `tune_orders_tests.rs` pins is not repeated here: the order of
//! Stop, play-on-demand and tile close against a starting choice, Go Live's
//! saved group, Last Channel's record on success, and `notify`'s batch and
//! untracked wrapper. `iptv-presentation`'s selection tests pin the state
//! machine alone. Synthetic data only: the seeded two-channel playlist.

use std::{cell::RefCell, rc::Rc};

use iptv_presentation::playback::LiveHistoryTiming;

use super::*;
use crate::Playback;
use crate::kit::tune_ticket::{TuneGroup, TuneId};
use crate::root::live_tune::LiveTuneEpoch;
use crate::stores::fakes::playback_controllers_tests::{
    FixtureStores, record_effect,
    seeded::{SeedOptions, SeededEnv, run_seeded_async},
};
use crate::stores::shared::SharedCommand;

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

fn rig(env: &SeededEnv) -> (FixtureStores, LiveTuneEpoch) {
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
    (fx, epoch)
}

/// The native player reports the first picture of the main surface.
fn ready(fx: &FixtureStores) {
    let ui = fx.owner;
    let now = crate::root::shared::now_ms(ui);
    fx.player.main().health.update(|h| {
        h.resolved(now);
    });
    crate::playback::player::on_state(ui, 0, iptv_core::playback::PlayerState::Ready);
}

/// The host reports an HTTP 404 on the main surface: a fatal kind, so the
/// failure card stays and nothing retries behind it.
fn fail_for_good(fx: &FixtureStores) {
    crate::playback::player::on_error(fx.owner, 0, "ERROR_CODE_IO_BAD_HTTP_STATUS", Some(404));
}

/// A plain guide start of `channel` (history on start), ready.
fn play_ready(fx: &FixtureStores, channel: usize) {
    crate::root::live_tune::tune(fx.owner, channel, Playback::Live, TuneGroup::Current);
    ready(fx);
    assert_eq!(
        crate::root::player::playing_untracked(fx.owner),
        Some(channel)
    );
}

/// A Sports game on `channel` starts on the main surface, history earned on
/// its first picture. Returns its ticket; the game waits in the watch.
fn start_game(env: &SeededEnv, fx: &FixtureStores, channel: usize, event: &str) -> TuneId {
    let ui = fx.owner;
    let identity = {
        let schedule = env.runtime.schedule();
        iptv_guide::combined::live_identity(&*schedule, channel).expect("seeded channel identity")
    };
    let register = registration(
        ui,
        Selection {
            game: sample_game(event, identity),
            ask: false,
            overlap: false,
            fullscreen: None,
            replay: false,
        },
    );
    let mut started = None;
    crate::root::live_tune::tune_registered(
        ui,
        channel,
        Playback::Live,
        LiveHistoryTiming::OnFirstReady,
        |id| {
            started = Some(id);
            register(id);
        },
    );
    started.expect("registered tune id")
}

fn key(env: &SeededEnv, channel: usize) -> String {
    env.runtime
        .schedule()
        .channel_key(channel)
        .expect("seeded channel key")
}

/// The channel saved as the last watched (what a restart resumes).
fn saved(env: &SeededEnv) -> Option<String> {
    env.runtime
        .load_last_watched(Some(env.source_id))
        .map(|last| last.channel)
}

/// One row per change of what the viewer's windows hold: the saved last
/// channel is read untracked at that moment.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    /// Last Channel's target (`live_tune::previous_key`).
    previous: Option<String>,
    pending: bool,
    starting: bool,
    saved: Option<String>,
}

fn rows(env: &SeededEnv, fx: &FixtureStores) -> Rc<RefCell<Vec<Row>>> {
    let runtime = Rc::clone(&env.runtime);
    let source = env.source_id;
    let (owner, watch) = (fx.owner, state(fx.owner).expect("watch state"));
    record_effect(fx.owner, move || Row {
        previous: crate::root::live_tune::previous_key(owner),
        pending: watch.pending.with(|slot| slot.is_some()),
        starting: untracked(|| {
            crate::root::live_tune::selection_facts(owner)
                .starting
                .is_some()
        }),
        saved: untracked(|| {
            runtime
                .load_last_watched(Some(source))
                .map(|last| last.channel)
        }),
    })
}

/// A start made from the guide earns its history when it starts; one made
/// with `OnFirstReady` earns it on its first picture, and until then Last
/// Channel still targets the committed channel.
#[test]
fn history_is_earned_on_start_or_on_the_first_picture_by_the_choice_s_timing() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let (fx, _epoch) = rig(&env);
            let (k0, k1) = (key(&env, 0), key(&env, 1));
            play_ready(&fx, 0);
            play_ready(&fx, 1);
            assert_eq!(saved(&env), Some(k1.clone()));
            assert_eq!(fx.previous_key(), Some(k0.clone()));

            // OnStart: channel 0 is the saved channel before any picture.
            crate::root::live_tune::tune(fx.owner, 0, Playback::Live, TuneGroup::Current);
            assert_eq!(
                saved(&env),
                Some(k0.clone()),
                "OnStart earns history at once"
            );
            ready(&fx);
            assert_eq!(fx.previous_key(), Some(k1.clone()));

            // OnFirstReady: nothing is earned until the picture.
            let id = start_game(&env, &fx, 1, "game-timing");
            assert_eq!(fx.starting(), Some(id));
            assert_eq!(
                saved(&env),
                Some(k0.clone()),
                "no history before the first picture"
            );
            assert_eq!(
                fx.previous_key(),
                Some(k0.clone()),
                "Last Channel stays on the committed channel while a start is provisional"
            );
            ready(&fx);
            assert_eq!(fx.starting(), None);
            assert_eq!(saved(&env), Some(k1.clone()), "earned on the first picture");
            assert_eq!(fx.previous_key(), Some(k0));
            fx.dispose();
        })
    });
}

/// A start that fails before its first picture ends its choice once: the
/// game's pending choice goes (the outcome reaches Sports), the selection
/// stops starting, no history is earned, and Last Channel still targets the
/// committed channel, not the one that failed. A second failure and a retry
/// do not end it again.
#[test]
fn a_start_that_fails_before_its_first_picture_ends_its_choice_once() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let (fx, epoch) = rig(&env);
            let k1 = key(&env, 1);
            play_ready(&fx, 0);
            play_ready(&fx, 1);
            // The viewer asks for channel 0 again, as a game.
            let id = start_game(&env, &fx, 0, "game-fails");
            let trace = rows(&env, &fx);
            let before = trace.borrow().len();
            assert_eq!(fx.previous_key(), Some(k1.clone()));
            assert!(epoch.continues(id));

            // A network error before the first picture retries behind a
            // card: the choice is still starting.
            crate::playback::player::on_error(
                fx.owner,
                0,
                "ERROR_CODE_IO_NETWORK_CONNECTION_FAILED",
                None,
            );
            assert_eq!(fx.starting(), Some(id), "a retry card alone ends nothing");
            assert_eq!(trace.borrow().len(), before, "and changes nothing");

            fail_for_good(&fx);
            let after = trace.borrow()[before..].to_vec();
            assert_eq!(
                after.iter().filter(|row| !row.pending).count(),
                1,
                "the pending choice goes exactly once: {after:?}"
            );
            let last = after.last().expect("the failure changed something");
            assert_eq!(
                (last.pending, last.starting, last.saved.clone()),
                (false, false, Some(k1.clone())),
                "{after:?}"
            );
            assert_eq!(fx.previous_key(), Some(k1.clone()));
            assert_eq!(fx.starting(), None);

            // A second failure report of the same session ends nothing again.
            let settled = trace.borrow().len();
            fail_for_good(&fx);
            assert_eq!(trace.borrow().len(), settled, "no second outcome");
            assert_eq!(saved(&env), Some(k1));
            fx.dispose();
        })
    });
}

/// A failed start's "Try again" plays the channel without reviving the
/// choice: the game stays gone, and the channel earns its history on the
/// first picture of the retry (`Outcome::Recovered`).
#[test]
fn try_again_after_a_failed_start_earns_history_without_reviving_the_choice() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let (fx, _epoch) = rig(&env);
            let (k0, k1) = (key(&env, 0), key(&env, 1));
            play_ready(&fx, 0);
            let id = start_game(&env, &fx, 1, "game-retry");
            assert_eq!(fx.starting(), Some(id));
            fail_for_good(&fx);
            let watch = state(fx.owner).expect("watch state");
            assert!(watch.pending.with_untracked(|slot| slot.is_none()));
            assert_eq!(
                saved(&env),
                Some(k0.clone()),
                "nothing earned by the failure"
            );

            crate::playback::player::retry(fx.owner);
            assert_eq!(fx.starting(), None, "a retry is not a new choice");
            assert!(watch.pending.with_untracked(|slot| slot.is_none()));
            assert_eq!(saved(&env), Some(k0.clone()), "not before the picture");
            ready(&fx);
            assert_eq!(
                saved(&env),
                Some(k1.clone()),
                "earned on the retry's picture"
            );
            assert_eq!(fx.previous_key(), Some(k0));
            assert!(
                watch.pending.with_untracked(|slot| slot.is_none()),
                "the choice stays ended"
            );
            fx.dispose();
        })
    });
}

/// A foreground reauthorization of a starting choice continues it on the new
/// session: the same ticket is still starting, and the first picture of the
/// new session starts it (its pending game goes then, not before).
#[test]
fn reauthorizing_a_starting_choice_continues_it_on_the_new_session() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let (fx, epoch) = rig(&env);
            let k1 = key(&env, 1);
            play_ready(&fx, 0);
            let id = start_game(&env, &fx, 1, "game-reauthorize");
            let first = crate::playback::player::main_session(fx.owner);
            let trace = rows(&env, &fx);
            let before = trace.borrow().len();

            crate::playback::player::reauthorize(fx.owner, 0, true);
            let second = crate::playback::player::main_session(fx.owner);
            assert_ne!(first, second, "a new transport session");
            assert_eq!(fx.starting(), Some(id), "the same choice is still starting");
            assert!(epoch.continues(id));
            assert!(
                trace.borrow()[before..].iter().all(|row| row.pending),
                "reauthorizing ends nothing: {:?}",
                &trace.borrow()[before..]
            );
            ready(&fx);
            assert_eq!(fx.starting(), None);
            assert_eq!(
                saved(&env),
                Some(k1),
                "history on the new session's picture"
            );
            let watch = state(fx.owner).expect("watch state");
            assert!(watch.pending.with_untracked(|slot| slot.is_none()));
            fx.dispose();
        })
    });
}

/// A choice that is replaced while starting ends first (its game goes), and
/// the replaced session is abandoned while the replacement waits for its
/// admission; Last Channel keeps targeting the last committed channel, not
/// the abandoned one. (The replacement is a bare ticket: the admission wait
/// is the PIN or switch delay of a real one.)
#[test]
fn replacing_a_starting_choice_ends_it_first_and_abandons_its_session() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let (fx, epoch) = rig(&env);
            let k1 = key(&env, 1);
            play_ready(&fx, 0);
            play_ready(&fx, 1);
            let first = start_game(&env, &fx, 0, "game-first");
            let session = crate::playback::player::main_session(fx.owner).expect("a session");
            assert_eq!(fx.starting(), Some(first));
            assert!(!fx.abandoned(session) && !fx.waiting_for_admission());
            let trace = rows(&env, &fx);
            let before = trace.borrow().len();

            let second = epoch.begin_test_selection();
            let seen = trace.borrow()[before..].to_vec();
            assert!(
                !epoch.continues(first) && epoch.continues(second),
                "the first choice retired, the second current"
            );
            assert!(fx.waiting_for_admission(), "the second waits");
            assert_eq!(fx.starting(), None, "the first no longer starts");
            assert!(fx.abandoned(session), "the replaced session is abandoned");
            assert!(
                seen.iter().any(|row| !row.pending) && seen.last().is_some_and(|row| !row.pending),
                "the first game ended: {seen:?}"
            );
            assert_eq!(
                fx.previous_key(),
                Some(k1.clone()),
                "Last Channel targets the committed channel"
            );
            assert_eq!(saved(&env), Some(k1));
            fx.dispose();
        })
    });
}

/// Stopping ends a choice once per choice: Stop of a starting game takes its
/// pending choice, a second Stop ends nothing, and Stop after the first
/// picture (the choice already started) ends nothing either.
#[test]
fn stop_ends_a_starting_choice_once_and_a_started_one_never() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let (fx, _epoch) = rig(&env);
            let k0 = key(&env, 0);
            play_ready(&fx, 0);
            let id = start_game(&env, &fx, 1, "game-stop");
            assert_eq!(fx.starting(), Some(id));
            assert_eq!(
                fx.previous_key(),
                Some(k0.clone()),
                "while the game's start is provisional Last Channel targets the committed channel"
            );
            let trace = rows(&env, &fx);
            let before = trace.borrow().len();

            crate::playback::player::stop(fx.owner);
            assert_eq!(
                fx.previous_key(),
                None,
                "Stop drops the provisional start with its binding, not only its choice"
            );
            let after_stop = trace.borrow()[before..].to_vec();
            assert_eq!(
                after_stop.iter().filter(|row| !row.pending).count(),
                1,
                "{after_stop:?}"
            );
            let settled = trace.borrow().len();
            crate::playback::player::stop(fx.owner);
            assert_eq!(trace.borrow().len(), settled, "a second Stop ends nothing");
            assert_eq!(saved(&env), Some(k0));

            // A started choice: stopping later has no outcome to deliver.
            play_ready(&fx, 0);
            let started = start_game(&env, &fx, 1, "game-started");
            ready(&fx);
            assert_eq!(fx.starting(), None);
            let watch = state(fx.owner).expect("watch state");
            assert!(
                watch.pending.with_untracked(|slot| slot.is_none()),
                "{started:?}"
            );
            let settled = trace.borrow().len();
            crate::playback::player::stop(fx.owner);
            assert!(
                trace.borrow()[settled..].iter().all(|row| !row.pending),
                "nothing pending changes"
            );
            fx.dispose();
        })
    });
}

/// Reusing the playing session for a waiting choice: the choice is admitted
/// first (the `admitted` callback runs while its game still waits), then it
/// completes as `Reused` (its game is taken), with no new session and
/// nothing starting meanwhile.
#[test]
fn reusing_the_playing_session_admits_the_choice_before_it_completes() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let (fx, epoch) = rig(&env);
            let ui = fx.owner;
            let k0 = key(&env, 0);
            play_ready(&fx, 0);
            let session = crate::playback::player::main_session(ui);
            let identity = {
                let schedule = env.runtime.schedule();
                iptv_guide::combined::live_identity(&*schedule, 0).expect("identity")
            };
            let id = epoch.begin_test_selection();
            registration(
                ui,
                Selection {
                    game: sample_game("game-reuse", identity),
                    ask: false,
                    overlap: false,
                    fullscreen: None,
                    replay: false,
                },
            )(id);
            let watch = state(ui).expect("watch state");
            assert!(fx.waiting_for_admission());
            let trace = rows(&env, &fx);
            let before = trace.borrow().len();

            let mut admitted_while_pending = None;
            assert!(
                epoch.reuse_selection(id, || {
                    admitted_while_pending =
                        Some(watch.pending.with_untracked(|slot| slot.is_some()));
                }),
                "the playing session is reused"
            );
            assert_eq!(
                admitted_while_pending,
                Some(true),
                "admitted before the outcome is delivered"
            );
            assert!(!fx.waiting_for_admission());
            assert_eq!(fx.starting(), None);
            assert_eq!(crate::playback::player::main_session(ui), session);
            let seen = trace.borrow()[before..].to_vec();
            assert!(
                seen.last().is_some_and(|row| !row.pending),
                "then completed, its game taken: {seen:?}"
            );
            assert_eq!(saved(&env), Some(k0));
            fx.dispose();
        })
    });
}

/// Last Channel's target is a tracked read of the viewing history: an effect
/// that reads nothing else hears each change of it. (Every other row of these
/// tests also reads the pending choice, which changes at the same moments, so
/// none of them would notice if the move made the read untracked. Added in 5b.)
#[test]
fn last_channels_target_is_a_tracked_read_of_the_history() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let (fx, _epoch) = rig(&env);
            let owner = fx.owner;
            let seen = record_effect(owner, move || crate::root::live_tune::previous_key(owner));
            let first = seen.borrow().len();
            play_ready(&fx, 0);
            let after_first = seen.borrow().len();
            assert!(
                after_first > first,
                "the effect is told the history changed: {first} -> {after_first}"
            );
            play_ready(&fx, 1);
            assert!(seen.borrow().len() > after_first);
            assert_eq!(seen.borrow().last().cloned().flatten(), Some(key(&env, 0)));
            fx.dispose();
        })
    });
}
