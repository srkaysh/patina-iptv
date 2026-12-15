//! The player's health and controls, run headless on a manual clock: the
//! test plays the `tv.player` host, sending its `state`, `error`,
//! `position`, `size`, `tracks`, `format`, `pip` and `pipAction` events
//! to surface 0 and reading the props the app sends it (`source`,
//! `videoTrack`, `volume`, ...).
//!
//! What it checks: the waiting pill (loading, buffering, a reconnect
//! quiet for a second, then "Reconnecting…"), a dead live stream's
//! retries and stall checks until the failure card after 150 s (retries
//! going on behind it), OK and "Try again" retrying at once, a fatal
//! error's card at once, a never-played stream's card after the fast
//! attempts, a refusal's wording, a closed live stream reconnecting at
//! once; the tracks the host reports making the strip's choosers act, a
//! chosen track, delay, picture size reaching the host, a new stream
//! forgetting them; the strip's and the card's buttons, the remote's
//! other keys (previous channel, info, play/pause, the guide over the
//! video, Stop); the window's buttons; catch-up: an older day paged in,
//! reopening where it played, giving up after the fast attempts, seeking
//! (keys, the play bar's buttons and its progress line), the end of a
//! replay and Next back to live; the play bar: what the host reported,
//! mute and volume, tracks, program details, hiding by itself, picture
//! in picture (stopping playback closes it).
//!
//! Synthetic data only: a three-channel playlist "picked" from a file,
//! channel one with three days of catch-up, its guide a local XMLTV file.

use crate::AppHeadlessExt;
use crate::browse_fixture;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::headless::Headless;
use iptv_epg::format_xmltv_time;
use nsh_core::picker::PickedFile;
use nsh_core::platform::Idiom;
use nsh_core::time::Clock;
use nsh_core::{
    EventKind, EventPayload, ImageData, MountItem, NodeId, Point, Size, element::Root, prelude::*,
};
use nsh_engine::EngineConfig;
use serde_json::{Value, json};

const IMPORT: Duration = Duration::from_secs(20);
/// Programs of 45 minutes, "Show <n>" counting from the one on now (0).
const LEN: i64 = 45 * 60;
const CARD: &str = "id:player-card";

/// The props the app last sent each native component.
type Props = Arc<Mutex<HashMap<NodeId, HashMap<String, Value>>>>;

fn observe_player_props(app: &mut Headless) -> Props {
    let props: Props = Arc::default();
    let observed = props.clone();
    app.observe(move |_, batch| {
        let mut props = observed.lock().unwrap();
        for item in &batch.items {
            if let MountItem::ComponentProps { id, props: changed } = item {
                let entry = props.entry(*id).or_default();
                for (name, value) in changed {
                    let value = value.clone().unwrap_or(Value::Null);
                    let value = if name.as_ref() == "source" {
                        crate::support::upstream_source(&value)
                    } else {
                        value
                    };
                    entry.insert(name.to_string(), value);
                }
            }
        }
    });
    props
}

fn guide(now: i64) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\"?><tv>\
         <channel id=\"one\"><display-name>One</display-name></channel>\
         <channel id=\"two\"><display-name>Two</display-name></channel>",
    );
    let first = now - 3 * 86_400 + 20 * 60;
    let live = (now - first) / LEN;
    for channel in ["one", "two"] {
        let mut k = 0;
        while first + k * LEN < now + 6 * 3_600 {
            let (start, stop) = (first + k * LEN, first + (k + 1) * LEN);
            xml.push_str(&format!(
                "<programme channel=\"{channel}\" start=\"{}\" stop=\"{}\"><title>Show {}</title>\
                 <desc>Generated program synopsis.</desc></programme>",
                format_xmltv_time(start),
                format_xmltv_time(stop),
                k - live
            ));
            k += 1;
        }
    }
    xml + "</tv>"
}

/// The app's log lines so far. The scenario's process has no other logger:
/// they are printed as the app prints them (into the test's output) and
/// kept, for what an event does that only its log line shows.
struct Lines(Mutex<Vec<(Instant, String)>>);

static LOG: Lines = Lines(Mutex::new(Vec::new()));

impl log::Log for Lines {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = record.args().to_string();
        eprintln!("[{} {}] {line}", record.level(), record.target());
        self.0.lock().unwrap().push((nsh_core::time::now(), line));
    }

    fn flush(&self) {}
}

/// Whether the app logged exactly `line`.
fn logged(line: &str) -> bool {
    LOG.0.lock().unwrap().iter().any(|(_, l)| l == line)
}

fn step(r: Result<(), String>) {
    r.unwrap_or_else(|e| panic!("{e}"));
}

/// Surface 0's `tv.player` (the only one outside multiview).
fn player(app: &Headless) -> NodeId {
    let natives: Vec<_> = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|n| n.test_id.as_deref() == Some("video-player"))
        .collect();
    assert_eq!(natives.len(), 1, "one player surface");
    natives[0].id
}

/// The host sends `name` with `data` from surface 0; the app settles.
pub(super) fn send(app: &mut Headless, name: &str, data: Value) {
    let id = player(app);
    app.engine().control().dispatch_event(
        id,
        EventKind::NativeEvent,
        EventPayload::Native {
            name: name.into(),
            data,
        },
    );
    app.settle();
}

fn state(app: &mut Headless, state: &str) {
    send(app, "state", json!({ "state": state }));
}

fn network_error(app: &mut Headless) {
    send(
        app,
        "error",
        json!({ "code": "ERROR_CODE_IO_NETWORK_CONNECTION_FAILED" }),
    );
}

/// The last value of prop `name` the app sent surface 0.
fn prop(app: &Headless, props: &Props, name: &str) -> Value {
    let id = player(app);
    props
        .lock()
        .unwrap()
        .get(&id)
        .and_then(|p| p.get(name).cloned())
        .unwrap_or(Value::Null)
}

/// The last source props observed at the native player on this screen.
fn native_source(screen: &nsh_testing::Screen, props: &Props) -> Value {
    let id = screen
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("video-player"))
        .expect("a native player")
        .id;
    props
        .lock()
        .unwrap()
        .get(&id)
        .and_then(|p| p.get("source"))
        .cloned()
        .unwrap_or(Value::Null)
}

fn wait_live_source(app: &mut Headless, props: &Props, expected: &str) {
    step(app.wait_until(
        "selected native live source",
        Duration::from_secs(5),
        |screen| {
            let source = native_source(screen, props);
            iptv_app::player_has_source(0)
                && source["live"] == json!(true)
                && source["reconnect"] == json!(false)
                && source["url"] == expected
        },
    ));
}

/// A same-URL retry must reach the native props observer before this host
/// reads its flags or emits events for that load. The open counter alone can
/// advance while the observer still holds the previous source props.
fn wait_live_reload(app: &mut Headless, props: &Props, previous: &Value, reconnect: bool) -> Value {
    step(app.run_until(
        "new native live retry props",
        Duration::from_secs(5),
        |screen| {
            let source = native_source(screen, props);
            iptv_app::player_has_source(0)
                && source["live"] == json!(true)
                && source["reconnect"] == json!(reconnect)
                && source["token"].as_u64().is_some()
                && source["token"] != previous["token"]
                && source["url"] == previous["url"]
        },
    ));
    prop(app, props, "source")
}

/// The retry-timing fixture holds its manual clock during external I/O.
fn wait_live_reload_fixed(
    app: &mut Headless,
    props: &Props,
    previous: &Value,
    reconnect: bool,
) -> Value {
    // External authorization runs in real time. Pump its actual native props
    // at the current manual time, so a slow worker cannot manufacture stalls.
    step(app.wait_until(
        "a new native retry token",
        Duration::from_secs(5),
        |screen| {
            let source = native_source(screen, props);
            iptv_app::player_has_source(0)
                && source["live"] == json!(true)
                && source["reconnect"] == json!(reconnect)
                && source["token"].as_u64().is_some()
                && source["token"] != previous["token"]
                && source["url"] == previous["url"]
        },
    ));
    prop(app, props, "source")
}

fn wait_archive_source(
    app: &mut Headless,
    props: &Props,
    previous: &Value,
    reconnect: bool,
) -> Value {
    // UI labels can precede async authorization. The old archive also has
    // live=false; its token must change before this host sends ready/position.
    step(app.wait_until(
        "new authorized native archive source",
        Duration::from_secs(5),
        |screen| {
            let source = native_source(screen, props);
            iptv_app::player_has_source(0)
                && source["live"] == json!(false)
                && source["reconnect"] == json!(reconnect)
                && source["token"].as_u64().is_some()
                && source["token"] != previous["token"]
                && source["url"]
                    .as_str()
                    .is_some_and(|url| url.contains("?utc="))
        },
    ));
    prop(app, props, "source")
}

fn archive_start(source: &Value) -> i64 {
    source["url"]
        .as_str()
        .unwrap()
        .split_once("?utc=")
        .unwrap()
        .1
        .split('&')
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

/// The view taking touches along a bar (the volume, the progress line):
/// laid over the bar it shares its bounds with (sized `size(w, h)`), the
/// last such one on screen.
fn touch_area(app: &Headless, size: impl Fn(f32, f32) -> bool) -> String {
    let nodes = app.screen().layout_nodes();
    let over = nodes
        .iter()
        .enumerate()
        .filter(|(i, n)| {
            n.text.is_none()
                && !n.hidden
                && size(n.bounds.size.width.0, n.bounds.size.height.0)
                && nodes[..*i].iter().any(|m| m.bounds == n.bounds)
        })
        .map(|(_, n)| n.id)
        .last()
        .expect("a touch area");
    format!("view:{over}")
}

/// Whether something on screen matches `selector`.
fn seen(app: &Headless, selector: &str) -> bool {
    app.screen().matches(selector).unwrap()
}

fn opens() -> u64 {
    iptv_app::player_opens(0)
}

/// Moves the clock by `time` (timers run as they come due).
fn run(app: &mut Headless, time: Duration) {
    step(app.run_for(time));
}

/// Advance only to the next stall/backoff boundary. Each fired retry must
/// publish a new native token before its next stall is simulated.
fn run_published_retries(app: &mut Headless, props: &Props, clock: &Clock, time: Duration) {
    let end = clock.now() + time;
    while clock.now() < end {
        let now = clock.now();
        let previous = prop(app, props, "source");
        let (retry, stall) = {
            let lines = LOG.0.lock().unwrap();
            let retry = lines.iter().rev().find_map(|(at, line)| {
                let (_, wait) = line
                    .strip_prefix("iptv player 0 retry ")?
                    .split_once(" in ")?;
                Some(*at + Duration::from_millis(wait.strip_suffix(" ms")?.parse().ok()?))
            });
            let stall = lines.iter().rev().find_map(|(at, line)| {
                line.starts_with("iptv player 0 open:")
                    .then_some(*at + Duration::from_secs(15))
            });
            (retry, stall)
        };
        let until = retry
            .into_iter()
            .chain(stall)
            .filter(|at| *at > now)
            .fold(end, Instant::min);
        run(app, until.saturating_duration_since(now));
        if retry.is_some_and(|at| at > now && at <= clock.now()) {
            wait_live_reload_fixed(app, props, &previous, true);
        }
    }
}

#[test]
fn avplay_picture_loss_covers_the_backdrop_until_the_same_source_renders_again() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("IPTV_TEST_VIDEO_UNDER_PAGE", "1")],
    ) else {
        return;
    };
    browse_fixture::two_step_preview(home.path());
    let streams = crate::support::Server::start(&[]);
    let one = streams.url("/one.m3u8");
    let two = streams.url("/two.m3u8");
    let playlist =
        format!("#EXTM3U\n#EXTINF:-1,Generated One\n{one}\n#EXTINF:-1,Generated Two\n{two}\n");
    let mut app = Headless::start_controlled(EngineConfig {
        viewport: Size::new(px(960.0), px(540.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    })
    .unwrap();
    let props = observe_player_props(&mut app);
    app.on_pick(move |_| crate::support::picked(playlist.clone()));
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
    step(app.wait_for_within("text:Generated One", IMPORT));
    step(app.set_environment("a TV", |e| e.idiom = Idiom::Tv));

    let id = player(&app);
    let root = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.id == id)
        .unwrap()
        .parent;
    let root = format!("view:{root}");
    let backgrounds = |app: &Headless| {
        [root.as_str(), "id:video-backdrop"].map(|selector| {
            app.screen()
                .view_style(selector)
                .unwrap()
                .unwrap()
                .background_color
        })
    };
    let opaque = backgrounds(&app);
    assert!(
        opaque
            .iter()
            .all(|color| color.is_some_and(|c| c & 0xff == 0xff))
    );

    browse_fixture::choose_fullscreen(&mut app);
    wait_live_source(&mut app, &props, &one);
    state(&mut app, "ready");
    let old_token = prop(&app, &props, "source")["token"].as_u64().unwrap();
    send(&mut app, "firstRender", json!({ "token": old_token }));
    assert_eq!(backgrounds(&app), [None, None]);

    let preparing = iptv_app::hold_source_preparation();
    step(app.press_key("down"));
    step(crate::isolated::wait_outside(
        &mut app,
        "replacement source preparation",
        Duration::from_secs(5),
        || preparing.wait_entered(Duration::ZERO),
    ));
    assert_eq!(prop(&app, &props, "source")["token"], json!(old_token));
    assert_eq!(backgrounds(&app), [None, None]);
    send(&mut app, "pictureLost", json!({ "token": old_token }));
    assert_eq!(
        backgrounds(&app),
        opaque,
        "the mounted picture released during preparation"
    );
    send(&mut app, "firstRender", json!({ "token": old_token }));
    assert_eq!(
        backgrounds(&app),
        opaque,
        "the prior source no longer accepts render evidence"
    );
    drop(preparing);

    wait_live_source(&mut app, &props, &two);
    state(&mut app, "ready");
    let source = prop(&app, &props, "source");
    let token = source["token"].as_u64().unwrap();
    let opened = opens();
    send(&mut app, "firstRender", json!({ "token": old_token }));
    assert_eq!(backgrounds(&app), opaque, "stale first render");
    send(&mut app, "firstRender", json!({ "token": token }));
    assert_eq!(backgrounds(&app), [None, None]);
    send(&mut app, "pictureLost", json!({ "token": old_token }));
    assert_eq!(backgrounds(&app), [None, None], "stale picture loss");

    state(&mut app, "buffering");
    assert_eq!(backgrounds(&app), [None, None], "midstream rebuffering");
    state(&mut app, "ready");
    assert_eq!(backgrounds(&app), [None, None]);

    step(app.press_key("space"));
    assert_eq!(prop(&app, &props, "paused"), json!(true));
    send(&mut app, "pictureLost", json!({ "token": token }));
    assert_eq!(backgrounds(&app), opaque, "AVPlay released this picture");
    state(&mut app, "buffering");
    state(&mut app, "ready");
    assert_eq!(backgrounds(&app), opaque, "reopened while still paused");
    assert_eq!(prop(&app, &props, "paused"), json!(true));

    step(app.press_key("space"));
    assert_eq!(prop(&app, &props, "paused"), json!(false));
    assert_eq!(backgrounds(&app), opaque, "resume is not render evidence");
    send(&mut app, "firstRender", json!({ "token": token }));
    assert_eq!(backgrounds(&app), [None, None]);
    send(
        &mut app,
        "error",
        json!({ "token": old_token, "code": "io", "http": 503 }),
    );
    assert_eq!(
        backgrounds(&app),
        [None, None],
        "a stale error kept the picture"
    );
    assert_eq!(player(&app), id, "the player surface stayed mounted");
    assert_eq!(prop(&app, &props, "source"), source);
    assert_eq!(opens(), opened, "Patina kept the source and token");
    send(
        &mut app,
        "error",
        json!({ "token": token, "code": "io", "http": 503 }),
    );
    assert_eq!(
        backgrounds(&app),
        opaque,
        "the current error releases the picture"
    );
}

#[test]
fn tracks_from_the_previous_native_source_cannot_be_selected() {
    let Some(home) = isolated!() else { return };
    let sources = crate::recorded::Recorded::<Value>::default();
    let record = sources.clone();
    let mut settings = iptv_settings::Settings::new();
    settings
        .set("guide.switch_delay", iptv_settings::Value::ms(0))
        .unwrap();
    let mut fixture = crate::personalization::start_with_setup(home, settings, |app| {
        app.observe(move |_, batch| {
            for item in &batch.items {
                if let MountItem::ComponentProps { props, .. } = item {
                    for (name, source) in props {
                        if name.as_ref() == "source"
                            && let Some(source) = source
                        {
                            record.record(|seen| *seen = crate::support::upstream_source(source));
                        }
                    }
                }
            }
        });
    });
    let app = &mut fixture.app;
    step(app.press_key("enter"));
    let first = sources.wait(app, "Local A source", Duration::from_secs(5), |source| {
        source["url"] == "http://example.test/a"
    });
    let old_token = first["token"].as_u64().unwrap();
    state(app, "ready");
    step(app.press_key("enter"));
    step(app.press_key("up"));
    step(app.wait_for("id:player-banner >> text:/Local B$/"));
    let second = sources.wait(app, "Local B source", Duration::from_secs(5), |source| {
        source["url"] == "http://example.test/b"
    });
    let token = second["token"].as_u64().unwrap();
    assert_ne!(old_token, token);
    state(app, "ready");

    let pause = "id:play-bar-play-pause";
    if !seen(app, pause) {
        step(app.press("label:Video"));
    }
    step(app.wait_for(pause));
    step(app.play_bar_option("Subtitles and tracks"));
    step(app.wait_for("text:Subtitles"));
    let mut current = tracks();
    current["token"] = json!(token);
    current["text"][0]["id"] = json!("current-subtitle");
    current["text"][0]["label"] = json!("Current channel subtitle");
    send(app, "tracks", current);
    let current_entry = "id:chooser-layer >> text:/Current channel subtitle$/";
    step(app.wait_for(current_entry));

    let mut retired = tracks();
    retired["token"] = json!(old_token);
    retired["text"][0]["id"] = json!("retired-subtitle");
    retired["text"][0]["label"] = json!("Retired channel subtitle");
    send(app, "tracks", retired);
    assert_eq!(
        (
            seen(app, current_entry),
            seen(app, "id:chooser-layer >> text:/Retired channel subtitle$/"),
        ),
        (true, false),
        "current and retired subtitle visibility after the old source's report",
    );

    // Older hosts still report untagged track lists.
    let mut untagged = tracks();
    untagged["text"][0]["label"] = json!("Untagged subtitle");
    send(app, "tracks", untagged);
    step(app.wait_for("id:chooser-layer >> text:/Untagged subtitle$/"));
}

#[test]
fn a_replaced_source_cannot_change_desktop_stream_information() {
    let Some(home) = isolated!() else { return };
    let mut fixture = crate::desktop_workflows::start(home, |settings| {
        settings
            .set("guide.after_choosing", iptv_settings::Value::choice("stay"))
            .unwrap();
        settings
            .set("guide.switch_delay", iptv_settings::Value::ms(0))
            .unwrap();
    });
    let app = &mut fixture.app;
    let published = &fixture.seen;
    let wait_for_source = |app: &mut Headless, name: &str, url: &str| {
        step(app.wait_outside(name, Duration::from_secs(5), || {
            published.has_published_source(0)
                && crate::support::upstream_source(&published.prop(0, "source"))["url"] == url
        }));
        published.prop(0, "source")["token"].as_u64().unwrap()
    };

    let first_channel = "id:guide-ui >> text:Desk 03";
    step(app.press(first_channel));
    let retired = wait_for_source(app, "Desk 03 source", "http://stream.example.test/3.m3u8");
    let surface = player(app);
    step(app.press(first_channel));
    assert!(crate::desktop_workflows::video_full_screen(app));

    // Keep both outgoing payloads until the replacement has published.
    let held_size = json!({ "token": retired, "width": 640, "height": 360 });
    let held_format = json!({ "token": retired, "fps": 25.0, "channels": 2 });
    step(app.press_key("up"));
    let current = wait_for_source(app, "Desk 04 source", "http://stream.example.test/4.m3u8");
    assert_ne!(retired, current);
    assert_eq!(
        player(app),
        surface,
        "the persistent player receives both reports"
    );

    send(
        app,
        "size",
        json!({ "token": current, "width": 1920, "height": 1080 }),
    );
    send(
        app,
        "format",
        json!({ "token": current, "fps": 50.0, "channels": 6 }),
    );
    step(app.press_key("i"));
    let current_badges = ["FHD", "50 fps", "5.1"];
    for badge in current_badges {
        step(app.wait_for(&format!("{CARD} >> text:{badge}")));
    }

    send(app, "size", held_size);
    send(app, "format", held_format);
    let retired_badges = ["SD", "25 fps", "Stereo"];
    assert_eq!(
        (
            current_badges.map(|badge| seen(app, &format!("{CARD} >> text:{badge}"))),
            retired_badges.map(|badge| seen(app, &format!("{CARD} >> text:{badge}"))),
        ),
        ([true; 3], [false; 3]),
        "size, frame rate and audio layout still describe the replacement source",
    );

    send(
        app,
        "size",
        json!({ "token": current, "width": 3840, "height": 2160 }),
    );
    send(
        app,
        "format",
        json!({ "token": current, "fps": 60.0, "channels": 8 }),
    );
    for badge in ["4K", "60 fps", "7.1"] {
        step(app.wait_for(&format!("{CARD} >> text:{badge}")));
    }
}

#[test]
fn the_player_follows_its_host_through_waits_failures_and_replays() {
    let Some(home) = isolated!() else { return };
    browse_fixture::two_step_preview_with(home.path(), browse_fixture::bind_ok_to_info_card);
    // Log lines run as in the app, into the test's output and `LOG`.
    log::set_logger(&LOG).expect("this process's only logger");
    log::set_max_level(log::LevelFilter::Info);
    // Where the first playlist's last channel goes is taken (a directory):
    // saving it fails, which only logs.
    let data = home.data_dir();
    std::fs::create_dir_all(data.join("last_channel-1")).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let guide_path = home.path().join("guide.xml");
    std::fs::write(&guide_path, guide(now)).unwrap();
    // A local 404 ends the live-input probe. This test supplies the native
    // player's events itself after source publication.
    let streams = crate::support::Server::start(&[]);
    let one = streams.url("/one.m3u8");
    let two = streams.url("/two.m3u8");
    let three = streams.url("/three.m3u8");
    let playlist = format!(
        "#EXTM3U url-tvg=\"{}\"\n\
         #EXTINF:-1 tvg-id=\"one\" group-title=\"News\" catchup=\"shift\" catchup-days=\"3\",Test Channel One\n{one}\n\
         #EXTINF:-1 tvg-id=\"two\" group-title=\"News\",Test Channel Two\n{two}\n\
         #EXTINF:-1 tvg-id=\"three\" group-title=\"News\",Test Channel Three\n{three}\n",
        guide_path.display()
    );
    let size = Size::new(px(960.0), px(540.0));
    let clock = Clock::manual(SystemTime::now());
    let mut config = EngineConfig {
        viewport: size,
        clock: clock.clone(),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    // The window full screen video fills.
    config.environment.window = size;
    let mut app = Headless::start_controlled(config).unwrap();
    let props = observe_player_props(&mut app);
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
    step(app.wait_for_within("text:Show 0", IMPORT));
    step(app.set_environment("a TV", |e| e.idiom = Idiom::Tv));

    // --- Waiting -----------------------------------------------------------
    // OK plays channel one in the preview: the host gets its stream, live,
    // and the preview's pill says it loads until the host is ready.
    let before = opens();
    step(app.press_key("enter"));
    step(app.wait_for("text:Loading…"));
    step(
        app.wait_outside("authorized player load", Duration::from_secs(5), || {
            opens() > before
        }),
    );
    wait_live_source(&mut app, &props, &one);
    assert_eq!(opens(), before + 1, "one open");
    // No channel played before it: ⏮ does nothing.
    step(app.press_key("p"));
    step(
        app.wait_outside("authorized player load", Duration::from_secs(5), || {
            opens() > before
        }),
    );
    assert_eq!(opens(), before + 1, "nothing else opened");
    let source = prop(&app, &props, "source");
    assert_eq!(source["url"], one.as_str());
    assert_eq!(
        (&source["live"], &source["reconnect"]),
        (&json!(true), &json!(false))
    );
    state(&mut app, "ready");
    step(app.wait_for_gone("text:Loading…", Duration::from_secs(1)));
    // Rebuffering shows its own pill; what the app does not know changes
    // nothing.
    state(&mut app, "buffering");
    step(app.wait_for("text:Buffering…"));
    state(&mut app, "ready");
    step(app.wait_for_gone("text:Buffering…", Duration::from_secs(1)));
    state(&mut app, "warming-up");
    send(&mut app, "unknown", json!({}));
    assert!(!seen(&app, "text:/…$/"), "no pill");
    // A state outside the contract is still named on the status line,
    // which its log line shows; one without a name is `?`.
    send(&mut app, "state", json!({}));
    assert!(logged("iptv player 0 state: warming-up"));
    assert!(logged("iptv player 0 state: ?"));
    // A malformed size retains its reported-size proxy mark and raw log,
    // while neither malformed nor valid dimensions establish rendered evidence.
    assert!(!iptv_app::startup::marked("video size"));
    send(&mut app, "size", json!({ "width": 1280 }));
    assert!(iptv_app::startup::marked("video size"));
    assert!(logged("iptv player 0 size: 1280×null"));
    send(
        &mut app,
        "size",
        json!({ "width": (1_u64 << 32) + 1280, "height": 720 }),
    );
    assert!(logged("iptv player 0 size: 4294968576×720"));
    assert!(!iptv_app::startup::marked("video rendered"));
    let token = source["token"].as_u64().unwrap();
    send(&mut app, "firstRender", json!({"token": token + 1}));
    assert!(
        !iptv_app::startup::marked("video rendered"),
        "stale renderer token"
    );
    send(&mut app, "firstRender", json!({"token": token}));
    assert!(iptv_app::startup::marked("video rendered"));
    // A position without its time does nothing.
    send(&mut app, "position", json!({}));
    assert!(!seen(&app, "text:/…$/"), "still no pill");

    // A stream that played drops: it reconnects quietly for a second
    // (the last frame stays), then says so; the retry reopens it as a
    // reconnect after a second.
    network_error(&mut app);
    assert!(!seen(&app, "text:Reconnecting…"), "quiet at first");
    run(&mut app, Duration::from_millis(1100));
    step(app.wait_for("text:Reconnecting…"));
    step(
        app.wait_outside("authorized player load", Duration::from_secs(5), || {
            opens() >= before + 2
        }),
    );
    wait_live_reload(&mut app, &props, &source, true);
    assert_eq!(opens(), before + 2, "the retry reopened it");
    assert_eq!(prop(&app, &props, "source")["reconnect"], json!(true));
    state(&mut app, "ready");
    step(app.wait_for_gone("text:Reconnecting…", Duration::from_secs(1)));

    // --- Failures ----------------------------------------------------------
    // Full screen; then the stream dies for good: stall checks and retries
    // go on (each reopened stream stalls after 15 s) until it has been down
    // 150 s, then the card says so, retries going on behind it.
    step(app.press_key("enter"));
    step(app.wait_for("id:player-banner"));
    let before = opens();
    network_error(&mut app);
    let outage = clock.now();
    while !seen(&app, "text:/^Can't play/") {
        let down = clock.now().saturating_duration_since(outage);
        assert!(down < Duration::from_secs(200), "no card after {down:?}");
        run_published_retries(&mut app, &props, &clock, Duration::from_secs(5));
    }
    let down = clock.now().saturating_duration_since(outage);
    assert!(down >= Duration::from_secs(150), "the card after {down:?}");
    step(app.wait_for("text:Can't play Test Channel One"));
    // The last failure was a stall.
    step(app.wait_for("text:The stream stopped sending video."));
    step(app.wait_for("text:/· still trying$/"));
    step(app.wait_for("text:OK  Try again"));
    step(app.press_key("m"));
    step(app.wait_for("id:play-bar-layer"));
    assert!(
        !app.screen()
            .accessibility_state("id:player-retry")
            .unwrap()
            .selected
    );
    assert!(
        app.screen()
            .accessibility_state("id:play-bar-play-pause")
            .unwrap()
            .selected
    );
    assert!(
        !seen(&app, "text:OK  Try again"),
        "retry does not claim OK while the bar owns remote focus"
    );
    step(app.back());
    step(app.wait_for("text:OK  Try again"));
    assert!(opens() >= before + 6, "{} retries", opens() - before);
    // Behind the card retries go on (every 30 s, each stalling in 15).
    let behind = opens();
    run_published_retries(&mut app, &props, &clock, Duration::from_secs(46));
    assert!(opens() > behind, "a retry behind the card");
    assert!(seen(&app, "text:/^Can't play/"), "the card stays");

    // OK tries again at once: a new session, the card gone.
    let before = opens();
    let previous = prop(&app, &props, "source");
    step(app.press_key("enter"));
    step(app.wait_for_gone("text:/^Can't play/", Duration::from_secs(1)));
    step(
        app.wait_outside("authorized player load", Duration::from_secs(5), || {
            opens() > before
        }),
    );
    wait_live_reload(&mut app, &props, &previous, false);
    assert_eq!(opens(), before + 1);
    state(&mut app, "ready");

    // A live stream can leave the provider's rolling window while paused.
    // Resuming may play briefly before its old HTTP resource expires; the
    // app should reopen the live stream automatically instead of dead-ending.
    step(app.press_key("space"));
    step(app.wait_for("text:PAUSED"));
    run(&mut app, Duration::from_secs(3 * 60));
    step(app.press_key("space"));
    step(app.wait_for_gone("text:PAUSED", Duration::from_secs(1)));
    let before = opens();
    let previous = prop(&app, &props, "source");
    send(
        &mut app,
        "error",
        json!({ "code": "ERROR_CODE_IO_BAD_HTTP_STATUS", "http": 410 }),
    );
    run(&mut app, Duration::from_secs(1));
    step(app.wait_outside(
        "expired live resource retried",
        Duration::from_secs(5),
        || opens() > before,
    ));
    wait_live_reload(&mut app, &props, &previous, true);
    assert!(
        !seen(&app, "text:/^Can't play/"),
        "reconnect instead of failure"
    );
    state(&mut app, "ready");

    // A blocked HTTPS-to-HTTP redirect stops immediately with a clear error
    // and an action that enables the setting and retries (#722).
    assert_eq!(
        prop(&app, &props, "source")["allowHttpsDowngrade"],
        json!(false)
    );
    let before = opens();
    let previous = prop(&app, &props, "source");
    send(
        &mut app,
        "error",
        json!({ "code": "ERROR_CODE_HTTPS_DOWNGRADE" }),
    );
    step(app.wait_for("text:This provider redirected to an unencrypted connection."));
    step(app.wait_for("text:OK  Allow HTTPS to HTTP redirects"));
    assert!(!seen(&app, "text:Reconnecting…"), "no reconnect loop");
    run(&mut app, Duration::from_secs(5));
    assert_eq!(opens(), before, "blocked downgrade does not auto-retry");
    step(app.press_key("enter"));
    step(app.wait_for_gone("text:/^Can't play/", Duration::from_secs(1)));
    step(app.wait_outside(
        "downgrade opt-in retry reached the native player",
        Duration::from_secs(5),
        || opens() > before,
    ));
    let retried = wait_live_reload(&mut app, &props, &previous, false);
    assert_eq!(retried["allowHttpsDowngrade"], json!(true));
    state(&mut app, "ready");

    // An unsupported format remains a fatal failure and keeps Try again.
    send(
        &mut app,
        "error",
        json!({ "code": "ERROR_CODE_PARSING_MANIFEST_MALFORMED" }),
    );
    step(app.wait_for("text:This stream's format isn't supported."));
    step(app.wait_for("text:/ERROR_CODE_PARSING_MANIFEST_MALFORMED/"));
    let before = opens();
    run(&mut app, Duration::from_secs(40));
    assert_eq!(opens(), before, "fatal errors do not retry");

    // Try again; a stream that never plays gives the fast attempts, then
    // the card (retrying behind it).
    let before = opens();
    let previous = prop(&app, &props, "source");
    step(app.press_key("enter"));
    step(app.wait_for_gone("text:/^Can't play/", Duration::from_secs(1)));
    step(app.wait_outside(
        "explicit retry reached the native player",
        Duration::from_secs(5),
        || opens() > before,
    ));
    wait_live_reload(&mut app, &props, &previous, false);
    for attempt in 0..6 {
        let before = opens();
        let previous = prop(&app, &props, "source");
        network_error(&mut app);
        run(&mut app, Duration::from_secs(5));
        if attempt < 5 {
            step(app.wait_outside(
                "fast live retry reached the native player",
                Duration::from_secs(5),
                || opens() > before,
            ));
            wait_live_reload(&mut app, &props, &previous, false);
        }
    }
    step(app.wait_for("text:Can't play Test Channel One"));
    step(app.wait_for("text:/· still trying$/"));

    // A refusal names the provider's limit when it is not known.
    let before = opens();
    let previous = prop(&app, &props, "source");
    step(app.press_key("enter"));
    step(app.wait_for_gone("text:/^Can't play/", Duration::from_secs(1)));
    step(app.wait_outside(
        "explicit retry reached the native player",
        Duration::from_secs(5),
        || opens() > before,
    ));
    wait_live_reload(&mut app, &props, &previous, false);
    for attempt in 0..6 {
        let before = opens();
        let previous = prop(&app, &props, "source");
        send(
            &mut app,
            "error",
            json!({ "code": "ERROR_CODE_IO_BAD_HTTP_STATUS", "http": 403 }),
        );
        run(&mut app, Duration::from_secs(5));
        if attempt < 5 {
            step(app.wait_outside(
                "refused live retry reached the native player",
                Duration::from_secs(5),
                || opens() > before,
            ));
            wait_live_reload(&mut app, &props, &previous, false);
        }
    }
    step(app.wait_for("text:The provider is refusing this stream for now."));

    // Zapping starts a new session: the card goes.
    step(app.press_key("up"));
    step(app.wait_for_gone("text:/^Can't play/", Duration::from_secs(1)));
    step(app.wait_for("id:player-banner >> text:/Test Channel Two$/"));
    wait_live_source(&mut app, &props, &two);
    state(&mut app, "ready");

    // --- Tracks and format -------------------------------------------------
    // What the host reports of the open stream: its tracks make the
    // strip's track buttons act; a chosen track goes back to the host.
    send(&mut app, "size", json!({ "width": 1280, "height": 720 }));
    send(&mut app, "format", json!({ "fps": 25.0, "channels": 6 }));
    send(&mut app, "format", json!({}));
    send(&mut app, "tracks", tracks());
    send(&mut app, "tracks", tracks());
    send(&mut app, "position", json!({ "ms": 4000 }));
    assert_eq!(prop(&app, &props, "videoTrack"), json!("auto"));
    strip(&mut app);
    for _ in 0..5 {
        step(app.press_key("right"));
    }
    step(app.press_key("enter"));
    step(app.wait_for("text:/720/"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    app.settle();
    let video = prop(&app, &props, "videoTrack");
    assert!(video == json!("v1") || video == json!("v2"), "{video}");
    // Subtitles by a tap on the strip: on.
    strip(&mut app);
    step(app.press("text:Subtitles · Off"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    app.settle();
    assert_eq!(prop(&app, &props, "textTrack"), json!("t1"));
    // The strip's other buttons by taps, each opening its chooser or
    // screen: the audio track, the sound's delay, the picture size, the
    // sleep timer (set, then off again), the favorite, Search, the
    // channel list and recordings.
    let pick_next = |app: &mut Headless, button: &str| {
        strip(app);
        step(app.press(&format!("text:{button}")));
        step(app.press_key("down"));
        step(app.press_key("enter"));
        app.settle();
    };
    pick_next(&mut app, "/^Audio · /");
    assert_eq!(prop(&app, &props, "audioTrack"), json!("a2"));
    pick_next(&mut app, "Audio delay · 0 ms");
    assert_ne!(prop(&app, &props, "audioDelay"), json!(0));
    let normal = prop(&app, &props, "pictureSize");
    pick_next(&mut app, "Picture size · Normal");
    assert_ne!(prop(&app, &props, "pictureSize"), normal);
    pick_next(&mut app, "Sleep timer · Off");
    strip(&mut app);
    step(app.press("text:/^Sleep timer · 15/"));
    step(app.press_key("up"));
    step(app.press_key("enter"));
    strip(&mut app);
    step(app.wait_for("text:Sleep timer · Off"));
    step(app.press("text:☆ Favorite"));
    step(app.wait_for("text:★ Favorite"));
    // Recordings opens management without replacing the viewing surface.
    step(app.press("text:Recordings"));
    step(app.wait_for("id:recordings-screen"));
    assert!(!seen(&app, "text:No recent searches yet"));
    step(app.back());
    step(app.wait_for_gone("id:recordings-screen", Duration::from_secs(1)));
    // Another stream forgets the tracks and the choices.
    // (`M` toggles the strip, which may be up without its hint.)
    if !seen(&app, "id:play-bar-layer") {
        step(app.press_key("m"));
        step(app.wait_for("id:play-bar-layer"));
    }
    step(app.back());
    step(app.wait_for_gone(STRIP, Duration::from_secs(1)));
    step(app.press_key("down"));
    step(app.wait_for("id:player-banner >> text:/Test Channel One$/"));
    wait_live_source(&mut app, &props, &one);
    app.settle();
    assert_eq!(prop(&app, &props, "videoTrack"), json!("auto"));
    assert_eq!(prop(&app, &props, "textTrack"), json!("off"));

    // --- The remote's other keys ------------------------------------------
    // Right: the most recent channel (Two); ⏮ (P) the one before (One).
    step(app.press_key("right"));
    step(app.wait_for("id:player-banner >> text:/Test Channel Two$/"));
    wait_live_source(&mut app, &props, &two);
    step(app.press_key("p"));
    step(app.wait_for("id:player-banner >> text:/Test Channel One$/"));
    wait_live_source(&mut app, &props, &one);
    // Info, play/pause, and the seek keys, which a live stream ignores.
    step(app.press_key("i"));
    step(app.wait_for(CARD));
    step(app.press_key("space"));
    step(app.wait_for("text:PAUSED"));
    step(app.press_key("space"));
    step(app.press_key("["));
    step(app.press_key("]"));
    assert!(!seen(&app, "text:/^⇢/"), "no seek in a live stream");
    // A live stream the server closed reconnects at once.
    state(&mut app, "ready");
    let before = opens();
    let previous = prop(&app, &props, "source");
    state(&mut app, "ended");
    run(&mut app, Duration::from_millis(100));
    step(
        app.wait_outside("authorized reconnect", Duration::from_secs(5), || {
            opens() > before
        }),
    );
    wait_live_reload(&mut app, &props, &previous, true);
    assert_eq!(opens(), before + 1, "reconnected");
    state(&mut app, "ready");
    // The guide over the video (`G`) hides the status layer; again: the
    // guide alone, OK full screen again.
    let previous = prop(&app, &props, "source");
    network_error(&mut app);
    run(&mut app, Duration::from_millis(1500));
    step(app.wait_for("text:Reconnecting…"));
    step(app.press_key("g"));
    step(app.wait_for_gone("text:Reconnecting…", Duration::from_secs(1)));
    wait_live_reload(&mut app, &props, &previous, true);
    state(&mut app, "ready");
    step(app.press_key("g"));
    step(app.press_key("enter"));
    step(app.wait_for("id:player-banner >> text:/Test Channel One$/"));

    // The window's buttons (Android's picture in picture): pause, play,
    // next and previous channel.
    send(&mut app, "pipAction", json!({ "action": "pause" }));
    step(app.wait_for("text:PAUSED"));
    send(&mut app, "pipAction", json!({ "action": "play" }));
    step(app.wait_for_gone("text:PAUSED", Duration::from_secs(1)));
    send(&mut app, "pipAction", json!({ "action": "next" }));
    step(app.wait_for("text:/Test Channel Two$/"));
    wait_live_source(&mut app, &props, &two);
    send(&mut app, "pipAction", json!({ "action": "previous" }));
    step(app.wait_for("text:/Test Channel One$/"));
    wait_live_source(&mut app, &props, &one);
    // A button the window does not have does nothing, and is logged like
    // the others.
    let before = opens();
    send(&mut app, "pipAction", json!({ "action": "unknown" }));
    assert!(logged("iptv pip: unknown") && logged("iptv pip: previous"));
    assert_eq!(opens(), before, "nothing opened");
    assert!(seen(&app, "text:/Test Channel One$/"), "no zap");
    // The desktop's window state as the host reports it again: no change.
    send(
        &mut app,
        "pip",
        json!({ "supported": true, "tv": false, "active": false }),
    );

    // --- Catch-up ---------------------------------------------------------
    // Stop (long Back): nothing plays, the guide.
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    step(app.wait_for("role:grid[All channels]"));
    assert!(!iptv_app::player_has_source(0), "stopped");
    let before = opens();
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    assert_eq!(opens(), before, "nothing to stop");
    // Two days back: older programs than the guide holds (the last day)
    // are paged in from the store; one there replays; back at now they are
    // dropped again.
    step(app.press_key("mod+left"));
    step(app.press_key("mod+left"));
    step(app.wait_for("text:/^Show -[5-7][0-9]$/"));
    let before_archive = prop(&app, &props, "source");
    step(app.press_key("enter"));
    step(app.wait_for("text:CATCH-UP"));
    let older_archive = wait_archive_source(&mut app, &props, &before_archive, false);
    state(&mut app, "ready");
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    step(app.wait_for("role:grid[All channels]"));
    // Two programs back on channel one, OK replays it.
    step(app.press_key("home"));
    step(app.press_key("left"));
    step(app.press_key("left"));
    step(app.wait_for("text:Show -2"));
    step(app.press_key("enter"));
    step(app.wait_for("text:CATCH-UP"));
    let replay = wait_archive_source(&mut app, &props, &older_archive, false);
    assert!(
        archive_start(&replay) > archive_start(&older_archive),
        "the newly selected program replaces the older day's archive"
    );
    assert_eq!(replay["live"], json!(false));
    state(&mut app, "ready");
    send(&mut app, "position", json!({ "ms": 60_000 }));
    // A replay that played reopens where it was after an error.
    let before = opens();
    network_error(&mut app);
    run(&mut app, Duration::from_millis(1100));
    step(
        app.wait_outside("authorized player load", Duration::from_secs(5), || {
            opens() > before
        }),
    );
    assert_eq!(opens(), before + 1, "reopened");
    let again = wait_archive_source(&mut app, &props, &replay, true);
    assert_ne!(again["url"], replay["url"], "a minute on");
    assert_eq!(
        archive_start(&again),
        archive_start(&replay) + 60,
        "resume exactly one minute on"
    );
    // It gives up after the fast attempts: the card says how many.
    for attempt in 0..6 {
        let previous = prop(&app, &props, "source");
        network_error(&mut app);
        run(&mut app, Duration::from_secs(5));
        // The first retry already ran above; four further native loads use
        // the remaining fast attempts before the archive gives up.
        if attempt < 4 {
            wait_archive_source(&mut app, &props, &previous, true);
        }
    }
    step(app.wait_for("text:Can't reach the provider. Check the connection."));
    step(app.wait_for("text:/· tried 5 times$/"));
    let before = opens();
    run(&mut app, Duration::from_secs(40));
    assert_eq!(opens(), before, "a replay does not retry behind its card");
    // Try again, then a seek: Right chooses five minutes on, which opens
    // once the keys pause.
    let before = opens();
    let previous = prop(&app, &props, "source");
    step(app.press_key("enter"));
    step(app.wait_for_gone("text:/^Can't play/", Duration::from_secs(1)));
    step(app.wait_outside(
        "explicit retry reached the native player",
        Duration::from_secs(5),
        || opens() > before,
    ));
    wait_archive_source(&mut app, &props, &previous, false);
    state(&mut app, "ready");
    let before = opens();
    let previous = prop(&app, &props, "source");
    step(app.press_key("right"));
    step(app.wait_for("text:/^⇢/"));
    run(&mut app, Duration::from_secs(1));
    step(app.wait_for_gone("text:/^⇢/", Duration::from_secs(1)));
    step(
        app.wait_outside("authorized player load", Duration::from_secs(5), || {
            opens() > before
        }),
    );
    wait_archive_source(&mut app, &props, &previous, false);
    assert_eq!(opens(), before + 1, "the archive reopened at the seek");
    // Left: five minutes back.
    let previous = prop(&app, &props, "source");
    step(app.press_key("left"));
    step(app.wait_for("text:/^⇢/"));
    run(&mut app, Duration::from_secs(1));
    step(
        app.wait_outside("authorized player load", Duration::from_secs(5), || {
            opens() >= before + 2
        }),
    );
    wait_archive_source(&mut app, &props, &previous, false);
    assert_eq!(opens(), before + 2, "and back");
    // The replay ends: its card says so, and Next (⏭) returns to live.
    state(&mut app, "ready");
    state(&mut app, "ended");
    step(app.wait_for("text:The program has ended"));
    step(app.wait_for("text:Next (⏭) returns to live."));
    step(app.press_key("n"));
    wait_live_source(&mut app, &props, &one);
    assert_eq!(prop(&app, &props, "source")["live"], json!(true));
    assert_eq!(prop(&app, &props, "source")["url"], one.as_str());
    state(&mut app, "ready");

    // --- The card's action cards ------------------------------------------
    // OK, then Right to a card and OK: Channels (the list over the video),
    // the favorite, More controls (the strip).
    if seen(&app, CARD) {
        step(app.back());
        step(app.wait_for_gone(CARD, Duration::from_secs(1)));
    }
    let card_action = |app: &mut Headless, rights: usize| {
        step(app.press_key("enter"));
        step(app.wait_for("id:player-actions"));
        for _ in 0..rights {
            step(app.press_key("right"));
        }
        step(app.press_key("enter"));
    };
    card_action(&mut app, 3);
    step(app.back());
    card_action(&mut app, 4);
    step(app.wait_for("text:★ Favorite"));
    step(app.back());
    card_action(&mut app, 6);
    step(app.wait_for(STRIP));
    step(app.back());
    step(app.wait_for_gone(STRIP, Duration::from_secs(1)));
    // Left: the channel list over the video; Shift + Left beside it.
    step(app.press_key("left"));
    step(app.back());
    step(app.press_key("shift+left"));
    step(app.back());

    // --- The play bar -----------------------------------------------------
    // A headless pointer press shows the bar, with what the host
    // reported of the stream (lines, class, frame rate).
    step(app.set_environment("a desktop", |e| {
        e.idiom = Idiom::Desktop;
        e.os = if cfg!(target_os = "macos") {
            nsh_core::platform::Os::MacOs
        } else {
            nsh_core::platform::Os::Linux
        };
    }));
    send(&mut app, "size", json!({ "width": 1280, "height": 720 }));
    send(&mut app, "format", json!({ "fps": 50.0 }));
    send(&mut app, "tracks", tracks());
    step(app.press("label:Video"));
    step(app.wait_for("label:Mute"));
    step(app.wait_for("id:play-bar-layer >> id:bar-title"));
    assert!(
        !app.screen()
            .matches("id:play-bar-layer >> text:Generated program synopsis.")
            .unwrap(),
        "the slim play bar leaves the synopsis to Program details"
    );
    assert!(
        !seen(&app, "id:live-progress-hairline"),
        "live playback omits the top hairline progress indicator"
    );
    assert!(
        !app.screen().matches("id:play-bar-time-line").unwrap(),
        "live playback omits the timeline row"
    );
    let title_y = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("bar-title"))
        .expect("bar-title")
        .bounds
        .origin
        .y
        .0;
    let mute_bottom = {
        let b = app
            .screen()
            .layout_nodes()
            .into_iter()
            .find(|node| node.test_id.as_deref() == Some("play-bar-mute"))
            .expect("play-bar-mute")
            .bounds;
        b.origin.y.0 + b.size.height.0
    };
    assert!(
        mute_bottom - title_y <= 80.0,
        "live desktop play bar stays slim (content span {:.1}pt)",
        mute_bottom - title_y
    );
    step(app.wait_for("text:720p"));
    step(app.wait_for("text:/50/"));
    // The rate Android's renderer measured (`pacing`) replaces the declared
    // one for this source; a declared rate after it, and a report from an
    // earlier source, change nothing.
    let token = prop(&app, &props, "source")["token"].as_u64().unwrap();
    assert!(token > 1, "an earlier source's token exists");
    let pacing = |token: u64, fps: f64| {
        json!({
            "token": token, "fps": fps, "measured": fps, "hdr": "sdr", "speed": 1.0,
            "clean": true, "decoded": fps, "rendered": fps, "gateSkips": 0, "forced": 0,
        })
    };
    send(&mut app, "pacing", pacing(token, 25.0));
    step(app.wait_for("text:25 fps"));
    send(&mut app, "format", json!({ "fps": 50.0 }));
    send(&mut app, "pacing", pacing(token - 1, 30.0));
    let mut unrated = pacing(token, 25.0);
    for key in ["fps", "measured"] {
        unrated.as_object_mut().unwrap().remove(key);
    }
    send(&mut app, "pacing", unrated);
    send(&mut app, "format", json!({ "fps": 50.0 }));
    assert!(seen(&app, "text:25 fps"), "the measured rate stays");
    assert!(!seen(&app, "text:/50 fps|30 fps/"));
    // A report without its counters is logged once, by the field it lacks.
    send(&mut app, "pacing", json!({ "token": token, "hdr": "sdr" }));
    send(&mut app, "pacing", json!({ "token": token, "hdr": "sdr" }));
    assert_eq!(
        LOG.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, l)| l == "iptv player 0 pacing: no `speed`")
            .count(),
        1
    );
    // Mute, then the desktop's volume along its bar.
    step(app.press("label:Mute"));
    assert_eq!(prop(&app, &props, "muted"), json!(true));
    step(app.press("label:Mute"));
    assert_eq!(prop(&app, &props, "muted"), json!(false));
    let bar = touch_area(&app, |w, h| w == 96.0 && h == 24.0);
    step(app.drag(&bar, Point::new(px(-20.0), px(0.0))));
    let volume = prop(&app, &props, "volume").as_u64().unwrap();
    assert!(volume < 100, "volume {volume}");
    // The keyboard's volume keys step it.
    step(app.press_key("ctrl+up"));
    assert!(prop(&app, &props, "volume").as_u64().unwrap() > volume);
    step(app.press_key("ctrl+down"));
    assert_eq!(prop(&app, &props, "volume").as_u64().unwrap(), volume);
    // More opens the track chooser.
    step(app.play_bar_option("Subtitles and tracks"));
    step(app.wait_for("text:Subtitles"));
    step(app.press("label:Close the chooser"));
    // The window full screen, and back.
    step(app.play_bar_option("Full screen"));
    step(app.play_bar_option("Full screen"));
    // It hides by itself a few seconds after the last input.
    run(&mut app, Duration::from_secs(8));
    step(app.wait_for_gone("label:Mute", Duration::from_secs(1)));
    // Picture in picture from the bar, and back to the app.
    step(app.press("label:Video"));
    step(app.wait_for("label:Picture in picture"));
    step(app.press("label:Picture in picture"));
    step(app.wait_for("id:pip-video"));
    step(app.hover("id:pip-video"));
    step(app.wait_for("id:pip-back"));
    step(app.press("id:pip-back"));
    step(app.wait_for_gone("id:pip-video", Duration::from_secs(1)));
    // A failed stream's card has its Try again button for the pointer.
    send(
        &mut app,
        "error",
        json!({ "code": "ERROR_CODE_PARSING_MANIFEST_MALFORMED" }),
    );
    step(app.wait_for("text:Try again"));
    let before = opens();
    let previous = prop(&app, &props, "source");
    step(app.press("text:Try again"));
    step(app.wait_for_gone("text:Try again", Duration::from_secs(1)));
    step(
        app.wait_outside("authorized player load", Duration::from_secs(5), || {
            opens() > before
        }),
    );
    wait_live_reload(&mut app, &props, &previous, false);
    assert_eq!(opens(), before + 1, "tried again");
    state(&mut app, "ready");
    // The closed source's last report comes after the reopen and counts in
    // its one log line, written once the new source reports.
    send(&mut app, "pacing", pacing(token, 25.0));
    let reopened = prop(&app, &props, "source")["token"].as_u64().unwrap();
    assert!(reopened > token);
    let session_logged = |token: u64| {
        LOG.0
            .lock()
            .unwrap()
            .iter()
            .any(|(_, l)| l.starts_with(&format!("iptv player 0 pacing: token {token},")))
    };
    assert!(!session_logged(token));
    assert!(
        !session_logged(token - 1),
        "a report older than the open source's starts no session"
    );
    send(&mut app, "pacing", pacing(reopened, 25.0));
    assert!(logged(&format!(
        "iptv player 0 pacing: token {token}, 3 windows (3 clean), fps 25.000 (measured 25.000), \
         sdr, decoded 25.00/s, rendered 25.00/s, gate skips 0, forced 0"
    )));

    // A replay under the pointer: the bar's TV guide, then two programs
    // back; the bar's rewind and fast-forward, and its progress line under
    // a finger, seek in it; its program details open and close.
    step(app.press("label:Video"));
    step(app.wait_for("label:TV guide"));
    step(app.press("label:TV guide"));
    step(app.wait_for_gone("label:Mute", Duration::from_secs(1)));
    step(app.press_key("home"));
    step(app.press_key("left"));
    step(app.press_key("left"));
    let before_archive = prop(&app, &props, "source");
    step(app.press_key("enter"));
    step(app.wait_for("text:CATCH-UP"));
    wait_archive_source(&mut app, &props, &before_archive, false);
    state(&mut app, "ready");
    step(app.press("label:Video"));
    step(app.wait_for("label:Fast-forward"));
    let before = opens();
    let previous = prop(&app, &props, "source");
    step(app.press("label:Fast-forward"));
    run(&mut app, Duration::from_secs(1));
    step(
        app.wait_outside("authorized player load", Duration::from_secs(5), || {
            opens() > before
        }),
    );
    wait_archive_source(&mut app, &props, &previous, false);
    assert_eq!(opens(), before + 1, "reopened 30 s on");

    // A desktop can shrink below the required width of the full transport.
    // With 34pt desktop buttons, Rewind fits at 180pt, so shrink to 150pt
    // where Play/Pause and More remain visible and both seeks move into More.
    const NARROW_REPLAY_WIDTH: f32 = 150.0;
    step(app.set_viewport(Size::new(px(NARROW_REPLAY_WIDTH), px(480.0))));
    step(app.wait_for("id:play-bar-more"));
    assert!(!seen(&app, "id:play-bar-rewind"));
    assert!(!seen(&app, "id:play-bar-forward"));
    for id in ["play-bar-play-pause", "play-bar-more"] {
        let bounds = app
            .screen()
            .layout_nodes()
            .into_iter()
            .find(|node| node.test_id.as_deref() == Some(id))
            .expect(id)
            .bounds;
        assert!(
            bounds.origin.x.0 >= 0.0
                && bounds.origin.x.0 + bounds.size.width.0 <= NARROW_REPLAY_WIDTH
        );
    }
    step(app.press("id:play-bar-more"));
    step(app.wait_for("id:chooser-items >> text:Fast-forward"));
    let previous = prop(&app, &props, "source");
    step(app.press("id:chooser-items >> text:Rewind"));
    run(&mut app, Duration::from_secs(1));
    step(
        app.wait_outside("authorized player load", Duration::from_secs(5), || {
            opens() >= before + 2
        }),
    );
    wait_archive_source(&mut app, &props, &previous, false);
    assert_eq!(opens(), before + 2, "reopened 10 s back");
    step(app.set_viewport(size));
    assert!(
        !seen(&app, "id:live-progress-hairline"),
        "catch-up replaces the live hairline with the interactive timeline"
    );
    assert!(
        seen(&app, "id:play-bar-time-line"),
        "catch-up shows the interactive timeline row"
    );
    let line = touch_area(&app, |w, h| h == 20.0 && w > 100.0);
    let previous = prop(&app, &props, "source");
    step(app.drag(&line, Point::new(px(60.0), px(0.0))));
    app.settle();
    step(
        app.wait_outside("authorized player load", Duration::from_secs(5), || {
            opens() >= before + 3
        }),
    );
    wait_archive_source(&mut app, &props, &previous, false);
    assert_eq!(opens(), before + 3, "reopened where the finger lifted");
    let titles = app.screen().count("text:Show -2").unwrap();
    step(app.play_bar_option("Program details"));
    step(app.wait_for(&format!("text:Show -2 >> nth={titles}")));
    step(app.press("id:description-layer"));

    // The strip's channel list over the video, closed again.
    strip(&mut app);
    step(app.press("text:Channels"));
    step(app.back());

    // In picture in picture, Stop ends it: the window has nothing to show
    // and comes back as it was.
    step(app.press("label:Video"));
    step(app.wait_for("label:Picture in picture"));
    step(app.press("label:Picture in picture"));
    step(app.wait_for("id:pip-video"));
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    step(app.wait_for_gone("id:pip-video", Duration::from_secs(1)));
    assert!(!iptv_app::player_has_source(0));
}

const STRIP: &str = "text:/M or Esc hide/";

/// Advanced controls remain available through the live info card. Menu and
/// long OK now open the shared bar, so exercise the actual More-controls route.
pub(super) fn strip(app: &mut Headless) {
    if !seen(app, STRIP) {
        for _ in 0..2 {
            step(app.press_key("m"));
            if seen(app, STRIP) {
                return;
            } // Desktop retains its Menu strip.
            if seen(app, "id:play-bar-layer") {
                break;
            }
        }
        step(app.wait_for("id:play-bar-layer"));
        step(app.back());
        step(app.press_key("enter"));
        step(app.wait_for("id:player-actions"));
        for _ in 0..6 {
            step(app.press_key("right"));
        }
        step(app.press_key("enter"));
        step(app.wait_for(STRIP));
    }
}

/// A `tracks` event: two video tracks, two audio, one subtitle.
fn tracks() -> Value {
    json!({
        "video": [
            { "id": "v1", "label": "", "width": 1280, "height": 720, "fps": 25.0, "bitrate": 3_000_000 },
            { "id": "v2", "width": 640, "height": 360, "fps": 25.0, "bitrate": 800_000 }
        ],
        "audio": [
            { "id": "a1", "label": "Main", "language": "eng", "channels": 2, "codec": "aac" },
            { "id": "a2", "language": "fre", "channels": 6, "codec": "ac3" }
        ],
        "text": [{ "id": "t1", "language": "eng" }],
        "selected": { "video": "auto", "audio": "a1", "text": "off" }
    })
}
