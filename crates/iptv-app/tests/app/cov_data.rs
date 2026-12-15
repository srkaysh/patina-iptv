//! The data layer, headless on a manual clock: stored playlists as the
//! playlists screen and the guide settings work on them (`data.rs`,
//! `data/library.rs`, `data/stored.rs`), and a cold start that resumes the
//! last channel once the startup refresh brought it (`player.rs`).
//!
//! What it checks: a second playlist added from the playlists screen
//! opens the combined browser; showing another one brings its stored channels
//! and guide; a background refresh changes only the store; a refresh that
//! moved the playing channel keeps it, one that removed it stops it;
//! "Refresh all"; rename; a User-Agent tried and saved, then one whose
//! check fails and is not saved; a failed refresh keeps the channels and
//! says why; a guide source switched off drops the guide, switched on
//! downloads it again; "Update the guide now", its failure, "Delete
//! stored guide data"; a cold start whose last channel (in the file of
//! older builds) arrives with the startup refresh; deleting a playlist in
//! the background, the one on screen (the newest other shows), the last
//! one (an empty, recoverable combined library).
//!
//! Synthetic data only: playlists and guides written to the temporary
//! home and "picked" from files.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::headless::Headless;
use iptv_epg::format_xmltv_time;
use iptv_providers::model::SourceConfig;
use iptv_store_sqlite::{SourceId, Store};
use nsh_core::picker::PickedFile;
use nsh_core::{ImageData, Size, ViewKind, element::Root, prelude::*};
use nsh_engine::EngineConfig;

pub(super) use crate::headless::{AppHeadlessExt, IMPORT};

pub(super) fn step(r: Result<(), String>) {
    r.unwrap_or_else(|e| panic!("{e}"));
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// Hour-long programs from a day back to two days ahead for `channels`,
/// "<prefix> Now" on air now.
pub(super) fn guide(prefix: &str, channels: &[&str]) -> String {
    guide_at(prefix, channels, unix_now())
}

fn guide_at(prefix: &str, channels: &[&str], now: i64) -> String {
    // Center the live program on fixture creation so an hour change during import cannot retire it.
    let current_start = now - now.rem_euclid(60) - 30 * 60;
    let mut xml = String::from("<?xml version=\"1.0\"?><tv>");
    for c in channels {
        xml.push_str(&format!(
            "<channel id=\"{c}\"><display-name>{c}</display-name></channel>"
        ));
    }
    for c in channels {
        let mut t = current_start - 86_400;
        while t < current_start + 2 * 86_400 {
            let title = if t == current_start { "Now" } else { "Other" };
            xml.push_str(&format!(
                "<programme channel=\"{c}\" start=\"{}\" stop=\"{}\"><title>{prefix} {title}</title><desc>A synthetic program.</desc></programme>",
                format_xmltv_time(t),
                format_xmltv_time(t + 3600)
            ));
            t += 3600;
        }
    }
    xml + "</tv>"
}

#[test]
fn guide_import_across_the_hour_keeps_the_current_program_until_its_stop() {
    // XML written at 21:59:59 UTC, displayed as the hour changes.
    let hour = 1_797_372_000;
    let xml = guide_at("Alpha", &["a1", "a2"], hour - 1);
    let parsed = iptv_epg::parse_xmltv(xml.as_bytes(), Default::default()).unwrap();
    let mut source = iptv_epg::SourceBuilder::new(iptv_epg::FeedId(1), 0, Default::default(), hour);
    for program in parsed.programs {
        source.push_program(program);
    }
    let source = source.finish();
    for id in ["a1", "a2"] {
        let schedule = source.schedule(id).unwrap();
        let current = schedule.at(hour - 1).unwrap();
        let stop = current.stop();
        for at in [hour - 1, hour, hour + 1, stop - 1] {
            assert_eq!(
                schedule.at(at).unwrap().title(),
                "Alpha Now",
                "{id} at {at}"
            );
        }
        assert_eq!(schedule.at(stop).unwrap().title(), "Alpha Other");
    }
}

/// A local server answering every request with `body` (404 while it is
/// `None`); its guide link.
fn serve(body: Arc<Mutex<Option<String>>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let link = format!("http://{}/guide.xml", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            // The request, up to the end of its headers.
            let mut request = Vec::new();
            let mut buf = [0; 1024];
            while !request.ends_with(b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let reply = match body.lock().unwrap().clone() {
                Some(xml) => format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{xml}",
                    xml.len()
                ),
                None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_owned(),
            };
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    link
}

/// An M3U playlist of `channels` (tvg-id, name) served at `stream_base`.
pub(super) fn playlist(
    stream_base: &str,
    guide: Option<&Path>,
    channels: &[(&str, &str)],
) -> String {
    let mut m3u = match guide {
        Some(g) => format!("#EXTM3U url-tvg=\"{}\"\n", g.display()),
        None => "#EXTM3U\n".to_owned(),
    };
    for (id, name) in channels {
        m3u.push_str(&format!(
            "#EXTINF:-1 tvg-id=\"{id}\" group-title=\"Synthetic\",{name}\n{stream_base}/{id}.m3u8\n"
        ));
    }
    m3u
}

/// The app's copy of picked playlist file `name`.
pub(super) fn copy_of(data: &Path, name: &str) -> PathBuf {
    std::fs::read_dir(data.join("playlists"))
        .unwrap()
        .map(|d| d.unwrap().path().join(name))
        .find(|p| p.exists())
        .unwrap_or_else(|| panic!("no copy of {name}"))
}

/// Replace synthetic picked-document content through its encrypted storage API.
pub(super) fn replace_copy(
    data: &Path,
    path: impl AsRef<Path>,
    bytes: impl AsRef<[u8]>,
) -> std::io::Result<()> {
    let path = path.as_ref();
    let temporary = path.with_extension("replacement");
    store(data)
        .write_private_file(&temporary, &mut bytes.as_ref())
        .map_err(|_| std::io::Error::other("synthetic document write failed"))?;
    std::fs::rename(temporary, path)
}

pub(super) fn start() -> Headless {
    let size = Size::new(px(1280.0), px(720.0));
    let mut config = EngineConfig {
        viewport: size,
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    config.environment.window = size;
    Headless::start_controlled(config).unwrap()
}

/// The groups, then the rail beside them, then one of its items. The
/// playlists are on the settings' Playlists page.
pub(super) fn rail(app: &mut Headless, item: &str) {
    if item == "Playlists" {
        step(app.open_settings_playlists());
        return;
    }
    step(app.open_guide_groups());
    step(app.press_key("left"));
    step(app.press_key("left"));
    step(app.wait_for(&format!("text:{item} >> nth=0")));
    step(app.press(&format!("text:{item} >> nth=0")));
}

/// Playlist `name`'s actions (from its Settings → Playlists row, or its
/// row on the playlists screen), then `act`.
pub(super) fn act(app: &mut Headless, name: &str, act: &str) {
    open_actions(app, name);
    step(app.wait_for(&format!("text:{act}")));
    step(app.press(&format!("text:{act}")));
}

/// Types `text` into the text sheet on screen in place of its text.
pub(super) fn enter_text(app: &mut Headless, text: &str) {
    let input = app
        .screen()
        .layout_nodes()
        .into_iter()
        .rev()
        .find(|n| n.kind == ViewKind::Input && !n.hidden)
        .expect("a text field")
        .id;
    let input = format!("view:{input}");
    step(app.clear(&input));
    step(app.type_text(&input, text));
    step(app.submit(&input));
}

/// Adds the next picked file through the wizard (open), then watches it.
fn add(app: &mut Headless, name: &str) {
    step(app.press("id:wizard-source-type"));
    step(app.press("text:Playlist file"));
    step(app.wait_for("text:Choose a file…"));
    step(app.press("text:Choose a file…"));
    step(app.wait_for(&format!("text:{name}")));
    step(app.press("text:Add playlist"));
    step(app.wait_for_import("text:Playlist added"));
    step(app.press("text:Watch"));
}

/// Closes the screens over the guide, the top one first.
pub(super) fn to_guide(app: &mut Headless) {
    for _ in 0..5 {
        let open = app.screen().count("text:Close").unwrap();
        let task = app.screen().matches("id:playlist-actions-list").unwrap();
        if task {
            // A playlist's actions over the settings: Back closes them.
            step(app.back());
        } else if open > 0 {
            step(app.press(&format!("text:Close >> nth={}", open - 1)));
        } else if app.screen().matches("text:TV guide data").unwrap() {
            // The settings screen: Back to its pages, then closed.
            step(app.back());
        } else {
            return;
        }
    }
    panic!("screens stay open");
}

pub(super) fn store(data: &Path) -> Store {
    crate::isolated::open_database(data.join("iptv.sqlite")).unwrap()
}

/// Whether the store notes `source`'s last guide download as failed.
fn guide_failed(data: &Path, source: SourceId) -> bool {
    store(data)
        .epg_guide(source)
        .unwrap()
        .is_some_and(|g| g.last_error.is_some())
}

/// Playlist `name`'s actions: a long press on its Settings → Playlists
/// row, else a press on its row of the playlists screen.
pub(super) fn open_actions(app: &mut Headless, name: &str) {
    let settings_row = format!("id:settings-content >> role:checkbox[/^{name}/]");
    let list_row = format!("id:playlists-list >> text:{name}");
    let label = format!("playlist row for {name}");
    let ready = |screen: &nsh_testing::Screen| {
        screen.matches(&settings_row).unwrap_or(false) || screen.matches(&list_row).unwrap_or(false)
    };
    step(app.wait_until(&label, Duration::from_secs(5), ready));
    if app.screen().matches(&list_row).unwrap() {
        step(app.press(&list_row));
    } else {
        step(app.open_playlist_actions(name));
    }
    step(app.wait_for("id:playlist-actions-list"));
}

/// Waits until playlist `name`'s refresh is done (its actions offer it
/// again), then closes its actions.
pub(super) fn refreshed(app: &mut Headless, name: &str) {
    open_actions(app, name);
    step(app.wait_for_import("text:Refresh now"));
    step(app.back());
}

#[test]
fn xtream_m3u_link_prefills_and_imports_its_xmltv_guide() {
    let Some(home) = isolated!() else { return };
    let server = crate::support::Server::start(&[
        (
            "/panel/get.php",
            playlist("http://stream.example.test", None, &[("s1", "Panel One")]),
        ),
        (
            "/panel/xmltv.php",
            crate::support::guide(unix_now(), &[("s1", "Panel One", "Panel Now")]),
        ),
    ]);
    let playlist_url =
        server.url("/panel/get.php?username=synthetic&password=sample%26key&type=m3u_plus");
    let guide_url = server.url("/panel/xmltv.php?username=synthetic&password=sample%26key");

    let mut app = start();
    step(app.press("id:wizard-welcome-add"));
    step(app.press("id:wizard-field-PlaylistUrl"));
    enter_text(&mut app, &playlist_url);
    let masked = server.url("/panel/xmltv.php?username=•••&password=•••");
    step(app.wait_for(&format!("id:wizard-field-EpgUrl >> text:{masked}")));

    step(app.press("id:wizard-submit"));
    step(app.wait_for_import("text:Playlist added"));
    let db = store(&home.data_dir());
    let sources = db.sources().unwrap();
    assert_eq!(sources.len(), 1);
    let guides = db.guide_sources(sources[0].id).unwrap();
    assert_eq!(guides.len(), 1);
    assert_eq!(guides[0].url.expose(), guide_url);

    step(app.press("text:Watch"));
    step(app.wait_for_within("text:Panel Now", IMPORT));
}

#[test]
fn missing_suggested_guide_keeps_the_playlist_and_its_header_guide() {
    let Some(_home) = isolated!() else { return };
    let server = crate::support::Server::start(&[(
        "/header.xml",
        crate::support::guide(unix_now(), &[("s1", "Panel One", "Header Programme")]),
    )]);
    let header_url = server.url("/header.xml");
    let body = playlist("http://stream.example.test", None, &[("s1", "Panel One")]);
    server.set(
        "/get.php",
        body.replacen("#EXTM3U", &format!("#EXTM3U url-tvg=\"{header_url}\""), 1),
    );

    let mut app = start();
    step(app.press("id:wizard-welcome-add"));
    step(app.press("id:wizard-field-PlaylistUrl"));
    let playlist_url = server.url("/get.php?username=synthetic&password=sample&type=m3u");
    enter_text(&mut app, &playlist_url);
    step(app.wait_for("id:wizard-field-EpgUrl >> text:/xmltv\\.php/"));
    step(app.press("id:wizard-submit"));
    step(app.wait_for_import("text:Playlist added"));
    step(app.press("text:Watch"));
    step(app.wait_for_within("text:Header Programme", IMPORT));
}

#[test]
fn stored_playlists_switch_refresh_and_go() {
    let Some(home) = isolated!() else { return };
    // Log lines run as in the app (into the test's captured output).
    let _ = env_logger::builder()
        .is_test(true)
        .filter_level(log::LevelFilter::Info)
        .try_init();
    // These journeys exercise the two-step preview (OK tunes, OK again goes
    // full screen) and immediate zaps; dedicated personalization tests
    // cover the default close/delay policy.
    let mut settings = iptv_settings::Settings::new();
    for key in ["guide.stay_on_guide", "guide.stay_on_list"] {
        settings.set(key, iptv_settings::Value::Bool(true)).unwrap();
    }
    settings
        .set("guide.switch_delay", iptv_settings::Value::ms(0))
        .unwrap();
    let data = home.data_dir();
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), settings.to_json_string()).unwrap();
    let guide_a = home.path().join("guide-a.xml");
    std::fs::write(&guide_a, guide("Alpha", &["a1", "a2"])).unwrap();
    let guide_b = home.path().join("guide-b.xml");
    std::fs::write(&guide_b, guide("Beta", &["b1"])).unwrap();
    // The third playlist's guide, typed as a link: a local mock server.
    let guide_c: Arc<Mutex<Option<String>>> = Arc::default();
    let guide_c_link = serve(guide_c.clone());
    // End the live-input probe locally. The headless player observes source
    // publication without reading media from the relay.
    let streams = crate::support::Server::start(&[]);
    let alpha = |channels: &[(&str, &str)]| playlist(&streams.base, Some(&guide_a), channels);
    let beta = |channels: &[(&str, &str)]| playlist(&streams.base, Some(&guide_b), channels);
    let first = alpha(&[("a1", "Alpha One"), ("a2", "Alpha Two")]);
    let picks = Arc::new(Mutex::new(vec![
        (
            "third list.m3u",
            playlist(&streams.base, None, &[("c1", "Gamma One")]),
        ),
        ("second.m3u", beta(&[("b1", "Beta One")])),
        ("first.m3u", first),
    ]));
    let on_pick = move |app: &mut Headless| {
        let picks = picks.clone();
        app.on_pick(move |_| {
            let (name, body) = picks.lock().unwrap().pop().expect("a file to pick");
            vec![PickedFile::new(
                name,
                "audio/x-mpegurl",
                ImageData::new(body.into_bytes()),
            )]
        });
    };

    let mut app = start();
    on_pick(&mut app);

    // The first playlist, with its guide; Alpha Two plays in the preview.
    step(app.wait_for("id:wizard-welcome"));
    step(app.press("id:wizard-welcome-add"));
    add(&mut app, "first.m3u");
    step(app.wait_for_within("text:Alpha Now", IMPORT));
    step(app.press("text:/^(★ )?Alpha Two$/"));
    step(app.wait_outside(
        "Alpha Two authorized and loaded",
        Duration::from_secs(5),
        || iptv_app::player_has_source(0),
    ));
    assert!(iptv_app::player_has_source(0), "Alpha Two plays");
    // A favorite of the first playlist's: full screen, the card's
    // Favorite, back to the guide.
    step(app.press("text:/^(★ )?Alpha Two$/"));
    step(app.press_key("enter"));
    step(app.wait_for("id:player-actions"));
    for _ in 0..4 {
        step(app.press_key("right"));
    }
    step(app.press_key("enter"));
    step(app.wait_for("text:★ Favorite"));
    step(app.back());
    step(app.back());
    step(app.wait_for("role:button[Remove Alpha Two from favorites]"));

    // A second playlist from the playlists screen opens both sources;
    // explicit single-source browsing still stops the previous playback.
    rail(&mut app, "Playlists");
    step(app.wait_for("text:first"));
    step(app.press("id:settings-content >> text:Add a playlist"));
    add(&mut app, "second.m3u");
    step(app.wait_for_within("id:guide-row >> text:Beta One", IMPORT));
    step(app.wait_for("id:guide-row >> role:button[Remove Alpha Two from favorites]"));
    // Both sources are visible. Explicit single-source actions remain
    // available for this journey's organization/background-refresh checks.
    rail(&mut app, "Playlists");
    act(&mut app, "second", "Show this playlist");
    step(app.wait_for_gone("id:guide-row >> text:/Alpha Two/", IMPORT));
    step(app.wait_for_within("id:guide-row >> text:Beta One", IMPORT));
    assert!(!iptv_app::player_has_source(0), "playback stopped");
    assert!(
        !app.screen().matches("id:guide-favorite-star").unwrap(),
        "its favorites went"
    );
    assert!(
        data.join("last_channel-1").exists(),
        "the first's last channel"
    );

    // Showing the first again: its stored channels and guide.
    rail(&mut app, "Playlists");
    act(&mut app, "first", "Show this playlist");
    step(app.wait_for_within("text:Alpha Now", IMPORT));
    step(app.wait_for_gone("text:Beta One", IMPORT));

    // The second refreshes in the background: four channels in the store,
    // the guide on screen as it was.
    // (The one on screen: its action only goes back to the guide.)
    replace_copy(
        &data,
        copy_of(&data, "second.m3u"),
        beta(&[
            ("b1", "Beta One"),
            ("b2", "Beta Two"),
            ("b3", "Beta Three"),
            ("b4", "Beta Four"),
        ]),
    )
    .unwrap();
    rail(&mut app, "Playlists");
    act(&mut app, "first", "On screen now: back to the guide");
    step(app.wait_for_gone("id:playlists-task", Duration::from_secs(1)));
    rail(&mut app, "Playlists");
    act(&mut app, "second", "Refresh now");
    step(app.wait_for_import("text:/^Saved copy of a file · 4 channels( · |$)/"));
    to_guide(&mut app);
    assert!(app.screen().matches("text:Alpha Now").unwrap());

    // Alpha Two plays; a refresh that moves it down a row keeps it playing.
    step(app.press("text:/^(★ )?Alpha Two$/"));
    step(app.wait_outside(
        "Alpha Two authorized after playlist switch",
        Duration::from_secs(5),
        || iptv_app::player_has_source(0),
    ));
    assert!(iptv_app::player_has_source(0));
    let first_copy = copy_of(&data, "first.m3u");
    replace_copy(
        &data,
        &first_copy,
        alpha(&[
            ("a0", "Alpha Zero"),
            ("a1", "Alpha One"),
            ("a2", "Alpha Two"),
        ]),
    )
    .unwrap();
    rail(&mut app, "Playlists");
    // Keep publication pending while checking the in-progress action. A local
    // import can otherwise finish before the driver observes that brief state.
    let held = super::store_latency::hold_writer(&home);
    act(&mut app, "first", "Refresh now");
    // Asked again while it runs: it runs once.
    act(&mut app, "first", "Refreshing…");
    held.execute_batch("ROLLBACK").unwrap();
    drop(held);
    step(app.wait_for_import("text:/^Saved copy of a file · 3 channels( · |$)/"));
    to_guide(&mut app);
    step(app.wait_for("text:Alpha Zero"));
    assert!(iptv_app::player_has_source(0), "still playing");
    // One that leaves fewer rows than its row was: found again by key, on
    // its new row, it plays on (regression: the new guide dropped it).
    replace_copy(
        &data,
        &first_copy,
        alpha(&[("a1", "Alpha One"), ("a2", "Alpha Two")]),
    )
    .unwrap();
    rail(&mut app, "Playlists");
    act(&mut app, "first", "Refresh now");
    step(app.wait_for_import("text:/^Saved copy of a file · 2 channels( · |$)/"));
    to_guide(&mut app);
    step(app.wait_for_gone("text:Alpha Zero", IMPORT));
    step(app.run_for(Duration::from_secs(1)));
    assert!(iptv_app::player_has_source(0), "Alpha Two plays on");

    // "Refresh all" with Alpha Two gone from the first: playback stops.
    replace_copy(
        &data,
        &first_copy,
        alpha(&[("a0", "Alpha Zero"), ("a1", "Alpha One")]),
    )
    .unwrap();
    rail(&mut app, "Playlists");
    step(app.press("text:Refresh all playlists now"));
    step(app.wait_for_import("text:/^Saved copy of a file · 2 channels( · |$)/"));
    step(app.run_until("playback stopped", IMPORT, |_| {
        !iptv_app::player_has_source(0)
    }));

    // Rename the second.
    act(&mut app, "second", "Rename");
    enter_text(&mut app, "Renamed list");
    step(app.wait_for("text:Renamed list"));

    // A User-Agent for the first: checked by importing with it, then saved.
    let first_id = store(&data).sources().unwrap()[0].id;
    let agent = |data: &Path| match store(data).source(first_id).unwrap().unwrap().source.config {
        SourceConfig::M3u(c) => c.user_agent,
        _ => None,
    };
    act(&mut app, "first", "User-Agent");
    enter_text(&mut app, "SyntheticAgent/1.0");
    step(app.run_until("the agent saved", IMPORT, |_| {
        agent(&data).as_deref() == Some("SyntheticAgent/1.0")
    }));
    // With the file broken, another one fails its check: not saved.
    replace_copy(&data, &first_copy, "not a playlist").unwrap();
    act(&mut app, "first", "User-Agent");
    enter_text(&mut app, "OtherAgent/2.0");
    step(app.wait_for_import("text:/ · New details not saved/"));
    assert_eq!(agent(&data).as_deref(), Some("SyntheticAgent/1.0"));
    // A refresh fails too: the channels stay, the row says why; so does
    // one of an empty playlist.
    act(&mut app, "first", "Refresh now");
    step(app.wait_for_import("text:/ · Refresh failed/"));
    replace_copy(&data, &first_copy, "#EXTM3U\n").unwrap();
    act(&mut app, "first", "Refresh now");
    step(app.wait_for_import("text:/nothing to watch in it/"));
    // The playlist back, its guide's file gone: the refresh keeps the
    // stored guide and notes the failure.
    replace_copy(
        &data,
        &first_copy,
        alpha(&[("a0", "Alpha Zero"), ("a1", "Alpha One")]),
    )
    .unwrap();
    std::fs::rename(&guide_a, home.path().join("away.xml")).unwrap();
    act(&mut app, "first", "Refresh now");
    step(app.wait_outside("the guide's failure noted", IMPORT, || {
        guide_failed(&data, first_id)
    }));
    refreshed(&mut app, "first");
    std::fs::rename(home.path().join("away.xml"), &guide_a).unwrap();

    // Its guide source switched off: once the edits settle the guide is
    // checked and goes; a refresh keeps it gone, and "Update the guide
    // now" has nothing to download.
    let provider = "text:/The provider's guide$/";
    let switch = |app: &mut Headless, playlist: &str, to: &str| {
        act(app, playlist, "Guide data");
        step(app.wait_for(provider));
        step(app.press(provider));
        step(app.wait_for(&format!("text:{to}")));
        step(app.press(&format!("text:{to}")));
        to_guide(app);
    };
    switch(&mut app, "first", "Switch off");
    // The debounce starts after the store reply. Drive app time until the
    // guide reflects the edit so a late reply still gets its full debounce.
    step(app.run_until("Alpha guide cleared", IMPORT, |screen| {
        !screen.matches("text:Alpha Now").unwrap()
    }));
    rail(&mut app, "Playlists");
    act(&mut app, "first", "Refresh now");
    refreshed(&mut app, "first");
    to_guide(&mut app);
    assert!(!app.screen().matches("text:Alpha Now").unwrap());
    rail(&mut app, "Settings");
    step(app.press("text:TV guide data"));
    step(app.press("text:Guide sources"));
    step(app.wait_for("text:Update the guide now"));
    step(app.press("text:Update the guide now"));
    step(app.wait_for("text:No guide source is switched on"));
    to_guide(&mut app);
    // Another playlist's guide sources change: its guide is looked at
    // when it is shown, not now.
    rail(&mut app, "Playlists");
    switch(&mut app, "Renamed list", "Switch off");
    // Switched on again, the first's guide is downloaded again.
    rail(&mut app, "Playlists");
    act(&mut app, "first", "Guide data");
    step(app.wait_for(provider));
    step(app.press(provider));
    step(app.wait_for("text:Switch on"));
    step(app.press("text:Switch on"));
    to_guide(&mut app);
    step(app.wait_for_import("text:Alpha Now"));

    // Settings: "Update the guide now" downloads it again.
    std::fs::write(&guide_a, guide("Fresh", &["a1", "a2"])).unwrap();
    rail(&mut app, "Settings");
    step(app.press("text:TV guide data"));
    step(app.press("text:Guide sources"));
    step(app.wait_for("text:Update the guide now"));
    step(app.press("text:Update the guide now"));
    step(app.wait_for_within("text:Fresh Now", IMPORT));
    // Without its file the update fails; the stored guide stays.
    std::fs::remove_file(&guide_a).unwrap();
    step(app.press("text:Update the guide now"));
    step(app.wait_for_within("text:Retry", IMPORT));
    assert!(app.screen().matches("text:Fresh Now").unwrap());
    // "Delete stored guide data": the channels stay without programs.
    step(app.press("text:Delete stored guide data"));
    // Its confirmation's button.
    step(app.wait_for("text:/^Delete guide data for /"));
    step(app.press("text:Delete"));
    step(app.wait_for_within("text:Guide data deleted", IMPORT));
    step(app.wait_for_gone("text:Fresh Now", IMPORT));
    to_guide(&mut app);
    // The next periodic check (hours later) finds no guide stored and
    // downloads it, which fails without its file: noted in the store.
    step(app.fast_forward(Duration::from_secs(7 * 3600)));
    step(app.wait_outside("the timer's failure noted", IMPORT, || {
        guide_failed(&data, first_id)
    }));
    // With the file back, "Update the guide now" brings it, and the checks
    // start again.
    std::fs::write(&guide_a, guide("Again", &["a1", "a2"])).unwrap();
    rail(&mut app, "Settings");
    step(app.press("text:TV guide data"));
    step(app.press("text:Guide sources"));
    step(app.wait_for("text:Retry"));
    step(app.press("text:Retry"));
    step(app.wait_for_within("text:Again Now", IMPORT));
    to_guide(&mut app);
    drop(app);

    // A cold start: the last channel, kept in the file older builds used,
    // is not stored yet. The cached guide can clear the splash before the
    // startup refresh publishes the new channel and resumes it.
    std::fs::write(&guide_a, guide("Alpha", &["a1", "a9"])).unwrap();
    let nine = alpha(&[("a1", "Alpha One"), ("a9", "Alpha Nine")]);
    replace_copy(&data, &first_copy, &nine).unwrap();
    let key = iptv_providers::m3u::parse_m3u(&nine).channels.items[1]
        .id
        .as_str()
        .to_owned();
    let _ = std::fs::remove_file(data.join(format!("last_channel-{}", first_id.0)));
    std::fs::write(data.join("last_channel"), key).unwrap();
    let mut app = start();
    on_pick(&mut app);
    step(app.wait_for_import("id:player-banner >> text:/Alpha Nine$/"));
    step(app.wait_outside(
        "Alpha Nine authorized and loaded",
        Duration::from_secs(5),
        || iptv_app::player_has_source(0),
    ));
    assert!(iptv_app::player_has_source(0), "Alpha Nine plays");
    drop(app);

    // A saved combined key resumes the owning source's channel, with its
    // banner up full screen when the cached catalog arrives.
    let one = iptv_providers::m3u::parse_m3u(&nine).channels.items[0]
        .id
        .as_str()
        .to_owned();
    std::fs::write(data.join(format!("last_channel-{}", first_id.0)), &one).unwrap();
    std::fs::write(
        data.join("last_channel_combined"),
        format!("source:{}:{one}", first_id.0),
    )
    .unwrap();
    let mut app = start();
    step(app.wait_for_within("id:player-banner >> text:/Alpha One$/", IMPORT));
    step(app.wait_outside(
        "Alpha One authorized and loaded",
        Duration::from_secs(5),
        || iptv_app::player_has_source(0),
    ));
    assert!(iptv_app::player_has_source(0), "Alpha One plays");
    drop(app);

    // Startup playback disabled: the combined guide, nothing playing.
    let _ = std::fs::remove_file(data.join(format!("last_channel-{}", first_id.0)));
    let _ = std::fs::remove_file(data.join("last_channel"));
    settings
        .set(
            "general.resume_last_channel",
            iptv_settings::Value::Bool(false),
        )
        .unwrap();
    std::fs::write(data.join("settings.json"), settings.to_json_string()).unwrap();
    let mut app = start();
    on_pick(&mut app);
    step(app.wait_for_within("text:Alpha Now", IMPORT));
    step(app.run_for(Duration::from_secs(1)));
    assert!(!iptv_app::player_has_source(0), "nothing plays");

    // A third playlist, shown; then deleting: the second in the
    // background, the third on screen (the first shows), the last one.
    // Its guide typed in the form must load: first a link that does not,
    // then one that does.
    rail(&mut app, "Playlists");
    step(app.press("id:settings-content >> text:Add a playlist"));
    step(app.press("id:wizard-source-type"));
    step(app.wait_for("text:Playlist file"));
    step(app.press("text:Playlist file"));
    step(app.wait_for("text:Choose a file…"));
    step(app.press("text:Choose a file…"));
    step(app.wait_for("text:/^third.list\\.m3u$/"));
    step(app.press("id:wizard-options"));
    step(app.press("id:wizard-field-EpgUrl"));
    enter_text(&mut app, &guide_c_link);
    step(app.press("text:Add playlist"));
    step(app.wait_for_import("text:/^The guide link did not load/"));
    *guide_c.lock().unwrap() = Some(guide("Gamma", &["c1"]));
    step(app.press("text:Add playlist"));
    step(app.wait_for_import("text:Playlist added"));
    step(app.press("text:Watch"));
    step(app.wait_for_within("text:Gamma Now", IMPORT));
    rail(&mut app, "Playlists");
    act(&mut app, "Renamed list", "Delete");
    step(app.press("text:Delete"));
    step(app.wait_for_gone("text:Renamed list", Duration::from_secs(2)));
    act(&mut app, "third_list", "Delete");
    step(app.press("text:Delete"));
    step(app.wait_for_gone(
        "id:settings-content >> role:checkbox[/^third_list/]",
        IMPORT,
    ));
    step(app.wait_for_gone("id:playlists-list >> text:third_list", IMPORT));
    step(app.wait_for_within("id:guide-row >> text:Alpha One", IMPORT));
    act(&mut app, "first", "Delete");
    step(app.press("text:Delete"));
    // The Playlists page keeps only "Add a playlist".
    step(app.wait_for_gone("id:settings-content >> role:checkbox", IMPORT));
    step(app.wait_for("id:settings-content >> text:Add a playlist"));
    step(app.wait_for_gone("id:guide-channel-name", IMPORT));
    assert_eq!(app.screen().count("id:guide-channel-name").unwrap(), 0);
    assert!(store(&data).sources().unwrap().is_empty());
    assert!(!data.join(format!("last_channel-{}", first_id.0)).exists());
    drop(app);

    // A store that cannot be opened shows the recovery screen.
    // Closing a desktop window retains the independent recording host. This
    // fixture replaces its database, so simulate a full quit before doing so;
    // Windows cannot unlink SQLite files while the native host owns them.
    assert!(iptv_runtime::recordings::host::stop_background_host(&data));
    for f in ["iptv.sqlite", "iptv.sqlite-wal", "iptv.sqlite-shm"] {
        match std::fs::remove_file(data.join(f)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("could not replace synthetic database {f}: {error}"),
        }
    }
    let path = data.join("iptv.sqlite");
    std::fs::create_dir_all(&path).unwrap();
    let legacy_history = data.join("search-history.json");
    std::fs::write(&legacy_history, r#"["synthetic recent search"]"#).unwrap();
    let mut app = start();
    step(app.wait_for_within("id:store-startup-failure", IMPORT));
    step(app.wait_for("text:Patina can’t open your library"));
    step(app.wait_for("id:store-recovery-retry"));
    step(app.press_key("enter"));
    step(app.wait_for("text:Patina still can’t open your library."));
    step(app.press_key("right"));
    step(app.press_key("enter"));
    step(app.wait_for("text:The saved library could not be opened"));
    let screen = app.screen();
    assert!(screen.shows(&path.to_string_lossy()));
    assert!(!screen.shows("Set up your library"));
    std::fs::remove_dir(&path).unwrap();
    step(app.press_key("left"));
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:store-startup-failure", IMPORT));
    step(app.wait_for("text:Set up your library"));
    assert!(!legacy_history.exists());
    assert_eq!(
        store(&data).search_history().unwrap(),
        ["synthetic recent search"]
    );
}

/// A desktop's picked playlist file is read again on refresh: channels
/// added to the file appear (#551). One that is gone keeps its channels
/// and says why.
#[test]
fn a_picked_file_refresh_reads_the_file_again() {
    let Some(home) = isolated!() else { return };
    let streams = "http://stream.example.test";
    let file = home.path().join("list.m3u");
    std::fs::write(&file, playlist(streams, None, &[("p1", "Picked One")])).unwrap();
    let mut app = start();
    step(app.on_pick_paths(vec![file.clone()]));
    step(app.wait_for("id:wizard-welcome"));
    step(app.press("id:wizard-welcome-add"));
    add(&mut app, "list.m3u");
    step(app.wait_for("text:Picked One"));

    std::fs::write(
        &file,
        playlist(streams, None, &[("p1", "Picked One"), ("p2", "Picked Two")]),
    )
    .unwrap();
    rail(&mut app, "Playlists");
    step(app.wait_for("text:/^Playlist file · 1 channel( · |$)/"));
    act(&mut app, "list", "Refresh now");
    step(app.wait_for_import("text:/^Playlist file · 2 channels( · |$)/"));
    to_guide(&mut app);
    step(app.wait_for("text:Picked Two"));

    std::fs::remove_file(&file).unwrap();
    rail(&mut app, "Playlists");
    act(&mut app, "list", "Refresh now");
    step(app.wait_for_import("text:/the playlist file could not be opened/"));
    assert!(
        app.screen()
            .matches("text:/^Playlist file · 2 channels( · |$)/")
            .unwrap(),
        "the channels stay"
    );
    open_actions(&mut app, "list");
    step(app.wait_for("text:Change file…"));
}

/// A file playlist's quick menu (a long press on its Settings row) offers
/// its file next to Refresh now, as its full actions do (#561).
#[test]
fn a_file_playlists_quick_menu_offers_its_file() {
    let Some(home) = isolated!() else { return };
    let file = home.path().join("list.m3u");
    let body = playlist("http://stream.example.test", None, &[("p1", "Picked One")]);
    std::fs::write(&file, body).unwrap();
    let mut app = start();
    step(app.on_pick_paths(vec![file]));
    step(app.wait_for("id:wizard-welcome"));
    step(app.press("id:wizard-welcome-add"));
    add(&mut app, "list.m3u");
    step(app.wait_for("text:Picked One"));
    rail(&mut app, "Playlists");
    step(app.long_press("id:settings-content >> role:checkbox[/^list · /]"));
    step(app.wait_for("id:playlist-menu-panel >> text:Refresh now"));
    step(app.wait_for("id:playlist-menu-panel >> text:Change file…"));
}

/// A device without a document picker (a TV's framework stubs) offers no
/// file action that would open nothing: no file type in the wizard, and
/// no Locate or Replace for a saved copy, in either menu (#561).
#[test]
fn a_device_without_a_file_picker_offers_no_file() {
    let Some(_home) = isolated!() else { return };
    let body = playlist("http://stream.example.test", None, &[("p1", "Picked One")]);
    let mut app = start();
    app.on_pick(move |_| {
        vec![PickedFile::new(
            "list.m3u",
            "audio/x-mpegurl",
            ImageData::new(body.clone().into_bytes()),
        )]
    });
    step(app.wait_for("id:wizard-welcome"));
    step(app.press("id:wizard-welcome-add"));
    add(&mut app, "list.m3u");
    step(app.wait_for("text:Picked One"));
    drop(app);

    iptv_app::set_pickers_for_test(iptv_app::Pickers::NONE);
    let mut app = start();
    step(app.wait_for_within("text:Picked One", IMPORT));
    let file_actions = ["Locate file…", "Replace file…", "Change file…"];
    rail(&mut app, "Playlists");
    step(app.long_press("id:settings-content >> role:checkbox[/^list · /]"));
    // Hide follows the saved copy's file action in both menus. The refresh
    // label can still read “Refreshing…” while startup publishes the import.
    step(app.wait_for("id:playlist-menu-panel >> text:Hide"));
    for action in file_actions {
        assert!(
            !app.screen().matches(&format!("text:{action}")).unwrap(),
            "quick menu: {action}"
        );
    }
    step(app.back());
    step(app.open_playlist_actions("list"));
    step(app.wait_for("id:playlist-actions-list >> text:Hide"));
    for action in file_actions {
        assert!(
            !app.screen().matches(&format!("text:{action}")).unwrap(),
            "actions: {action}"
        );
    }
    to_guide(&mut app);
    rail(&mut app, "Playlists");
    step(app.press("id:settings-content >> text:Add a playlist"));
    step(app.press("id:wizard-source-type"));
    step(app.wait_for("text:Xtream Codes login"));
    assert!(
        !app.screen().matches("text:Playlist file").unwrap(),
        "no file type"
    );
}
