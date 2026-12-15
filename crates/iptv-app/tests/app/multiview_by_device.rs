//! Multiview by device and window size (#279), run headless with
//! Android's device observer simulated (`device.rs`): a tablet offers two
//! tiles on its side and upright (an iPad too), upright one above the
//! other, and a session collapses to the tile being heard when its window
//! goes to split screen, which plays on in the same
//! player with no stream opened; a phone offers Multiview in the play bar
//! (under More when the row is short) on its side only and not at the
//! account's limit; a TV at the account's
//! limit shows it disabled and says why.
//!
//! Synthetic data only: the generated desktop fixture of
//! `desktop_workflows`.

use std::time::Duration;

use crate::desktop_workflows::{Fixture, Observed, channel, show_controls, start_controlled};
use crate::device_signals::report;
use crate::headless::Headless;
use crate::personalization::step;
use nsh_core::{Size, prelude::*};

const PICKER: &str = "id:multiview-picker";
const TILE: &str = "id:multiview-tile";
const BAR_MULTIVIEW: &str = "id:play-bar-multiview";
const MORE: &str = "id:play-bar-more";
const MORE_MULTIVIEW: &str = "id:chooser-items >> text:Multiview";

fn fixture(here: &str) -> Option<Fixture> {
    let home = crate::isolated::run_with_env(here, &[("IPTV_TEST_DEVICE_SIGNALS", "1")])?;
    Some(start_controlled(home, 3, |_| {}))
}

fn resize(app: &mut Headless, (width, height): (f32, f32)) {
    step(app.set_viewport(Size::new(px(width), px(height))));
    app.settle();
}

/// Engine source flags can change before the observer sees the players.
fn wait_for_tiles(app: &mut Headless, seen: &Observed, count: usize) {
    step(
        app.wait_outside("all tile sources published", Duration::from_secs(5), || {
            (0..count).all(|surface| {
                iptv_app::player_has_source(surface) && seen.has_published_source(surface)
            })
        }),
    );
}

/// Desk 03 full screen.
fn full_screen(app: &mut Headless) {
    crate::browse_fixture::tap_fullscreen(app, &format!("id:guide-ui >> text:{}", channel(3)));
    step(
        app.wait_outside("Desk 03 plays", Duration::from_secs(5), || {
            iptv_app::player_has_source(0)
        }),
    );
}

/// The play bar shown (a tap on the video, if hovering left it hidden).
fn bar(app: &mut Headless) {
    show_controls(app, "id:play-bar-play-pause");
}

/// Whether More lists Multiview (More is opened and closed again).
fn more_lists_multiview(app: &mut Headless) -> bool {
    bar(app);
    if app.screen().count(MORE).unwrap() == 0 {
        return false;
    }
    step(app.press(MORE));
    step(app.wait_for("id:chooser-items"));
    let listed = app.screen().matches(MORE_MULTIVIEW).unwrap();
    step(app.back());
    app.settle();
    listed
}

/// Whether the bar offers Multiview, in its row or under More.
fn offers_multiview(app: &mut Headless) -> bool {
    bar(app);
    app.screen().count(BAR_MULTIVIEW).unwrap() > 0 || more_lists_multiview(app)
}

/// The shown source's account reports the streams it allows at once, as
/// its import does (through the simulated observer's test seam).
fn account_streams(app: &mut Headless, limit: Option<u32>) {
    app.engine().control().dispatch_event(
        crate::device_signals::node(app, "device-signals"),
        nsh_core::EventKind::NativeEvent,
        nsh_core::EventPayload::Native {
            name: "accountStreams".into(),
            data: serde_json::json!({ "limit": limit }),
        },
    );
    app.settle();
}

#[test]
fn a_tablet_collapses_multiview_to_the_heard_tile_in_split_screen() {
    fn here() {}
    let Some(mut fixture) = fixture(std::any::type_name_of_val(&here)) else {
        return;
    };
    let app = &mut fixture.app;
    report(app, "tablet", false, false);
    resize(app, (1280.0, 720.0));
    full_screen(app);

    // Expanded: Multiview on the bar; the session holds two tiles, the
    // second taking the tablet's last decoder.
    show_controls(app, "id:app-ui >> label:Multiview");
    step(app.press("id:app-ui >> label:Multiview"));
    let row = format!("{PICKER} >> text:/  {}$/", channel(5));
    step(app.wait_for(&row));
    step(app.press(&row));
    step(app.wait_for_gone(PICKER, Duration::from_secs(2)));
    wait_for_tiles(app, &fixture.seen, 2);
    assert_eq!(app.screen().count(TILE).unwrap(), 2);
    let opens = iptv_app::player_opens(0);
    let main = fixture.seen.player(0).expect("the full-screen player");
    let second = fixture.seen.player(1).expect("the second tile's player");

    // Upright (an 800 × 1280 window): the session stays, its tiles one
    // above the other across the width, with no stream opened.
    resize(app, (800.0, 1280.0));
    assert_eq!(app.screen().count(TILE).unwrap(), 2);
    assert_stacked(app, main, second, 800.0);
    assert_eq!(iptv_app::player_opens(0), opens, "no stream opened");
    resize(app, (1280.0, 720.0));

    // Split screen on its side (a medium window wider than tall): the
    // grid goes, Desk 03 (heard, on the full-screen player) plays on in
    // that same player, filling the window, with no stream opened; the
    // second tile's player goes.
    resize(app, (700.0, 500.0));
    step(app.wait_for_gone(TILE, Duration::from_secs(2)));
    let nodes = app.screen().layout_nodes();
    let player = nodes
        .iter()
        .find(|n| n.id == main)
        .expect("the same player");
    assert_eq!(
        (player.bounds.size.width.0, player.bounds.size.height.0),
        (700.0, 500.0),
        "the heard tile full screen"
    );
    assert!(
        nodes.iter().all(|n| n.id != second),
        "the other tile's player goes"
    );
    assert!(iptv_app::player_has_source(0), "the heard tile plays on");
    assert_eq!(iptv_app::player_opens(0), opens, "no stream opened");
    // Multiview is left out there, and comes back in the full window,
    // in the row on its side and upright.
    bar(app);
    assert!(app.screen().count(BAR_MULTIVIEW).unwrap() == 0);
    assert!(!more_lists_multiview(app));
    resize(app, (800.0, 1280.0));
    bar(app);
    step(app.wait_for(BAR_MULTIVIEW));
    resize(app, (1280.0, 720.0));
    bar(app);
    step(app.wait_for(BAR_MULTIVIEW));
    assert_eq!(iptv_app::player_opens(0), opens);

    // A collapse while the picker chooses a tile closes the picker too.
    step(app.press(BAR_MULTIVIEW));
    step(app.wait_for(PICKER));
    // Split screen upright (a compact window).
    resize(app, (480.0, 720.0));
    step(app.wait_for_gone(PICKER, Duration::from_secs(2)));
    assert_eq!(app.screen().count(TILE).unwrap(), 0);
    assert!(iptv_app::player_has_source(0), "Desk 03 plays on");
    assert_eq!(iptv_app::player_opens(0), opens, "no stream opened");
}

#[test]
fn an_ipad_offers_multiview_as_an_android_tablet_does() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", "ipad"),
        ],
    ) else {
        return;
    };
    let mut fixture = start_controlled(home, 3, |_| {});
    let app = &mut fixture.app;
    report(app, "tablet", false, false);
    // An iPad on its side (an expanded window): two tiles; at the
    // account's limit it says so rather than leaving it out (#482).
    resize(app, (1180.0, 820.0));
    full_screen(app);
    bar(app);
    step(app.wait_for(BAR_MULTIVIEW));
    account_streams(app, Some(1));
    assert!(
        offers_multiview(app),
        "at the account's limit it asks first"
    );
    // With a stream to spare it adds the channel, which then plays (the
    // limit's warning itself is #482's to cover, in multiview_menu).
    account_streams(app, Some(2));
    app.settle();
    bar(app);
    step(app.press(BAR_MULTIVIEW));
    let row = format!("{PICKER} >> text:/  {}$/", channel(5));
    step(app.wait_for(&row));
    assert!(!iptv_app::player_has_source(1), "nor while picking");
    step(app.press(&row));
    step(app.wait_for_gone(PICKER, Duration::from_secs(2)));
    wait_for_tiles(app, &fixture.seen, 2);
    assert_eq!(app.screen().count(TILE).unwrap(), 2);
    // Upright (an iPad, 10th generation: 820 × 1180): the tiles one above
    // the other, and Multiview in the bar's row.
    let main = fixture.seen.player(0).expect("the full-screen player");
    let second = fixture.seen.player(1).expect("the second tile's player");
    resize(app, (820.0, 1180.0));
    assert_eq!(app.screen().count(TILE).unwrap(), 2);
    assert_stacked(app, main, second, 820.0);
    // Split View or Slide Over (a compact window): the grid goes, and
    // Multiview with it.
    resize(app, (480.0, 820.0));
    step(app.wait_for_gone(TILE, Duration::from_secs(2)));
    assert!(iptv_app::player_has_source(0), "the heard tile plays on");
    assert!(!offers_multiview(app), "left out in a smaller window");
    // Full screen upright, Multiview is in the bar's row again (an iPad
    // mini's 744 points too).
    for (width, height) in [(820.0, 1180.0), (744.0, 1133.0)] {
        resize(app, (width, height));
        bar(app);
        step(app.wait_for(BAR_MULTIVIEW));
    }
}

/// Tile players `first` and `second` sit one above the other, each about
/// `width` wide (less the grid's gaps), the first on top.
fn assert_stacked(
    app: &mut Headless,
    first: nsh_core::NodeId,
    second: nsh_core::NodeId,
    width: f32,
) {
    let nodes = app.screen().layout_nodes();
    let bounds = |id| {
        nodes
            .iter()
            .find(|n| n.id == id)
            .expect("a tile player")
            .bounds
    };
    let (a, b) = (bounds(first), bounds(second));
    for r in [a, b] {
        assert!(r.size.width.0 > width - 40.0, "{r:?} spans the width");
        assert!(
            (r.size.width.0 / r.size.height.0 - 16.0 / 9.0).abs() < 0.05,
            "{r:?}"
        );
    }
    assert!(
        b.origin.y.0 >= a.origin.y.0 + a.size.height.0,
        "{a:?} above {b:?}"
    );
}

#[test]
fn a_phone_offers_multiview_on_its_side_only() {
    fn here() {}
    let Some(mut fixture) = fixture(std::any::type_name_of_val(&here)) else {
        return;
    };
    let app = &mut fixture.app;
    report(app, "phone", false, false);
    // A large phone on its side: in the row, which has room for it.
    resize(app, (915.0, 412.0));
    full_screen(app);
    bar(app);
    step(app.wait_for(BAR_MULTIVIEW));
    assert!(!more_lists_multiview(app), "not under More as well");

    // At the account's connection limit it is left out.
    account_streams(app, Some(1));
    app.settle();
    assert!(!offers_multiview(app), "at the account's limit");
    account_streams(app, Some(2));
    app.settle();
    assert!(offers_multiview(app), "with a stream to spare");

    // Upright, it is left out.
    resize(app, (412.0, 915.0));
    bar(app);
    step(app.wait_for(MORE));
    assert!(!offers_multiview(app), "upright");
}

/// The real host's limits event, emitted when the default network changes.
fn metered(app: &mut Headless, metered: bool) {
    app.engine().control().dispatch_event(
        crate::device_signals::node(app, "device-signals"),
        nsh_core::EventKind::NativeEvent,
        nsh_core::EventPayload::Native {
            name: "limits".into(),
            data: serde_json::json!({ "metered": metered }),
        },
    );
    app.settle();
}

#[test]
fn an_open_more_list_updates_after_a_network_change() {
    fn here() {}
    let Some(mut fixture) = fixture(std::any::type_name_of_val(&here)) else {
        return;
    };
    let app = &mut fixture.app;
    report(app, "phone", false, false);
    full_screen(app);
    resize(app, (470.0, 430.0));
    metered(app, false);
    bar(app);
    step(app.press(MORE));
    step(app.wait_for(MORE_MULTIVIEW));
    let display = "id:chooser-items >> text:Display";
    step(app.wait_for(display));

    metered(app, true);
    step(app.wait_for_gone(MORE_MULTIVIEW, Duration::from_secs(2)));
    assert!(app.screen().matches(display).unwrap(), "More stays open");
    metered(app, false);
    step(app.wait_for(MORE_MULTIVIEW));
    step(app.press(display));
    step(app.wait_for("id:chooser-panel >> text:Picture size"));
}

#[test]
fn a_phone_metered_network_hides_multiview_and_collapses_the_session() {
    fn here() {}
    let Some(mut fixture) = fixture(std::any::type_name_of_val(&here)) else {
        return;
    };
    let app = &mut fixture.app;
    report(app, "phone", false, false);
    resize(app, (915.0, 412.0));
    full_screen(app);
    metered(app, false);
    assert!(offers_multiview(app));

    // A metered network takes multiview out of the bar (an open More
    // list follows too: `an_open_more_list_updates_after_a_network_change`).
    metered(app, true);
    assert!(!offers_multiview(app));
    step(app.press_key("m"));
    assert!(!app.screen().matches("text:/^Multiview$/").unwrap());
    step(app.press_key("m"));

    metered(app, false);
    bar(app);
    step(app.wait_for(BAR_MULTIVIEW));
    step(app.press(BAR_MULTIVIEW));
    let row = format!("{PICKER} >> text:/  {}$/", channel(5));
    step(app.wait_for(&row));
    step(app.press(&row));
    wait_for_tiles(app, &fixture.seen, 2);
    let main = fixture.seen.player(0).expect("main player");
    let second = fixture.seen.player(1).expect("second player");
    let opens = iptv_app::player_opens(0);
    metered(app, true);
    step(app.wait_for_gone(TILE, Duration::from_secs(2)));
    assert!(iptv_app::player_has_source(0));
    assert!(app.screen().layout_nodes().iter().all(|n| n.id != second));
    assert_eq!(iptv_app::player_opens(0), opens);
    assert!(app.screen().layout_nodes().iter().any(|n| n.id == main));
    assert!(!offers_multiview(app));

    metered(app, false);
    assert!(offers_multiview(app));
    assert_eq!(app.screen().count(TILE).unwrap(), 0, "no automatic reopen");
}

#[test]
fn a_tv_at_the_accounts_limit_shows_multiview_disabled_with_its_reason() {
    fn here() {}
    let Some(mut fixture) = fixture(std::any::type_name_of_val(&here)) else {
        return;
    };
    let app = &mut fixture.app;
    report(app, "tv", false, true);
    resize(app, (1280.0, 720.0));
    full_screen(app);
    account_streams(app, Some(1));
    app.settle();

    // Shown, disabled, with its reason. The remote's control strip names
    // it beside Multiview, and OK there says why and opens nothing.
    let reason = "Your provider allows one stream at a time";
    step(app.press_key("m"));
    step(app.wait_for(&format!("text:Multiview · {reason}")));
    // Search, Channels, Recordings, then Multiview.
    for _ in 0..3 {
        step(app.press_key("right"));
    }
    step(app.press_key("enter"));
    step(app.wait_for(&format!("text:/^{reason}$/")));
    assert_eq!(app.screen().count(PICKER).unwrap(), 0);
    assert_eq!(app.screen().count(TILE).unwrap(), 0);
    step(app.press_key("m"));
    app.settle();

    // The play bar's Multiview: a screen reader hears why on focus, and a
    // press says why and opens nothing.
    bar(app);
    step(app.wait_for(BAR_MULTIVIEW));
    assert_eq!(
        app.screen()
            .accessibility_description(BAR_MULTIVIEW)
            .unwrap()
            .as_deref(),
        Some(reason)
    );
    // Let the remote's 2.5 s notice expire before testing the bar's response.
    let notice = format!("text:/^{reason}$/");
    step(app.run_for(Duration::from_millis(2_600)));
    step(app.wait_for_gone(&notice, Duration::from_secs(2)));
    bar(app);
    step(app.wait_for(BAR_MULTIVIEW));
    step(app.press(BAR_MULTIVIEW));
    step(app.wait_for(&notice));
    assert_eq!(app.screen().count(PICKER).unwrap(), 0);
    assert_eq!(app.screen().count(TILE).unwrap(), 0);

    // With a stream to spare it opens.
    account_streams(app, None);
    app.settle();
    bar(app);
    step(app.press(BAR_MULTIVIEW));
    step(app.wait_for(PICKER));
}

#[test]
fn a_decoder_budget_drop_collapses_four_tiles_even_while_multiview_stays_offered() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("IPTV_TEST_DEVICE_SIGNALS", "1")],
    ) else {
        return;
    };
    let mut fixture = start_controlled(home, 4, |_| {});
    let app = &mut fixture.app;
    report(app, "desktop", true, false);
    resize(app, (1280.0, 720.0));
    full_screen(app);
    show_controls(app, "id:app-ui >> label:Multiview");
    step(app.press("id:app-ui >> label:Multiview"));
    for n in [5, 7, 9] {
        let row = format!("{PICKER} >> text:/  {}$/", channel(n));
        step(app.wait_for(&row));
        step(app.press(&row));
        step(app.wait_for_gone(PICKER, Duration::from_secs(2)));
        let tile = format!("id:multiview-ui >> role:button[/^{}/]", channel(n));
        step(app.wait_for(&tile));
        assert_eq!(
            app.screen().count(TILE).unwrap(),
            (n - 1) / 2,
            "after adding {}",
            channel(n)
        );
        if n != 9 {
            let tile = format!("id:multiview-ui >> role:button[/^{}/]", channel(n));
            for _ in 0..2 {
                if app.screen().matches("id:multiview-menu").unwrap() {
                    break;
                }
                step(app.press(&tile));
            }
            step(app.press("id:multiview-menu >> text:Add screen"));
        }
    }
    wait_for_tiles(app, &fixture.seen, 4);
    assert_eq!(app.screen().count(TILE).unwrap(), 4);
    step(app.wait_for("id:multiview-ui >> role:button[/^Desk 03/] >> id:multiview-heard"));
    let main = fixture.seen.player(0).expect("persistent player");
    let opened = iptv_app::player_opens(0);
    let extra: Vec<_> = (1..4)
        .map(|surface| fixture.seen.player(surface).unwrap())
        .collect();

    // Two decoders still offer multiview, but the open session admitted four.
    app.engine().control().dispatch_event(
        crate::device_signals::node(app, "device-signals"),
        nsh_core::EventKind::NativeEvent,
        nsh_core::EventPayload::Native {
            name: "device".into(),
            data: serde_json::json!({"decoders": 2}),
        },
    );
    app.settle();
    step(app.wait_for_gone(TILE, Duration::from_secs(2)));
    assert!(iptv_app::player_has_source(0), "the heard stream remains");
    assert_eq!(
        iptv_app::player_opens(0),
        opened,
        "the heard stream is retained"
    );
    let nodes = app.screen().layout_nodes();
    assert!(
        nodes.iter().any(|n| n.id == main),
        "surface zero never detaches"
    );
    assert!(
        nodes.iter().all(|n| !extra.contains(&n.id)),
        "extra tile players are removed"
    );
    bar(app);
    step(app.wait_for(BAR_MULTIVIEW));
}
