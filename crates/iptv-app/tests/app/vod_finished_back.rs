//! A movie that ends while the play bar is up: the bar's ‹ still takes a
//! press on its center and goes back (#186). On a tablet on its side at
//! the system text size the issue was seen with.
use crate::AppHeadlessExt;
use crate::{
    headless::Headless,
    personalization::step,
    support::Server,
    vod_library::{SERIES_INFO, observe_props, player},
};
use iptv_providers::{
    HttpResponse, Secret,
    model::{Source, SourceConfig, XtreamCredentials},
};
use nsh_core::{EventKind, EventPayload, Size, element::Root, prelude::*};
use nsh_engine::EngineConfig;
use serde_json::json;
use std::time::Duration;

#[test]
fn the_back_button_answers_on_its_center_after_a_movie_ends_under_the_bar() {
    let Some(home) = isolated!() else { return };
    finished_movie(home, false);
}

#[test]
fn back_over_the_movies_screen_and_a_movie_leaves_only_where_go_back_has_nothing_to_do() {
    let Some(home) = isolated!() else { return };
    let server = Server::start(&[("/player_api.php", SERIES_INFO.into())]);
    seed_movie(&home, &server);
    let mut config = EngineConfig {
        viewport: Size::new(px(1280.0), px(800.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    config.environment.idiom = nsh_core::platform::Idiom::Pad;
    let mut app = Headless::start_controlled(config).unwrap();
    step(app.wait_for_within("text:Generated group", Duration::from_secs(20)));
    crate::browse_fixture::open_rail_item(&mut app, "Movies");
    step(app.wait_for("id:vod-screen"));
    step(app.press("label:/^Generated Aurora ·/"));
    step(app.wait_for("text:Play from beginning"));
    // Back from the movie's details, then the list, then whatever is under
    // them: every step either acts or leaves nothing for `go_back` to do.
    assert!(crate::back_prediction::back_or_prove_it_leaves(
        &mut app,
        "a movie's details"
    ));
    for step_index in 0..3 {
        crate::back_prediction::back_or_prove_it_leaves(
            &mut app,
            &format!("after the movie's details, step {step_index}"),
        );
    }
}

#[test]
fn dedicated_pause_keeps_a_finished_movie_closed() {
    let Some(home) = isolated!() else { return };
    finished_movie(home, true);
}

#[test]
fn a_film_stopped_five_minutes_from_the_end_is_saved_finished() {
    let Some(home) = isolated!() else { return };
    let server = Server::start(&[("/player_api.php", SERIES_INFO.into())]);
    seed_movie(&home, &server);
    let database = crate::isolated::data_dir(home.path()).join("iptv.sqlite");
    let mut config = EngineConfig {
        viewport: Size::new(px(1280.0), px(800.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    config.environment.idiom = nsh_core::platform::Idiom::Pad;
    let mut app = Headless::start_controlled(config).unwrap();
    let props = observe_props(&mut app);
    step(app.wait_for_within("text:Generated group", Duration::from_secs(20)));
    let surface = player(&app);
    crate::browse_fixture::open_rail_item(&mut app, "Movies");
    step(app.wait_for("id:vod-screen"));
    step(app.press("label:/^Generated Aurora ·/"));
    step(app.wait_for("text:Play from beginning"));
    step(app.press("text:Play"));
    step(app.wait_for_gone("id:vod-screen", Duration::from_secs(5)));
    step(
        app.wait_outside("VOD source published", Duration::from_secs(5), || {
            props
                .lock()
                .unwrap()
                .get("source")
                .is_some_and(|value| !value.is_null())
        }),
    );
    let token = props.lock().unwrap()["source"]["token"].clone();
    let send = |app: &mut Headless, name: &str, data: serde_json::Value| {
        app.engine().control().dispatch_event(
            surface,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: name.into(),
                data,
            },
        );
        app.settle();
    };
    send(&mut app, "state", json!({"state": "ready"}));
    // 5 minutes left of 2 hours: inside a film's last 5%, outside the last
    // minute a recording would need.
    send(
        &mut app,
        "timeline",
        json!({"token": token, "seekId": 0, "ms": 6_900_000, "durationMs": 7_200_000, "seekable": true}),
    );
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    let key = iptv_core::vod::Key {
        source: 1,
        kind: iptv_core::vod::Kind::Movie,
        id: iptv_providers::xtream::parse_vod_streams(&HttpResponse::ok(
            r#"[{"stream_id": 10, "name": "Generated Aurora", "container_extension": "mp4"}]"#,
        ))
        .unwrap()
        .items[0]
            .id
            .to_string(),
    };
    step(
        app.wait_outside("film stopped", Duration::from_secs(10), || {
            !iptv_app::player_has_source(0)
        }),
    );
    step(app.wait_outside(
        "final film position persisted",
        Duration::from_secs(10),
        || {
            crate::isolated::open_database(&database)
                .ok()
                .and_then(|store| store.vod_progress(&key).ok())
                .is_some_and(|saved| saved.position_ms == 6_900_000)
        },
    ));
    let saved = crate::isolated::open_database(&database)
        .unwrap()
        .vod_progress(&key)
        .unwrap();
    assert!(saved.completed, "a film is finished once 95% has played");
    assert_eq!(saved.resume_ms(), 0);
}

/// A generated library: one live channel and the movie "Generated Aurora",
/// resume and autoplay off, served by `server`.
pub(crate) fn seed_movie(home: &crate::isolated::Home, server: &Server) {
    let root = crate::isolated::data_dir(home.path());
    std::fs::create_dir_all(&root).unwrap();
    let mut settings = iptv_settings::Settings::new();
    for key in ["general.resume_last_channel", "guide.autoplay"] {
        settings
            .set(key, iptv_settings::Value::Bool(false))
            .unwrap();
    }
    std::fs::write(root.join("settings.json"), settings.to_json_string()).unwrap();
    let mut store = crate::isolated::open_database(root.join("iptv.sqlite")).unwrap();
    let source = store
        .add_source(&Source {
            name: "Generated on-demand playlist".into(),
            config: SourceConfig::Xtream(XtreamCredentials {
                server_url: server.base.clone(),
                username: Secret::new("generated-user"),
                password: Secret::new("generated-pass"),
                user_agent: None,
            }),
        })
        .unwrap();
    let parsed = iptv_providers::m3u::parse_m3u(
        "#EXTM3U\n#EXTINF:-1 group-title=\"Generated group\",Generated live\nhttps://example.test/live.ts\n",
    );
    let movies = iptv_providers::xtream::parse_vod_streams(&HttpResponse::ok(
        r#"[{"stream_id": 10, "name": "Generated Aurora", "container_extension": "mp4"}]"#,
    ))
    .unwrap();
    store
        .replace_catalog(
            source,
            &parsed.groups,
            &parsed.channels.items,
            &movies.items,
            &[],
        )
        .unwrap();
    store
        .set_source_policy(
            source,
            iptv_store_sqlite::SourcePolicy {
                refresh_on_start: false,
                ..Default::default()
            },
        )
        .unwrap();
    drop(store);
}

fn finished_movie(home: crate::isolated::Home, pause_after_end: bool) {
    let server = Server::start(&[("/player_api.php", SERIES_INFO.into())]);
    seed_movie(&home, &server);
    // A tablet on its side (1920 × 1200 px at 1.5).
    let mut config = EngineConfig {
        viewport: Size::new(px(1280.0), px(800.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    config.environment.idiom = nsh_core::platform::Idiom::Pad;
    config.environment.font_scale = 1.15;
    // Keep the same Back control mounted while the host delivers the final events.
    let mut app = Headless::start_controlled(config).unwrap();
    let props = observe_props(&mut app);
    step(app.wait_for_within("text:Generated group", Duration::from_secs(20)));
    let surface = player(&app);
    crate::browse_fixture::open_rail_item(&mut app, "Movies");
    step(app.wait_for("id:vod-screen"));
    step(app.wait_for("label:/^Generated Aurora ·/"));
    step(app.press("label:/^Generated Aurora ·/"));
    step(app.wait_for("text:Play from beginning"));
    step(app.press("text:Play"));
    step(app.wait_for_gone("id:vod-screen", Duration::from_secs(5)));
    step(
        app.wait_outside("VOD source published", Duration::from_secs(5), || {
            props
                .lock()
                .unwrap()
                .get("source")
                .is_some_and(|value| !value.is_null())
        }),
    );
    let token = props.lock().unwrap()["source"]["token"].clone();
    let send = |app: &mut Headless, name: &str, data: serde_json::Value| {
        app.engine().control().dispatch_event(
            surface,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: name.into(),
                data,
            },
        );
        app.settle();
    };
    send(&mut app, "state", json!({"state": "ready"}));
    send(
        &mut app,
        "timeline",
        json!({"token": token, "seekId": 0, "ms": 25_000, "durationMs": 30_000, "seekable": true}),
    );
    // A tap on the video shortly before the end shows the bar and its ‹.
    if !app.screen().matches("id:play-bar-back").unwrap() {
        step(app.press("id:video"));
    }
    step(app.wait_for("id:play-bar-back"));
    let shown = app.screen().id("id:play-bar-back").unwrap();
    send(
        &mut app,
        "timeline",
        json!({"token": token, "seekId": 0, "ms": 30_000, "durationMs": 30_000, "seekable": true}),
    );
    send(&mut app, "state", json!({"state": "ended"}));
    step(app.wait_for("text:Playback finished"));
    // The bar stayed up through the end: the same ‹, where it was.
    assert_eq!(
        app.screen().id("id:play-bar-back"),
        Ok(shown),
        "the bar shown before the end is still up"
    );
    let opens = iptv_app::player_opens(0);
    if pause_after_end {
        step(app.press_remote(nsh_tv::RemoteKey::Pause));
        step(
            app.wait_outside("the player received Pause", Duration::from_secs(5), || {
                props
                    .lock()
                    .unwrap()
                    .get("paused")
                    .is_some_and(|v| v == true)
            }),
        );
        assert_eq!(
            iptv_app::player_opens(0),
            opens,
            "Pause cannot restart a finished movie"
        );
        return;
    }
    // A press on the ‹'s center (its chevron), as a finger lands there:
    // nothing drawn over it takes the press, and Back leaves for the
    // movie's details.
    step(app.press("id:play-bar-back"));
    step(app.wait_for("id:vod-screen"));
    step(app.wait_for("text:Play from beginning"));
    assert_eq!(player(&app), surface, "the same player surface");
    assert_eq!(iptv_app::player_opens(0), opens, "Back opens no stream");
}
