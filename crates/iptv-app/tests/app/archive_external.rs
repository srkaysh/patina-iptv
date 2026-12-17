//! Generated catch-up choices use one policy through ordinary guide inputs.
#[cfg(target_os = "linux")]
use crate::external_player_fixture::Player;
use crate::{
    external_player_fixture::wait_for_external,
    headless::Headless,
    personalization::{self, Fixture, step},
    support::Server,
};
use iptv_settings::{Settings, Value};
use nsh_core::{MountItem, platform::Idiom};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

const WAIT: Duration = Duration::from_secs(10);
type Sources = Arc<Mutex<Vec<String>>>;

#[test]
fn external_completion_is_observed_without_a_ui_batch() {
    use nsh_core::{
        element::{Component, NoEvent, Root, Scope},
        prelude::*,
    };
    use std::{
        cell::Cell,
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
    };

    let Some(_home) = isolated!() else { return };
    struct Quiet;
    impl Component for Quiet {
        type Props = ();
        type Event = NoEvent;

        fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
            text("Generated quiet fixture")
        }
    }
    let mut app =
        Headless::start_controlled(nsh_engine::EngineConfig::new(Root::of::<Quiet>())).unwrap();
    step(app.first_render());
    let completed = Arc::new(AtomicBool::new(false));
    let observed = completed.clone();
    let (start, started) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        if started.recv().is_ok() {
            // No engine handle or UI callback: just the external completion.
            completed.store(true, Ordering::Release);
        }
    });
    let first = Cell::new(true);
    let result = wait_for_external(
        &mut app,
        "external completion without a UI batch",
        Duration::from_millis(200),
        || {
            if first.replace(false) {
                start.send(()).unwrap();
                return false;
            }
            observed.load(Ordering::Acquire)
        },
    );
    drop(start);
    worker.join().unwrap();
    step(result);
    let missing = wait_for_external(
        &mut app,
        "missing external completion",
        Duration::from_millis(20),
        || false,
    )
    .unwrap_err();
    assert!(missing.starts_with("missing external completion never happened in "));
}

struct Streams {
    _server: Server,
    _requests: Sources,
}

#[cfg(target_os = "linux")]
impl Streams {
    fn requests(&self) -> Vec<String> {
        self._requests.lock().unwrap().clone()
    }
}

fn start(home: crate::isolated::Home, external_sport: bool) -> (Fixture, Streams, Sources, i64) {
    let now = crate::support::now().div_euclid(60) * 60;
    let requests: Sources = Arc::default();
    let received = requests.clone();
    // The relay sniffs bytes and rejects unknown printable text. Serve a
    // generated HLS playlist and its transport packet, rather than prose.
    let manifest = concat!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n",
        "#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\nsegment.ts\n#EXT-X-ENDLIST\n",
    );
    let mut packet = vec![0u8; 188];
    packet[..4].copy_from_slice(&[0x47, 0x01, 0x01, 0x10]);
    let server = Server::start_with(
        &[
            ("/one.ts", manifest.into()),
            ("/two.ts", manifest.into()),
            ("/segment.ts", String::from_utf8(packet).unwrap()),
        ],
        move |target| received.lock().unwrap().push(target.into()),
    );
    let guide = home.path().join("generated.xml");
    let mut xml = String::from("<tv>");
    for (id, suffix) in [("one", "A"), ("two", "B")] {
        xml.push_str(&format!(
            "<channel id=\"{id}\"><display-name>Local {suffix}</display-name></channel>"
        ));
        for slot in -2..=1 {
            let start = now - 1200 + i64::from(slot) * 3600;
            xml.push_str(&format!(
                "<programme channel=\"{id}\" start=\"{}\" stop=\"{}\">\
                 <title>Generated {suffix} {slot}</title></programme>",
                iptv_epg::format_xmltv_time(start),
                iptv_epg::format_xmltv_time(start + 3600)
            ));
        }
    }
    std::fs::write(&guide, xml + "</tv>").unwrap();
    let playlist = format!(
        "#EXTM3U\n\
         #EXTINF:-1 tvg-id=\"one\" group-title=\"News\" catchup=\"shift\" catchup-days=\"3\",Local A\n{}\n\
         #EXTINF:-1 tvg-id=\"two\" group-title=\"Sport\" catchup=\"shift\" catchup-days=\"3\",Local B\n{}\n",
        server.url("/one.ts"),
        server.url("/two.ts")
    );
    let mut settings = Settings::new();
    for (key, value) in [
        ("general.resume_last_channel", Value::Bool(false)),
        ("guide.autoplay", Value::Bool(false)),
        ("guide.stay_on_guide", Value::Bool(true)),
        ("epg.update", Value::choice("on_request")),
        ("parental.unlock_window", Value::choice("every_time")),
    ] {
        settings.set(key, value).unwrap();
    }
    let sources: Sources = Arc::default();
    let observed = sources.clone();
    let mut fixture = personalization::launch_playlist(
        home,
        settings,
        &playlist,
        |path, source| {
            let mut store = crate::isolated::open_database(path).unwrap();
            store
                .set_guide_sources(
                    source,
                    &[iptv_store_sqlite::GuideSource {
                        feed: iptv_epg::FeedId(355),
                        provider_index: None,
                        url: iptv_providers::SecretUrl::new(guide.to_string_lossy()),
                        name: Some("Generated archive guide".into()),
                        enabled: true,
                        shift_minutes: 0,
                    }],
                )
                .unwrap();
            for group in store.groups(source, None).unwrap() {
                if group.name == "News" || (external_sport && group.name == "Sport") {
                    store
                        .set_guide_group_preference(
                            source,
                            group.id.as_str(),
                            iptv_core::organization::GroupPreference::ExternalPlayer(true),
                        )
                        .unwrap();
                }
            }
        },
        |config| config.environment.idiom = Idiom::Tv,
        move |app| {
            app.observe(move |_, batch| {
                for item in &batch.items {
                    if let MountItem::ComponentProps { props, .. } = item {
                        for (name, value) in props {
                            if name.as_ref() == "source"
                                && let Some(source) = value
                            {
                                let source = crate::support::upstream_source(source);
                                if let Some(url) = source["url"].as_str() {
                                    observed.lock().unwrap().push(url.into());
                                }
                            }
                        }
                    }
                }
            })
        },
    );
    step(fixture.app.wait_for_within("text:Generated A 0", WAIT));
    personalization::group(&mut fixture.app, "News");
    (
        fixture,
        Streams {
            _server: server,
            _requests: requests,
        },
        sources,
        now - 4800,
    )
}

fn previous(app: &mut Headless) {
    step(app.press_key("home"));
    step(app.press_key("left"));
    step(app.wait_for("text:Generated A -1"));
}

fn menu_replay(app: &mut Headless) {
    personalization::open_program_menu_with_keys(app);
    step(app.wait_for("id:menu-panel >> text:Play from the beginning"));
    step(app.press("id:menu-panel >> text:Play from the beginning"));
}

fn back_to_guide(app: &mut Headless) {
    for _ in 0..4 {
        if app.screen().layout_nodes().iter().any(|node| {
            node.test_id.as_deref() == Some("video-player")
                && !node.hidden
                && (100.0..1900.0).contains(&node.bounds.size.width.0)
        }) {
            return;
        }
        step(app.back());
    }
    panic!("Back did not restore the guide preview");
}

fn exact_archive(url: &str, start: i64) {
    assert!(url.contains("/one.ts?"), "channel one's archive: {url}");
    assert!(
        url.split('?')
            .nth(1)
            .unwrap()
            .split('&')
            .any(|pair| pair == format!("utc={start}")),
        "captured occurrence: {url}"
    );
}

#[test]
fn both_archive_entries_fall_back_once_without_an_external_handler() {
    let Some(home) = isolated!() else { return };
    iptv_app::set_external_player_handler(Some(false));
    let (mut fixture, _server, sources, at) = start(home, false);
    let app = &mut fixture.app;
    for menu in [false, true] {
        previous(app);
        let before = iptv_app::player_opens(0);
        let published = sources.lock().unwrap().len();
        if menu {
            menu_replay(app);
        } else {
            step(app.press_key("enter"));
        }
        step(app.wait_outside("one internal archive open", WAIT, || {
            iptv_app::player_opens(0) == before + 1 && sources.lock().unwrap().len() > published
        }));
        exact_archive(sources.lock().unwrap().last().unwrap(), at);
        assert_eq!(iptv_app::player_opens(0), before + 1);
        // The missing-handler reset offer can stay over the guide. Dismiss it
        // before returning from full screen, without changing the preference.
        if app.screen().matches("id:menu-panel").unwrap() {
            step(app.back());
        }
        back_to_guide(app);
    }
}

#[test]
fn a_menu_archive_waits_for_parental_pin_and_cancel_opens_nothing() {
    let Some(home) = isolated!() else { return };
    iptv_app::set_external_player_handler(Some(false));
    let (mut fixture, _server, sources, at) = start(home, false);
    let app = &mut fixture.app;
    personalization::menu(app, "Protect channel with PIN");
    let pin = |app: &mut Headless| {
        for digit in ["2", "4", "6", "8"] {
            step(app.press_key(digit));
        }
        step(app.press("id:parental-layer >> text:Continue"));
    };
    step(app.wait_for("id:parental-layer >> text:Choose a new PIN"));
    pin(app);
    step(app.wait_for("id:parental-layer >> text:Confirm new PIN"));
    pin(app);
    step(app.wait_for_within(
        "id:parental-layer >> text:Save your recovery code",
        Duration::from_secs(20),
    ));
    step(app.press("text:I saved the code"));
    // The PIN setup resumes the pending block on the store worker.
    step(app.wait_for("text:Content blocked"));
    personalization::menu(app, "Manage PIN-protected content…");
    step(app.wait_for("text:Blocked content"));
    step(app.press("text:Lock now"));
    previous(app);
    let before = iptv_app::player_opens(0);
    let check = iptv_runtime::boundary_delay::hold_next("store_results", "parental_check");
    menu_replay(app);
    step(
        app.wait_outside("archive PIN check reached its reply boundary", WAIT, || {
            check.is_entered()
        }),
    );
    personalization::group(app, "Sport");
    step(app.wait_for("id:guide-row >> label:Local B"));
    let discarded =
        iptv_runtime::boundary_delay::hold_next("store_results", "parental_check_discarded");
    check.release();
    step(
        app.wait_outside("superseded archive PIN check discarded", WAIT, || {
            discarded.is_entered()
        }),
    );
    discarded.release();
    assert!(
        !app.screen()
            .matches("id:parental-layer >> text:Enter parental PIN")
            .unwrap()
    );
    assert_eq!(iptv_app::player_opens(0), before);
    assert!(sources.lock().unwrap().is_empty());

    personalization::group(app, "News");
    step(app.wait_for("id:guide-row >> label:Local A"));
    previous(app);
    menu_replay(app);
    step(app.wait_for("id:parental-layer >> text:Enter parental PIN"));
    assert_eq!(iptv_app::player_opens(0), before);
    assert!(
        !app.screen()
            .matches("id:menu-panel >> text:Turn off external player")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("text:No external player is installed, so this channel plays here.")
            .unwrap()
    );
    step(app.press("id:parental-cancel"));
    assert_eq!(iptv_app::player_opens(0), before);
    assert!(
        !app.screen()
            .matches("id:menu-panel >> text:Turn off external player")
            .unwrap()
    );
    menu_replay(app);
    step(app.wait_for("id:parental-layer >> text:Enter parental PIN"));
    pin(app);
    step(
        app.wait_outside("authorized captured archive published", WAIT, || {
            iptv_app::player_opens(0) == before + 1 && !sources.lock().unwrap().is_empty()
        }),
    );
    exact_archive(sources.lock().unwrap().last().unwrap(), at);
    assert_eq!(iptv_app::player_opens(0), before + 1);
}

#[test]
fn fullscreen_restart_keeps_the_playing_channel_outside_the_browse_group() {
    let Some(home) = isolated!() else { return };
    iptv_app::set_external_player_handler(Some(false));
    let (mut fixture, _server, sources, at) = start(home, true);
    let app = &mut fixture.app;
    previous(app);
    step(app.press_key("enter"));
    step(
        app.wait_outside("first captured archive playing", WAIT, || {
            !sources.lock().unwrap().is_empty()
        }),
    );
    // Only hosts that support external playback offer a reset and show a
    // fallback notice. Clear the News notice before testing Sport's policy.
    if cfg!(any(target_os = "android", target_os = "linux")) {
        let fallback = "text:No external player is installed, so this channel plays here.";
        step(app.wait_for(fallback));
        if app.screen().matches("id:menu-panel").unwrap() {
            step(app.back());
        }
        step(app.run_until("fallback notice expires", WAIT, |screen| {
            !screen.matches(fallback).unwrap()
        }));
    }
    back_to_guide(app);
    personalization::group(app, "Sport");
    // The ordinary fullscreen shortcut keeps channel A while the guide is on B.
    step(app.press_key("f"));
    for nested in [false, true] {
        step(app.press_key("shift+f10"));
        step(app.wait_for("id:menu-panel >> text:Play from the beginning"));
        if nested {
            step(app.press("id:menu-panel >> text:Channel actions…"));
            step(app.wait_for("id:menu-panel >> text:More options"));
            step(app.press("id:menu-panel >> text:More options"));
            step(app.wait_for("id:menu-panel >> text:Play from the beginning"));
            step(app.back());
            step(app.wait_for("id:menu-panel >> text:More options"));
            step(app.press("id:menu-panel >> text:More options"));
            step(app.wait_for("id:menu-panel >> text:Play from the beginning"));
        }
        let before = iptv_app::player_opens(0);
        let published = sources.lock().unwrap().len();
        step(app.press("id:menu-panel >> text:Play from the beginning"));
        step(
            app.wait_outside("one restart of the captured playing channel", WAIT, || {
                iptv_app::player_opens(0) == before + 1 && sources.lock().unwrap().len() > published
            }),
        );
        exact_archive(sources.lock().unwrap().last().unwrap(), at + 3600);
        assert_eq!(iptv_app::player_opens(0), before + 1);
        assert!(
            !app.screen()
                .matches("id:menu-panel >> text:Turn off external player")
                .unwrap()
        );
        assert!(
            !app.screen()
                .matches("text:No external player is installed, so this channel plays here.")
                .unwrap(),
            "the playing channel must not borrow Sport's external-player preference"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn fullscreen_same_group_restart_transfers_the_captured_player_once() {
    let Some(home) = isolated!() else { return };
    let player = Player::start(home.path());
    // Start internally, then make the generated external handler available.
    // Environment setup above precedes all app/mock-server threads.
    iptv_app::set_external_player_handler(Some(false));
    let (mut fixture, server, sources, at) = start(home, false);
    let app = &mut fixture.app;
    previous(app);
    step(app.press_key("enter"));
    step(
        app.wait_outside("internal archive prepared before transfer", WAIT, || {
            !sources.lock().unwrap().is_empty()
        }),
    );
    if app.screen().matches("id:menu-panel").unwrap() {
        step(app.back());
    }
    iptv_app::set_external_player_handler(Some(true));
    let internal = iptv_app::player_opens(0);
    let requests = server.requests().len();
    step(app.press_key("shift+f10"));
    step(app.wait_for("id:menu-panel >> text:Play from the beginning"));
    step(app.press("id:menu-panel >> text:Play from the beginning"));
    player.wait_until(
        app,
        &|| server.requests().len(),
        "same-group full-screen choice admitted externally",
        || player.count("admitted") == 1,
    );
    step(
        app.wait_outside("native source retired for the handoff", WAIT, || {
            !iptv_app::player_has_source(0)
        }),
    );
    assert_eq!(player.count("launched"), 1);
    assert_eq!(player.count("rejected"), 0);
    assert_eq!(
        iptv_app::player_opens(0),
        internal,
        "transfer retires native playback without reopening it"
    );
    assert_eq!(server.requests().len(), requests + 1);
    exact_archive(server.requests().last().unwrap(), at + 3600);
    drop(player);
}

#[cfg(target_os = "linux")]
#[test]
fn both_archive_entries_handoff_once_and_a_superseded_group_never_reaches_upstream() {
    let Some(home) = isolated!() else { return };
    let player = Player::start(home.path());
    let (mut fixture, server, _sources, at) = start(home, false);
    let app = &mut fixture.app;
    let internal = iptv_app::player_opens(0);
    for (index, menu) in [false, true].into_iter().enumerate() {
        previous(app);
        if menu {
            menu_replay(app);
        } else {
            step(app.press_key("enter"));
        }
        player.wait_until(
            app,
            &|| server.requests().len(),
            "one admitted synthetic external player",
            || player.count("admitted") == index + 1,
        );
        assert_eq!(player.count("launched"), index + 1);
        assert_eq!(
            iptv_app::player_opens(0),
            internal,
            "handoff starts no internal player"
        );
        let requests = server.requests();
        assert_eq!(requests.len(), index + 1);
        exact_archive(requests.last().unwrap(), at);
    }

    // Hold the next player's relay request while a different group is selected.
    // This is a real pending host handoff, not an artificial UI-only callback.
    std::fs::remove_file(&player.release).unwrap();
    previous(app);
    menu_replay(app);
    player.wait_until(
        app,
        &|| server.requests().len(),
        "third player launched but not admitted",
        || player.count("launched") == 3,
    );
    let stale = player.pids("launched")[2];
    personalization::group(app, "Sport");
    std::fs::write(&player.release, "generated").unwrap();
    // A new valid choice settles the retired handoff too; its one request is
    // the only added upstream request, and still identifies channel one's slot.
    personalization::group(app, "News");
    previous(app);
    step(app.press_key("enter"));
    player.wait_until(
        app,
        &|| server.requests().len(),
        "fourth player launched",
        || player.count("launched") == 4,
    );
    let accepted = player.pids("launched")[3];
    player.wait_until(
        app,
        &|| server.requests().len(),
        "fourth admitted and third rejected then exited",
        || {
            player.pids("admitted").contains(&accepted)
                && player.pids("rejected").contains(&stale)
                && player.pids("exited").contains(&stale)
        },
    );
    assert!(
        !player.pids("admitted").contains(&stale),
        "the superseded launch never received media"
    );
    assert_eq!(player.count("admitted"), 3);
    assert_eq!(player.count("launched"), 4);
    assert_eq!(
        server.requests().len(),
        3,
        "stale handoff has no upstream admission"
    );
    exact_archive(server.requests().last().unwrap(), at);
    assert_eq!(iptv_app::player_opens(0), internal);
    drop(player);
}
