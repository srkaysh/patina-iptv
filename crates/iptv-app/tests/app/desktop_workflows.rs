//! The desktop's everyday viewing workflows (#89, `docs/interaction.md`):
//! the wheel and right-click over the guide, the channel list, the poster
//! grid and recordings; context menus for guide actions and visible ⋯ controls in lists; keyboard
//! shortcuts that never reach into a text field or another window's
//! player; presentation changes (window full screen, resizing, display
//! scale) that open no stream; and one contract for closing the main
//! window while players and the recorder run.
//!
//! Synthetic data only: a generated 40-channel playlist, a generated
//! on-demand catalog on a local mock server and generated recordings.

use crate::AppHeadlessExt;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::headless::Headless;
use crate::personalization::step;
use crate::support::Server;
use iptv_providers::{
    HttpResponse, Secret,
    model::{Source, SourceConfig, XtreamCredentials},
};
use iptv_settings::Value as Setting;
use nsh_core::{
    Command, EventKind, EventPayload, MountItem, NodeId, Point, Size, desktop::DesktopCommand,
    element::Root, platform::Idiom, prelude::*,
};
use nsh_engine::EngineConfig;
use serde_json::{Value, json};

const SWITCH_DELAY: Duration = Duration::from_millis(500);
const CHANNELS: usize = 40;
const MOVIES: usize = 48;
const RECORDINGS: usize = 36;

pub(crate) fn channel(i: usize) -> String {
    format!("Desk {i:02}")
}

/// Native player props by node, the players in the order they were
/// mounted, and window titles by window id.
#[derive(Clone, Default)]
pub(crate) struct Observed {
    props: Arc<Mutex<HashMap<NodeId, HashMap<String, Value>>>>,
    players: Arc<Mutex<Vec<NodeId>>>,
    titles: Arc<Mutex<HashMap<String, String>>>,
    /// How many times the app asked the platform to quit.
    quits: Arc<std::sync::atomic::AtomicUsize>,
}

impl Observed {
    /// Whether the app asked the platform to quit (the headless windows
    /// only hide a closed main window; the request is what quits).
    pub(crate) fn quit(&self) -> bool {
        self.quits.load(std::sync::atomic::Ordering::SeqCst) > 0
    }

    /// Surface `surface`'s player, named by its `popupSurface` routing
    /// prop (`video.rs`), which the player windows need.
    pub(crate) fn player(&self, surface: usize) -> Option<NodeId> {
        self.props
            .lock()
            .unwrap()
            .iter()
            .find(|(_, v)| v.get("popupSurface") == Some(&json!(surface)))
            .map(|(id, _)| *id)
    }

    pub(crate) fn prop(&self, surface: usize, name: &str) -> Value {
        let id = self.player(surface).expect("the player of this surface");
        self.props.lock().unwrap()[&id]
            .get(name)
            .cloned()
            .unwrap_or(Value::Null)
    }

    pub(crate) fn has_published_source(&self, surface: usize) -> bool {
        self.player(surface).is_some_and(|id| {
            self.props
                .lock()
                .unwrap()
                .get(&id)
                .and_then(|values| values.get("source"))
                .is_some_and(|source| !source.is_null())
        })
    }

    pub(crate) fn title(&self, window: &str) -> String {
        self.titles
            .lock()
            .unwrap()
            .get(window)
            .cloned()
            .unwrap_or_default()
    }
}

/// Set to minimize the main window from inside the engine thread.
static MINIMIZE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The app, with a way to minimize its main window in headless tests.
#[component]
fn WindowHarness() -> impl IntoElement {
    let _timer = set_interval(Duration::from_millis(10), move || {
        if MINIMIZE.swap(false, std::sync::atomic::Ordering::SeqCst) {
            iptv_app::minimize_main_window_for_test();
        }
    });
    <iptv_app::App as nsh_core::element::Component>::element(())
}

/// Waits until the main window reaches `visible`.
fn wait_main_visible(app: &mut Headless, visible: bool) {
    let deadline =
        std::time::Instant::now() + crate::isolated::scaled_duration(Duration::from_secs(5));
    while app
        .window_state("main")
        .unwrap()
        .is_none_or(|window| window.visible != visible)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the main window did not become visible={visible}"
        );
        app.settle();
        step(app.wait(Duration::from_millis(5)));
    }
}

/// Shows the hidden main window again via `WindowEvent::Reopen` and waits until it is visible.
fn reopen(app: &mut Headless) {
    step(app.reopen());
    wait_main_visible(app, true);
}

pub(crate) struct Fixture {
    pub(crate) app: Headless,
    pub(crate) seen: Observed,
    _server: Server,
    // Dropped last: it stops the scenario's recorder.
    _home: crate::isolated::Home,
}

/// A desktop window on Linux with a generated Xtream playlist: 40 live
/// channels in two groups, 48 movies, and 36 scheduled recordings.
pub(crate) fn start(
    home: crate::isolated::Home,
    settings: impl FnOnce(&mut iptv_settings::Settings),
) -> Fixture {
    start_with(home, settings, 3, RECORDINGS)
}

/// A controlled desktop fixture with an explicit account stream allowance.
pub(crate) fn start_controlled(
    home: crate::isolated::Home,
    streams: i64,
    settings: impl FnOnce(&mut iptv_settings::Settings),
) -> Fixture {
    start_with(home, settings, streams, RECORDINGS)
}

/// The same synthetic fixture with no recordings: closing its last window
/// quits.
fn start_without_recordings(home: crate::isolated::Home) -> Fixture {
    start_with(home, |_| {}, 3, 0)
}

fn start_with(
    home: crate::isolated::Home,
    settings: impl FnOnce(&mut iptv_settings::Settings),
    streams: i64,
    recordings: usize,
) -> Fixture {
    let server = Server::start(&[(
        "/player_api.php",
        r#"{"info": {"name": "Generated Voyage"}, "episodes": {}}"#.into(),
    )]);
    let root = home.data_dir();
    std::fs::create_dir_all(&root).unwrap();
    let mut values = iptv_settings::Settings::new();
    values
        .set("general.resume_last_channel", Setting::Bool(false))
        .unwrap();
    values.set("guide.autoplay", Setting::Bool(false)).unwrap();
    settings(&mut values);
    let mut store = crate::isolated::open_database(root.join("iptv.sqlite")).unwrap();
    let source = store
        .add_source(&Source {
            name: "Generated desktop playlist".into(),
            config: SourceConfig::Xtream(XtreamCredentials {
                server_url: server.base.clone(),
                username: Secret::new("generated-user"),
                password: Secret::new("generated-pass"),
                user_agent: None,
            }),
        })
        .unwrap();
    values
        .set("playlists.max_connections", Setting::Int(streams))
        .unwrap();
    std::fs::write(root.join("settings.json"), values.to_json_string()).unwrap();
    let mut m3u = String::from("#EXTM3U\n");
    for i in 1..=CHANNELS {
        let group = if i <= CHANNELS / 2 {
            "Generated news"
        } else {
            "Generated sport"
        };
        m3u.push_str(&format!(
            "#EXTINF:-1 group-title=\"{group}\",{}\nhttp://stream.example.test/{i}.m3u8\n",
            channel(i)
        ));
    }
    let parsed = iptv_providers::m3u::parse_m3u(&m3u);
    let movies: Vec<String> = (1..=MOVIES)
        .map(|i| {
            format!(
                r#"{{"stream_id": {i}, "name": "Generated film {i:02}", "container_extension": "mp4"}}"#
            )
        })
        .collect();
    let movies = iptv_providers::xtream::parse_vod_streams(&HttpResponse::ok(format!(
        "[{}]",
        movies.join(",")
    )))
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
    store.set_active_source(source).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    for (i, item) in parsed.channels.items.iter().enumerate().take(recordings) {
        let start = now + 3600 * (i as i64 + 1);
        store
            .schedule_recording(
                iptv_core::recording::JobId(890 + i as i64),
                &iptv_core::recording::Request {
                    source: source.0,
                    channel: item.id.as_str().into(),
                    channel_name: channel(i + 1),
                    title: format!("Generated recording {:02}", i + 1),
                    start,
                    end: start + 1800,
                },
                now,
            )
            .unwrap();
    }
    drop(store);

    let mut config = EngineConfig::new(Root::of::<WindowHarness>());
    config.viewport = Size::new(px(1280.0), px(720.0));
    config.environment.os = nsh_core::platform::Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start_controlled(config).unwrap();
    let seen = Observed::default();
    let observed = seen.clone();
    let control = app.engine().control().clone();
    let windows: Arc<Mutex<HashMap<NodeId, String>>> = Arc::default();
    app.observe(move |_, batch| {
        let mut props = observed.props.lock().unwrap();
        let mut players = observed.players.lock().unwrap();
        let mut windows = windows.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::Component { id, name } if name.as_ref() == "tv.player" => {
                    players.push(*id);
                }
                MountItem::ComponentProps { id, props: changed } => {
                    let entry = props.entry(*id).or_default();
                    for (name, value) in changed {
                        entry.insert(name.to_string(), value.clone().unwrap_or(Value::Null));
                    }
                    // Generated playback: acknowledge each load as a host would.
                    if players.contains(id)
                        && changed.iter().any(|(name, value)| {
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
                    props.remove(id);
                    players.retain(|player| player != id);
                }
                MountItem::Command {
                    id,
                    command: Command::Desktop(command),
                } => {
                    if matches!(&**command, DesktopCommand::Quit) {
                        observed
                            .quits
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    let title = match &**command {
                        DesktopCommand::OpenWindow(open) => {
                            windows.insert(*id, open.options.id.clone());
                            open.options.attributes.title.clone()
                        }
                        DesktopCommand::SetAttributes(attributes) => attributes.title.clone(),
                        _ => None,
                    };
                    if let (Some(title), Some(window)) = (title, windows.get(id)) {
                        observed
                            .titles
                            .lock()
                            .unwrap()
                            .insert(window.clone(), title);
                    }
                }
                _ => {}
            }
        }
    });
    step(app.wait_for_within(
        &format!("id:guide-ui >> text:{}", channel(1)),
        Duration::from_secs(20),
    ));
    Fixture {
        app,
        seen,
        _server: server,
        _home: home,
    }
}

/// The names starting with `prefix` the screen holds now, in order. A
/// virtual list mounts the rows around its viewport only, so scrolling
/// shows as a change of names.
fn names(app: &Headless, prefix: &str) -> Vec<String> {
    screen_names(app.screen(), prefix)
}

fn screen_names(screen: &nsh_testing::Screen, prefix: &str) -> Vec<String> {
    let mut names: Vec<String> = screen
        .layout_nodes()
        .into_iter()
        .filter(|n| !n.hidden)
        .filter_map(|n| {
            let text = n.text.as_ref()?.text.text.to_string();
            text.starts_with(prefix).then_some(text)
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The program and channel menu closed (it stays mounted, see-through).
#[track_caller]
fn menu_closed(app: &mut Headless) {
    step(
        app.wait_until("the menu closed", Duration::from_secs(3), |screen| {
            screen
                .view_style("id:menu-panel")
                .ok()
                .flatten()
                .is_none_or(|s| s.effective_opacity == 0.0)
        }),
    );
}

#[test]
fn the_wheel_right_click_and_hover_never_tune_and_context_menus_target_their_rows() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start_controlled(home, 3, |_| {});
    let app = &mut fixture.app;
    let opens = iptv_app::player_opens(0);

    // Hover alone never changes the channel or opens a stream.
    for i in [2, 3, 5] {
        step(app.hover(&format!("id:guide-ui >> text:{}", channel(i))));
    }
    assert_eq!(iptv_app::player_opens(0), opens, "hover tunes nothing");
    assert!(!iptv_app::player_has_source(0));

    // Either wheel over the guide tunes nothing. What each moves (the
    // channels; the time, as `guide_nav` checks with listings) is checked
    // in a real window: the headless screen does not model the rows'
    // `sticky` place inside the timeline's sideways scroll view, and this
    // playlist has no listings to pan through.
    for delta in [(0.0, 600.0), (-900.0, 0.0), (900.0, 0.0), (0.0, -600.0)] {
        step(app.wheel("id:guide-timeline", Point::new(px(delta.0), px(delta.1))));
    }
    app.assert_quiet(Duration::from_millis(50));
    assert_eq!(iptv_app::player_opens(0), opens, "the wheel tunes nothing");
    assert!(!iptv_app::player_has_source(0));

    // Right-click on a channel opens its menu without tuning; Escape closes
    // it. The key itself, not `app.back()`: the desktop platforms send no
    // Back press from a declared window, so the app binds Escape.
    step(app.right_click(&format!("id:guide-ui >> text:{}", channel(3))));
    step(app.wait_for("id:menu-panel >> text:Add to favorites"));
    step(app.press_key("escape"));
    menu_closed(app);
    assert_eq!(iptv_app::player_opens(0), opens, "a menu tunes nothing");
    // So does the platforms' other Back key.
    step(app.right_click(&format!("id:guide-ui >> text:{}", channel(4))));
    step(app.wait_for("id:menu-panel >> text:Add to favorites"));
    step(app.press_key("alt+left"));
    menu_closed(app);
    assert_eq!(iptv_app::player_opens(0), opens, "a menu tunes nothing");
    // And the mouse's back button, which the platforms report released to
    // the views under it that listen.
    step(app.right_click(&format!("id:guide-ui >> text:{}", channel(5))));
    step(app.wait_for("id:menu-panel >> text:Add to favorites"));
    let main = app.screen().id("id:main-ui").unwrap();
    let at = Point::new(px(300.0), px(300.0));
    app.engine().control().dispatch_event(
        main,
        nsh_core::EventKind::MouseUp,
        nsh_core::EventPayload::Mouse(nsh_core::MouseEvent::released(
            at,
            at,
            Default::default(),
            nsh_core::MouseButton::Back,
        )),
    );
    menu_closed(app);
    assert_eq!(iptv_app::player_opens(0), opens, "a menu tunes nothing");

    // The guide's groups column retains group options through right-click.
    step(app.open_guide_groups());
    step(app.wait_for("id:guide-groups >> text:Generated news"));
    step(app.press("id:guide-groups >> text:Generated news"));
    step(app.open_guide_groups());
    step(app.right_click("id:guide-groups >> text:Generated news"));
    step(app.wait_for("text:Reorder channel"));
    step(app.back());
    menu_closed(app);
    step(app.press_key("up"));
    assert_eq!(iptv_app::player_opens(0), opens);

    // Recordings: the wheel scrolls the list, each row has a ⋯ for touch
    // and a pointer, and right-click opens the same actions.
    step(app.press("id:navigation-rail >> label:Recordings"));
    step(app.wait_for("id:recording-job >> nth=1"));
    let before = names(app, "Generated recording ");
    step(app.wheel("id:recordings-screen", Point::new(px(0.0), px(3000.0))));
    let scrolled = names(app, "Generated recording ");
    assert_ne!(scrolled, before, "the wheel scrolls recordings");

    // Change a job in the scrolled viewport without changing the list order.
    // Only a published reload can show the new status.
    let title = &scrolled[scrolled.len() / 2];
    {
        use iptv_core::recording::Status;
        let mut store =
            crate::isolated::open_database(fixture._home.data_dir().join("iptv.sqlite")).unwrap();
        let job = store
            .recording_jobs()
            .unwrap()
            .into_iter()
            .find(|job| &job.request.title == title)
            .unwrap();
        assert!(
            store
                .transition_recording(job.id, Status::Scheduled, Status::Canceled, 0, "")
                .unwrap()
        );
    }
    step(app.run_for(Duration::from_secs(1)));
    step(app.wait_for(&format!("label:/^Canceled · {title} ·/")));
    assert_eq!(
        names(app, "Generated recording "),
        scrolled,
        "reload preserves scroll"
    );
    let more = "role:button[/^More options for Generated recording/] >> nth=0";
    // After keys, moving the mouse over the list shows the ⋯ again.
    step(app.press_key("down"));
    step(app.wait_for_gone(more, Duration::from_secs(3)));
    step(app.hover("id:recording-job >> nth=0"));
    step(app.hover("id:recording-job >> nth=1"));
    step(app.wait_for(more));
    step(app.press(more));
    step(app.wait_for("text:Cancel recording >> nth=0"));
    // A scheduled job is canceled, not edited (#273).
    assert!(!app.screen().matches("text:Edit recording").unwrap());
    step(app.back());
    let row = "id:recording-job >> nth=1";
    step(app.right_click(row));
    step(app.wait_for("text:Cancel recording >> nth=0"));
    step(app.back());
    assert_eq!(iptv_app::player_opens(0), opens);
}

#[test]
fn the_wheel_scrolls_posters_and_a_right_click_on_one_plays_nothing() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, |_| {});
    let app = &mut fixture.app;
    let opens = iptv_app::player_opens(0);
    step(app.press("id:navigation-rail >> label:Movies"));
    step(app.wait_for("id:vod-title >> nth=1"));
    let before = names(app, "Generated film ");
    step(app.wheel("id:vod-title >> nth=1", Point::new(px(0.0), px(2000.0))));
    step(app.wait_until(
        "the wheel scrolls the poster grid",
        Duration::from_secs(3),
        |screen| {
            screen_names(screen, "Generated film ")
                .iter()
                .any(|name| !before.contains(name))
        },
    ));
    // A sideways wheel over posters has no time to move: nothing plays.
    step(app.wheel("id:vod-title >> nth=1", Point::new(px(600.0), px(0.0))));
    step(app.right_click("id:vod-title >> nth=1"));
    app.assert_quiet(Duration::from_millis(50));
    assert_eq!(iptv_app::player_opens(0), opens, "nothing plays");
    assert!(!iptv_app::player_has_source(0));
}

/// The channel list's rows on screen ("12  Desk 12").
fn list_rows(screen: &nsh_testing::Screen) -> Vec<String> {
    let nodes = screen.layout_nodes();
    let viewport = nodes
        .iter()
        .find(|n| n.test_id.as_deref() == Some("channel-list"))
        .map(|n| {
            (
                n.bounds.origin.y.0,
                n.bounds.origin.y.0 + n.bounds.size.height.0,
            )
        });
    let mut rows: Vec<String> = nodes
        .into_iter()
        .filter(|n| !n.hidden)
        .filter(|n| {
            viewport.is_none_or(|(top, bottom)| {
                let y = n.bounds.origin.y.0;
                y + n.bounds.size.height.0 > top && y < bottom
            })
        })
        .filter_map(|n| {
            let text = n.text.as_ref()?.text.text.to_string();
            text.contains("  Desk ").then_some(text)
        })
        .collect();
    rows.sort();
    rows.dedup();
    rows
}

/// Whether the video fills the window (the guide drawn see-through over
/// it): Patina's full screen, not the operating system's.
pub(crate) fn video_full_screen(app: &Headless) -> bool {
    app.screen()
        .view_style("id:guide-ui")
        .ok()
        .flatten()
        .is_some_and(|s| s.effective_opacity == 0.0)
}

pub(crate) fn show_controls(app: &mut Headless, control: &str) {
    step(app.hover("id:app-ui >> label:Video"));
    if !app.screen().matches(control).unwrap() {
        step(app.press("id:app-ui >> label:Video"));
    }
    step(app.wait_for(control));
}

#[test]
fn window_full_screen_resizing_and_display_scale_keep_the_stream_and_the_channel() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, |_| {});
    let app = &mut fixture.app;
    let seen = fixture.seen.clone();

    // Click the channel to play its preview, then click again to expand it.
    play_then_guide(app, &fixture.seen, 3);
    step(app.press("id:guide-ui >> text:Desk 03"));
    assert!(video_full_screen(app), "the preview is expanded");
    let opens = iptv_app::player_opens(0);
    let player = seen.player(0).expect("the persistent player");
    let source = seen.prop(0, "source");
    assert_eq!(
        app.window_state("main").unwrap().unwrap().mode,
        nsh_core::desktop::WindowMode::Normal,
        "choosing a channel never resizes the operating system's window"
    );

    // Full-screen button: the operating system's full screen, and no second play.
    step(app.hover("id:app-ui >> label:Video"));
    step(app.wait_for("id:app-ui >> id:play-bar-fullscreen"));
    step(app.press("id:app-ui >> id:play-bar-fullscreen"));
    assert_eq!(
        app.window_state("main").unwrap().unwrap().mode,
        nsh_core::desktop::WindowMode::FullScreen
    );

    // Live resizing, a narrow side-by-side window, display scale and
    // large text: presentation only.
    let same_stream = |app: &Headless, what: &str| {
        assert_eq!(iptv_app::player_opens(0), opens, "no open: {what}");
        assert_eq!(seen.player(0), Some(player), "same player: {what}");
        assert_eq!(seen.prop(0, "source"), source, "same stream: {what}");
        assert!(
            video_full_screen(app),
            "still full screen in the window: {what}"
        );
    };
    for (w, h) in [
        (1920.0, 1080.0),
        (480.0, 800.0),
        (400.0, 600.0),
        (1280.0, 720.0),
    ] {
        step(app.set_viewport(Size::new(px(w), px(h))));
        app.settle();
        same_stream(app, &format!("{w}x{h}"));
    }
    for ratio in [2.0, 1.25, 1.0] {
        step(app.set_environment("display scale", move |env| env.pixel_ratio = ratio));
        app.settle();
        same_stream(app, &format!("scale {ratio}"));
    }
    step(app.set_environment("large text", |env| env.font_scale = 1.6));
    app.settle();
    same_stream(app, "large text");
    step(app.set_environment("normal text", |env| env.font_scale = 1.0));

    // Back first leaves the operating system's full screen, then the
    // video; the guide is on the same channel and the stream plays on.
    step(app.back());
    assert_eq!(
        app.window_state("main").unwrap().unwrap().mode,
        nsh_core::desktop::WindowMode::Normal
    );
    same_stream(app, "leaving window full screen");
    for _ in 0..3 {
        if app.screen().matches("id:guide-ui >> text:Desk 03").unwrap() && !video_full_screen(app) {
            break;
        }
        step(app.back());
    }
    step(app.wait_for("id:guide-ui >> text:Desk 03"));
    assert!(
        app.screen()
            .accessibility_state("id:guide-ui >> label:Desk 03")
            .is_ok_and(|s| s.selected),
        "the guide comes back on the chosen channel"
    );
    assert_eq!(iptv_app::player_opens(0), opens);
    assert_eq!(seen.player(0), Some(player));

    // The channel already playing: back to full screen, no new stream.
    step(app.press(&format!("id:guide-ui >> text:{}", channel(3))));
    assert!(video_full_screen(app));
    assert_eq!(
        iptv_app::player_opens(0),
        opens,
        "returning plays nothing new"
    );

    // The channel list over the video: the wheel scrolls it, hover and
    // right-click change nothing, its groups column has a ⋯.
    show_controls(app, "id:app-ui >> label:Channel list");
    step(app.press("id:app-ui >> label:Channel list"));
    step(app.wait_for("id:channel-list >> text:/Desk 03/"));
    let before = list_rows(app.screen());
    step(app.wheel(
        "id:channel-list >> text:/Desk 02/",
        Point::new(px(0.0), px(2400.0)),
    ));
    step(app.wait_until(
        "the wheel scrolls the channel list",
        Duration::from_secs(3),
        |screen| list_rows(screen).iter().any(|row| !before.contains(row)),
    ));
    let shown = list_rows(app.screen());
    let row = format!("id:channel-list >> text:{}", shown[shown.len() / 2]);
    step(app.hover(&row));
    step(app.right_click(&row));
    step(app.wait_for("id:menu-panel >> text:Add to favorites"));
    step(app.back());
    menu_closed(app);
    assert_eq!(iptv_app::player_opens(0), opens, "the list tunes nothing");
    step(app.press("id:channel-list >> text:/^◂/"));
    step(app.wait_for("id:channel-list-groups >> id:group-more"));
    step(app.press("id:channel-list-groups >> id:group-more"));
    step(app.wait_for("id:menu-panel >> text:Reorder channel"));
    step(app.back());
    menu_closed(app);
    assert_eq!(iptv_app::player_opens(0), opens);
    assert_eq!(seen.player(0), Some(player));
}

/// Plays `n` from the guide, then comes back to the guide with it playing
/// in the preview.
pub(crate) fn play_then_guide(app: &mut Headless, seen: &Observed, n: usize) {
    step(app.press(&format!("id:guide-ui >> text:{}", channel(n))));
    step(app.run_for(SWITCH_DELAY));
    let suffix = format!("/{n}.m3u8");
    step(
        app.wait_outside("the channel plays", Duration::from_secs(5), || {
            iptv_app::player_has_source(0) && main_stream(seen).ends_with(&suffix)
        }),
    );
    for _ in 0..3 {
        if !video_full_screen(app) {
            break;
        }
        step(app.back());
    }
    assert!(!video_full_screen(app), "back in the guide");
}

#[test]
fn typing_shortcut_characters_in_a_field_edits_it_and_controls_no_player() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, |_| {});
    let app = &mut fixture.app;
    let seen = fixture.seen.clone();
    play_then_guide(app, &fixture.seen, 3);
    let opens = iptv_app::player_opens(0);
    let volume = seen.prop(0, "volume");

    step(app.press_key("mod+f"));
    step(app.wait_for("id:search-field"));
    // Every key the guide and the player bind, typed into the query.
    let typed = [
        "m", "g", "i", "=", "-", "space", "p", "n", "[", "]", "/", "f", "o", "1", "2",
    ];
    for key in typed {
        step(app.press_key(key));
    }
    let field = |app: &Headless| {
        app.screen()
            .input_text("id:search-field")
            .ok()
            .flatten()
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(
        field(app),
        "mgi=- pn[]/fo12",
        "the field took every character"
    );
    // Backspace edits the query rather than going back; arrows move in it.
    step(app.press_key("backspace"));
    assert_eq!(field(app), "mgi=- pn[]/fo1");
    for key in ["left", "right", "home", "shift+left"] {
        step(app.press_key(key));
    }
    assert!(
        app.screen().matches("id:search-field").unwrap(),
        "still searching"
    );
    // Paste reaches the field.
    step(app.paste(
        "id:search-field",
        &nsh_core::PasteEvent::new("  synthetic paste"),
    ));
    assert!(field(app).ends_with("synthetic paste"), "{}", field(app));
    step(app.run_for(Duration::from_millis(1_500))); // Numeric channel entry timeout.
    assert_eq!(iptv_app::player_opens(0), opens, "typing zapped nothing");
    assert!(iptv_app::player_has_source(0), "typing stopped nothing");
    assert_eq!(seen.prop(0, "volume"), volume, "typing changed no sound");
    assert_eq!(
        seen.prop(0, "paused"),
        json!(false),
        "typing paused nothing"
    );
    assert!(
        app.screen().matches("id:search-screen").unwrap(),
        "typing closed nothing"
    );
    assert!(
        !video_full_screen(app),
        "f typed into the field is no full screen key"
    );
    // Escape first only leaves the field; the next one goes back.
    step(app.press_key("escape"));
    app.settle();
    assert!(
        app.screen().matches("id:search-screen").unwrap(),
        "Escape in a field closes nothing"
    );
    step(app.press_key("escape"));
    step(app.wait_for_gone("id:search-screen", Duration::from_secs(3)));
}

fn wait_for_muted_window(app: &mut Headless, seen: &Observed) {
    step(app.wait_outside(
        "Desk 05 plays muted in its window",
        Duration::from_secs(5),
        || {
            iptv_app::player_has_source(1)
                && surface_stream(seen, 1).ends_with("/5.m3u8")
                && seen.prop(1, "muted") == json!(true)
                && seen.title("player-window-1") == "Desk 05 · muted"
        },
    ));
}

#[test]
fn keys_follow_the_focused_window_and_focus_never_moves_the_sound() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, |_| {});
    let app = &mut fixture.app;
    let seen = fixture.seen.clone();
    play_then_guide(app, &fixture.seen, 3);
    let main_opens = iptv_app::player_opens(0);

    step(app.right_click(&format!("id:guide-ui >> text:{}", channel(5))));
    step(app.wait_for("id:menu-panel >> text:Open in new window"));
    step(app.press("id:menu-panel >> text:Open in new window"));
    wait_for_muted_window(app, &seen);
    assert!(app.window_state("player-window-1").unwrap().is_some());
    // The main player keeps the sound; the new window says it has none.
    app.settle();
    assert_eq!(seen.prop(0, "muted"), json!(false));
    assert_eq!(seen.prop(1, "muted"), json!(true));
    assert_eq!(seen.title("player-window-1"), "Desk 05 · muted");

    // Keys go to the window a click focused, and only to its player.
    let aux = "id:auxiliary-player-1 >> label:Video";
    step(app.hover(aux));
    step(app.press(aux));
    assert!(
        app.window_state("player-window-1")
            .unwrap()
            .unwrap()
            .focused
    );
    step(app.press_key("space"));
    app.settle();
    assert_eq!(seen.prop(1, "paused"), json!(true));
    assert_eq!(seen.prop(0, "paused"), json!(false));
    step(app.press_key("space"));
    // The view keys act on this window only: F shows its own guide and
    // brings its video back full screen.
    step(app.press_key("f"));
    step(app.wait_for("id:auxiliary-player-1 >> id:guide-ui"));
    step(app.press_key("f"));
    step(app.wait_for(aux));
    assert!(
        !app.screen()
            .matches("id:auxiliary-player-1 >> id:guide-ui")
            .unwrap()
    );
    assert!(
        app.screen()
            .matches("id:app-ui >> id:guide-ui >> text:Desk 03")
            .unwrap(),
        "the main window stayed on its guide"
    );
    assert!(app.window_state("player-window-1").unwrap().is_some());
    assert_eq!(iptv_app::player_opens(0), main_opens);
    assert_eq!(seen.prop(0, "muted"), json!(false), "focus moved no sound");
    assert_eq!(seen.prop(1, "muted"), json!(true));

    // Focusing the main window moves no sound either; its keys are its own.
    step(app.open_guide_groups());
    assert!(app.window_state("main").unwrap().unwrap().focused);
    step(app.press_key("space"));
    app.settle();
    assert_eq!(
        seen.prop(0, "paused"),
        json!(true),
        "space paused the focused window's player"
    );
    assert_eq!(seen.prop(1, "paused"), json!(false));
    step(app.press_key("space"));
    assert_eq!(seen.prop(0, "muted"), json!(false));
    assert_eq!(seen.prop(1, "muted"), json!(true));
    assert_eq!(seen.title("player-window-1"), "Desk 05 · muted");

    // Only an explicit sound control changes a sound: this window's Mute
    // turns its sound on, the main player's unchanged.
    step(app.hover(aux));
    if !app
        .screen()
        .matches("id:auxiliary-player-1 >> label:Mute")
        .unwrap()
    {
        step(app.press(aux));
    }
    step(app.press("id:auxiliary-player-1 >> label:Mute"));
    app.settle();
    assert_eq!(seen.prop(1, "muted"), json!(false));
    assert_eq!(
        seen.prop(0, "muted"),
        json!(false),
        "the main player stays heard beside the window"
    );
    assert_eq!(seen.title("player-window-1"), "Desk 05");
    step(app.open_guide_groups());
    assert!(app.window_state("main").unwrap().unwrap().focused);
    assert_eq!(
        seen.prop(1, "muted"),
        json!(false),
        "focus kept the sound there"
    );
    assert_eq!(iptv_app::player_opens(0), main_opens);
}

#[test]
fn new_window_opens_a_window_on_its_own_guide_playing_nothing() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, |_| {});
    let app = &mut fixture.app;
    let seen = fixture.seen.clone();
    play_then_guide(app, &fixture.seen, 3);
    let main_opens = iptv_app::player_opens(0);
    // The playing channel again: full screen, then its play bar's New window.
    step(app.press(&format!("id:guide-ui >> text:{}", channel(3))));
    step(app.hover("id:app-ui >> label:Video"));
    step(app.play_bar_option("New window"));
    step(app.wait_for("id:auxiliary-player-1 >> id:guide-ui"));
    assert!(app.window_state("player-window-1").unwrap().is_some());
    // Its own guide, on the channel the main window plays; no stream opens.
    step(app.wait_for(&format!(
        "id:auxiliary-player-1 >> id:guide-header >> text:{}",
        channel(3)
    )));
    step(
        app.wait_outside("empty window title", Duration::from_secs(5), || {
            seen.title("player-window-1") == "Patina"
        }),
    );
    assert!(!iptv_app::player_has_source(1), "it plays nothing yet");
    assert_eq!(seen.title("player-window-1"), "Patina");
    assert_eq!(iptv_app::player_opens(0), main_opens);
    assert_eq!(seen.prop(0, "muted"), json!(false), "the sound stays");
    // A channel picked in its guide plays there only, without the sound.
    step(app.press(&format!(
        "id:auxiliary-player-1 >> id:guide-row >> text:{}",
        channel(5)
    )));
    step(app.run_for(SWITCH_DELAY));
    wait_for_muted_window(app, &seen);
    assert_eq!(iptv_app::player_opens(0), main_opens);
    assert_eq!(seen.prop(0, "muted"), json!(false));
    assert_eq!(seen.prop(1, "muted"), json!(true));
    assert_eq!(seen.title("player-window-1"), "Desk 05 · muted");
    // The shortcut opens from the window it is pressed in (Ctrl+N; on
    // macOS Cmd+N, the File menu's, one menu for the whole app): first the
    // player window playing Desk 05, then the main window playing Desk 03.
    let new_window = "mod+n";
    step(app.press("id:auxiliary-player-1 >> id:guide-preview"));
    step(app.wait_for("id:auxiliary-player-1 >> label:Video"));
    assert!(
        app.window_state("player-window-1")
            .unwrap()
            .unwrap()
            .focused
    );
    step(app.press_key(new_window));
    step(app.wait_for(&format!(
        "id:auxiliary-player-2 >> id:guide-header >> text:{}",
        channel(5)
    )));
    assert!(!iptv_app::player_has_source(2));
    step(app.press("id:app-ui >> label:Video"));
    assert!(app.window_state("main").unwrap().unwrap().focused);
    step(app.press_key(new_window));
    step(app.wait_for(&format!(
        "id:auxiliary-player-3 >> id:guide-header >> text:{}",
        channel(3)
    )));
    assert!(!iptv_app::player_has_source(3));
    assert_eq!(iptv_app::player_opens(0), main_opens);
    // A compact window takes only the transport keys and Back: the shortcut
    // opens nothing from it, though a player surface is free again.
    step(app.press_window_close("player-window-3"));
    step(app.wait_for_gone("id:auxiliary-player-3", Duration::from_secs(5)));
    assert!(app.window_state("player-window-3").unwrap().is_none());
    let pip = "id:auxiliary-player-1 >> label:Picture in picture";
    step(app.hover("id:auxiliary-player-1 >> label:Video"));
    if !app.screen().matches(pip).unwrap() {
        step(app.press("id:auxiliary-player-1 >> label:Video"));
    }
    step(app.press(pip));
    step(app.wait_for("id:auxiliary-player-1 >> id:pip-video"));
    step(app.press("id:auxiliary-player-1 >> id:pip-video"));
    step(app.press_key(new_window));
    app.assert_quiet(Duration::from_millis(50));
    assert!(app.window_state("player-window-4").unwrap().is_none());
}

#[test]
fn closing_the_main_window_during_recordings_hides_it_while_player_windows_play_on() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, |_| {});
    let app = &mut fixture.app;
    play_then_guide(app, &fixture.seen, 3);
    let opens = iptv_app::player_opens(0);
    step(app.right_click(&format!("id:guide-ui >> text:{}", channel(6))));
    step(app.press("id:menu-panel >> text:Open in new window"));
    step(
        app.wait_outside("the second player plays", Duration::from_secs(5), || {
            iptv_app::player_has_source(1)
        }),
    );
    assert!(app.window_state("player-window-1").unwrap().is_some());
    // The main window in picture in picture too: it is the compact window.
    step(app.press(&format!("id:guide-ui >> text:{}", channel(3))));
    assert_eq!(
        iptv_app::player_opens(0),
        opens,
        "the channel already plays"
    );
    show_controls(app, "id:app-ui >> label:Picture in picture");
    step(app.press("id:app-ui >> label:Picture in picture"));
    step(app.wait_for("id:pip-video"));
    assert!(
        app.window_state("pip").unwrap().is_none(),
        "no window of its own"
    );

    // The system closing the compact window does what its ✕ does: its
    // playback stops and the window comes back on its guide; nothing hides
    // and the player window plays on.
    step(app.press_window_close("main"));
    step(app.wait_outside(
        "compact main playback stopped on close",
        Duration::from_secs(5),
        || !iptv_app::player_has_source(0),
    ));
    step(app.wait_for_gone("id:pip-video", Duration::from_secs(5)));
    assert!(app.window_state("main").unwrap().unwrap().visible);
    assert!(!app.screen().matches("id:pip-video").unwrap());
    assert!(!iptv_app::player_has_source(0));
    assert!(app.window_state("player-window-1").unwrap().is_some());

    // Closing a window affects that window only (#475): the main window
    // hides with its own playback stopped, and the player window plays on.
    step(app.press_window_close("main"));
    wait_main_visible(app, false);
    assert!(!app.window_state("main").unwrap().unwrap().visible);
    assert!(!iptv_app::player_has_source(0));
    assert!(app.window_state("player-window-1").unwrap().is_some());
    assert!(iptv_app::player_has_source(1), "the player window plays on");
    // Its last window closed, Patina keeps recording with the main window
    // hidden (macOS: the Dock icon).
    step(app.press_window_close("player-window-1"));
    step(app.wait_outside(
        "player-window-1 closed and unmounted",
        Duration::from_secs(5),
        || !iptv_app::player_has_source(1) && fixture.seen.player(1).is_none(),
    ));
    assert!(app.window_state("player-window-1").unwrap().is_none());
    assert!(
        fixture.seen.player(1).is_none(),
        "the second player is gone with its window"
    );
    assert!(
        !app.window_state("main").unwrap().unwrap().visible,
        "still hidden"
    );
    assert!(!fixture.seen.quit(), "still running: the recorder goes on");

    // Opening Patina again plays nothing by itself, and choosing the same
    // channel plays it again (it no longer counts as playing).
    reopen(app);
    step(app.run_for(SWITCH_DELAY));
    assert!(!iptv_app::player_has_source(0), "reopening plays nothing");
    assert!(app.window_state("pip").unwrap().is_none());
    assert!(app.window_state("player-window-1").unwrap().is_none());
    step(app.wait_for(&format!("id:guide-ui >> text:{}", channel(3))));
    let before = iptv_app::player_opens(0);
    play_then_guide(app, &fixture.seen, 3);
    step(app.press("id:guide-ui >> text:Desk 03"));
    assert!(iptv_app::player_opens(0) > before);
    assert!(video_full_screen(app));

    // The same without picture-in-picture: the main player alone, back in
    // the guide's preview when the window closes.
    for _ in 0..3 {
        if !video_full_screen(app) {
            break;
        }
        step(app.back());
    }
    assert!(iptv_app::player_has_source(0));
    step(app.press_window_close("main"));
    step(app.wait_outside(
        "main playback stopped on close",
        Duration::from_secs(5),
        || !iptv_app::player_has_source(0),
    ));
    assert!(!iptv_app::player_has_source(0));
    reopen(app);
    step(app.run_for(SWITCH_DELAY));
    assert!(!iptv_app::player_has_source(0), "reopening plays nothing");
    let before = iptv_app::player_opens(0);
    step(app.press(&format!("id:guide-ui >> text:{}", channel(3))));
    step(app.run_for(SWITCH_DELAY));
    step(app.wait_outside(
        "the same channel plays again",
        Duration::from_secs(5),
        || iptv_app::player_has_source(0),
    ));
    assert!(
        iptv_app::player_opens(0) > before,
        "a new stream, not a stale one"
    );
}

/// Windows and Linux (#275): closing the main window while recordings run
/// asks whether to stop recording and quit, so no recorder runs without a
/// window. Keep recording, or Back, leaves everything as it was; Stop and
/// quit ends every recording, keeping what it holds, and quits.
#[test]
fn closing_the_main_window_during_a_capture_asks_whether_to_stop_and_quit() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("IPTV_TEST_CLOSE_ASKS", "1")],
    ) else {
        return;
    };
    let database = home.data_dir().join("iptv.sqlite");
    let active = || {
        crate::isolated::open_database(&database)
            .unwrap()
            .recording_jobs()
            .unwrap()
            .iter()
            .filter(|job| job.status.active())
            .count()
    };
    let mut fixture = start(home, |_| {});
    let app = &mut fixture.app;
    play_then_guide(app, &fixture.seen, 3);
    for keep in ["id:quit-confirm-keep", "back"] {
        step(app.press_window_close("main"));
        step(app.wait_for("id:quit-confirm"));
        assert!(
            app.window_state("main").unwrap().unwrap().visible,
            "the window stays while the viewer decides"
        );
        if keep == "back" {
            step(app.back());
        } else {
            step(app.press(keep));
        }
        step(app.wait_for_gone("id:quit-confirm", Duration::from_secs(5)));
        assert!(app.window_state("main").unwrap().unwrap().visible);
        assert!(iptv_app::player_has_source(0), "playback goes on");
        assert_eq!(active(), RECORDINGS, "the recordings go on");
    }
    step(app.press_window_close("main"));
    step(app.wait_for("id:quit-confirm"));
    assert!(app.screen().matches("id:app-ui").unwrap());
    step(app.press("id:quit-confirm-stop"));
    // The database changes before the recorder's snapshot observes the stop.
    // Wait for the window to close too, within the original quit budget.
    step(
        app.wait_outside("all recordings stopped", Duration::from_secs(15), || {
            active() == 0
        }),
    );
    // After the durable stops, the quit task polls the recorder snapshot
    // every 200 ms of app time until the host is idle.
    step(
        app.run_until("Patina quits", Duration::from_secs(10), |screen| {
            !screen.matches("id:app-ui").unwrap()
        }),
    );
    assert!(
        app.window_state("main")
            .ok()
            .flatten()
            .is_none_or(|window| !window.visible),
        "the window closed"
    );
}

/// Opens channel `n` in a player window from the main window's guide and
/// waits until it plays there.
fn open_in_new_window(app: &mut Headless, n: usize, surface: usize) {
    step(app.right_click(&format!("id:guide-ui >> text:{}", channel(n))));
    step(app.press("id:menu-panel >> text:Open in new window"));
    step(
        app.wait_outside("the player window plays", Duration::from_secs(5), || {
            iptv_app::player_has_source(surface)
        }),
    );
}

fn main_visible(app: &mut Headless) -> bool {
    app.window_state("main")
        .unwrap()
        .is_some_and(|window| window.visible)
}

/// Rule 3 of #459 (#475): with nothing recording, closing the main window
/// while a player window is open hides it instead of quitting, and the
/// player window plays on. New window brings the main window back rather
/// than opening another player window. Patina quits with its last window.
#[test]
fn closing_the_main_window_keeps_player_windows_and_the_last_window_quits() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start_without_recordings(home);
    let app = &mut fixture.app;
    play_then_guide(app, &fixture.seen, 3);
    open_in_new_window(app, 6, 1);
    let opens = iptv_app::player_opens(1);

    step(app.press_window_close("main"));
    step(app.wait_outside(
        "main playback stopped on close",
        Duration::from_secs(5),
        || !iptv_app::player_has_source(0),
    ));
    wait_main_visible(app, false);
    assert!(!main_visible(app), "the main window hides");
    assert!(
        app.window_state("main").unwrap().is_some(),
        "Patina goes on: the main window is hidden, not closed"
    );
    assert!(
        !iptv_app::player_has_source(0),
        "nothing plays out of sight"
    );
    assert!(iptv_app::player_has_source(1), "the player window plays on");
    assert_eq!(iptv_app::player_opens(1), opens, "without reopening");

    // New window in the player window (Ctrl+N, Cmd+N on macOS): the main
    // window comes back, and no other player window opens.
    step(app.press("id:auxiliary-player-1 >> label:Video"));
    assert!(
        app.window_state("player-window-1")
            .unwrap()
            .unwrap()
            .focused
    );
    step(app.press_key("mod+n"));
    wait_main_visible(app, true);
    assert!(main_visible(app), "New window brings the main window back");
    assert!(app.window_state("player-window-2").unwrap().is_none());
    assert!(
        !iptv_app::player_has_source(0),
        "showing again plays nothing"
    );
    assert!(iptv_app::player_has_source(1));

    // Hidden again, then the last window closes: Patina quits.
    step(app.press_window_close("main"));
    wait_main_visible(app, false);
    assert!(!main_visible(app));
    assert!(!fixture.seen.quit(), "hiding is no quit");
    step(app.press_window_close("player-window-1"));
    let seen = fixture.seen.clone();
    step(app.wait_outside("Patina quits", Duration::from_secs(15), move || seen.quit()));
    assert!(app.window_state("player-window-1").unwrap().is_none());
}

/// A minimized main window is not one closing hid (#475): New window in a
/// player window opens another player window, and closing the player
/// windows leaves Patina running with the main window still playing.
#[test]
fn a_minimized_main_window_is_not_hidden_by_closing() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start_without_recordings(home);
    let app = &mut fixture.app;
    play_then_guide(app, &fixture.seen, 3);
    open_in_new_window(app, 6, 1);
    MINIMIZE.store(true, std::sync::atomic::Ordering::SeqCst);
    step(app.run_for(Duration::from_millis(10))); // WindowHarness polls MINIMIZE.
    assert!(
        app.window_state("main")
            .unwrap()
            .is_some_and(|window| window.minimized),
        "minimized"
    );
    assert!(iptv_app::player_has_source(0), "minimized, it plays on");

    step(app.press("id:auxiliary-player-1 >> label:Video"));
    step(app.press_key("mod+n"));
    step(app.wait_for("id:auxiliary-player-2 >> id:guide-ui"));
    assert!(
        app.window_state("main").unwrap().unwrap().minimized,
        "New window opened a player window; the main window stays minimized"
    );

    step(app.press_window_close("player-window-2"));
    step(app.press_window_close("player-window-1"));
    step(app.wait_for_gone("id:auxiliary-player-2", Duration::from_secs(5)));
    step(app.wait_outside(
        "player-window-1 surface freed",
        Duration::from_secs(5),
        || !iptv_app::player_has_source(1),
    ));
    assert!(!fixture.seen.quit(), "Patina goes on");
    assert!(app.window_state("main").unwrap().is_some());
    assert!(iptv_app::player_has_source(0), "the main window plays on");
}

/// Windows and Linux (#275, #475): closing the main window during a capture
/// while a player window is open hides it without asking, since a window
/// remains; closing that last window asks, in the main window shown again.
#[test]
fn with_a_player_window_open_the_recording_question_waits_for_the_last_window() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("IPTV_TEST_CLOSE_ASKS", "1")],
    ) else {
        return;
    };
    let mut fixture = start(home, |_| {});
    let app = &mut fixture.app;
    play_then_guide(app, &fixture.seen, 3);
    open_in_new_window(app, 6, 1);

    step(app.press_window_close("main"));
    step(app.wait_outside(
        "main playback stopped on close",
        Duration::from_secs(5),
        || !iptv_app::player_has_source(0),
    ));
    wait_main_visible(app, false);
    assert!(!main_visible(app), "hidden: a player window remains");
    assert!(!app.screen().matches("id:quit-confirm").unwrap());
    assert!(iptv_app::player_has_source(1), "the player window plays on");

    step(app.press_window_close("player-window-1"));
    step(app.wait_for("id:quit-confirm"));
    assert!(main_visible(app), "the question shows in the main window");
    step(app.press("id:quit-confirm-keep"));
    step(app.wait_for_gone("id:quit-confirm", Duration::from_secs(5)));
    assert!(!app.screen().matches("id:quit-confirm").unwrap());
    assert!(main_visible(app), "keep recording: the main window stays");
    assert!(app.screen().matches("id:app-ui").unwrap());
    assert!(!fixture.seen.quit());
}

#[test]
fn with_autoplay_closing_the_main_window_plays_nothing_until_the_viewer_moves() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, |settings| {
        settings.set("guide.autoplay", Setting::Bool(true)).unwrap();
    });
    let app = &mut fixture.app;
    play_then_guide(app, &fixture.seen, 3);
    // Closed from full screen: the guide comes back under the hidden
    // window with a live channel focused, which autoplay would tune.
    step(app.press(&format!("id:guide-ui >> text:{}", channel(3))));
    assert!(video_full_screen(app));
    let opens = iptv_app::player_opens(0);
    step(app.press_window_close("main"));
    step(app.wait_outside(
        "main playback stopped on close",
        Duration::from_secs(5),
        || !iptv_app::player_has_source(0),
    ));
    wait_main_visible(app, false);
    step(app.run_for(SWITCH_DELAY));
    assert!(!app.window_state("main").unwrap().unwrap().visible);
    assert!(!iptv_app::player_has_source(0), "nothing plays hidden");
    assert_eq!(iptv_app::player_opens(0), opens, "nothing was tuned hidden");

    reopen(app);
    step(app.run_for(SWITCH_DELAY));
    assert!(!iptv_app::player_has_source(0), "nor on showing again");
    assert_eq!(iptv_app::player_opens(0), opens);

    // Moving to another channel is the viewer's own: autoplay again.
    step(app.press_key("down"));
    step(app.run_for(SWITCH_DELAY));
    step(app.wait_outside(
        "autoplay tunes the next channel",
        Duration::from_secs(5),
        || main_stream(&fixture.seen).ends_with("/4.m3u8"),
    ));
}

/// How many movies the store lists under Continue watching.
fn continuing(home: &crate::isolated::Home) -> usize {
    let path = crate::isolated::data_dir(home.path()).join("iptv.sqlite");
    crate::isolated::open_database(&path)
        .unwrap()
        .vod_page(
            &iptv_core::vod::Query {
                kind: iptv_core::vod::Kind::Movie,
                continue_watching: true,
                ..Default::default()
            },
            0,
            20,
        )
        .unwrap()
        .0
        .len()
}

/// Tells surface 0 what its native player reports.
fn native(app: &mut Headless, seen: &Observed, name: &str, data: Value) {
    let player = seen.player(0).expect("the persistent player");
    app.engine().control().dispatch_event(
        player,
        EventKind::NativeEvent,
        EventPayload::Native {
            name: name.into(),
            data,
        },
    );
    app.settle();
}

/// Whether the poster `card` is selected and drawn inside the poster grid's
/// viewport: a recycled row can still be mounted outside it.
fn card_shown_and_selected(s: &nsh_testing::Screen, card: &str) -> bool {
    if !s
        .accessibility_state(card)
        .is_ok_and(|state| state.selected)
    {
        return false;
    }
    let (Ok(card), Ok(grid)) = (s.id(card), s.id("id:vod-poster-grid")) else {
        return false;
    };
    let nodes = s.layout_nodes();
    let bounds = |id| {
        nodes
            .iter()
            .find(|n| n.id == id && !n.hidden)
            .map(|n| n.bounds)
    };
    let (Some(card), Some(grid)) = (bounds(card), bounds(grid)) else {
        return false;
    };
    let top = card.origin.y.0;
    let grid_top = grid.origin.y.0;
    top >= grid_top - 0.5 && top + card.size.height.0 <= grid_top + grid.size.height.0 + 0.5
}

/// Back from a movie playing full screen, the bar hidden first if shown.
fn back_to_details(app: &mut Headless) {
    for _ in 0..2 {
        if app.screen().matches("id:vod-screen").unwrap() {
            break;
        }
        step(app.press_key("backspace"));
    }
    step(app.wait_for("text:Play from beginning"));
}

/// A movie in the operating system's full screen: Backspace first restores
/// the window, then returns to the movie's details (#147), opening
/// nothing. Chosen again from the Continue watching category and watched
/// to its end, Back twice returns to that category read again: the
/// finished movie has left it.
#[test]
fn back_from_a_movie_restores_the_window_then_its_details_and_continue_watching() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, |_| {});
    let seen = fixture.seen.clone();
    let app = &mut fixture.app;
    step(app.press("id:navigation-rail >> label:Movies"));
    step(app.wait_for("label:/^Generated film 01 ·/"));
    step(app.press("label:/^Generated film 01 ·/"));
    step(app.wait_for("text:Play from beginning"));
    step(app.press("text:Play"));
    step(app.wait_for_gone("id:vod-screen", Duration::from_secs(5)));
    step(
        app.wait_outside("the movie plays", Duration::from_secs(5), || {
            iptv_app::player_has_source(0) && seen.has_published_source(0)
        }),
    );
    let opens = iptv_app::player_opens(0);
    let player = seen.player(0);
    let token = seen.prop(0, "source")["token"].clone();
    native(
        app,
        &seen,
        "timeline",
        json!({"token": token, "seekId": 0, "ms": 37_000, "durationMs": 120_000, "seekable": true}),
    );
    step(
        app.wait_outside("progress saved", Duration::from_secs(5), || {
            continuing(&fixture._home) == 1
        }),
    );

    // Full-screen button: the operating system's full screen.
    step(app.hover("id:app-ui >> label:Video"));
    step(app.wait_for("id:app-ui >> id:play-bar-fullscreen"));
    step(app.press("id:app-ui >> id:play-bar-fullscreen"));
    assert_eq!(
        app.window_state("main").unwrap().unwrap().mode,
        nsh_core::desktop::WindowMode::FullScreen
    );
    // Backspace restores the window first; the video stays full screen in it.
    step(app.press_key("backspace"));
    assert_eq!(
        app.window_state("main").unwrap().unwrap().mode,
        nsh_core::desktop::WindowMode::Normal
    );
    assert_eq!(app.screen().count("id:vod-screen").unwrap(), 0);
    assert!(video_full_screen(app), "still full screen in the window");
    // Then Backspace returns to the movie's details.
    back_to_details(app);
    assert!(
        app.screen()
            .accessibility_state("label:Resume")
            .is_ok_and(|s| s.selected),
        "the movie's details, on Resume"
    );
    assert_eq!(iptv_app::player_opens(0), opens, "Back opens nothing");
    assert_eq!(seen.player(0), player, "the same player");

    // The Continue watching category: the movie, chosen and watched to
    // its end.
    step(app.back());
    step(app.wait_for_gone("text:Play from beginning", Duration::from_secs(5)));
    step(app.press("id:vod-continue"));
    step(app.wait_until(
        "Continue watching lists the movie",
        Duration::from_secs(5),
        |s| s.count("id:vod-title").unwrap() == 1,
    ));
    step(app.press("label:/^Generated film 01 ·/"));
    step(app.wait_for("text:Play from beginning"));
    step(app.press("text:Resume"));
    step(app.wait_for_gone("id:vod-screen", Duration::from_secs(5)));
    step(
        app.wait_outside("the movie plays again", Duration::from_secs(5), || {
            iptv_app::player_opens(0) > opens
                && seen.has_published_source(0)
                && seen.prop(0, "source")["token"] != token
        }),
    );
    let opens = iptv_app::player_opens(0);
    let token = seen.prop(0, "source")["token"].clone();
    native(
        app,
        &seen,
        "timeline",
        json!({"token": token, "seekId": 0, "ms": 120_000, "durationMs": 120_000, "seekable": true}),
    );
    native(app, &seen, "state", json!({"state": "ended"}));
    step(
        app.wait_outside("the end saved", Duration::from_secs(5), || {
            continuing(&fixture._home) == 0
        }),
    );
    back_to_details(app);
    step(app.back());
    step(app.wait_for_gone("text:Play from beginning", Duration::from_secs(5)));
    step(app.wait_until(
        "Continue watching read again: the finished movie left it",
        Duration::from_secs(5),
        |s| s.count("id:vod-title").unwrap() == 0,
    ));
    assert!(app.screen().matches("id:vod-screen").unwrap());
    assert_eq!(iptv_app::player_opens(0), opens, "Back opens nothing");
    assert_eq!(seen.player(0), player, "the same player");
}

/// Continue watching under name order holds more titles than its first
/// page: a movie chosen pages down and played, Back twice returns to that
/// category read again with the focus still on the movie, by identity
/// (#147), and opens nothing.
#[test]
fn back_from_a_movie_keeps_a_deep_continue_watching_title_focused() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, |_| {});
    let seen = fixture.seen.clone();
    // A second playlist's 40 films sort before the first one's 48; every
    // film is part watched, so Generated film 48 is the 88th, past the
    // first page of 80.
    let path = crate::isolated::data_dir(fixture._home.path()).join("iptv.sqlite");
    let mut store = crate::isolated::open_database(&path).unwrap();
    let extra = store
        .add_source(&Source {
            name: "Generated extra playlist".into(),
            config: SourceConfig::Xtream(XtreamCredentials {
                server_url: fixture._server.base.clone(),
                username: Secret::new("generated-extra"),
                password: Secret::new("generated-pass"),
                user_agent: None,
            }),
        })
        .unwrap();
    let films: Vec<String> = (1..=40)
        .map(|i| {
            format!(
                r#"{{"stream_id": {i}, "name": "Generated extra {i:02}", "container_extension": "mp4"}}"#
            )
        })
        .collect();
    let films = iptv_providers::xtream::parse_vod_streams(&HttpResponse::ok(format!(
        "[{}]",
        films.join(",")
    )))
    .unwrap();
    store
        .replace_catalog(extra, &[], &[], &films.items, &[])
        .unwrap();
    store
        .set_source_policy(
            extra,
            iptv_store_sqlite::SourcePolicy {
                refresh_on_start: false,
                ..Default::default()
            },
        )
        .unwrap();
    let all = iptv_core::vod::Query {
        kind: iptv_core::vod::Kind::Movie,
        ..Default::default()
    };
    let (cards, _) = store.vod_page(&all, 0, 200).unwrap();
    assert_eq!(cards.len(), MOVIES + 40);
    for card in &cards {
        store
            .save_vod_progress(
                &card.key,
                None,
                iptv_core::vod::Progress {
                    position_ms: 37_000,
                    duration_ms: Some(120_000),
                    completed: false,
                },
            )
            .unwrap();
    }
    drop(store);
    let app = &mut fixture.app;
    let deep = "label:/^Generated film 48 ·/";

    step(app.press("id:navigation-rail >> label:Movies"));
    // Let All movies populate first. Both categories show the same first
    // page, and Load more ignores presses while the replacement is loading.
    step(app.wait_for("text:1 / 80+"));
    step(app.press("id:vod-continue"));
    step(app.wait_until(
        "Continue watching has loaded its first page",
        Duration::from_secs(5),
        |s| {
            s.accessibility_state("id:vod-continue")
                .is_ok_and(|state| state.selected)
                && !s.matches("id:vod-screen >> text:Loading…").unwrap()
                && s.matches("text:1 / 80+").unwrap()
        },
    ));
    step(app.press("text:Load more"));
    let total = MOVIES + 40;
    step(app.wait_for(&format!("text:1 / {total}")));
    // The keyboard walks down to the deep film, the list scrolling with it.
    step(app.press_key("right"));
    for _ in 1..total {
        step(app.press_key("down"));
    }
    step(app.wait_for(&format!("text:{total} / {total}")));
    assert!(
        app.screen()
            .accessibility_state(deep)
            .is_ok_and(|state| state.selected),
        "the deep film focused"
    );
    step(app.press_key("enter"));
    step(app.wait_for("text:Play from beginning"));
    step(app.press("text:Resume"));
    step(app.wait_for_gone("id:vod-screen", Duration::from_secs(5)));
    step(
        app.wait_outside("the movie plays", Duration::from_secs(5), || {
            iptv_app::player_has_source(0) && seen.has_published_source(0)
        }),
    );
    let opens = iptv_app::player_opens(0);
    let player = seen.player(0);
    let token = seen.prop(0, "source")["token"].clone();
    native(
        app,
        &seen,
        "timeline",
        json!({"token": token, "seekId": 0, "ms": 50_000, "durationMs": 120_000, "seekable": true}),
    );
    back_to_details(app);
    step(app.back());
    step(app.wait_for_gone("text:Play from beginning", Duration::from_secs(5)));
    step(app.wait_until(
        "Continue watching read again, the deep movie focused",
        Duration::from_secs(5),
        |s| {
            s.matches(&format!("text:{total} / {total}")).unwrap()
                && s.matches("id:vod-focused-metadata >> text:Generated film 48")
                    .unwrap()
        },
    ));
    // The list scrolls to the film: its row is drawn and selected (#176).
    step(app.wait_until(
        "the deep film's row shown and selected",
        Duration::from_secs(5),
        |s| card_shown_and_selected(s, deep),
    ));
    assert_eq!(iptv_app::player_opens(0), opens, "Back opens nothing");
    assert_eq!(seen.player(0), player, "the same player");
    // A click on the row shown opens its details; a plain Back, with no
    // list read again, returns to it shown and selected.
    step(app.press(deep));
    step(app.wait_for("text:Play from beginning"));
    step(app.back());
    step(app.wait_for_gone("text:Play from beginning", Duration::from_secs(5)));
    step(app.wait_until(
        "the deep film's row shown and selected again",
        Duration::from_secs(5),
        |s| {
            s.matches(&format!("text:{total} / {total}")).unwrap()
                && card_shown_and_selected(s, deep)
        },
    ));
    assert_eq!(iptv_app::player_opens(0), opens, "details open nothing");
}

/// The stream `surface`'s player was given last.
fn surface_stream(seen: &Observed, surface: usize) -> String {
    if seen.player(surface).is_none() {
        return String::new();
    }
    let source = seen.prop(surface, "source");
    crate::support::upstream_source(&source)["url"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// The stream surface 0's player was given last.
fn main_stream(seen: &Observed) -> String {
    surface_stream(seen, 0)
}

/// #156: with autoplay on, a right-click on another channel focuses it
/// and opens its menu; dismissing the menu (Back, Backspace) tunes nothing
/// until the viewer moves the focus. A click on it still plays, and a
/// menu action that plays still does.
#[test]
fn with_autoplay_dismissing_a_right_clicked_menu_tunes_nothing() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start_controlled(home, 3, |settings| {
        settings
            .set("guide.switch_delay", Setting::ms(500))
            .unwrap();
        settings.set("guide.autoplay", Setting::Bool(true)).unwrap();
    });
    let app = &mut fixture.app;
    let seen = fixture.seen.clone();
    // Move focus deliberately so both the engine and the observer have a
    // known stream before sampling the baseline.
    let switch = Duration::from_millis(500);
    step(app.press(&format!("id:guide-ui >> text:{}", channel(2))));
    step(app.run_for(switch));
    step(
        app.wait_outside("Desk 02 playing", Duration::from_secs(5), || {
            main_stream(&seen).ends_with("/2.m3u8")
        }),
    );
    let opens = iptv_app::player_opens(0);
    let before = main_stream(&seen);

    for (n, dismiss) in [(3, "Back"), (5, "Backspace")] {
        step(app.right_click(&format!("id:guide-ui >> text:{}", channel(n))));
        step(app.wait_for("id:menu-panel >> text:Add to favorites"));
        if dismiss == "Back" {
            step(app.back());
        } else {
            step(app.press_key("backspace"));
        }
        menu_closed(app);
        step(app.run_for(switch));
        crate::personalization::observe_native_workers(app);
        assert_eq!(
            iptv_app::player_opens(0),
            opens,
            "{dismiss} on Desk {n:02}'s menu tunes nothing"
        );
        assert_eq!(main_stream(&seen), before);
    }

    // A key moves the focus on from Desk 05: autoplay as before.
    step(app.press_key("down"));
    step(app.run_for(switch));
    step(app.wait_outside(
        "autoplay tunes the next channel",
        Duration::from_secs(5),
        || main_stream(&seen).ends_with("/6.m3u8"),
    ));

    assert_eq!(iptv_app::player_opens(0), opens + 1, "only Desk 06 tuned");

    // A click on a right-clicked channel is a choice: it plays.
    step(app.right_click(&format!("id:guide-ui >> text:{}", channel(8))));
    step(app.wait_for("id:menu-panel >> text:Add to favorites"));
    step(app.back());
    menu_closed(app);
    step(app.press(&format!("id:guide-ui >> text:{}", channel(8))));
    step(app.run_for(switch));
    step(
        app.wait_outside("the chosen channel plays", Duration::from_secs(5), || {
            main_stream(&seen).ends_with("/8.m3u8")
        }),
    );

    // A menu action that plays still plays: Open in new window.
    {
        for _ in 0..3 {
            if !video_full_screen(app) {
                break;
            }
            step(app.back());
        }
        step(app.right_click(&format!("id:guide-ui >> text:{}", channel(10))));
        step(app.wait_for("id:menu-panel >> text:Open in new window"));
        step(app.press("id:menu-panel >> text:Open in new window"));
        step(
            app.wait_outside("the new window plays", Duration::from_secs(5), || {
                iptv_app::player_has_source(1)
            }),
        );
        assert!(main_stream(&seen).ends_with("/8.m3u8"));
    }
}

/// A secondary player window's play-bar channel zap with a nonzero
/// `guide.switch_delay` and `player.info_on_switch` off still shows its banner
/// when the stream opens (#285): `start_secondary_admitted` must not clear
/// `touch_zapped` before `browse_playback::run` reads it.
#[test]
fn a_secondary_window_touch_zap_keeps_its_banner_after_switch_delay() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, |settings| {
        settings
            .set("guide.switch_delay", Setting::ms(5_000))
            .unwrap();
        settings
            .set("player.info_on_switch", Setting::Bool(false))
            .unwrap();
    });
    let app = &mut fixture.app;
    let seen = fixture.seen.clone();

    // Open a secondary player window playing Desk 05 in full screen.
    step(app.right_click(&format!("id:guide-ui >> text:{}", channel(5))));
    step(app.wait_for("id:menu-panel >> text:Open in new window"));
    step(app.press("id:menu-panel >> text:Open in new window"));
    step(
        app.wait_outside("the secondary window plays", Duration::from_secs(5), || {
            surface_stream(&seen, 1).ends_with("/5.m3u8")
        }),
    );
    step(app.wait_for("id:auxiliary-player-1 >> label:Video"));

    // Show the play bar in the secondary window, tap Next channel (Desk 06),
    // and let the play bar auto-hide before the switch delay fires so the
    // banner path runs when the stream opens.
    step(app.hover("id:auxiliary-player-1 >> label:Video"));
    if !app
        .screen()
        .matches("id:auxiliary-player-1 >> id:play-bar-next-channel")
        .unwrap()
    {
        step(app.press("id:auxiliary-player-1 >> label:Video"));
    }
    step(app.wait_for("id:auxiliary-player-1 >> id:play-bar-next-channel"));
    step(app.press("id:auxiliary-player-1 >> id:play-bar-next-channel"));
    step(app.run_for(Duration::from_secs(5))); // Configured switch delay.
    step(app.wait_for_gone(
        "id:auxiliary-player-1 >> id:play-bar-next-channel",
        Duration::from_secs(5),
    ));

    // Once the switch delay elapses and Desk 06 opens, the banner must show
    // even though `player.info_on_switch` is off.
    step(app.wait_outside(
        "the secondary window switches to Desk 06",
        Duration::from_secs(5),
        || surface_stream(&seen, 1).ends_with("/6.m3u8"),
    ));
    step(app.wait_for("id:auxiliary-player-1 >> id:player-banner >> text:/Desk 06/"));
}

/// Hold the recorder's first result for a library with one scheduled job.
fn start_with_recording_reply_held(
    home: crate::isolated::Home,
) -> (Fixture, iptv_runtime::boundary_delay::BoundaryHold) {
    let reply = iptv_runtime::boundary_delay::hold_next("recording_startup", "jobs");
    let mut fixture = start_with(home, |_| {}, 3, 1);
    step(fixture.app.wait_outside(
        "the recorder's first job result is held",
        Duration::from_secs(5),
        || reply.is_entered(),
    ));
    step(fixture.app.wait_for("id:guide-row >> text:Desk 03"));
    (fixture, reply)
}

#[test]
fn close_while_recorder_starts_asks_after_the_jobs_arrive() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("IPTV_TEST_CLOSE_ASKS", "1")],
    ) else {
        return;
    };
    let (mut fixture, reply) = start_with_recording_reply_held(home);
    let app = &mut fixture.app;
    step(app.press_window_close("main"));
    assert!(main_visible(app));
    assert!(!fixture.seen.quit());
    assert!(!app.screen().matches("id:quit-confirm").unwrap());

    reply.release();
    step(app.wait_for("id:quit-confirm"));
    assert!(main_visible(app));
}

#[test]
fn explicit_quit_replaces_the_window_close_while_the_recorder_starts() {
    let Some(home) = isolated!() else { return };
    let (mut fixture, reply) = start_with_recording_reply_held(home);
    let app = &mut fixture.app;
    step(app.press_window_close("main"));
    step(app.quit_request());
    assert!(main_visible(app));
    assert!(!fixture.seen.quit());

    reply.release();
    step(app.wait_for("id:quit-confirm"));
    assert!(main_visible(app));
}

#[test]
fn close_while_recorder_starts_quits_if_the_jobs_do_not_arrive() {
    let Some(home) = isolated!() else { return };
    let (mut fixture, reply) = start_with_recording_reply_held(home);
    let app = &mut fixture.app;
    step(app.press_window_close("main"));
    assert!(
        !fixture.seen.quit(),
        "give the recorder time to read its jobs"
    );
    step(
        app.wait_outside("Patina quits", Duration::from_secs(8), || {
            fixture.seen.quit()
        }),
    );
    assert!(!app.screen().matches("id:quit-confirm").unwrap());
    reply.release();
}

#[test]
fn close_while_recorder_starts_is_cancelled_by_a_new_window() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("IPTV_TEST_CLOSE_ASKS", "1")],
    ) else {
        return;
    };
    let (mut fixture, reply) = start_with_recording_reply_held(home);
    let app = &mut fixture.app;
    step(app.press_window_close("main"));
    step(app.press_key("mod+n"));
    step(app.wait_for("id:auxiliary-player-1 >> id:guide-ui"));
    reply.release();

    step(app.press_window_close("player-window-1"));
    step(app.wait_for_gone("id:auxiliary-player-1", Duration::from_secs(5)));
    assert!(main_visible(app));
    assert!(!fixture.seen.quit());
    assert!(!app.screen().matches("id:quit-confirm").unwrap());
    step(app.press_window_close("main"));
    step(app.wait_for("id:quit-confirm"));
}

#[test]
fn close_while_recorder_starts_yields_to_system_shutdown() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("IPTV_TEST_SYSTEM_CLOSE", "1")],
    ) else {
        return;
    };
    let (mut fixture, reply) = start_with_recording_reply_held(home);
    let app = &mut fixture.app;
    // The native quit request enters the same readiness wait as last-window close.
    step(app.quit_request());
    assert!(!fixture.seen.quit());
    step(app.press_window_close("main"));
    step(app.wait_outside(
        "system quit bypasses the job read",
        Duration::from_secs(1),
        || fixture.seen.quit(),
    ));
    assert!(!app.screen().matches("id:quit-confirm").unwrap());
    reply.release();
}
