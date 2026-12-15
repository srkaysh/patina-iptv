//! Synthetic recording through the real shell: one workflow for keys and touch.
use crate::AppHeadlessExt;
use crate::headless::Headless;
use crate::personalization::step;
use iptv_providers::{
    SecretUrl,
    model::{M3uSourceConfig, Source, SourceConfig},
};
use iptv_settings::{Settings, Value};
use nsh_core::platform::Idiom;
use nsh_core::{Size, element::Root, prelude::*};
use nsh_engine::EngineConfig;
use std::time::Duration;

#[test]
fn recording_capture_failures_have_translations() {
    use iptv_net::recording::Failure;
    for failure in [
        Failure::Network,
        Failure::Unsupported,
        Failure::Storage,
        Failure::Limit,
        Failure::Gap,
    ] {
        assert!(iptv_presentation::i18n::is_cataloged(failure.message()));
    }
}

#[derive(Clone, Copy)]
pub(crate) enum GuideFixture {
    Listing(&'static str),
    GapAfterMinutes(i64),
}

pub(crate) fn fixture(
    home: &crate::isolated::Home,
    idiom: Idiom,
    media_url: &str,
    guide_fixture: Option<GuideFixture>,
) -> (
    Headless,
    std::path::PathBuf,
    iptv_library::SourceId,
    Option<(i64, i64)>,
) {
    fixture_in(home, idiom, media_url, guide_fixture, "en")
}

/// Keep real disk admission at most 240 MB on small temporary volumes. Wait
/// for the airing before Record can pick a placeholder or the hour fallback.
pub(super) fn capture_fixture(
    home: &crate::isolated::Home,
    idiom: Idiom,
    media_url: &str,
) -> (Headless, std::path::PathBuf, i64) {
    let (mut app, path, _, next) = fixture(
        home,
        idiom,
        media_url,
        Some(GuideFixture::GapAfterMinutes(4)),
    );
    let (end, _) = next.expect("the next guide slot starts when the airing ends");
    step(app.wait_for_within("role:cell[Generated live program]", Duration::from_secs(20)));
    (app, path, end)
}

#[track_caller]
pub(super) fn assert_capture_end(path: &std::path::Path, end: i64) {
    let snapshot = jobs(path);
    assert!(!snapshot.is_empty());
    for job in snapshot {
        assert_eq!(job.request.end, end, "Record now uses the seeded airing");
    }
}

fn fixture_in(
    home: &crate::isolated::Home,
    idiom: Idiom,
    media_url: &str,
    guide_fixture: Option<GuideFixture>,
    locale: &str,
) -> (
    Headless,
    std::path::PathBuf,
    iptv_library::SourceId,
    Option<(i64, i64)>,
) {
    fixture_with_seed(home, idiom, media_url, guide_fixture, locale, |_, _| {})
}

fn fixture_with_seed(
    home: &crate::isolated::Home,
    idiom: Idiom,
    media_url: &str,
    guide_fixture: Option<GuideFixture>,
    locale: &str,
    seed: impl FnOnce(&mut iptv_store_sqlite::Store, iptv_library::SourceId),
) -> (
    Headless,
    std::path::PathBuf,
    iptv_library::SourceId,
    Option<(i64, i64)>,
) {
    fixture_at(home, idiom, media_url, guide_fixture, locale, seed, None)
}

fn fixture_at(
    home: &crate::isolated::Home,
    idiom: Idiom,
    media_url: &str,
    guide_fixture: Option<GuideFixture>,
    locale: &str,
    seed: impl FnOnce(&mut iptv_store_sqlite::Store, iptv_library::SourceId),
    start: Option<i64>,
) -> (
    Headless,
    std::path::PathBuf,
    iptv_library::SourceId,
    Option<(i64, i64)>,
) {
    let mut settings = Settings::new();
    settings
        .set("general.language", Value::text(locale))
        .unwrap();
    settings
        .set("general.resume_last_channel", Value::Bool(false))
        .unwrap();
    settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    settings.set("guide.switch_delay", Value::ms(0)).unwrap();
    settings
        .set("playlists.max_connections", Value::Int(3))
        .unwrap();
    let root = crate::isolated::data_dir(home.path());
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("iptv.sqlite");
    let mut store = crate::isolated::open_database(&path).unwrap();
    let source = store
        .add_source(&Source {
            name: "Generated DVR source".into(),
            config: SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new("https://example.test/generated.m3u"),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        })
        .unwrap();
    let parsed = iptv_providers::m3u::parse_m3u(&format!(
        "#EXTM3U\n#EXTINF:-1 tvg-id=\"generated\" group-title=\"Generated group\",A\n{media_url}\n"
    ));
    store
        .replace_catalog(source, &parsed.groups, &parsed.channels.items, &[], &[])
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
    let mut expected = None;
    if let Some(guide_fixture) = guide_fixture {
        let now = start.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64
        });
        let (future, end) = match guide_fixture {
            GuideFixture::Listing(_) => {
                let start = now / 60 * 60 + 1200;
                (start, start + 2700)
            }
            GuideFixture::GapAfterMinutes(minutes) => {
                let start = now.div_euclid(60) * 60 + minutes * 60;
                let end = start.div_euclid(3600) * 3600 + 3600;
                (start, end)
            }
        };
        expected = Some((future, end));
        let stamp = iptv_epg::format_xmltv_time;
        let mut xml = format!(
            "<tv><channel id=\"generated\"><display-name>A</display-name></channel>\
             <programme channel=\"generated\" start=\"{}\" stop=\"{}\"><title>Generated live program</title></programme>",
            stamp(now - 1200),
            stamp(future),
        );
        if let GuideFixture::Listing(title) = guide_fixture {
            xml.push_str(&format!(
                "<programme channel=\"generated\" start=\"{}\" stop=\"{}\"><title>{title}</title></programme>",
                stamp(future), stamp(end),
            ));
        }
        xml.push_str("</tv>");
        install_guide(home, &mut store, source, xml);
    }
    seed(&mut store, source);
    if store.parental_credential().unwrap().is_some() {
        settings
            .set("parental.live_enabled", Value::Bool(true))
            .unwrap();
    }
    std::fs::write(root.join("settings.json"), settings.to_json_string()).unwrap();
    drop(store);
    let mut config = EngineConfig {
        viewport: Size::new(px(1920.0), px(1080.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    if let Some(start) = start {
        config.clock = nsh_core::time::Clock::manual(
            std::time::UNIX_EPOCH + Duration::from_secs(start as u64),
        );
    }
    config.environment.idiom = idiom;
    config.environment.os = if idiom == Idiom::Desktop {
        nsh_core::platform::Os::MacOs
    } else if idiom == Idiom::Pad {
        nsh_core::platform::Os::Ios
    } else {
        nsh_core::platform::Os::Android
    };
    let mut app = Headless::start_controlled(config).unwrap();
    step(app.wait_for_within("text:Generated group", Duration::from_secs(20)));
    step(app.open_guide_groups());
    step(app.press_key("right"));
    (app, path, source, expected)
}

fn install_guide(
    home: &crate::isolated::Home,
    store: &mut iptv_store_sqlite::Store,
    source: iptv_library::SourceId,
    xml: String,
) {
    let guide = home.path().join("generated-guide.xml");
    std::fs::write(&guide, xml).unwrap();
    store
        .set_guide_sources(
            source,
            &[iptv_store_sqlite::GuideSource {
                feed: iptv_epg::FeedId(1001),
                provider_index: None,
                url: SecretUrl::new(guide.to_string_lossy()),
                name: Some("Generated guide".into()),
                enabled: true,
                shift_minutes: 0,
            }],
        )
        .unwrap();
}

/// Two jobs for later, stored the way the runtime stores them, as an
/// earlier version scheduled them before scheduling was retired (#273).
fn seed_scheduled(store: &mut iptv_store_sqlite::Store, source: iptv_library::SourceId) {
    use iptv_core::recording::{JobId, Request};
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let channel = store.load_channels(source, &Default::default()).unwrap()[0]
        .channel
        .id
        .as_str()
        .to_owned();
    let request = |title: &str, start: i64| Request {
        source: source.0,
        channel: channel.clone(),
        channel_name: "Generated channel".into(),
        title: title.into(),
        start,
        end: start + 1800,
    };
    store
        .schedule_recording(
            JobId(1),
            &request("Generated scheduled recording", now + 3600),
            now,
        )
        .unwrap();
    store
        .schedule_recording(
            JobId(2),
            &request("Generated later recording", now + 7200),
            now,
        )
        .unwrap();
}

fn jobs(path: &std::path::Path) -> Vec<iptv_core::recording::Job> {
    crate::isolated::open_database(path)
        .unwrap()
        .recording_jobs()
        .unwrap()
}

#[track_caller]
fn wait_for_jobs(
    app: &mut Headless,
    path: &std::path::Path,
    what: &str,
    done: impl Fn(&[iptv_core::recording::Job]) -> bool,
) {
    step(app.wait_outside(what, Duration::from_secs(15), || done(&jobs(path))));
}

/// Hold app time while the recorder writes its first packet, then trigger
/// the recordings store's one-second refresh. The caller waits for its UI.
#[track_caller]
fn refresh_after_capture(app: &mut Headless, home: &crate::isolated::Home, path: &std::path::Path) {
    let media = iptv_runtime::recordings::media_directory(&home.data_dir());
    wait_for_jobs(app, path, "the capture writes media", |jobs| {
        matches!(jobs, [job] if job.status == iptv_core::recording::Status::Recording
            && std::fs::metadata(media.join(format!("{}.part", job.id.0))).is_ok_and(|file| file.len() >= 188))
    });
    step(app.run_for(Duration::from_secs(1)));
}

/// Scheduling is retired (#273): no menu offers it, and jobs scheduled
/// before stay listed and can be canceled, but not edited.
fn exercise(home: crate::isolated::Home, idiom: Idiom) {
    use iptv_core::recording::Status;
    let (mut app, path, _source, _) = fixture_with_seed(
        &home,
        idiom,
        "https://example.test/generated.ts",
        None,
        "en",
        seed_scheduled,
    );
    crate::personalization::open_program_menu(&mut app);
    step(app.wait_for("text:Manage favorites…"));
    assert!(!app.screen().matches("text:Schedule a recording…").unwrap());
    assert!(!app.screen().matches("text:Schedule recording").unwrap());
    step(app.back());
    step(app.wait_for_gone("text:Manage favorites…", Duration::from_secs(2)));

    crate::browse_fixture::open_rail_item(&mut app, "Recordings");
    step(app.wait_for("id:recordings-screen"));
    // Newest start first.
    step(app.wait_for_within("id:recording-job >> nth=1", Duration::from_secs(15)));
    assert_eq!(app.screen().count("text:/Scheduled ·/").unwrap(), 2);
    assert!(!app.screen().matches("label:/^Edit recording ·/").unwrap());
    if idiom == Idiom::Tv {
        // Select on a scheduled job lists its actions; none edits it.
        step(app.press_key("enter"));
        step(app.wait_for("text:Cancel recording"));
        assert!(!app.screen().matches("text:Edit recording").unwrap());
        assert!(
            !app.screen()
                .matches("text:Cancel repeating schedule")
                .unwrap()
        );
        step(app.press_key("enter"));
    } else {
        step(app.press("role:button[/^More options for Generated later recording/]"));
        step(app.wait_for("text:Cancel recording"));
        assert!(!app.screen().matches("text:Edit recording").unwrap());
        assert!(
            !app.screen()
                .matches("text:Cancel repeating schedule")
                .unwrap()
        );
        step(app.press("text:Cancel recording"));
    }
    wait_for_jobs(&mut app, &path, "the later job is canceled", |jobs| {
        jobs.iter()
            .any(|j| j.id.0 == 2 && j.status == Status::Canceled)
    });
    step(app.wait_for_gone("text:Cancel recording", Duration::from_secs(5)));
    if idiom == Idiom::Tv {
        step(app.press_key("down"));
        step(app.press_key("enter"));
        step(app.wait_for("text:Cancel recording"));
        assert!(!app.screen().matches("text:Edit recording").unwrap());
        step(app.press_key("enter"));
    } else {
        step(app.press("label:/^Cancel recording · Generated scheduled recording/"));
    }
    wait_for_jobs(&mut app, &path, "the one-off job is canceled", |jobs| {
        jobs.iter()
            .any(|j| j.id.0 == 1 && j.status == Status::Canceled)
    });
    step(app.wait_until(
        "both jobs show as canceled",
        Duration::from_secs(10),
        |screen| screen.count("text:/Canceled ·/").is_ok_and(|n| n == 2),
    ));
    const DELETE_JOB: &str = "label:/^Delete recording · Generated scheduled recording/";
    if idiom == Idiom::Tv {
        step(app.press_key("m"));
        step(app.press_key("enter"));
    } else {
        step(app.wait_until(
            "the canceled recording can be deleted",
            Duration::from_secs(5),
            |screen| {
                screen
                    .accessibility_state(DELETE_JOB)
                    .is_ok_and(|state| !state.disabled)
            },
        ));
        step(app.press(DELETE_JOB));
    }
    step(app.wait_for("id:recording-delete-confirmation"));
    // Back cancels and a later attempt needs its own confirmation.
    step(app.back());
    step(app.wait_for_gone("id:recording-delete-confirmation", Duration::from_secs(2)));
    assert_eq!(jobs(&path).len(), 2);
    if idiom == Idiom::Tv {
        step(app.press_key("m"));
        step(app.press_key("enter"));
        // Destructive confirmation defaults to Cancel for remote users.
        step(app.press_key("right"));
        step(app.press_key("enter"));
    } else {
        step(app.press(DELETE_JOB));
        step(app.press("id:recording-delete-confirmation >> text:Delete recording"));
    }
    wait_for_jobs(&mut app, &path, "the one-off job is deleted", |jobs| {
        jobs.len() == 1 && jobs[0].id.0 == 2
    });
    step(app.wait_for_gone("id:recording-delete-confirmation", Duration::from_secs(5)));
    step(app.back());
    step(app.wait_for_gone("id:recordings-screen", Duration::from_secs(2)));
}

#[test]
fn tv_lists_and_cancels_scheduled_jobs_without_editing_them() {
    let Some(home) = isolated!() else {
        return;
    };
    exercise(home, Idiom::Tv);
}
#[test]
fn tablet_lists_cancels_and_deletes_scheduled_jobs_without_editing_them() {
    let Some(home) = isolated!() else {
        return;
    };
    exercise(home, Idiom::Pad);
}
#[test]
fn desktop_lists_cancels_and_deletes_scheduled_jobs_without_editing_them() {
    let Some(home) = isolated!() else {
        return;
    };
    exercise(home, Idiom::Desktop);
}

/// A future program offers no way to record it: not its menu, not the
/// Record key, not its details.
fn future_program(home: crate::isolated::Home, idiom: Idiom, listing: GuideFixture) {
    let (mut app, path, _, _) = fixture(
        &home,
        idiom,
        "https://example.test/generated.ts",
        Some(listing),
    );
    step(app.wait_for("text:Generated live program"));
    let title = match listing {
        GuideFixture::Listing(title) => title,
        GuideFixture::GapAfterMinutes(_) => "No information",
    };
    step(app.wait_for(&format!("text:{title}")));
    step(app.press_key("right"));
    let selected = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| {
            node.test_id.as_deref() == Some("guide-program")
                && app
                    .screen()
                    .accessibility_state(&format!("view:{}", node.id))
                    .unwrap()
                    .selected
        })
        .expect("focused future program")
        .id;
    let cell = format!("view:{selected}");
    // The channel menu of a future program neither records nor schedules it.
    if idiom == Idiom::Desktop {
        step(app.right_click(&cell));
    } else {
        step(app.long_press(&cell));
    }
    let favorite = "id:menu-panel >> text:Add to favorites";
    step(app.wait_for(favorite));
    for item in ["Schedule recording", "Record now"] {
        assert!(
            !app.screen()
                .matches(&format!("id:menu-panel >> label:/^{item}/"))
                .unwrap(),
            "{item}"
        );
    }
    step(app.back());
    step(app.wait_for_gone(favorite, Duration::from_secs(2)));
    // Nor does its program menu.
    crate::personalization::open_program_menu(&mut app);
    let details = "id:menu-panel >> text:Details";
    step(app.wait_for(details));
    for item in ["Schedule recording", "Schedule a recording…", "Record"] {
        assert!(
            !app.screen()
                .matches(&format!("id:menu-panel >> text:{item}"))
                .unwrap(),
            "{item}"
        );
    }
    // The details offer no Record button, and Select and Record do nothing.
    step(app.press(details));
    step(app.wait_for(&format!("id:description-layer >> text:{title}")));
    assert!(
        !app.screen()
            .matches("id:description-layer >> text:Record")
            .unwrap()
    );
    step(app.press_remote(nsh_tv::RemoteKey::Record));
    step(app.press_key("enter"));
    step(app.back());
    // The Record key on a future program explains instead of scheduling.
    step(app.press_remote(nsh_tv::RemoteKey::Record));
    step(app.wait_for_within(
        "id:app-notice >> text:Only a program on now can be recorded",
        Duration::from_secs(5),
    ));
    assert!(!app.screen().matches("id:recordings-screen").unwrap());
    assert!(jobs(&path).is_empty(), "no job is scheduled");
}

#[test]
fn upcoming_guide_menu_and_search_open_the_same_airing_details() {
    let Some(home) = isolated!() else { return };
    let (mut app, path, _, _) = fixture(
        &home,
        Idiom::Desktop,
        "https://example.test/generated.ts",
        Some(GuideFixture::Listing("Generated upcoming airing")),
    );
    let airing = "role:cell[Generated upcoming airing]";
    let details = "id:description-layer >> text:Generated upcoming airing";
    step(app.wait_for(airing));
    step(app.press_key("right"));
    assert!(app.screen().accessibility_state(airing).unwrap().selected);
    step(app.press_key("enter"));
    step(app.wait_for(details));
    assert!(
        !app.screen()
            .matches("id:description-layer >> text:Record")
            .unwrap()
    );
    step(app.back());
    step(app.wait_for_gone(details, Duration::from_secs(5)));

    crate::personalization::open_program_menu(&mut app);
    step(app.press("id:menu-panel >> role:menuitem[Details]"));
    step(app.wait_for(details));
    step(app.back());
    step(app.wait_for_gone(details, Duration::from_secs(5)));

    step(app.press_remote(nsh_tv::RemoteKey::Search));
    step(app.wait_for("id:search-field"));
    step(app.type_text("id:search-field", "Generated upcoming airing"));
    step(app.run_for(Duration::from_millis(200)));
    let programs = "id:search-screen >> text:Programs · 1";
    step(app.wait_for(programs));
    step(app.press(programs));
    let result = "id:search-screen >> role:button[/Generated upcoming airing/]";
    step(app.wait_for(result));
    step(app.press(result));
    step(app.wait_for(details));
    assert!(
        !app.screen()
            .matches("id:description-layer >> text:Record")
            .unwrap()
    );
    assert!(jobs(&path).is_empty());
}

#[test]
fn right_click_on_a_future_program_offers_no_scheduling() {
    let Some(home) = isolated!() else { return };
    future_program(
        home,
        Idiom::Desktop,
        GuideFixture::Listing("No information"),
    );
}

#[test]
fn long_press_on_a_future_program_offers_no_scheduling() {
    let Some(home) = isolated!() else { return };
    future_program(home, Idiom::Pad, GuideFixture::Listing("Loading…"));
}

#[test]
fn a_future_guide_gap_offers_no_scheduling() {
    let Some(home) = isolated!() else { return };
    future_program(home, Idiom::Desktop, GuideFixture::GapAfterMinutes(20));
}

fn stored_title_in_japanese_guide(home: crate::isolated::Home, title: &'static str) {
    let (mut app, _, _, _) = fixture_in(
        &home,
        Idiom::Pad,
        "https://example.test/generated.ts",
        Some(GuideFixture::Listing(title)),
        "ja",
    );
    step(app.wait_for(&format!("role:cell[{title}]")));
    step(app.wait_for("role:cell[情報なし]"));
}

#[test]
fn japanese_guide_preserves_the_providers_loading_title() {
    let Some(home) = isolated!() else { return };
    stored_title_in_japanese_guide(home, "Loading…");
}

#[test]
fn japanese_guide_preserves_the_providers_no_information_title() {
    let Some(home) = isolated!() else { return };
    stored_title_in_japanese_guide(home, "No information");
}

#[test]
fn long_press_on_a_current_program_offers_record_now_in_the_channel_menu() {
    let Some(home) = isolated!() else { return };
    let (mut app, _, _, _) = fixture(
        &home,
        Idiom::Pad,
        "https://example.test/generated.ts",
        Some(GuideFixture::Listing("Generated future program")),
    );
    step(app.wait_for("text:Generated live program"));
    let opens = iptv_app::player_opens(0);
    step(app.long_press("role:cell[Generated live program]"));
    let record_now = "id:menu-panel >> label:/^Record now · Generated live program/";
    step(app.wait_for(record_now));
    assert!(
        !app.screen()
            .matches("id:menu-panel >> text:Manage favorites…")
            .unwrap()
    );
    assert!(
        !app.screen()
            .accessibility_state(record_now)
            .unwrap()
            .disabled
    );
    assert!(
        !app.screen()
            .matches("id:menu-panel >> text:Schedule recording")
            .unwrap()
    );
    assert_eq!(iptv_app::player_opens(0), opens);
    assert!(!app.screen().matches("id:recordings-screen").unwrap());
    step(app.back());
    step(app.wait_for_gone(record_now, Duration::from_secs(2)));
}

#[test]
fn details_record_on_a_current_program_records_now_without_a_form() {
    let Some(home) = isolated!() else { return };
    let (url, server) = local_capture();
    let (mut app, path, end) = capture_fixture(&home, Idiom::Pad, &url);
    step(app.wait_for("text:Generated live program"));
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    crate::personalization::open_program_menu(&mut app);
    step(app.press("id:menu-panel >> text:Details"));
    let record = "id:description-layer >> text:Record";
    step(app.wait_for(record));
    step(app.press(record));
    assert!(!app.screen().matches("text:Save recording").unwrap());
    refresh_after_capture(&mut app, &home, &path);
    let job = jobs(&path).remove(0);
    assert_eq!(job.request.title, "Generated live program");
    assert_eq!(job.request.end, end);
    assert!(job.request.start <= started + 60, "it records now");
    assert!(!app.screen().matches("id:recordings-screen").unwrap());
    crate::browse_fixture::open_rail_item(&mut app, "Recordings");
    step(app.wait_for_within("label:/^Stop recording ·/", Duration::from_secs(15)));
    step(app.press("label:/^Stop recording ·/"));
    wait_for_jobs(&mut app, &path, "the recording stops", |jobs| {
        !jobs[0].status.active()
    });
    server.join().unwrap();
}

pub(crate) struct CaptureServer {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl CaptureServer {
    fn close(&mut self) -> std::thread::Result<()> {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        self.thread.take().map_or(Ok(()), |thread| thread.join())
    }
    pub(crate) fn join(mut self) -> std::thread::Result<()> {
        self.close()
    }
}
impl Drop for CaptureServer {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

pub(crate) fn local_capture() -> (String, CaptureServer) {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/generated.ts", listener.local_addr().unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let thread = std::thread::spawn(move || {
        let mut handlers = Vec::new();
        while !stopping.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let stop = stopping.clone();
                    handlers.push(std::thread::spawn(move || serve_capture(stream, stop)));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("synthetic capture listener failed: {error}"),
            }
        }
        for handler in handlers {
            handler.join().unwrap();
        }
    });
    (
        url,
        CaptureServer {
            stop,
            thread: Some(thread),
        },
    )
}

fn serve_capture(
    mut stream: std::net::TcpStream,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    use std::io::{ErrorKind, Read, Write};
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut head = [0; 4096];
    if !matches!(stream.read(&mut head), Ok(n) if n > 0) {
        return;
    }
    if stream
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return;
    }
    let mut packets = [0u8; 18800];
    for packet in packets.as_chunks_mut::<188>().0 {
        packet[0] = 0x47;
        packet[3] = 0x10;
    }
    let mut pending = packets.as_slice();
    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        match stream.write(pending) {
            Ok(0) => return,
            Ok(written) => {
                pending = &pending[written..];
                if pending.is_empty() {
                    pending = &packets;
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            // The shared input pauses reads until a headless consumer attaches.
            // Preserve packet alignment when the socket buffers fill in the meantime.
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            Err(_) => return,
        }
    }
}

#[test]
fn local_capture_serves_two_streams_without_waiting_for_either_to_close() {
    use std::io::{BufRead, Read, Write};
    let (url, server) = local_capture();
    let address = url
        .strip_prefix("http://")
        .unwrap()
        .split('/')
        .next()
        .unwrap();
    let mut clients = Vec::new();
    for _ in 0..2 {
        let mut stream = std::net::TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .write_all(b"GET /generated.ts HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut reader = std::io::BufReader::new(stream);
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
        }
        let mut packet = [0u8; 188];
        reader.read_exact(&mut packet).unwrap();
        assert_eq!((packet[0], packet[3]), (0x47, 0x10));
        clients.push(reader);
    }
    let mut packet = [0u8; 188];
    clients[0].read_exact(&mut packet).unwrap();
    assert_eq!(packet[0], 0x47, "the first stream is still live");
    drop(clients);
    server.join().unwrap();
}

/// Observes the existing journey without waiting for another recording phase.
/// Bounded phase changes preserve the timing and assertions being investigated.
struct RecordNowObservation {
    path: std::path::PathBuf,
    started: std::time::Instant,
    phases: std::cell::RefCell<std::collections::VecDeque<(String, Duration)>>,
}
impl RecordNowObservation {
    fn new(path: &std::path::Path) -> Self {
        Self {
            path: path.into(),
            started: std::time::Instant::now(),
            phases: Default::default(),
        }
    }
    fn observe(&self, phase: &str, screen: &nsh_testing::Screen) {
        let toggle = screen
            .accessibility_state("id:play-bar-record")
            .ok()
            .map(|state| (state.pressed, state.disabled));
        let value = format!("{phase}: toggle {toggle:?}");
        let Ok(mut phases) = self.phases.try_borrow_mut() else {
            return;
        };
        if phases.back().is_some_and(|(last, _)| last == &value) {
            return;
        }
        if phases.len() == 32 {
            phases.pop_front();
        }
        phases.push_back((value, self.started.elapsed()));
    }
    fn report(&self) -> String {
        let persisted = crate::isolated::open_database(&self.path)
            .and_then(|store| store.recording_jobs())
            .map(|jobs| {
                jobs.into_iter()
                    .map(|job| (job.id, job.status, job.bytes, job.message))
                    .collect::<Vec<_>>()
            });
        let operations = self
            .path
            .parent()
            .map(iptv_runtime::recordings::host::operation_history);
        format!(
            "subsequent persisted snapshot={persisted:?}; UI phases={:?}; native background-host phases={operations:?}",
            self.phases.try_borrow().ok()
        )
    }
}
impl Drop for RecordNowObservation {
    fn drop(&mut self) {
        if std::thread::panicking() {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "Record now unwind observation: {}",
                self.report()
            );
        }
    }
}

#[test]
fn play_bar_details_offer_record_for_the_playing_airing() {
    let Some(home) = isolated!() else { return };
    let (url, server) = local_capture();
    let (mut app, path, _) = capture_fixture(&home, Idiom::Pad, &url);
    step(app.press("text:A"));
    step(app.press("text:A"));
    step(app.wait_outside(
        "playback opened for the seeded channel",
        Duration::from_secs(10),
        || iptv_app::player_opens(0) > 0,
    ));
    step(app.wait_for("label:Video"));
    step(app.press("label:Video"));
    step(app.wait_for("id:play-bar-details"));
    step(app.press("id:play-bar-details"));
    step(app.wait_for("id:description-layer >> text:Generated live program"));
    step(app.wait_for("id:description-layer >> text:Record"));
    assert!(jobs(&path).is_empty());
    drop(app);
    server.join().unwrap();
}

#[test]
fn play_bar_records_immediately_without_a_form_or_reopening_the_player() {
    let Some(home) = isolated!() else { return };
    let (url, server) = local_capture();
    // Start and Stop wait on the recorder in real time. Keep the play bar's
    // idle timer paused so its toggle stays available during those waits.
    let (mut app, path, end) = capture_fixture(&home, Idiom::Pad, &url);
    let observation = RecordNowObservation::new(&path);
    step(app.press("text:A"));
    step(app.press("text:A"));
    step(app.wait_for_within("text:▶", Duration::from_secs(15)));
    step(app.wait_outside(
        "initial playback opened before Record",
        Duration::from_secs(10),
        || iptv_app::player_opens(0) > 0,
    ));
    step(app.wait_for("label:Video"));
    step(app.press("label:Video"));
    step(app.wait_for("label:Record"));
    let surface = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("video-player"))
        .unwrap()
        .id;
    let opens = iptv_app::player_opens(0);
    observation.observe("before start press", app.screen());
    step(app.press("label:Record"));
    assert!(!app.screen().matches("id:recordings-screen").unwrap());
    let start_timeout = Duration::from_secs(15);
    let start_deadline =
        std::time::Instant::now() + crate::isolated::scaled_duration(start_timeout);
    step(
        app.wait_until("active record toggle", start_timeout, |screen| {
            observation.observe("await active toggle", screen);
            screen
                .accessibility_state("id:play-bar-record")
                .is_ok_and(|s| s.pressed == Some(nsh_core::Checked::True) && !s.disabled)
        }),
    );
    assert!(!app.screen().matches("id:recording-indicator").unwrap());
    assert_eq!(iptv_app::player_opens(0), opens);
    assert!(
        app.screen()
            .layout_nodes()
            .iter()
            .any(|n| n.id == surface && n.test_id.as_deref() == Some("video-player"))
    );
    // The toggle acknowledges an active job before its capture owns any media.
    // Exercise Stop on a real capture, using the rest of the existing start budget.
    let active_jobs = jobs(&path);
    let [job] = active_jobs.as_slice() else {
        panic!("one recording job after Start; {}", observation.report());
    };
    assert_eq!(job.request.end, end);
    let spool = iptv_runtime::recordings::media_directory(&home.data_dir())
        .join(format!("{}.part", job.id.0));
    while !std::fs::metadata(&spool).is_ok_and(|file| file.is_file() && file.len() >= 188) {
        let remaining = start_deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "no captured media before Stop; {}",
            observation.report()
        );
        step(app.wait(remaining.min(Duration::from_millis(50))));
    }
    if !app.screen().matches("id:play-bar-record").unwrap() {
        step(app.press("label:Video"));
    }
    observation.observe("before stop press", app.screen());
    step(app.press("id:play-bar-record"));
    let stop_timeout = Duration::from_secs(15);
    let stop_deadline = std::time::Instant::now() + crate::isolated::scaled_duration(stop_timeout);
    let finished = |job: &iptv_core::recording::Job| {
        matches!(
            job.status,
            iptv_core::recording::Status::Completed | iptv_core::recording::Status::Canceled
        )
    };
    step(
        app.wait_outside("recording status committed", stop_timeout, || {
            crate::isolated::open_database(&path)
                .and_then(|store| store.recording_jobs())
                .is_ok_and(|jobs| {
                    jobs.iter()
                        .any(|stopped| stopped.id == job.id && finished(stopped))
                })
        }),
    );
    // A Stop acknowledgement can precede the capture's commit. Run the
    // recordings store's one-second refresh after the commit is visible.
    step(app.run_for(Duration::from_secs(1)));
    let remaining = stop_deadline.saturating_duration_since(std::time::Instant::now())
        / crate::isolated::wait_scale();
    step(app.wait_until("idle record toggle", remaining, |screen| {
        observation.observe("await idle toggle", screen);
        screen
            .accessibility_state("id:play-bar-record")
            .is_ok_and(|s| s.pressed == Some(nsh_core::Checked::False) && !s.disabled)
    }));
    observation.observe("idle toggle acknowledged", app.screen());
    let jobs = crate::isolated::open_database(&path)
        .unwrap()
        .recording_jobs()
        .unwrap();
    assert_eq!(jobs.len(), 1, "{}", observation.report());
    assert!(
        finished(&jobs[0]),
        "assertion persisted snapshot: status={:?}, bytes={}, message={:?}; {}",
        jobs[0].status,
        jobs[0].bytes,
        jobs[0].message,
        observation.report()
    );
    assert!(!app.screen().matches("id:recordings-screen").unwrap());
    assert_eq!(iptv_app::player_opens(0), opens);
    server.join().unwrap();
}

#[test]
fn a_recordings_screen_opened_during_record_now_stays_open_after_save() {
    let Some(home) = isolated!() else { return };
    let (url, server) = local_capture();
    let (mut app, path, end) = capture_fixture(&home, Idiom::Pad, &url);
    step(app.press("text:A"));
    step(app.press("text:A"));
    step(app.wait_for_within("text:▶", Duration::from_secs(15)));
    step(app.press("label:Video"));
    step(app.wait_for("label:Record"));
    let pending = iptv_app::hold_writer();
    step(
        app.wait_outside("the writer is held", Duration::from_secs(5), || {
            pending.wait_entered(Duration::ZERO)
        }),
    );
    step(app.press("label:Record"));
    assert!(!app.screen().matches("id:recordings-screen").unwrap());
    step(app.press_key("m"));
    step(app.wait_for("id:player-controls >> text:Recordings"));
    step(app.press("id:player-controls >> text:Recordings"));
    step(app.wait_for("id:recordings-screen"));
    assert!(!app.screen().matches("id:recording-job").unwrap());
    drop(pending);
    refresh_after_capture(&mut app, &home, &path);
    assert_capture_end(&path, end);
    step(app.wait_for_within("id:recording-job", Duration::from_secs(15)));
    assert!(app.screen().matches("id:recordings-screen").unwrap());
    step(app.wait_for_within("label:/^Recording ·/", Duration::from_secs(15)));
    step(app.press("label:/^Stop recording ·/"));
    step(app.wait_outside("the capture finishes", Duration::from_secs(10), || {
        matches!(jobs(&path).as_slice(), [job] if job.status == iptv_core::recording::Status::Completed)
    }));
    step(app.run_for(Duration::from_secs(1)));
    step(app.wait_for_within("text:/Completed ·/", Duration::from_secs(10)));
    server.join().unwrap();
}

#[test]
fn one_recording_list_keeps_scheduled_and_finished_jobs_visible() {
    let Some(home) = isolated!() else { return };
    use iptv_core::recording::{JobId, Request, Status};
    let (mut app, _, _, _) = fixture_with_seed(
        &home,
        Idiom::Tv,
        "https://example.test/generated.ts",
        None,
        "en",
        |store, source| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let channel = store.load_channels(source, &Default::default()).unwrap()[0]
                .channel
                .id
                .as_str()
                .to_owned();
            for (n, status) in [Status::Scheduled, Status::Completed, Status::Failed]
                .into_iter()
                .enumerate()
            {
                let request = Request {
                    source: source.0,
                    channel: channel.clone(),
                    channel_name: "Generated channel".into(),
                    title: format!("Generated library job {}", n + 1),
                    start: now + 3600 * (n as i64 + 1),
                    end: now + 3600 * (n as i64 + 2),
                };
                let id = store
                    .schedule_recording(JobId(n as i64 + 1), &request, now)
                    .unwrap();
                if status != Status::Scheduled {
                    assert!(
                        store
                            .transition_recording(id, Status::Scheduled, status, 0, "")
                            .unwrap()
                    );
                }
            }
        },
    );
    step(app.open_guide_groups());
    step(app.press("label:Recordings"));
    step(app.wait_for("id:recording-job >> nth=2"));
    assert_eq!(app.screen().count("id:recording-status").unwrap(), 3);
    for label in ["Scheduled", "Completed", "Failed"] {
        assert!(
            app.screen()
                .matches(&format!("id:recording-job >> label:/^{label} ·/"))
                .unwrap_or(false)
                || app
                    .screen()
                    .matches(&format!("label:/^{label} · Generated library job/"))
                    .unwrap()
        );
    }
    for label in ["All", "Active", "Finished"] {
        assert_eq!(app.screen().count(&format!("text:{label}")).unwrap(), 0);
    }
    step(app.press_key("right"));
    step(app.press_key("left"));
    assert_eq!(app.screen().count("id:recording-job").unwrap(), 3);
}

/// The recorder publishes its menu snapshot independently of the database
/// commit and the library refresh. Wait before opening the menu once.
#[track_caller]
pub(super) fn wait_for_menu_jobs(
    app: &mut Headless,
    home: &crate::isolated::Home,
    expected: &[iptv_core::recording::Status],
) {
    let data = home.data_dir();
    step(app.wait_outside(
        "the recorder publishes the channel action",
        Duration::from_secs(15),
        || iptv_runtime::recordings::host::active_statuses(&data).as_deref() == Some(expected),
    ));
}

#[track_caller]
fn channel_menu_offering(app: &mut Headless, target: &str, item: &str) {
    step(app.long_press(target));
    step(app.wait_for(item));
}

/// Record now from the guide: the Record key and the channel menu start a
/// program on now, a repeated Record does not start it twice, and the
/// channel menu stops it.
#[test]
fn record_key_and_channel_menu_start_and_stop_a_program_on_now() {
    use iptv_core::recording::Status;
    let Some(home) = isolated!() else { return };
    let (url, server) = local_capture();
    let (mut app, path, end) = capture_fixture(&home, Idiom::Pad, &url);
    // A minute tick can shift the timeline and reuse a program cell during
    // the long press. Open the channel menu on the stable row header.
    let channel = "id:guide-channel >> text:A";
    let stop = "id:menu-panel >> label:/^Stop recording · Generated live program/";
    step(app.press_remote(nsh_tv::RemoteKey::Record));
    wait_for_jobs(&mut app, &path, "the Record key starts a job", |jobs| {
        jobs.len() == 1 && jobs[0].status.active()
    });
    assert_eq!(jobs(&path)[0].request.title, "Generated live program");
    assert!(!app.screen().matches("id:recordings-screen").unwrap());

    // Once the recorder lists the job, Record again only confirms it.
    wait_for_menu_jobs(&mut app, &home, &[Status::Recording]);
    channel_menu_offering(&mut app, channel, stop);
    step(app.back());
    step(app.wait_for_gone(stop, Duration::from_secs(2)));
    step(app.press_remote(nsh_tv::RemoteKey::Record));
    step(app.wait_for_within(
        "id:app-notice >> text:Recording started",
        Duration::from_secs(5),
    ));
    assert_eq!(
        jobs(&path).len(),
        1,
        "a repeated Record starts no second job"
    );

    channel_menu_offering(&mut app, channel, stop);
    step(app.press(stop));
    wait_for_jobs(&mut app, &path, "the channel menu stops it", |jobs| {
        jobs.len() == 1 && !jobs[0].status.active()
    });

    let record_now = "id:menu-panel >> label:/^Record now · Generated live program/";
    wait_for_menu_jobs(&mut app, &home, &[]);
    channel_menu_offering(&mut app, channel, record_now);
    step(app.press(record_now));
    wait_for_jobs(&mut app, &path, "Record now starts a new job", |jobs| {
        jobs.len() == 2 && jobs.iter().any(|j| j.status.active())
    });
    assert_capture_end(&path, end);
    wait_for_menu_jobs(&mut app, &home, &[Status::Recording]);
    channel_menu_offering(&mut app, channel, stop);
    step(app.press(stop));
    wait_for_jobs(&mut app, &path, "the second job stops", |jobs| {
        jobs.iter().all(|j| !j.status.active())
    });
    server.join().unwrap();
}

/// A job scheduled before scheduling was retired (#273) is offered for
/// cancellation from its program's channel menu.
#[test]
fn channel_menu_cancels_a_job_scheduled_before_scheduling_was_retired() {
    use iptv_core::recording::{JobId, Request, Status};
    let Some(home) = isolated!() else { return };
    let (mut app, path, source, expected) = fixture(
        &home,
        Idiom::Pad,
        "https://example.test/generated.ts",
        Some(GuideFixture::Listing("Generated future program")),
    );
    let (start, end) = expected.unwrap();
    let future = "role:cell[Generated future program]";
    step(app.wait_for(future));
    let mut store = crate::isolated::open_database(&path).unwrap();
    let channel = store.load_channels(source, &Default::default()).unwrap()[0]
        .channel
        .id
        .as_str()
        .to_owned();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    store
        .schedule_recording(
            JobId(1),
            &Request {
                source: source.0,
                channel,
                channel_name: "Generated channel".into(),
                title: "Generated future program".into(),
                start,
                end,
            },
            now,
        )
        .unwrap();
    drop(store);
    let cancel = "id:menu-panel >> label:/^Cancel recording · Generated future program/";
    wait_for_menu_jobs(&mut app, &home, &[Status::Scheduled]);
    channel_menu_offering(&mut app, future, cancel);
    assert!(
        !app.screen()
            .matches("id:menu-panel >> label:/^Record now/")
            .unwrap()
    );
    step(app.press(cancel));
    wait_for_jobs(&mut app, &path, "the scheduled job is canceled", |jobs| {
        jobs.len() == 1 && jobs[0].status == Status::Canceled
    });
}

#[test]
fn record_key_keeps_the_airing_when_focus_and_catalog_order_change() {
    let Some(home) = isolated!() else { return };
    let (url, _server) = local_capture();
    let catalog = |order: &str| {
        let mut playlist = String::from("#EXTM3U\n");
        for name in order.chars() {
            playlist.push_str(&format!("#EXTINF:-1 tvg-id=\"{name}\" group-title=\"Generated group\",{name}\n{url}?channel={name}\n"));
        }
        iptv_providers::m3u::parse_m3u(&playlist)
    };
    // A short, second-precision listing keeps the capture away from hour
    // boundaries and avoids reserving space for the one-hour fallback.
    let now = crate::support::now();
    let stop = now + 240;
    let xml = format!(
        r#"<tv><channel id="B"><display-name>B</display-name></channel>
        <programme channel="B" start="{}" stop="{}"><title>Generated B live</title></programme></tv>"#,
        iptv_epg::format_xmltv_time(now - 120),
        iptv_epg::format_xmltv_time(stop),
    );
    let initial = catalog("ABC");
    let b = initial.channels.items[1].id.as_str().to_owned();
    let (mut app, path, source, _) =
        fixture_with_seed(&home, Idiom::Pad, &url, None, "en", |store, source| {
            store
                .replace_catalog(source, &initial.groups, &initial.channels.items, &[], &[])
                .unwrap();
            install_guide(&home, store, source, xml);
        });
    step(app.wait_for("role:cell[Generated B live]"));
    step(app.wait_for("text:A"));
    step(app.press_key("enter"));
    step(app.wait_outside("A playing", Duration::from_secs(10), || {
        iptv_app::player_has_source(0)
    }));
    let opens = iptv_app::player_opens(0);
    step(app.press_key("down"));
    let held = iptv_app::hold_record_delivery();
    step(app.press_remote(nsh_tv::RemoteKey::Record));
    let mut command = None;
    step(app.wait_outside(
        "Record captured before delivery",
        Duration::from_secs(5),
        || {
            command = held.try_recv().ok();
            command.is_some()
        },
    ));
    let (captured, release) = command.unwrap();
    assert_eq!(captured, b);
    step(app.press_key("down"));
    step(app.wait_for("id:guide-header-details >> text:C"));
    let replacement = catalog("ACB");
    let mut db = crate::isolated::open_database(&path).unwrap();
    db.replace_catalog(
        source,
        &replacement.groups,
        &replacement.channels.items,
        &[],
        &[],
    )
    .unwrap();
    drop(db);
    assert!(jobs(&path).is_empty());
    release.send(()).unwrap();
    step(app.wait_outside(
        "B writes media after moving to third slot",
        Duration::from_secs(15),
        || {
            let snapshot = jobs(&path);
            let [job] = snapshot.as_slice() else {
                return false;
            };
            let spool = iptv_runtime::recordings::media_directory(&home.data_dir())
                .join(format!("{}.part", job.id.0));
            job.request.channel == b
                && job.status == iptv_core::recording::Status::Recording
                && std::fs::metadata(spool).is_ok_and(|file| file.len() >= 188)
        },
    ));
    app.run_for(Duration::from_secs(1)).unwrap();
    step(app.wait_for("role:cell[/^● /]"));
    let snapshot = jobs(&path);
    assert_eq!(snapshot.len(), 1);
    assert_eq!(snapshot[0].request.title, "Generated B live");
    assert_eq!(snapshot[0].request.end, stop);
    assert_eq!(iptv_app::player_opens(0), opens);
    assert!(iptv_app::player_has_source(0));
}

fn replaced_source(home: &crate::isolated::Home, pending_pin: bool) {
    let (url, _server) = local_capture();
    let (mut app, path, source, _) = fixture_with_seed(
        home,
        Idiom::Pad,
        &url,
        Some(GuideFixture::Listing("Generated future program")),
        "en",
        |store, source| {
            if pending_pin {
                crate::resume_favorites::set_pin(store);
                let channel = store.load_channels(source, &Default::default()).unwrap()[0]
                    .channel
                    .id
                    .clone();
                store
                    .set_parental_blocked(
                        &iptv_core::parental::Target::live(source.0, channel.as_str()),
                        true,
                    )
                    .unwrap();
            }
        },
    );
    step(app.wait_for("role:cell[Generated live program]"));
    let held = iptv_app::hold_record_delivery();
    step(app.press_remote(nsh_tv::RemoteKey::Record));
    let mut command = None;
    step(
        app.wait_outside("captured original source", Duration::from_secs(5), || {
            command = held.try_recv().ok();
            command.is_some()
        }),
    );
    let (channel, release) = command.unwrap();
    let mut release = Some(release);
    if pending_pin {
        release.take().unwrap().send(()).unwrap();
        step(app.wait_for_within(
            "id:parental-layer >> text:Enter parental PIN",
            Duration::from_secs(20),
        ));
    }
    let mut store = crate::isolated::open_database(&path).unwrap();
    let original = store.source(source).unwrap().unwrap().source;
    let incarnation = store.source_incarnation(source).unwrap();
    store.delete_source(source).unwrap();
    assert_eq!(store.add_source(&original).unwrap(), source);
    assert_ne!(store.source_incarnation(source).unwrap(), incarnation);
    let parsed = iptv_providers::m3u::parse_m3u(&format!(
        "#EXTM3U\n#EXTINF:-1 tvg-id=\"generated\" group-title=\"Generated group\",A\n{url}\n"
    ));
    assert_eq!(parsed.channels.items[0].id.as_str(), channel);
    store
        .replace_catalog(source, &parsed.groups, &parsed.channels.items, &[], &[])
        .unwrap();
    drop(store);
    if let Some(release) = release {
        release.send(()).unwrap();
    } else {
        crate::resume_favorites::unlock(&mut app);
    }
    step(app.wait_for_within(
        "id:app-notice >> text:Saved guide channel is unavailable",
        Duration::from_secs(20),
    ));
    assert!(jobs(&path).is_empty());
}

#[test]
fn replacing_a_source_before_record_delivery_refuses_the_original_airing() {
    let Some(home) = isolated!() else { return };
    replaced_source(&home, false);
}

#[test]
fn replacing_a_source_during_record_pin_approval_refuses_the_original_airing() {
    let Some(home) = isolated!() else { return };
    replaced_source(&home, true);
}

#[derive(Clone, Copy)]
enum RecordEntry {
    ChannelMenu,
    Details,
    PlayBar,
}

fn record_entry_refuses_replaced_source(home: &crate::isolated::Home, entry: RecordEntry) {
    use iptv_import::{EpgImport, GuideSink};
    use iptv_store_sqlite::{EpgStage, EpgWindow};

    let (url, _server) = local_capture();
    let (mut app, path, source, _) = fixture_with_seed(
        home,
        Idiom::Pad,
        &url,
        Some(GuideFixture::GapAfterMinutes(4)),
        "en",
        |store, source| {
            crate::resume_favorites::set_pin(store);
            if !matches!(entry, RecordEntry::PlayBar) {
                let channel = store.load_channels(source, &Default::default()).unwrap()[0]
                    .channel
                    .id
                    .clone();
                store
                    .set_parental_blocked(
                        &iptv_core::parental::Target::live(source.0, channel.as_str()),
                        true,
                    )
                    .unwrap();
            }
        },
    );
    let channel = {
        let store = crate::isolated::open_database(&path).unwrap();
        let rows = store.load_channels(source, &Default::default()).unwrap();
        rows[0].channel.id.clone()
    };
    let live_cell = "role:cell[Generated live program]";
    step(app.wait_for(live_cell));
    match entry {
        RecordEntry::ChannelMenu => {
            step(app.long_press(live_cell));
            step(app.press("id:menu-panel >> label:/^Record now · Generated live program/"));
        }
        RecordEntry::Details => {
            crate::personalization::open_program_menu(&mut app);
            step(app.press("id:menu-panel >> text:Details"));
            step(app.press("id:description-layer >> text:Record"));
        }
        RecordEntry::PlayBar => {
            step(app.press("text:A"));
            step(app.press("text:A"));
            step(app.wait_outside(
                "play bar has a native source",
                Duration::from_secs(10),
                || iptv_app::player_has_source(0),
            ));
            step(app.press("label:Video"));
            // Revalidate against the catalog on Record without first
            // invalidating the visible native playback fixture.
            let mut store = crate::isolated::open_database(&path).unwrap();
            store
                .set_parental_blocked(
                    &iptv_core::parental::Target::live(source.0, channel.as_str()),
                    true,
                )
                .unwrap();
            drop(store);
            step(app.press("id:play-bar-record"));
        }
    }
    step(app.wait_for_within(
        "id:parental-layer >> text:Enter parental PIN",
        Duration::from_secs(20),
    ));
    let mut store = crate::isolated::open_database(&path).unwrap();
    let original = store.source(source).unwrap().unwrap().source;
    let incarnation = store.source_incarnation(source).unwrap();
    // Keep the airing unchanged so only the playlist identity is replaced.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let window = EpgWindow::from(now, 2);
    let guide = store.load_epg(source, &window).unwrap();
    let stored = store.epg_guide(source).unwrap().unwrap();
    let (key, binding) = guide.bindings().next().unwrap();
    assert_eq!(key.as_str(), channel.as_str());
    let program = guide.program_at(key, now).unwrap().data();
    let feed = &stored.feeds[0].meta;
    let mut stage = EpgStage::create_in_store(&store, path.parent().unwrap()).unwrap();
    stage
        .begin_feed(binding.source, feed.config.priority, feed.config.store, now)
        .unwrap();
    stage.program(&binding.epg_id, &program).unwrap();
    stage.finish_feed().unwrap();
    store.delete_source(source).unwrap();
    assert_eq!(store.add_source(&original).unwrap(), source);
    assert_ne!(store.source_incarnation(source).unwrap(), incarnation);
    let parsed = iptv_providers::m3u::parse_m3u(&format!(
        "#EXTM3U\n#EXTINF:-1 tvg-id=\"generated\" group-title=\"Generated group\",A\n{url}\n"
    ));
    assert_eq!(parsed.channels.items[0].id, channel);
    store
        .replace_catalog(source, &parsed.groups, &parsed.channels.items, &[], &[])
        .unwrap();
    let import = EpgImport {
        bindings: vec![(key.clone(), binding.clone())],
        ..EpgImport::default()
    };
    store
        .replace_epg(source, &mut stage, &import, std::slice::from_ref(feed), 0)
        .unwrap();
    let replacement = store.load_epg(source, &window).unwrap();
    assert_eq!(replacement.program_at(key, now).unwrap().data(), program);
    drop(store);
    crate::resume_favorites::unlock(&mut app);
    step(app.wait_for_gone(
        "id:parental-layer >> text:Enter parental PIN",
        Duration::from_secs(20),
    ));
    step(app.wait_for_within(
        "id:app-notice >> text:Saved guide channel is unavailable",
        Duration::from_secs(20),
    ));
    let persisted = jobs(&path);
    assert!(
        persisted.is_empty(),
        "the replacement source was admitted: {persisted:?}"
    );
}

#[test]
fn channel_menu_record_pin_rejects_a_replaced_source() {
    let Some(home) = isolated!() else { return };
    record_entry_refuses_replaced_source(&home, RecordEntry::ChannelMenu);
}

#[test]
fn ordinary_details_record_pin_rejects_a_replaced_source() {
    let Some(home) = isolated!() else { return };
    record_entry_refuses_replaced_source(&home, RecordEntry::Details);
}

#[test]
fn play_bar_record_pin_rejects_a_replaced_source() {
    let Some(home) = isolated!() else { return };
    record_entry_refuses_replaced_source(&home, RecordEntry::PlayBar);
}

#[test]
fn stationary_long_press_keeps_the_airing_across_guide_rollover() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("IPTV_TEST_USE_ENGINE_WALL_CLOCK", "1"),
            ("IPTV_TEST_UTC_OFFSET_MINUTES", "0"),
            ("TZ", "UTC0"),
        ],
    ) else {
        return;
    };
    let start = crate::support::now().div_euclid(86_400) * 86_400 + 12 * 3600 - 1;
    let (mut app, _, _, _) = fixture_at(
        &home,
        Idiom::Pad,
        "https://example.test/generated.ts",
        Some(GuideFixture::Listing("Generated next program")),
        "en",
        |_, _| {},
        Some(start),
    );
    let live = "role:cell[Generated live program]";
    let next = "role:cell[Generated next program]";
    step(app.wait_for(live));
    step(app.wait_for(next));
    // Hold a stationary finger through the home window's noon shift.
    step(app.run_for(Duration::from_millis(800)));
    step(app.long_press_at(live, nsh_core::geometry::point(px(10.0), px(10.0))));
    step(app.wait_for("id:menu-panel >> text:Add to favorites"));
    step(app.wait_for("id:menu-panel >> label:/^Record now · Generated live program/"));
}
