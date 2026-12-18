//! The actual guide context menu opens independent players without tuning main.
use crate::AppHeadlessExt;
use crate::personalization::step;
use iptv_app::{PlaybackContinuation, watch_playback_continuation};
use iptv_providers::{
    SecretUrl,
    model::{M3uSourceConfig, Source, SourceConfig},
};
use iptv_store_sqlite::SourcePolicy;
use nsh_core::{
    EventKind, EventPayload, MountItem, NodeId, Point, Size, element::Root, prelude::*,
};
use nsh_engine::EngineConfig;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SWITCH_DELAY: Duration = Duration::from_millis(500);

type Props = Arc<Mutex<HashMap<NodeId, HashMap<String, Value>>>>;

fn player_node(props: &Props, surface: usize) -> NodeId {
    let props = props.lock().unwrap();
    *props
        .iter()
        .find(|(_, values)| values.get("popupSurface") == Some(&json!(surface)))
        .expect("the persistent player for this surface")
        .0
}

fn prop(props: &Props, surface: usize, name: &str) -> Value {
    let id = player_node(props, surface);
    props.lock().unwrap()[&id][name].clone()
}

fn pip_host(props: &Props, surface: usize) -> NodeId {
    *props
        .lock()
        .unwrap()
        .iter()
        .find(|(_, values)| values.get("surface") == Some(&json!(surface)))
        .expect("the persistent auxiliary video host")
        .0
}

/// A player window's video fills that window while full screen or compact,
/// whatever size the main window is.
fn assert_video_fills_window(app: &mut crate::Headless, session: u64) {
    app.settle();
    let nodes = app.screen().layout_nodes();
    let find = |id: String| {
        nodes
            .iter()
            .find(|node| node.test_id.as_deref() == Some(id.as_str()))
            .unwrap_or_else(|| panic!("no {id}"))
            .bounds
            .size
    };
    let window = find(format!("auxiliary-player-{session}"));
    let video = find(format!("auxiliary-video-{session}"));
    assert_eq!(video, window, "player window {session}");
}

fn has_published_source(props: &Props, surface: usize) -> bool {
    let props = props.lock().unwrap();
    props.values().any(|values| {
        values.get("popupSurface") == Some(&json!(surface))
            && values.get("source").is_some_and(|value| !value.is_null())
    })
}

fn open_in_new_window(app: &mut crate::Headless) {
    let open_item = "id:menu-panel >> role:menuitem[Open in new window]";
    step(app.wait_for(open_item));
    // After a relay retires, the recording store's one-second refresh
    // recomputes available connections for the open menu.
    step(app.run_until(
        "Open in new window enabled",
        Duration::from_secs(5),
        |screen| {
            screen
                .accessibility_state(open_item)
                .is_ok_and(|state| !state.disabled)
        },
    ));
    step(app.press(open_item));
}

fn compact_prop(props: &Props, surface: usize) -> Value {
    let id = pip_host(props, surface);
    props.lock().unwrap()[&id]["compact"].clone()
}

fn enter_popup_pip(app: &mut crate::Headless, session: u64) {
    step(app.hover(&format!("id:auxiliary-player-{session} >> label:Video")));
    let button = format!("id:auxiliary-player-{session} >> label:Picture in picture");
    if !app.screen().matches(&button).unwrap() {
        step(app.press(&format!("id:auxiliary-player-{session} >> label:Video")));
    }
    step(app.wait_for(&button));
    step(app.press(&button));
    step(app.wait_for(&format!("id:auxiliary-player-{session} >> id:pip-video")));
}

#[test]
fn guide_context_menu_opens_auxiliary_players_and_browsing_keeps_main_playback() {
    let Some(home) = isolated!() else { return };
    let _ = env_logger::Builder::new()
        .filter_level(log::LevelFilter::Off)
        .filter_module(
            "iptv_runtime::recordings::shared::source_preparation",
            log::LevelFilter::Debug,
        )
        .filter_module("iptv_app::source_publication", log::LevelFilter::Debug)
        .format_timestamp_millis()
        .is_test(true)
        .try_init();
    let (app, props, _server) = launch(&home);
    guide_context_menu_scenario(app, props);
}

#[test]
fn a_player_windows_star_offers_undo_in_that_window() {
    let Some(home) = isolated!() else { return };
    let (mut app, _, _server) = launch(&home);
    step(app.wait_for("id:guide-row >> text:Local A"));
    step(app.right_click("id:guide-row >> text:Local A"));
    step(app.press("id:menu-panel >> text:Add to favorites"));
    step(app.wait_for("role:button[Remove Local A from favorites]"));
    step(app.right_click("id:guide-row >> text:Local B"));
    open_in_new_window(&mut app);

    let guide = "id:auxiliary-player-1 >> label:TV guide";
    step(app.hover("id:auxiliary-player-1 >> label:Video"));
    step(app.press(guide));
    let star = "id:auxiliary-player-1 >> role:button[Remove Local A from favorites]";
    step(app.press(star));
    let undo = "id:auxiliary-player-1 >> id:window-notice >> id:toast-action";
    step(app.wait_for(undo));
    assert!(
        !app.screen()
            .matches("id:app-notice >> id:toast-action")
            .unwrap()
    );
    step(app.wait_for_gone(star, Duration::from_secs(5)));
    step(app.press(undo));
    step(app.wait_for(star));
}

#[test]
fn a_player_window_stays_open_when_its_channel_leaves_the_guide() {
    let Some(home) = isolated!() else { return };
    let file = home.path().join("generated.m3u");
    let (mut app, props, _server) = launch_source(&home, crate::personalization::M3U, Some(&file));
    step(app.wait_for("id:guide-row >> text:Local A"));
    step(app.right_click("id:guide-row >> text:Local B"));
    open_in_new_window(&mut app);
    step(
        app.wait_outside("the window plays", Duration::from_secs(5), || {
            iptv_app::player_has_source(1) && has_published_source(&props, 1)
        }),
    );

    // The playlist update removes the channel the window plays.
    let text = std::fs::read_to_string(&file).unwrap();
    let kept: Vec<&str> = text.split_inclusive('\n').collect();
    let at = kept
        .iter()
        .position(|line| line.trim_end().ends_with(",Local B"))
        .unwrap();
    std::fs::write(&file, [&kept[..at], &kept[at + 2..]].concat().concat()).unwrap();
    step(app.open_playlist_actions("Generated guide"));
    step(app.wait_for_import("id:playlist-actions-list >> text:Refresh now"));
    step(app.press("id:playlist-actions-list >> text:Refresh now"));

    // The import's progress loop sleeps on app time.
    step(
        app.run_until("the window's player stops", Duration::from_secs(10), |_| {
            !iptv_app::player_has_source(1)
        }),
    );
    app.settle();
    assert!(
        app.window_state("player-window-1").unwrap().is_some(),
        "the window stays open"
    );
    let guide = "id:auxiliary-player-1 >> id:guide-row";
    step(app.wait_for(&format!("{guide} >> text:Local A")));
    assert!(
        !app.screen()
            .matches(&format!("{guide} >> text:Local B"))
            .unwrap()
    );
}

/// The generated three-channel playlist (three streams at once), on a
/// 1920×1080 desktop whose headless host acknowledges each load; the props
/// each native view was given, by node.
fn launch(home: &crate::isolated::Home) -> (crate::Headless, Props, crate::support::Server) {
    launch_with_playlist(home, crate::personalization::M3U)
}

fn launch_with_playlist(
    home: &crate::isolated::Home,
    playlist: &str,
) -> (crate::Headless, Props, crate::support::Server) {
    launch_source(home, playlist, None)
}

/// With `file`, the playlist is an M3U file there that a refresh reads again;
/// without, a catalog playlist that offers Movies and Shows.
fn launch_source(
    home: &crate::isolated::Home,
    playlist: &str,
    file: Option<&std::path::Path>,
) -> (crate::Headless, Props, crate::support::Server) {
    let root = home.data_dir();
    std::fs::create_dir_all(&root).unwrap();
    let mut settings = iptv_settings::Settings::new();
    settings
        .set("guide.stay_on_guide", iptv_settings::Value::Bool(true))
        .unwrap();
    let mut store = crate::isolated::open_database(root.join("iptv.sqlite")).unwrap();
    let source = store
        .add_source(&Source {
            name: "Generated guide".into(),
            config: SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new(file.map_or_else(
                    || "http://playlist.example.test/generated.m3u".into(),
                    |file| file.to_string_lossy().into_owned(),
                )),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        })
        .unwrap();
    // A loopback 404 drives the shared-input probe to its normal fallback
    // without DNS. The headless host below acknowledges the published loads.
    let server = crate::support::Server::start(&[]);
    let playlist = playlist.replace("http://example.test/", &server.url("/"));
    if let Some(file) = file {
        std::fs::write(file, &playlist).unwrap();
    }
    let parsed = iptv_providers::m3u::parse_m3u(&playlist);
    store
        .replace_catalog(source, &parsed.groups, &parsed.channels.items, &[], &[])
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
    store.set_active_source(source).unwrap();
    drop(store);
    // As an Xtream Codes playlist it offers Movies and Shows.
    if file.is_none() {
        crate::personalization::as_catalog_playlist(&root.join("iptv.sqlite"), source);
    }
    // This fixture intentionally plays three independent synthetic channels.
    settings
        .set("playlists.max_connections", iptv_settings::Value::Int(3))
        .unwrap();
    std::fs::write(root.join("settings.json"), settings.to_json_string()).unwrap();
    let mut config = EngineConfig::new(Root::of::<iptv_app::App>());
    config.viewport = Size::new(px(1920.0), px(1080.0));
    config.environment.os = if cfg!(target_os = "macos") {
        nsh_core::platform::Os::MacOs
    } else {
        nsh_core::platform::Os::Linux
    };
    let mut app = crate::Headless::start_controlled(config).unwrap();
    assert!(app.clock().is_manual());
    let props: Props = Arc::default();
    let observed = props.clone();
    let control = app.engine().control().clone();
    app.observe(move |_, batch| {
        let mut observed = observed.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::ComponentProps { id, props } => {
                    let entry = observed.entry(*id).or_default();
                    for (name, value) in props {
                        entry.insert(name.to_string(), value.clone().unwrap_or(Value::Null));
                    }
                    // This scenario models successful playback. A headless
                    // host must acknowledge each load or normal stall recovery
                    // reopens it after 15 seconds on slower runners.
                    if entry.contains_key("popupSurface")
                        && props.iter().any(|(name, value)| {
                            name.as_ref() == "source"
                                && value.as_ref().is_some_and(|v| !v.is_null())
                        })
                    {
                        control.dispatch_event(
                            *id,
                            EventKind::NativeEvent,
                            EventPayload::Native {
                                name: "state".into(),
                                data: json!({ "state": "ready" }),
                            },
                        );
                    }
                }
                MountItem::Delete { id } => {
                    observed.remove(id);
                }
                _ => {}
            }
        }
    });
    (app, props, server)
}

fn guide_context_menu_scenario(mut app: crate::Headless, props: Props) {
    step(app.wait_for("id:guide-row >> text:Local A"));
    step(app.press("id:guide-row >> text:Local A"));
    step(app.run_for(SWITCH_DELAY));
    step(
        app.wait_outside("main preview plays", Duration::from_secs(5), || {
            iptv_app::player_has_source(0) && has_published_source(&props, 0)
        }),
    );
    // A context-click must select B without watching it in the main player.
    step(app.right_click("id:guide-row >> text:Local B"));
    step(app.wait_for("text:Open in new window"));
    let main_opens = iptv_app::player_opens(0);
    step(app.press("text:Open in new window"));
    step(app.wait_outside(
        "the auxiliary source is published",
        Duration::from_secs(5),
        || iptv_app::player_has_source(1) && has_published_source(&props, 1),
    ));
    // It opens at the main window's size, less at most a title bar where
    // that fills the display.
    let opened = app.window_state("player-window-1").unwrap().unwrap();
    let from = app.window_state("main").unwrap().unwrap();
    let (opened, from) = (opened.content_bounds.size, from.content_bounds.size);
    assert_eq!(opened.width, from.width);
    assert!(
        (from.height.0 - 32.0..=from.height.0).contains(&opened.height.0),
        "opened {opened:?}, from {from:?}"
    );
    assert!(iptv_app::player_has_source(1));
    step(app.wait_for("label:Play or pause"));
    assert!(app.screen().matches("id:play-bar-play-pause").unwrap());
    let main_source = prop(&props, 0, "source");
    let auxiliary_source = prop(&props, 1, "source");
    let auxiliary_node = player_node(&props, 1);
    let main_mode = app.window_state("main").unwrap().unwrap().mode;
    step(app.play_bar_option("Full screen"));
    assert_eq!(
        app.window_state("player-window-1").unwrap().unwrap().mode,
        nsh_core::desktop::WindowMode::FullScreen
    );
    assert_eq!(app.window_state("main").unwrap().unwrap().mode, main_mode);
    step(app.press_key("escape"));
    assert_eq!(
        app.window_state("player-window-1").unwrap().unwrap().mode,
        nsh_core::desktop::WindowMode::Normal
    );

    // These are the original player's controls, rather than a separate toolbar.
    step(app.press("label:Play or pause"));
    assert_eq!(prop(&props, 1, "paused"), json!(true));
    assert_eq!(prop(&props, 0, "paused"), json!(false));
    assert_eq!(iptv_app::player_opens(0), main_opens);
    step(app.press("label:Play or pause"));
    assert_eq!(prop(&props, 1, "paused"), json!(false));

    // Keyboard playback and sound shortcuts belong to the focused popup.
    step(app.press_key("space"));
    assert_eq!(prop(&props, 1, "paused"), json!(true));
    assert_eq!(prop(&props, 0, "paused"), json!(false));
    step(app.press_key("space"));
    step(app.press_key("ctrl+down"));
    assert_eq!(prop(&props, 1, "volume"), json!(95));
    assert_eq!(prop(&props, 0, "volume"), json!(100));
    step(app.press_key("ctrl+up"));
    step(app.hover("id:auxiliary-player-1 >> label:Video"));
    if !app
        .screen()
        .matches("id:auxiliary-player-1 >> id:play-bar-play-pause")
        .unwrap()
    {
        step(app.press("id:auxiliary-player-1 >> label:Video"));
    }

    // A main-window editor is not an invisible overlay in this player.
    let channel_menu = "id:menu-panel >> text:Open in new window";
    step(app.right_click("id:guide-ui >> role:cell[No information] >> nth=1"));
    step(app.wait_for(channel_menu));
    step(app.back());
    step(app.wait_for_gone(channel_menu, Duration::from_secs(3)));
    step(app.right_click("id:guide-ui >> id:guide-header-program"));
    step(app.press("id:menu-panel >> text:Manage favorites…"));
    step(app.wait_for("text:Tap a channel to add or remove it"));
    step(app.hover("text:Tap a channel to add or remove it"));
    // The auxiliary play bar hides on its idle timer once the pointer leaves.
    let idle = Duration::from_millis(iptv_presentation::play_bar::HIDE_AFTER_MS);
    step(
        app.run_until("auxiliary play bar hidden", idle * 2, |screen| {
            !screen
                .matches("id:auxiliary-player-1 >> label:Play or pause")
                .unwrap()
        }),
    );
    step(app.hover("id:auxiliary-player-1 >> label:Video"));
    step(app.wait_for("id:auxiliary-player-1 >> label:Play or pause"));
    step(app.press("id:auxiliary-player-1 >> label:Play or pause"));
    assert_eq!(prop(&props, 1, "paused"), json!(true));
    assert_eq!(prop(&props, 0, "paused"), json!(false));
    step(app.press_key("space"));
    assert_eq!(prop(&props, 1, "paused"), json!(false));
    step(app.press("text:Done"));
    step(app.hover("id:auxiliary-player-1 >> label:Video"));
    if !app
        .screen()
        .matches("id:auxiliary-player-1 >> id:play-bar-play-pause")
        .unwrap()
    {
        step(app.press("id:auxiliary-player-1 >> label:Video"));
    }

    // Main-window on-demand browsing must never become the auxiliary window's
    // invisible overlay or capture its keyboard. Both catalog kinds use VOD.
    for section in ["Movies", "Shows"] {
        step(app.right_click("id:guide-ui >> label:Local A"));
        step(app.back());
        step(app.wait_for_gone("text:Open in new window", Duration::from_secs(3)));
        assert!(app.window_state("player-window-1").unwrap().is_some());
        step(app.press_key("tab"));
        step(app.press_key("left"));
        step(app.press(&format!("id:navigation-rail >> label:{section}")));
        step(app.wait_for("id:vod-screen"));
        step(app.hover("id:auxiliary-player-1 >> label:Video"));
        if !app
            .screen()
            .matches("id:auxiliary-player-1 >> label:Play or pause")
            .unwrap()
        {
            step(app.press("id:auxiliary-player-1 >> label:Video"));
        }
        step(app.wait_for("id:auxiliary-player-1 >> label:Play or pause"));
        step(app.press("id:auxiliary-player-1 >> label:Play or pause"));
        assert_eq!(prop(&props, 1, "paused"), json!(true));
        assert_eq!(prop(&props, 0, "paused"), json!(false));
        step(app.press_key("space"));
        assert_eq!(prop(&props, 1, "paused"), json!(false));
        assert_eq!(prop(&props, 0, "source"), main_source);
        assert_eq!(prop(&props, 1, "source"), auxiliary_source);
        assert_eq!(player_node(&props, 1), auxiliary_node);
        assert!(app.screen().matches("id:vod-screen").unwrap());
        step(app.press("id:vod-screen >> label:Close"));
        step(app.wait_for_gone("id:vod-screen", Duration::from_secs(3)));
    }
    step(app.hover("id:auxiliary-player-1 >> label:Video"));
    if !app
        .screen()
        .matches("id:auxiliary-player-1 >> id:play-bar-play-pause")
        .unwrap()
    {
        step(app.press("id:auxiliary-player-1 >> label:Video"));
    }

    // The two windows report distinct tracks, and the chooser routes back to B.
    let engine_control = app.engine().control().clone();
    let report_audio = move |node, audio: Value, selected: &str| {
        engine_control.dispatch_event(
            node,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: "tracks".into(),
                data: json!({
                    "video": [],
                    "audio": audio,
                    "text": [],
                    "selected": {"video": "auto", "audio": selected, "text": "off"}
                }),
            },
        );
    };
    report_audio(
        player_node(&props, 0),
        json!([
            {"id": "main-1", "label": "Main window dialogue"},
            {"id": "main-2", "label": "Main window commentary"}
        ]),
        "main-1",
    );
    report_audio(
        auxiliary_node,
        json!([
            {"id": "a1", "label": "First synthetic audio"},
            {"id": "a2", "label": "Second synthetic audio"}
        ]),
        "a1",
    );
    step(app.wait_for("id:auxiliary-player-1 >> id:play-bar-tracks"));
    step(app.press("id:auxiliary-player-1 >> id:play-bar-tracks"));
    let chooser = app.screen().layout_nodes().into_iter().find(|node| {
        node.test_id.as_deref() == Some("chooser-items") && node.bounds.size.height.0 > 0.0
    });
    assert!(
        chooser.is_some(),
        "the auxiliary chooser keeps a non-zero viewport"
    );
    // Subtitles first, saying there are none (#486); its Audio row opens
    // the audio tracks.
    let audio_link = "id:auxiliary-player-1 >> id:chooser-items >> text:/Audio$/";
    step(app.wait_for("id:auxiliary-player-1 >> text:/No subtitles available$/"));
    step(app.press(audio_link));
    step(app.wait_for("text:/Second synthetic audio/"));
    assert_eq!(
        app.screen()
            .count("id:auxiliary-player-1 >> text:/Main window (dialogue|commentary)/")
            .unwrap(),
        0,
    );
    step(app.press_key("escape"));
    assert!(app.window_state("player-window-1").unwrap().is_some());
    assert!(
        !app.screen()
            .matches("text:/Second synthetic audio/")
            .unwrap()
    );
    step(app.press("id:auxiliary-player-1 >> id:play-bar-tracks"));
    step(app.press(audio_link));
    step(app.wait_for("text:/Second synthetic audio/"));
    let main_audio_before = prop(&props, 0, "audioTrack");
    report_audio(
        auxiliary_node,
        json!([
            {"id": "a2", "label": "Updated second synthetic audio"},
            {"id": "a1", "label": "First synthetic audio"}
        ]),
        "a1",
    );
    let updated = "id:auxiliary-player-1 >> text:/Updated second synthetic audio/";
    step(app.wait_for(updated));
    step(app.press(updated));
    assert_eq!(prop(&props, 1, "audioTrack"), json!("a2"));
    assert_eq!(prop(&props, 0, "audioTrack"), main_audio_before);

    // Drag the original volume control in B. Other players keep their level.
    let volume_bar = app
        .screen()
        .layout_nodes()
        .into_iter()
        .rev()
        .find(|node| {
            node.text.is_none()
                && !node.hidden
                && node.bounds.size.width.0 == 96.0
                && node.bounds.size.height.0 == 24.0
        })
        .expect("B's volume touch area")
        .id;
    step(app.drag(
        &format!("view:{volume_bar}"),
        Point::new(px(-20.0), px(0.0)),
    ));
    assert!(prop(&props, 1, "volume").as_u64().unwrap() < 100);
    assert_eq!(prop(&props, 0, "volume"), json!(100));
    // B's volume turns B's sound on and leaves the main player heard: each
    // player's sound is its own (#1199).
    assert_eq!(prop(&props, 0, "muted"), json!(false));
    assert_eq!(prop(&props, 1, "muted"), json!(false));

    // The main Mute mutes the main player alone, and unmuting it brings its
    // sound back with B's unchanged.
    step(app.press("id:guide-ui >> label:Local A"));
    step(app.hover("label:Video >> nth=0"));
    step(app.wait_for("id:play-bar-layer >> label:Mute >> nth=0"));
    step(app.press("id:play-bar-layer >> label:Mute >> nth=0"));
    assert_eq!(prop(&props, 0, "muted"), json!(true));
    assert_eq!(prop(&props, 1, "muted"), json!(false));
    step(app.press("id:play-bar-layer >> label:Mute >> nth=0"));
    assert_eq!(prop(&props, 0, "muted"), json!(false));
    assert_eq!(prop(&props, 1, "muted"), json!(false));
    // B's Mute turns B's sound off alone.
    step(app.hover("id:auxiliary-player-1 >> label:Video"));
    step(app.press("id:auxiliary-player-1 >> label:Mute"));
    assert_eq!(prop(&props, 0, "muted"), json!(false));
    assert_eq!(prop(&props, 1, "muted"), json!(true));
    let nodes = app.screen().layout_nodes();
    let main_volume = nodes
        .iter()
        .rev()
        .find(|node| {
            if node.text.is_some()
                || node.hidden
                || node.bounds.size.width.0 != 96.0
                || node.bounds.size.height.0 != 24.0
            {
                return false;
            }
            let mut ancestor = *node;
            while let Some(parent) = nodes
                .iter()
                .find(|p| p.id == ancestor.parent && p.id != ancestor.id)
            {
                if parent.test_id.as_deref() == Some("auxiliary-player-1") {
                    return false;
                }
                ancestor = parent;
            }
            true
        })
        .unwrap()
        .id;
    step(app.drag(
        &format!("view:{main_volume}"),
        Point::new(px(-20.0), px(0.0)),
    ));
    assert_eq!(prop(&props, 0, "muted"), json!(false));
    assert_eq!(
        prop(&props, 1, "muted"),
        json!(true),
        "the main slider moves only the main player"
    );
    step(app.press("id:play-bar-layer >> label:TV guide >> nth=0"));
    assert_eq!(prop(&props, 0, "source"), main_source);
    assert_eq!(prop(&props, 1, "source"), auxiliary_source);
    assert_eq!(player_node(&props, 1), auxiliary_node);

    // Channel changes use the auxiliary runtime slot, including connection
    // accounting; aliasing its stream into the original controls is not enough.
    let auxiliary_opens = iptv_app::player_opens(1);
    step(app.press("label:Channel list"));
    step(app.press("id:auxiliary-player-1 >> id:channel-list >> text:/^◂/"));
    step(app.press("id:auxiliary-player-1 >> id:channel-list-groups >> text:Sport"));
    assert!(
        app.screen()
            .matches("id:guide-row >> text:Local B")
            .unwrap(),
        "browsing Sport in B must preserve the main guide's All channels list"
    );
    assert!(
        !app.screen()
            .matches("id:auxiliary-player-1 >> id:channel-list >> text:/Local B/")
            .unwrap()
    );
    step(app.press("id:auxiliary-player-1 >> id:channel-list-groups >> text:All channels"));
    step(app.wait_for("id:auxiliary-player-1 >> id:channel-list >> text:/Local A/"));
    step(app.press("id:auxiliary-player-1 >> id:channel-list >> text:/Local A/"));
    step(app.run_for(SWITCH_DELAY));
    step(
        app.wait_outside("auxiliary channel changed", Duration::from_secs(5), || {
            iptv_app::player_opens(1) > auxiliary_opens
                && has_published_source(&props, 1)
                && prop(&props, 1, "source") != auxiliary_source
        }),
    );
    assert_eq!(iptv_app::player_opens(0), main_opens);
    step(app.press("id:auxiliary-player-1 >> id:channel-list-beside"));
    step(app.press("id:auxiliary-player-1 >> label:Video"));
    step(app.wait_for("label:Channel list"));
    step(app.press("label:Channel list"));
    step(app.wait_for("id:auxiliary-player-1 >> id:channel-list >> text:/Local B/"));
    let opens_before_b = iptv_app::player_opens(1);
    let source_before_b = prop(&props, 1, "source");
    step(app.press("id:auxiliary-player-1 >> id:channel-list >> text:/Local B/"));
    step(app.run_for(SWITCH_DELAY));
    step(app.wait_outside(
        "auxiliary channel returned to Local B",
        Duration::from_secs(60),
        || {
            iptv_app::player_opens(1) > opens_before_b
                && has_published_source(&props, 1)
                && prop(&props, 1, "source") != source_before_b
        },
    ));
    step(app.press("id:auxiliary-player-1 >> id:channel-list-beside"));

    assert_eq!(
        iptv_app::player_opens(0),
        main_opens,
        "opening B must not retune A"
    );
    assert!(!app.screen().matches("id:multiview-tile").unwrap());
    step(app.right_click("id:guide-row >> text:Local C"));
    step(app.wait_for("text:Open in new window"));
    step(app.press("text:Open in new window"));
    step(app.wait_outside(
        "the third source is published",
        Duration::from_secs(5),
        || iptv_app::player_has_source(2) && has_published_source(&props, 2),
    ));
    assert!(app.window_state("player-window-2").unwrap().is_some());
    assert!(iptv_app::player_has_source(1) && iptv_app::player_has_source(2));
    let third_source = prop(&props, 2, "source");
    let third_node = player_node(&props, 2);
    assert_eq!(iptv_app::player_opens(0), main_opens);

    assert_video_fills_window(&mut app, 1);

    // PiP changes the existing player window, rather than mounting another
    // video host/window or opening another stream. Both can be compact at once.
    let original = app.window_state("player-window-1").unwrap().unwrap();
    let original_c = app.window_state("player-window-2").unwrap().unwrap();
    let b_host = pip_host(&props, 1);
    let c_host = pip_host(&props, 2);
    let b_opens = iptv_app::player_opens(1);
    let c_opens = iptv_app::player_opens(2);
    enter_popup_pip(&mut app, 1);
    assert_eq!(compact_prop(&props, 1), json!(true));
    assert_eq!(compact_prop(&props, 2), json!(false));
    let compact = app.window_state("player-window-1").unwrap().unwrap();
    assert_eq!(compact.bounds.size, Size::new(px(600.0), px(338.0)));
    // And follows that window as it is resized.
    assert_video_fills_window(&mut app, 1);
    step(app.press_key("space"));
    assert_eq!(prop(&props, 1, "paused"), json!(true));
    assert_eq!(prop(&props, 2, "paused"), json!(false));
    // Compact keyboard input must not zap or open unsupported screens.
    step(app.press_key("down"));
    step(app.press_key("/"));
    step(app.press_key("f"));
    assert_eq!(compact_prop(&props, 1), json!(true));
    assert_eq!(iptv_app::player_opens(1), b_opens);
    step(app.press_key("space"));
    assert!(
        !app.screen().matches("id:main-pip").unwrap(),
        "the main window is independent"
    );
    assert_eq!(
        app.window_state("player-window-2").unwrap().unwrap().bounds,
        original_c.bounds
    );
    step(app.hover("id:auxiliary-player-1 >> id:pip-video"));
    step(app.press("id:auxiliary-player-1 >> id:pip-play"));
    assert_eq!(prop(&props, 1, "paused"), json!(true));
    assert_eq!(prop(&props, 2, "paused"), json!(false));
    step(app.press("id:auxiliary-player-1 >> id:pip-play"));
    enter_popup_pip(&mut app, 2);
    assert_eq!(compact_prop(&props, 1), json!(true));
    assert_eq!(compact_prop(&props, 2), json!(true));
    step(app.hover("id:auxiliary-player-1 >> id:pip-video"));
    step(app.press("id:auxiliary-player-1 >> id:pip-back"));
    assert_eq!(
        app.window_state("player-window-1")
            .unwrap()
            .unwrap()
            .placement,
        original.placement
    );
    assert_eq!(compact_prop(&props, 1), json!(false));
    assert_eq!(compact_prop(&props, 2), json!(true));
    assert!(
        app.screen()
            .matches("id:auxiliary-player-1 >> label:Picture in picture")
            .unwrap()
    );
    // Escape restores this popup, rather than closing it or affecting C/main.
    enter_popup_pip(&mut app, 1);
    step(app.press_key("backspace"));
    assert_eq!(compact_prop(&props, 1), json!(false));
    assert_eq!(compact_prop(&props, 2), json!(true));
    enter_popup_pip(&mut app, 1);
    step(app.press_key("escape"));
    assert_eq!(compact_prop(&props, 1), json!(false));
    assert_eq!(compact_prop(&props, 2), json!(true));
    // The same restore behavior applies to a double click on compact video.
    enter_popup_pip(&mut app, 1);
    step(app.press("id:auxiliary-player-1 >> id:pip-video"));
    step(app.press("id:auxiliary-player-1 >> id:pip-video"));
    assert_eq!(compact_prop(&props, 1), json!(false));
    assert_eq!(pip_host(&props, 1), b_host);
    assert_eq!(pip_host(&props, 2), c_host);
    assert_eq!(player_node(&props, 1), auxiliary_node);
    assert_eq!(player_node(&props, 2), third_node);
    assert_eq!(iptv_app::player_opens(0), main_opens);
    assert_eq!(iptv_app::player_opens(1), b_opens);
    assert_eq!(iptv_app::player_opens(2), c_opens);

    // A fullscreen popup can enter compact mode and restore its own mode.
    step(app.press("id:auxiliary-player-1 >> id:play-bar-fullscreen"));
    enter_popup_pip(&mut app, 1);
    step(app.hover("id:auxiliary-player-1 >> id:pip-video"));
    step(app.press("id:auxiliary-player-1 >> id:pip-back"));
    assert_eq!(
        app.window_state("player-window-1").unwrap().unwrap().mode,
        nsh_core::desktop::WindowMode::FullScreen
    );
    step(app.press("id:auxiliary-player-1 >> id:play-bar-fullscreen"));

    // The main window's picture in picture is the same compact window,
    // independent of C's, already compact.
    step(app.press("id:guide-ui >> label:Local A"));
    step(app.hover("id:app-ui >> label:Video"));
    if !app
        .screen()
        .matches("id:app-ui >> label:Picture in picture")
        .unwrap()
    {
        step(app.press("id:app-ui >> label:Video"));
    }
    step(app.press("id:app-ui >> label:Picture in picture"));
    step(app.wait_for("id:main-pip >> id:pip-video"));
    assert!(
        app.window_state("pip").unwrap().is_none(),
        "no window of its own"
    );
    assert_eq!(compact_prop(&props, 2), json!(true));
    step(app.hover("id:main-pip >> id:pip-video"));
    step(app.press("id:main-pip >> id:pip-back"));
    assert!(!app.screen().matches("id:main-pip").unwrap());
    assert_eq!(compact_prop(&props, 2), json!(true));
    step(app.hover("id:app-ui >> label:Video"));
    if !app.screen().matches("id:app-ui >> label:TV guide").unwrap() {
        step(app.press("id:app-ui >> label:Video"));
    }
    step(app.press("id:app-ui >> label:TV guide"));
    assert_eq!(iptv_app::player_opens(0), main_opens);
    assert_eq!(iptv_app::player_opens(1), b_opens);
    assert_eq!(iptv_app::player_opens(2), c_opens);

    // Opening an existing auxiliary channel must not start another player.
    let second_opens = iptv_app::player_opens(1);
    step(app.right_click("id:guide-row >> text:Local B"));
    step(app.wait_for("text:Open in new window"));
    step(app.press("text:Open in new window"));
    assert_eq!(iptv_app::player_opens(1), second_opens);
    enter_popup_pip(&mut app, 1);
    step(app.hover("id:auxiliary-player-1 >> id:pip-video"));
    step(app.press("id:auxiliary-player-1 >> id:pip-close"));
    step(app.wait_for_gone("id:auxiliary-player-1", Duration::from_secs(60)));
    step(app.wait_outside(
        "auxiliary-player-1 unmounted",
        Duration::from_secs(60),
        || !props.lock().unwrap().contains_key(&auxiliary_node),
    ));
    step(app.wait_outside(
        "player-window-1 surface freed",
        Duration::from_secs(60),
        || !iptv_app::player_has_source(1),
    ));
    assert!(app.window_state("player-window-1").unwrap().is_none());
    assert!(app.window_state("player-window-2").unwrap().is_some());
    // Unmount can supersede the debug cache's final null-source prop.
    // Assert actual native-player deletion, not the cache's last value.
    assert!(!props.lock().unwrap().contains_key(&auxiliary_node));
    assert!(iptv_app::player_has_source(2));
    assert_eq!(iptv_app::player_opens(0), main_opens);
    assert_eq!(prop(&props, 0, "source"), main_source);
    assert_eq!(prop(&props, 2, "source"), third_source);
    assert_eq!(player_node(&props, 2), third_node);
    assert_eq!(compact_prop(&props, 2), json!(true));

    // Reopen B: reuse its free surface with a fresh session/window identity.
    step(app.right_click("id:guide-row >> text:Local B"));
    open_in_new_window(&mut app);
    step(app.wait_for_within("id:auxiliary-player-3", Duration::from_secs(60)));
    step(
        app.wait_outside("player-window-3 mounted", Duration::from_secs(60), || {
            props.lock().unwrap().iter().any(|(id, values)| {
                *id != auxiliary_node && values.get("popupSurface") == Some(&json!(1))
            }) && iptv_app::player_has_source(1)
                && has_published_source(&props, 1)
        }),
    );
    assert!(app.window_state("player-window-3").unwrap().is_some());
    assert!(app.window_state("player-window-1").unwrap().is_none());
    assert_ne!(player_node(&props, 1), auxiliary_node);
    assert_eq!(player_node(&props, 2), third_node);
    assert_eq!(iptv_app::player_opens(0), main_opens);
    // Its TV guide is its own: the window stays, its player plays on in
    // the preview, and the main window's guide and player are untouched.
    let window = "id:auxiliary-player-3";
    step(app.hover(&format!("{window} >> label:Video")));
    step(app.wait_for(&format!("{window} >> label:TV guide")));
    step(app.press(&format!("{window} >> label:TV guide")));
    step(app.wait_for(&format!(
        "{window} >> id:guide-ui >> id:guide-row >> text:Local A"
    )));
    assert!(app.window_state("player-window-3").unwrap().is_some());
    assert!(iptv_app::player_has_source(1));
    assert!(app.screen().matches("id:app-ui >> id:guide-ui").unwrap());
    assert_eq!(iptv_app::player_opens(0), main_opens);
    // Live TV only: the main window keeps Search, Movies, Shows,
    // Recordings and Settings.
    assert!(
        !app.screen()
            .matches(&format!("{window} >> label:Settings"))
            .unwrap()
    );
    // A channel picked in its guide plays in this window only.
    let before = iptv_app::player_opens(1);
    let before_source = prop(&props, 1, "source");
    step(app.press(&format!("{window} >> id:guide-row >> text:Local A")));
    step(app.run_for(SWITCH_DELAY));
    step(app.wait_outside(
        "the window's guide tunes its own player",
        Duration::from_secs(5),
        || {
            iptv_app::player_opens(1) > before
                && has_published_source(&props, 1)
                && prop(&props, 1, "source") != before_source
        },
    ));
    assert_ne!(prop(&props, 1, "source"), auxiliary_source);
    assert_eq!(prop(&props, 0, "source"), main_source);
    assert_eq!(iptv_app::player_opens(0), main_opens);
    // Its preview: back to full screen, still the same stream.
    let tuned = iptv_app::player_opens(1);
    step(app.press(&format!("{window} >> id:guide-preview")));
    step(app.wait_for(&format!("{window} >> label:Video")));
    assert!(
        !app.screen()
            .matches(&format!("{window} >> id:guide-ui"))
            .unwrap()
    );
    assert_eq!(iptv_app::player_opens(1), tuned);
    step(app.press_window_close("player-window-3"));
    step(app.wait_for_gone("id:auxiliary-player-3", Duration::from_secs(60)));
    step(app.wait_outside(
        "player-window-3 surface freed",
        Duration::from_secs(60),
        || !iptv_app::player_has_source(1),
    ));
    assert!(app.window_state("player-window-3").unwrap().is_none());
    // Stop and G act on this window only, and leave it open on its guide:
    // Stop with nothing playing, G with its channel in the preview. Keyboard
    // actions change its presentation during their own key dispatch.
    // Session 5 is the window that fills the account while 4 is stopped.
    for session in [4, 6] {
        let root = format!("auxiliary-player-{session}");
        step(app.right_click("id:app-ui >> id:guide-row >> text:Local B"));
        open_in_new_window(&mut app);
        step(app.wait_for(&format!("id:{root} >> label:Video")));
        step(app.wait_outside(
            "the reopened window source is published",
            Duration::from_secs(5),
            || iptv_app::player_has_source(1) && has_published_source(&props, 1),
        ));
        step(app.press(&format!("id:{root} >> label:Video")));
        // Unsupported keyboard DVR must not open an invisible input overlay.
        step(app.press_remote_in(nsh_tv::RemoteKey::Record, Some(&root)));
        step(app.press_key("space"));
        assert_eq!(prop(&props, 1, "paused"), json!(true));
        assert_eq!(prop(&props, 0, "paused"), json!(false));
        step(app.press_key("space"));
        if session == 4 {
            step(app.press_remote_in(nsh_tv::RemoteKey::Stop, Some(&root)));
        } else {
            step(app.press_key("g"));
        }
        step(app.wait_for(&format!("id:{root} >> id:guide-ui")));
        let window = format!("player-window-{session}");
        assert!(app.window_state(&window).unwrap().is_some());
        assert_eq!(iptv_app::player_has_source(1), session != 4);
        assert_eq!(iptv_app::player_opens(0), main_opens);
        assert_eq!(player_node(&props, 2), third_node);
        if session == 4 {
            // Stopped, it holds no stream: with the account's three in use
            // (main, C and another window), its guide plays nothing.
            step(app.right_click("id:app-ui >> id:guide-row >> text:Local B"));
            open_in_new_window(&mut app);
            step(
                app.wait_outside("the third stream plays", Duration::from_secs(5), || {
                    iptv_app::player_has_source(3)
                }),
            );
            step(app.press(&format!("id:{root} >> id:guide-row >> text:Local A")));
            step(app.run_for(SWITCH_DELAY));
            step(app.wait_for_within(
                &format!(
                    "id:{root} >> id:window-notice >> text:/No provider connection available/"
                ),
                Duration::from_secs(60),
            ));
            assert!(!iptv_app::player_has_source(1), "the account's limit holds");
            let close = iptv_runtime::boundary_delay::hold_next("playback_retirement", "close");
            step(app.press_window_close("player-window-5"));
            step(app.wait_for_gone("id:auxiliary-player-5", Duration::from_secs(60)));
            step(app.wait_outside(
                "player-window-5 surface freed",
                Duration::from_secs(60),
                || !iptv_app::player_has_source(3),
            ));
            step(app.wait_outside(
                "the closing relay still owns its connection",
                Duration::from_secs(5),
                || close.is_entered(),
            ));
            let waiting =
                iptv_runtime::boundary_delay::hold_next("live_viewing_capacity", "waiting");
            step(app.press(&format!("id:{root} >> id:guide-row >> text:Local A")));
            step(app.run_for(SWITCH_DELAY));
            step(app.wait_outside(
                "the tune waits for stream retirement",
                Duration::from_secs(5),
                || waiting.is_entered(),
            ));
            waiting.release();
            close.release();
            step(app.wait_outside(
                "the stopped window plays again",
                Duration::from_secs(5),
                || iptv_app::player_has_source(1),
            ));
            assert_eq!(prop(&props, 0, "source"), main_source);
        }
        step(app.press_window_close(&window));
        step(app.wait_for_gone(&format!("id:{root}"), Duration::from_secs(60)));
        step(app.wait_outside(
            "auxiliary window surface freed",
            Duration::from_secs(60),
            || !iptv_app::player_has_source(1),
        ));
        assert!(app.window_state(&window).unwrap().is_none());
    }
    // Stop while compact: the window comes back as it was, on its guide.
    step(app.right_click("id:app-ui >> id:guide-row >> text:Local B"));
    open_in_new_window(&mut app);
    step(app.wait_for("id:auxiliary-player-7 >> label:Video"));
    let normal = app.window_state("player-window-7").unwrap().unwrap();
    enter_popup_pip(&mut app, 7);
    step(app.press_remote_in(nsh_tv::RemoteKey::Stop, Some("auxiliary-player-7")));
    step(app.wait_for("id:auxiliary-player-7 >> id:guide-ui"));
    assert_eq!(compact_prop(&props, 1), json!(false));
    assert_eq!(
        app.window_state("player-window-7")
            .unwrap()
            .unwrap()
            .placement,
        normal.placement
    );
    assert!(!iptv_app::player_has_source(1));
    step(app.press_window_close("player-window-7"));
    step(app.wait_for_gone("id:auxiliary-player-7", Duration::from_secs(60)));
    step(app.press_window_close("player-window-2"));
    step(app.wait_for_gone("id:auxiliary-player-2", Duration::from_secs(60)));
    step(app.wait_outside(
        "auxiliary players unmounted",
        Duration::from_secs(60),
        || {
            !props.lock().unwrap().values().any(|values| {
                matches!(
                    values.get("popupSurface").and_then(Value::as_u64),
                    Some(1 | 2)
                )
            })
        },
    ));
    // Check actual native-player deletion. The debug source counter can
    // retain its last value if unmount cancels a pending null-prop update.
    assert!(!props.lock().unwrap().values().any(|values| {
        matches!(
            values.get("popupSurface").and_then(Value::as_u64),
            Some(1 | 2)
        )
    }));
    assert!(iptv_app::player_has_source(0));
}

/// A player window takes channel numbers and Search for its own player,
/// says so in its own notice line, and multiview opens beside it on the
/// surfaces it leaves free (#459).
#[test]
fn a_player_window_takes_numbers_and_search_and_multiview_opens_beside_it() {
    let Some(home) = isolated!() else { return };
    let (mut app, props, server) = launch(&home);
    let root = "auxiliary-player-1";
    step(app.wait_for("id:guide-row >> text:Local A"));
    step(app.press("id:guide-row >> text:Local A"));
    step(app.run_for(Duration::from_millis(500))); // Guide switch delay.
    step(
        app.wait_outside("main preview plays", Duration::from_secs(5), || {
            iptv_app::player_has_source(0) && has_published_source(&props, 0)
        }),
    );
    let main_opens = iptv_app::player_opens(0);
    step(app.right_click("id:guide-row >> text:Local B"));
    step(app.press("text:Open in new window"));
    step(
        app.wait_outside("the window plays Local B", Duration::from_secs(5), || {
            iptv_app::player_has_source(1) && has_published_source(&props, 1)
        }),
    );
    step(app.wait_for(&format!("id:{root} >> label:Video")));

    // A channel number typed in the window: its digits show in its own
    // notice line, not the main window's, and it tunes the window only.
    let window_opens = iptv_app::player_opens(1);
    // The window opened focused: the keyboard's 3 goes to it.
    step(app.press_key("3"));
    step(app.wait_for(&format!("id:{root} >> id:window-notice >> text:3")));
    assert!(!app.screen().matches("id:app-notice").unwrap());
    // Commit the digit, then wait for the batch that delivers Local C.
    // The previous Local B source already differed from the main player.
    step(app.run_for(Duration::from_millis(1_500)));
    let local_c = server.url("/c");
    step(app.wait_outside(
        "the number tunes the window to Local C",
        Duration::from_secs(10),
        || {
            iptv_app::player_opens(1) > window_opens
                && has_published_source(&props, 1)
                && crate::support::upstream_source(&prop(&props, 1, "source"))["url"] == local_c
        },
    ));
    assert_eq!(iptv_app::player_opens(0), main_opens);
    assert_ne!(prop(&props, 1, "source"), prop(&props, 0, "source"));

    // Search opens in the window, over its own guide; its Close closes it
    // there.
    step(app.press_remote_in(nsh_tv::RemoteKey::Search, Some(root)));
    step(app.wait_for(&format!("id:{root} >> id:search-screen")));
    assert!(
        !app.screen()
            .matches("id:app-ui >> id:search-screen")
            .unwrap(),
        "the main window's search stays closed"
    );
    step(app.press(&format!("id:{root} >> id:search-screen >> label:Close")));
    step(app.wait_for_gone(
        &format!("id:{root} >> id:search-screen"),
        Duration::from_secs(3),
    ));

    // Multiview in the main window, beside the window: its next tile takes
    // a free surface (2), and the window plays on untouched.
    let window_source = prop(&props, 1, "source");
    let window_opens = iptv_app::player_opens(1);
    step(app.press("id:app-ui >> id:guide-preview"));
    step(app.hover("id:app-ui >> label:Video"));
    if !app
        .screen()
        .matches("id:app-ui >> label:Multiview")
        .unwrap()
    {
        step(app.press("id:app-ui >> label:Video"));
    }
    step(app.press("id:app-ui >> label:Multiview"));
    let row = "id:multiview-picker >> text:/Local B$/";
    step(app.wait_for(row));
    step(app.press(row));
    step(app.wait_outside(
        "the second tile plays beside the window",
        Duration::from_secs(10),
        || iptv_app::player_has_source(2) && has_published_source(&props, 2),
    ));
    assert!(app.screen().matches("id:multiview-tile >> nth=1").unwrap());
    let tile_source = prop(&props, 2, "source");
    assert_eq!(prop(&props, 1, "source"), window_source);
    assert_eq!(iptv_app::player_opens(1), window_opens);
    assert!(app.window_state("player-window-1").unwrap().is_some());
    // New window from inside the player window opens nothing while the
    // main window's multiview holds the other surfaces.
    step(app.press(&format!("id:{root} >> id:guide-preview")));
    step(app.press_key(if cfg!(target_os = "macos") {
        "cmd+n"
    } else {
        "ctrl+n"
    }));
    app.assert_quiet(Duration::from_millis(300));
    assert!(app.window_state("player-window-2").unwrap().is_none());
    assert_eq!(prop(&props, 2, "source"), tile_source);
    // Leaving multiview (its pointer chrome's Exit) stops its own tile only.
    if !app.screen().matches("label:Exit multiview").unwrap() {
        step(app.press_at(
            "id:app-ui >> label:Video",
            nsh_core::Point::new(px(20.0), px(20.0)),
        ));
    }
    step(app.wait_for("label:Exit multiview"));
    step(app.press("label:Exit multiview"));
    step(app.wait_for_gone("id:multiview-tile", Duration::from_secs(3)));
    step(
        app.wait_outside("the tile's surface stops", Duration::from_secs(5), || {
            !iptv_app::player_has_source(2)
        }),
    );
    assert!(iptv_app::player_has_source(1));
    assert_eq!(prop(&props, 1, "source"), window_source);
    step(app.press_window_close("player-window-1"));
    step(app.wait_for_gone("id:auxiliary-player-1", Duration::from_secs(5)));
}

/// Under a manual clock (so neither the 2.5 s toast timer nor the 1.5 s digit
/// commit can race), toasts clear asymmetric safe areas, lift to the exact
/// scaled 12 dp gap above the play bar in both main and auxiliary windows
/// without moving the play bar or remounting the alert node, return to bottom
/// placement in PiP / when the bar hides, and wrap within narrow safe bounds.
#[test]
fn toast_placement_clears_safe_areas_and_play_bar_without_moving_it() {
    let Some(home) = isolated!() else { return };
    let (mut app, _props, _server) = launch(&home);
    let root = "auxiliary-player-1";
    let desktop_scale = |width: f32, height: f32| {
        let ratio = (height / 1000.0).min(width / 1600.0);
        let raw = 1.0 - 0.45 * (1.0 - ratio);
        ((raw / 0.025).round() * 0.025).clamp(0.8, 1.0)
    };
    let bounds_of = |app: &crate::Headless, selector: &str| {
        let screen = app.screen();
        let id = screen.id(selector).unwrap();
        screen
            .layout_nodes()
            .into_iter()
            .find(|node| node.id == id)
            .unwrap()
            .bounds
    };
    let safe = nsh_core::EdgeInsets {
        top: px(0.0),
        right: px(32.0),
        bottom: px(34.0),
        left: px(16.0),
    };
    step(app.set_environment("asymmetric safe area", move |env| {
        env.safe_area = safe;
    }));
    step(app.wait_for("id:guide-row >> text:Local A"));
    step(app.press("id:guide-row >> text:Local A"));
    app.clock()
        .advance_to(app.clock().now() + Duration::from_secs(3));
    app.settle();
    step(app.wait_outside(
        "the main window plays Local A",
        Duration::from_secs(5),
        || iptv_app::player_has_source(0),
    ));
    step(app.right_click("id:guide-row >> text:Local B"));
    step(app.press("text:Open in new window"));
    app.idle(Duration::from_millis(300)).unwrap();
    step(
        app.wait_outside("the window plays Local B", Duration::from_secs(5), || {
            iptv_app::player_has_source(1)
        }),
    );
    step(app.wait_for(&format!("id:{root} >> label:Video")));
    step(app.pause_clock());

    // Auxiliary window: trigger toast, reveal play bar with pointer, verify
    // bar panel itself stayed at safe_bottom + BAR_BOTTOM_MARGIN (20dp) and
    // the toast bubble sits exactly 12dp * scale above it without remounting.
    step(app.press_key("3"));
    step(app.wait_for(&format!("id:{root} >> id:window-notice >> text:3")));
    let aux_alert = app
        .screen()
        .id(&format!("id:{root} >> id:window-notice"))
        .unwrap();
    step(app.hover(&format!("id:{root} >> label:Video")));
    step(app.wait_for(&format!("id:{root} >> id:play-bar-panel")));
    app.settle();
    assert_eq!(
        app.screen()
            .id(&format!("id:{root} >> id:window-notice"))
            .unwrap(),
        aux_alert,
        "lifting auxiliary toast preserves its alert node"
    );
    let aux_root = bounds_of(&app, &format!("id:{root}"));
    let aux_scale = desktop_scale(aux_root.size.width.0, aux_root.size.height.0);
    let aux_bar = bounds_of(&app, &format!("id:{root} >> id:play-bar-panel"));
    let aux_bar_bottom = (aux_root.origin.y.0 + aux_root.size.height.0)
        - (aux_bar.origin.y.0 + aux_bar.size.height.0);
    assert!(
        (aux_bar_bottom - (safe.bottom.0 + 10.0)).abs() <= 1.5,
        "auxiliary play bar stays at safe_bottom + BAR_BOTTOM_MARGIN (10dp): {aux_bar_bottom}"
    );
    let aux_bubble = bounds_of(
        &app,
        &format!("id:{root} >> id:window-notice >> id:toast-bubble"),
    );
    let aux_gap = aux_bar.origin.y.0 - (aux_bubble.origin.y.0 + aux_bubble.size.height.0);
    assert!(
        (aux_gap - (12.0 * aux_scale).round()).abs() <= 1.5,
        "auxiliary toast gap above play bar: actual={aux_gap}, bar={aux_bar:?}, bubble={aux_bubble:?}"
    );

    // Entering PiP hides the play bar and returns the same alert node to
    // bottom placement clearing safe_bottom + scaled 28dp.
    enter_popup_pip(&mut app, 1);
    app.settle();
    assert_eq!(
        app.screen()
            .id(&format!("id:{root} >> id:window-notice"))
            .unwrap(),
        aux_alert,
        "entering PiP preserves auxiliary toast alert node"
    );
    let pip_root = bounds_of(&app, &format!("id:{root}"));
    let pip_scale = desktop_scale(pip_root.size.width.0, pip_root.size.height.0);
    let pip_bubble = bounds_of(
        &app,
        &format!("id:{root} >> id:window-notice >> id:toast-bubble"),
    );
    let pip_bottom = (pip_root.origin.y.0 + pip_root.size.height.0)
        - safe.bottom.0
        - (pip_bubble.origin.y.0 + pip_bubble.size.height.0);
    assert!(
        (pip_bottom - (28.0 * pip_scale).round()).abs() <= 1.5,
        "PiP toast clears safe_bottom + 28dp: actual={pip_bottom}, root={pip_root:?}, bubble={pip_bubble:?}"
    );
    step(app.press_window_close("player-window-1"));
    app.settle();

    // Main window: full-screen play bar lifts app-notice by exact 12dp * scale
    // without moving the play bar, and hiding the bar lowers the same alert.
    step(app.press("id:app-ui >> id:guide-preview"));
    step(app.press_key("1"));
    step(app.wait_for("id:app-notice >> text:1"));
    let main_alert = app.screen().id("id:app-notice").unwrap();
    step(app.hover("id:app-ui >> label:Video"));
    if !app
        .screen()
        .matches("id:app-ui >> id:play-bar-panel")
        .unwrap()
    {
        step(app.press("id:app-ui >> label:Video"));
    }
    step(app.wait_for("id:app-ui >> id:play-bar-panel"));
    app.settle();
    assert_eq!(
        app.screen().id("id:app-notice").unwrap(),
        main_alert,
        "lifting main toast preserves its alert node"
    );
    let main_root = bounds_of(&app, "id:app-ui");
    let main_scale = desktop_scale(main_root.size.width.0, main_root.size.height.0);
    let main_bar = bounds_of(&app, "id:app-ui >> id:play-bar-panel");
    let main_bar_bottom = (main_root.origin.y.0 + main_root.size.height.0)
        - (main_bar.origin.y.0 + main_bar.size.height.0);
    assert!(
        (main_bar_bottom - (safe.bottom.0 + 10.0)).abs() <= 1.5,
        "main play bar stays at safe_bottom + BAR_BOTTOM_MARGIN (10dp): {main_bar_bottom}"
    );
    let main_bubble = bounds_of(&app, "id:app-notice >> id:toast-bubble");
    let main_gap = main_bar.origin.y.0 - (main_bubble.origin.y.0 + main_bubble.size.height.0);
    assert!(
        (main_gap - (12.0 * main_scale).round()).abs() <= 1.5,
        "main toast gap above play bar: actual={main_gap}, bar={main_bar:?}, bubble={main_bubble:?}"
    );
    step(app.press("id:app-ui >> label:Video"));
    step(app.wait_for_gone("id:app-ui >> id:play-bar-panel", Duration::from_secs(3)));
    app.settle();
    assert_eq!(
        app.screen().id("id:app-notice").unwrap(),
        main_alert,
        "hiding play bar preserves main toast alert node"
    );
    let lowered = bounds_of(&app, "id:app-notice >> id:toast-bubble");
    let lowered_bottom = (main_root.origin.y.0 + main_root.size.height.0)
        - safe.bottom.0
        - (lowered.origin.y.0 + lowered.size.height.0);
    assert!(
        (lowered_bottom - (28.0 * main_scale).round()).abs() <= 1.5,
        "lowered main toast clears safe_bottom + 28dp: actual={lowered_bottom}, bubble={lowered:?}"
    );

    // Extend the number toast in the narrow viewport and verify its bubble
    // stays within [safe.left + 16*scale, width - safe.right - 16*scale].
    let narrow_w = 360.0_f32;
    let narrow_h = 740.0_f32;
    step(app.set_viewport(Size::new(px(narrow_w), px(narrow_h))));
    app.settle();
    step(app.press_key("9"));
    step(app.press_key("9"));
    step(app.press_key("9"));
    step(app.fast_forward(Duration::from_secs(2)));
    step(app.wait_for("id:app-notice >> text:1999"));
    let narrow_scale = desktop_scale(narrow_w, narrow_h);
    let edge = (16.0 * narrow_scale).round();
    let wrapped = bounds_of(&app, "id:app-notice >> id:toast-bubble");
    assert!(
        wrapped.origin.x.0 >= safe.left.0 + edge - 1.5,
        "narrow toast respects left safe area + 16dp: {wrapped:?}"
    );
    assert!(
        wrapped.origin.x.0 + wrapped.size.width.0 <= narrow_w - safe.right.0 - edge + 1.5,
        "narrow toast respects right safe area + 16dp: {wrapped:?}"
    );
}

#[test]
fn closing_a_player_window_mid_source_preparation_does_not_panic() {
    let Some(home) = isolated!() else { return };
    // The headless decoder accepts this native-only source without opening a
    // connection. HTTP sources use the runtime's transport even after a probe fails.
    const NATIVE_SOURCE: &str = "rtsp://127.0.0.1:9/b";
    let playlist = crate::personalization::M3U.replace("http://example.test/b", NATIVE_SOURCE);
    let (mut app, props, _server) = launch_with_playlist(&home, &playlist);
    step(app.wait_for("id:guide-row >> text:Local A"));

    // 1. Live preparation path (`prepare_live_source`): hold preparation, open
    //    a player window on Local B, close it mid-prepare, then release.
    let opens_before = iptv_app::player_opens(1);
    let live_done = watch_playback_continuation(1, PlaybackContinuation::LivePreparation);
    let live_prep = iptv_app::hold_source_preparation();
    step(app.right_click("id:guide-row >> text:Local B"));
    step(app.wait_for("text:Open in new window"));
    step(app.press("text:Open in new window"));
    step(crate::isolated::wait_outside(
        &mut app,
        "player window live source preparation entered",
        Duration::from_secs(5),
        || live_prep.wait_entered(Duration::ZERO),
    ));
    assert!(app.window_state("player-window-1").unwrap().is_some());
    step(app.press_window_close("player-window-1"));
    step(app.wait_for_gone("id:auxiliary-player-1", Duration::from_secs(5)));
    assert!(app.window_state("player-window-1").unwrap().is_none());
    drop(live_prep);
    step(app.wait_outside(
        "closed window's live preparation continuation completes",
        Duration::from_secs(5),
        || live_done.load(Ordering::Acquire),
    ));
    app.settle();
    assert!(!iptv_app::player_has_source(1));
    assert_eq!(iptv_app::player_opens(1), opens_before);

    // 2. Independent preparation path (`prepare_independent_source`): open a
    //    player window and let its initial native-provider load publish so
    //    `may_probe_replacement()` is false, then hold preparation while
    //    zapping to Local C and close the window mid-prepare.
    step(app.right_click("id:guide-row >> text:Local B"));
    step(app.wait_for("text:Open in new window"));
    step(app.press("text:Open in new window"));
    step(app.wait_outside(
        "player window initial source published",
        Duration::from_secs(5),
        || iptv_app::player_has_source(1) && has_published_source(&props, 1),
    ));
    assert_eq!(prop(&props, 1, "source")["url"], NATIVE_SOURCE);
    assert!(app.window_state("player-window-2").unwrap().is_some());
    let opens_before = iptv_app::player_opens(1);
    let independent_done =
        watch_playback_continuation(1, PlaybackContinuation::IndependentPreparation);
    let independent_prep =
        iptv_runtime::boundary_delay::hold_next("playback_continuation", "independent_preparation");
    // Zap the focused player window to channel 3 (Local C) while preparation is held.
    step(app.press_key("up"));
    step(app.run_for(SWITCH_DELAY));
    step(app.wait_outside(
        "player window independent source preparation entered",
        Duration::from_secs(5),
        || independent_prep.is_entered(),
    ));
    step(app.press_window_close("player-window-2"));
    step(app.wait_for_gone("id:auxiliary-player-2", Duration::from_secs(5)));
    step(app.wait_outside(
        "player-window-2 surface freed",
        Duration::from_secs(5),
        || !iptv_app::player_has_source(1),
    ));
    assert!(app.window_state("player-window-2").unwrap().is_none());
    independent_prep.release();
    step(app.wait_outside(
        "closed window's independent preparation continuation completes",
        Duration::from_secs(5),
        || independent_done.load(Ordering::Acquire),
    ));
    app.settle();
    assert!(!iptv_app::player_has_source(1));
    assert_eq!(iptv_app::player_opens(1), opens_before);
}

#[test]
fn closing_during_live_authorization_does_not_publish_to_the_reused_surface() {
    let Some(home) = isolated!() else { return };
    let (mut app, props, _server) = launch(&home);
    let open_local_b = |app: &mut crate::Headless| {
        step(app.wait_for("id:guide-row >> text:Local B"));
        step(app.right_click("id:guide-row >> text:Local B"));
        step(app.wait_for("text:Open in new window"));
        step(app.press("text:Open in new window"));
    };
    open_local_b(&mut app);
    step(
        app.wait_outside("first auxiliary source", Duration::from_secs(5), || {
            iptv_app::player_has_source(1) && has_published_source(&props, 1)
        }),
    );
    let authorization_done =
        watch_playback_continuation(1, PlaybackContinuation::LiveAuthorization);
    let policy = iptv_runtime::boundary_delay::hold_next("store_results", "live_authorization");
    // This starts from the already mounted secondary window, not the main
    // window that originally allocated its surface.
    step(app.press_key("up"));
    step(app.run_for(SWITCH_DELAY));
    step(app.wait_outside(
        "auxiliary authorization obtained",
        Duration::from_secs(5),
        || policy.is_entered(),
    ));
    step(app.press_window_close("player-window-1"));
    step(app.wait_outside(
        "player-window-1 surface freed",
        Duration::from_secs(5),
        || !iptv_app::player_has_source(1),
    ));
    open_local_b(&mut app);
    step(app.wait_outside(
        "replacement auxiliary source",
        Duration::from_secs(5),
        || iptv_app::player_has_source(1) && has_published_source(&props, 1),
    ));
    let opens = iptv_app::player_opens(1);
    let source = prop(&props, 1, "source");
    policy.release();
    step(app.wait_outside(
        "closed window's authorization continuation completes",
        Duration::from_secs(5),
        || authorization_done.load(Ordering::Acquire),
    ));
    app.settle();
    assert!(app.window_state("player-window-2").unwrap().is_some());
    assert!(iptv_app::player_has_source(1));
    assert_eq!(prop(&props, 1, "source"), source);
    assert_eq!(iptv_app::player_opens(1), opens);
}

#[test]
fn a_closed_windows_digit_timeout_does_not_tune_its_replacement() {
    let Some(home) = isolated!() else { return };
    let (mut app, props, _server) = launch(&home);
    let open_local_b = |app: &mut crate::Headless| {
        step(app.wait_for("id:guide-row >> text:Local B"));
        step(app.right_click("id:guide-row >> text:Local B"));
        open_in_new_window(app);
    };
    open_local_b(&mut app);
    step(
        app.wait_outside("first auxiliary source", Duration::from_secs(5), || {
            iptv_app::player_has_source(1) && has_published_source(&props, 1)
        }),
    );
    step(app.press_key("3"));
    step(app.wait_for("id:auxiliary-player-1 >> id:window-notice >> text:3"));
    step(app.press_window_close("player-window-1"));
    step(app.wait_outside(
        "player-window-1 surface freed",
        Duration::from_secs(5),
        || !iptv_app::player_has_source(1),
    ));
    open_local_b(&mut app);
    step(app.wait_outside(
        "replacement auxiliary source",
        Duration::from_secs(5),
        || iptv_app::player_has_source(1) && has_published_source(&props, 1),
    ));
    let source = prop(&props, 1, "source");
    let opens = iptv_app::player_opens(1);
    app.fast_forward(Duration::from_secs(3)).unwrap();
    assert!(app.window_state("player-window-2").unwrap().is_some());
    assert_eq!(prop(&props, 1, "source"), source);
    assert_eq!(iptv_app::player_opens(1), opens);
}

#[test]
fn a_closed_windows_browse_timer_does_not_tune_its_replacement() {
    let Some(home) = isolated!() else { return };
    let (mut app, props, _server) = launch(&home);
    let open_local_b = |app: &mut crate::Headless| {
        step(app.wait_for("id:guide-row >> text:Local B"));
        step(app.right_click("id:guide-row >> text:Local B"));
        open_in_new_window(app);
        step(
            app.wait_outside("auxiliary source", Duration::from_secs(5), || {
                iptv_app::player_has_source(1) && has_published_source(&props, 1)
            }),
        );
    };
    open_local_b(&mut app);
    let initial = prop(&props, 1, "source");
    let opens = iptv_app::player_opens(1);
    step(app.press_key("up"));
    assert_eq!(iptv_app::player_opens(1), opens);
    step(app.run_for(Duration::from_millis(499)));
    assert_eq!(prop(&props, 1, "source"), initial);
    step(app.run_for(Duration::from_millis(1)));
    step(app.wait_outside(
        "live browse timer reopened the stream",
        Duration::from_secs(5),
        || {
            iptv_app::player_opens(1) > opens
                && has_published_source(&props, 1)
                && prop(&props, 1, "source") != initial
        },
    ));
    assert_ne!(prop(&props, 1, "source"), initial);

    step(app.press_key("up"));
    step(app.press_window_close("player-window-1"));
    step(app.wait_outside(
        "player-window-1 surface freed",
        Duration::from_secs(5),
        || !iptv_app::player_has_source(1),
    ));
    open_local_b(&mut app);
    let replacement = prop(&props, 1, "source");
    let opens = iptv_app::player_opens(1);
    let main_opens = iptv_app::player_opens(0);
    app.fast_forward(Duration::from_secs(1)).unwrap();
    assert!(app.window_state("player-window-2").unwrap().is_some());
    assert_eq!(prop(&props, 1, "source"), replacement);
    assert_eq!(iptv_app::player_opens(1), opens);
    assert_eq!(iptv_app::player_opens(0), main_opens);
}

fn history_path(home: &crate::isolated::Home) -> std::path::PathBuf {
    home.data_dir().join("iptv.sqlite")
}

fn seed_history(home: &crate::isolated::Home) {
    std::fs::create_dir_all(home.data_dir()).unwrap();
    crate::isolated::open_database(history_path(home))
        .unwrap()
        .set_search_history(&["older".to_string()])
        .unwrap();
}

fn saved_history(home: &crate::isolated::Home) -> Vec<String> {
    crate::isolated::open_database(history_path(home))
        .unwrap()
        .search_history()
        .unwrap()
}

fn clear_with_secondary(home: &crate::isolated::Home, close_first: bool) {
    seed_history(home);
    let (mut app, props, _server) = launch(home);
    let wait = Duration::from_secs(10);
    let root = "auxiliary-player-1";
    step(app.wait_for("id:guide-row >> text:Local A"));
    step(app.right_click("id:guide-row >> text:Local B"));
    open_in_new_window(&mut app);
    step(app.wait_outside("the window plays Local B", wait, || {
        iptv_app::player_has_source(1) && has_published_source(&props, 1)
    }));
    step(app.wait_for("id:auxiliary-player-1 >> label:Video"));
    step(app.press_remote_in(nsh_tv::RemoteKey::Search, Some(root)));
    step(app.wait_for("id:auxiliary-player-1 >> id:search-screen >> text:older"));

    let close = |app: &mut crate::Headless| {
        step(app.press("id:auxiliary-player-1 >> id:search-screen >> label:Close"));
        step(app.wait_for_gone("id:auxiliary-player-1 >> id:search-screen", wait));
    };
    if close_first {
        close(&mut app);
    }
    step(app.press("id:app-ui >> id:guide-row >> text:Local A"));
    step(app.press("id:app-ui >> id:guide-corner-back >> label:Groups"));
    step(app.wait_for("id:app-ui >> id:navigation-rail >> label:Settings"));
    step(app.press("id:app-ui >> id:navigation-rail >> label:Settings"));
    let search = "id:settings-content >> role:tab[Other]";
    step(app.wait_for(search));
    step(app.press(search));
    step(app.wait_for("text:Clear recent searches"));
    step(app.press("text:Clear recent searches"));
    step(app.wait_for("text:Clear recent searches?"));
    step(app.press("role:button[Clear recent searches]"));
    step(app.wait_for_gone("text:Clear recent searches?", wait));
    step(app.wait_outside("Settings persisted the clear", wait, || {
        crate::isolated::open_database(history_path(home))
            .and_then(|store| store.search_history())
            .is_ok_and(|history| history.is_empty())
    }));
    if !close_first {
        close(&mut app);
    }
    drop(app);
    let after = saved_history(home);
    assert!(after.is_empty(), "stale search persisted: {after:?}");
}

#[test]
fn history_order_settings_clear_survives_secondary_search_close() {
    let Some(home) = isolated!() else { return };
    clear_with_secondary(&home, false);
}

#[test]
fn history_order_secondary_search_closes_before_clear() {
    let Some(home) = isolated!() else { return };
    clear_with_secondary(&home, true);
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum HistoryReply {
    BeforeOpen,
    BeforeSubmit,
    BeforeClose,
    AfterClose,
}

fn history_on_startup(home: &crate::isolated::Home, order: HistoryReply) {
    use iptv_runtime::boundary_delay::hold_next;
    let wait = Duration::from_secs(10);
    seed_history(home);
    let read = hold_next("search_history", "read");
    // This fences runtime publication. The store can still be waiting to
    // backfill, so the untouched cases also wait for the actual query row.
    let processed = hold_next("search_history", "processed");
    let (mut app, _props, _server) = launch(home);
    step(app.wait_outside("old queries have been read", wait, || read.is_entered()));
    step(app.wait_for("id:app-ui >> id:guide-row >> text:Local A"));
    let mut deliver = Some(move |app: &mut crate::Headless| {
        read.release();
        step(app.wait_outside("startup reply processed", wait, || processed.is_entered()));
        processed.release();
    });
    if order == HistoryReply::BeforeOpen {
        deliver.take().unwrap()(&mut app);
    }
    step(app.press_remote_in(nsh_tv::RemoteKey::Search, None));
    step(app.wait_for("id:app-ui >> id:search-field"));
    if order == HistoryReply::BeforeOpen {
        step(app.wait_for("id:search-screen >> text:older"));
    } else {
        step(app.wait_for("id:search-screen >> text:No recent searches yet"));
    }
    if order == HistoryReply::BeforeSubmit {
        deliver.take().unwrap()(&mut app);
        step(app.wait_for("id:search-screen >> text:older"));
    }
    step(app.type_text("id:search-field", "local"));
    step(app.press_key("enter"));
    step(app.press("id:search-screen >> text:Clear"));
    step(app.wait_for("id:search-screen >> text:local"));
    if order == HistoryReply::BeforeClose {
        deliver.take().unwrap()(&mut app);
    }
    step(app.press("id:search-screen >> label:Close"));
    step(app.wait_for_gone("id:search-screen", wait));
    if let Some(deliver) = deliver {
        deliver(&mut app);
    }
    drop(app);
    let after = saved_history(home);
    assert_eq!(after, ["local", "older"], "{order:?}");
}

#[test]
fn history_order_startup_before_open() {
    let Some(home) = isolated!() else { return };
    history_on_startup(&home, HistoryReply::BeforeOpen);
}

#[test]
fn history_order_startup_before_close() {
    let Some(home) = isolated!() else { return };
    history_on_startup(&home, HistoryReply::BeforeClose);
}

#[test]
fn history_order_startup_after_close() {
    let Some(home) = isolated!() else { return };
    history_on_startup(&home, HistoryReply::AfterClose);
}

#[test]
fn history_order_startup_before_submit() {
    let Some(home) = isolated!() else { return };
    history_on_startup(&home, HistoryReply::BeforeSubmit);
}

const SEARCH_MAIN: &str = "app-ui";
const SEARCH_AUX: &str = "auxiliary-player-1";

fn open_window_search(app: &mut crate::Headless, root: &str) {
    step(app.press_remote_in(nsh_tv::RemoteKey::Search, Some(root)));
    step(app.wait_for(&format!("id:{root} >> id:search-field")));
}

fn close_window_search(app: &mut crate::Headless, root: &str) {
    step(app.press(&format!("id:{root} >> id:search-screen >> label:Close")));
    step(app.wait_for_gone(
        &format!("id:{root} >> id:search-screen"),
        Duration::from_secs(5),
    ));
}

fn type_in_window_search(app: &mut crate::Headless, root: &str, text: &str) {
    step(app.type_text(&format!("id:{root} >> id:search-field"), text));
    step(app.wait_for(&format!("id:{root} >> id:search-screen >> text:Searching…")));
    step(app.wait_for(&format!(
        "id:{root} >> id:search-screen >> text:Programs · 0"
    )));
}

fn open_two_search_windows(
    home: &crate::isolated::Home,
) -> (crate::Headless, Props, crate::support::Server) {
    let (mut app, props, server) = launch(home);
    step(app.wait_for("id:guide-row >> text:Local A"));
    step(
        app.wait_outside("stored guide adopted", Duration::from_secs(20), || {
            iptv_app::startup::marked("guide window shown")
        }),
    );
    step(app.right_click("id:guide-row >> text:Local B"));
    open_in_new_window(&mut app);
    step(
        app.wait_outside("the window plays Local B", Duration::from_secs(10), || {
            iptv_app::player_has_source(1) && has_published_source(&props, 1)
        }),
    );
    step(app.wait_for("id:auxiliary-player-1 >> label:Video"));
    // A late index publication would rerun both queries and mask a lost timer.
    // Finish it before measuring any overlapping edits.
    let index = iptv_runtime::boundary_delay::hold_next("search", "program_index");
    open_window_search(&mut app, SEARCH_MAIN);
    step(app.type_text("id:app-ui >> id:search-field", "Local"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_outside("index build", Duration::from_secs(5), || index.is_entered()));
    index.release();
    step(app.wait_for("id:app-ui >> id:search-screen >> text:Programs · 0"));
    step(app.wait_for("id:app-ui >> id:search-screen >> text:Channels · 3"));
    step(app.press("id:app-ui >> id:search-screen >> text:Clear"));
    step(
        app.wait_until("cleared main query", Duration::from_secs(5), |s| {
            s.input_text("id:app-ui >> id:search-field").ok().flatten() == Some("")
        }),
    );
    open_window_search(&mut app, SEARCH_AUX);
    (app, props, server)
}

// The controlled clock reaches each deadline independently. Using different
// queries makes cross-window result delivery visible as well as cancellation.
fn overlapping_searches(home: &crate::isolated::Home, first: &str, second: &str, gap: u64) {
    let (mut app, _props, _server) = open_two_search_windows(home);
    type_in_window_search(&mut app, first, "Local");
    step(app.run_for(Duration::from_millis(gap)));
    type_in_window_search(&mut app, second, "zzzz");
    step(app.run_for(Duration::from_millis(200)));
    let visible = |root: &str, text: &str| {
        app.screen()
            .matches(&format!("id:{root} >> id:search-screen >> text:{text}"))
            .unwrap()
    };
    assert!(
        visible(second, "/Nothing found for .*zzzz/"),
        "{second} should finish its own query"
    );
    assert!(
        visible(first, "Channels · 3"),
        "{first} lost Local after an edit in {second} at {gap} ms, still searching = {}",
        visible(first, "Searching…")
    );
}

#[test]
fn search_debounce_in_main_survives_a_player_window_edit() {
    let Some(home) = isolated!() else { return };
    overlapping_searches(&home, SEARCH_MAIN, SEARCH_AUX, 100);
}

#[test]
fn search_debounce_in_player_window_survives_a_main_edit() {
    let Some(home) = isolated!() else { return };
    overlapping_searches(&home, SEARCH_AUX, SEARCH_MAIN, 100);
}

#[test]
fn search_debounce_after_the_other_deadline() {
    let Some(home) = isolated!() else { return };
    overlapping_searches(&home, SEARCH_MAIN, SEARCH_AUX, 201);
}

#[test]
fn search_debounce_replaces_local_edits_and_shares_the_index() {
    let Some(home) = isolated!() else { return };
    let (mut app, _props, _server) = open_two_search_windows(&home);
    type_in_window_search(&mut app, SEARCH_AUX, "Loc");
    step(app.run_for(Duration::from_millis(100)));
    // Both status labels are already visible from the first edit.
    let field = "id:auxiliary-player-1 >> id:search-field";
    step(app.type_text(field, "al"));
    step(app.wait_until(
        "second edit completed Local",
        Duration::from_secs(5),
        |screen| screen.input_text(field).ok().flatten() == Some("Local"),
    ));
    step(app.run_for(Duration::from_millis(100)));
    assert!(
        app.screen()
            .matches("id:auxiliary-player-1 >> id:search-screen >> text:Searching…")
            .unwrap()
    );
    step(app.run_for(Duration::from_millis(100)));
    step(app.wait_for("id:auxiliary-player-1 >> id:search-screen >> text:Channels · 3"));
    type_in_window_search(&mut app, SEARCH_MAIN, "Local");
    step(app.run_for(Duration::from_millis(100)));
    close_window_search(&mut app, SEARCH_MAIN);
    open_window_search(&mut app, SEARCH_MAIN);
    type_in_window_search(&mut app, SEARCH_MAIN, "Local");
    step(app.run_for(Duration::from_millis(100)));
    assert!(
        app.screen()
            .matches("id:app-ui >> id:search-screen >> text:Searching…")
            .unwrap()
    );
    step(app.run_for(Duration::from_millis(100)));
    step(app.wait_for("id:app-ui >> id:search-screen >> text:Channels · 3"));
    close_window_search(&mut app, SEARCH_AUX);
    close_window_search(&mut app, SEARCH_MAIN);
    open_window_search(&mut app, SEARCH_MAIN);
    step(app.type_text("id:app-ui >> id:search-field", "Local"));
    step(app.wait_for("id:app-ui >> id:search-screen >> text:Programs · …"));
    step(app.run_for(Duration::from_millis(30)));
    step(app.wait_for("id:app-ui >> id:search-screen >> text:Programs · 0"));
}

#[test]
fn search_debounce_just_before_the_other_deadline() {
    let Some(home) = isolated!() else { return };
    overlapping_searches(&home, SEARCH_MAIN, SEARCH_AUX, 199);
}

#[test]
fn search_debounce_at_the_other_deadline() {
    let Some(home) = isolated!() else { return };
    overlapping_searches(&home, SEARCH_MAIN, SEARCH_AUX, 200);
}

#[test]
fn search_debounce_survives_the_other_screen_closing() {
    let Some(home) = isolated!() else { return };
    let (mut app, _props, _server) = open_two_search_windows(&home);
    type_in_window_search(&mut app, SEARCH_MAIN, "Local");
    step(app.run_for(Duration::from_millis(100)));
    type_in_window_search(&mut app, SEARCH_AUX, "zzzz");
    close_window_search(&mut app, SEARCH_AUX);
    open_window_search(&mut app, SEARCH_AUX);
    step(app.run_for(Duration::from_millis(400)));
    assert_eq!(
        app.screen()
            .input_text("id:auxiliary-player-1 >> id:search-field")
            .unwrap(),
        Some("")
    );
    assert!(
        !app.screen()
            .matches("id:auxiliary-player-1 >> id:search-screen >> text:Searching…")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("id:auxiliary-player-1 >> id:search-screen >> text:/Nothing found/")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("id:app-ui >> id:search-screen >> text:Searching…")
            .unwrap(),
        "main still typing after the other window closed"
    );
    assert!(
        app.screen()
            .matches("id:app-ui >> id:search-screen >> text:Channels · 3")
            .unwrap()
    );
}
