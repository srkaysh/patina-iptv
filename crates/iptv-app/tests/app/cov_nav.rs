//! The app driven by keys alone, run headless: a desktop keyboard in the
//! guide (arrows, Page Up/Down, Ch+/Ch-, Tab, Menu, Info), the search
//! screen (typing, digits, the tabs, a live result, an upcoming one's
//! details, a past one replayed, the recent searches, and the screen
//! coming back after watching, also with the retired
//! `search.stay_on_search` stored off), the player's
//! channel list over and beside the video (its groups column, paging,
//! zapping, an empty Favorites list), and multiview on a TV (the arrows
//! between tiles, its menu's Add screen, Change channel, Enlarge, Full
//! screen and back, Remove; Back leaving to the active tile, a zap or the
//! guide ending a detour, the key hint timing out).
//!
//! Synthetic data only: a four-channel playlist picked from a file, its
//! guide a local XMLTV file around now.

use crate::AppHeadlessExt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::headless::Headless;
use iptv_epg::format_xmltv_time;
use iptv_settings::{Settings, Value};
use nsh_core::picker::PickedFile;
use nsh_core::platform::Idiom;
use nsh_core::{ImageData, Size, element::Root, prelude::*};
use nsh_engine::EngineConfig;

const IMPORT: Duration = Duration::from_secs(20);
const WAIT: Duration = Duration::from_secs(3);
const SLOT: i64 = 3600;
const FIELD: &str = "id:search-field";
const TILE: &str = "id:multiview-tile";
const MENU: &str = "id:multiview-menu";
/// A program's channel and times, as the details popover (and a search
/// result) shows them.
// A time on another local day carries its weekday and date ("Thu 12 · 00:22"):
// late in the evening the program two hours on ends, or starts, tomorrow.
const TIMES: &str = "text:/^Test Channel One · ([A-Z][a-z]{2} [0-9]{1,2} · )?[0-9:]+ [AP]M–([A-Z][a-z]{2} [0-9]{1,2} · )?[0-9:]+ [AP]M$/";

/// How many lines of channel one's program times show: the details
/// popover adds one (it stays mounted, empty, while closed).
fn times(app: &Headless) -> usize {
    app.screen().count(TIMES).unwrap()
}

/// Waits until `n` such lines show.
fn wait_times(app: &mut Headless, n: usize) {
    step(
        app.wait_until(&format!("{n} time lines"), Duration::from_secs(3), |s| {
            s.count(TIMES) == Ok(n)
        }),
    );
}

/// Channel one's programs are "Show <n>" and channel two's "Other <n>",
/// `n` counting hours from the one on air (0), with a few named ones:
/// on now "Morning Talk" and "Other Now", two hours back "Recital
/// Replay" (channel one replays a day) and "Old Concert" (channel two
/// replays nothing), two hours on "Gala Evening".
fn guide(now: i64) -> String {
    let mut xml = String::from("<?xml version=\"1.0\"?><tv>");
    for (id, name) in [("one", "One"), ("two", "Two")] {
        xml.push_str(&format!(
            "<channel id=\"{id}\"><display-name>{name}</display-name></channel>"
        ));
    }
    for k in -20i64..20 {
        let start = now - 25 * 60 + k * SLOT;
        for (channel, title) in [("one", one(k)), ("two", two(k))] {
            xml.push_str(&format!(
                "<programme channel=\"{channel}\" start=\"{}\" stop=\"{}\"><title>{title}</title></programme>",
                format_xmltv_time(start),
                format_xmltv_time(start + SLOT),
            ));
        }
    }
    xml + "</tv>"
}

fn one(k: i64) -> String {
    match k {
        0 => "Morning Talk".into(),
        -2 => "Recital Replay".into(),
        2 => "Gala Evening".into(),
        _ => format!("Show {k}"),
    }
}

fn two(k: i64) -> String {
    match k {
        0 => "Other Now".into(),
        -2 => "Old Concert".into(),
        _ => format!("Other {k}"),
    }
}

fn playlist(guide: &str) -> String {
    format!(
        "#EXTM3U url-tvg=\"{guide}\"\n\
         #EXTINF:-1 tvg-id=\"one\" group-title=\"News\" catchup=\"shift\" catchup-days=\"1\",Test Channel One\nhttp://stream.example.test/one.m3u8\n\
         #EXTINF:-1 tvg-id=\"two\" group-title=\"News\",Test Channel Two\nhttp://stream.example.test/two.m3u8\n\
         #EXTINF:-1 tvg-id=\"three\" group-title=\"Sport\",Test Channel Three\nhttp://stream.example.test/three.m3u8\n\
         #EXTINF:-1 tvg-id=\"four\" group-title=\"Sport\",Test Channel Four\nhttp://stream.example.test/four.m3u8\n"
    )
}

/// Whether `title` has the focus: the header repeats it over its cell.
fn focused(app: &Headless, title: &str) -> bool {
    app.screen().texts().iter().filter(|t| **t == title).count() >= 2
}

fn step(r: Result<(), String>) {
    r.unwrap_or_else(|e| panic!("{e}"));
}

fn gone(app: &mut Headless, selector: &str) {
    step(app.wait_for_gone(selector, Duration::from_secs(3)));
}

/// Back until the search screen closes (the first may only take the
/// keyboard down).
fn close_search(app: &mut Headless) {
    for _ in 0..3 {
        if !app.screen().matches(FIELD).unwrap() {
            break;
        }
        step(app.back());
    }
    gone(app, FIELD);
}

/// Waits until `title` has the focus.
pub(super) fn wait_focused(app: &mut Headless, title: &str) {
    let t = title.to_owned();
    step(
        app.wait_until(&format!("{title} focused"), Duration::from_secs(3), |s| {
            s.texts().iter().filter(|x| **x == t).count() >= 2
        }),
    );
}

#[test]
fn keys_drive_the_guide_search_the_channel_list_and_multiview() {
    let Some(home) = isolated!() else { return };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let guide_path = home.path().join("guide.xml");
    std::fs::write(&guide_path, guide(now)).unwrap();
    let playlist = playlist(&guide_path.display().to_string());
    // Search comes back after watching a result.
    let mut settings = Settings::new();
    // Multiview's four tiles each take a stream (#482: Automatic gives the
    // synthetic M3U playlist two).
    settings
        .set("playlists.max_connections", Value::Int(4))
        .unwrap();
    // These journeys exercise the two-step preview and list interaction;
    // dedicated personalization tests cover the default close/delay policy.
    settings
        .set("guide.stay_on_guide", Value::Bool(true))
        .unwrap();
    settings
        .set("guide.stay_on_list", Value::Bool(true))
        .unwrap();
    settings.set("guide.switch_delay", Value::ms(0)).unwrap();
    // Retired (#282): a stored "off" no longer closes search after a result.
    settings
        .set("search.stay_on_search", Value::Bool(false))
        .unwrap();
    let data = home.data_dir();
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), settings.to_json_string()).unwrap();

    let config = EngineConfig {
        viewport: Size::new(px(1280.0), px(720.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    let mut app = Headless::start_controlled(config).unwrap();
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
    step(app.wait_for("text:synthetic.m3u"));
    step(app.press("text:Add playlist"));
    step(app.wait_for_import("text:Playlist added"));
    step(app.press("text:Watch"));
    step(app.wait_for_within("text:Morning Talk", IMPORT));

    guide_keys(&mut app);
    search_keys(&mut app);
    channel_list_keys(&mut app);
    multiview_keys(&mut app);
}

/// The guide by keyboard: the first key after the pointer starts from a
/// row on screen; arrows, pages, Ch+/Ch-, Info and Menu.
fn guide_keys(app: &mut Headless) {
    // Down from channel one: channel two's program on now.
    step(app.press_key("down"));
    wait_focused(app, "Other Now");
    // Page Down: by the rows on screen, at most to the last channel;
    // Page Up back to the top.
    step(app.press_key("pagedown"));
    step(
        app.wait_until("off channel two", Duration::from_secs(3), |s| {
            s.texts().iter().filter(|x| **x == "Other Now").count() < 2
        }),
    );
    step(app.press_key("pageup"));
    wait_focused(app, "Morning Talk");
    // Ch- / Ch+ page the guide's rows too.
    step(app.press_key("-"));
    step(app.press_key("="));
    wait_focused(app, "Morning Talk");
    // Info is not the guide's: nothing changes.
    step(app.press_key("i"));
    assert!(focused(app, "Morning Talk"));
    // OK on a future program opens its details with a recording action.
    step(app.press_key("right"));
    wait_focused(app, "Show 1");
    step(app.press_key("enter"));
    step(app.wait_for_within("text:Record", Duration::from_secs(60)));
    assert!(focused(app, "Show 1") && app.shows("Nothing playing"));
    step(app.wait_for("text:Record"));
    step(app.back());
    step(app.press_key("home"));
    wait_focused(app, "Morning Talk");
    // More options reaches the full program menu; Menu closes it.
    crate::personalization::open_program_menu_with_keys(app);
    step(app.wait_for("text:Details"));
    step(app.press_key("down"));
    step(app.press_key("up"));
    step(app.press_key("m"));
    gone(app, "text:Details");
    // The full menu, then OK on its first item: the search screen.
    crate::personalization::open_program_menu_with_keys(app);
    step(app.wait_for("text:Details"));
    step(app.press_key("enter"));
    step(app.wait_for(FIELD));
    gone(app, "text:Details");
    close_search(app);
    // Its Details (tapped): the popover, which Menu closes; Back too.
    crate::personalization::open_program_menu_with_keys(app);
    step(app.wait_for("text:Details"));
    step(app.press("text:Details"));
    wait_times(app, 1);
    step(app.press_key("down"));
    step(app.press_key("m"));
    wait_times(app, 0);
    crate::personalization::open_program_menu_with_keys(app);
    step(app.wait_for("text:Details"));
    step(app.press("text:Details"));
    wait_times(app, 1);
    step(app.press_key("backspace"));
    wait_times(app, 0);
    wait_focused(app, "Morning Talk");
    // G (the guide key) keeps the guide.
    step(app.press_key("g"));
    wait_focused(app, "Morning Talk");

    // Tab: the groups; Menu there adds a playlist (Back closes the wizard).
    step(app.press_key("tab"));
    step(app.press_key("m"));
    step(app.wait_for("id:wizard-form"));
    step(app.back());
    gone(app, "id:wizard-form");
    // Down: the News group shows; OK takes it, with the keys' hint card,
    // which goes by itself (6 s): then Back goes to the groups at once,
    // Back again to the rail on TV, Up to Search, OK searches.
    const GUIDE_HINT: &str = "text:◀  ·  earlier programs, then groups";
    step(app.press_key("down"));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for("role:grid[News]"));
    step(app.press_key("enter"));
    step(app.wait_until("guide hint shown", WAIT, |s| {
        s.view_style(GUIDE_HINT)
            .ok()
            .flatten()
            .is_some_and(|st| st.effective_opacity > 0.0)
    }));
    step(app.run_for(Duration::from_secs(6)));
    step(app.wait_until("guide hint dismissed", WAIT, |s| {
        s.view_style(GUIDE_HINT)
            .ok()
            .flatten()
            .is_some_and(|st| st.effective_opacity == 0.0)
    }));
    step(app.press_key("backspace"));
    step(app.press_key("backspace"));
    // The rail (on TV): Menu does nothing there; Up to Search, OK opens it
    // (were the hint still up, the focus would be in the groups and Up
    // would show All channels).
    step(app.press_key("m"));
    step(app.press_key("up"));
    step(app.press_key("enter"));
    step(app.wait_for(FIELD));
    close_search(app);
    assert!(app.screen().matches("role:grid[News]").unwrap());
    // From Search down past TV: with only an M3U playlist, which never
    // carries movies or shows, Movies and Shows are not offered;
    // Recordings and Settings follow (the playlists are in the settings).
    const SETTINGS: &str = "text:▲▼ page   ▶ OK its settings   Back close";
    const PLAYLIST_ROW: &str = "text:▲▼ move   ◀▶ playlist controls   OK select   Back pages";
    assert!(
        !app.screen()
            .matches("id:navigation-rail >> label:Movies")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("id:navigation-rail >> label:Shows")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("id:navigation-rail >> label:Playlists")
            .unwrap()
    );
    step(app.press_key("up"));
    step(app.press_key("up"));
    step(app.press_key("down")); // Live TV
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for("id:recordings-screen"));
    step(app.back());
    gone(app, "id:recordings-screen");
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for(SETTINGS));
    // Its Playlists page: the playlist's row first; Menu opens its actions
    // (their rows the kit's), Back closes them, then the rows, the screen.
    step(app.press_key("down"));
    step(app.press_key("right"));
    step(app.wait_for(PLAYLIST_ROW));
    const ACTIONS: &str = "id:playlist-menu-panel >> text:Hide";
    step(app.press_key("m"));
    step(app.wait_for(ACTIONS));
    step(app.wait_for("id:playlist-menu-panel >> text:Delete"));
    step(app.press_key("down"));
    step(app.back());
    gone(app, ACTIONS);
    step(app.wait_for(PLAYLIST_ROW));
    step(app.back());
    step(app.wait_for(SETTINGS));
    step(app.press_key("up"));
    step(app.back());
    gone(app, SETTINGS);
    // Up to TV, OK: the groups; Up shows All channels, OK takes it (the
    // hint again, which the next key but Back dismisses).
    for _ in 0..2 {
        step(app.press_key("up"));
    }
    step(app.press_key("enter"));
    step(app.press_key("up"));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for("role:grid[All channels]"));
    step(app.press_key("enter"));
    step(app.press_key("right"));
    step(app.press_key("home"));
    step(app.press_key("pageup"));
    wait_focused(app, "Morning Talk");

    // The menu's Manage favorites: the editor takes the keys. OK adds the
    // focused channel, OK again removes it; Left preserves favorites;
    // Right adds all, and explicit confirmed removal clears them; Back closes.
    const EDITOR_ONE: &str = "id:favorites-editor >> text:Favorites · All channels · 1 of 4";
    const EDITOR_NONE: &str = "id:favorites-editor >> text:Favorites · All channels · 0 of 4";
    const EDITOR_ALL: &str = "id:favorites-editor >> text:Favorites · All channels · 4 of 4";
    crate::personalization::open_program_menu_with_keys(app);
    step(app.wait_for("text:Manage favorites…"));
    step(app.press("text:Manage favorites…"));
    step(app.press_key("down"));
    step(app.press_key("up"));
    step(app.press_key("enter"));
    step(app.wait_for(EDITOR_ONE));
    step(app.press_key("enter"));
    step(app.wait_for(EDITOR_NONE));
    step(app.press_key("left"));
    step(app.press_key("right"));
    step(app.wait_for(EDITOR_ALL));
    step(app.press_key("left"));
    step(app.wait_for(EDITOR_ALL));
    step(app.press_key("up"));
    step(app.press_key("right"));
    step(app.press_key("enter"));
    step(app.wait_for("id:favorites-clear-confirmation"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    gone(app, "id:favorites-clear-confirmation");
    step(app.wait_for(EDITOR_NONE));
    step(app.press_key("backspace"));
    wait_focused(app, "Morning Talk");
}

/// Search by keys: watching a result keeps the screen, which comes back
/// when full screen is left (whatever `search.stay_on_search` stored).
fn search_keys(app: &mut Headless) {
    step(app.press_key("/"));
    step(app.wait_for(FIELD));
    step(app.wait_for("text:No recent searches yet"));
    // An upcoming program (the only result: its tab shows): Back takes
    // the keyboard down, Down to the tabs, Right (no other tab with
    // results), Down past the filter row to it, OK: its details.
    step(app.type_text(FIELD, "Gala"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for("text:/^Programs · 1$/"));
    step(app.back());
    step(app.press_key("down"));
    step(app.press_key("right"));
    step(app.press_key("down"));
    step(app.press_key("down"));
    assert_eq!(times(app), 1, "the result's line");
    step(app.press_key("enter"));
    wait_times(app, 2);
    step(app.press_key("backspace"));
    wait_times(app, 1);
    assert!(app.screen().matches(FIELD).unwrap(), "search stays");
    // A digit pressed on a result goes into the query: nothing found.
    step(app.press_key("1"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for("text:Nothing found for “Gala1”"));
    // A past program with replay: played from its start, full screen;
    // leaving full screen brings the screen back with its query.
    step(app.clear(FIELD));
    step(app.type_text(FIELD, "Recital"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for("text:Earlier · ↺ replay"));
    step(app.back());
    step(app.press_key("down"));
    step(app.press_key("down"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    gone(app, FIELD);
    step(app.press_key("o"));
    step(app.wait_for(FIELD));
    step(app.wait_for("text:Recital Replay"));
    // Finished programs without replay are a filter in the results (#282):
    // nothing found, then Down to the filter row and OK lists the concert;
    // OK again leaves them out.
    step(app.clear(FIELD));
    step(app.type_text(FIELD, "Old Concert"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for("text:Nothing found for “Old Concert”"));
    step(app.back());
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for("text:/^Programs · 1$/"));
    assert_eq!(
        app.screen()
            .accessibility_state("id:search-filter-past")
            .unwrap()
            .checked,
        Some(nsh_core::Checked::True)
    );
    step(app.press_key("enter"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for("text:Nothing found for “Old Concert”"));
    // A channel by its number (programs match it too; the programs'
    // tab stays chosen): Right and Left switch the tabs; the channel plays
    // live. Search over the video brings the waiting screen back at once.
    step(app.clear(FIELD));
    step(app.type_text(FIELD, "3"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for("text:/^Channels · 1$/"));
    step(app.wait_for("text:Show 3"));
    step(app.back());
    step(app.press_key("down"));
    step(app.press_key("right"));
    step(app.wait_for("text:3   Test Channel Three"));
    step(app.press_key("left"));
    step(app.wait_for("text:Show 3"));
    step(app.press_key("right"));
    step(app.wait_for("text:3   Test Channel Three"));
    step(app.press_key("down"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    gone(app, FIELD);
    step(app.press_key("/"));
    step(app.wait_for("text:3   Test Channel Three"));
    step(app.wait_for("text:Playing"));
    // Back: the focus to the field, then the screen closes; the searches
    // are kept (`search_history.rs` picks them again).
    close_search(app);
    step(app.press_key("/"));
    step(app.wait_for("text:Recent searches"));
    step(app.wait_for("text:Recital"));
    step(app.press("text:Close"));
    gone(app, FIELD);
}

/// The channel list over full-screen video, by keys.
fn channel_list_keys(app: &mut Headless) {
    const HEAD: &str = "text:◂  All channels";
    // Channel one plays; F: full screen; Left: the list over the video,
    // on the playing channel.
    step(app.press_key("home"));
    step(app.press_key("pageup"));
    wait_focused(app, "Morning Talk");
    step(app.press_key("enter"));
    step(app.wait_for("text:/Test Channel One  ▶$/"));
    step(app.press_key("f"));
    step(app.press_key("left"));
    wait_list(app, true);
    assert!(
        lit(app.screen(), "1  Test Channel One  ▶"),
        "on the playing row"
    );
    // The pages (clamped), Down: OK on channel two plays it; the list stays.
    step(app.press_key("pagedown"));
    step(app.wait_until("the last row", WAIT, |s| lit(s, "4  Test Channel Four")));
    step(app.press_key("pageup"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for("text:2  Test Channel Two  ▶"));
    assert!(list_open(app.screen()));
    // Ch− zaps back to channel one, the list following.
    step(app.press_key("-"));
    step(app.wait_until("following", WAIT, |s| lit(s, "1  Test Channel One  ▶")));
    // Space pauses and plays.
    step(app.press_key("space"));
    step(app.press_key("space"));
    // OK on the playing channel closes the list.
    step(app.press_key("enter"));
    wait_list(app, false);

    // Left again, Left: the groups beside it, the heading without its ◂.
    step(app.press_key("left"));
    wait_list(app, true);
    step(app.press_key("left"));
    gone(app, HEAD);
    step(app.wait_until("All channels", WAIT, |s| lit(s, "All channels")));
    // Up twice: Recently watched, then Favorites, empty; Right cannot
    // enter an empty list.
    step(app.press_key("up"));
    step(app.wait_until("recent", WAIT, |s| lit(s, "Recently watched")));
    step(app.press_key("up"));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for("text:No favorites yet"));
    step(app.press_key("right"));
    assert!(lit(app.screen(), "Favorites"), "still in the groups");
    // Down to the News group (entry 3); OK enters it.
    for _ in 0..3 {
        step(app.press_key("down"));
    }
    step(app.wait_until("news", WAIT, |s| lit(s, "News")));
    step(app.press_key("enter"));
    step(app.wait_for("text:◂  News"));
    step(app.wait_until("in the list", WAIT, |s| {
        lit(s, "1  Test Channel One  ▶") || lit(s, "2  Test Channel Two")
    }));
    // Back closes the list.
    step(app.press_key("backspace"));
    wait_list(app, false);
    // All channels again, from its groups.
    step(app.press_key("left"));
    step(app.press_key("left"));
    step(app.press_key("up"));
    step(app.press_key("enter"));
    step(app.wait_for(HEAD));
    step(app.press_key("backspace"));
    wait_list(app, false);

    // Shift + Left (Long Left): the list beside the video, shrunk to a
    // preview, with the focused channel's program under it.
    step(app.press_key("shift+left"));
    wait_list(app, true);
    step(app.wait_for("text:1  Test Channel One"));
    // Leaving full screen closes it.
    step(app.press_key("o"));
    wait_list(app, false);
    step(app.press_key("f"));

    // Shift + Right (Long Right): the history chooser, which takes the
    // keys; Menu closes it; OK picks its focused channel and closes it.
    // (Its rows: the channels, indented where a choice has its ✓.)
    let open = |open: bool| {
        move |s: &nsh_testing::Screen| {
            s.texts()
                .iter()
                .any(|t| t.starts_with("    ") && t.contains("Test Channel"))
                == open
        }
    };
    step(app.press_key("shift+right"));
    step(app.wait_until("the history", WAIT, open(true)));
    step(app.press_key("down"));
    step(app.press_key("up"));
    step(app.press_key("m"));
    step(app.wait_until("closed", WAIT, open(false)));
    step(app.press_key("shift+right"));
    step(app.wait_until("the history", WAIT, open(true)));
    step(app.press_key("enter"));
    step(app.wait_until("picked", WAIT, open(false)));
}

/// Whether the channel list's row or groups entry `text` shows in the
/// focus pill's dark color.
fn lit(screen: &nsh_testing::Screen, text: &str) -> bool {
    let dark = nsh_core::Color((iptv_app::theme::FOCUSED_TEXT << 8) | 0xff);
    [
        "id:channel-list",
        "id:channel-list-groups",
        "id:multiview-picker",
    ]
    .iter()
    .any(|scope| {
        screen
            .span_style(&format!("{scope} >> text:{text}"))
            .is_ok_and(|s| s.color == dark)
    })
}

/// Whether the channel list shows: one of its rows or entries has the
/// focus pill (the layer stays mounted, unseen, while closed).
fn list_open(screen: &nsh_testing::Screen) -> bool {
    if screen.matches("id:multiview-picker").unwrap_or(false) {
        return true;
    }
    let entries = [
        "Favorites",
        "Recently watched",
        "All channels",
        "News",
        "Sport",
    ];
    screen
        .texts()
        .iter()
        .filter(|t| t.contains("  Test Channel") || entries.contains(t))
        .any(|t| lit(screen, t))
}

fn wait_list(app: &mut Headless, open: bool) {
    step(
        app.wait_until(&format!("the list open: {open}"), WAIT, |s| {
            list_open(s) == open
        }),
    );
}

/// The text of a tile's channel line.
fn tile_channel(name: &str) -> String {
    format!("{TILE} >> text:/{name}$/")
}

/// The open tile menu's labels, top to bottom.
fn menu_labels(app: &Headless) -> Vec<String> {
    app.panel_texts("multiview-menu")
}

/// Opens the active tile's menu and chooses `label` by keys.
fn choose(app: &mut Headless, label: &str) {
    step(app.press_key("enter"));
    step(app.wait_for(MENU));
    let at = menu_labels(app)
        .iter()
        .position(|l| l == label)
        .unwrap_or_else(|| panic!("{label} in {:?}", menu_labels(app)));
    for _ in 0..at {
        step(app.press_key("down"));
    }
    step(app.press_key("enter"));
    gone(app, MENU);
}

/// Multiview on a TV, by keys.
fn multiview_keys(app: &mut Headless) {
    const HINT: &str = "text:OK: menu · Back: full screen";
    step(app.set_environment("a TV", |e| e.idiom = Idiom::Tv));
    step(app.set_viewport(Size::new(px(960.0), px(540.0))));
    // A TV has no play bar: a tap on the video shows the info card, a
    // second hides it.
    // (A first tap may only hide what the last pick showed.)
    step(app.press("label:Video"));
    if app
        .wait_for_within("id:player-card", Duration::from_secs(1))
        .is_err()
    {
        step(app.press("label:Video"));
        step(app.wait_for("id:player-card"));
    }
    step(app.press("label:Video"));
    gone(app, "id:player-card");
    // Identify the persistent main player before the extra tiles mount.
    let player = crate::vod_library::player(app);
    // Multiview from the play bar Menu opens (the legacy strip under it
    // takes no press there): channel one the first tile, the list
    // picking the next.
    step(app.press_key("m"));
    step(app.wait_for("text:Multiview"));
    step(app.play_bar_option("Multiview"));
    step(app.wait_for(TILE));
    // (The tap left the keys' pill off: the first key brings it back.)
    step(app.press_key("down"));
    step(app.wait_until("picking two", WAIT, |s| lit(s, "2  Test Channel Two")));
    step(app.press_key("enter"));
    step(app.wait_for(&tile_channel("Test Channel Two")));
    assert_eq!(app.screen().count(TILE).unwrap(), 2);
    wait_list(app, false);
    // The key hint, which goes by itself (5 s).
    step(app.wait_for(HINT));
    step(app.run_for(Duration::from_secs(5)));
    gone(app, HINT);

    // Menu (the key) opens the tile's menu too; Back closes it.
    step(app.press_key("m"));
    step(app.wait_for(MENU));
    step(app.press_key("backspace"));
    gone(app, MENU);
    assert_eq!(app.screen().count(TILE).unwrap(), 2);

    // Add screen: the list again, from the active tile's channel (two);
    // channel three the third tile.
    choose(app, "Add screen");
    wait_list(app, true);
    assert!(lit(app.screen(), "2  Test Channel Two"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for(&tile_channel("Test Channel Three")));
    // Enlarge, then Reduce.
    choose(app, "Enlarge screen");
    step(app.press_key("enter"));
    step(app.wait_for(&format!("{MENU} >> text:Reduce screen")));
    step(app.press_key("backspace"));
    gone(app, MENU);
    choose(app, "Reduce screen");
    // Change channel: channel three's tile becomes channel four's.
    step(
        app.wait_outside("tile three's source is published", WAIT, || {
            iptv_app::player_has_source(2)
        }),
    );
    let close = iptv_runtime::boundary_delay::hold_next("playback_retirement", "close");
    choose(app, "Change channel");
    wait_list(app, true);
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for(&tile_channel("Test Channel Four")));
    gone(app, &tile_channel("Test Channel Three"));
    // Pick the fourth tile while the replaced input is still closing.
    step(app.wait_outside("the replaced relay is closing", WAIT, || close.is_entered()));
    choose(app, "Add screen");
    wait_list(app, true);
    step(app.press_key("up"));
    step(app.press_key("enter"));
    close.release();
    step(app.wait_for(&tile_channel("Test Channel Three")));
    assert_eq!(app.screen().count(TILE).unwrap(), 4);
    step(app.press_key("enter"));
    step(app.wait_for(MENU));
    let labels = menu_labels(app);
    assert!(!labels.iter().any(|l| l == "Add screen"), "{labels:?}");
    step(app.press_key("backspace"));
    gone(app, MENU);
    // The arrows walk the two by two grid.
    for key in ["up", "left", "down", "right"] {
        step(app.press_key(key));
    }

    // All four sources are live at the provider limit before the detour swaps surfaces.
    step(
        app.wait_outside("all four tile sources are published", WAIT, || {
            (0..4).all(iptv_app::player_has_source)
        }),
    );
    let swapped = iptv_runtime::boundary_delay::hold_next("playback_retirement", "close");
    choose(app, "Full screen");
    gone(app, TILE);
    step(app.wait_outside("the swapped relay is closing", WAIT, || {
        swapped.is_entered()
    }));
    step(app.press_key("backspace"));
    step(app.wait_for(TILE));
    for channel in ["One", "Two", "Three", "Four"] {
        step(app.wait_for(&tile_channel(&format!("Test Channel {channel}"))));
    }
    swapped.release();
    assert_eq!(app.screen().count(TILE).unwrap(), 4);
    // Remove screen: three left.
    choose(app, "Remove screen");
    step(app.wait_until("three tiles", Duration::from_secs(3), |s| {
        s.count(TILE) == Ok(3)
    }));
    // The grid disappears before the full-screen source is published.
    // Wait for channel four itself so its open cannot count as the zap.
    let source = record_main_source(app, player);
    choose(app, "Full screen");
    gone(app, TILE);
    source.wait(app, "channel four on the main player", WAIT, |source| {
        source["url"] == "http://stream.example.test/four.m3u8"
    });
    step(app.press_key("-"));
    source.wait(
        app,
        "zap to channel three ended multiview",
        WAIT,
        |source| {
            source["url"] == "http://stream.example.test/three.m3u8"
                && (1..4).all(|surface| !iptv_app::player_has_source(surface))
        },
    );
    step(app.press_key("m"));
    step(app.wait_for("text:Multiview"));
    assert!(!app.screen().matches("text:Back to multiview").unwrap());

    // Again from the bar; Back on the grid leaves to the active tile.
    step(app.play_bar_option("Multiview"));
    step(app.wait_for(TILE));
    step(app.press_key("up"));
    wait_list(app, true);
    step(app.press_key("backspace"));
    wait_list(app, false);
    assert_eq!(app.screen().count(TILE).unwrap(), 1);
    step(app.press_key("backspace"));
    gone(app, TILE);
    // Leaving full screen from the grid (O) keeps its tile playing.
    step(app.press_key("m"));
    step(app.wait_for("text:Multiview"));
    step(app.play_bar_option("Multiview"));
    step(app.wait_for(TILE));
    step(app.press_key("up"));
    step(app.press_key("backspace"));
    wait_list(app, false);
    step(app.press_key("o"));
    gone(app, TILE);
    step(app.press_key("f"));
    // Stop works with the picker open and closes both it and Multiview.
    step(app.press_key("m"));
    step(app.wait_for("text:Multiview"));
    step(app.play_bar_option("Multiview"));
    step(app.wait_for(TILE));
    step(app.press_key("up"));
    wait_list(app, true);
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    gone(app, TILE);
    wait_list(app, false);
    step(app.wait_for("text:Nothing playing"));
}

fn record_main_source(
    app: &mut Headless,
    player: nsh_core::NodeId,
) -> crate::recorded::Recorded<serde_json::Value> {
    let source = crate::recorded::Recorded::<serde_json::Value>::default();
    let observed = source.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let nsh_core::MountItem::ComponentProps { id, props } = item
                && *id == player
                && let Some((_, value)) = props.iter().find(|(name, _)| name.as_ref() == "source")
            {
                observed.record(|source| {
                    *source = value
                        .as_ref()
                        .map(crate::support::upstream_source)
                        .unwrap_or_default();
                });
            }
        }
    });
    source
}
