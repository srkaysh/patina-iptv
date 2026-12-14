//! Actual Settings -> HTTP discovery -> inline release notes, cancellation and retry.
//! The only network endpoint is a generated loopback GitHub API fixture.
use super::personalization::{self, step};
use crate::AppHeadlessExt;
use iptv_settings::{Settings, Value};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

struct Response {
    status: Option<u16>,
    body: String,
    held: bool,
    requests: usize,
}
pub(super) struct Api {
    state: Arc<Mutex<Response>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Api {
    pub(super) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        // SAFETY: isolated! gives this scenario a fresh process. No app or
        // fixture worker has started; the environment stays fixed thereafter.
        unsafe {
            std::env::set_var(
                "IPTV_TEST_UPDATE_API",
                format!("http://{}/releases", listener.local_addr().unwrap()),
            );
            // These scenarios exercise the GitHub release check, which the
            // app uses while it embeds no manifest key. With the committed
            // keys it would read the real releases/latest update.json instead.
            std::env::set_var("IPTV_TEST_UPDATE_KEYS", "");
        }
        let state = Arc::new(Mutex::new(Response {
            status: Some(200),
            body: release("9.8.7", true),
            held: true,
            requests: 0,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let work = Arc::clone(&state);
        let stopped = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(error) => panic!("fixture accept: {error}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let headers = read_headers(&mut stream).to_lowercase();
                assert!(headers.starts_with("get /releases?"));
                assert!(!headers.contains("authorization:"));
                assert!(!headers.contains("cookie:"));
                assert!(headers.contains("user-agent: patina"));
                work.lock().unwrap().requests += 1;
                while work.lock().unwrap().held && !stopped.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(5));
                }
                if stopped.load(Ordering::Acquire) {
                    break;
                }
                let state = work.lock().unwrap();
                let Some(status) = state.status else {
                    continue;
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status,
                    state.body.len(),
                    state.body
                );
            }
        });
        Self {
            state,
            stop,
            thread: Some(thread),
        }
    }
    pub(super) fn serve(&self, status: u16, body: String) {
        let mut state = self.state.lock().unwrap();
        state.status = Some(status);
        state.body = body;
        state.held = false;
    }
    fn disconnect(&self) {
        let mut state = self.state.lock().unwrap();
        state.status = None;
        state.held = false;
    }
    pub(super) fn requests(&self) -> usize {
        self.state.lock().unwrap().requests
    }
    fn hold(&self) {
        self.state.lock().unwrap().held = true;
    }
}

fn read_headers(stream: &mut impl Read) -> String {
    let mut headers = Vec::new();
    let mut chunk = [0; 1024];
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !headers.windows(4).any(|part| part == b"\r\n\r\n") {
        let count = stream
            .read(&mut chunk)
            .expect("complete request headers before deadline");
        assert!(
            std::time::Instant::now() < deadline,
            "request headers exceeded deadline"
        );
        assert_ne!(count, 0, "request ended before complete headers");
        headers.extend_from_slice(&chunk[..count]);
        assert!(
            headers.len() <= 16 * 1024,
            "request headers exceed fixture limit"
        );
    }
    String::from_utf8(headers).expect("UTF-8 fixture headers")
}

#[test]
fn fixture_checks_headers_that_arrive_in_separate_reads() {
    struct Chunks(std::collections::VecDeque<&'static [u8]>);
    impl Read for Chunks {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            let chunk = self.0.pop_front().unwrap_or_default();
            bytes[..chunk.len()].copy_from_slice(chunk);
            Ok(chunk.len())
        }
    }
    let mut chunks = Chunks(
        [
            b"GET /releases?per_page=100 HTTP/1.1\r\n".as_slice(),
            b"User-Agent: Patina\r\n".as_slice(),
            b"Authorization: synthetic\r\nCookie: synthetic\r\n\r\n".as_slice(),
        ]
        .into(),
    );
    let headers = read_headers(&mut chunks);
    assert!(headers.contains("User-Agent: Patina"));
    assert!(headers.contains("Authorization: synthetic"));
    assert!(headers.contains("Cookie: synthetic"));
}
impl Drop for Api {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.thread.take().unwrap().join().unwrap();
    }
}
fn release_suffix() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos-arm64.dmg"
    } else if cfg!(windows) {
        "windows-x86_64-setup.exe"
    } else {
        "linux-x86_64.AppImage"
    }
}

/// What Yes on the update notice opens in the scenarios: the platform's
/// package on macOS and Windows. A Linux build names its package format
/// beside its executable (`patina-package`), which a test build lacks, so
/// no package matches and Yes opens the release page instead.
fn yes_opens(version: &str) -> String {
    if cfg!(target_os = "linux") {
        format!("https://github.com/teng-lin/patina-iptv/releases/tag/v{version}")
    } else {
        release_download_url(version)
    }
}

fn release_download_url(version: &str) -> String {
    let suffix = release_suffix();
    format!(
        "https://github.com/teng-lin/patina-iptv/releases/download/v{version}/Patina-{version}-{suffix}"
    )
}

pub(super) fn release(version: &str, assets: bool) -> String {
    release_for_suffix(version, assets, release_suffix())
}

fn release_for_suffix(version: &str, assets: bool, suffix: &str) -> String {
    let name = format!("Patina-{version}-{suffix}");
    serde_json::json!([{"tag_name":format!("v{version}"),"draft":false,"prerelease":version.contains('-'),
        "html_url":format!("https://github.com/teng-lin/patina-iptv/releases/tag/v{version}"),
        "body":"Generated release notes\n\nA generated playback correction.\nThe complete ending of the notes.",
        "published_at":"2026-11-27T12:00:00Z",
        "assets":if assets {vec![serde_json::json!({"name":name,"size":9,"browser_download_url":format!("https://github.com/teng-lin/patina-iptv/releases/download/v{version}/{name}")})]} else {vec![]}
    }]).to_string()
}

fn about(app: &mut super::Headless) {
    step(app.open_guide_groups());
    step(app.press("id:navigation-rail >> role:tab[Settings]"));
    step(app.press("id:settings-content >> text:About >> nth=0"));
    step(app.press("id:settings-content >> text:Check for updates"));
    step(app.wait_for("id:app-update-panel"));
}
fn refresh(app: &mut super::Headless) {
    // Retained release notes can be visible during an earlier check. Wait for
    // that operation to finish before asking the enabled control to retry.
    step(app.wait_for_gone(
        "id:app-update-panel >> text:Checking…",
        Duration::from_secs(10),
    ));
    step(app.press("id:app-update-panel >> text:Check for updates"));
}

#[test]
fn a_held_release_check_disables_cached_downloads_and_keeps_remote_focus_on_enabled_actions() {
    let Some(home) = isolated!() else { return };
    let api = Api::start();
    api.serve(200, release("9.8.7", true));
    let mut settings = Settings::new();
    settings
        .set("general.app_update_frequency", Value::choice("never"))
        .unwrap();
    let mut fixture = personalization::launch(home, settings, |_| {}, |_| {});
    let app = &mut fixture.app;
    about(app);
    step(app.wait_for("id:app-update-panel >> text:/Latest version: 9.8.7/"));
    step(
        app.wait_for("id:app-update-panel >> text:/Update available|A newer version is available/"),
    );
    let requests = api.requests();
    api.hold();
    refresh(app);
    step(
        app.wait_outside("manual HTTP check is held", Duration::from_secs(10), || {
            api.requests() > requests
        }),
    );
    step(app.wait_for("id:app-update-panel >> text:Checking…"));
    step(app.wait_for("id:app-update-panel >> text:/Latest version: 9.8.7/"));
    for label in [
        "Download package",
        "Release notes and downloads",
        "Download and update",
    ] {
        let selector = format!("id:app-update-panel >> text:{label}");
        if app.screen().matches(&selector).unwrap() {
            let error = app.press_now(&selector).unwrap_err();
            assert!(error.contains("disabled"), "{error}");
        }
    }
    assert!(app.screen().opened_urls().is_empty());
    step(app.press_key("right"));
    let focused = nsh_core::Color((iptv_app::theme::FOCUSED_TEXT << 8) | 0xff);
    let later = "id:app-update-panel >> text:Later";
    assert_eq!(app.screen().span_style(later).unwrap().color, focused);
    // Left visits Skip and Right returns to Later; disabled Check/Download
    // controls never take remote focus while the cached version is stale.
    step(app.press_key("left"));
    assert_eq!(
        app.screen()
            .span_style("id:app-update-panel >> text:Skip this version")
            .unwrap()
            .color,
        focused
    );
    step(app.press_key("right"));
    assert_eq!(app.screen().span_style(later).unwrap().color, focused);
    api.serve(200, release("9.8.8", true));
    step(app.wait_for("id:app-update-panel >> text:/Latest version: 9.8.8/"));
    step(
        app.wait_for("id:app-update-panel >> text:/Update available|A newer version is available/"),
    );
    assert_eq!(app.screen().span_style(later).unwrap().color, focused);
    assert!(
        app.screen().opened_urls().is_empty(),
        "no old-version download was accepted"
    );
    for _ in 0..4 {
        step(app.press_key("left"));
    }
    assert_eq!(
        app.screen()
            .span_style("id:app-update-panel >> text:Check for updates")
            .unwrap()
            .color,
        focused
    );
}

fn android_distribution(app: &mut super::Headless, data: serde_json::Value) {
    app.engine().control().dispatch_event(
        super::device_signals::node(app, "device-signals"),
        nsh_core::EventKind::NativeEvent,
        nsh_core::EventPayload::Native {
            name: "device".into(),
            data,
        },
    );
    app.settle();
    step(app.wait(Duration::ZERO));
}

#[test]
fn delayed_android_distribution_does_not_cache_the_wrong_package_channel() {
    fn here() {}
    let Some(home) = super::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", "android"),
        ],
    ) else {
        return;
    };
    let api = Api::start();
    api.serve(
        200,
        release_for_suffix("9.8.7", true, "android-tablet-tv.apk"),
    );
    let mut settings = Settings::new();
    settings
        .set("general.app_update_frequency", Value::choice("never"))
        .unwrap();
    let mut fixture = personalization::launch(home, settings, |_| {}, |_| {});
    let app = &mut fixture.app;
    super::device_signals::report(app, "tv", false, true);
    step(app.wait_until(
        "tv device signal applied",
        Duration::from_secs(5),
        |screen| screen.texts().contains(&"tv expanded dpad"),
    ));
    about(app);
    step(app.wait_for("id:app-update-panel >> text:Checking…"));
    step(app.wait(Duration::from_millis(250)));
    assert_eq!(api.requests(), 0, "unknown is not a store distribution");
    android_distribution(app, serde_json::json!({"directApk":true}));
    step(app.wait(Duration::from_millis(250)));
    assert!(
        app.screen()
            .matches("id:app-update-panel >> text:Checking…")
            .unwrap(),
        "incomplete direct package metadata keeps waiting"
    );
    assert_eq!(
        api.requests(),
        0,
        "direct package identity is still incomplete"
    );
    android_distribution(
        app,
        serde_json::json!({"directApk":true,"versionCode":42,"androidApi":36}),
    );
    step(app.wait_for("id:app-update-panel >> text:Update available"));
    assert_eq!(
        api.requests(),
        1,
        "the waiting manual request resumes even with Never selected"
    );
    step(app.wait_for("id:app-update-panel >> text:Download package"));
    assert!(!app.screen().matches("text:Patina is up to date.").unwrap());
}

#[test]
fn android_store_report_releases_startup_check_without_offering_a_direct_apk() {
    fn here() {}
    let Some(home) = super::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", "android"),
        ],
    ) else {
        return;
    };
    let api = Api::start();
    api.serve(
        200,
        release_for_suffix("9.8.7", true, "android-tablet-tv.apk"),
    );
    let mut fixture = personalization::launch(home, Settings::new(), |_| {}, |_| {});
    let app = &mut fixture.app;
    super::device_signals::report(app, "tv", false, true);
    step(app.wait_until(
        "tv device signal applied",
        Duration::from_secs(5),
        |screen| screen.texts().contains(&"tv expanded dpad"),
    ));
    step(app.wait(Duration::from_millis(250)));
    assert_eq!(
        api.requests(),
        0,
        "startup waits for an explicit channel report"
    );
    android_distribution(app, serde_json::json!({"directApk":false}));
    step(app.wait_for("id:app-update-notice"));
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:app-update-notice", Duration::from_secs(5)));
    step(app.wait_until(
        "store update opens release notes instead of direct APK",
        Duration::from_secs(5),
        |screen| {
            screen.opened_urls() == ["https://github.com/teng-lin/patina-iptv/releases/tag/v9.8.7"]
        },
    ));
    assert_eq!(api.requests(), 1);
    about(app);
    step(app.wait_for("id:app-update-panel >> text:A newer version is available, but there is no compatible package for this installation."));
    assert!(
        !app.screen()
            .matches("id:app-update-panel >> text:Download package")
            .unwrap()
    );
}

#[test]
fn android_tv_launch_notice_waits_for_the_settings_overlay_to_close() {
    fn here() {}
    let Some(home) = super::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", "android"),
        ],
    ) else {
        return;
    };
    let api = Api::start();
    let mut fixture = personalization::launch(home, Settings::new(), |_| {}, |_| {});
    let app = &mut fixture.app;
    super::device_signals::report(app, "tv", false, true);
    step(app.open_guide_groups());
    step(app.press("id:navigation-rail >> role:tab[Settings]"));
    step(app.wait_for("id:settings-screen"));

    assert_eq!(
        api.requests(),
        0,
        "launch waits for Android package metadata"
    );
    android_distribution(
        app,
        serde_json::json!({"directApk":true,"versionCode":42,"androidApi":36}),
    );
    step(
        app.wait_outside("automatic update request", Duration::from_secs(10), || {
            api.requests() == 1
        }),
    );
    api.serve(
        200,
        release_for_suffix("9.8.7", true, "android-tablet-tv.apk"),
    );
    let schedule = iptv_runtime::backup::sibling(fixture.path.parent().unwrap(), "app-update")
        .join("schedule.json");
    step(app.wait_outside(
        "startup discovery persisted the deferred release",
        Duration::from_secs(10),
        || {
            std::fs::read(&schedule)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .is_some_and(|state| state["pending_version"] == "9.8.7")
        },
    ));
    assert!(!app.screen().matches("id:app-update-notice").unwrap());

    step(app.press_key("backspace"));
    step(app.wait_for_gone("id:settings-screen", Duration::from_secs(5)));
    step(app.wait_for("id:app-update-notice"));
    step(app.press_key("right"));
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:app-update-notice", Duration::from_secs(5)));
    assert_eq!(api.requests(), 1, "no second discovery is needed");
}

#[test]
fn actual_about_check_shows_notes_retains_result_and_recovers_from_failed_check() {
    let Some(home) = isolated!() else {
        return;
    };
    let api = Api::start();
    let mut settings = Settings::new();
    settings
        .set("general.app_update_frequency", Value::choice("never"))
        .unwrap();
    if env!("CARGO_PKG_VERSION").contains('-') {
        settings
            .set("general.app_update_channel", Value::choice("beta"))
            .unwrap();
    }
    let mut fixture = personalization::launch(home, settings, |_| {}, |_| {});
    let app = &mut fixture.app;
    about(app);
    step(app.wait_outside(
        "update HTTP request started",
        Duration::from_secs(10),
        || api.requests() > 0,
    ));
    step(app.wait_for("id:app-update-panel >> text:Checking…"));
    step(app.press("id:app-update-panel >> text:Later"));
    step(app.wait_for_gone("id:app-update-panel", Duration::from_secs(5)));
    api.serve(200, release("9.8.7", true));
    // Reopening joins or refreshes the owner's operation, rather than losing it
    // when the first update screen was dismissed.
    step(app.press("id:settings-content >> text:Check for updates"));
    step(app.wait_for("id:app-update-notes >> text:/The complete ending of the notes/"));
    step(app.wait_for(&format!(
        "text:/Installed version: {}/",
        env!("CARGO_PKG_VERSION")
    )));
    step(app.wait_for("text:/Latest version: 9.8.7/"));
    step(app.press("id:app-update-panel >> text:Skip this version"));
    step(app.wait_for_gone("id:app-update-panel", Duration::from_secs(5)));
    let schedule = iptv_runtime::backup::sibling(fixture.path.parent().unwrap(), "app-update")
        .join("schedule.json");
    step(app.wait_outside(
        "skipped version reaches the durable update schedule",
        Duration::from_secs(10),
        || {
            std::fs::read(&schedule)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .is_some_and(|state| state["skipped_version"] == "9.8.7")
        },
    ));
    step(app.press("id:settings-content >> text:Check for updates"));
    step(app.wait_for("text:/Latest version: 9.8.7/"));
    api.serve(503, "{}".into());
    refresh(app);
    step(app.wait_for("text:Update check failed. Try again."));
    assert!(!app.screen().matches("text:Patina is up to date.").unwrap());
    api.serve(200, release(env!("CARGO_PKG_VERSION"), true));
    refresh(app);
    step(app.wait_for("text:Patina is up to date."));
    assert!(!app.screen().matches("text:Skip this version").unwrap());
    // With no update, Right goes directly to the visible Later control.
    step(app.press_key("right"));
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:app-update-panel", Duration::from_secs(5)));
    assert!(api.requests() >= 3);
}

#[test]
fn newer_release_without_matching_package_is_not_reported_as_up_to_date() {
    let Some(home) = isolated!() else {
        return;
    };
    let api = Api::start();
    api.serve(200, release("9.8.7", false));
    let mut settings = Settings::new();
    settings
        .set("general.app_update_frequency", Value::choice("never"))
        .unwrap();
    let mut fixture = personalization::launch(home, settings, |_| {}, |_| {});
    let app = &mut fixture.app;
    about(app);
    step(app.wait_for("text:A newer version is available, but there is no compatible package for this installation."));
    step(app.wait_for("id:app-update-notes >> text:/The complete ending of the notes/"));
    assert!(!app.screen().matches("text:Patina is up to date.").unwrap());
}

/// The launch notice uses the saved palette and sits at the bottom center
/// across form factors. The palette test in `theme.rs` checks edge contrast.
#[test]
fn the_launch_notice_uses_the_saved_palette_and_sits_at_the_bottom_center() {
    use iptv_app::theme::{ACCENTS, BACKGROUNDS, Theme};
    use nsh_core::platform::Idiom;
    use nsh_core::prelude::{Size, px};
    let Some(home) = isolated!() else { return };
    let api = Api::start();
    api.serve(200, release("9.8.7", true));
    let mut settings = Settings::new();
    settings
        .set("appearance.accent", Value::color("red"))
        .unwrap();
    settings
        .set("appearance.background", Value::color("gray"))
        .unwrap();
    let theme = Theme {
        accent: *ACCENTS.iter().find(|a| a.name == "Red").unwrap(),
        background: *BACKGROUNDS.iter().find(|b| b.name == "Gray").unwrap(),
    };
    let mut fixture = personalization::launch(home, settings, |_| {}, |_| {});
    let app = &mut fixture.app;
    step(app.wait_for("id:app-update-notice"));
    let surface = theme.notice().surface;
    let sizes = [
        (1920.0, 1080.0, Idiom::Desktop, false),
        (1920.0, 1080.0, Idiom::Desktop, true),
        (960.0, 540.0, Idiom::Tv, false),
        (360.0, 740.0, Idiom::Phone, false),
    ];
    for (width, height, idiom, rtl) in sizes {
        let safe = nsh_core::EdgeInsets {
            top: px(44.0),
            right: px(32.0),
            bottom: px(34.0),
            left: px(16.0),
        };
        step(app.set_environment("the screen", move |env| {
            env.idiom = idiom;
            env.rtl = rtl;
            env.safe_area = safe;
        }));
        step(app.set_viewport(Size::new(px(width), px(height))));
        let safe_center = safe.left.0 + (width - safe.left.0 - safe.right.0) / 2.0;
        step(app.wait_until(
            &format!("notice positioned in safe area ({idiom:?} rtl={rtl})"),
            Duration::from_secs(5),
            |screen| {
                screen
                    .layout_nodes()
                    .iter()
                    .find(|n| n.test_id.as_deref() == Some("app-update-notice"))
                    .is_some_and(|n| {
                        let notice = n.bounds;
                        let bottom_inset =
                            height - safe.bottom.0 - (notice.origin.y.0 + notice.size.height.0);
                        (notice.origin.x.0 + notice.size.width.0 / 2.0 - safe_center).abs() <= 1.5
                            && (10.0..=30.0).contains(&bottom_inset)
                            && notice.origin.x.0 >= safe.left.0 - 1.0
                            && notice.origin.x.0 + notice.size.width.0 <= width - safe.right.0 + 1.0
                    })
            },
        ));
        let screen = app.screen();
        assert_eq!(
            screen
                .view_style("id:app-update-notice")
                .unwrap()
                .and_then(|style| style.background_color),
            Some((surface << 8) | 0xff)
        );
        assert_ne!(surface, theme.background.panel, "not the guide cells' tone");
        let nodes = screen.layout_nodes();
        let bounds = |id: &str| {
            nodes
                .iter()
                .find(|n| n.test_id.as_deref() == Some(id))
                .unwrap()
                .bounds
        };
        let notice = bounds("app-update-notice");
        assert!(
            (notice.origin.x.0 + notice.size.width.0 / 2.0 - safe_center).abs() <= 1.5,
            "{idiom:?} rtl={rtl}: {notice:?}"
        );
        let bottom_inset = height - safe.bottom.0 - (notice.origin.y.0 + notice.size.height.0);
        assert!(
            (10.0..=30.0).contains(&bottom_inset),
            "{idiom:?} rtl={rtl}: {notice:?}"
        );
        assert!(
            notice.origin.x.0 >= safe.left.0 - 1.0
                && notice.origin.x.0 + notice.size.width.0 <= width - safe.right.0 + 1.0,
            "{idiom:?} rtl={rtl}: {notice:?}"
        );
    }
}

#[test]
fn default_launch_notice_yes_triggers_update_and_about_hides_frequency_picker() {
    let Some(home) = isolated!() else { return };
    let api = Api::start();
    api.serve(200, release("9.8.7", true));
    let mut fixture = personalization::launch(home, Settings::new(), |_| {}, |_| {});
    let app = &mut fixture.app;
    step(app.wait_for(
        "id:app-update-notice >> text:A new version of Patina is available. Update now?",
    ));
    let focused = nsh_core::Color((iptv_app::theme::FOCUSED_TEXT << 8) | 0xff);
    // Physical left/right and up/down must route through the notice's input
    // context between Yes and No.
    step(app.press_key("right"));
    assert_eq!(
        app.screen()
            .span_style("id:app-update-notice >> text:No")
            .unwrap()
            .color,
        focused,
        "Right reaches the visible No action"
    );
    step(app.press_key("left"));
    assert_eq!(
        app.screen()
            .span_style("id:app-update-notice >> text:Yes")
            .unwrap()
            .color,
        focused,
        "Left returns to Yes"
    );
    step(app.press_key("down"));
    assert_eq!(
        app.screen()
            .span_style("id:app-update-notice >> text:No")
            .unwrap()
            .color,
        focused,
        "Down reaches No"
    );
    step(app.press_key("up"));
    assert_eq!(
        app.screen()
            .span_style("id:app-update-notice >> text:Yes")
            .unwrap()
            .color,
        focused,
        "Up returns to Yes"
    );
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:app-update-notice", Duration::from_secs(5)));
    assert!(
        !app.screen().matches("id:app-update-panel").unwrap(),
        "Yes invokes the update action directly without opening the full panel"
    );
    let expected_url = yes_opens("9.8.7");
    step(app.wait_until(
        "Yes opens the package download or, without one, the release page",
        Duration::from_secs(5),
        |screen| screen.opened_urls() == [expected_url.as_str()],
    ));
    // Settings -> About still exposes Check for updates and no longer shows
    // the update-frequency picker.
    step(app.open_guide_groups());
    step(app.press("id:navigation-rail >> role:tab[Settings]"));
    step(app.press("id:settings-content >> text:About >> nth=0"));
    step(app.wait_for("id:settings-content >> text:Check for updates"));
    assert!(
        !app.screen()
            .matches("id:settings-content >> text:Automatically check for app updates")
            .unwrap(),
        "frequency picker is removed from Settings -> About"
    );
    step(app.press("id:settings-content >> text:Check for updates"));
    step(app.wait_for("id:app-update-panel"));
    step(app.wait_for("id:app-update-notes >> text:/The complete ending of the notes/"));
}

#[test]
fn default_launch_notice_physical_right_selects_no_without_opening_or_downloading() {
    let Some(home) = isolated!() else { return };
    let api = Api::start();
    api.serve(200, release("9.8.7", true));
    let mut fixture = personalization::launch(home, Settings::new(), |_| {}, |_| {});
    let app = &mut fixture.app;
    step(app.wait_for("id:app-update-notice"));
    step(app.press_key("right"));
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:app-update-notice", Duration::from_secs(5)));
    assert!(
        !app.screen().matches("id:app-update-panel").unwrap(),
        "No dismisses rather than opening the update panel"
    );
    assert!(
        app.screen().opened_urls().is_empty(),
        "No never opens a browser or starts a download"
    );
}

#[test]
fn closing_a_joined_manual_check_keeps_the_unseen_result_and_notice_remote_focus() {
    let Some(home) = isolated!() else { return };
    let api = Api::start();
    let mut fixture = personalization::launch(home, Settings::new(), |_| {}, |_| {});
    let app = &mut fixture.app;
    about(app);
    step(app.wait_for("id:app-update-panel >> text:Checking…"));
    step(app.press_key("enter"));
    api.serve(200, release("9.8.7", true));
    for _ in 0..6 {
        if !app.screen().matches("id:settings-screen").unwrap() {
            break;
        }
        step(app.back());
    }
    step(app.wait_for("id:app-update-notice"));
    assert_eq!(
        api.requests(),
        1,
        "opening during the scheduled fetch joins it"
    );
    let focused = nsh_core::Color((iptv_app::theme::FOCUSED_TEXT << 8) | 0xff);
    assert_eq!(
        app.screen()
            .span_style("id:app-update-notice >> text:Yes")
            .unwrap()
            .color,
        focused
    );
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:app-update-notice", Duration::from_secs(5)));
    let expected_url = yes_opens("9.8.7");
    step(app.wait_until(
        "Yes starts the update action after returning from the joined check",
        Duration::from_secs(5),
        |screen| screen.opened_urls() == [expected_url.as_str()],
    ));
}

#[test]
fn compact_large_text_update_panel_keeps_actions_reachable_and_notes_scrollable() {
    use nsh_core::{ApproxTextEngine, Size, TextAlign, TextEngine, platform::Idiom, prelude::px};
    let Some(home) = isolated!() else { return };
    let api = Api::start();
    let mut published: serde_json::Value = serde_json::from_str(&release("9.8.7", true)).unwrap();
    published[0]["body"] = serde_json::json!(format!(
        "Beginning of generated release notes.\n{}\nComplete ending of generated release notes.",
        (0..40)
            .map(|line| format!(
                "Generated change {line}: preserve playback and existing library data.\n"
            ))
            .collect::<String>()
    ));
    api.serve(200, published.to_string());
    let mut settings = Settings::new();
    settings
        .set("general.app_update_frequency", Value::choice("never"))
        .unwrap();
    settings
        .set("appearance.font_size", Value::choice("extra_large"))
        .unwrap();
    let mut fixture = personalization::launch(home, settings, |_| {}, |_| {});
    let app = &mut fixture.app;
    about(app);
    step(app.wait_for("text:/Latest version: 9.8.7/"));
    step(app.wait_for("id:app-update-notes >> text:/Beginning of generated release notes/"));
    let check_sizes = |app: &mut super::Headless| {
        for (width, height, idiom) in [
            (960.0, 540.0, Idiom::Tv),
            (915.0, 412.0, Idiom::Phone),
            (360.0, 740.0, Idiom::Phone),
        ] {
            step(app.set_environment("large system text", move |env| {
                env.idiom = idiom;
                env.font_scale = 1.3;
            }));
            step(app.set_viewport(Size::new(px(width), px(height))));
            step(app.press_key("left"));
            let nodes = app.screen().layout_nodes();
            let bounds = |selector: &str| {
                let id = app.screen().id(selector).unwrap();
                nodes.iter().find(|node| node.id == id).unwrap().bounds
            };
            let notes = bounds("id:app-update-notes");
            let text_layout = |prefix: &str| {
                nodes
                    .iter()
                    .filter_map(|node| node.text.as_ref())
                    .find(|text| text.text.text.starts_with(prefix))
                    .unwrap()
            };
            let details = text_layout("Installed version:");
            let heading = text_layout("Release notes");
            let text = text_layout("Beginning of generated release notes");
            let status = nodes
                .iter()
                .find(|node| node.test_id.as_deref() == Some("app-update-status"))
                .and_then(|node| node.text.as_ref())
                .unwrap();
            assert!(
                heading.text.spans[0].style.font_size.0 > status.text.spans[0].style.font_size.0
            );
            for block in [details, heading, text] {
                assert_eq!(block.text.align, TextAlign::Left);
            }
            let body_size = details.text.spans[0].style.font_size.0;
            let space_above = heading.content.origin.y.0
                - (details.content.origin.y.0 + details.content.size.height.0);
            assert!(
                space_above >= body_size,
                "{width}x{height} large text: release notes need a blank line above the heading"
            );
            let mut one_line = (*text.text).clone();
            one_line.text = "Generated change".into();
            one_line.spans.truncate(1);
            one_line.spans[0].end = one_line.text.len() as u32;
            let engine = ApproxTextEngine;
            let line_height = engine.measure(&engine.prepare(&one_line), None).height.0;
            assert_eq!(
                app.screen()
                    .matches("id:app-update-panel >> role:button[Close]")
                    .unwrap(),
                idiom != Idiom::Tv,
            );
            let mut actions = vec!["Check for updates", "Skip this version", "Later"];
            if idiom != Idiom::Tv {
                actions.push("Close");
            }
            for offered in [
                "Download package",
                "Download and update",
                "Release notes and downloads",
            ] {
                if app
                    .screen()
                    .matches(&format!("id:app-update-panel >> role:button[{offered}]"))
                    .unwrap()
                {
                    actions.push(offered);
                }
            }
            for action in actions {
                let control = bounds(&format!("id:app-update-panel >> role:button[{action}]"));
                assert!(
                    control.origin.x.0 >= 0.0
                        && control.origin.y.0 >= 0.0
                        && control.origin.x.0 + control.size.width.0 <= width + 1.0
                        && control.origin.y.0 + control.size.height.0 <= height + 1.0,
                    "{width}x{height} large text: {action} must remain inside the viewport; control={control:?}, notes={notes:?}"
                );
            }
            assert!(
                notes.size.height.0 >= line_height,
                "{width}x{height} large text: release notes need at least one readable line; notes={notes:?}, line_height={line_height}"
            );
            let start = text.content.origin.y.0;
            step(app.press_key("down"));
            step(app.wait_until(
                "remote scroll moves release notes",
                Duration::from_secs(5),
                |screen| {
                    screen
                        .layout_nodes()
                        .iter()
                        .filter_map(|node| node.text.as_ref())
                        .find(|text| {
                            text.text
                                .text
                                .starts_with("Beginning of generated release notes")
                        })
                        .is_some_and(|text| text.content.origin.y.0 < start)
                },
            ));
        }
    };
    check_sizes(app);
    // The missing-package status is longer and wraps even on a wide phone.
    // Exercise the same worst case on macOS as on a development Linux build.
    published[0]["assets"] = serde_json::json!([]);
    api.serve(200, published.to_string());
    refresh(app);
    step(app.wait_for("id:app-update-panel >> text:A newer version is available, but there is no compatible package for this installation."));
    check_sizes(app);
    // Up/down scroll the notes without moving the action focus; Right selects
    // the offered update, Skip, then Later. Select must dismiss this panel.
    let has_manual = app
        .screen()
        .matches("id:app-update-panel >> text:Download package")
        .unwrap()
        && app
            .screen()
            .matches("id:app-update-panel >> text:Download and update")
            .unwrap();
    for _ in 0..if has_manual { 4 } else { 3 } {
        step(app.press_key("right"));
    }
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:app-update-panel", Duration::from_secs(5)));
    assert!(
        app.screen().opened_urls().is_empty(),
        "remote dismissal does not activate a download"
    );
}

#[test]
fn closing_a_manual_check_before_android_metadata_does_not_discard_it_under_never() {
    fn here() {}
    let Some(home) = super::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", "android"),
        ],
    ) else {
        return;
    };
    let api = Api::start();
    api.serve(
        200,
        release_for_suffix("9.8.7", true, "android-tablet-tv.apk"),
    );
    let mut settings = Settings::new();
    settings
        .set("general.app_update_frequency", Value::choice("never"))
        .unwrap();
    let mut fixture = personalization::launch(home, settings, |_| {}, |_| {});
    let app = &mut fixture.app;
    super::device_signals::report(app, "tv", false, true);
    step(app.wait_until(
        "tv device signal applied",
        Duration::from_secs(5),
        |screen| screen.texts().contains(&"tv expanded dpad"),
    ));
    about(app);
    step(app.wait_for("id:app-update-panel >> text:Checking…"));
    step(app.press("id:app-update-panel >> text:Later"));
    step(app.wait_for_gone("id:app-update-panel", Duration::from_secs(5)));
    assert_eq!(api.requests(), 0);
    android_distribution(
        app,
        serde_json::json!({"directApk":true,"versionCode":42,"androidApi":36}),
    );
    for _ in 0..6 {
        if !app.screen().matches("id:settings-screen").unwrap() {
            break;
        }
        step(app.back());
    }
    step(app.wait_for("id:app-update-notice"));
    assert_eq!(
        api.requests(),
        1,
        "the accepted manual request survives closing the waiting panel"
    );
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:app-update-notice", Duration::from_secs(5)));
    step(app.wait_until(
        "Yes opens the direct APK download URL",
        Duration::from_secs(5),
        |screen| {
            screen.opened_urls()
                == ["https://github.com/teng-lin/patina-iptv/releases/download/v9.8.7/Patina-9.8.7-android-tablet-tv.apk"]
        },
    ));
}

#[test]
fn first_discovery_failure_keeps_the_public_releases_browser_route() {
    let Some(home) = isolated!() else { return };
    let api = Api::start();
    api.serve(503, "{}".into());
    let mut settings = Settings::new();
    settings
        .set("general.app_update_frequency", Value::choice("never"))
        .unwrap();
    let mut fixture = personalization::launch(home, settings, |_| {}, |_| {});
    let app = &mut fixture.app;
    about(app);
    step(app.wait_for("id:app-update-panel >> text:Update check failed. Try again."));
    step(app.press("id:app-update-panel >> text:Release notes and downloads"));
    assert_eq!(
        app.screen().opened_urls(),
        ["https://github.com/teng-lin/patina-iptv/releases"]
    );
}

#[test]
fn update_notice_accept_requires_the_settings_pin_and_cancellation_keeps_the_notice() {
    let Some(home) = isolated!() else { return };
    let api = Api::start();
    api.serve(200, release("9.8.7", true));
    let mut settings = Settings::new();
    settings
        .set(
            "parental.require_pin_for",
            Value::choice("blocked_content_and_settings"),
        )
        .unwrap();
    let mut fixture = personalization::launch_prepared(
        home,
        settings,
        |path, _| {
            crate::isolated::open_database(path)
                .unwrap()
                .set_parental_credential(&iptv_store_sqlite::parental::ParentalCredential {
                    salt: [0x63; 16],
                    verifier: [
                        108, 253, 222, 238, 40, 38, 77, 8, 100, 135, 138, 42, 133, 48, 171, 236,
                        123, 169, 134, 85, 199, 28, 212, 46, 152, 192, 13, 230, 58, 195, 156, 119,
                    ],
                    recovery_verifier: [0; 32],
                    failures: 0,
                    retry_after: 0,
                })
                .unwrap();
        },
        |_| {},
        |_| {},
    );
    let app = &mut fixture.app;
    step(app.wait_for("id:app-update-notice"));
    step(app.press_key("enter"));
    step(app.wait_for("id:parental-layer >> text:Enter parental PIN"));
    assert!(app.screen().opened_urls().is_empty());
    step(app.back());
    step(app.wait_for_gone(
        "id:parental-layer >> text:Enter parental PIN",
        Duration::from_secs(5),
    ));
    assert!(app.screen().matches("id:app-update-notice").unwrap());
    assert!(app.screen().opened_urls().is_empty());
    step(app.press_key("enter"));
    step(app.wait_for("id:parental-layer >> text:Enter parental PIN"));
    for digit in ["2", "4", "6", "8"] {
        step(app.press_key(digit));
    }
    step(app.press("id:parental-layer >> text:Continue"));
    // The notice hides behind the PIN prompt before verification starts.
    // Wait for the verifier to finish before measuring the update handoff.
    step(app.wait_for_gone(
        "id:parental-layer >> text:Enter parental PIN",
        Duration::from_secs(20),
    ));
    step(app.wait_for_gone("id:app-update-notice", Duration::from_secs(20)));
    let expected_url = yes_opens("9.8.7");
    step(app.wait_until(
        "Yes invokes the update action after PIN verification",
        Duration::from_secs(5),
        |screen| screen.opened_urls() == [expected_url.as_str()],
    ));
}

#[test]
fn legacy_weekly_setting_with_recent_check_still_checks_on_launch_and_prompts() {
    let Some(home) = isolated!() else { return };
    let api = Api::start();
    api.serve(200, release("9.8.7", true));
    let mut settings = Settings::new();
    settings
        .set("general.app_update_frequency", Value::choice("weekly"))
        .unwrap();
    let recent = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - 60;
    let mut fixture = personalization::launch_prepared(
        home,
        settings,
        move |path, _| {
            let schedule = iptv_runtime::backup::sibling(path.parent().unwrap(), "app-update")
                .join("schedule.json");
            std::fs::create_dir_all(schedule.parent().unwrap()).unwrap();
            std::fs::write(
                &schedule,
                serde_json::json!({
                    "version": 1,
                    "last_success": recent,
                    "last_attempt": recent,
                })
                .to_string(),
            )
            .unwrap();
        },
        |_| {},
        |_| {},
    );
    let app = &mut fixture.app;
    step(app.wait_for(
        "id:app-update-notice >> text:A new version of Patina is available. Update now?",
    ));
    assert_eq!(
        api.requests(),
        1,
        "legacy weekly setting checks on launch even when a check succeeded recently"
    );
}

/// Path -> (status, body).
type Routes = Arc<Mutex<std::collections::HashMap<String, (u16, Vec<u8>)>>>;

/// A loopback release host serving the signed manifest fixtures by path.
struct Releases {
    // Only the Linux AppImage scenarios fetch an asset by its full address.
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    base: String,
    routes: Routes,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

fn manifest_fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../iptv-runtime/tests/fixtures/update-manifest")
            .join(name),
    )
    .unwrap()
}

impl Releases {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        // SAFETY: isolated! gives this scenario a fresh process. No app or
        // fixture worker has started; the environment stays fixed thereafter.
        unsafe {
            std::env::set_var(
                "IPTV_TEST_UPDATE_RELEASES",
                format!("http://{address}/releases"),
            );
            std::env::set_var(
                "IPTV_TEST_UPDATE_KEYS",
                String::from_utf8(manifest_fixture("keys.txt")).unwrap(),
            );
            // Enables scheduled checks in the harness; a fallback to the
            // API would be recorded below, and the scenario refuses it.
            std::env::set_var(
                "IPTV_TEST_UPDATE_API",
                format!("http://{address}/api/releases"),
            );
        }
        let routes = Arc::new(Mutex::new(std::collections::HashMap::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (served, seen, stopped) = (
            Arc::clone(&routes),
            Arc::clone(&requests),
            Arc::clone(&stop),
        );
        let thread = thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(error) => panic!("fixture accept: {error}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let headers = read_headers(&mut stream);
                let path = headers.split(' ').nth(1).unwrap_or_default().to_owned();
                assert!(!headers.to_lowercase().contains("authorization:"));
                seen.lock().unwrap().push(path.clone());
                let (status, body) = served
                    .lock()
                    .unwrap()
                    .get(&path)
                    .cloned()
                    .unwrap_or((404, Vec::new()));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body);
            }
        });
        Self {
            base: format!("http://{address}"),
            routes,
            requests,
            stop,
            thread: Some(thread),
        }
    }

    fn serve(&self, path: &str, status: u16, body: Vec<u8>) {
        self.routes
            .lock()
            .unwrap()
            .insert(path.into(), (status, body));
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for Releases {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.thread.take().unwrap().join().unwrap();
    }
}

#[test]
fn a_signed_manifest_supplies_the_release_summary_and_a_forged_one_is_an_error() {
    let Some(home) = isolated!() else { return };
    let releases = Releases::start();
    releases.serve(
        "/releases/latest/download/update.json",
        200,
        manifest_fixture("9.8.7.json"),
    );
    releases.serve(
        "/releases/download/v9.8.7/update.json.minisig",
        200,
        manifest_fixture("9.8.7.json.minisig"),
    );
    let mut settings = Settings::new();
    settings
        .set("general.app_update_frequency", Value::choice("never"))
        .unwrap();
    let mut fixture = personalization::launch(home, settings, |_| {}, |_| {});
    let app = &mut fixture.app;
    about(app);
    // Devices without a browser read the signed plain-text summary here.
    step(app.wait_for("id:app-update-notes >> text:/Synthetic release 9.8.7./"));
    step(app.wait_for("id:app-update-notes >> text:/Guide rows keep their focus./"));
    step(app.wait_for("id:app-update-panel >> text:/Latest version: 9.8.7/"));
    // A signature that names another release is an error, not a fallback.
    releases.serve(
        "/releases/download/v9.8.7/update.json.minisig",
        200,
        manifest_fixture("9.8.7.other-version.minisig"),
    );
    refresh(app);
    step(app.wait_for("id:app-update-panel >> text:The update could not be verified. Try again."));
    let requests = releases.requests();
    assert!(requests.len() >= 4, "{requests:?}");
    assert!(
        requests.iter().all(|path| path.starts_with("/releases/")),
        "the GitHub API was asked: {requests:?}"
    );
}

/// The stored playlist's last channel is Local C, so the cold start resumes
/// it full screen before the launch check answers.
fn resume_local_c(path: &std::path::Path, source: iptv_store_sqlite::SourceId) {
    let channel = iptv_providers::m3u::parse_m3u(personalization::M3U)
        .channels
        .items[2]
        .id
        .clone();
    let mut store = crate::isolated::open_database(path).unwrap();
    store.set_active_source(source).unwrap();
    drop(store);
    std::fs::write(
        path.parent()
            .unwrap()
            .join(format!("last_channel-{}", source.0)),
        channel.as_str(),
    )
    .unwrap();
}

#[test]
fn unreachable_android_tv_launch_feed_stays_quiet_over_resumed_playback() {
    fn here() {}
    let Some(home) = super::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", "android"),
        ],
    ) else {
        return;
    };
    let api = Api::start();
    let mut settings = Settings::new();
    for (key, value) in [
        ("general.resume_last_channel", true),
        ("guide.autoplay", false),
    ] {
        settings.set(key, Value::Bool(value)).unwrap();
    }
    let mut fixture =
        personalization::launch_prepared(home, settings, resume_local_c, |_| {}, |_| {});
    let app = &mut fixture.app;
    super::device_signals::report(app, "tv", false, true);
    android_distribution(
        app,
        serde_json::json!({"directApk":true,"versionCode":42,"androidApi":36}),
    );
    step(app.wait_outside(
        "automatic check runs alongside resumed playback",
        Duration::from_secs(20),
        || api.requests() == 1 && iptv_app::player_has_source(0),
    ));
    assert!(crate::desktop_workflows::video_full_screen(app));
    let opens = iptv_app::player_opens(0);

    api.disconnect();
    let schedule = iptv_runtime::backup::sibling(fixture.path.parent().unwrap(), "app-update")
        .join("schedule.json");
    step(app.wait_outside(
        "the unreachable feed records a failed check",
        Duration::from_secs(10),
        || {
            std::fs::read(&schedule)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .is_some_and(|state| state["failures"] == 1 && state["last_success"].is_null())
        },
    ));

    assert!(!app.screen().matches("id:app-update-notice").unwrap());
    assert!(!app.screen().matches("id:app-update-panel").unwrap());
    assert!(app.screen().opened_urls().is_empty());
    assert!(crate::desktop_workflows::video_full_screen(app));
    assert!(iptv_app::player_has_source(0));
    assert_eq!(iptv_app::player_opens(0), opens);
}

/// #498: a launch that resumes the last channel full screen shows the update
/// question over the playing video, in the dialog title's size and color,
/// rather than holding it until the viewer leaves playback. No (keyboard)
/// and a click on No both dismiss it for the session without touching the
/// stream or the full-screen mode.
#[test]
fn launch_notice_over_a_resumed_channel_dismissed_by_keys_keeps_playback() {
    let Some(home) = isolated!() else { return };
    notice_over_resumed_playback(home, false);
}

#[test]
fn launch_notice_over_a_resumed_channel_dismissed_by_a_click_keeps_playback() {
    let Some(home) = isolated!() else { return };
    notice_over_resumed_playback(home, true);
}

fn notice_over_resumed_playback(home: crate::isolated::Home, click: bool) {
    {
        let api = Api::start();
        api.serve(200, release("9.8.7", true));
        let mut settings = Settings::new();
        for (key, value) in [
            ("general.resume_last_channel", true),
            ("guide.autoplay", false),
        ] {
            settings.set(key, Value::Bool(value)).unwrap();
        }
        let before = iptv_app::player_opens(0);
        let mut fixture =
            personalization::launch_prepared(home, settings, resume_local_c, |_| {}, |_| {});
        let app = &mut fixture.app;
        step(app.wait_outside(
            "the last channel resumes full screen",
            Duration::from_secs(20),
            || iptv_app::player_has_source(0) && iptv_app::player_opens(0) > before,
        ));
        let question =
            "id:app-update-notice >> text:A new version of Patina is available. Update now?";
        step(app.wait_for_within(question, Duration::from_secs(20)));
        assert!(
            crate::desktop_workflows::video_full_screen(app),
            "the notice shows over full-screen video without leaving it"
        );
        let shown = app.screen().span_style(question).unwrap();
        let answer = app
            .screen()
            .span_style("id:app-update-notice >> text:No")
            .unwrap();
        assert_eq!(
            shown.color,
            nsh_core::Color((iptv_app::theme::LIST_TEXT << 8) | 0xff),
            "the question is in the primary text color, not the dim secondary one"
        );
        assert!(
            shown.font_size.0 > answer.font_size.0,
            "the question reads larger than its buttons ({:?} vs {:?})",
            shown.font_size,
            answer.font_size
        );
        let opens = iptv_app::player_opens(0);
        if click {
            step(app.press("id:app-update-notice >> text:No"));
        } else {
            step(app.press_key("right"));
            step(app.press_key("enter"));
        }
        step(app.wait_for_gone("id:app-update-notice", Duration::from_secs(5)));
        assert!(
            crate::desktop_workflows::video_full_screen(app),
            "dismissing leaves full-screen playback"
        );
        assert!(iptv_app::player_has_source(0), "the stream keeps playing");
        assert_eq!(iptv_app::player_opens(0), opens, "no stream reopens");
        assert!(app.screen().opened_urls().is_empty(), "No opens nothing");
        let banner_hide =
            Duration::from_millis(iptv_presentation::panels::Timeouts::default().banner_ms + 100);
        step(app.run_for(banner_hide));
        assert!(
            !app.screen().matches("id:app-update-notice").unwrap(),
            "the dismissed notice stays away in full screen"
        );
        back_to_guide(app);
        step(app.run_for(Duration::from_secs(1)));
        assert!(
            !app.screen().matches("id:app-update-notice").unwrap(),
            "nor does it return over the guide this session"
        );
        assert_eq!(api.requests(), 1, "one launch check");
    }
}

/// Back from bare full-screen playback shows the guide. A key that went
/// down while the player's banner was up kept it for its full timeout
/// (`keep_controls` in `shell/input.rs`), and a Back that reaches the banner
/// only hides it (`shell/back.rs`), so callers advance past the banner
/// timeout on the controlled clock and wait until the banner has hidden
/// before pressing Back.
fn back_to_guide(app: &mut super::Headless) {
    step(app.wait_until(
        "the player's banner hides",
        Duration::from_secs(10),
        |screen| {
            screen
                .view_style("id:player-panels")
                .ok()
                .flatten()
                .is_some_and(|s| s.effective_opacity == 0.0)
        },
    ));
    step(app.press_key("backspace"));
    step(
        app.wait_until("Back shows the guide", Duration::from_secs(5), |screen| {
            screen
                .view_style("id:guide-ui")
                .ok()
                .flatten()
                .is_some_and(|s| s.effective_opacity > 0.0)
        }),
    );
}

/// #517 with the signed manifest: the launch question about a manifest-
/// authorized release shows over the resumed full-screen channel in the
/// question style, and No leaves playback alone. The signed summary is
/// what the update panel then shows as the release notes.
#[test]
fn a_signed_release_s_launch_notice_shows_over_full_screen_and_its_summary_in_the_panel() {
    let Some(home) = isolated!() else { return };
    let releases = Releases::start();
    releases.serve(
        "/releases/latest/download/update.json",
        200,
        manifest_fixture("9.8.7.json"),
    );
    releases.serve(
        "/releases/download/v9.8.7/update.json.minisig",
        200,
        manifest_fixture("9.8.7.json.minisig"),
    );
    let mut settings = Settings::new();
    for (key, value) in [
        ("general.resume_last_channel", true),
        ("guide.autoplay", false),
    ] {
        settings.set(key, Value::Bool(value)).unwrap();
    }
    let before = iptv_app::player_opens(0);
    let mut fixture =
        personalization::launch_prepared(home, settings, resume_local_c, |_| {}, |_| {});
    let app = &mut fixture.app;
    step(app.wait_outside(
        "the last channel resumes full screen",
        Duration::from_secs(20),
        || iptv_app::player_has_source(0) && iptv_app::player_opens(0) > before,
    ));
    let question = "id:app-update-notice >> text:A new version of Patina is available. Update now?";
    step(app.wait_for_within(question, Duration::from_secs(20)));
    assert!(
        crate::desktop_workflows::video_full_screen(app),
        "the notice shows over full-screen video without leaving it"
    );
    let shown = app.screen().span_style(question).unwrap();
    assert_eq!(
        shown.color,
        nsh_core::Color((iptv_app::theme::LIST_TEXT << 8) | 0xff),
        "the signed release's question uses the question style"
    );
    let opens = iptv_app::player_opens(0);
    step(app.press("id:app-update-notice >> text:No"));
    step(app.wait_for_gone("id:app-update-notice", Duration::from_secs(5)));
    assert!(crate::desktop_workflows::video_full_screen(app));
    assert_eq!(iptv_app::player_opens(0), opens, "no stream reopens");
    let banner_hide =
        Duration::from_millis(iptv_presentation::panels::Timeouts::default().banner_ms + 100);
    step(app.run_for(banner_hide));
    back_to_guide(app);
    about(app);
    step(app.wait_for("id:app-update-notes >> text:/Synthetic release 9.8.7./"));
    step(app.wait_for("id:app-update-panel >> text:/Latest version: 9.8.7/"));
    let requests = releases.requests();
    assert!(
        requests.iter().all(|path| path.starts_with("/releases/")),
        "only the signed manifest was asked, never the GitHub API: {requests:?}"
    );
}

/// The signed 9.8.7 manifest and its signature, served where a release
/// build looks for them.
#[cfg(target_os = "linux")]
fn serve_signed_9_8_7(releases: &Releases) {
    releases.serve(
        "/releases/latest/download/update.json",
        200,
        manifest_fixture("9.8.7.json"),
    );
    releases.serve(
        "/releases/download/v9.8.7/update.json.minisig",
        200,
        manifest_fixture("9.8.7.json.minisig"),
    );
}

/// #511 phase 3: a deb install is shown the signed summary, the package the
/// manifest names with its SHA-256, and the command that installs it, which
/// it can copy. Patina downloads and installs nothing itself.
#[cfg(target_os = "linux")]
#[test]
fn copying_a_verified_linux_install_command_leaves_the_download_action_open() {
    const URL: &str = "https://github.com/teng-lin/patina-iptv/releases/download/v9.8.7/Patina-9.8.7-linux-x86_64.deb";
    const INSTRUCTIONS: &str = "id:app-update-panel >> role:button[Installation instructions]";
    const FALLBACK: &str = "id:app-update-prompt >> text:Release notes and downloads";
    let Some(home) = isolated!() else { return };
    // SAFETY: isolated! gives this scenario a fresh process; nothing reads
    // the environment yet.
    unsafe { std::env::set_var("IPTV_TEST_PACKAGE_FORMAT", "deb") };
    let releases = Releases::start();
    serve_signed_9_8_7(&releases);
    let mut settings = Settings::new();
    settings
        .set("general.app_update_frequency", Value::choice("never"))
        .unwrap();
    let mut fixture = personalization::launch(home, settings, |_| {}, |_| {});
    let app = &mut fixture.app;
    use nsh_core::prelude::{Size, px};
    let safe = nsh_core::EdgeInsets {
        top: px(44.0),
        right: px(32.0),
        bottom: px(34.0),
        left: px(16.0),
    };
    let width = 1920.0_f32;
    let height = 1080.0_f32;
    let safe_center = safe.left.0 + (width - safe.left.0 - safe.right.0) / 2.0;
    let bounds_of = |app: &crate::Headless, selector: &str| {
        let screen = app.screen();
        let id = screen.id(selector).unwrap();
        screen
            .layout_nodes()
            .into_iter()
            .find(|n| n.id == id)
            .unwrap()
            .bounds
    };
    step(app.set_viewport(Size::new(px(width), px(height))));
    step(app.set_environment("asymmetric safe area", move |env| {
        env.idiom = nsh_core::platform::Idiom::Desktop;
        env.safe_area = safe;
    }));
    about(app);
    step(app.wait_for("id:app-update-panel >> text:/Latest version: 9.8.7/"));
    for rtl in [false, true] {
        step(app.set_environment("panel direction", move |env| env.rtl = rtl));
        app.settle();
        let panel = bounds_of(app, "id:app-update-panel");
        assert!(
            (panel.origin.x.0 + panel.size.width.0 / 2.0 - safe_center).abs() <= 1.5,
            "panel rtl={rtl}: {panel:?}"
        );
        assert!(
            (height - safe.bottom.0 - (panel.origin.y.0 + panel.size.height.0) - 24.0).abs() <= 1.5,
            "panel bottom rtl={rtl}: {panel:?}"
        );
    }
    step(app.set_environment("ltr", |env| env.rtl = false));
    step(app.press(INSTRUCTIONS));
    step(app.wait_for("id:app-update-prompt >> text:Update available"));
    let command = "sudo apt install ./Patina-9.8.7-linux-x86_64.deb";
    let description = prompt_description(app);
    for expected in [
        "Synthetic release 9.8.7.",
        "Download the verified package:",
        "SHA-256: b3cc0475bb78a5026098858e9889acf666d31062d513d303314eca31d36e72f2",
        command,
    ] {
        assert!(description.contains(expected), "{description:?}");
    }
    step(app.press("id:app-update-prompt >> role:button[Copy command]"));
    step(app.wait_for("id:app-notice >> text:Copied install command."));
    assert_eq!(app.screen().clipboard(), Some(command));
    let alert_id = app.screen().id("id:app-notice").unwrap();
    for rtl in [false, true] {
        step(app.set_environment("prompt+toast direction", move |env| {
            env.rtl = rtl;
        }));
        app.settle();
        let prompt = bounds_of(app, "id:app-update-prompt");
        let bubble = bounds_of(app, "id:app-notice >> id:toast-bubble");
        assert!(
            (prompt.origin.x.0 + prompt.size.width.0 / 2.0 - safe_center).abs() <= 1.5,
            "prompt rtl={rtl}: {prompt:?}"
        );
        assert!(
            (height - safe.bottom.0 - (prompt.origin.y.0 + prompt.size.height.0) - 24.0).abs()
                <= 1.5,
            "prompt bottom rtl={rtl}: {prompt:?}"
        );
        assert!(
            (bubble.origin.x.0 + bubble.size.width.0 / 2.0 - safe_center).abs() <= 1.5,
            "top toast rtl={rtl}: {bubble:?}"
        );
        assert!(
            (bubble.origin.y.0 - (safe.top.0 + 28.0)).abs() <= 1.5,
            "top toast clears safe_top + 28dp rtl={rtl}: {bubble:?}"
        );
    }
    step(app.set_environment("ltr", |env| env.rtl = false));
    // Download from the same prompt after copying. If the browser refuses
    // the link, the fallback shows the package address for manual use.
    step(app.fail_open_urls(URL));
    step(app.press("id:app-update-prompt >> role:button[Download package]"));
    step(app.wait_for(FALLBACK));
    assert_eq!(prompt_description(app), URL);
    assert_eq!(app.screen().opened_urls(), [URL]);
    step(app.press("id:app-update-prompt >> role:button[Close]"));
    step(app.wait_for_gone("id:app-update-prompt", Duration::from_secs(5)));
    // Close the update panel while the Copy command toast is still active
    // (manual clock holds the 2.5s timer) and verify the same alert node
    // transitions cleanly from top-center to bottom-center above safe_bottom.
    step(app.press("id:app-update-panel >> role:button[Later]"));
    step(app.wait_for_gone("id:app-update-panel", Duration::from_secs(5)));
    app.settle();
    assert_eq!(
        app.screen().id("id:app-notice").unwrap(),
        alert_id,
        "moving toast from top to bottom preserves its alert node"
    );
    let bubble = bounds_of(app, "id:app-notice >> id:toast-bubble");
    assert!(
        (bubble.origin.x.0 + bubble.size.width.0 / 2.0 - safe_center).abs() <= 1.5,
        "bottom toast centered in safe area: {bubble:?}"
    );
    assert!(
        (height - safe.bottom.0 - (bubble.origin.y.0 + bubble.size.height.0) - 28.0).abs() <= 1.5,
        "bottom toast clears safe_bottom + 28dp: {bubble:?}"
    );
    // Re-open the panel and wait for the fresh manual check to settle before
    // pressing Installation instructions for the invalid-signature check.
    step(app.press("id:settings-content >> text:Check for updates"));
    step(app.wait_for("id:app-update-panel >> text:Update available"));
    releases.serve(
        "/releases/download/v9.8.7/update.json.minisig",
        200,
        b"invalid signature".to_vec(),
    );
    step(app.press(INSTRUCTIONS));
    step(app.wait_for("id:app-update-panel >> text:The update could not be verified. Try again."));
    step(app.press("id:app-update-panel >> role:button[Download package]"));
    step(app.wait_for(FALLBACK));
    assert_eq!(prompt_description(app), URL);
    assert_eq!(app.screen().opened_urls(), [URL, URL]);
    let requests = releases.requests();
    assert!(
        requests
            .iter()
            .all(|path| path.starts_with("/releases/") && !path.contains("Patina-9.8.7")),
        "only the signed manifest was read, never a package: {requests:?}"
    );
}

/// #511 phase 3, N-1 to N with synthetic bytes: an AppImage started from a
/// writable file is shown the signed summary and the file, downloads the
/// image the manifest names (checked against its size and SHA-256, and for
/// an AppImage header), and on confirmation replaces that file, keeping the
/// old image beside it. `9.8.7.appimage.json` is `9.8.7.json` naming the
/// synthetic image beside it (`tools/ci/test-sign-update-manifest.py
/// --write-fixtures`).
#[cfg(target_os = "linux")]
#[test]
fn an_appimage_replaces_itself_with_the_verified_image_and_keeps_the_previous_one() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let Some(home) = isolated!() else { return };
    let applications = home.path().join("Applications");
    std::fs::create_dir_all(&applications).unwrap();
    let image = applications.join("Patina.AppImage");
    std::fs::write(&image, b"previous image").unwrap();
    std::fs::set_permissions(&image, std::fs::Permissions::from_mode(0o755)).unwrap();
    let meta = std::fs::metadata(&image).unwrap();
    let releases = Releases::start();
    let update = serve_appimage(&releases);
    // SAFETY: isolated! gives this scenario a fresh process; the fixture's
    // thread never reads the environment, and the app has not started.
    unsafe {
        std::env::set_var("IPTV_TEST_PACKAGE_FORMAT", "appimage");
        // What AppRun exports for the image it started from.
        std::env::set_var("APPIMAGE", &image);
        std::env::set_var(
            "PATINA_APPIMAGE_ID",
            format!("{}:{}", meta.dev(), meta.ino()),
        );
        std::env::set_var(
            "IPTV_TEST_UPDATE_DOWNLOAD_API",
            format!("{}/asset", releases.base),
        );
    }
    let mut fixture = open_appimage_update(home);
    let app = &mut fixture.app;
    let description = prompt_description(app);
    assert!(description.starts_with("Synthetic release 9.8.7."));
    assert!(description.ends_with(&image.display().to_string()));

    step(app.press("id:app-update-prompt >> role:button[Replace installed file]"));
    step(app.wait_for("id:app-update-prompt >> text:Install update?"));
    step(app.set_environment("TV confirmation", |env| {
        env.idiom = nsh_core::platform::Idiom::Tv;
    }));
    step(app.press_key("left"));
    let screen = app.screen();
    let button = "id:app-update-prompt >> role:button[Install update]";
    assert_eq!(
        screen.view_style(button).unwrap().unwrap().background_color,
        Some((iptv_app::theme::FOCUSED_CELL << 8) | 0xff)
    );
    assert_eq!(
        screen
            .span_style(&format!("{button} >> text:Install update"))
            .unwrap()
            .color,
        nsh_core::Color((iptv_app::theme::FOCUSED_TEXT << 8) | 0xff)
    );
    assert!(
        !screen
            .matches("id:app-update-prompt >> role:button[Close]")
            .unwrap()
    );
    step(app.press_key("backspace"));
    step(app.wait_for_gone("id:app-update-prompt", Duration::from_secs(5)));
    step(app.wait_for("id:app-update-panel >> text:Update ready to install."));
    assert_eq!(
        std::fs::read(&image).unwrap(),
        b"previous image",
        "nothing changes before the confirmation"
    );
    step(app.set_environment("desktop confirmation", |env| {
        env.idiom = nsh_core::platform::Idiom::Desktop;
    }));
    step(app.press("id:app-update-panel >> role:button[Install update]"));
    step(app.wait_for("id:app-update-prompt >> text:Install update?"));
    step(app.press_key("tab"));
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:app-update-prompt", Duration::from_secs(5)));
    assert_eq!(std::fs::read(&image).unwrap(), b"previous image");
    step(app.press("id:app-update-panel >> role:button[Install update]"));
    step(app.wait_for("id:app-update-prompt >> text:Install update?"));
    step(app.press_key("tab"));
    step(app.press_key("shift+tab"));
    step(app.press_key("enter"));
    step(app.wait_for("id:app-update-prompt >> text:Restart Patina to use the update."));
    assert_eq!(std::fs::read(&image).unwrap(), update);
    let replaced = std::fs::metadata(&image).unwrap();
    assert_ne!(replaced.ino(), meta.ino(), "a new file took the name");
    assert_eq!(replaced.permissions().mode() & 0o777, 0o755);
    let previous: Vec<_> = std::fs::read_dir(&applications)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name != "Patina.AppImage")
        .collect();
    let backup = format!("Patina.AppImage.{}.previous", env!("CARGO_PKG_VERSION"));
    assert_eq!(
        previous,
        std::slice::from_ref(&backup),
        "only the backup is left beside it"
    );
    assert_eq!(
        std::fs::read(applications.join(&backup)).unwrap(),
        b"previous image"
    );
    let description = prompt_description(app);
    assert!(description.ends_with(&backup), "{description:?}");
    step(app.press("id:app-update-prompt >> role:button[Close]"));
    let requests = releases.requests();
    assert_eq!(
        requests.iter().filter(|path| *path == "/asset").count(),
        1,
        "{requests:?}"
    );
}

#[cfg(target_os = "linux")]
fn serve_appimage(releases: &Releases) -> Vec<u8> {
    releases.serve(
        "/releases/latest/download/update.json",
        200,
        manifest_fixture("9.8.7.appimage.json"),
    );
    releases.serve(
        "/releases/download/v9.8.7/update.json.minisig",
        200,
        manifest_fixture("9.8.7.appimage.json.minisig"),
    );
    let update = manifest_fixture("Patina-9.8.7-linux-x86_64.AppImage");
    releases.serve("/asset", 200, update.clone());
    update
}

#[cfg(target_os = "linux")]
fn open_appimage_update(home: crate::isolated::Home) -> personalization::Fixture {
    let mut settings = Settings::new();
    settings
        .set("general.app_update_frequency", Value::choice("never"))
        .unwrap();
    let mut fixture = personalization::launch(home, settings, |_| {}, |_| {});
    let app = &mut fixture.app;
    about(app);
    step(app.wait_for("id:app-update-panel >> text:/Latest version: 9.8.7/"));
    step(app.wait_for_gone(
        "id:app-update-panel >> text:Checking…",
        Duration::from_secs(10),
    ));
    step(app.press("id:app-update-panel >> text:Download and update"));
    step(app.wait_for("id:app-update-prompt >> text:Update AppImage"));
    fixture
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn saving_an_appimage_rejects_existing_files_and_unverified_bytes_then_saves_a_clean_retry() {
    use std::os::unix::fs::PermissionsExt;

    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("IPTV_TEST_PACKAGE_FORMAT", "appimage"),
            ("APPIMAGE", ""),
            ("PATINA_APPIMAGE_ID", ""),
        ],
    ) else {
        return;
    };
    let existing = home.path().join("Existing.AppImage");
    let destination = home.path().join("Generated.AppImage");
    std::fs::write(&existing, b"existing file").unwrap();

    let releases = Releases::start();
    let update = serve_appimage(&releases);
    let mut invalid = update.clone();
    *invalid.last_mut().expect("synthetic image contains bytes") ^= 1;
    releases.serve("/asset", 200, invalid);
    // SAFETY: the isolated fixture worker does not read the environment.
    unsafe {
        std::env::set_var(
            "IPTV_TEST_UPDATE_DOWNLOAD_API",
            format!("{}/asset", releases.base),
        );
    }
    let mut fixture = open_appimage_update(home);
    let app = &mut fixture.app;
    let save = "id:app-update-prompt >> role:button[Save as…]";
    let download = "id:app-update-panel >> role:button[Download and update]";
    let prompt = "id:app-update-prompt >> text:Update AppImage";
    let wait = Duration::from_secs(10);
    assert!(
        !app.screen()
            .matches("id:app-update-prompt >> role:button[Replace installed file]")
            .unwrap()
    );

    step(app.on_pick_save_path(Some(existing.clone())));
    step(app.press(save));
    step(app.wait_for_within("text:Choose a writable location and a new file name.", wait));
    assert_eq!(std::fs::read(&existing).unwrap(), b"existing file");
    assert!(!releases.requests().iter().any(|path| path == "/asset"));

    step(app.press(download));
    step(app.wait_for(prompt));
    step(app.on_pick_save_path(Some(destination.clone())));
    step(app.press(save));
    step(app.wait_for_within("text:Update download failed. Try again.", wait));
    assert!(!destination.exists());

    releases.serve("/asset", 200, update.clone());
    step(app.press(download));
    step(app.wait_for(prompt));
    step(app.press(save));
    step(app.wait_for_within("text:AppImage saved.", wait));
    assert_eq!(std::fs::read(&destination).unwrap(), update);
    assert_eq!(
        std::fs::metadata(&destination)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        releases
            .requests()
            .iter()
            .filter(|path| *path == "/asset")
            .count(),
        2
    );
}

#[cfg(target_os = "linux")]
fn prompt_description(app: &mut super::Headless) -> String {
    let screen = app.screen();
    let paragraph = screen
        .id("id:app-update-prompt-description >> text:/.+/")
        .unwrap();
    screen
        .layout_nodes()
        .iter()
        .find_map(|node| {
            if node.id == paragraph {
                node.text.as_ref().map(|text| text.text.text.to_string())
            } else {
                None
            }
        })
        .expect("update instructions have rendered text")
}

#[test]
fn update_channel_defaults_to_stable_and_beta_channel_offers_prereleases() {
    let Some(home) = isolated!() else { return };
    let api = Api::start();
    let stable_entry = serde_json::json!({
        "tag_name": "v9.8.7",
        "draft": false,
        "prerelease": false,
        "html_url": "https://github.com/teng-lin/patina-iptv/releases/tag/v9.8.7",
        "body": "Stable notes for 9.8.7",
        "published_at": "2026-12-01T12:00:00Z",
        "assets": [],
    });
    let beta_entry = serde_json::json!({
        "tag_name": "v9.9.0-beta.1",
        "draft": false,
        "prerelease": true,
        "html_url": "https://github.com/teng-lin/patina-iptv/releases/tag/v9.9.0-beta.1",
        "body": "Beta notes for 9.9.0-beta.1",
        "published_at": "2026-12-05T12:00:00Z",
        "assets": [],
    });
    let body = serde_json::to_string(&serde_json::json!([stable_entry, beta_entry])).unwrap();
    api.serve(200, body);

    // Default channel is Stable: beta pre-release is ignored.
    let mut settings = Settings::new();
    settings
        .set("general.app_update_frequency", Value::choice("never"))
        .unwrap();
    let mut fixture = personalization::launch(home, settings, |_| {}, |_| {});
    let app = &mut fixture.app;
    about(app);
    step(app.wait_for("id:app-update-panel >> text:/Latest version: 9.8.7/"));
    step(app.press("id:app-update-panel >> role:button[Close]"));
    step(app.wait_for_gone("id:app-update-panel", Duration::from_secs(5)));

    // Switch Update channel to Beta in Settings -> General, then check again from About.
    step(app.press("text:General"));
    step(app.wait_for("text:Update channel"));
    step(app.press("text:Update channel"));
    step(app.wait_for("text:Beta"));
    step(app.press("text:Beta"));
    step(app.press("text:About"));
    step(app.wait_for("id:settings-content >> text:Check for updates"));
    step(app.press("id:settings-content >> text:Check for updates"));
    step(app.wait_for("id:app-update-panel >> text:/Latest version: 9.9.0-beta.1/"));
}
