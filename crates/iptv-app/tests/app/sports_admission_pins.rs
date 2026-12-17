//! Step B0b: what a Sports start does to parental access today, pinned from
//! the viewer's side so that the shared admission pipeline (step B2) flips it
//! on purpose. Observable: a protected channel's game is offered in the
//! Sports hub only while its channel is unlocked, and the window is
//! `until_unblocked_channel` (playing an unblocked live channel locks it again).
//!
//! 3a (owner decision 20): a Sports start locks the protected channel again,
//! on the main surface and on a tile, as Live TV does (B2 flipped the tile
//! test, which pinned the old behaviour). A replay applies no "unblocked
//! channel played", so only the content it leaves retires the unlock.
//! Channels, games and the PIN are synthetic.

use std::time::Duration;

use super::*;

const PIN_WAIT: Duration = Duration::from_secs(20);
const SUMMIT: &str = "id:sports-game >> text:Red Valley – Summit";
const LAKE_CITY: &str = "id:sports-timeline >> role:cell[/^Northport – Lake City/]";

/// Local C is protected; the viewer unlocks it from the guide (C plays on the
/// main surface), so its game is offered.
fn unlocked_c(home: crate::isolated::Home) -> (Server, Fixture) {
    let server = streams();
    let mut fixture = launch(&server, home, true, &["Local C"]);
    let app = &mut fixture.app;
    let before = iptv_app::player_opens(0);
    step(app.press("id:guide-ui >> label:/Local C/"));
    step(app.run_for(DELAY));
    unlock(app);
    step(app.wait_for_gone("id:parental-layer >> text:Enter parental PIN", PIN_WAIT));
    wait_open(app, before);
    (server, fixture)
}

/// Presses the rail's Sports hub, going Back while the rail is covered (the
/// guide folds it away behind the timeline while a channel previews).
fn open_hub(app: &mut Headless) {
    let item = "id:navigation-rail >> label:Sports hub";
    if app.press_now(item).is_err() {
        step(app.back());
        step(app.press(item));
    }
}

/// Back out of full screen until the video is the guide's preview.
fn back_to_guide(app: &mut Headless) {
    for _ in 0..4 {
        if app.screen().layout_nodes().iter().any(|node| {
            node.test_id.as_deref() == Some("video-player")
                && !node.hidden
                && (100.0..1900.0).contains(&node.bounds.size.width.0)
        }) {
            return;
        }
        step(app.back());
    }
    panic!("Back did not restore the guide preview");
}

/// Opens the hub and returns once its list is on screen: Local B's game is
/// never hidden, so it is the positive sibling to wait for before any read of
/// Local C's game (test-stability category 1: a mounted container is not a
/// populated one).
fn open_loaded_hub(app: &mut Headless) {
    back_to_guide(app);
    open_hub(app);
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.wait_for(LAKE_CITY));
}

fn close_hub(app: &mut Headless) {
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
}

/// Red Valley – Summit is only on the protected Local C. Its menu checks the
/// lock as it opens, so a listing kept from an earlier read cannot answer.
fn assert_summit_offered(app: &mut Headless) {
    open_loaded_hub(app);
    step(app.long_press("id:sports-game >> text:Red Valley – Summit >> nth=0"));
    wait_panel_title(app, "Red Valley – Summit");
    step(app.wait_for("id:menu-panel >> role:menuitem[/^Local C/]"));
    step(app.back());
    step(app.wait_for_gone("id:menu-panel >> role:menuitem[/^Local C/]", WAIT));
    close_hub(app);
}

/// Locked: the game leaves the hub once its listing has been read again.
fn assert_summit_hidden(app: &mut Headless) {
    open_loaded_hub(app);
    step(app.wait_for_gone(SUMMIT, WAIT));
    close_hub(app);
}

#[test]
fn a_sports_start_on_the_main_surface_locks_a_protected_channel_again() {
    let Some(home) = sports_home!() else { return };
    let (_server, mut fixture) = unlocked_c(home);
    let app = &mut fixture.app;
    assert_summit_offered(app); // control: unlocked, so offered

    let before = iptv_app::player_opens(0);
    open_hub(app);
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    select(app);
    wait_open(app, before);
    step(app.press("id:sports-preview"));
    step(app.wait_for_gone("id:sports-screen", WAIT));

    // An unblocked channel started by Sports on the main surface locks Local C.
    assert_summit_hidden(app);
}

#[test]
fn a_sports_start_on_a_tile_locks_a_protected_channel_again() {
    let Some(home) = sports_home!() else { return };
    let (_server, mut fixture) = unlocked_c(home);
    let app = &mut fixture.app;
    assert_summit_offered(app); // control: unlocked, so offered

    open_hub(app);
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.long_press("id:sports-timeline >> role:cell[/^Northport – Lake City/] >> nth=0"));
    let add = "id:menu-panel >> role:menuitem[Add Local B live to multiview]";
    step(app.wait_for(add));
    step(app.press(add));
    step(app.run_for(DELAY));
    step(
        app.wait_outside("the game is published on the tile", WAIT, || {
            iptv_app::player_has_source(1)
        }),
    );
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));

    // A Sports tile applies "an unblocked channel played" like a Live TV tile
    // and the main surface (owner decision 20, 3a).
    assert_summit_hidden(app);
}

/// Local C is protected and, with `window`, stays unlocked after it is
/// unlocked in the guide (C plays on the main surface).
fn unlocked_c_with(home: crate::isolated::Home, window: &str, archive: bool) -> (Server, Fixture) {
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        archive,
        two_live_games(crate::support::now(), true),
        |path, source| {
            lock(&server, path, source, &["Local C".to_owned()]);
            let file = path.parent().unwrap().join("settings.json");
            let (mut settings, _) =
                iptv_settings::Settings::from_json(&std::fs::read_to_string(&file).unwrap())
                    .unwrap();
            settings
                .set(
                    "parental.unlock_window",
                    iptv_settings::Value::choice(window),
                )
                .unwrap();
            std::fs::write(file, settings.to_json_string()).unwrap();
        },
        |_| {},
    );
    let app = &mut fixture.app;
    let before = iptv_app::player_opens(0);
    step(app.press("id:guide-ui >> label:/Local C/"));
    step(app.run_for(DELAY));
    unlock(app);
    step(app.wait_for_gone("id:parental-layer >> text:Enter parental PIN", PIN_WAIT));
    wait_open(app, before);
    (server, fixture)
}

#[test]
fn a_sports_replay_on_the_main_surface_retires_the_protected_channel_it_leaves() {
    let Some(home) = sports_home!() else { return };
    // Every time: the PIN's grant belongs to the channel it opened, and is
    // spent when the viewer leaves that channel's content.
    let (_server, mut fixture) = unlocked_c_with(home, "every_time", true);
    let app = &mut fixture.app;
    assert_summit_offered(app); // control: Local C is playing, unlocked

    let before = iptv_app::player_opens(0);
    open_loaded_hub(app);
    select(app);
    let replay = "id:sports-start-over >> role:button[Start from beginning]";
    step(app.wait_for(replay));
    step(app.press(replay));
    step(app.run_for(DELAY));
    wait_open(app, before);

    // A replay applies no "unblocked channel played"; only the content it
    // leaves (Local C) is retired.
    assert_summit_hidden(app);
}
