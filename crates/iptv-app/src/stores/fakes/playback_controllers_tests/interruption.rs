//! Baseline pins for `playback/interruption.rs`.

use iptv_core::playback::PlaySource;
use iptv_player_mpv::AudioChange;

use super::{record_effect, with_fixture};
use crate::Playback;
use crate::playback::{interruption, multiview};
use crate::root::{self, chrome::ChromeCommand, player::PlayerCommand};

#[test]
fn interruption_on_change_pauses_and_resumes_unless_viewer_acted() {
    with_fixture(|fx| {
        let ui = fx.owner;
        let main = fx.player.main();
        main.token.set(5);
        main.source
            .set(Some(PlaySource::new("http://127.0.0.1:8089/live.m3u8")));
        root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
        root::player::command(ui, PlayerCommand::SetPaused(false));

        let trace = record_effect(ui, move || root::player::paused(ui));
        trace.borrow_mut().clear();

        // Non-zero surface reports are ignored.
        interruption::on_change(ui, 1, AudioChange::FocusLossTransient);
        assert!(trace.borrow().is_empty());
        assert!(!root::player::paused(ui));

        // Surface 0 FocusLossTransient pauses playback, FocusGain resumes it.
        interruption::on_change(ui, 0, AudioChange::FocusLossTransient);
        assert_eq!(*trace.borrow(), vec![true]);

        interruption::on_change(ui, 0, AudioChange::FocusGain);
        assert_eq!(*trace.borrow(), vec![true, false]);

        // If viewer_acted() is called while paused by interruption, FocusGain does NOT resume.
        interruption::on_change(ui, 0, AudioChange::FocusLossTransient);
        assert_eq!(*trace.borrow(), vec![true, false, true]);
        interruption::viewer_acted(ui);
        interruption::on_change(ui, 0, AudioChange::FocusGain);
        assert_eq!(*trace.borrow(), vec![true, false, true]);
        assert!(root::player::paused(ui));

        fx.dispose();
    });
}

#[test]
fn interruption_targets_multiview_heard_tile_and_bind_observes_changes() {
    with_fixture(|fx| {
        let ui = fx.owner;
        root::chrome::apply(
            ui,
            ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
        );
        root::player::command(ui, PlayerCommand::SetPlayback(Playback::Live));
        root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
        ui.run(move || interruption::bind(ui));

        // Open multiview with 2 tiles; move audio to tile 1 (surface 1).
        multiview::open(ui);
        assert!(multiview::picked(ui, 1));
        multiview::listen(ui, 1);
        fx.player
            .stream(1)
            .source
            .set(Some(PlaySource::new("http://127.0.0.1:8089/live1.m3u8")));
        fx.player.stream(1).token.set(12);

        // FocusLossTransient pauses tile 1 (heard tile), leaving surface 0's player.paused untouched.
        assert!(!multiview::paused(ui, 1));
        interruption::on_change(ui, 0, AudioChange::FocusLossTransient);
        assert!(multiview::paused(ui, 1));
        assert!(!root::player::paused(ui));

        // FocusGain resumes tile 1.
        interruption::on_change(ui, 0, AudioChange::FocusGain);
        assert!(!multiview::paused(ui, 1));

        // Changing stream token away and back while paused triggers bind()'s
        // ObservedInterruption so FocusGain does not resume even though token==12 again.
        interruption::on_change(ui, 0, AudioChange::FocusLossTransient);
        assert!(multiview::paused(ui, 1));
        fx.player.stream(1).token.set(13);
        fx.player.stream(1).token.set(12);
        interruption::on_change(ui, 0, AudioChange::FocusGain);
        assert!(multiview::paused(ui, 1));

        fx.dispose();
    });
}

/// #1199: every tile with its sound on is paused and resumed by a call, and
/// a tile the viewer paused is not started again by the call's end.
#[test]
fn interruption_pauses_every_sounding_tile_and_resumes_only_those_it_paused() {
    with_fixture(|fx| {
        let ui = fx.owner;
        root::chrome::apply(
            ui,
            ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
        );
        root::player::command(ui, PlayerCommand::SetPlayback(Playback::Live));
        root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
        ui.run(move || interruption::bind(ui));
        multiview::open(ui);
        assert!(multiview::picked(ui, 1));
        for s in 0..2 {
            fx.player
                .stream(s)
                .source
                .set(Some(PlaySource::new("http://127.0.0.1:8089/live.m3u8")));
            fx.player.stream(s).token.set(20 + s as u64);
        }
        // Both tiles have their sound on (the first one does from the start).
        multiview::toggle_sound(ui, 1);
        assert!(!multiview::paused(ui, 0) && !multiview::paused(ui, 1));

        interruption::on_change(ui, 0, AudioChange::FocusLossTransient);
        assert!(
            multiview::paused(ui, 0) && multiview::paused(ui, 1),
            "both paused"
        );
        interruption::on_change(ui, 0, AudioChange::FocusGain);
        assert!(
            !multiview::paused(ui, 0) && !multiview::paused(ui, 1),
            "both resumed"
        );

        // Tile 0 paused on its own (not by the call): the call's end leaves it.
        root::multiview::command(
            ui,
            root::multiview::MultiviewCommand::SetTilePaused {
                index: 0,
                paused: true,
            },
        );
        interruption::on_change(ui, 0, AudioChange::FocusLossTransient);
        assert!(multiview::paused(ui, 1));
        interruption::on_change(ui, 0, AudioChange::FocusGain);
        assert!(!multiview::paused(ui, 1), "the call's pause ends");
        assert!(multiview::paused(ui, 0), "the viewer's own pause stays");

        // Every sound off: the call still pauses and resumes the tile on
        // surface 0 by its own pause.
        root::multiview::command(
            ui,
            root::multiview::MultiviewCommand::SetTilePaused {
                index: 0,
                paused: false,
            },
        );
        multiview::toggle_sound(ui, 0);
        multiview::toggle_sound(ui, 1);
        interruption::on_change(ui, 0, AudioChange::FocusLossTransient);
        assert!(
            multiview::paused(ui, 0),
            "the silent tile is paused as a tile"
        );
        interruption::on_change(ui, 0, AudioChange::FocusGain);
        assert!(!multiview::paused(ui, 0));

        fx.dispose();
    });
}

/// Two tiles with their sound on, each playing its own stream, bound to the
/// interruption policy.
fn two_sounding_tiles(fx: &super::FixtureStores) {
    let ui = fx.owner;
    root::chrome::apply(
        ui,
        ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
    );
    root::player::command(ui, PlayerCommand::SetPlayback(Playback::Live));
    root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
    ui.run(move || interruption::bind(ui));
    multiview::open(ui);
    assert!(multiview::picked(ui, 1));
    for s in 0..2 {
        fx.player
            .stream(s)
            .source
            .set(Some(PlaySource::new("http://127.0.0.1:8089/live.m3u8")));
        fx.player.stream(s).token.set(20 + s as u64);
    }
    multiview::toggle_sound(ui, 1);
}

/// #1199: a stream change on any heard tile (not only the first) hands
/// playback back to the viewer, so the call's end does not restart it.
#[test]
fn a_reconnected_second_tile_is_not_resumed_by_the_calls_end() {
    with_fixture(|fx| {
        let ui = fx.owner;
        two_sounding_tiles(&fx);
        interruption::on_change(ui, 0, AudioChange::FocusLossTransient);
        assert!(multiview::paused(ui, 0) && multiview::paused(ui, 1));
        // The second tile reconnects (a new stream) during the call.
        fx.player.stream(1).token.set(99);
        interruption::on_change(ui, 0, AudioChange::FocusGain);
        assert!(
            multiview::paused(ui, 1),
            "a stream the viewer did not resume stays paused"
        );
        assert!(!multiview::paused(ui, 0), "the unchanged stream resumes");

        fx.dispose();
    });
}

/// #1199: turning a tile's sound off during a call is not an action on
/// playback: the call's end still resumes what the call paused.
#[test]
fn turning_a_tiles_sound_off_during_a_call_does_not_cancel_the_resume() {
    with_fixture(|fx| {
        let ui = fx.owner;
        two_sounding_tiles(&fx);
        interruption::on_change(ui, 0, AudioChange::FocusLossTransient);
        assert!(multiview::paused(ui, 0) && multiview::paused(ui, 1));
        multiview::toggle_sound(ui, 1);
        interruption::on_change(ui, 0, AudioChange::FocusGain);
        assert!(
            !multiview::paused(ui, 0),
            "the tile still heard resumes with the call's end"
        );

        fx.dispose();
    });
}

/// #1199: turning off the first heard tile during a call skips only that
/// tile: the other one is still resumed by the call's end.
#[test]
fn turning_the_first_tile_off_during_a_call_still_resumes_the_other() {
    with_fixture(|fx| {
        let ui = fx.owner;
        two_sounding_tiles(&fx);
        interruption::on_change(ui, 0, AudioChange::FocusLossTransient);
        assert!(multiview::paused(ui, 0) && multiview::paused(ui, 1));
        multiview::toggle_sound(ui, 0);
        interruption::on_change(ui, 0, AudioChange::FocusGain);
        assert!(
            !multiview::paused(ui, 1),
            "the tile still heard resumes with the call's end"
        );

        fx.dispose();
    });
}

/// #1199: the first tile reconnecting during a call is skipped alone: the
/// other tile, whose stream did not change, is resumed.
#[test]
fn a_reconnected_first_tile_does_not_block_the_others_resume() {
    with_fixture(|fx| {
        let ui = fx.owner;
        two_sounding_tiles(&fx);
        interruption::on_change(ui, 0, AudioChange::FocusLossTransient);
        assert!(multiview::paused(ui, 0) && multiview::paused(ui, 1));
        fx.player.stream(0).token.set(99);
        interruption::on_change(ui, 0, AudioChange::FocusGain);
        assert!(!multiview::paused(ui, 1), "the unchanged stream resumes");
        assert!(
            multiview::paused(ui, 0),
            "the reconnected stream is not restarted by the call"
        );

        fx.dispose();
    });
}
