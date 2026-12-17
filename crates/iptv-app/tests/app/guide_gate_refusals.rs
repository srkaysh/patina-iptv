//! A channel the viewer blocked in the guide is refused by `Tune::start`
//! (`root/live_tune.rs`, `allow_guide_channel`) wherever a start comes from.
//! These pin what the viewer sees when the refusal comes back late, for the
//! callers that do not pre-gate: number entry, a search result and Last
//! Channel. After a refusal the app must stay where it was (no full screen,
//! no banner for a start that did not happen) and say why with the toast.
//!
//! Synthetic data only: the personalization fixture's generated channels.

use crate::AppHeadlessExt;
use crate::desktop_workflows::video_full_screen;
use crate::personalization::step;
use crate::tv_shared_controls::preview_fixture_with;
use iptv_settings::Value;
use nsh_core::picker::PickedFile;
use nsh_core::platform::Idiom;
use nsh_core::{ImageData, Size, element::Root, prelude::*};
use nsh_engine::EngineConfig;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BANNER: &str = "id:player-banner";
pub(crate) const REFUSED: &str = "text:Unblock this channel to play it.";

/// Blocks row `row` of the blocked-channel editor (0 = Local A, 1 = Local B)
/// and waits until the guide has installed the new playback policy, as the
/// tablet journey does.
fn block_row(app: &mut crate::Headless, row: usize) {
    let row = format!("id:organization-row-{row}");
    crate::personalization::menu(app, "Manage blocked channels…");
    step(app.wait_for(&format!("{row} >> text:Unblocked")));
    let installed = iptv_runtime::boundary_delay::hold_next("organization", "installed");
    step(app.press(&row));
    step(app.wait_for(&format!("{row} >> text:Blocked")));
    step(app.wait_outside(
        "channel block applied to the guide",
        Duration::from_secs(5),
        || installed.is_entered(),
    ));
    installed.release();
    step(app.back());
}

pub(crate) fn block_local_b(app: &mut crate::Headless) {
    block_row(app, 1);
}

/// Number entry: typing a blocked channel's number is refused with the
/// toast, and the app stays on the guide. Today `commit`
/// (`shell/input/number.rs:62-63`) ignores the refusal and still calls
/// `present_started(Watch)`, which enters full screen.
#[test]
fn a_typed_number_of_a_blocked_channel_stays_on_the_guide() {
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
    block_local_b(app);
    assert!(!video_full_screen(app), "the guide shows before the number");

    step(app.press_key("2"));
    step(app.wait_for("id:app-notice >> text:2"));
    // The entry's own timeout: the one app timer this waits on.
    step(app.run_for(Duration::from_millis(1_500)));
    step(app.wait_for(REFUSED));
    assert!(
        !video_full_screen(app),
        "a refused number must not enter full screen"
    );
    assert!(
        !app.screen().matches(BANNER).unwrap(),
        "a refused number must not show a playing banner"
    );
    assert_eq!(iptv_app::player_opens(0), 0, "nothing was opened");
}

/// Search: picking a blocked channel's live result is refused with the toast
/// and the search closes onto the guide, not full screen. Today the result's
/// `watch` hook (`root/search.rs:143-145`) calls `present_started(Watch)`
/// whether or not `play` started anything.
#[test]
fn a_search_result_for_a_blocked_channel_stays_on_the_guide() {
    let Some(home) = isolated!() else { return };
    let (mut fixture, _lifetime) = preview_fixture_with(home, |settings| {
        settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    });
    let app = &mut fixture.app;
    step(app.set_environment("desktop layout", |env| env.idiom = Idiom::Desktop));
    step(app.wait_for("id:guide-ui >> label:Local B"));
    block_local_b(app);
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
    step(app.wait_for(REFUSED));
    assert!(
        !video_full_screen(app),
        "a refused result must not enter full screen"
    );
    assert!(
        !app.screen().matches(BANNER).unwrap(),
        "a refused result must not show a playing banner"
    );
    assert_eq!(iptv_app::player_opens(0), 0, "nothing was opened");
}

/// Whether the guide's focus is on `name`.
fn focused(app: &crate::Headless, name: &str) -> bool {
    app.screen()
        .accessibility_state(&format!("id:guide-ui >> label:{name}"))
        .is_ok_and(|state| state.selected)
}

/// Last Channel: the previous channel was blocked after it was left. The
/// refusal shows the toast, and the guide stays on the channel that is
/// playing. Today `previous_channel` (`root/live_tune/selection.rs:204-212`)
/// calls `show_channel` before `play`, so the guide's focus has already
/// moved to the blocked channel when the refusal comes back.
#[test]
fn last_channel_to_a_blocked_channel_leaves_the_guide_where_it_was() {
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
    // Local A, then Local B, each by its channel number, then back to the guide.
    for (opened, (digit, name)) in [("1", "Local A"), ("2", "Local B")].into_iter().enumerate() {
        step(app.press_key(digit));
        step(app.wait_for("id:app-notice >> text:/^[12]$/"));
        step(app.run_for(Duration::from_millis(1_500)));
        step(app.wait_for(&format!("{BANNER} >> text:/{name}/")));
        // The banner names the channel at once; the player opens when the
        // store has authorized it (a slow store answers later).
        step(
            app.wait_outside(&format!("{name} opened"), Duration::from_secs(10), || {
                iptv_app::player_opens(0) == opened as u64 + 1
            }),
        );
        step(app.run_for(Duration::from_secs(10)));
        step(app.press_key("backspace"));
        step(app.wait_for("id:guide-ui >> label:Local B"));
        assert!(!video_full_screen(app), "{name}: back shows the guide");
    }
    assert_eq!(iptv_app::player_opens(0), 2, "A then B opened");
    assert!(
        focused(app, "Local B"),
        "the guide is on the playing channel"
    );
    block_row(app, 0);
    assert!(focused(app, "Local B"), "blocking does not move the guide");

    step(app.raw_key_tap("MediaTrackPrevious"));
    step(app.wait_for(REFUSED));
    assert_eq!(iptv_app::player_opens(0), 2, "nothing was opened");
    assert!(
        focused(app, "Local B"),
        "a refused Last Channel must not move the guide to the blocked channel"
    );
    assert!(!focused(app, "Local A"));
}

/// One catch-up channel whose programs are "Show <n>" (hours from the one on
/// air), two hours back "Recital Replay".
fn catch_up_guide(now: i64) -> String {
    use iptv_epg::format_xmltv_time;
    let mut xml = String::from(
        "<?xml version=\"1.0\"?><tv><channel id=\"one\"><display-name>One</display-name></channel>",
    );
    for k in -20i64..20 {
        let start = now - 25 * 60 + k * 3_600;
        let title = if k == -2 {
            "Recital Replay".into()
        } else {
            format!("Show {k}")
        };
        xml.push_str(&format!(
            "<programme channel=\"one\" start=\"{}\" stop=\"{}\"><title>{title}</title></programme>",
            format_xmltv_time(start),
            format_xmltv_time(start + 3_600),
        ));
    }
    xml + "</tv>"
}

/// Search, catch-up branch: replaying a past program of a blocked channel
/// is refused too. This branch only follows up once the start is admitted
/// (`tune_scoped`'s `admitted` callback), so it passes today; it pins that
/// the fix to the live branch does not regress it.
#[test]
fn a_replay_result_of_a_blocked_channel_stays_on_the_guide() {
    let Some(home) = isolated!() else { return };
    let data = crate::isolated::data_dir(home.path());
    std::fs::create_dir_all(&data).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let guide_path = home.path().join("guide.xml");
    std::fs::write(&guide_path, catch_up_guide(now)).unwrap();
    let playlist = format!(
        "#EXTM3U url-tvg=\"{}\"\n\
         #EXTINF:-1 tvg-id=\"one\" group-title=\"News\" catchup=\"shift\" catchup-days=\"1\",Test Channel One\nhttp://stream.example.test/one.m3u8\n",
        guide_path.display()
    );
    let config = EngineConfig {
        viewport: Size::new(px(1280.0), px(720.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    let mut app = crate::Headless::start_controlled(config).unwrap();
    app.on_pick(move |_| {
        vec![PickedFile::new(
            "synthetic.m3u",
            "audio/x-mpegurl",
            ImageData::new(playlist.as_bytes().to_vec()),
        )]
    });
    let app = &mut app;
    step(app.wait_for("id:wizard-welcome"));
    step(app.press("id:wizard-welcome-add"));
    step(app.press("id:wizard-source-type"));
    step(app.wait_for("text:Playlist file"));
    step(app.press("text:Playlist file"));
    step(app.wait_for("text:Choose a file…"));
    step(app.press("text:Choose a file…"));
    step(app.wait_for("text:synthetic.m3u"));
    step(app.press("text:Add playlist"));
    step(app.wait_for_import("text:Playlist added"));
    step(app.press("text:Watch"));
    step(app.wait_for_within("text:Show 0", Duration::from_secs(20)));
    step(app.set_environment("desktop layout", |env| env.idiom = Idiom::Desktop));
    block_row(app, 0);
    assert_eq!(iptv_app::player_opens(0), 0, "autoplay is off");

    let field = "id:search-field";
    step(app.press_key("mod+f"));
    step(app.wait_for(field));
    step(app.type_text(field, "Recital"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for("text:Earlier · ↺ replay"));
    step(app.back());
    for _ in 0..3 {
        step(app.press_key("down"));
    }
    step(app.press_key("enter"));
    step(app.wait_for(REFUSED));
    assert!(
        !video_full_screen(app),
        "a refused replay must not enter full screen"
    );
    assert!(
        !app.screen().matches("id:player-card").unwrap(),
        "a refused replay must not show the replay card"
    );
    assert_eq!(iptv_app::player_opens(0), 0, "nothing was opened");
}
