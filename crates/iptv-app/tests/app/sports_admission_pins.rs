//! Step B0b: what a Sports start does to parental access today, pinned from
//! the viewer's side so that the shared admission pipeline (step B2) flips it
//! on purpose. Observable: a protected channel's game is offered in the
//! Sports hub only while its channel is unlocked, and the window is
//! `until_unblocked_channel` (playing an unblocked live channel locks it again).
//!
//! 3a (owner decision 20): today a Sports start on the main surface locks the
//! protected channel again, as Live TV does; a Sports start on a tile does not,
//! where a Live TV tile does. B2 flips the tile test.
//! Channels, games and the PIN are synthetic.

use std::time::Duration;

use super::*;

const PIN_WAIT: Duration = Duration::from_secs(20);
const SUMMIT: &str = "id:sports-game >> text:Red Valley – Summit";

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
    for _ in 0..5 {
        if app.press(item).is_ok() {
            return;
        }
        step(app.back());
    }
    step(app.press(item));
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

/// Whether the hub offers Red Valley – Summit (on the protected Local C).
fn summit_is_offered(app: &mut Headless) -> bool {
    back_to_guide(app);
    open_hub(app);
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    let offered = app.screen().matches(SUMMIT).unwrap();
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    offered
}

#[test]
fn a_sports_start_on_the_main_surface_locks_a_protected_channel_again() {
    let Some(home) = sports_home!() else { return };
    let (_server, mut fixture) = unlocked_c(home);
    let app = &mut fixture.app;
    assert!(summit_is_offered(app), "control: unlocked, so offered");

    let before = iptv_app::player_opens(0);
    open_hub(app);
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    select(app);
    wait_open(app, before);
    step(app.press("id:sports-preview"));
    step(app.wait_for_gone("id:sports-screen", WAIT));

    assert!(
        !summit_is_offered(app),
        "an unblocked channel started by Sports on the main surface locks Local C again"
    );
}

#[test]
fn a_sports_start_on_a_tile_does_not_lock_a_protected_channel_again() {
    let Some(home) = sports_home!() else { return };
    let (_server, mut fixture) = unlocked_c(home);
    let app = &mut fixture.app;
    assert!(summit_is_offered(app), "control: unlocked, so offered");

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

    // Today a Sports tile applies no "unblocked channel played"; B2 flips this
    // to `!offered`, as a Live TV tile does.
    assert!(
        summit_is_offered(app),
        "a Sports tile leaves Local C unlocked (owner: this becomes locked again)"
    );
}
