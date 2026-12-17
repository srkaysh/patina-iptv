//! Baseline pins for `playback/pip.rs`.

use iptv_core::capabilities::{Host, Platform};
use iptv_core::playback::PlayerState;
use iptv_player_mpv::PipAction;
use iptv_presentation::channel_list::ListMode;
use iptv_presentation::panels::Shown;
use iptv_presentation::pip_window::Exit;

use super::on_demand::{wait_for_stream, wait_native_published};
use super::{FixtureStores, record_effect, run_headless_async, with_fixture};
use crate::playback::{multiview, pip};
use crate::root::{self, chrome::ChromeCommand, player::PlayerCommand};
use crate::{Playback, ViewMode};

fn prime_playing_fullscreen(fx: &FixtureStores, channel: usize) {
    let ui = fx.owner;
    root::chrome::apply(
        ui,
        ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
    );
    root::player::command(ui, PlayerCommand::SetPlayback(Playback::Live));
    root::player::command(ui, PlayerCommand::SetPlaying(Some(channel)));
}

#[test]
fn pip_enter_orders_report_then_closes_overlays_and_multiview() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        ui.run(move || pip::bind(ui));
        assert!(pip::supported(ui));
        assert!(pip::can_enter(ui));

        // Mount overlays + multiview before entering PiP.
        root::panels::show_playing(ui);
        root::play_bar::pointer_moved(ui);
        root::channels_list::open(ui, ListMode::Overlay);
        multiview::open(ui);
        multiview::list_closed(ui);
        // Re-open panels + play_bar + channels_list after multiview::open closed them.
        root::panels::show_playing(ui);
        root::play_bar::pointer_moved(ui);
        root::channels_list::open(ui, ListMode::Overlay);

        let trace = record_effect(ui, move || {
            (
                pip::fills_app(ui),
                pip::in_window(ui),
                pip::ui_shown(ui),
                root::panels::shown(ui) != Shown::Hidden,
                root::play_bar::shown(ui),
                root::channels_list::is_open(ui),
                multiview::session(ui),
            )
        });
        trace.borrow_mut().clear();

        // Expected order in pip::enter -> request -> report(true) -> on_state -> entered:
        // 1. pip::request bumps enter count (fills_app still false)
        // 2. batch(apply_report + set_supported): fills_app=true, in_window=true, ui_shown=false
        // 3. play_bar::hide (play_bar -> false)
        // 4. channels_list::close (channels_list -> false)
        // 5. multiview::exit (multiview -> false)
        pip::enter(ui);

        let samples = trace.borrow();
        let deduped: Vec<_> = {
            let mut v = Vec::new();
            for s in samples.iter().copied() {
                if v.last() != Some(&s) {
                    v.push(s);
                }
            }
            v
        };
        assert_eq!(
            deduped,
            vec![
                (false, false, true, false, true, true, true),
                (true, true, false, false, true, true, true),
                (true, true, false, false, false, true, true),
                (true, true, false, false, false, false, true),
                (true, true, false, false, false, false, false),
            ]
        );
        assert!(pip::in_window(ui));
        assert!(!pip::ui_shown(ui));
        assert!(!pip::beside_app(ui));
        fx.dispose();
    });
}

#[test]
fn pip_exit_back_to_app_and_close_order_report_before_mode_or_stop() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        ui.run(move || pip::bind(ui));

        // exit() returns false when not in compact window.
        assert!(!pip::exit(ui, Exit::BackToApp));

        // Enter desktop PiP, switch mode to Guide so PipBackToApp visibly flips mode.
        pip::enter(ui);
        root::chrome::apply(
            ui,
            ChromeCommand::ApplyMode(crate::kit::mode::Action::ReturnToBrowse),
        );
        assert_eq!(root::chrome::mode(ui), ViewMode::Guide);

        let trace = record_effect(ui, move || (pip::in_window(ui), root::chrome::mode(ui)));
        trace.borrow_mut().clear();

        // Expected order in pip::exit(BackToApp):
        // 1. report(false) -> in_window becomes false while mode is still Guide
        // 2. ApplyMode(PipBackToApp) -> mode becomes Fullscreen
        assert!(pip::exit(ui, Exit::BackToApp));
        assert_eq!(
            *trace.borrow(),
            vec![(false, ViewMode::Guide), (false, ViewMode::Fullscreen)]
        );

        // Now test Exit::Close: report(false) happens BEFORE stop_playback clears playing.
        pip::enter(ui);
        let close_trace = record_effect(ui, move || {
            (pip::in_window(ui), root::player::playing(ui).is_some())
        });
        close_trace.borrow_mut().clear();

        assert!(pip::exit(ui, Exit::Close));
        let samples = close_trace.borrow();
        assert_eq!(samples[0], (false, true));
        assert_eq!(*samples.last().unwrap(), (false, false));

        fx.dispose();
    });
}

#[test]
fn pip_bind_auto_closes_only_on_edge_when_playback_stops_or_multiview_opens() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        ui.run(move || pip::bind(ui));

        pip::enter(ui);
        assert!(pip::in_window(ui));

        // Stopping playback triggers bind()'s effect to close desktop PiP.
        root::player::command(ui, PlayerCommand::SetPlaying(None));
        assert!(!pip::in_window(ui));

        // Re-entering with playback, then opening multiview also triggers auto-close.
        root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
        pip::enter(ui);
        assert!(pip::in_window(ui));
        multiview::open(ui);
        assert!(!pip::in_window(ui));

        fx.dispose();
    });
}

#[test]
fn pip_queries_and_prop_track_mode_playing_and_settings() {
    with_fixture(|fx| {
        let ui = fx.owner;
        ui.run(move || pip::bind(ui));

        // Surface != 0 always returns None.
        assert!(pip::prop(ui, 1).is_none());

        // Tracked reads in pip::playing, pip::can_enter, pip::prop(0).
        let trace = record_effect(ui, move || {
            (
                pip::playing(ui),
                pip::can_enter(ui),
                pip::prop(ui, 0).map(|p| (p.auto, p.enter, p.window)),
            )
        });
        assert_eq!(trace.borrow().len(), 1);
        assert!(!trace.borrow()[0].0);
        assert!(!trace.borrow()[0].1);

        // Entering Fullscreen + playing triggers reactive update.
        prime_playing_fullscreen(&fx, 0);
        assert!(trace.borrow().last().unwrap().0);
        assert!(trace.borrow().last().unwrap().1);
        assert!(
            pip::prop(ui, 0).unwrap().channels,
            "a live channel keeps the window's channel buttons"
        );
        let before_settings = trace.borrow().len();

        // Bumping settings_version re-runs pip::prop(0).
        root::shared::apply(ui, crate::stores::shared::SharedCommand::BumpSettings);
        assert_eq!(trace.borrow().len(), before_settings + 1);

        // offers_on_leave respects host.automatic_pip() && PIP_SUPPORTED.
        let android = Host::of(Platform::Android);
        let linux = Host::of(Platform::Linux);
        pip::set_supported(false);
        assert!(!pip::offers_on_leave(android));
        assert!(!pip::offers_on_leave(linux));
        pip::set_supported(true);
        assert_eq!(pip::offers_on_leave(android), android.automatic_pip());
        assert!(!pip::offers_on_leave(linux));

        fx.dispose();
    });
}

#[test]
fn pip_on_action_toggles_pause_and_ignores_disposed_window() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        assert!(!root::player::paused(ui));

        pip::on_action(ui, PipAction::Pause);
        assert!(root::player::paused(ui));

        pip::on_action(ui, PipAction::Play);
        assert!(!root::player::paused(ui));

        // on_state with no change is a no-op; disposed window doesn't panic.
        pip::on_state(ui, true, false, false);
        fx.dispose();
        pip::on_state(ui, true, false, true);
        assert!(!pip::exit(ui, Exit::BackToApp));
    });
}

/// Full screen with a movie or a recording playing: no channel plays
/// (`root::player::playing` is `None`), the on-demand signals say what does.
fn prime_on_demand_fullscreen(fx: &FixtureStores, recording: bool) {
    let ui = fx.owner;
    root::chrome::apply(
        ui,
        ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
    );
    if recording {
        fx.player
            .recorded
            .set(Some(super::on_demand::sample_job("Generated Recording")));
    } else {
        fx.player
            .vod
            .set(Some(super::on_demand::sample_vod("Generated Movie")));
    }
    assert!(root::player::playing(ui).is_none(), "no channel plays");
}

fn picture_in_picture_opens_over_on_demand(recording: bool) {
    with_fixture(move |fx| {
        let ui = fx.owner;
        prime_on_demand_fullscreen(&fx, recording);
        ui.run(move || pip::bind(ui));

        assert!(pip::playing(ui), "something plays full screen");
        assert!(pip::can_enter(ui), "the button is offered");
        let auto = pip::prop(ui, 0).expect("surface 0's prop").auto;
        assert!(auto, "leaving the app opens the window now");
        assert!(
            !pip::prop(ui, 0).unwrap().channels,
            "on demand has no channel buttons"
        );

        pip::enter(ui);
        assert!(pip::in_window(ui), "the window opens");
        assert!(pip::fills_app(ui));
        assert!(
            pip::in_window(ui),
            "bind's effect leaves it open while the item plays"
        );
        fx.dispose();
    });
}

#[test]
fn picture_in_picture_opens_while_a_movie_plays() {
    picture_in_picture_opens_over_on_demand(false);
}

#[test]
fn picture_in_picture_opens_while_a_recording_plays() {
    picture_in_picture_opens_over_on_demand(true);
}

/// The window closes on the edge of nothing playing any more, never while
/// one item is replaced by another (the next episode).
#[test]
fn the_window_closes_when_the_on_demand_item_stops_and_not_when_the_next_replaces_it() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_on_demand_fullscreen(&fx, false);
        ui.run(move || pip::bind(ui));
        pip::enter(ui);
        assert!(pip::in_window(ui));

        fx.player
            .vod
            .set(Some(super::on_demand::sample_vod("Generated Next Episode")));
        assert!(pip::in_window(ui), "the next item keeps the window");

        fx.player.vod.set(None);
        assert!(!pip::in_window(ui), "nothing plays: back in the app");
        fx.dispose();
    });
}

/// Without a channel or an item the button says what is missing, as before.
#[test]
fn picture_in_picture_is_not_offered_with_nothing_playing() {
    with_fixture(|fx| {
        let ui = fx.owner;
        root::chrome::apply(
            ui,
            ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
        );
        ui.run(move || pip::bind(ui));
        assert!(!pip::playing(ui));
        assert!(!pip::can_enter(ui));
        fx.dispose();
    });
}

/// The system's window (Android's, the iPad's): the host reports it open.
pub(crate) fn enter_system_window(ui: nsh_core::prelude::Owner) {
    ui.run(move || pip::bind_for(ui, false));
    pip::on_state(ui, true, false, true);
    assert!(
        pip::fills_app(ui) && !pip::in_window(ui),
        "the system's window"
    );
}

/// What the window's play/pause button sends (`PipHost.actions`): Play when
/// the `paused` prop says paused.
fn window_button(ui: nsh_core::prelude::Owner) -> PipAction {
    if root::player::surface_paused(ui, 0) {
        PipAction::Play
    } else {
        PipAction::Pause
    }
}

fn a_finished_item_shows_play_and_one_press_replays_it(recording: bool) {
    run_headless_async(move |rt| {
        Box::pin(async move {
            let fx = FixtureStores::new(rt);
            let ui = fx.owner;
            let main = fx.player.main();
            // Through the player, so the source is published: its events
            // and a replay count.
            let (job, source) = super::on_demand::sample_job("Generated Recording");
            crate::playback::player::play_recording(ui, job, source, 0);
            wait_native_published(ui, main).await;
            if !recording {
                fx.player.recorded.set(None);
                fx.player
                    .vod
                    .set(Some(super::on_demand::sample_vod("Generated Movie")));
            }
            root::chrome::apply(
                ui,
                ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
            );
            enter_system_window(ui);
            assert_eq!(window_button(ui), PipAction::Pause, "it plays");

            crate::playback::player::on_state(ui, 0, PlayerState::Ended);
            assert!(main.finished.get_untracked());
            assert_eq!(window_button(ui), PipAction::Play, "a finished item");

            pip::on_action(ui, window_button(ui));
            // A recording's source is resolved again first.
            wait_for_stream(ui, move || !main.finished.get()).await;
            assert_eq!(window_button(ui), PipAction::Pause);
            fx.dispose();
        })
    });
}

#[test]
fn a_finished_movie_in_the_system_window_shows_play_and_one_press_replays_it() {
    a_finished_item_shows_play_and_one_press_replays_it(false);
}

#[test]
fn a_finished_recording_in_the_system_window_shows_play_and_one_press_replays_it() {
    a_finished_item_shows_play_and_one_press_replays_it(true);
}

/// Outside the system's window the prop says only what the viewer chose.
#[test]
fn a_finished_item_full_screen_is_not_reported_paused() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_on_demand_fullscreen(&fx, false);
        ui.run(move || pip::bind_for(ui, false));
        crate::playback::player::on_state(ui, 0, PlayerState::Ended);
        assert!(!root::player::surface_paused(ui, 0));
        fx.dispose();
    });
}
