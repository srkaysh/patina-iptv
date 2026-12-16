//! Stop while a Sports game is still preparing, from full screen. A game
//! plays over the player; the viewer picks a second game from the play
//! bar's Live games strip; its preparation is held; the viewer presses
//! Stop. Nothing may open after Stop, whenever the held preparation
//! returns.
//! Channels and games are generated.

use std::{sync::atomic::Ordering, time::Duration};

use serde_json::json;

use super::*;
use crate::{AppHeadlessExt, cov_data_player::send, recorded::Recorded};

/// Every source the main player receives, in order, with its native token.
fn record_main_sources(app: &mut Headless) -> Recorded<Vec<(String, Option<u64>)>> {
    let player = crate::vod_library::player(app);
    let sources = Recorded::<Vec<(String, Option<u64>)>>::default();
    let observed = sources.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let nsh_core::MountItem::ComponentProps { id, props } = item
                && *id == player
            {
                for (name, value) in props {
                    if name.as_ref() == "source"
                        && let Some(value) = value
                    {
                        let source = crate::support::upstream_source(value);
                        if let Some(url) = source["url"].as_str() {
                            let token = source["token"].as_u64();
                            observed.record(|all| all.push((url.to_owned(), token)));
                        }
                    }
                }
            }
        }
    });
    sources
}

#[test]
fn stop_while_a_strip_game_is_preparing_opens_nothing_afterwards() {
    let Some(home) = sports_home!() else { return };
    strip_game_preparing(home, true);
}

/// Control: without Stop, the same preparation opens the game, so the
/// check above would have seen it.
#[test]
fn a_strip_game_still_opens_when_nothing_stops_it() {
    let Some(home) = sports_home!() else { return };
    strip_game_preparing(home, false);
}

fn strip_game_preparing(home: crate::isolated::Home, stop: bool) {
    let server = streams();
    let (b, c) = (server.url("/b.m3u8"), server.url("/c.m3u8"));
    let mut fixture = launch(&server, home, true, &[]);
    let app: &mut Headless = &mut fixture.app;
    let sources = record_main_sources(app);

    // 1. Northport – Lake City (Local B) plays full screen.
    watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    let seen = sources.wait(app, "Local B published", WAIT, |s| {
        s.last()
            .is_some_and(|(url, token)| *url == b && token.is_some())
    });
    let token = seen.last().unwrap().1.unwrap();
    send(app, "state", json!({"state": "ready", "token": token}));
    let before = seen.len();

    // 2. Red Valley – Summit (Local C) is picked from the strip and its
    // preparation is held.
    open_live_games(app);
    let preparation = iptv_app::hold_source_preparation();
    let done =
        iptv_app::watch_playback_continuation(0, iptv_app::PlaybackContinuation::LivePreparation);
    step(app.press("id:recent-strip >> label:/^Red Valley versus Summit,/"));
    step(app.wait_for_gone("id:recent-strip", WAIT));
    step(app.wait_outside("Local C is preparing", WAIT, || {
        preparation.wait_entered(Duration::ZERO)
    }));

    // 3. Stop, in the Player context, then the preparation returns.
    if stop {
        step(app.raw_key_tap("MediaStop"));
    }
    step(app.run_for(DELAY));
    drop(preparation);
    step(
        app.wait_outside("Local C's preparation returned", WAIT, || {
            done.load(Ordering::Acquire)
        }),
    );
    step(app.run_for(DELAY));
    app.assert_quiet(Duration::from_millis(300));
    let all = sources.wait(app, "settled", WAIT, |_| true);
    let opened = all[before..].iter().filter(|(url, _)| *url == c).count();
    if stop {
        assert_eq!(opened, 0, "Local C opened after Stop: {all:?}");
    } else {
        assert_eq!(opened, 1, "Local C opens once without Stop: {all:?}");
    }
}
