//! Same-process app lifetimes. See two-roots-statics.md for the inventory.

use crate::AppHeadlessExt;
use std::{fs, sync::Arc, time::Duration};

use iptv_settings::{Settings, Value};
use nsh_core::{Size, element::Root, prelude::*};
use nsh_engine::EngineConfig;

use crate::{
    Headless,
    isolated::Home,
    personalization::{self, Fixture},
    tv_shared_controls::{Players, record_players},
};

const WAIT: Duration = Duration::from_secs(10);
const LOCAL_FIXTURE: &str = "http://127.0.0.1:1";
const MARKER: &str = "iptv synthetic second root diagnostic";

fn install_profile(home: &Home) {
    let data = home.data_dir();
    fs::create_dir_all(data.parent().unwrap()).unwrap();
    iptv_app::install_test_data_dir(data).expect("install the shared synthetic profile");
}

fn playlist() -> String {
    personalization::M3U.replace("http://example.test", LOCAL_FIXTURE)
}

fn first(home: Home) -> Fixture {
    install_profile(&home);
    let mut settings = Settings::default();
    settings
        .set("general.resume_last_channel", Value::Bool(false))
        .unwrap();
    settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    settings.set("guide.switch_delay", Value::ms(0)).unwrap();
    personalization::start_with_playlist(home, settings, &playlist())
}

#[component]
fn SecondRoot() -> impl IntoElement {
    view()
        .flex_1()
        .flex_col()
        .child(text("Write synthetic diagnostic").on_press(|| log::info!("{MARKER}")))
        .child(<iptv_app::App as nsh_core::element::Component>::element(()))
}

fn start_second() -> Headless {
    let config = EngineConfig {
        viewport: Size::new(px(1920.0), px(1080.0)),
        ..EngineConfig::new(Root::of::<SecondRoot>())
    };
    Headless::start_controlled(config).expect("start the second engine")
}

fn second() -> (Headless, Players) {
    let mut app = start_second();
    let player = record_players(&mut app);
    app.wait_for_within("id:guide-ui >> label:Local A", WAIT)
        .expect("the second root loaded the same stored guide");
    app.open_guide_groups().unwrap();
    app.press_key("right").unwrap();
    (app, player)
}

fn play(app: &mut Headless, channel: &str) {
    let opens = iptv_app::player_opens(0);
    app.press(&format!("id:guide-ui >> label:{channel}"))
        .unwrap();
    app.wait_outside("new player source", WAIT, || {
        iptv_app::player_opens(0) > opens
    })
    .unwrap();
}

#[test]
fn two_live_roots_share_storage_and_the_second_keeps_writing() {
    let Some(home) = isolated!() else { return };
    let Fixture {
        mut app,
        source,
        home,
        ..
    } = first(home);
    let first_callbacks = iptv_app::ui_callback_counter();
    play(&mut app, "Local A");
    let first_opens = iptv_app::player_opens(0);

    let (mut second, player) = second();
    assert!(
        !Arc::ptr_eq(&first_callbacks, &iptv_app::ui_callback_counter()),
        "two actual runtime owners registered for the same directory"
    );
    assert_eq!(
        iptv_app::player_opens(0),
        first_opens,
        "mounting a root opens no stream"
    );
    assert!(
        iptv_app::install_test_data_dir(home.path().join("another-profile")).is_err(),
        "a second root cannot replace the process's test profile"
    );
    personalization::open_program_menu(&mut app);
    second.settle();
    assert!(
        !second
            .screen()
            .matches("id:menu-panel >> role:menuitem")
            .unwrap(),
        "the older live root handles its own menu input"
    );
    iptv_app::flush_diagnostics();
    let startup = fs::read_to_string(home.data_dir().join("diagnostics/patina.log")).unwrap();
    assert_eq!(
        startup.matches("iptv startup: rust root ").count(),
        1,
        "startup is marked once for the process"
    );
    drop(app);

    let registered = iptv_app::registered_host_for_test().expect("surviving root registered");
    let gate = registered
        .hold_file_write()
        .expect("surviving root's file writer");
    play(&mut second, "Local B");
    second
        .wait_outside("second root's file write reaches publication", WAIT, || {
            gate.wait_entered(Duration::ZERO)
        })
        .unwrap();
    assert!(
        !iptv_app::host_stop_flush(Duration::ZERO),
        "host stop still waits for the second root after the first shuts down"
    );
    gate.release();
    assert!(
        iptv_app::host_stop_flush(WAIT),
        "host stop drains the second root"
    );
    let channel = fs::read_to_string(home.data_dir().join(format!("last_channel-{}", source.0)))
        .expect("the second root persisted last-channel identity");
    let catalog = iptv_providers::m3u::parse_m3u(&playlist());
    assert_eq!(channel, catalog.channels.items[1].id.as_str());
    assert_eq!(iptv_app::player_opens(0), first_opens + 1);
    let recorded = player.wait(&mut second, "the second root's source", WAIT, |l| {
        !l.sources.is_empty()
    });
    assert_eq!(recorded.sources, [format!("{LOCAL_FIXTURE}/b")]);
    assert!(iptv_app::player_has_source(0));
}

#[test]
fn the_surviving_root_can_still_log_after_the_first_closes() {
    let Some(home) = isolated!() else { return };
    let Fixture { app, home, .. } = first(home);
    let (mut second, _) = second();
    let disk_log = home.data_dir().join("diagnostics/patina.log");
    let emit = |app: &mut Headless| {
        app.press("text:Write synthetic diagnostic").unwrap();
        iptv_app::flush_diagnostics();
        fs::read_to_string(&disk_log)
            .unwrap()
            .matches(MARKER)
            .count()
    };
    let before = emit(&mut second);
    assert_eq!(
        before, 1,
        "the second root can log while both roots are alive"
    );

    drop(app);
    assert_eq!(
        emit(&mut second),
        before + 1,
        "the second root can still append after the first closes"
    );
    drop(second);

    log::info!("iptv synthetic after both roots close");
    iptv_app::flush_diagnostics();
    assert!(
        !fs::read_to_string(&disk_log)
            .unwrap()
            .contains("iptv synthetic after both roots close"),
        "the final root releases the file sink"
    );
}

#[test]
fn mounting_an_idle_root_preserves_the_live_player_source() {
    let Some(home) = isolated!() else { return };
    let Fixture {
        mut app,
        home: _home,
        ..
    } = first(home);
    play(&mut app, "Local A");
    assert!(iptv_app::player_has_source(0));

    let (_second, player) = second();
    player.never("the second player is idle", |l| !l.sources.is_empty());
    assert!(
        iptv_app::player_has_source(0),
        "the first root's player remains sourced when the second root mounts idle"
    );
    drop(app);
    assert!(
        !iptv_app::player_has_source(0),
        "closing the playing root clears its source while the idle root remains live"
    );
}

#[test]
fn the_host_stop_still_flushes_the_older_live_root() {
    let Some(home) = isolated!() else { return };
    let mut first = first(home);
    let registered = iptv_app::registered_host_for_test().expect("first root registered");
    let first_callbacks = iptv_app::ui_callback_counter();
    let (second, _) = second();
    drop(second);

    let gate = registered
        .hold_file_write()
        .expect("first root is still alive");
    play(&mut first.app, "Local A");
    first
        .app
        .wait_outside("first root's file write reaches publication", WAIT, || {
            gate.wait_entered(Duration::ZERO)
        })
        .unwrap();
    assert!(
        !iptv_app::host_stop_flush(Duration::ZERO),
        "host stop must see the remaining live root's pending write"
    );
    assert!(
        Arc::ptr_eq(&first_callbacks, &iptv_app::ui_callback_counter()),
        "the callback must target the surviving owner"
    );
    gate.release();
    assert!(iptv_app::host_stop_flush(WAIT));
}

#[test]
fn the_host_stop_waits_for_an_older_roots_write_while_both_are_live() {
    let Some(home) = isolated!() else { return };
    let mut first = first(home);
    let registered = iptv_app::registered_host_for_test().expect("first root registered");
    let (_second, _) = second();
    assert!(iptv_app::host_stop_flush(WAIT));

    let gate = registered
        .hold_file_write()
        .expect("first root's file writer");
    play(&mut first.app, "Local A");
    first
        .app
        .wait_outside("first root's file write reaches publication", WAIT, || {
            gate.wait_entered(Duration::ZERO)
        })
        .unwrap();
    assert!(
        !iptv_app::host_stop_flush(Duration::ZERO),
        "host stop must see the older live root's pending write"
    );
    gate.release();
    assert!(iptv_app::host_stop_flush(WAIT));
}

#[test]
fn the_shared_recorder_keeps_its_inhibitor_until_capture_stops() {
    use iptv_app::recording_inhibitor_held_for_test as held;

    let Some(home) = isolated!() else { return };
    install_profile(&home);
    let (url, _server) = crate::recordings::local_capture();
    let (mut first, database, end) =
        crate::recordings::capture_fixture(&home, nsh_core::platform::Idiom::Desktop, &url);
    assert!(!held());
    first.press("text:A").unwrap();
    first.press("text:A").unwrap();
    first.wait_for("text:▶").unwrap();
    first.press("label:Video").unwrap();
    first.wait_for("id:play-bar-record").unwrap();
    first.press("id:play-bar-record").unwrap();
    let media = iptv_runtime::recordings::media_directory(&home.data_dir());
    first
        .wait_outside("the capture has media and an inhibitor", WAIT, || {
            held()
                && fs::read_dir(&media).is_ok_and(|entries| {
                    entries.filter_map(Result::ok).any(|entry| {
                        entry.path().extension().is_some_and(|ext| ext == "part")
                            // NTFS directory entries can report a stale size while
                            // the recorder still has the spool open for writing.
                            && fs::File::open(entry.path())
                                .and_then(|file| file.metadata())
                                .is_ok_and(|metadata| metadata.len() >= 188)
                    })
                })
        })
        .unwrap();
    crate::recordings::assert_capture_end(&database, end);

    let mut second = start_second();
    second
        .wait_for_within("id:guide-row >> text:A", WAIT)
        .unwrap();
    assert!(held(), "mounting a second UI preserves the capture's hold");
    drop(first);
    assert!(held(), "closing the first UI preserves the capture's hold");

    // Use the host's capture-stop entry point to prove it still owns the job.
    let stopped = iptv_runtime::recordings::host::stop_captures(
        &home.data_dir(),
        iptv_runtime::recordings::host::EarlyStop::TvOff,
    );
    assert_eq!(stopped, 1, "the original capture was still active");
    second
        .wait_outside("the capture and its inhibitor are released", WAIT, || {
            !held()
                && crate::isolated::open_database(&database)
                    .and_then(|store| store.recording_jobs())
                    .is_ok_and(|jobs| jobs.len() == 1 && !jobs[0].status.active())
        })
        .unwrap();
}

#[test]
fn inherited_sports_turns_off_in_both_open_windows_and_stays_off() {
    fn here() {}
    sports_setting(std::any::type_name_of_val(&here), None, SportsWrite::Save);
}

#[test]
fn saved_sports_off_overrides_the_default_until_enabled_in_another_window() {
    fn here() {}
    sports_setting(
        std::any::type_name_of_val(&here),
        Some(false),
        SportsWrite::Save,
    );
}

#[test]
fn a_late_sports_save_cannot_undo_a_newer_choice_in_another_window() {
    fn here() {}
    sports_setting(
        std::any::type_name_of_val(&here),
        None,
        SportsWrite::Reverse,
    );
}

#[test]
fn an_unpublished_sports_choice_rolls_back_in_both_windows() {
    fn here() {}
    sports_setting(std::any::type_name_of_val(&here), None, SportsWrite::Fail);
}

enum SportsWrite {
    Save,
    Reverse,
    Fail,
}

fn sports_setting(test: &str, stored: Option<bool>, write: SportsWrite) {
    let Some(home) = crate::isolated::run_with_env(test, &[("PATINA_SPORTS_HUB", "1")]) else {
        return;
    };
    sports_windows(home, stored, true, write);
}

fn sports_windows(home: Home, stored: Option<bool>, default: bool, write: SportsWrite) {
    use crate::{browse_fixture::open_rail_item, personalization::step};
    use iptv_settings::{Target, keys::SPORTS_ENABLED};
    const TAB: &str = "id:navigation-rail >> role:tab[Sports hub]";
    const SWITCH: &str = "id:settings-content >> role:switch[/^Sports Hub/]";
    let path = home.data_dir().join("settings.json");
    install_profile(&home);
    let mut settings = Settings::default();
    let key = SPORTS_ENABLED.as_str();
    if let Some(value) = stored {
        settings.set(key, Value::Bool(value)).unwrap();
    }
    settings
        .set("general.resume_last_channel", Value::Bool(false))
        .unwrap();
    settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    let Fixture {
        mut app,
        home: _home,
        ..
    } = personalization::start_with_playlist(home, settings, &playlist());
    let checked = |on| {
        if on {
            nsh_core::Checked::True
        } else {
            nsh_core::Checked::False
        }
    };
    let open = |app: &mut Headless, enabled| {
        step(app.open_guide_groups());
        step(app.wait_for("id:navigation-rail >> role:tab[Settings]"));
        assert_eq!(app.screen().matches(TAB).unwrap(), enabled);
        open_rail_item(app, "Settings");
        step(app.press("id:settings-content >> role:tab[Sports]"));
        step(app.wait_for(SWITCH));
        assert_eq!(
            app.screen().accessibility_state(SWITCH).unwrap().checked,
            Some(checked(enabled))
        );
    };
    let initial = stored.unwrap_or(default);
    open(&mut app, initial);
    let writer = iptv_app::registered_host_for_test().unwrap();
    let (mut peer, _) = second();
    open(&mut peer, initial);
    let gate = writer.hold_file_write().unwrap();
    step(app.press(SWITCH));
    step(app.wait_outside("settings write is pending", WAIT, || {
        gate.wait_entered(Duration::ZERO)
    }));
    let expect = |window: &mut Headless, on| {
        step(
            window.wait_until("Sports switch follows the latest choice", WAIT, |screen| {
                screen
                    .accessibility_state(SWITCH)
                    .is_ok_and(|state| state.checked == Some(checked(on)))
            }),
        );
    };
    let saved = |on| {
        fs::read_to_string(&path)
            .ok()
            .and_then(|json| Settings::from_json(&json).ok())
            .is_some_and(|(settings, _)| {
                settings.stored(key, &Target::Global) == Some(&Value::Bool(on))
            })
    };
    expect(&mut app, !initial);
    expect(&mut peer, !initial);
    let expected = match write {
        SportsWrite::Save => !initial,
        SportsWrite::Reverse => {
            step(peer.press(SWITCH));
            expect(&mut peer, initial);
            expect(&mut app, initial);
            step(peer.wait_outside("newer preference saved", WAIT, || saved(initial)));
            initial
        }
        SportsWrite::Fail => {
            // Block the atomic rename on this synthetic profile.
            fs::remove_file(&path).unwrap();
            fs::create_dir(&path).unwrap();
            gate.release();
            expect(&mut app, initial);
            expect(&mut peer, initial);
            return;
        }
    };
    for window in [&mut app, &mut peer] {
        step(window.press("id:settings-content >> role:button[Close]"));
        step(window.wait_for_gone("id:settings-screen", WAIT));
        step(window.open_guide_groups());
        step(window.wait_for("id:navigation-rail >> role:tab[Settings]"));
        assert_eq!(window.screen().matches(TAB).unwrap(), expected);
    }
    gate.release();
    step(app.wait_outside("both writers settled", WAIT, || {
        iptv_app::host_stop_flush(Duration::ZERO)
    }));
    assert!(
        saved(expected),
        "a late write must preserve the last choice"
    );
    drop(peer);
    drop(app);
    let (mut reopened, _) = second();
    open(&mut reopened, expected);
}

#[test]
fn unsupported_sports_is_hidden_even_with_an_explicit_opt_in() {
    let Some(home) = isolated!() else { return };
    use crate::{browse_fixture::open_rail_item, personalization::step};
    iptv_app::set_tui_mode(true);
    let mut settings = Settings::new();
    settings.set("sports.enabled", Value::Bool(true)).unwrap();
    let mut fixture = personalization::start_with_playlist(home, settings, &playlist());
    let app = &mut fixture.app;
    step(app.open_guide_groups());
    step(app.wait_for("id:navigation-rail >> role:tab[Settings]"));
    assert!(
        !app.screen()
            .matches("id:navigation-rail >> role:tab[Sports hub]")
            .unwrap()
    );
    open_rail_item(app, "Settings");
    step(app.wait_for("id:settings-content >> role:tab[Playlists]"));
    assert!(
        !app.screen()
            .matches("id:settings-content >> role:tab[Sports]")
            .unwrap()
    );
}
