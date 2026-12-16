//! A cold start with a stored playlist, headless: the guide's shell comes
//! first (never the synthetic guide), the last channel opens once, before
//! the guide is read, and stays open when the guide arrives (its channel
//! found by key, not opened again); the first screen's programs, then the
//! whole stored window, reach the guide.
//!
//! Synthetic data only.

use crate::AppHeadlessExt;
use std::{
    sync::{Mutex, atomic::Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::headless::Headless;
use iptv_epg::format_xmltv_time;
use iptv_store_sqlite::ChannelQuery;
use nsh_core::picker::PickedFile;
use nsh_core::{
    ImageData, Size,
    element::{Component, Root, Scope},
    prelude::*,
};
use nsh_engine::EngineConfig;

const IMPORT: Duration = Duration::from_secs(20);

// Installed by the test root before bootstrap's asynchronous continuation runs.
static PREPARATION: Mutex<Option<iptv_runtime::TestGate>> = Mutex::new(None);
static OPEN_SESSIONS: OpenSessions = OpenSessions(Mutex::new(Vec::new()));

struct OpenSessions(Mutex<Vec<String>>);
impl log::Log for OpenSessions {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }
    fn log(&self, record: &log::Record) {
        let line = record.args().to_string();
        if line.starts_with("iptv player 0 open: session ") {
            self.0.lock().unwrap().push(line);
        }
    }
    fn flush(&self) {}
}

struct HeldEarlyApp;
impl Component for HeldEarlyApp {
    type Props = <iptv_app::App as Component>::Props;
    type Event = <iptv_app::App as Component>::Event;

    fn view(props: Self::Props, cx: Scope<Self::Event>) -> impl IntoElement {
        let app = iptv_app::App::view(props, cx);
        *PREPARATION.lock().unwrap() = Some(iptv_app::hold_source_preparation());
        app
    }
}

/// Hour-long programs from a day back to two days ahead: "Now Show" on
/// air now, "Late Show" ten hours on (past the first screen).
fn guide(now: i64) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\"?><tv>\
         <channel id=\"one\"><display-name>One</display-name></channel>\
         <channel id=\"two\"><display-name>Two</display-name></channel>",
    );
    let hour = now - now.rem_euclid(3600);
    for channel in ["one", "two"] {
        let mut t = hour - 86_400;
        while t < hour + 2 * 86_400 {
            let title = match t - hour {
                0 => "Now Show",
                36_000 => "Late Show",
                _ => "Other Show",
            };
            xml.push_str(&format!(
                "<programme channel=\"{channel}\" start=\"{}\" stop=\"{}\"><title>{title}</title></programme>",
                format_xmltv_time(t),
                format_xmltv_time(t + 3600)
            ));
            t += 3600;
        }
    }
    xml + "</tv>"
}

fn app() -> Headless {
    let config = EngineConfig {
        viewport: Size::new(px(1280.0), px(720.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    Headless::start_controlled(config).unwrap()
}

#[test]
fn startup_splash_waits_for_the_library_up_to_its_cap() {
    let Some(_home) = isolated!() else { return };
    let hold = iptv_runtime::boundary_delay::hold_next("startup_library", "present");
    let mut app =
        Headless::start_controlled(EngineConfig::new(Root::of::<iptv_app::App>())).unwrap();
    app.wait_for("id:startup-splash").unwrap();

    app.run_for(Duration::from_secs(2)).unwrap();
    assert!(app.screen().matches("id:startup-splash").unwrap());
    app.run_for(Duration::from_millis(3100)).unwrap();
    assert!(!app.screen().matches("id:startup-splash").unwrap());
    app.wait_outside("startup library presentation held", IMPORT, || {
        hold.is_entered()
    })
    .unwrap();
    assert!(!app.screen().matches("text:Channel 1").unwrap());

    hold.release();
    app.wait_for("id:wizard-welcome-add").unwrap();
}

#[test]
fn the_first_run_screen_dismisses_the_splash_on_a_fixed_clock() {
    let Some(_home) = isolated!() else { return };
    let hold = iptv_runtime::boundary_delay::hold_next("startup_library", "present");
    let mut app =
        Headless::start_controlled(EngineConfig::new(Root::of::<iptv_app::App>())).unwrap();
    app.wait_for("id:startup-splash").unwrap();
    let clock = app.clock().now();
    hold.release();
    // Bypass the app harness's startup wait to keep app time fixed.
    std::ops::DerefMut::deref_mut(&mut app)
        .wait_until("first-run wizard with no splash", IMPORT, |screen| {
            screen.matches("id:wizard-welcome-add") == Ok(true)
                && screen.matches("id:startup-splash") == Ok(false)
        })
        .unwrap();
    assert_eq!(app.clock().now(), clock);
}

fn seed_combined_resume(home: &crate::isolated::Home) {
    let directory = home.data_dir();
    std::fs::create_dir_all(&directory).unwrap();
    let mut store = crate::isolated::open_database(directory.join("iptv.sqlite")).unwrap();
    let alpha = crate::combined_playlists::seed(&mut store, home.path(), "Alpha");
    let beta = crate::combined_playlists::seed(&mut store, home.path(), "Beta");
    store
        .set_source_policy(
            alpha,
            iptv_store_sqlite::SourcePolicy {
                enabled: false,
                ..Default::default()
            },
        )
        .unwrap();
    store.set_all_playlists(true).unwrap();
    let channel = store
        .load_channels(beta, &ChannelQuery::default())
        .unwrap()
        .into_iter()
        .find(|row| row.name == "Only Beta")
        .unwrap();
    store
        .set_combined_last_channel(&format!(
            "source:{}:{}",
            beta.0,
            channel.channel.id.as_str()
        ))
        .unwrap();
}

#[test]
fn all_playlists_opens_the_player_before_the_guide_and_back_cancels_resume() {
    let Some(home) = isolated!() else { return };
    seed_combined_resume(&home);
    let guide = iptv_runtime::boundary_delay::hold_next("stored_opening", "first_screen");
    let live_done =
        iptv_app::watch_playback_continuation(0, iptv_app::PlaybackContinuation::LivePreparation);
    let opens = iptv_app::player_opens(0);
    let mut config = EngineConfig::new(Root::of::<HeldEarlyApp>());
    config.environment.idiom = nsh_core::platform::Idiom::Tv;
    let mut app = Headless::start_controlled(config).unwrap();
    let clock = app.clock().now();
    std::ops::DerefMut::deref_mut(&mut app)
        .wait_until(
            "fullscreen startup player",
            crate::isolated::scaled_duration(IMPORT),
            |screen| {
                screen.shows("Only Beta · Loading…")
                    && screen.matches("id:startup-splash") == Ok(false)
            },
        )
        .unwrap();
    assert_eq!(app.clock().now(), clock);
    let preparation = PREPARATION.lock().unwrap().take().unwrap();
    app.wait_outside("playback and guide work are held", IMPORT, || {
        preparation.wait_entered(Duration::ZERO) && guide.is_entered()
    })
    .unwrap();
    app.back().unwrap();
    app.wait_for_gone("text:Only Beta · Loading…", IMPORT)
        .unwrap();
    guide.release();
    app.wait_for("id:guide-row >> label:Only Beta").unwrap();
    preparation.release();
    app.wait_outside("canceled preparation has finished", IMPORT, || {
        live_done.load(Ordering::Acquire)
    })
    .unwrap();
    assert_eq!(iptv_app::player_opens(0), opens);
    assert!(
        app.screen()
            .matches("id:guide-row >> label:Only Beta")
            .unwrap()
    );
}

#[test]
fn the_startup_player_can_retry_before_the_guide_is_available() {
    let Some(home) = isolated!() else { return };
    seed_combined_resume(&home);
    let guide = iptv_runtime::boundary_delay::hold_next("stored_opening", "first_screen");
    let opens = iptv_app::player_opens(0);
    let mut config = EngineConfig::new(Root::of::<iptv_app::App>());
    config.environment.idiom = nsh_core::platform::Idiom::Tv;
    let mut app = Headless::start_controlled(config).unwrap();
    app.wait_outside("first source opened with the guide held", IMPORT, || {
        guide.is_entered() && iptv_app::player_opens(0) == opens + 1
    })
    .unwrap();
    crate::cov_data_player::send(&mut app, "state", serde_json::json!({ "state": "ready" }));
    crate::cov_data_player::send(
        &mut app,
        "error",
        serde_json::json!({ "code": "ERROR_CODE_PARSING_MANIFEST_MALFORMED" }),
    );
    app.wait_for("text:Can't play Only Beta").unwrap();
    app.press_key("enter").unwrap();
    app.wait_outside("retry opened the saved channel", IMPORT, || {
        iptv_app::player_opens(0) == opens + 2
    })
    .unwrap();
    guide.release();
    app.wait_for("id:player-banner >> text:/Only Beta/")
        .unwrap();
    assert_eq!(iptv_app::player_opens(0), opens + 2);
}

#[test]
fn saved_channels_show_even_with_no_cached_programs_and_the_full_window_held() {
    let Some(home) = isolated!() else { return };
    let directory = home.data_dir();
    std::fs::create_dir_all(&directory).unwrap();
    let mut store = crate::isolated::open_database(directory.join("iptv.sqlite")).unwrap();
    crate::combined_playlists::seed(&mut store, home.path(), "Alpha");
    drop(store);
    let mut settings = iptv_settings::Settings::new();
    settings
        .set(
            "general.resume_last_channel",
            iptv_settings::Value::Bool(false),
        )
        .unwrap();
    std::fs::write(directory.join("settings.json"), settings.to_json_string()).unwrap();

    let window = iptv_runtime::boundary_delay::hold_next("stored_opening", "guide_window");
    let mut app =
        Headless::start_controlled(EngineConfig::new(Root::of::<iptv_app::App>())).unwrap();
    let clock = app.clock().now();
    std::ops::DerefMut::deref_mut(&mut app)
        .wait_until(
            "saved guide without the splash",
            crate::isolated::scaled_duration(IMPORT),
            |screen| {
                screen.matches("id:guide-row >> label:Only Alpha") == Ok(true)
                    && screen.matches("id:startup-splash") == Ok(false)
            },
        )
        .unwrap();
    assert_eq!(app.clock().now(), clock);
    app.wait_outside("the full guide read is held", IMPORT, || {
        window.is_entered()
    })
    .unwrap();
    assert!(!iptv_app::player_has_source(0));
}

#[test]
fn the_last_channel_opens_once_before_the_guide() {
    let Some(home) = isolated!() else { return };
    cold_start(home, false);
}

#[test]
fn the_guide_adopts_the_original_early_preparation_before_native_publication() {
    let Some(home) = isolated!() else { return };
    log::set_logger(&OPEN_SESSIONS).expect("this process's only logger");
    log::set_max_level(log::LevelFilter::Info);
    cold_start(home, true);
}

/// Whether a private copy named `name` exists under any document folder.
fn kept_file_exists(playlists: &std::path::Path, name: &str) -> bool {
    std::fs::read_dir(playlists).is_ok_and(|folders| {
        folders
            .flatten()
            .any(|folder| folder.path().join(name).is_file())
    })
}

fn cold_start(home: crate::isolated::Home, hold_preparation: bool) {
    crate::performance::prepare(&home);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let guide_path = home.path().join("guide.xml");
    std::fs::write(&guide_path, guide(now)).unwrap();
    let playlist = format!(
        "#EXTM3U url-tvg=\"{}\"\n\
         #EXTINF:-1 tvg-id=\"one\" group-title=\"News\",Test Channel One\nhttp://stream.example.test/one.m3u8\n\
         #EXTINF:-1 tvg-id=\"two\" group-title=\"News\",Test Channel Two\nhttp://stream.example.test/two.m3u8\n",
        guide_path.display()
    );
    let step = |r: Result<(), String>| r.unwrap_or_else(|e| panic!("{e}"));

    // First run: the playlist is added; nothing plays.
    let mut first = app();
    first.answer_picks_myself();
    step(first.wait_for("id:wizard-welcome"));
    step(first.press("id:wizard-welcome-add"));
    step(first.press("id:wizard-source-type"));
    step(first.wait_for("text:Playlist file"));
    step(first.press("text:Playlist file"));
    step(first.wait_for("text:Choose a file…"));
    // The form focuses its file field by identity. Activate that field through
    // the remote key path, without depending on a newly mounted row's layout.
    step(first.press_key("enter"));
    // The pick request may arrive after press_key's quiet period on a busy
    // runner. Answer the request explicitly once it exists: wait_for only
    // pumps batches and does not run Headless's automatic picker handler.
    step(first.wait_until(
        "the playlist file picker",
        Duration::from_secs(5),
        |screen| !screen.picks().is_empty(),
    ));
    assert_eq!(first.picks().len(), 1, "one activation opens one picker");
    step(first.answer_pick(vec![PickedFile::new(
        "synthetic.m3u",
        "audio/x-mpegurl",
        ImageData::new(playlist.as_bytes().to_vec()),
    )]));
    // The kept copy is written by the store worker in real time. Wait on that
    // durable fact first, so a slow worker and a label that never renders
    // fail with different messages (test-stability category 3).
    let kept = home.data_dir().join("playlists");
    step(first.wait_outside(
        "the picked playlist file is kept",
        nsh_testing::WAIT,
        || kept_file_exists(&kept, "synthetic.m3u"),
    ));
    step(first.wait_for("text:synthetic.m3u"));
    step(first.press("text:Add playlist"));
    step(first.wait_for_import("text:Playlist added"));
    step(first.press("text:Watch"));
    step(first.wait_for_within("text:Now Show", IMPORT));
    drop(first);
    if std::env::var_os("IPTV_PERF_SAMPLE").is_some() {
        let mut settings = iptv_settings::Settings::new();
        settings
            .set("epg.update", iptv_settings::Value::choice("on_request"))
            .unwrap();
        std::fs::write(
            home.data_dir().join("settings.json"),
            settings.to_json_string(),
        )
        .unwrap();
    }

    // Channel two played last.
    let data = home.data_dir();
    let mut store = crate::isolated::open_database(data.join("iptv.sqlite")).unwrap();
    let source = store.sources().unwrap()[0].id;
    let two = store
        .load_channels(source, &ChannelQuery::default())
        .unwrap()
        .into_iter()
        .find(|row| row.name == "Test Channel Two")
        .unwrap();
    if std::env::var_os("IPTV_PERF_SAMPLE").is_some() {
        store
            .set_source_policy(
                source,
                iptv_store_sqlite::SourcePolicy {
                    refresh_on_start: false,
                    ..Default::default()
                },
            )
            .unwrap();
    }
    drop(store);
    std::fs::write(
        data.join(format!("last_channel-{}", source.0)),
        two.channel.id.as_str(),
    )
    .unwrap();

    // Cold start: the shell, never the synthetic guide; channel two opens
    // at once, before the guide is read.
    let opens = iptv_app::player_opens(0);
    let journey = crate::performance::Sample::start("cached-guide", 0);
    OPEN_SESSIONS.0.lock().unwrap().clear();
    let mut app = if hold_preparation {
        Headless::start_controlled(EngineConfig {
            viewport: Size::new(px(1280.0), px(720.0)),
            ..EngineConfig::new(Root::of::<HeldEarlyApp>())
        })
        .unwrap()
    } else {
        app()
    };
    if hold_preparation {
        step(
            app.wait_outside("test root installed the preparation gate", IMPORT, || {
                PREPARATION.lock().unwrap().is_some()
            }),
        );
    }
    let preparation = hold_preparation.then(|| PREPARATION.lock().unwrap().take().unwrap());
    if let Some(preparation) = &preparation {
        step(crate::isolated::wait_outside(
            &mut app,
            "early preparation entered",
            IMPORT,
            || preparation.wait_entered(Duration::ZERO),
        ));
        // Program cells only arrive with the catalog/guide, so this passes
        // the actual adoption boundary while the first request is still held.
        step(app.wait_for_within("text:Now Show", IMPORT));
        step(app.wait_for_within("id:guide-playing-marker", IMPORT));
        assert_eq!(
            iptv_app::player_opens(0),
            opens,
            "preparation remains unpublished"
        );
        assert!(!iptv_app::player_has_source(0));
        preparation.release();
    }
    assert!(
        !app.screen().matches("text:Channel 1").unwrap(),
        "the synthetic guide showed"
    );
    step(app.wait_for_within("text:Test Channel Two", IMPORT));
    step(
        app.wait_outside("the last channel source is published", IMPORT, || {
            iptv_app::player_has_source(0) && iptv_app::player_opens(0) > opens
        }),
    );
    assert_eq!(iptv_app::player_opens(0), opens + 1, "opened once");
    if hold_preparation {
        let sessions = OPEN_SESSIONS.0.lock().unwrap();
        assert_eq!(sessions.len(), 1, "one native publication");
        assert!(
            sessions[0].starts_with("iptv player 0 open: session 1,"),
            "adoption must keep the original health request: {sessions:?}"
        );
    }
    // The first screen shows "Now Show" before the full stored window
    // arrives. Measure through the subsequent schedule adoption.
    step(app.wait_for_within("text:Now Show", IMPORT));
    step(app.wait_outside("stored guide window adopted", IMPORT, || {
        iptv_app::startup::marked("guide window shown")
    }));
    journey.finish(
        "guide-mounted",
        0,
        iptv_app::store_reads(),
        iptv_app::player_opens(0) - opens,
    );
    step(app.back());
    // The guide is already mounted underneath full-screen video.
    step(
        app.wait_until("video returned to the guide preview", IMPORT, |screen| {
            screen.layout_nodes().iter().any(|node| {
                node.test_id.as_deref() == Some("video-player")
                    && node.bounds.size.width.0 > 0.0
                    && node.bounds.size.width.0 < 1280.0
            })
        }),
    );
    step(app.wait_for_within("text:Now Show", IMPORT));
    assert_eq!(
        iptv_app::player_opens(0),
        opens + 1,
        "the guide's arrival opened it again"
    );
}

fn newer_database(home: &crate::isolated::Home) -> (std::path::PathBuf, u32, u32) {
    let dir = home.data_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("iptv.sqlite");
    let supported = iptv_store_sqlite::SCHEMA_VERSION;
    let found = supported + 1;
    iptv_store_sqlite::Store::open_in_memory()
        .unwrap()
        .snapshot_to(&path)
        .unwrap();
    let database = rusqlite::Connection::open(&path).unwrap();
    database
        .execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, 'future', 0)",
            [found],
        )
        .unwrap();
    drop(database);
    (path, supported, found)
}

#[test]
fn a_newer_database_shows_recovery_details_instead_of_the_first_run_wizard() {
    let Some(home) = isolated!() else { return };
    let (path, supported, found) = newer_database(&home);
    let mut app = app();
    app.wait_for("id:store-startup-failure").unwrap();
    app.wait_for("text:Update Patina to open your library")
        .unwrap();
    let handed = app
        .back()
        .expect_err("startup recovery without details leaves Back to the platform");
    assert!(handed.contains("nothing to go back from"), "{handed}");
    assert!(!app.screen().matches("id:store-recovery-details").unwrap());
    assert!(!app.screen().matches("id:store-recovery-retry").unwrap());
    app.press_key("enter").unwrap();
    app.wait_for(&format!(
        "text:Database schema version {found} is newer than this build supports ({supported})."
    ))
    .unwrap();
    assert!(app.screen().shows(&path.to_string_lossy()));
    app.wait_for(
        "text:Install the same version you last used, or a newer one, then reopen Patina.",
    )
    .unwrap();
    app.back().unwrap();
    assert!(!app.screen().matches("id:store-recovery-details").unwrap());
    let handed = app
        .back()
        .expect_err("after closing recovery details, Back is the platform's again");
    assert!(handed.contains("nothing to go back from"), "{handed}");
    app.press_remote(nsh_tv::RemoteKey::Menu).unwrap();
    app.run_for(Duration::from_secs(3)).unwrap();
    let screen = app.screen();
    assert!(screen.matches("id:store-startup-failure").unwrap());
    assert!(!screen.shows("Set up your library"));
    assert!(!screen.matches("id:wizard-source-picker").unwrap());
}

#[test]
fn a_host_that_asks_before_leaving_confirms_recovery_after_details_close() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static LEFT: AtomicUsize = AtomicUsize::new(0);
    let Some(home) = isolated!() else { return };
    newer_database(&home);
    iptv_app::confirm_leaving(|| {
        LEFT.fetch_add(1, Ordering::SeqCst);
    });
    let mut config = EngineConfig {
        viewport: Size::new(px(1920.0), px(1080.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    config.environment.idiom = nsh_core::platform::Idiom::Tv;
    let mut app = Headless::start_controlled(config).unwrap();
    app.wait_for("id:store-startup-failure").unwrap();
    app.back().unwrap();
    app.wait_for("id:leave-panel >> text:Close Patina?")
        .unwrap();
    app.press_key("enter").unwrap(); // Default No keeps recovery open.
    app.wait_for_gone("id:leave-panel", Duration::from_secs(2))
        .unwrap();
    assert_eq!(LEFT.load(Ordering::SeqCst), 0);
    app.press("text:Show details").unwrap();
    app.wait_for("id:store-recovery-details").unwrap();
    app.back().unwrap();
    assert!(!app.screen().matches("id:store-recovery-details").unwrap());
    assert!(!app.screen().matches("id:leave-panel").unwrap());
    app.back().unwrap();
    app.wait_for("id:leave-panel >> text:Close Patina?")
        .unwrap();
    app.press_key("right").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for_gone("id:leave-panel", Duration::from_secs(2))
        .unwrap();
    assert_eq!(LEFT.load(Ordering::SeqCst), 1);
}
