//! Foreground refresh integration with synthetic local files; no network/provider data.
use crate::AppHeadlessExt;
use crate::headless::Headless;
use iptv_providers::{
    SecretUrl,
    model::{M3uSourceConfig, Source, SourceConfig},
};
use iptv_store_sqlite::{SourceId, SourcePolicy, Store};
use nsh_core::{Size, element::Root, prelude::*};
use nsh_engine::EngineConfig;
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
#[track_caller]
fn step(result: Result<(), String>) {
    if let Err(error) = result {
        panic!("{error}")
    }
}
fn playlist(label: &str, count: usize) -> String {
    let mut out = String::from("#EXTM3U\n");
    for i in 0..count {
        out.push_str(&format!(
            "#EXTINF:-1 group-title=\"News\",{label} {i}\nhttp://stream.example.test/{label}/{i}\n"
        ));
    }
    out
}
fn add(store: &mut Store, dir: &Path, label: &str, policy: SourcePolicy) -> (SourceId, PathBuf) {
    let file = dir.join(format!("{label}.m3u"));
    let text = playlist(label, 1);
    std::fs::write(&file, &text).unwrap();
    let id = store
        .add_source(&Source {
            name: format!("Synthetic {label}"),
            config: SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new(file.to_string_lossy()),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        })
        .unwrap();
    let m = iptv_providers::m3u::parse_m3u(&text);
    store
        .replace_catalog(id, &m.groups, &m.channels.items, &[], &[])
        .unwrap();
    store.set_source_policy(id, policy).unwrap();
    (id, file)
}
#[track_caller]
fn until(app: &mut Headless, what: &str, timeout: Duration, ready: impl Fn() -> bool) {
    step(crate::isolated::wait_outside(app, what, timeout, ready));
}
#[test]
fn startup_and_periodic_refresh_skip_disabled_sources_and_failures_keep_the_cache() {
    const REFRESH: &str = "id:playlist-actions-list >> text:Refresh now";
    let Some(home) = isolated!() else { return };
    let dir = crate::isolated::data_dir(home.path());
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("iptv.sqlite");
    let mut store = crate::isolated::open_database(&path).unwrap();
    // The native store uses real wall time to decide whether an import is due.
    // Seed old attempts so the manual app clock only has to drive the timer.
    store.set_clock(|| 1);
    let (a, file_a) = add(
        &mut store,
        home.path(),
        "A",
        SourcePolicy {
            refresh_on_start: false,
            ..Default::default()
        },
    );
    let (b, file_b) = add(&mut store, home.path(), "B", SourcePolicy::default());
    let (c, file_c) = add(
        &mut store,
        home.path(),
        "C",
        SourcePolicy {
            enabled: false,
            refresh_seconds: 1,
            ..Default::default()
        },
    );
    store.set_active_source(a).unwrap();
    drop(store);
    std::fs::write(&file_a, playlist("A", 2)).unwrap();
    std::fs::write(&file_b, playlist("B", 2)).unwrap();
    std::fs::write(&file_c, playlist("C", 2)).unwrap();
    let mut app = Headless::start_controlled(EngineConfig {
        viewport: Size::new(px(1920.0), px(1080.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    })
    .unwrap();
    step(app.wait_for_within("id:guide-row >> text:/^A 0$/", Duration::from_secs(20)));
    step(app.open_playlist_actions("Synthetic A"));
    step(app.wait_for("text:Show this playlist"));
    step(app.press("text:Show this playlist"));
    step(app.close_settings());
    // The cached guide can appear before the explicit Switch has finished.
    step(app.open_playlist_actions("Synthetic A"));
    step(app.wait_for_import("id:playlist-actions-list >> text:On screen now: back to the guide"));
    step(app.wait_for_import(REFRESH));
    step(app.back());
    step(app.close_settings());
    step(app.wait_for_within("id:guide-row >> text:/^A 0$/", Duration::from_secs(20)));
    until(
        &mut app,
        "background startup refresh",
        Duration::from_secs(10),
        || {
            crate::isolated::open_database(&path)
                .unwrap()
                .import_status(b)
                .unwrap()
                .counts
                .channels
                == 2
        },
    );
    let mut store = crate::isolated::open_database(&path).unwrap();
    assert_eq!(
        store.import_status(a).unwrap().counts.channels,
        1,
        "startup refresh is off; open the cached source"
    );
    assert_eq!(
        store.import_status(c).unwrap().counts.channels,
        1,
        "disabled source is not refreshed on startup"
    );
    std::fs::write(&file_a, playlist("A", 3)).unwrap();
    store
        .set_source_policy(
            a,
            SourcePolicy {
                refresh_seconds: 1,
                refresh_on_start: false,
                ..Default::default()
            },
        )
        .unwrap();
    let prior_success = store.import_status(a).unwrap().last_success_at;
    drop(store);
    // Switching to A above recorded `attempts[a]` in real wall-clock seconds
    // (`now_unix()`), while `fast_forward` moves only the manual app clock.
    // Wait for the wall-clock second to advance past `refresh_seconds: 1` so
    // the periodic tick always sees source A as due.
    let before_unix = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    while SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        <= before_unix
    {
        std::thread::sleep(Duration::from_millis(25));
    }
    // Exercise the production foreground timer with the app's manual clock.
    step(app.fast_forward(Duration::from_secs(60)));
    until(
        &mut app,
        "periodic refresh",
        Duration::from_secs(10),
        || {
            let status = crate::isolated::open_database(&path)
                .unwrap()
                .import_status(a)
                .unwrap();
            status.counts.channels == 3 && status.last_success_at > prior_success
        },
    );
    step(app.wait_for_import("text:A 2")); // Store commit precedes application of the refreshed UI.
    let mut store = crate::isolated::open_database(&path).unwrap();
    assert_eq!(store.import_status(c).unwrap().counts.channels, 1);
    store
        .set_source_policy(
            a,
            SourcePolicy {
                refresh_on_start: false,
                ..Default::default()
            },
        )
        .unwrap();
    drop(store);
    // A failed manual update keeps the successful catalog on screen and on disk.
    std::fs::write(&file_a, "#EXTM3U\n").unwrap();
    step(app.open_playlist_actions("Synthetic A"));
    // The store can commit before the app processes the import's final frame.
    step(app.wait_for_import(REFRESH));
    step(app.press(REFRESH));
    until(
        &mut app,
        "failed import status",
        Duration::from_secs(10),
        || {
            crate::isolated::open_database(&path)
                .unwrap()
                .import_status(a)
                .unwrap()
                .last_error
                .is_some()
        },
    );
    assert_eq!(
        crate::isolated::open_database(&path)
            .unwrap()
            .import_status(a)
            .unwrap()
            .counts
            .channels,
        3
    );
    // Manual refresh of a disabled source remains possible without enabling/showing it.
    step(app.open_playlist_actions("Synthetic C"));
    step(app.wait_for("text:Refresh now"));
    step(app.press("text:Refresh now"));
    until(
        &mut app,
        "explicit refresh of disabled source",
        Duration::from_secs(10),
        || {
            crate::isolated::open_database(&path)
                .unwrap()
                .import_status(c)
                .unwrap()
                .counts
                .channels
                == 2
        },
    );
    assert!(
        !crate::isolated::open_database(&path)
            .unwrap()
            .source_policy(c)
            .unwrap()
            .enabled
    );
    assert_eq!(
        crate::isolated::open_database(&path)
            .unwrap()
            .active_source()
            .unwrap(),
        Some(a)
    );
    // Its check box on the Playlists page hides it.
    step(app.wait_for_gone("id:playlists-task", Duration::from_secs(10)));
    step(app.press("id:settings-content >> role:checkbox[/^Synthetic A · /]"));
    until(
        &mut app,
        "fallback to an enabled source",
        Duration::from_secs(10),
        || {
            crate::isolated::open_database(&path)
                .unwrap()
                .active_source()
                .unwrap()
                == Some(b)
        },
    );
    step(app.press("text:Close"));
    step(app.wait_for("text:B 0"));
}
