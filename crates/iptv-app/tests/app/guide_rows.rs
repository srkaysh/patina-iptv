//! What a channel's row and name line show (#773):
//!
//! - With **Channel numbers** off (`guide.show_channel_numbers`), no line
//!   that names a channel carries its number: the guide, the banner over
//!   the video, the info card, the channel list, the History chooser and
//!   search.
//! - Every list marks its favorites with a star, Favorites included.
//! - **The guide opens on** (`channels.playlist_opens`) Favorites opens
//!   the guide there when the playlist has favorites (on the combined
//!   guide, also when another playlist brings them a moment later), and on
//!   All channels when it has none. By default it opens on All channels.
use crate::AppHeadlessExt;
use crate::headless::{Headless, KeyPhase};
use crate::isolated::Home;
use iptv_providers::{
    SecretUrl,
    model::{M3uSourceConfig, Source, SourceConfig},
};
use iptv_runtime::boundary_delay::{self, BoundaryHold};
use iptv_settings::{Settings, Value};
use iptv_store_sqlite::SourcePolicy;
use nsh_core::platform::{Idiom, Os};
use nsh_core::{Size, element::Root, prelude::px};
use nsh_engine::EngineConfig;
use nsh_tv::RemoteKey;
use std::time::Duration;

const M3U: &str = "#EXTM3U\n\
                   #EXTINF:-1 group-title=\"News\",Local A\n\
                   http://example.test/a\n\
                   #EXTINF:-1 group-title=\"News\",Local B\n\
                   http://example.test/b\n\
                   #EXTINF:-1 group-title=\"Sport\",Local C\n\
                   http://example.test/c\n";

/// Any line that starts with a channel number before a name.
const NUMBERED: &str = "text:/^ *[0-9]+ +(★ )?Local/";

#[track_caller]
fn step(result: Result<(), String>) {
    if let Err(error) = result {
        panic!("{error}");
    }
}

/// Starts the app on the generated playlist with `settings` stored and
/// the channels at `favorites` (0 is Local A) as its favorites.
fn launch(home: &Home, settings: &[(&str, Value)], favorites: &[usize]) -> Headless {
    launch_playlist(home, settings, favorites, M3U)
}

fn launch_playlist(
    home: &Home,
    settings: &[(&str, Value)],
    favorites: &[usize],
    body: &str,
) -> Headless {
    let dir = crate::isolated::data_dir(home.path());
    std::fs::create_dir_all(&dir).unwrap();
    let mut stored = Settings::new();
    stored
        .set("general.resume_last_channel", Value::Bool(false))
        .unwrap();
    for (key, value) in settings {
        stored.set(key, value.clone()).unwrap();
    }
    std::fs::write(dir.join("settings.json"), stored.to_json_string()).unwrap();
    let playlist = home.path().join("synthetic.m3u");
    std::fs::write(&playlist, body).unwrap();
    let mut store = crate::isolated::open_database(dir.join("iptv.sqlite")).unwrap();
    let source = store
        .add_source(&Source {
            name: "Synthetic rows".into(),
            config: SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new(playlist.to_string_lossy()),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        })
        .unwrap();
    let m = iptv_providers::m3u::parse_m3u(body);
    store
        .replace_catalog(source, &m.groups, &m.channels.items, &[], &[])
        .unwrap();
    store
        .set_source_policy(
            source,
            SourcePolicy {
                refresh_on_start: false,
                ..Default::default()
            },
        )
        .unwrap();
    for &channel in favorites {
        store
            .set_favorite(source, &m.channels.items[channel].id, true)
            .unwrap();
    }
    store.set_active_source(source).unwrap();
    drop(store);
    let mut app = crate::cov_data::start();
    // A row of whichever list the guide opens on.
    step(app.wait_for_within(
        "id:guide-row >> text:/Local [ABC]$/",
        Duration::from_secs(20),
    ));
    app
}

fn opens_on_favorites() -> (&'static str, Value) {
    ("channels.playlist_opens", Value::choice("favorites"))
}

#[test]
fn hidden_channel_numbers_stay_hidden_over_the_video() {
    let Some(home) = isolated!() else { return };
    let mut app = launch(
        &home,
        &[("guide.show_channel_numbers", Value::Bool(false))],
        &[],
    );
    step(app.open_guide_groups());
    step(app.press_key("right"));
    // Choose to preview, choose again to watch full screen.
    step(app.press_key("enter"));
    step(app.run_for(Duration::from_millis(500)));
    step(app.wait_outside(
        "Local A plays in the preview",
        Duration::from_secs(5),
        || iptv_app::player_has_source(0),
    ));
    step(app.press_key("enter"));
    step(app.wait_for("id:player-banner >> text:Local A"));
    assert!(!app.screen().matches(NUMBERED).unwrap(), "the banner");
    // Another channel, so that the History lists two.
    step(app.press_key("down"));
    // A zap commits once the switch delay passes.
    step(app.run_for(Duration::from_secs(2)));
    step(app.wait_for("id:player-banner >> text:/^Local [BC]$/"));
    assert!(!app.screen().matches(NUMBERED).unwrap(), "the banner");
    // The History chooser (Long Right on a remote).
    step(app.press_key("shift+right"));
    step(app.wait_for("text:/^ *Local A · /"));
    assert!(
        !app.screen().matches(NUMBERED).unwrap(),
        "the History: {:?}",
        app.screen().texts()
    );
    step(app.press_key("backspace"));
    step(app.wait_for_gone("text:/^ *Local A · /", Duration::from_secs(5)));
    // The info card.
    step(app.press_key("enter"));
    step(app.wait_for("text:/^Next /"));
    assert!(
        !app.screen().matches(NUMBERED).unwrap(),
        "the info card: {:?}",
        app.screen().texts()
    );
    step(app.press_key("enter"));
    step(app.wait_for_gone("text:/^Next /", Duration::from_secs(5)));
    // The channel list over the video.
    step(app.press_key("left"));
    step(app.wait_for("id:channel-list >> text:Local B"));
    assert!(
        !app.screen().matches(NUMBERED).unwrap(),
        "the channel list: {:?}",
        app.screen().texts()
    );
    step(app.press_key("backspace"));
    // Search, from the guide.
    step(app.press_key("backspace"));
    step(app.wait_for("role:grid[All channels]"));
    step(app.press_key("/"));
    step(app.wait_for("id:search-field"));
    step(app.type_text("id:search-field", "Local"));
    // The query runs once typing pauses.
    step(app.run_for(Duration::from_secs(1)));
    step(app.wait_for_within(
        "id:search-result >> text:/Local C$/",
        Duration::from_secs(10),
    ));
    assert!(
        !app.screen().matches(NUMBERED).unwrap(),
        "search: {:?}",
        app.screen().texts()
    );
}

#[test]
fn favorites_rows_keep_their_star_in_every_list() {
    let Some(home) = isolated!() else { return };
    let mut app = launch(&home, &[], &[0, 2]);
    step(app.wait_for("role:grid[All channels]"));
    step(app.wait_for("id:guide-row >> role:button[Remove Local A from favorites]"));
    step(app.wait_for("id:guide-row >> text:Local B"));
    step(app.wait_for("id:guide-row >> role:button[Remove Local C from favorites]"));
    // Favorites, two groups further up.
    step(app.open_guide_groups());
    step(app.press_key("up"));
    step(app.press_key("up"));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for("role:grid[Favorites]"));
    step(app.wait_for("id:guide-row >> role:button[Remove Local A from favorites]"));
    step(app.wait_for("id:guide-row >> role:button[Remove Local C from favorites]"));
}

#[test]
fn tapping_a_favorite_star_removes_the_row_and_undo_restores_its_place() {
    let Some(home) = isolated!() else { return };
    let mut app = launch(
        &home,
        &[opens_on_favorites(), ("guide.autoplay", Value::Bool(false))],
        &[0, 1, 2],
    );
    step(app.wait_for("role:grid[Favorites]"));
    step(app.press_key("enter"));
    step(app.press_key("down"));
    step(app.press_key("down"));
    let selected = |app: &Headless| crate::ipad_windows::channel_selected(app, "Local C");
    assert!(selected(&app));
    let star = "role:button[Remove Local B from favorites]";
    for (idiom, os, width, height) in [
        (Idiom::Desktop, Os::Linux, 1280.0, 720.0),
        (Idiom::Pad, Os::Android, 800.0, 1000.0),
        (Idiom::Phone, Os::Android, 360.0, 792.0),
    ] {
        // Both headless resize steps settle the engine before returning.
        step(app.set_environment("device layout", |env| {
            env.idiom = idiom;
            env.os = os;
        }));
        step(app.set_viewport(Size::new(px(width), px(height))));
        let bounds = |selector| {
            let screen = app.screen();
            let id = screen.id(selector).unwrap();
            screen
                .layout_nodes()
                .into_iter()
                .find(|n| n.id == id)
                .unwrap()
                .bounds
        };
        let name = bounds("id:guide-row >> nth=1 >> id:guide-channel-name");
        let star = bounds(star);
        assert!(star.size.width.0 >= 48.0 && star.size.height.0 >= 48.0);
        assert!(name.size.width.0 >= 40.0, "{idiom:?}: {name:?}");
        assert!(name.origin.x.0 + name.size.width.0 <= star.origin.x.0);
        assert!(star.origin.x.0 + star.size.width.0 <= width);
    }
    step(app.press(star));
    step(app.wait_for_gone("id:guide-row >> label:Local B", Duration::from_secs(5)));
    step(app.wait_for("id:app-notice >> text:Removed from favorites"));
    assert!(
        selected(&app),
        "the selected channel survives the row's removal"
    );
    step(app.run_for(Duration::from_millis(500)));
    assert_eq!(iptv_app::player_opens(0), 0, "the star didn't tune the row");

    step(app.press("id:toast-action"));
    step(app.wait_for("id:guide-row >> nth=1 >> label:Local B"));
    step(app.wait_for("id:guide-row >> nth=2 >> label:Local C"));
    step(app.wait_for_gone("id:toast-action", Duration::from_secs(5)));
    assert!(selected(&app), "Undo keeps the selected channel");
}

#[test]
fn tapping_a_star_preserves_the_visible_list_during_a_deferred_group_preview() {
    let Some(home) = isolated!() else { return };
    // Keep the startup catalog refresh from rebuilding the list during the preview.
    let opening = boundary_delay::hold_next("stored_opening", "guide_window");
    let mut app = launch(&home, &[opens_on_favorites()], &[0, 1]);
    let favorites = "role:grid[Favorites]";
    let star = "role:button[Remove Local B from favorites]";
    step(
        app.wait_outside("startup guide window held", Duration::from_secs(5), || {
            opening.is_entered()
        }),
    );
    step(app.wait_for(favorites));
    step(app.open_guide_groups());
    step(app.press_key("down"));
    assert!(
        app.screen().matches(favorites).unwrap(),
        "the group preview is deferred"
    );

    step(app.press(star));
    step(app.wait_for("id:toast-action"));
    assert!(
        app.screen().matches(favorites).unwrap(),
        "the star edits the list on screen"
    );
    step(app.run_for(Duration::from_millis(300)));
    assert!(
        app.screen().matches(favorites).unwrap(),
        "the old preview never replaces Favorites"
    );
    step(app.press("id:toast-action"));
    step(app.wait_for("role:grid[Favorites] >> id:guide-row >> nth=1 >> label:Local B"));
}

#[test]
fn tapping_a_favorite_channel_name_still_tunes_the_channel() {
    let Some(home) = isolated!() else { return };
    let mut app = launch(&home, &[opens_on_favorites()], &[0, 1]);
    step(app.wait_for("role:grid[Favorites]"));
    step(app.wait_for("role:button[Remove Local B from favorites]"));
    step(app.press("id:guide-channel >> text:Local B"));
    step(app.wait_for("id:guide-header-details >> text:Local B"));
    // Explicit choice waits for the default 500 ms channel-switch debounce.
    step(app.run_for(Duration::from_millis(500)));
    step(
        app.wait_outside("Local B plays", Duration::from_secs(5), || {
            iptv_app::player_has_source(0)
        }),
    );
    step(app.wait_for("id:guide-row >> nth=1 >> id:guide-playing-marker"));
    assert!(crate::ipad_windows::channel_selected(&app, "Local B"));
    assert!(
        app.screen()
            .matches("role:button[Remove Local B from favorites]")
            .unwrap()
    );
    assert!(!app.screen().matches("id:toast-action").unwrap());
}

#[test]
fn removing_a_visible_favorite_keeps_a_scrolled_viewport_in_place() {
    use std::fmt::Write;

    let Some(home) = isolated!() else { return };
    let mut playlist = M3U.to_owned();
    for i in 0..30 {
        writeln!(playlist, "#EXTINF:-1 group-title=\"News\",Generated {i:02}").unwrap();
        writeln!(playlist, "http://example.test/generated-{i}").unwrap();
    }
    let mut app = launch_playlist(
        &home,
        &[opens_on_favorites()],
        &(0..33).collect::<Vec<_>>(),
        &playlist,
    );
    step(app.wait_for("role:grid[Favorites]"));
    step(app.press_key("enter"));
    step(app.scroll("id:guide-row >> nth=0", px(500.0)));

    let position = |app: &Headless, selector: &str| {
        let screen = app.screen();
        let id = screen.id(selector).unwrap();
        screen
            .layout_nodes()
            .into_iter()
            .find(|n| n.id == id)
            .unwrap()
            .bounds
            .origin
            .y
            .0
    };
    let anchor = "role:button[Remove Generated 09 from favorites]";
    step(app.wait_for(anchor));
    let before = position(&app, anchor);
    step(app.press("role:button[Remove Generated 12 from favorites]"));
    step(app.wait_for("id:toast-action"));
    assert_eq!(position(&app, anchor), before);
    step(app.wait_for("id:guide-header-details >> text:Local A"));

    step(app.press("id:toast-action"));
    step(app.wait_for("role:button[Remove Generated 12 from favorites]"));
    assert_eq!(position(&app, anchor), before);
}

#[test]
fn tapping_a_star_updates_a_favorites_only_group() {
    let Some(home) = isolated!() else { return };
    let mut app = launch(&home, &[], &[1]);
    crate::personalization::group(&mut app, "News");
    crate::personalization::menu(&mut app, "Group options…");
    step(app.press("id:menu-panel >> text:Group settings"));
    step(app.press("id:menu-panel >> text:Show favorites only: Off"));
    step(app.wait_for_gone(
        "id:menu-panel >> text:Show favorites only: Off",
        Duration::from_secs(5),
    ));
    step(app.wait_for_gone("id:guide-row >> label:Local A", Duration::from_secs(5)));
    step(app.wait_for("role:grid[News] >> role:button[Remove Local B from favorites]"));
    step(app.press("role:button[Remove Local B from favorites]"));
    step(app.wait_for_gone("id:guide-row >> label:Local B", Duration::from_secs(5)));
    step(app.press("id:toast-action"));
    step(app.wait_for("role:grid[News] >> role:button[Remove Local B from favorites]"));
}

#[test]
fn the_guide_asked_to_open_on_favorites_opens_there() {
    let Some(home) = isolated!() else { return };
    let mut app = launch(&home, &[opens_on_favorites()], &[2]);
    step(app.wait_for("role:grid[Favorites]"));
    step(app.wait_for("id:guide-row >> role:button[Remove Local C from favorites]"));
    assert!(
        !app.screen()
            .matches("id:guide-ui >> label:Local B")
            .unwrap()
    );
}

#[derive(Clone, Copy)]
enum PlainChannel {
    Visible,
    Hidden,
    LockedResume,
}

/// Seeds two playlists shown together (All playlists) for a guide asked
/// to open on Favorites: "Without favorites" (Plain One), then [`M3U`]
/// with Local C its favorite. Starts the app with
/// the second playlist's first screen held: the combined guide fills one
/// playlist at a time, in no set order. The first playlist's guide window
/// is held too, once its first screen is shown.
fn launch_combined(home: &Home, plain: PlainChannel) -> (Headless, BoundaryHold, BoundaryHold) {
    let dir = crate::isolated::data_dir(home.path());
    std::fs::create_dir_all(&dir).unwrap();
    let mut stored = Settings::new();
    let locked_resume = matches!(plain, PlainChannel::LockedResume);
    for key in ["general.resume_last_channel", "parental.live_enabled"] {
        stored.set(key, Value::Bool(locked_resume)).unwrap();
    }
    let (key, value) = opens_on_favorites();
    stored.set(key, value).unwrap();
    std::fs::write(dir.join("settings.json"), stored.to_json_string()).unwrap();
    let mut store = crate::isolated::open_database(dir.join("iptv.sqlite")).unwrap();
    let mut sources = Vec::new();
    for (name, playlist) in [
        (
            "Without favorites",
            "#EXTM3U\n#EXTINF:-1 group-title=\"News\",Plain One\nhttp://example.test/p1\n",
        ),
        ("Synthetic rows", M3U),
    ] {
        let file = home.path().join(format!("{name}.m3u"));
        std::fs::write(&file, playlist).unwrap();
        let source = store
            .add_source(&Source {
                name: name.into(),
                config: SourceConfig::M3u(M3uSourceConfig {
                    location: SecretUrl::new(file.to_string_lossy()),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            })
            .unwrap();
        let m = iptv_providers::m3u::parse_m3u(playlist);
        store
            .replace_catalog(source, &m.groups, &m.channels.items, &[], &[])
            .unwrap();
        store
            .set_source_policy(
                source,
                SourcePolicy {
                    refresh_on_start: false,
                    ..Default::default()
                },
            )
            .unwrap();
        sources.push((source, m));
    }
    let (first, first_playlist) = &sources[0];
    let (second, rows) = &sources[1];
    let channel = &first_playlist.channels.items[0].id;
    match plain {
        PlainChannel::Visible => {}
        PlainChannel::Hidden => store.set_hidden(*first, channel, true).unwrap(),
        PlainChannel::LockedResume => {
            crate::resume_favorites::set_pin(&mut store);
            store
                .set_parental_blocked(
                    &iptv_core::parental::Target::live(first.0, channel.as_str()),
                    true,
                )
                .unwrap();
            store
                .set_combined_last_channel(&format!("source:{}:{}", first.0, channel.as_str()))
                .unwrap();
        }
    }
    store
        .set_favorite(*second, &rows.channels.items[2].id, true)
        .unwrap();
    store.set_active_source(*first).unwrap();
    store.set_all_playlists(true).unwrap();
    drop(store);
    let held = boundary_delay::hold_next("stored_opening_source", &second.0.to_string());
    // The second playlist waits before this point: the first one's.
    let window = boundary_delay::hold_next("stored_opening", "guide_window");
    let mut app = if locked_resume {
        iptv_app::use_remote_key_phases();
        let mut config = EngineConfig::new(Root::of::<iptv_app::App>());
        config.environment.idiom = Idiom::Tv;
        config.environment.os = Os::Android;
        config.viewport = Size::new(px(960.0), px(540.0));
        config.environment.window = config.viewport;
        Headless::start_controlled(config).unwrap()
    } else {
        crate::cov_data::start()
    };
    step(app.wait_outside(
        "the favorites' playlist held",
        Duration::from_secs(20),
        || held.is_entered() && window.is_entered(),
    ));
    (app, held, window)
}

/// The favorites arrive a moment after the guide showed another playlist.
#[test]
fn the_combined_guide_opens_on_favorites_another_playlist_brings() {
    let Some(home) = isolated!() else { return };
    let (mut app, held, _) = launch_combined(&home, PlainChannel::Visible);
    step(app.wait_for_within("id:guide-row >> text:Plain One", Duration::from_secs(20)));
    step(app.wait_for("role:grid[All playlists]"));
    held.release();
    step(app.wait_for_within("role:grid[Favorites]", Duration::from_secs(20)));
    step(app.wait_for("id:guide-row >> role:button[Remove Local C from favorites]"));
    assert!(
        !app.screen()
            .matches("id:guide-row >> text:Plain One")
            .unwrap(),
        "{:?}",
        app.screen().texts()
    );
}

/// A first playlist whose every channel is hidden shows no row: the next
/// one's favorites still open the guide, as its first screen shows.
#[test]
fn the_combined_guide_opens_on_favorites_after_a_playlist_with_no_visible_channel() {
    let Some(home) = isolated!() else { return };
    let (mut app, held, first_window) = launch_combined(&home, PlainChannel::Hidden);
    // The first playlist's first screen is shown: its group is listed.
    step(app.wait_for("id:guide-groups >> text:    News"));
    let second_window = boundary_delay::hold_next("stored_opening", "guide_window");
    held.release();
    step(app.wait_outside(
        "the favorites' playlist's first screen shown",
        Duration::from_secs(20),
        || second_window.is_entered(),
    ));
    step(app.wait_for("role:grid[Favorites]"));
    step(app.wait_for("id:guide-row >> role:button[Remove Local C from favorites]"));
    drop((first_window, second_window));
}

/// Once the viewer picks a row, no later playlist moves the guide to
/// Favorites, even when the row they picked has to be found again.
#[test]
fn the_combined_guide_stays_where_the_viewer_moved_before_favorites_arrive() {
    let Some(home) = isolated!() else { return };
    let (mut app, held, first_window) = launch_combined(&home, PlainChannel::Visible);
    let first_screen = "role:grid[All playlists] >> id:guide-row >> text:Plain One";
    step(app.wait_for(first_screen));
    // Open Groups explicitly. The first playlist can publish before an
    // empty grid would have handed focus to that column.
    step(app.open_guide_groups());
    let group = "id:guide-groups >> role:tab[Without favorites]";
    step(app.wait_for(group));
    step(app.press_key("down"));
    let focused = (iptv_app::theme::FOCUSED_CELL << 8) | 0xff;
    step(app.wait_until(
        "Without favorites focused before the second playlist opens",
        Duration::from_secs(20),
        |screen| {
            screen.view_style(group).is_ok_and(|style| {
                style.is_some_and(|style| style.background_color == Some(focused))
            })
        },
    ));
    // The preview is still owed to Groups when startup publishes again.
    assert!(app.screen().matches(first_screen).unwrap());
    let second_window = boundary_delay::hold_next("stored_opening", "guide_window");
    held.release();
    step(app.wait_outside(
        "the favorites' playlist's first screen shown",
        Duration::from_secs(20),
        || second_window.is_entered(),
    ));
    // Both first screens are installed. The first playlist's full guide
    // re-reads channel names, so only that swap can show the new name
    // for the same channel while the second window is still held.
    let mut store = crate::isolated::open_database(home.data_dir().join("iptv.sqlite")).unwrap();
    let source = store.active_source().unwrap().unwrap();
    let channels = store.load_channels(source, &Default::default()).unwrap();
    store
        .rename_channel(source, &channels[0].channel.id, Some("Plain Revised"))
        .unwrap();
    drop(store);
    first_window.release();
    step(app.wait_for_within(
        "role:grid[Without favorites] >> id:guide-row >> text:Plain Revised",
        Duration::from_secs(20),
    ));
    drop(second_window);
}

#[test]
fn holding_ok_on_startup_pin_cancel_leaves_favorites_pending() {
    let Some(home) = isolated!() else { return };
    let (mut app, held, first_window) = launch_combined(&home, PlainChannel::LockedResume);
    step(app.wait_for("id:parental-cancel"));
    for _ in 0..5 {
        step(app.remote_tap(RemoteKey::Down));
    }
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.wait_for_gone("id:parental-cancel", Duration::from_secs(5)));
    step(app.wait_for("role:grid[All playlists] >> id:guide-row >> text:Plain One"));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Repeat));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));

    let second_window = boundary_delay::hold_next("stored_opening", "guide_window");
    held.release();
    step(app.wait_outside(
        "the favorites' playlist's first screen shown",
        Duration::from_secs(20),
        || second_window.is_entered(),
    ));
    step(app.wait_for("role:grid[Favorites] >> id:guide-row >> text:★ Local C"));
    drop((first_window, second_window));
}

#[test]
fn the_guide_opens_on_all_channels_by_default() {
    let Some(home) = isolated!() else { return };
    let mut app = launch(&home, &[], &[0]);
    step(app.wait_for("role:grid[All channels]"));
    step(app.wait_for("id:guide-row >> role:button[Remove Local A from favorites]"));
}

#[test]
fn the_guide_asked_to_open_on_favorites_opens_on_all_channels_without_any() {
    let Some(home) = isolated!() else { return };
    let mut app = launch(&home, &[opens_on_favorites()], &[]);
    step(app.wait_for("role:grid[All channels]"));
    assert!(
        app.screen()
            .matches("id:guide-ui >> label:Local B")
            .unwrap()
    );
}
