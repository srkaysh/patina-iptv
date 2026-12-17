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
//!
//! Test stability (docs/test-stability.md): positive controls wait on the
//! target (`wait_for_within`); every "hidden" / "still offered" read comes after
//! the hub's list is loaded (a never-hidden sibling is awaited) and the UI is
//! quiet (`assert_quiet`), because a mounted hub is not a populated one
//! (category 1) and a negative read off a filling list passes vacuously
//! (category 5). Bases are taken after the preceding wait (category 4). No
//! sleeps, no clock-moving waits in loops; `back_to_guide`/`open_hub` loops use
//! Back and a bounded count only.

use std::time::Duration;

use super::*;
use crate::AppHeadlessExt;

const PIN_WAIT: Duration = Duration::from_secs(20);
const SUMMIT: &str = "id:sports-game >> text:Red Valley – Summit";
const LAKE_CITY: &str = "id:sports-timeline >> role:cell[/^Northport – Lake City/]";
const QUIET: Duration = Duration::from_millis(250);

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

/// Waits until the hub offers Red Valley – Summit (on the protected Local C).
fn wait_summit_offered(app: &mut Headless) {
    open_loaded_hub(app);
    step(app.wait_for_within(SUMMIT, WAIT));
    close_hub(app);
}

/// A negative check, made only after the hub list is loaded and the UI is quiet
/// (category 5: do not read "not there" off a list that may still be filling).
fn summit_is_offered_once_quiet(app: &mut Headless) -> bool {
    open_loaded_hub(app);
    app.assert_quiet(QUIET);
    let offered = app.screen().matches(SUMMIT).unwrap();
    close_hub(app);
    offered
}

#[test]
fn a_sports_start_on_the_main_surface_locks_a_protected_channel_again() {
    let Some(home) = sports_home!() else { return };
    let (_server, mut fixture) = unlocked_c(home);
    let app = &mut fixture.app;
    wait_summit_offered(app); // control: unlocked, so offered

    let before = iptv_app::player_opens(0);
    open_hub(app);
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    select(app);
    wait_open(app, before);
    step(app.press("id:sports-preview"));
    step(app.wait_for_gone("id:sports-screen", WAIT));

    assert!(
        !summit_is_offered_once_quiet(app),
        "an unblocked channel started by Sports on the main surface locks Local C again"
    );
}

#[test]
fn a_sports_start_on_a_tile_does_not_lock_a_protected_channel_again() {
    let Some(home) = sports_home!() else { return };
    let (_server, mut fixture) = unlocked_c(home);
    let app = &mut fixture.app;
    wait_summit_offered(app); // control: unlocked, so offered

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
        summit_is_offered_once_quiet(app),
        "a Sports tile leaves Local C unlocked (owner: this becomes locked again)"
    );
}
