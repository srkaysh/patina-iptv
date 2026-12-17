//! What the viewer sees right after each caller of
//! `root::panels::present_started` starts a playback: full screen or not,
//! the playing banner (`id:player-banner`) or the replay card
//! (`id:player-card`). `stores/fakes/playback_controllers_tests/present.rs`
//! pins the operation's variants; these pin the variant each caller picks.
//!
//! Synthetic data only: the personalization fixture's three generated
//! channels, a generated playlist with a day of catch-up and a local guide.

use crate::AppHeadlessExt;
use crate::desktop_workflows::video_full_screen;
use crate::personalization::step;
use crate::recorded::Recorded;
use crate::tv_shared_controls::preview_fixture_with;
use iptv_settings::Value;
use nsh_core::picker::PickedFile;
use nsh_core::platform::Idiom;
use nsh_core::{ImageData, MountItem, Size, element::Root, prelude::*};
use nsh_engine::EngineConfig;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BANNER: &str = "id:player-banner";
const CARD: &str = "id:player-card";

/// Search: a started result goes full screen and shows its banner
/// (`Started::Watch`, `root/search.rs`).
#[test]
fn a_search_result_starts_full_screen_with_its_banner() {
    let Some(home) = isolated!() else { return };
    let (mut fixture, _lifetime) = preview_fixture_with(home, |settings| {
        settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    });
    let app = &mut fixture.app;
    step(app.set_environment("desktop layout", |env| env.idiom = Idiom::Desktop));
    step(app.wait_for("id:guide-ui >> label:Local B"));
    assert!(!video_full_screen(app), "the guide shows before the search");

    step(app.press_key("mod+f"));
    step(app.wait_for("id:search-field"));
    for key in ["l", "o", "c", "a", "l"] {
        step(app.press_key(key));
    }
    step(app.run_for(Duration::from_millis(200)));
    let result = "id:search-screen >> role:button[/Local B/]";
    step(app.wait_for(result));
    step(app.press(result));
    step(app.wait_for_gone("id:search-screen", Duration::from_secs(10)));
    step(app.wait_for(&format!("{BANNER} >> text:/Local B/")));
    assert!(video_full_screen(app), "a started result goes full screen");
}

/// Number entry: a tuned number goes full screen and shows the banner.
/// The code calls `Started::Watch` (`shell/input/number.rs:63`), which
/// enters full screen; the brief's `InPlace` would stay in the guide.
#[test]
fn a_tuned_channel_number_goes_full_screen_with_its_banner() {
    let Some(home) = isolated!() else { return };
    let (mut fixture, _lifetime) = preview_fixture_with(home, |settings| {
        settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    });
    let app = &mut fixture.app;
    step(app.set_environment("desktop layout", |env| {
        env.idiom = Idiom::Desktop;
        env.os = nsh_core::platform::Os::Linux;
    }));
    step(app.wait_for("id:guide-ui >> label:Local B"));
    assert!(!video_full_screen(app), "the guide shows before the number");

    step(app.press_key("2"));
    step(app.wait_for("id:app-notice >> text:2"));
    // The entry's own timeout: the one app timer this waits on.
    step(app.run_for(Duration::from_millis(1_500)));
    step(app.wait_for(&format!("{BANNER} >> text:/Local B/")));
    assert!(video_full_screen(app), "a tuned number goes full screen");
}

/// The sources the native player was given, as live (`true`) or archive
/// (`false`) streams.
type Live = Recorded<Vec<bool>>;

const LEN: i64 = 45 * 60;

fn guide(now: i64) -> String {
    use iptv_epg::format_xmltv_time;
    let mut xml = String::from(
        "<?xml version=\"1.0\"?><tv><channel id=\"one\"><display-name>One</display-name></channel>",
    );
    let first = now - 86_400 + 20 * 60;
    let live = (now - first) / LEN;
    let mut k = 0;
    while first + k * LEN < now + 6 * 3_600 {
        let (start, stop) = (first + k * LEN, first + (k + 1) * LEN);
        xml.push_str(&format!(
            "<programme channel=\"one\" start=\"{}\" stop=\"{}\"><title>Show {}</title></programme>",
            format_xmltv_time(start),
            format_xmltv_time(stop),
            k - live
        ));
        k += 1;
    }
    xml + "</tv>"
}

/// A TV playing "Show -2" of a catch-up channel full screen, its card up,
/// with the banner on a channel switch off: a banner after a go live is
/// then the caller's own request, not the switch rule's.
fn replaying(home: &crate::isolated::Home) -> (crate::Headless, Live) {
    let data = crate::isolated::data_dir(home.path());
    std::fs::create_dir_all(&data).unwrap();
    let mut settings = iptv_settings::Settings::new();
    settings
        .set("player.info_on_switch", Value::Bool(false))
        .unwrap();
    std::fs::write(data.join("settings.json"), settings.to_json_string()).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let now = now.div_euclid(60) * 60 + 45;
    let guide_path = home.path().join("guide.xml");
    std::fs::write(&guide_path, guide(now)).unwrap();
    let playlist = format!(
        "#EXTM3U url-tvg=\"{}\"\n\
         #EXTINF:-1 tvg-id=\"one\" group-title=\"News\" catchup=\"shift\" catchup-days=\"1\",Test Channel One\nhttp://stream.example.test/one.m3u8\n",
        guide_path.display()
    );
    let config = EngineConfig {
        viewport: Size::new(px(960.0), px(540.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    let mut app = crate::Headless::start_controlled(config).unwrap();
    let live = Live::default();
    let seen = live.clone();
    app.observe(move |_, batch| {
        seen.record(|sources| {
            for item in &batch.items {
                if let MountItem::ComponentProps { props, .. } = item {
                    for (name, value) in props {
                        if name.as_ref() == "source"
                            && let Some(flag) = value.as_ref().and_then(|v| v["live"].as_bool())
                        {
                            sources.push(flag);
                        }
                    }
                }
            }
        })
    });
    app.on_pick(move |_| {
        vec![PickedFile::new(
            "synthetic.m3u",
            "audio/x-mpegurl",
            ImageData::new(playlist.as_bytes().to_vec()),
        )]
    });
    step(app.wait_for("id:wizard-welcome"));
    step(app.press("id:wizard-welcome-add"));
    step(app.press("id:wizard-source-type"));
    step(app.wait_for("text:Playlist file"));
    step(app.press("text:Playlist file"));
    step(app.wait_for("text:Choose a file…"));
    step(app.press("text:Choose a file…"));
    // The name shows at once as "synthetic.m3u, saving…"; this exact text
    // appears when the copy is kept, the signal this wait is for.
    step(app.wait_for("text:synthetic.m3u"));
    step(app.press("text:Add playlist"));
    step(app.wait_for_import("text:Playlist added"));
    step(app.press("text:Watch"));
    step(app.wait_for_within("text:Show 0", Duration::from_secs(20)));
    step(app.set_environment("a TV", |e| e.idiom = Idiom::Tv));
    step(app.press_key("g"));
    step(app.wait_for("id:guide-ui >> role:cell[Show 0]"));
    step(app.press_key("home"));
    step(app.press_key("left"));
    step(app.press_key("left"));
    step(app.wait_for("text:Show -2"));
    step(app.press_key("enter"));
    step(app.wait_for(CARD));
    live.wait(
        &mut app,
        "the archive opens",
        Duration::from_secs(10),
        |s| s.last() == Some(&false),
    );
    (app, live)
}

/// Go live (`Started::InPlace`, `playback/player.rs` `go_live`): from a
/// replay over full-screen video the live stream shows its banner in place
/// of the card.
#[test]
fn going_live_from_a_replay_shows_the_banner_over_the_full_screen_video() {
    let Some(home) = isolated!() else { return };
    let (mut app, live) = replaying(&home);
    assert!(
        !app.screen().matches(BANNER).unwrap(),
        "the card, not the banner"
    );

    step(app.raw_key_tap("MediaTrackNext"));
    step(app.wait_for(BANNER));
    live.wait(
        &mut app,
        "the live stream opens",
        Duration::from_secs(10),
        |s| s.last() == Some(&true),
    );
    assert!(
        !app.screen().matches(CARD).unwrap(),
        "no replay card on live"
    );
    assert!(video_full_screen(&app), "still full screen");
}

/// Go live from the guide over the replay stays in the guide: `InPlace`
/// never enters full screen on its own.
#[test]
fn going_live_over_the_guide_neither_enters_full_screen_nor_shows_a_banner() {
    let Some(home) = isolated!() else { return };
    let (mut app, live) = replaying(&home);
    // Back hides the card; the next leaves full screen for the guide.
    step(app.back());
    step(app.wait_for_gone(CARD, Duration::from_secs(10)));
    step(app.back());
    step(app.wait_until(
        "the guide shows over the replay",
        Duration::from_secs(10),
        |screen| {
            screen
                .view_style("id:guide-ui")
                .ok()
                .flatten()
                .is_some_and(|style| style.effective_opacity != 0.0)
        },
    ));
    assert!(
        !video_full_screen(&app),
        "back in the guide over the replay"
    );
    assert_eq!(
        live.wait(&mut app, "still the replay", Duration::from_secs(10), |s| {
            !s.is_empty()
        })
        .last(),
        Some(&false)
    );

    step(app.raw_key_tap("MediaTrackNext"));
    live.wait(
        &mut app,
        "the live stream opens",
        Duration::from_secs(10),
        |s| s.last() == Some(&true),
    );
    assert!(!video_full_screen(&app), "go live enters no full screen");
    assert!(
        !app.screen().matches(BANNER).unwrap(),
        "no banner in the guide"
    );
    assert!(!app.screen().matches(CARD).unwrap());
}

/// Desktop multiview of Desk 03 and Desk 05, the pointer's last input.
fn two_tiles(fixture: &mut crate::desktop_workflows::Fixture) {
    use crate::desktop_workflows::show_controls;
    use crate::multiview_heard::{pick, tile};
    let seen = fixture.seen.clone();
    let app = &mut fixture.app;
    crate::desktop_workflows::play_then_guide(app, &seen, 3);
    step(app.press("id:guide-ui >> text:Desk 03"));
    show_controls(app, "id:app-ui >> label:Multiview");
    step(app.press("id:app-ui >> label:Multiview"));
    pick(app, 5);
    step(
        app.wait_outside("two tiles play", Duration::from_secs(5), || {
            (0..2).all(iptv_app::player_has_source)
        }),
    );
    step(app.wait_for(&tile(3)));
    assert!(
        !app.screen().matches(BANNER).unwrap(),
        "no banner on the grid"
    );
}

/// Leaving multiview by key (`Started::InPlace` when `keys_shown`,
/// `playback/multiview.rs` `leave`): the tile that was active plays full
/// screen and shows its banner.
#[test]
fn leaving_multiview_by_key_shows_the_banner_over_the_full_screen_video() {
    let Some(home) = isolated!() else { return };
    // The banner on a channel switch is off: the banner here is the caller's.
    let mut fixture = crate::desktop_workflows::start(home, |settings| {
        settings
            .set("player.info_on_switch", Value::Bool(false))
            .unwrap();
    });
    two_tiles(&mut fixture);
    let app = &mut fixture.app;
    // A key, not the pointer, is now the last input.
    step(app.press_key("right"));
    step(app.press_key("escape"));
    step(app.wait_for_gone(&crate::multiview_heard::tile(3), Duration::from_secs(5)));
    step(app.wait_for(BANNER));
    assert!(video_full_screen(app), "the survivor plays full screen");
}

/// Leaving by the pointer's toolbar shows no banner: `InPlace` only when
/// the keys are shown, and it never enters full screen itself.
#[test]
fn leaving_multiview_by_the_pointer_shows_no_banner() {
    let Some(home) = isolated!() else { return };
    let mut fixture = crate::desktop_workflows::start(home, |_| {});
    two_tiles(&mut fixture);
    let app = &mut fixture.app;
    let tile = crate::multiview_heard::tile(3);
    step(app.run_for(Duration::from_millis(250)));
    step(app.hover(&tile));
    step(app.wait_for("label:Exit multiview"));
    step(app.press("label:Exit multiview"));
    step(app.wait_for_gone(&tile, Duration::from_secs(5)));
    assert!(video_full_screen(app), "the survivor plays full screen");
    assert!(
        !app.screen().matches(BANNER).unwrap(),
        "no banner after a pointer exit"
    );
}
