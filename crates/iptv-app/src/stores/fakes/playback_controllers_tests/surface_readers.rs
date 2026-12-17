//! Pins for the readers that ask the player store's `SurfacePlay` (step C1):
//! each fails when its reader goes back to a different spelling of the rule.
//!
//! Test-stability categories (`docs/test-stability.md`): no real time (the
//! fixture has no clock and no timer is armed or waited for), no sleeps, no
//! ports or files, no UI wait: every test calls the reader and reads the
//! state it wrote on return; the fixture owner is private to each test, so
//! nothing is shared between tests.

use std::cell::RefCell;
use std::rc::Rc;

use super::seeded::{SeedOptions, run_seeded_async};
use super::{FixtureStores, with_fixture};
use crate::Playback;
use crate::kit::tune_ticket::TuneIntent;
use crate::playback::{multiview, player};
use crate::root::player::{PlayerCommand, PlayerListener};
use crate::root::{self, chrome::ChromeCommand};
use iptv_nav::Action;

const CATCH_UP: Playback = Playback::CatchUp {
    start: 600,
    offset: 0,
    window: None,
};

fn fullscreen_playing(fx: &FixtureStores, channel: usize, playback: Playback) {
    let ui = fx.owner;
    root::chrome::apply(
        ui,
        ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
    );
    root::player::command(ui, PlayerCommand::SetPlayback(playback));
    root::player::command(ui, PlayerCommand::SetPlaying(Some(channel)));
}

/// The failure card shows for whatever plays on surface 0, whichever it is:
/// a channel, a movie or a recording; and for nothing it does not.
#[test]
fn the_failure_card_shows_for_a_channel_a_movie_and_a_recording_and_not_for_nothing() {
    with_fixture(|fx| {
        let ui = fx.owner;
        let main = fx.player.main();
        main.health.update(|h| {
            h.start(true, 1_000);
        });
        for _ in 0..8 {
            player::on_error(ui, 0, "http", Some(503));
        }
        assert!(player::surface_failed(ui, 0), "the stream has failed");
        assert!(!player::failed(ui), "nothing plays: no card");

        root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
        assert!(player::failed(ui), "a channel plays");
        root::player::command(ui, PlayerCommand::SetPlaying(None));
        assert!(!player::failed(ui));

        fx.player
            .vod
            .set(Some(super::on_demand::sample_vod("Generated movie")));
        assert!(player::failed(ui), "a movie plays");
        fx.player.vod.set(None);
        assert!(!player::failed(ui));

        fx.player
            .recorded
            .set(Some(super::on_demand::sample_job("Generated recording")));
        assert!(player::failed(ui), "a recording plays");
        fx.player.recorded.set(None);
        assert!(!player::failed(ui));
        fx.dispose();
    });
}

/// Opening multiview on a catch-up channel asks to retune it live first
/// (the grid's tiles are live, so a session never starts on an archive); on
/// a live channel it asks for nothing. The request is what the player's own
/// entry hands the tune, recorded here because no tune owner is built.
#[test]
fn opening_multiview_retunes_a_catch_up_channel_live_and_leaves_a_live_one() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let seen: Rc<RefCell<Vec<String>>> = Rc::default();
            let sink = Rc::clone(&seen);
            let fx = FixtureStores::with_listener(Rc::clone(&env.runtime), move |wired| {
                PlayerListener {
                    start: Rc::new(move |intent| {
                        if let TuneIntent::Channel {
                            channel, playback, ..
                        } = intent
                        {
                            sink.borrow_mut().push(format!(
                                "tune {channel} {}",
                                if playback == Playback::Live {
                                    "live"
                                } else {
                                    "catch-up"
                                }
                            ));
                        }
                    }),
                    ..wired
                }
            });
            let ui = fx.owner;
            fullscreen_playing(&fx, 0, Playback::Live);
            multiview::open(ui);
            assert!(multiview::is_open(ui));
            assert_eq!(*seen.borrow(), Vec::<String>::new(), "live: no retune");
            multiview::exit(ui);

            fullscreen_playing(&fx, 0, CATCH_UP);
            multiview::open(ui);
            assert_eq!(*seen.borrow(), ["tune 0 live"], "catch-up: retuned live");
        })
    });
}

/// A detour (a tile taken full screen) ends when surface 0 stops playing
/// live: the catch-up the viewer started there is not the tile.
#[test]
fn a_multiview_detour_ends_when_the_channel_goes_to_catch_up() {
    with_fixture(|fx| {
        let ui = fx.owner;
        fullscreen_playing(&fx, 0, Playback::Live);
        ui.run(move || multiview::bind(ui));
        multiview::open(ui);
        assert!(multiview::picked(ui, 1));
        multiview::key(ui, Action::MoveLeft);
        multiview::key(ui, Action::Select);
        let full_screen = root::multiview::state_untracked(ui)
            .and_then(|m| match m.dialog() {
                Some(iptv_presentation::multiview::Dialog::Options { items, .. }) => items
                    .iter()
                    .position(|item| *item == iptv_presentation::multiview::TileAction::FullScreen),
                _ => None,
            })
            .expect("FullScreen item in tile menu");
        multiview::choose(ui, full_screen);
        assert!(multiview::detour(ui), "the detour started");
        assert!(multiview::session(ui), "and it holds the session");
        // No tune owner is built here, so surface 0 does not follow the tile
        // the detour took full screen by itself: play it, as the tune would.
        let watched = root::multiview::state_untracked(ui)
            .and_then(|m| m.detour().and_then(|d| m.tiles().get(d)).map(|t| t.channel))
            .expect("the detour watches a tile");
        ui.run(move || root::player::command(ui, PlayerCommand::SetPlaying(Some(watched))));
        assert!(
            multiview::session(ui),
            "live on the watched tile keeps the detour"
        );

        ui.run(move || root::player::command(ui, PlayerCommand::SetPlayback(CATCH_UP)));

        assert!(!multiview::session(ui), "catch-up on the detour ends it");
        fx.dispose();
    });
}
