//! Sharing a library with another device and importing one, as the user sees
//! it: the app on one side, a real peer over loopback QUIC and mDNS on the
//! other. Every press a side needs is in here, so one more would fail.
//!
//! Synthetic data only: generated playlists.

use crate::AppHeadlessExt;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use crate::device_signals::{node, report};
use crate::headless::Headless;
use crate::personalization::{self, step};
use iptv_providers::model::{M3uSourceConfig, Source, SourceConfig};
use iptv_providers::{ContentId, SecretUrl};
use iptv_store_sqlite::{SourceId, SourcePolicy, Store};
use iptv_sync::nearby::{Announcement, NearbyNetwork, browse};
use iptv_sync::transport::{
    ImportSource, ReceiveSession, ShareEvent, ShareSession, SyncCancel, TransportMode, import,
};
use iptv_sync::{SyncScope, SyncState, SyncTicket};
use nsh_core::{EventKind, EventPayload, Size, element::Root, prelude::*};
use nsh_engine::EngineConfig;

const WAIT: Duration = Duration::from_secs(20);

/// Runs the other device on its own thread; its result arrives when done.
fn peer<T, F>(work: impl FnOnce() -> F + Send + 'static) -> Receiver<T>
where
    T: Send + 'static,
    F: Future<Output = T>,
{
    let (done, result) = channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _ = done.send(runtime.block_on(work()));
    });
    result
}

#[track_caller]
fn finished<T>(app: &mut Headless, what: &str, result: &Receiver<T>) -> T {
    let mut value = None;
    step(app.wait_outside(what, WAIT, || {
        value = value.take().or_else(|| result.try_recv().ok());
        value.is_some()
    }));
    value.unwrap()
}

/// Adds a playlist opened from the link `url`.
fn add_linked(store: &mut Store, name: &str, url: &str) -> SourceId {
    let source = store.add_source(&Source {
        name: name.into(),
        config: SourceConfig::M3u(M3uSourceConfig {
            location: SecretUrl::new(url),
            user_agent: None,
            referrer: None,
            origin: None,
        }),
    });
    source.unwrap()
}

/// The app with a playlist from a link and one from a file, sharing them:
/// Settings → Playlists, then one press.
fn share(here: &str, network: &str, form: &str) -> Option<personalization::Fixture> {
    let env = [
        ("IPTV_TEST_SYNC_NETWORK", network),
        ("IPTV_TEST_DEVICE_SIGNALS", "1"),
    ];
    let home = crate::isolated::run_with_env(here, &env)?;
    let mut fixture = personalization::launch_prepared(
        home,
        iptv_settings::Settings::new(),
        |path, _| {
            let mut store = crate::isolated::open_database(path).unwrap();
            let url = "https://synthetic.invalid/study.m3u";
            let linked = add_linked(&mut store, "Study playlist", url);
            let by_hand = SourcePolicy {
                refresh_on_start: false,
                ..Default::default()
            };
            store.set_source_policy(linked, by_hand).unwrap();
            let channel = ContentId::from_stored("study-1");
            store.set_favorite(linked, &channel, true).unwrap();
        },
        |_| {},
        |_| {},
    );
    let app = &mut fixture.app;
    if form != "desktop" {
        report(app, form, false, false);
    }
    step(app.open_settings_playlists());
    step(app.press("id:settings-content >> text:Share with another device"));
    step(app.wait_for_within("id:sync-qr-code", WAIT));
    Some(fixture)
}

/// The linked playlist went over with its favorite; the file's did not.
#[track_caller]
fn assert_study_library(state: &SyncState) {
    let names: Vec<_> = state.sources.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Study playlist"]);
    assert_eq!(state.favorites.len(), 1);
}

#[test]
fn a_device_that_scans_the_shared_code_gets_the_library_with_no_further_press() {
    fn here() {}
    let Some(mut fixture) = share(std::any::type_name_of_val(&here), "app-scan", "desktop") else {
        return;
    };
    let app = &mut fixture.app;
    // The text of the code on screen.
    step(app.press("id:sync-send-code"));
    step(app.wait_for("id:sync-send-code >> text:Copied"));
    let code = app.screen().clipboard().unwrap().to_owned();
    let imported = peer(async move || {
        let source = ImportSource::Ticket(SyncTicket::decode(&code).unwrap());
        let cancel = SyncCancel::new();
        let mode = TransportMode::LoopbackOnly;
        let import = import(mode, &source, "Phone", WAIT, cancel, |_| {
            panic!("a scanned code asks for no number")
        });
        let import = import.await.unwrap();
        let state = import.state.clone();
        import.finish(true).await;
        state
    });
    step(app.wait_for_within("text:Phone has your library", WAIT));
    let state = finished(app, "the phone's import", &imported);
    assert_study_library(&state);
}

#[test]
fn a_nearby_device_gets_the_library_after_one_approval_against_the_same_number() {
    fn here() {}
    let Some(mut fixture) = share(std::any::type_name_of_val(&here), "app-near", "desktop") else {
        return;
    };
    let app = &mut fixture.app;
    let (show, number) = channel();
    let imported = peer(async move || {
        let mut nearby = browse(&NearbyNetwork::loopback("app-near"), SyncCancel::new()).unwrap();
        let found = nearby.wait_for(|found| !found.is_empty()).await.unwrap()[0].clone();
        let source = ImportSource::Nearby(found);
        let cancel = SyncCancel::new();
        let mode = TransportMode::LoopbackOnly;
        let import = import(mode, &source, "Living Room", WAIT, cancel, move |code| {
            show.send(code).unwrap();
        });
        let import = import.await.unwrap();
        let state = import.state.clone();
        import.finish(true).await;
        state
    });
    step(app.wait_for_within("text:Living Room wants your library", WAIT));
    let number = finished(app, "the number on the other device", &number);
    let (first, rest) = number.split_at(3);
    assert!(
        app.screen()
            .matches(&format!("text:{first} {rest}"))
            .unwrap(),
        "this device shows {number} too"
    );
    assert!(imported.try_recv().is_err(), "nothing goes out unapproved");
    step(app.press("id:sync-approve"));
    step(app.wait_for_within("text:Living Room has your library", WAIT));
    let state = finished(app, "the living room's import", &imported);
    assert_study_library(&state);
}

#[test]
fn a_phone_that_scans_the_new_tvs_code_sends_the_library_with_no_further_press() {
    fn here() {}
    let Some(mut fixture) = share(std::any::type_name_of_val(&here), "app-send", "phone") else {
        return;
    };
    let app = &mut fixture.app;
    let (show, code) = channel();
    let received = peer(async move || {
        let (events, _admitted) = tokio::sync::mpsc::unbounded_channel();
        let mode = TransportMode::LoopbackOnly;
        let session = ReceiveSession::start(mode, "Bedroom TV", events).await;
        let session = session.unwrap();
        show.send(session.ticket().encode()).unwrap();
        let import = session.serve(Duration::from_secs(120), SyncCancel::new());
        let import = import.await.unwrap();
        let state = import.state.clone();
        import.finish(true).await;
        state
    });
    step(app.press("id:sync-scan-code"));
    see_code(app, &code);
    step(app.wait_for_within("text:Bedroom TV has your library", WAIT));
    let state = finished(app, "the TV's import", &received);
    assert_study_library(&state);
}

#[test]
fn a_waiting_tv_gets_the_library_once_its_number_is_typed() {
    fn here() {}
    let Some(mut fixture) = share(std::any::type_name_of_val(&here), "app-num", "desktop") else {
        return;
    };
    let app = &mut fixture.app;
    let (show, number) = channel();
    let received = peer(async move || {
        let (events, _admitted) = tokio::sync::mpsc::unbounded_channel();
        let mode = TransportMode::LoopbackOnly;
        let session = ReceiveSession::start(mode, "Bedroom TV", events).await;
        let session = session.unwrap();
        show.send(session.number().to_owned()).unwrap();
        let (device, port) = session.announcement().unwrap();
        let network = NearbyNetwork::loopback("app-num");
        let _announced = Announcement::start(&network, &device, port).unwrap();
        let import = session.serve(Duration::from_secs(120), SyncCancel::new());
        let import = import.await.unwrap();
        let state = import.state.clone();
        import.finish(true).await;
        state
    });
    step(app.wait_for_within("id:sync-nearby-device >> text:Bedroom TV", WAIT));
    step(app.press("id:sync-nearby-device"));
    step(app.wait_for("text:Enter the number on Bedroom TV"));
    let number = finished(app, "the number on the TV", &number);
    for digit in number.chars() {
        step(app.press_key(&digit.to_string()));
    }
    step(app.wait_for_within("text:Bedroom TV has your library", WAIT));
    let state = finished(app, "the TV's import", &received);
    assert_study_library(&state);
}

const STUDY: &str = "#EXTM3U\n\
    #EXTINF:-1 group-title=\"News\",Shared One\nhttp://stream.example.test/1\n\
    #EXTINF:-1 group-title=\"News\",Shared Two\nhttp://stream.example.test/2\n";

/// Another device with one playlist, sharing it. It approves whoever asks;
/// its code and the number it showed arrive on the channels.
struct Sharer {
    code: Receiver<String>,
    number: Receiver<String>,
    shared: Receiver<String>,
}

/// `playlist` is what its provider answers, none being an error.
fn sharer(
    home: &std::path::Path,
    network: Option<&'static str>,
    playlist: impl Fn() -> Option<&'static str> + Send + Sync + 'static,
) -> Sharer {
    let port = crate::cov_settings_wizard::serve(move |_| playlist());
    let mut store = Store::open(home.join("other-device.sqlite")).unwrap();
    let url = format!("http://127.0.0.1:{port}/study.m3u");
    add_linked(&mut store, "Study playlist", &url);
    let state = store.export_sync_state(SyncScope::ALL).unwrap();
    let (show, code) = channel();
    let (show_number, number) = channel();
    let shared = peer(async move || {
        let (events, mut asked) = tokio::sync::mpsc::unbounded_channel();
        let mode = TransportMode::LoopbackOnly;
        let session = ShareSession::start(mode, state, SyncScope::ALL, "Study PC", events);
        let session = session.await.unwrap();
        show.send(session.ticket().encode()).unwrap();
        let _announced = network.map(|tag| {
            let (device, port) = session.announcement().unwrap();
            Announcement::start(&NearbyNetwork::loopback(tag), &device, port).unwrap()
        });
        tokio::spawn(async move {
            while let Some(event) = asked.recv().await {
                if let ShareEvent::Request(request) = event {
                    show_number.send(request.code).unwrap();
                    request.answer.send(true).unwrap();
                }
            }
        });
        let shared = session.serve(Duration::from_secs(120), SyncCancel::new());
        shared.await.unwrap().device_name
    });
    Sharer {
        code,
        number,
        shared,
    }
}

/// A first run, with Import chosen on the welcome page.
fn first_run(form: &str, size: (f32, f32)) -> Headless {
    let config = EngineConfig {
        viewport: Size::new(px(size.0), px(size.1)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    let mut app = Headless::start_controlled(config).unwrap();
    step(app.wait_for("id:wizard-welcome"));
    if form != "desktop" {
        report(&mut app, form, false, false);
    }
    step(app.press("text:Import from another device"));
    step(app.wait_for("id:device-sync-screen"));
    app
}

/// The wizard and the Import screen are gone and the guide lists the channels.
#[track_caller]
fn lands_in_the_guide(app: &mut Headless) {
    step(app.wait_for_within("text:Library imported from Study PC", WAIT));
    step(app.wait_for_import("text:Shared One"));
    step(app.wait_for_gone("id:device-sync-screen", WAIT));
    step(app.wait_for_gone("id:wizard-welcome", WAIT));
}

#[test]
fn a_new_phone_that_sees_the_code_lands_in_the_guide_with_no_further_press() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("IPTV_TEST_DEVICE_SIGNALS", "1")],
    ) else {
        return;
    };
    // A provider that answers when told to.
    let (ask, asked) = channel();
    let (answer, told) = channel::<()>();
    let told = std::sync::Mutex::new(told);
    let other = sharer(home.path(), None, move || {
        let _ = ask.send(());
        let _ = told.lock().unwrap().recv();
        Some(STUDY)
    });
    let mut app = first_run("phone", (792.0, 360.0));
    see_code(&mut app, &other.code);
    finished(&mut app, "the provider to be asked", &asked);
    finished(&mut app, "the other device to be done", &other.shared);
    // The playlist is there, but nothing to watch yet.
    step(app.wait_for_within("id:sync-loading", WAIT));
    assert!(!app.screen().matches("text:Channel 1").unwrap());
    // The guide's empty message stays mounted behind the Import screen.
    // It must not be exposed to the viewer while the provider is loading.
    assert!(
        app.screen()
            .accessibility(Some("text:This group has no channels."))
            .unwrap()
            .is_none()
    );
    drop(answer);
    lands_in_the_guide(&mut app);
    assert!(other.number.try_recv().is_err(), "nobody had to approve");
}

#[test]
fn a_first_library_whose_provider_fails_opens_the_playlists_and_no_placeholder() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("IPTV_TEST_DEVICE_SIGNALS", "1")],
    ) else {
        return;
    };
    let other = sharer(home.path(), None, || None);
    let mut app = first_run("phone", (792.0, 360.0));
    see_code(&mut app, &other.code);
    step(app.wait_for_import("id:playlists-screen >> text:Study playlist"));
    step(app.wait_for_gone("id:device-sync-screen", WAIT));
    assert!(!app.screen().matches("id:wizard-welcome").unwrap());
    assert!(!app.screen().matches("text:Channel 1").unwrap());
}

/// The other device's code comes into the camera's view.
#[track_caller]
fn see_code(app: &mut Headless, shown: &Receiver<String>) {
    step(app.wait_for("id:sync-viewfinder"));
    let code = finished(app, "the other device's code", shown);
    app.engine().control().dispatch_event(
        node(app, "sync-viewfinder"),
        EventKind::NativeEvent,
        EventPayload::Native {
            name: "code".into(),
            data: serde_json::json!({ "code": code }),
        },
    );
}

#[test]
fn a_new_tv_picks_the_nearby_device_with_one_press_of_the_remote() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_SYNC_NETWORK", "app-tv"),
        ],
    ) else {
        return;
    };
    let mut app = first_run("tv", (960.0, 540.0));
    step(app.wait_for("id:sync-waiting"));
    assert!(!app.screen().matches("id:sync-viewfinder").unwrap());
    // For a phone that has the library.
    step(app.wait_for_within("id:sync-qr-code", WAIT));
    assert!(!app.screen().matches("id:sync-paste-code").unwrap());
    let other = sharer(home.path(), Some("app-tv"), || Some(STUDY));
    step(app.wait_for_within("id:sync-nearby-device >> text:Study PC", WAIT));
    step(app.press_key("enter"));
    lands_in_the_guide(&mut app);
    finished(&mut app, "the number to approve", &other.number);
    finished(&mut app, "the other device to be done", &other.shared);
}

#[test]
fn a_pasted_text_that_is_no_code_says_so_and_closing_returns_to_the_welcome_page() {
    let Some(_home) = isolated!() else { return };
    let mut app = first_run("desktop", (1280.0, 720.0));
    app.set_clipboard(None);
    step(app.press("id:sync-paste-code"));
    step(app.wait_for("id:sync-notice"));
    app.set_clipboard(Some("not a code".to_owned()));
    step(app.press("id:sync-paste-code"));
    step(app.wait_for("id:sync-failure"));
    step(app.press("id:sync-again"));
    step(app.wait_for("id:sync-waiting"));
    step(app.press("text:Close"));
    step(app.wait_for_gone("id:device-sync-screen", WAIT));
    assert!(app.screen().matches("id:wizard-welcome").unwrap());
}
