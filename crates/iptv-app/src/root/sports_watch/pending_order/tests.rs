//! Order characterization for the pending Sports choice's three callers in
//! `root/sports.rs` (tests only, no product change). Each test drives the
//! caller through its real entry point and pins what the steps leave behind.
//! Where a step's reaction can be seen as it happens, the test records the
//! order with an effect on the change itself (no clock): the video is shown
//! after the choice is retired, the game guide is left before the choice is
//! abandoned, the replay banner follows the full-screen entry. Two orders
//! commute on final state and are not pinned: `HandOffThenTune`'s two steps,
//! and `Fullscreen::Direct`'s full-screen entry against hiding the play bar.
//! Sports off closes the hub after the abandon: a swap there is caught too.
//! Channels, games and the playlist are synthetic.
//!
//! Each caller now leaves the choice through `leave_pending`:
//! 1. The hub's "return to the video" hook: `Next::ReturnToVideo` (retire the
//!    unstarted choice, check again that the viewer can return, show the video).
//! 2. Turning Sports off: `Next::Disabled` (leave the game guide, abandon),
//!    then `store.close()` in `root::sports`.
//! 3. A pre-kickoff pick that tunes the channel: `Next::HandOffThenTune`.
//!    `watch_now` is private to `root::sports`, so the test calls the owner
//!    with the variant `watch_now` passes.

use std::rc::Rc;

use super::*;
use crate::root::live_tune::LiveTuneEpoch;
use crate::stores::fakes::playback_controllers_tests::{
    FixtureStores,
    seeded::{SeedOptions, SeededEnv, run_seeded_async},
};
use crate::stores::player::PlayerCommand;
use crate::stores::shared::SharedCommand;
use crate::stores::sports::SportsStore;
use iptv_presentation::panels::Shown;

struct Lane {
    fx: FixtureStores,
    epoch: LiveTuneEpoch,
    store: SportsStore,
    ch0_id: Identity,
    ch1_id: Identity,
}

/// The window's stores, the live-tune epoch and the real Sports install.
fn lane(env: &SeededEnv) -> Lane {
    let fx = FixtureStores::new(Rc::clone(&env.runtime));
    let ui = fx.owner;
    crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
    let epoch = ui.run(|| {
        let epoch = LiveTuneEpoch::new(0);
        epoch.provide();
        crate::root::sports_tune::provide(ui);
        epoch
    });
    let store = ui
        .run(|| crate::root::sports::install(ui, Rc::clone(&env.runtime)))
        .expect("Sports installs on a desktop host");
    let schedule = env.runtime.schedule();
    let ch0_id = iptv_guide::combined::live_identity(&*schedule, 0).expect("channel 0 identity");
    let ch1_id = iptv_guide::combined::live_identity(&*schedule, 1).expect("channel 1 identity");
    drop(schedule);
    Lane {
        fx,
        epoch,
        store,
        ch0_id,
        ch1_id,
    }
}

fn game(event_id: &str, channel: Identity) -> Game {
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

fn selection(game: Game) -> Selection {
    Selection {
        game,
        ask: false,
        overlap: false,
        fullscreen: None,
        replay: false,
    }
}

/// Channel 0 connecting (not yet Ready) and a waiting ordinary Sports choice
/// for channel 1 registered as the pending choice. Returns its id.
fn waiting_choice_over_connecting_channel(lane: &Lane, env: &SeededEnv) -> TuneId {
    let ui = lane.fx.owner;
    tune_registered(
        ui,
        0,
        Playback::Live,
        iptv_presentation::playback::LiveHistoryTiming::OnFirstReady,
        |_| {},
    );
    let connecting = crate::playback::player::main_session(ui).expect("connecting session");
    assert!(env.runtime.reserve_viewing(0, env.source_id));
    let revision = env.runtime.viewing_reservation_revision(0).unwrap();
    crate::root::sports_tune::install_test_pending_select(ui, &lane.epoch, revision, connecting)
        .expect("staged selection");
    crate::root::sports_tune::supersede(ui);
    let ordinary = lane
        .epoch
        .begin(iptv_presentation::playback::LiveHistoryTiming::OnFirstReady)
        .expect("waiting ordinary selection");
    registration(ui, selection(game("event-waiting", lane.ch1_id.clone())))(ordinary.id);
    ordinary.id
}

fn pending_id(ui: Owner) -> Option<TuneId> {
    state(ui)
        .expect("sports watch state")
        .pending
        .with_untracked(|slot| slot.as_ref().map(|pending| pending.id))
}

// ---- 1. the "return to the video" hook ------------------------------------

#[test]
fn return_to_the_video_retires_a_waiting_choice_then_enters_full_screen() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            let id = waiting_choice_over_connecting_channel(&lane, &env);
            assert_eq!(pending_id(ui), Some(id));
            assert!(
                lane.epoch.has_deferred_reauthorization(),
                "precondition: the channel is parked behind the waiting choice"
            );
            assert!(untracked(|| crate::root::player::can_return(ui)));
            assert_ne!(
                crate::root::chrome::mode_untracked(ui),
                ViewMode::Fullscreen
            );

            ui.run(|| lane.store.key(iptv_nav::Action::ReturnToPlayer));

            // `leave_pending` retired the waiting choice and the parked
            // channel came back. (Presenting before retiring would leave the
            // same final state: not pinned.)
            assert_eq!(pending_id(ui), None, "the waiting choice is retired");
            assert!(
                !lane.epoch.has_deferred_reauthorization(),
                "the parked session resumed"
            );
            assert_eq!(crate::root::player::playing_untracked(ui), Some(0));
            // The second check passed and the full-screen present ran.
            assert_eq!(
                crate::root::chrome::mode_untracked(ui),
                ViewMode::Fullscreen
            );
            lane.fx.dispose();
        })
    });
}

#[test]
fn return_to_the_video_retires_the_choice_before_the_video_is_shown() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            let id = waiting_choice_over_connecting_channel(&lane, &env);
            assert_eq!(pending_id(ui), Some(id));
            // What the choice looked like each time the window went full
            // screen. The effect reacts to the change itself, so the record
            // is the order of the two steps, not a time.
            let seen = Rc::new(std::cell::RefCell::new(Vec::new()));
            ui.run({
                let seen = Rc::clone(&seen);
                move || {
                    effect(move || {
                        if crate::root::chrome::mode(ui) == ViewMode::Fullscreen {
                            seen.borrow_mut().push(untracked(|| pending_id(ui)));
                        }
                    });
                }
            });
            assert!(
                seen.borrow().is_empty(),
                "precondition: not full screen yet"
            );

            assert!(leave_pending(ui, Next::ReturnToVideo));

            assert_eq!(
                *seen.borrow(),
                vec![None],
                "the video is shown once, after the waiting choice was retired"
            );
            lane.fx.dispose();
        })
    });
}

#[test]
fn return_to_the_video_stops_when_retiring_the_choice_leaves_nothing_to_return_to() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            let id = waiting_choice_over_connecting_channel(&lane, &env);
            assert_eq!(pending_id(ui), Some(id));
            assert!(
                untracked(|| crate::root::player::can_return(ui)),
                "precondition: before the retire there is something to return to"
            );
            // A reaction to the retire ends what the viewer could return to
            // (the window stops the player). It reacts to the change itself,
            // so it runs between the two checks, with no clock.
            ui.run({
                let player_store = lane.fx.player_store;
                move || {
                    effect(move || {
                        let retired = state(ui)
                            .expect("sports watch state")
                            .pending
                            .with(|slot| slot.is_none());
                        if retired {
                            untracked(|| player_store.command(PlayerCommand::SetPlaying(None)));
                        }
                    });
                }
            });

            let ran = leave_pending(ui, Next::ReturnToVideo);

            assert!(!ran, "nothing is left to return to: no video step");
            assert_eq!(pending_id(ui), None, "the choice was still retired");
            assert!(!untracked(|| crate::root::player::can_return(ui)));
            assert_ne!(
                crate::root::chrome::mode_untracked(ui),
                ViewMode::Fullscreen,
                "no full screen over a stopped player"
            );
            assert_eq!(
                crate::root::panels::shown_untracked(ui),
                Shown::Hidden,
                "no panel either"
            );
            lane.fx.dispose();
        })
    });
}

#[test]
fn return_to_the_video_with_nothing_to_return_to_touches_nothing() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            // A waiting choice on an idle player: nothing is playing or
            // interrupted, so the first check fails and `abandon_unstarted`
            // never runs (it is inside the check, not before it).
            let waiting = lane
                .epoch
                .begin(iptv_presentation::playback::LiveHistoryTiming::OnFirstReady)
                .expect("waiting selection");
            registration(ui, selection(game("event-idle", lane.ch1_id.clone())))(waiting.id);
            assert!(!untracked(|| crate::root::player::can_return(ui)));

            ui.run(|| lane.store.key(iptv_nav::Action::ReturnToPlayer));

            assert_eq!(
                pending_id(ui),
                Some(waiting.id),
                "the choice is not retired"
            );
            assert_ne!(
                crate::root::chrome::mode_untracked(ui),
                ViewMode::Fullscreen
            );
            lane.fx.dispose();
        })
    });
}

#[test]
fn return_to_the_video_keeps_a_choice_that_already_started() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            // Channel 1 started by the choice: `Keep` leaves it, then the
            // viewer is taken to the video that is already showing it.
            let started = std::cell::Cell::new(None);
            tune_registered(
                ui,
                1,
                Playback::Live,
                iptv_presentation::playback::LiveHistoryTiming::OnFirstReady,
                |id| started.set(Some(id)),
            );
            let id = started.get().expect("registered tune id");
            registration(ui, selection(game("event-started", lane.ch1_id.clone())))(id);
            assert!(crate::root::live_tune::starting(ui, id));

            ui.run(|| lane.store.key(iptv_nav::Action::ReturnToPlayer));

            assert_eq!(pending_id(ui), Some(id), "a started choice is kept");
            assert_eq!(crate::root::player::playing_untracked(ui), Some(1));
            assert_eq!(
                crate::root::chrome::mode_untracked(ui),
                ViewMode::Fullscreen
            );
            lane.fx.dispose();
        })
    });
}

// ---- 2. turning Sports off ------------------------------------------------

async fn turn_sports(env: &SeededEnv, ui: Owner, on: bool) {
    env.runtime
        .set_setting_and_wait(
            iptv_settings::keys::SPORTS_ENABLED.as_str(),
            iptv_settings::Value::Bool(on),
        )
        .await
        .expect("setting saved");
    crate::root::shared::apply(ui, SharedCommand::BumpSettings);
}

#[test]
fn turning_sports_off_abandons_the_pending_choice_and_closes_the_hub() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            // Sports starts switched off in the fixture; the effect acts on a
            // flip, so switch it on first.
            turn_sports(&env, ui, true).await;
            let id = waiting_choice_over_connecting_channel(&lane, &env);
            ui.run(|| lane.store.show(false));
            assert!(lane.store.is_open());
            assert_eq!(pending_id(ui), Some(id));

            turn_sports(&env, ui, false).await;

            // `abandon` ran (before `close`): the choice is retired. The
            // channel that was still connecting has no `PriorLive`, so
            // unlike `abandon_unstarted` (the return-to-video path) this
            // cancel does not resume it: the main surface is stopped.
            assert_eq!(pending_id(ui), None, "the pending choice is abandoned");
            assert!(!lane.epoch.has_deferred_reauthorization());
            assert_eq!(
                crate::root::player::playing_untracked(ui),
                None,
                "a connecting predecessor without PriorLive is stopped, not resumed"
            );
            assert!(!lane.store.is_open(), "the hub is closed");
            lane.fx.dispose();
        })
    });
}

/// Opens the Live TV guide on a game (a synthetic scheduled fixture, no
/// listed channels), so the window is on the game guide.
fn open_a_game_guide(ui: Owner) {
    let start = now() + 3_600;
    let event = iptv_core::sports::Event {
        key: EventKey("event-guide".into()),
        league: iptv_core::sports::LeagueKey("generated-league".into()),
        participants: Vec::new(),
        interval: iptv_core::sports::Interval::new(start, start + 3_600),
        status: iptv_core::sports::EventStatus::Scheduled,
        scores: None,
    };
    crate::guide::lists::look_for_game(ui, event, None, now());
}

fn on_a_game_guide(ui: Owner) -> bool {
    untracked(|| {
        crate::root::guide::store(ui).is_some_and(|guide| guide.facts().game_guide.is_some())
    })
}

#[test]
fn leaving_for_sports_off_leaves_the_game_guide_before_it_abandons_the_choice() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            let id = waiting_choice_over_connecting_channel(&lane, &env);
            open_a_game_guide(ui);
            assert!(on_a_game_guide(ui), "precondition: the game guide is open");
            assert_eq!(pending_id(ui), Some(id));
            // What the choice looked like each time the window left the game
            // guide. The effect reacts to the change itself, so the record
            // is the order of the two steps, not a time.
            let left_with = Rc::new(std::cell::RefCell::new(Vec::new()));
            ui.run({
                let left_with = Rc::clone(&left_with);
                move || {
                    effect(move || {
                        let guide = crate::root::guide::store(ui).expect("guide store");
                        if guide.facts().game_guide.is_none() {
                            left_with.borrow_mut().push(untracked(|| pending_id(ui)));
                        }
                    });
                }
            });
            assert!(left_with.borrow().is_empty(), "precondition: still on it");

            // The Sports-off effect runs this with the window's own
            // reactions deferred until it ends; called here directly, each
            // step's reaction is seen as it happens.
            assert!(leave_pending(ui, Next::Disabled));

            assert!(!on_a_game_guide(ui), "turning Sports off leaves the guide");
            assert_eq!(pending_id(ui), None, "and abandons the choice");
            assert_eq!(
                *left_with.borrow(),
                vec![Some(id)],
                "the guide was left while the choice was still waiting"
            );
            lane.fx.dispose();
        })
    });
}

#[test]
fn an_unchanged_sports_setting_leaves_the_pending_choice_alone() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            turn_sports(&env, ui, true).await;
            let id = waiting_choice_over_connecting_channel(&lane, &env);

            // The effect reruns on every settings change, but only a flip of
            // the Sports switch abandons.
            turn_sports(&env, ui, true).await;

            assert_eq!(pending_id(ui), Some(id), "no flip, no abandon");
            lane.fx.dispose();
        })
    });
}

// ---- 3. a pre-kickoff pick that tunes the channel -------------------------

#[test]
fn a_pre_kickoff_pick_hands_off_then_tunes_without_going_back_to_the_prior_channel() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            let ch0_key = env
                .runtime
                .schedule()
                .channel_key(0)
                .expect("channel 0 key");
            // Game A, started from the hub on channel 0, is what Back would
            // return to while game B's choice still names channel 0 as prior.
            let hub_game = game("event-a", lane.ch0_id.clone());
            let hub_event = hub_game.event.clone();
            remember(ui, state(ui).expect("sports watch state"), hub_game);
            // Channel 0 plays (Ready) from the hub; game B is started on
            // channel 1 and has not reached Ready, with channel 0 as its
            // `prior_live`.
            lane.fx
                .player_store
                .command(PlayerCommand::SetPlaying(Some(0)));
            lane.fx
                .player_store
                .command(PlayerCommand::SetPlayback(Playback::Live));
            lane.fx.player.main().key.set(Some(ch0_key.clone()));
            lane.fx.player.main().health.update(|h| {
                h.start(true, 1_000);
                h.resolved(1_001);
                h.on_state(iptv_core::playback::PlayerState::Ready, 1_002);
            });
            let started = std::cell::Cell::new(None);
            let register = registration(ui, selection(game("event-b", lane.ch1_id.clone())));
            let mut register = Some(register);
            tune_registered(
                ui,
                1,
                Playback::Live,
                iptv_presentation::playback::LiveHistoryTiming::OnFirstReady,
                |id| {
                    started.set(Some(id));
                    (register.take().expect("registered once"))(id);
                },
            );
            let id = started.get().expect("registered tune id");
            assert_eq!(pending_id(ui), Some(id));
            assert_eq!(
                state(ui).unwrap().pending.with_untracked(|slot| slot
                    .as_ref()
                    .and_then(|pending| pending.prior_live.clone())),
                Some(PriorLive::from_parts(ch0_key, lane.ch0_id.clone())),
                "precondition: the choice captured channel 0"
            );
            assert_eq!(
                returns_to_hub(ui),
                Some(hub_event),
                "precondition: Back would return to game A through the prior channel"
            );
            let session = crate::playback::player::main_session(ui);

            // `watch_now`, before kickoff: the operation it calls (`watch_now`
            // itself is private; the steps commute here because channel 1 is
            // already playing).
            leave_pending(ui, Next::HandOffThenTune(1));

            assert_eq!(pending_id(ui), None, "the choice is retired");
            assert_eq!(
                returns_to_hub(ui),
                None,
                "its prior channel no longer steers Back"
            );
            assert_eq!(crate::root::player::playing_untracked(ui), Some(1));
            assert_eq!(
                crate::playback::player::main_session(ui),
                session,
                "channel 1 keeps its session: no restore of channel 0, no restart"
            );
            lane.fx.dispose();
        })
    });
}

#[test]
fn a_pre_kickoff_pick_with_nothing_pending_still_tunes_the_channel() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            assert_eq!(pending_id(ui), None);

            leave_pending(ui, Next::HandOffThenTune(1));

            assert_eq!(crate::root::player::playing_untracked(ui), Some(1));
            lane.fx.dispose();
        })
    });
}

// ---- 4. how `commit` presents a started choice ----------------------------
//
// `Fullscreen::Direct` (every start but the hub's) enters full screen and hides
// the play bar (the two commute: no test claims an order), with no panel of
// its own; `WithPlayingPanel` (the hub's "watch") presents through
// `panels::present_started`. A replay with a fixture
// start adds the banner after either, unless the viewer is being asked. These
// pass on the base and pin what the viewer sees.

/// Channel 0 plays Ready, so a started choice has a main session to bind.
fn playing_channel_zero(lane: &Lane, env: &SeededEnv) {
    let key = env
        .runtime
        .schedule()
        .channel_key(0)
        .expect("channel 0 key");
    lane.fx
        .player_store
        .command(PlayerCommand::SetPlaying(Some(0)));
    lane.fx
        .player_store
        .command(PlayerCommand::SetPlayback(Playback::Live));
    lane.fx.player.main().key.set(Some(key));
    lane.fx.player.main().health.update(|h| {
        h.start(true, 1_000);
        h.resolved(1_001);
        h.on_state(iptv_core::playback::PlayerState::Ready, 1_002);
    });
}

fn commit_choice(
    lane: &Lane,
    fullscreen: Option<Fullscreen>,
    replay: bool,
    ask: bool,
    fixture_replay: Option<FixtureReplay>,
) {
    let ui = lane.fx.owner;
    let mut game = game("event-direct", lane.ch0_id.clone());
    game.fixture_replay = fixture_replay;
    let id = lane
        .epoch
        .begin(LiveHistoryTiming::OnFirstReady)
        .expect("a tune id")
        .id;
    commit(
        ui,
        state(ui).expect("sports watch state"),
        id,
        Selection {
            game,
            ask,
            overlap: false,
            fullscreen,
            replay,
        },
    );
}

/// The window starts in the guide with the play bar up, as a viewer who picks
/// a game from a list over the video has it.
fn guide_with_the_play_bar_up(ui: Owner) {
    crate::root::play_bar::remote(ui);
    assert!(
        crate::root::play_bar::shown(ui),
        "precondition: the play bar is up"
    );
    assert_ne!(
        crate::root::chrome::mode_untracked(ui),
        ViewMode::Fullscreen,
        "precondition: not full screen"
    );
}

#[test]
fn a_direct_choice_enters_full_screen_and_hides_the_play_bar_without_a_panel() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            playing_channel_zero(&lane, &env);
            guide_with_the_play_bar_up(ui);

            commit_choice(&lane, Some(Fullscreen::Direct), false, false, None);

            assert_eq!(
                crate::root::chrome::mode_untracked(ui),
                ViewMode::Fullscreen
            );
            assert!(
                !crate::root::play_bar::shown(ui),
                "the play bar is hidden once full screen is entered"
            );
            assert_eq!(
                crate::root::panels::shown_untracked(ui),
                Shown::Hidden,
                "Direct shows no panel of its own"
            );
            lane.fx.dispose();
        })
    });
}

#[test]
fn a_choice_without_full_screen_leaves_the_view_and_the_play_bar_alone() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            playing_channel_zero(&lane, &env);
            guide_with_the_play_bar_up(ui);

            commit_choice(
                &lane,
                None,
                true,
                false,
                Some(FixtureReplay::ProgrammeStart),
            );

            assert_ne!(
                crate::root::chrome::mode_untracked(ui),
                ViewMode::Fullscreen
            );
            assert!(crate::root::play_bar::shown(ui));
            assert_eq!(
                crate::root::panels::shown_untracked(ui),
                Shown::Hidden,
                "no full screen, no banner, even for a replay with a fixture start"
            );
            lane.fx.dispose();
        })
    });
}

#[test]
fn a_direct_replay_with_a_fixture_start_shows_the_banner_after_full_screen() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            playing_channel_zero(&lane, &env);
            guide_with_the_play_bar_up(ui);

            // Each step as the window sees it, in the order it happens: the
            // effects react to the change itself, so this is no clock.
            let steps = Rc::new(std::cell::RefCell::new(Vec::new()));
            ui.run({
                let steps = Rc::clone(&steps);
                move || {
                    let seen = Rc::clone(&steps);
                    effect(move || {
                        if crate::root::chrome::mode(ui) == ViewMode::Fullscreen {
                            seen.borrow_mut().push("full screen");
                        }
                    });
                    effect(move || {
                        if crate::root::panels::shown(ui) == Shown::Banner {
                            steps.borrow_mut().push("banner");
                        }
                    });
                }
            });
            assert!(steps.borrow().is_empty(), "precondition: nothing shown yet");

            commit_choice(
                &lane,
                Some(Fullscreen::Direct),
                true,
                false,
                Some(FixtureReplay::ProgrammeStart),
            );

            assert_eq!(
                *steps.borrow(),
                vec!["full screen", "banner"],
                "the replay's banner follows the full-screen entry"
            );
            assert_eq!(
                crate::root::chrome::mode_untracked(ui),
                ViewMode::Fullscreen
            );
            assert!(!crate::root::play_bar::shown(ui));
            assert_eq!(crate::root::panels::shown_untracked(ui), Shown::Banner,);
            lane.fx.dispose();
        })
    });
}

#[test]
fn a_direct_replay_that_asks_the_viewer_shows_no_banner() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            playing_channel_zero(&lane, &env);
            guide_with_the_play_bar_up(ui);

            commit_choice(
                &lane,
                Some(Fullscreen::Direct),
                true,
                true,
                Some(FixtureReplay::ProgrammeStart),
            );

            assert_eq!(
                crate::root::chrome::mode_untracked(ui),
                ViewMode::Fullscreen
            );
            assert_eq!(
                crate::root::panels::shown_untracked(ui),
                Shown::Hidden,
                "the question owns the screen: no banner"
            );
            lane.fx.dispose();
        })
    });
}

#[test]
fn a_hub_choice_without_a_replay_still_presents_through_the_playing_panel() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            playing_channel_zero(&lane, &env);
            guide_with_the_play_bar_up(ui);

            commit_choice(
                &lane,
                Some(Fullscreen::WithPlayingPanel),
                false,
                false,
                None,
            );

            assert_eq!(
                crate::root::chrome::mode_untracked(ui),
                ViewMode::Fullscreen
            );
            assert_eq!(
                crate::root::panels::shown_untracked(ui),
                Shown::Banner,
                "no replay banner is involved: the banner is the playing panel's"
            );
            lane.fx.dispose();
        })
    });
}

#[test]
fn a_hub_choice_presents_through_the_playing_panel_then_adds_the_replay_banner() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let lane = lane(&env);
            let ui = lane.fx.owner;
            playing_channel_zero(&lane, &env);
            // A replay shows the info panel first, so the banner step is
            // observable: the playing panel must come before it.
            lane.fx
                .player_store
                .command(PlayerCommand::SetPlayback(Playback::CatchUp {
                    start: 0,
                    offset: 0,
                    window: None,
                }));
            guide_with_the_play_bar_up(ui);

            commit_choice(
                &lane,
                Some(Fullscreen::WithPlayingPanel),
                true,
                false,
                Some(FixtureReplay::ProgrammeStart),
            );

            assert_eq!(
                crate::root::chrome::mode_untracked(ui),
                ViewMode::Fullscreen
            );
            assert_eq!(
                crate::root::panels::shown_untracked(ui),
                Shown::Banner,
                "the playing panel, then the replay banner"
            );
            lane.fx.dispose();
        })
    });
}
