//! The play bar's controls today: which controls the bar draws, in order, for
//! a live channel on each device shape, at narrow widths and under the
//! display preferences. Characterization (step 1 of the play-bar pilot): it
//! pins the output of the old wiring (`PlayBarCoord::enabled`, `shown_control`
//! and `layout` in `root/play_bar.rs`) before the bar's view model moves to
//! `iptv-presentation`, and must pass unchanged after it.
//!
//! One scenario per case: an isolated app on a generated playlist with one
//! local stream, the first channel played in full screen, the bar shown the
//! way the device shows it (TV: Menu; the others: a tap on the video), then
//! the bar's control ids read from the layout in left-to-right order. The
//! containers (`play-bar-layer`, `-panel`) are not controls and are left out.
//!
//! Test stability (docs/test-stability.md): every wait is on screen state
//! (category 1: the bar is read after its play button mounted and the
//! channel's source opened; category 4/5: nothing recorded by the test), no
//! sleeps and no timeouts widened; layout is read through `layout_nodes`
//! after the viewport change settles (`wait_for` the expected `More`).

use std::time::Duration;

use iptv_settings::{Settings, Value, keys};
use nsh_core::{
    Size,
    platform::{Idiom, Os},
    prelude::px,
};

use crate::{
    AppHeadlessExt,
    personalization::{self, Fixture, step},
};

const WAIT: Duration = Duration::from_secs(5);

/// The bar's controls on screen, left to right.
fn controls(app: &crate::Headless) -> Vec<String> {
    let mut nodes: Vec<_> = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|n| !n.hidden)
        .filter_map(|n| {
            let id = n.test_id.as_deref()?;
            (id.starts_with("play-bar-") && !matches!(id, "play-bar-layer" | "play-bar-panel"))
                .then(|| (n.bounds.origin.x.0, id.to_owned()))
        })
        .collect();
    nodes.sort_by(|a, b| a.0.total_cmp(&b.0));
    nodes.into_iter().map(|(_, id)| id).collect()
}

/// A device shape: what the host reports and how the bar is brought up.
#[derive(Clone, Copy)]
struct Shape {
    idiom: Idiom,
    os: Os,
    size: (f32, f32),
}

const TV: Shape = Shape {
    idiom: Idiom::Tv,
    os: Os::Android,
    size: (960.0, 720.0),
};
const PHONE: Shape = Shape {
    idiom: Idiom::Phone,
    os: Os::Android,
    size: (390.0, 844.0),
};
const PHONE_LANDSCAPE: Shape = Shape {
    idiom: Idiom::Phone,
    os: Os::Android,
    size: (844.0, 390.0),
};
const TABLET: Shape = Shape {
    idiom: Idiom::Pad,
    os: Os::Android,
    size: (1280.0, 800.0),
};
const DESKTOP: Shape = Shape {
    idiom: Idiom::Desktop,
    os: Os::Linux,
    size: (1280.0, 800.0),
};

/// Plays the first channel in full screen on `shape` and shows the bar.
fn with_bar(
    home: crate::isolated::Home,
    shape: Shape,
    settings: Settings,
    check: impl FnOnce(&mut crate::Headless),
) {
    let mut settings = settings;
    settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    settings
        .set(keys::SWITCH_DELAY.as_str(), Value::ms(0))
        .unwrap();
    let (stream, server) = crate::recordings::local_capture();
    let playlist = format!(
        "#EXTM3U\n#EXTINF:-1 group-title=\"News\",Local A\n{stream}\n#EXTINF:-1 group-title=\"News\",Zulu\n{stream}\n"
    );
    let mut fixture: Fixture = personalization::launch_playlist(
        home,
        settings,
        &playlist,
        |_, _| {},
        |config| {
            config.environment.idiom = shape.idiom;
            config.environment.os = shape.os;
            config.viewport = Size::new(px(shape.size.0), px(shape.size.1));
        },
        |_| {},
    );
    let app = &mut fixture.app;
    step(app.open_guide_groups());
    // The phone's narrow guide cuts the name short, and shorter once the
    // channel plays.
    let (first, second) = if shape.size.0 < 400.0 {
        (
            "id:guide-ui >> text:/^Loca/",
            "id:guide-ui >> text:/^Lo\\.\\.$/",
        )
    } else {
        (
            "id:guide-ui >> text:/Local A$/",
            "id:guide-ui >> text:/Local A$/",
        )
    };
    step(app.press(first));
    step(app.wait_outside("the generated channel opens", WAIT, || {
        iptv_app::player_has_source(0)
    }));
    step(app.press(second));
    if shape.idiom == Idiom::Tv {
        step(app.press_key("m"));
    } else {
        step(app.press("label:Video"));
    }
    step(app.wait_for("id:play-bar-play-pause"));
    check(app);
    drop(fixture);
    server.join().unwrap();
}

#[track_caller]
fn assert_bar(app: &crate::Headless, expected: &[&str], what: &str) {
    assert_eq!(controls(app), expected, "the bar's controls: {what}");
}

macro_rules! bar_test {
    ($name:ident, $shape:expr, $expected:expr) => {
        #[test]
        fn $name() {
            let Some(home) = isolated!() else { return };
            with_bar(home, $shape, Settings::new(), |app| {
                assert_bar(app, $expected, stringify!($name));
            });
        }
    };
}

bar_test!(
    a_tv_bar_for_a_live_channel,
    TV,
    &[
        "play-bar-mute",
        "play-bar-picture",
        "play-bar-tracks",
        "play-bar-channels",
        "play-bar-guide",
        "play-bar-play-pause",
        "play-bar-favorite",
        "play-bar-details",
        "play-bar-record",
        "play-bar-multiview",
        "play-bar-pip",
        "play-bar-cast",
    ]
);

bar_test!(
    a_phone_bar_for_a_live_channel,
    PHONE,
    &[
        "play-bar-back",
        "play-bar-guide",
        "play-bar-previous-channel",
        "play-bar-play-pause",
        "play-bar-next-channel",
        "play-bar-favorite",
        "play-bar-cast",
        "play-bar-more",
    ]
);
bar_test!(
    a_landscape_phone_bar_for_a_live_channel,
    PHONE_LANDSCAPE,
    &[
        "play-bar-back",
        "play-bar-mute",
        "play-bar-picture",
        "play-bar-tracks",
        "play-bar-channels",
        "play-bar-guide",
        "play-bar-previous-channel",
        "play-bar-play-pause",
        "play-bar-next-channel",
        "play-bar-favorite",
        "play-bar-details",
        "play-bar-record",
        "play-bar-multiview",
        "play-bar-pip",
        "play-bar-cast",
    ]
);
bar_test!(
    a_tablet_bar_for_a_live_channel,
    TABLET,
    &[
        "play-bar-back",
        "play-bar-mute",
        "play-bar-volume",
        "play-bar-picture",
        "play-bar-tracks",
        "play-bar-channels",
        "play-bar-guide",
        "play-bar-previous-channel",
        "play-bar-play-pause",
        "play-bar-next-channel",
        "play-bar-favorite",
        "play-bar-details",
        "play-bar-record",
        "play-bar-multiview",
        "play-bar-pip",
        "play-bar-cast",
        "play-bar-fullscreen",
    ]
);
bar_test!(
    a_desktop_bar_for_a_live_channel,
    DESKTOP,
    &[
        "play-bar-back",
        "play-bar-mute",
        "play-bar-volume",
        "play-bar-picture",
        "play-bar-tracks",
        "play-bar-channels",
        "play-bar-guide",
        "play-bar-previous-channel",
        "play-bar-play-pause",
        "play-bar-next-channel",
        "play-bar-favorite",
        "play-bar-details",
        "play-bar-record",
        "play-bar-multiview",
        "play-bar-new-window",
        "play-bar-pip",
        "play-bar-cast",
        "play-bar-fullscreen",
    ]
);

/// The desktop's bar after the window narrows to `width`.
fn narrowed(home: crate::isolated::Home, width: f32, expected: &[&str], then: &str) {
    with_bar(home, DESKTOP, Settings::new(), |app| {
        step(app.set_viewport(Size::new(px(width), px(800.0))));
        step(app.wait_for("id:play-bar-more"));
        assert_bar(app, expected, then);
    });
}

#[test]
fn a_desktop_bar_at_700_wide() {
    let Some(home) = isolated!() else { return };
    narrowed(
        home,
        700.0,
        &[
            "play-bar-back",
            "play-bar-mute",
            "play-bar-volume",
            "play-bar-tracks",
            "play-bar-channels",
            "play-bar-guide",
            "play-bar-previous-channel",
            "play-bar-play-pause",
            "play-bar-next-channel",
            "play-bar-favorite",
            "play-bar-details",
            "play-bar-multiview",
            "play-bar-pip",
            "play-bar-cast",
            "play-bar-fullscreen",
            "play-bar-more",
        ],
        "700",
    );
}

#[test]
fn a_desktop_bar_at_480_wide() {
    let Some(home) = isolated!() else { return };
    narrowed(
        home,
        480.0,
        &[
            "play-bar-back",
            "play-bar-mute",
            "play-bar-channels",
            "play-bar-guide",
            "play-bar-previous-channel",
            "play-bar-play-pause",
            "play-bar-next-channel",
            "play-bar-favorite",
            "play-bar-pip",
            "play-bar-cast",
            "play-bar-fullscreen",
            "play-bar-more",
        ],
        "480",
    );
}

#[test]
fn a_desktop_bar_at_320_wide() {
    let Some(home) = isolated!() else { return };
    narrowed(
        home,
        320.0,
        &[
            "play-bar-back",
            "play-bar-mute",
            "play-bar-guide",
            "play-bar-previous-channel",
            "play-bar-play-pause",
            "play-bar-next-channel",
            "play-bar-fullscreen",
            "play-bar-more",
        ],
        "320",
    );
}

#[test]
fn a_desktop_bar_with_search_on_and_record_multiview_and_display_off() {
    let Some(home) = isolated!() else { return };
    let mut settings = Settings::new();
    for (key, on) in [
        (keys::PLAY_BAR_DISPLAY, false),
        (keys::PLAY_BAR_SEARCH, true),
        (keys::PLAY_BAR_RECORD, false),
        (keys::PLAY_BAR_MULTIVIEW, false),
    ] {
        settings.set(key.as_str(), Value::Bool(on)).unwrap();
    }
    with_bar(home, DESKTOP, settings, |app| {
        assert_bar(
            app,
            &[
                "play-bar-back",
                "play-bar-mute",
                "play-bar-volume",
                "play-bar-tracks",
                "play-bar-channels",
                "play-bar-search",
                "play-bar-guide",
                "play-bar-previous-channel",
                "play-bar-play-pause",
                "play-bar-next-channel",
                "play-bar-favorite",
                "play-bar-details",
                "play-bar-new-window",
                "play-bar-pip",
                "play-bar-cast",
                "play-bar-fullscreen",
            ],
            "preferences",
        );
    });
}
