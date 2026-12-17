//! Back's prediction is a safety property (closing-list L-139, behind L-140's
//! decline): `shell/back.rs` predicts whether Back leaves the app, and that
//! prediction decides whether the platform's Back handler is registered at all.
//! Where it says "leaves" (no handler), `go_back` must have nothing to do.
//!
//! The headless platform Back (`back()`) fails with "nothing to go back from"
//! where there is no handler or `go_back` answered `false`. In that case the
//! desktop Escape key, which calls `go_back` whatever the prediction said,
//! must change nothing. A state where `back()` fails but Escape acts is one
//! where the prediction wrongly said "leaves".
use crate::headless::Headless;
use crate::personalization::{start, step};
use iptv_settings::{Settings, Value};
use std::time::Duration;

fn overlay() -> Settings {
    let mut s = Settings::new();
    s.set("guide.browse_mode", Value::choice("overlay"))
        .unwrap();
    s
}

/// What a viewer can tell apart: the text on screen and whether video plays.
fn snapshot(app: &mut Headless) -> (Vec<String>, bool) {
    let texts = app
        .screen()
        .texts()
        .into_iter()
        // The input-timing readout counts every key, Escape included.
        .filter(|text| !text.starts_with("keys "))
        .map(str::to_owned)
        .collect();
    (texts, iptv_app::player_has_source(0))
}

/// Presses the platform's Back in the current state. `true`: a step was taken
/// (the handler ran and `go_back` acted). `false`: the platform leaves, and
/// then Escape must change nothing.
#[track_caller]
pub(crate) fn back_or_prove_it_leaves(app: &mut Headless, state: &str) -> bool {
    if app.back().is_ok() {
        return true;
    }
    let before = snapshot(app);
    step(app.press_key("escape"));
    assert_eq!(
        snapshot(app),
        before,
        "{state}: the platform leaves on Back, but go_back would have acted"
    );
    false
}

#[test]
fn back_in_the_guide_leaves_only_at_the_rail() {
    let Some(home) = isolated!() else { return };
    let mut f = start(home, overlay());
    let app = &mut f.app;
    // Innermost first: each Back steps toward the rail, where the platform
    // leaves. (The hint card is not up here: it is gone by the first Back. The
    // prediction's hint, channel-list and picker terms cannot change its
    // answer; `architecture::back_layers` and `browse::tests` prove why.)
    let mut stepped = 0;
    while back_or_prove_it_leaves(app, &format!("guide step {stepped}")) {
        stepped += 1;
        assert!(stepped < 6, "the guide's Back never reached the rail");
    }
    assert!(stepped >= 1, "the guide was not below the rail");
}

#[test]
fn back_over_playing_video_leaves_only_where_go_back_has_nothing_to_do() {
    let Some(home) = isolated!() else { return };
    let mut f = start(home, overlay());
    let app = &mut f.app;
    step(app.press_key("enter"));
    step(app.run_for(Duration::from_millis(500)));
    step(app.wait_for("id:player-banner"));
    // The channel list over the video (Left in the player).
    step(app.press_key("left"));
    assert!(back_or_prove_it_leaves(app, "channel list over the video"));
    // The menu over the video.
    step(app.press_key("m"));
    assert!(back_or_prove_it_leaves(app, "menu over the video"));
    // While video plays, Back never leaves from the guide or the video: it
    // moves between them (`mode::Action::Back`). Probe a bounded walk: any
    // step where the platform would leave must leave `go_back` nothing to do.
    for step_index in 0..6 {
        back_or_prove_it_leaves(app, &format!("over the video, step {step_index}"));
    }
}

#[test]
fn back_over_the_rail_screens_leaves_only_where_go_back_has_nothing_to_do() {
    let Some(home) = isolated!() else { return };
    let mut f = start(home, overlay());
    let app = &mut f.app;
    crate::browse_fixture::open_rail_item(app, "Recordings");
    step(app.wait_for("id:recordings-screen"));
    // The screen takes Back itself.
    assert!(
        back_or_prove_it_leaves(app, "the Recordings screen"),
        "Recordings: Back is the screen's"
    );
    step(app.wait_for_gone("id:recordings-screen", Duration::from_secs(5)));
}

#[test]
fn back_over_the_multiview_picker_leaves_only_where_go_back_has_nothing_to_do() {
    let Some(home) = isolated!() else { return };
    let mut settings = overlay();
    settings
        .set("playlists.max_connections", Value::Int(2))
        .unwrap();
    let mut f = start(home, settings);
    let app = &mut f.app;
    step(app.press_key("enter"));
    step(app.run_for(Duration::from_millis(500)));
    if !app.screen().matches("id:play-bar-back").unwrap() {
        step(app.press("id:video"));
    }
    step(app.wait_for("id:play-bar-back"));
    step(app.press("id:app-ui >> label:Multiview"));
    step(app.wait_for("id:multiview-picker"));
    assert!(back_or_prove_it_leaves(app, "the multiview picker"));
    step(app.wait_for_gone("id:multiview-picker", Duration::from_secs(5)));
}
