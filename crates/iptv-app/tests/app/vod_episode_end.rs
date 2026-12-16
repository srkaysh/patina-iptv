//! An episode ending never changes the screen on its own (#187): full
//! screen goes on to the next episode (or its series' details), the
//! series' details keep the next one in the preview (or stopped, chosen),
//! and anywhere else playback stops, the next episode up next. A PIN is
//! asked for only when the viewer plays the next episode.
use crate::{
    headless::Headless,
    personalization::step,
    support::Server,
    vod_library::{SERIES_INFO, engine, episode_key, is_selected, observe_props, player},
};
use iptv_providers::{
    HttpResponse, Secret,
    model::{ContentKind, Source, SourceConfig, XtreamCredentials},
};
use nsh_core::{EventKind, EventPayload, NodeId};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

/// Where the viewer is when the first episode ends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum At {
    /// That episode's player, full screen.
    FullScreen,
    /// The series' details, Back from full screen (#147).
    Details,
    /// The Shows list, Back from the details.
    Shows,
    /// The guide, Back from the Shows list.
    Guide,
}

/// What a PIN protects (generated PIN 2468).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lock {
    None,
    /// The series: its PIN is asked for when it is opened.
    Series,
    /// Only the next episode.
    NextEpisode,
}

const PIN: &str = "id:parental-layer >> text:Enter parental PIN";
/// The control strip's button and the compact window's video (`pip.rs`).
const PIP: &str = "text:Picture in picture";
const COMPACT: &str = "id:pip-video";
const READY: &str = "text:Ready for the next episode";
const FIRST: &str = "label:/^1 · Generated First/";
const SECOND: &str = "label:/^2 · Generated Second/";
const SERIES: &str = "label:/^Generated Voyage ·/";

type Props = Arc<Mutex<HashMap<String, Value>>>;

struct Run {
    app: Headless,
    props: Props,
    surface: NodeId,
    path: PathBuf,
    series: iptv_core::vod::Key,
}

fn source_url(props: &Props) -> Option<String> {
    props
        .lock()
        .unwrap()
        .get("source")
        .and_then(|s| s["url"].as_str().map(str::to_owned))
}

fn plays(app: &mut Headless, props: &Props, episode: &str) {
    let suffix = format!("/series/generated-user/generated-pass/{episode}.mp4");
    step(app.wait_outside(
        &format!("episode {episode} plays"),
        Duration::from_secs(10),
        || source_url(props).is_some_and(|url| url.ends_with(&suffix)),
    ));
}

fn seed_series(
    home: &crate::isolated::Home,
    base: &str,
    autoplay: bool,
    lock: Lock,
) -> (PathBuf, iptv_core::vod::Key) {
    let root = crate::isolated::data_dir(home.path());
    std::fs::create_dir_all(&root).unwrap();
    let mut settings = iptv_settings::Settings::new();
    for (key, value) in [
        ("general.resume_last_channel", false),
        ("guide.autoplay", false),
        ("vod.autoplay_next_episode", autoplay),
        ("parental.vod_enabled", lock != Lock::None),
    ] {
        settings
            .set(key, iptv_settings::Value::Bool(value))
            .unwrap();
    }
    std::fs::write(root.join("settings.json"), settings.to_json_string()).unwrap();
    let path = root.join("iptv.sqlite");
    let mut store = crate::isolated::open_database(&path).unwrap();
    let source = store
        .add_source(&Source {
            name: "Generated on-demand playlist".into(),
            config: SourceConfig::Xtream(XtreamCredentials {
                server_url: base.into(),
                username: Secret::new("generated-user"),
                password: Secret::new("generated-pass"),
                user_agent: None,
            }),
        })
        .unwrap();
    let parsed = iptv_providers::m3u::parse_m3u(
        "#EXTM3U\n#EXTINF:-1 group-title=\"Generated group\",Generated live\nhttps://example.test/live.ts\n",
    );
    let series = iptv_providers::xtream::parse_series_list(&HttpResponse::ok(
        r#"[{"series_id":19,"name":"Generated Voyage","category_id":"8"}]"#,
    ))
    .unwrap();
    let categories = iptv_providers::xtream::parse_categories(
        &HttpResponse::ok(r#"[{"category_id":"8","category_name":"Generated serials"}]"#),
        ContentKind::Series,
    )
    .unwrap();
    let mut groups = parsed.groups;
    groups.extend(categories.items);
    store
        .replace_catalog(source, &groups, &parsed.channels.items, &[], &series.items)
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
    let series_key = iptv_core::vod::Key {
        source: source.0,
        kind: iptv_core::vod::Kind::Series,
        id: series.items[0].id.to_string(),
    };
    if lock != Lock::None {
        // Generated PIN 2468, salt 0x63, PBKDF2-SHA256/210000.
        store
            .set_parental_credential(&iptv_store_sqlite::parental::ParentalCredential {
                salt: [0x63; 16],
                verifier: [
                    108, 253, 222, 238, 40, 38, 77, 8, 100, 135, 138, 42, 133, 48, 171, 236, 123,
                    169, 134, 85, 199, 28, 212, 46, 152, 192, 13, 230, 58, 195, 156, 119,
                ],
                recovery_verifier: [0; 32],
                failures: 0,
                retry_after: 0,
            })
            .unwrap();
        let locked = match lock {
            Lock::Series => series_key.clone(),
            _ => episode_key(&series_key, "102"),
        };
        store
            .set_parental_blocked(&iptv_core::parental::Target::vod(&locked), true)
            .unwrap();
    }
    (path, series_key)
}

fn unlock(app: &mut Headless) {
    step(app.wait_for_within(PIN, Duration::from_secs(20)));
    for digit in "2468".chars() {
        step(app.press_key(&digit.to_string()));
    }
    step(app.press("id:parental-layer >> text:Continue"));
    step(app.wait_for_gone(PIN, Duration::from_secs(20)));
}

fn lock(app: &mut Headless, surface: NodeId) {
    app.engine().control().dispatch_event(
        surface,
        EventKind::NativeEvent,
        EventPayload::Native {
            name: "test.parental.lock".into(),
            data: Value::Null,
        },
    );
    app.settle();
}

/// A generated series of three episodes, the viewer at `at` with its first
/// episode playing.
fn watch(home: crate::isolated::Home, at: At, autoplay: bool, lock: Lock) -> Run {
    watch_on(
        home,
        at,
        autoplay,
        lock,
        engine(nsh_core::platform::Idiom::Tv),
    )
}

/// [`watch`] on an app configured as `config`.
fn watch_on(
    home: crate::isolated::Home,
    at: At,
    autoplay: bool,
    lock: Lock,
    config: nsh_engine::EngineConfig,
) -> Run {
    let server = Server::start(&[("/player_api.php", SERIES_INFO.into())]);
    let (path, series_key) = seed_series(&home, &server.base, autoplay, lock);
    let mut app = Headless::start_controlled(config).unwrap();
    let props = observe_props(&mut app);
    step(app.wait_for_within("text:Generated group", Duration::from_secs(20)));
    let surface = player(&app);
    crate::browse_fixture::open_rail_item(&mut app, "Shows");
    step(app.wait_for("id:vod-screen"));
    step(app.wait_for(SERIES));
    step(app.press(SERIES));
    if lock == Lock::Series {
        unlock(&mut app);
    }
    step(app.wait_for(FIRST));
    step(app.press(FIRST));
    step(app.wait_for_gone("id:vod-screen", Duration::from_secs(5)));
    plays(&mut app, &props, "101");
    assert!(!app.shows("Enter parental PIN"), "the series was unlocked");
    if at != At::FullScreen {
        // Back from the episode: the series' details (#147).
        step(app.back());
        step(app.wait_for("id:vod-screen"));
        step(app.wait_for(FIRST));
    }
    if matches!(at, At::Shows | At::Guide) {
        step(app.back());
        step(app.wait_for_gone(FIRST, Duration::from_secs(5)));
        step(app.wait_for(SERIES));
    }
    if at == At::Guide {
        // Back leaves the list for its categories, then the guide.
        for _ in 0..4 {
            if !app.screen().matches("id:vod-screen").unwrap() {
                break;
            }
            step(app.back());
        }
        step(app.wait_for_gone("id:vod-screen", Duration::from_secs(5)));
    }
    assert!(iptv_app::player_has_source(0), "the episode plays on");
    Run {
        app,
        props,
        surface,
        path,
        series: series_key,
    }
}

#[test]
fn revoking_a_series_grant_hides_existing_and_pending_details() {
    let Some(home) = isolated!() else { return };
    let entered = Arc::new(AtomicBool::new(false));
    let request_entered = entered.clone();
    let (release, waiting) = mpsc::channel();
    let waiting = Mutex::new(Some(waiting));
    let server = Server::start_with(&[("/player_api.php", SERIES_INFO.into())], move |target| {
        if target.contains("action=get_series_info") {
            let held = waiting.lock().unwrap().take();
            if let Some(held) = held {
                request_entered.store(true, Ordering::Release);
                let _ = held.recv_timeout(Duration::from_secs(20));
            }
        }
    });
    seed_series(&home, &server.base, false, Lock::Series);
    let mut app = Headless::start_controlled(engine(nsh_core::platform::Idiom::Tv)).unwrap();
    step(app.wait_for_within("text:Generated group", Duration::from_secs(20)));
    let surface = player(&app);
    crate::browse_fixture::open_rail_item(&mut app, "Shows");
    step(app.wait_for("id:vod-screen"));
    step(app.wait_for(SERIES));
    step(app.press(SERIES));
    unlock(&mut app);
    step(app.wait_outside(
        "the provider is holding the details reply",
        Duration::from_secs(10),
        || entered.load(Ordering::Acquire),
    ));
    lock(&mut app, surface);
    release.send(()).unwrap();
    step(app.wait_for_within(
        "text:Details unavailable; refresh the playlist and try again",
        Duration::from_secs(15),
    ));
    assert!(!app.screen().matches(FIRST).unwrap());

    step(app.press(SERIES));
    unlock(&mut app);
    step(app.wait_for(FIRST));
    lock(&mut app, surface);
    // Advance the 1 s parental-enforcement interval (`live_tune::enforce`).
    step(app.run_for(Duration::from_secs(1)));
    step(app.wait_for_gone(FIRST, Duration::from_secs(5)));
    step(app.wait_for(SERIES));
    assert_eq!(player(&app), surface);
    assert_eq!(iptv_app::player_opens(0), 0);
}

/// The player reports the playing episode's last frame, then its end.
fn end(run: &mut Run) {
    let token = run.props.lock().unwrap()["source"]["token"].clone();
    for (name, data) in [
        (
            "timeline",
            json!({"token": token, "seekId": 0, "ms": 120_000, "durationMs": 120_000, "seekable": true}),
        ),
        ("state", json!({"state": "ended"})),
    ] {
        run.app.engine().control().dispatch_event(
            run.surface,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: name.into(),
                data,
            },
        );
        run.app.settle();
    }
}

/// Nothing plays and no further episode opened since `opens`.
fn stopped(run: &mut Run, opens: u64) {
    step(
        run.app
            .wait_outside("playback stopped", Duration::from_secs(10), || {
                !iptv_app::player_has_source(0)
            }),
    );
    assert_eq!(player(&run.app), run.surface, "the same player surface");
    assert_eq!(iptv_app::player_opens(0), opens, "no next episode opened");
}

/// The finished episode is saved watched, and its series waits in
/// Continue watching for the next one.
fn up_next(run: &mut Run) {
    let first = episode_key(&run.series, "101");
    let path = run.path.clone();
    step(run.app.wait_outside(
        "the finished episode saved watched",
        Duration::from_secs(10),
        || {
            crate::isolated::open_database(&path)
                .and_then(|store| store.vod_progress(&first))
                .is_ok_and(|point| point.completed)
        },
    ));
    let store = crate::isolated::open_database(&run.path).unwrap();
    let series = store.vod_progress(&run.series).unwrap();
    assert!(!series.completed, "the series is not finished");
    let shelf = store
        .vod_page(
            &iptv_core::vod::Query {
                kind: iptv_core::vod::Kind::Series,
                continue_watching: true,
                ..Default::default()
            },
            0,
            20,
        )
        .unwrap()
        .0;
    assert_eq!(
        shelf.iter().map(|c| &c.key).collect::<Vec<_>>(),
        [&run.series],
        "Continue watching holds the series"
    );
}

/// Opening the series again chooses the next episode.
fn opens_on_next(run: &mut Run) {
    step(run.app.press(SERIES));
    step(run.app.wait_for(SECOND));
    assert!(
        is_selected(&run.app, SECOND),
        "the series' details choose the next episode"
    );
}

#[test]
fn vod_durable_checkpoint_delta_and_end_preserve_the_series_resume() {
    let Some(home) = isolated!() else { return };
    let mut run = watch(home, At::Guide, false, Lock::None);
    let token = run.props.lock().unwrap()["source"]["token"]
        .as_u64()
        .expect("the playing episode has a numeric token");
    let first = episode_key(&run.series, "101");
    let path = run.path.clone();
    let timeline = |run: &mut Run, position_ms| {
        run.app.engine().control().dispatch_event(
            run.surface,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: "timeline".into(),
                data: json!({
                    "token": token,
                    "seekId": 0,
                    "ms": position_ms,
                    "durationMs": 120_000,
                    "seekable": true,
                }),
            },
        );
    };
    let wait_saved = |run: &mut Run, position_ms| {
        step(run.app.wait_outside(
            &format!("episode's durable checkpoint at {position_ms}"),
            Duration::from_secs(10),
            || {
                crate::isolated::open_database(&path)
                    .and_then(|store| store.vod_progress(&first))
                    .is_ok_and(|point| point.position_ms == position_ms && !point.completed)
            },
        ));
    };

    const DURABLE_DELTA: u64 = 5_000;
    timeline(&mut run, 20_000);
    wait_saved(&mut run, 20_000);
    // A premature write of the first sample would make the second delta only 1ms.
    timeline(&mut run, 20_000 + DURABLE_DELTA - 1);
    timeline(&mut run, 20_000 + DURABLE_DELTA);
    wait_saved(&mut run, 20_000 + DURABLE_DELTA);
    timeline(&mut run, 20_001);
    timeline(&mut run, 20_000);
    wait_saved(&mut run, 20_000);
    assert_eq!(
        crate::isolated::open_database(&path)
            .unwrap()
            .vod_progress(&run.series)
            .unwrap()
            .resume_ms(),
        20_000
    );

    let opens = iptv_app::player_opens(0);
    end(&mut run);
    stopped(&mut run, opens);
    up_next(&mut run);
}

#[test]
fn full_screen_with_autoplay_plays_the_next_episode_full_screen() {
    let Some(home) = isolated!() else { return };
    let mut run = watch(home, At::FullScreen, true, Lock::None);
    end(&mut run);
    plays(&mut run.app, &run.props, "102");
    // OK shows what plays: the next episode.
    step(run.app.press_key("enter"));
    step(run.app.wait_for("text:/Generated Second/"));
    assert!(!run.app.shows("Ready for the next episode"));
    assert!(
        !run.app.screen().matches("id:vod-screen").unwrap(),
        "still full screen"
    );
    assert_eq!(player(&run.app), run.surface);
}

#[test]
fn full_screen_without_autoplay_opens_the_series_details() {
    let Some(home) = isolated!() else { return };
    let mut run = watch(home, At::FullScreen, false, Lock::None);
    let opens = iptv_app::player_opens(0);
    end(&mut run);
    step(run.app.wait_for(READY));
    step(run.app.wait_for("id:vod-screen"));
    assert!(is_selected(&run.app, SECOND), "the next episode chosen");
    assert_eq!(iptv_app::player_opens(0), opens, "nothing more plays");
}

#[test]
fn series_details_with_autoplay_play_the_next_episode_in_the_preview() {
    let Some(home) = isolated!() else { return };
    let mut run = watch(home, At::Details, true, Lock::None);
    let opens = iptv_app::player_opens(0);
    end(&mut run);
    plays(&mut run.app, &run.props, "102");
    assert_eq!(iptv_app::player_opens(0), opens + 1, "one stream opens");
    // The details stay, the next episode (season 1's second) chosen.
    assert!(run.app.screen().matches("id:vod-screen").unwrap());
    step(
        run.app
            .wait_until("the next episode chosen", Duration::from_secs(5), |s| {
                s.accessibility_state(SECOND)
                    .is_ok_and(|state| state.selected)
            }),
    );
    assert!(run.app.shows("Season 1"));
    assert!(!run.app.shows("Ready for the next episode"));
    assert!(!run.app.shows("Enter parental PIN"));
    assert_eq!(player(&run.app), run.surface);
    // That one ending in the preview goes on to season 2's first.
    end(&mut run);
    plays(&mut run.app, &run.props, "201");
    assert_eq!(iptv_app::player_opens(0), opens + 2);
    assert!(run.app.screen().matches("id:vod-screen").unwrap());
    step(
        run.app
            .wait_until("season 2's first chosen", Duration::from_secs(5), |s| {
                s.accessibility_state("label:/^1 · Generated Third/")
                    .is_ok_and(|state| state.selected)
            }),
    );
    assert!(run.app.shows("Season 2"));
    // OK on Play takes it full screen the usual way.
    let preview_token = run.props.lock().unwrap()["source"]["token"]
        .as_u64()
        .expect("the preview has a numeric source token");
    step(run.app.press_key("enter"));
    step(
        run.app
            .wait_for_gone("id:vod-screen", Duration::from_secs(5)),
    );
    step(run.app.wait_outside(
        "a new full-screen source for episode 201 is published",
        Duration::from_secs(10),
        || {
            let props = run.props.lock().unwrap();
            let source = &props["source"];
            iptv_app::player_opens(0) == opens + 3
                && source["token"]
                    .as_u64()
                    .is_some_and(|token| token != preview_token)
                && source["url"].as_str().is_some_and(|url| {
                    url.ends_with("/series/generated-user/generated-pass/201.mp4")
                })
        },
    ));
}

#[test]
fn series_details_without_autoplay_stop_and_choose_the_next_episode() {
    let Some(home) = isolated!() else { return };
    let mut run = watch(home, At::Details, false, Lock::None);
    let opens = iptv_app::player_opens(0);
    end(&mut run);
    stopped(&mut run, opens);
    step(run.app.wait_for(READY));
    assert!(run.app.screen().matches("id:vod-screen").unwrap());
    assert!(is_selected(&run.app, SECOND), "the next episode chosen");
    up_next(&mut run);
}

#[test]
fn a_list_with_autoplay_stops_with_the_next_episode_up_next() {
    let Some(home) = isolated!() else { return };
    let mut run = watch(home, At::Shows, true, Lock::None);
    let opens = iptv_app::player_opens(0);
    end(&mut run);
    stopped(&mut run, opens);
    // Still the Shows list, on the series.
    assert!(run.app.screen().matches("id:vod-screen").unwrap());
    assert!(is_selected(&run.app, SERIES), "the series' card chosen");
    assert!(!run.app.shows("Ready for the next episode"));
    up_next(&mut run);
    opens_on_next(&mut run);
}

#[test]
fn the_guide_without_autoplay_stops_with_the_next_episode_up_next() {
    let Some(home) = isolated!() else { return };
    let mut run = watch(home, At::Guide, false, Lock::None);
    let opens = iptv_app::player_opens(0);
    end(&mut run);
    stopped(&mut run, opens);
    step(run.app.wait_for("text:Nothing playing"));
    assert!(
        !run.app.screen().matches("id:vod-screen").unwrap(),
        "still the guide"
    );
    up_next(&mut run);
}

#[test]
fn the_guide_with_autoplay_stops_too() {
    let Some(home) = isolated!() else { return };
    let mut run = watch(home, At::Guide, true, Lock::None);
    let opens = iptv_app::player_opens(0);
    end(&mut run);
    stopped(&mut run, opens);
    step(run.app.wait_for("text:Nothing playing"));
    assert!(!run.app.screen().matches("id:vod-screen").unwrap());
    up_next(&mut run);
}

#[test]
fn a_list_without_autoplay_stops_too() {
    let Some(home) = isolated!() else { return };
    let mut run = watch(home, At::Shows, false, Lock::None);
    let opens = iptv_app::player_opens(0);
    end(&mut run);
    stopped(&mut run, opens);
    assert!(run.app.screen().matches("id:vod-screen").unwrap());
    assert!(!run.app.shows("Ready for the next episode"));
    up_next(&mut run);
    opens_on_next(&mut run);
}

/// The series' PIN was entered to open it: the next episode plays in the
/// preview with no prompt.
#[test]
fn an_unlocked_series_plays_the_next_episode_in_the_preview_without_a_prompt() {
    let Some(home) = isolated!() else { return };
    let mut run = watch(home, At::Details, true, Lock::Series);
    end(&mut run);
    plays(&mut run.app, &run.props, "102");
    assert!(!run.app.shows("Enter parental PIN"), "no PIN prompt");
    assert!(run.app.screen().matches("id:vod-screen").unwrap());
    assert!(is_selected(&run.app, SECOND));
}

/// The next episode needs a PIN: no prompt pops up; it waits, chosen, and
/// its PIN is asked for once the viewer plays it.
#[test]
fn a_next_episode_needing_a_pin_waits_without_a_prompt() {
    let Some(home) = isolated!() else { return };
    let mut run = watch(home, At::Details, true, Lock::NextEpisode);
    let opens = iptv_app::player_opens(0);
    end(&mut run);
    stopped(&mut run, opens);
    step(run.app.wait_for(READY));
    assert!(!run.app.shows("Enter parental PIN"), "no PIN prompt");
    assert!(run.app.screen().matches("id:vod-screen").unwrap());
    assert!(is_selected(&run.app, SECOND), "the next episode chosen");
    // OK on Play asks for its PIN.
    step(run.app.press_key("enter"));
    step(run.app.wait_for_within(PIN, Duration::from_secs(20)));
}

/// Full screen too, a next episode needing a PIN pops no prompt: its
/// series' details open on it, as with autoplay off.
#[test]
fn full_screen_with_a_next_episode_needing_a_pin_opens_the_details_without_a_prompt() {
    let Some(home) = isolated!() else { return };
    let mut run = watch(home, At::FullScreen, true, Lock::NextEpisode);
    let opens = iptv_app::player_opens(0);
    end(&mut run);
    step(run.app.wait_for(READY));
    step(run.app.wait_for("id:vod-screen"));
    assert!(!run.app.shows("Enter parental PIN"), "no PIN prompt");
    assert!(is_selected(&run.app, SECOND), "the next episode chosen");
    assert_eq!(iptv_app::player_opens(0), opens, "nothing more plays");
}

#[test]
fn explicit_next_episode_rechecks_its_pin_and_only_then_publishes_the_selected_source() {
    let Some(home) = isolated!() else { return };
    let server = Server::start(&[("/player_api.php", SERIES_INFO.into())]);
    seed_series(&home, &server.base, false, Lock::NextEpisode);
    let mut app = Headless::start_controlled(engine(nsh_core::platform::Idiom::Tv)).unwrap();
    let episodes = crate::recorded::Recorded::<Vec<String>>::default();
    let observed = episodes.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let nsh_core::MountItem::ComponentProps { props, .. } = item {
                for (key, value) in props {
                    if key.as_ref() == "source"
                        && let Some(value) = value
                        && let Some(url) = crate::support::upstream_source(value)["url"].as_str()
                        && let Some(episode) = url.rsplit('/').next()
                    {
                        observed.record(|episodes| episodes.push(episode.to_owned()));
                    }
                }
            }
        }
    });
    step(app.wait_for_within("text:Generated group", Duration::from_secs(20)));
    let surface = player(&app);
    crate::browse_fixture::open_rail_item(&mut app, "Shows");
    step(app.press(SERIES));
    step(app.wait_for(FIRST));
    let next = "id:vod-screen >> role:button[Next episode]";
    let opens = iptv_app::player_opens(0);

    step(app.press(next));
    step(app.wait_for_within(PIN, Duration::from_secs(20)));
    assert_eq!(iptv_app::player_opens(0), opens);
    step(app.back());
    step(app.wait_for_gone(PIN, Duration::from_secs(20)));
    assert!(is_selected(&app, FIRST));
    episodes.never("dismissing the PIN opened an episode", |episodes| {
        !episodes.is_empty()
    });

    step(app.press(next));
    unlock(&mut app);
    let played = episodes.wait(
        &mut app,
        "the next episode reached the player surface",
        Duration::from_secs(10),
        |episodes| episodes.last().is_some_and(|episode| episode == "102.mp4"),
    );
    assert_eq!(played, ["102.mp4"]);
    step(app.wait_for_gone(FIRST, Duration::from_secs(10)));
    assert_eq!(player(&app), surface);
    assert_eq!(iptv_app::player_opens(0), opens + 1);
}

#[test]
fn up_and_down_during_vod_open_controls_instead_of_switching_to_live_tv() {
    use crate::AppHeadlessExt;

    let Some(home) = isolated!() else { return };
    let server = Server::start(&[("/player_api.php", SERIES_INFO.into())]);
    let (_path, _series_key) = seed_series(&home, &server.base, false, Lock::None);
    let mut app = Headless::start_controlled(engine(nsh_core::platform::Idiom::Tv)).unwrap();
    let lifetime = crate::tv_shared_controls::record_players(&mut app);
    step(app.wait_for_within("text:Generated group", Duration::from_secs(20)));

    crate::browse_fixture::open_rail_item(&mut app, "Shows");
    step(app.wait_for("id:vod-screen"));
    step(app.wait_for(SERIES));
    step(app.press(SERIES));
    step(app.wait_for(FIRST));
    step(app.press(FIRST));
    step(app.wait_for_gone("id:vod-screen", Duration::from_secs(5)));

    let episode_url = |url: &str| url.ends_with("/series/generated-user/generated-pass/101.mp4");
    let played = lifetime.wait(
        &mut app,
        "episode 101 plays",
        Duration::from_secs(10),
        |l| l.sources.last().is_some_and(|url| episode_url(url)),
    );
    assert_eq!(played.sources.len(), 1);
    let opens = iptv_app::player_opens(0);

    // Dismiss any initial info card so keys arrive over bare full-screen VOD.
    if app.screen().matches("id:player-card").unwrap() {
        step(app.back());
        step(app.wait_for_gone("id:player-card", Duration::from_secs(5)));
    }
    assert!(
        !app.screen().matches("id:play-bar-layer").unwrap(),
        "play bar starts hidden before pressing Down"
    );

    // Down over full-screen VOD opens the play bar instead of zapping to Live TV.
    step(app.press_key("down"));
    step(app.wait_for("id:play-bar-layer"));
    step(app.wait_for("id:play-bar-play-pause"));
    assert!(
        app.screen()
            .matches("id:play-bar-layer >> text:Generated Voyage · Generated First")
            .unwrap(),
        "play bar shows the episode title"
    );
    step(app.run_for(Duration::from_secs(2)));
    assert_eq!(
        iptv_app::player_opens(0),
        opens,
        "Down must not tune a live channel"
    );
    lifetime.never("Down switched away from VOD", |l| {
        l.sources.iter().any(|url| !episode_url(url))
    });

    // Hide the play bar, then press Up: opens the play bar without zapping.
    step(app.back());
    step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(5)));
    step(app.press_key("up"));
    step(app.wait_for("id:play-bar-layer"));
    step(app.run_for(Duration::from_secs(2)));
    assert_eq!(
        iptv_app::player_opens(0),
        opens,
        "Up must not tune a live channel"
    );

    // Hide the play bar, then press Channel+/− and PageUp/PageDown: never zap to Live TV.
    step(app.back());
    step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(5)));
    for key in ["=", "-", "pageup", "pagedown"] {
        step(app.press_key(key));
    }
    step(app.run_for(Duration::from_secs(2)));
    app.assert_quiet(Duration::from_millis(50));
    assert_eq!(
        iptv_app::player_opens(0),
        opens,
        "channel keys must not leave VOD for live TV"
    );
    lifetime.never("any key switched away from VOD", |l| {
        l.sources.iter().any(|url| !episode_url(url))
    });
}

/// A desktop app with the keys of a TV, as `pip_control.rs` runs it: the
/// compact window needs a desktop and a pointer to hover.
fn desktop_tv() -> nsh_engine::EngineConfig {
    let mut config = engine(nsh_core::platform::Idiom::Tv);
    config.environment.os = nsh_core::platform::Os::Linux;
    config
}

/// Menu over the full-screen episode, then its Picture in picture button:
/// the main window turns into the compact window on the same player.
fn enter_pip(run: &mut Run) {
    step(run.app.press_key("m"));
    step(run.app.wait_for(PIP));
    step(run.app.press(PIP));
    step(run.app.wait_for(COMPACT));
    assert!(iptv_app::player_has_source(0), "playing on in the window");
}

#[test]
fn an_episode_plays_in_picture_in_picture_with_no_channel_buttons() {
    let Some(home) = isolated!() else { return };
    let mut run = watch_on(home, At::FullScreen, true, Lock::None, desktop_tv());
    let opens = iptv_app::player_opens(0);
    enter_pip(&mut run);
    assert_eq!(iptv_app::player_opens(0), opens, "no second stream");
    step(run.app.hover(COMPACT));
    step(run.app.wait_for("id:pip-back"));
    assert!(run.app.screen().matches("id:pip-play").unwrap());
    assert!(
        !run.app.screen().matches("id:pip-previous").unwrap()
            && !run.app.screen().matches("id:pip-next").unwrap(),
        "an episode has no channel to change"
    );
}

#[test]
fn an_episode_ending_in_picture_in_picture_goes_on_with_the_next_one_there() {
    let Some(home) = isolated!() else { return };
    let mut run = watch_on(home, At::FullScreen, true, Lock::None, desktop_tv());
    enter_pip(&mut run);
    end(&mut run);
    plays(&mut run.app, &run.props, "102");
    assert!(
        run.app.screen().matches(COMPACT).unwrap(),
        "the window stays for the next episode"
    );
}

#[test]
fn an_episode_ending_in_picture_in_picture_without_autoplay_returns_to_the_app() {
    let Some(home) = isolated!() else { return };
    let mut run = watch_on(home, At::FullScreen, false, Lock::None, desktop_tv());
    enter_pip(&mut run);
    let opens = iptv_app::player_opens(0);
    end(&mut run);
    step(run.app.wait_for("id:vod-screen"));
    assert!(
        !run.app.screen().matches(COMPACT).unwrap(),
        "nothing plays: the window is the app again, on the series' details"
    );
    assert!(is_selected(&run.app, SECOND), "the next episode chosen");
    assert_eq!(iptv_app::player_opens(0), opens, "nothing more plays");
}
