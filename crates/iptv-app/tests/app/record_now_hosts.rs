//! Record now and the Recordings library per host (#275), headless, with
//! the platform simulated (`IPTV_TEST_PLATFORM`, `device.rs`) and the form
//! factor reported as Android's observer reports it (`device_signals.rs`):
//!
//! | Host | Record now | Recordings |
//! | --- | --- | --- |
//! | Android TV | play bar, program details, Record key | always |
//! | Android phone and tablet | play bar, under More first | once a read finds recordings |
//! | iPad | nowhere | once a read finds recordings |
//! | Tizen | nowhere | never |
//!
//! A desktop keeps Record now in the play bar (`recordings.rs`), and says
//! as it starts when it cannot keep the computer awake.
//!
//! Synthetic data only: one generated channel on a local capture server.

use crate::AppHeadlessExt;
use std::time::Duration;

use crate::headless::Headless;
use crate::ipad_windows::present;
use crate::personalization::step;
use crate::recordings::{
    GuideFixture, assert_capture_end, capture_fixture, fixture, local_capture, wait_for_menu_jobs,
};
use nsh_core::platform::Idiom;
use nsh_core::{EventKind, EventPayload};
use nsh_tv::RemoteKey;

const WAIT: Duration = Duration::from_secs(15);
/// A window on its side too narrow for every control of the play bar.
const NARROW: (f32, f32) = (520.0, 420.0);

/// Runs the scenario in a process of its own for `platform`, its observer
/// simulated.
fn home(here: &str, platform: &str) -> Option<crate::isolated::Home> {
    crate::isolated::run_with_env(
        here,
        &[
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", platform),
        ],
    )
}

/// The host reports `form`, as Android's activity does.
fn report(app: &mut Headless, form: &str) {
    let node = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("device-signals"))
        .expect("the device observer")
        .id;
    app.engine().control().dispatch_event(
        node,
        EventKind::NativeEvent,
        EventPayload::Native {
            name: "device".into(),
            data: serde_json::json!({ "form": form, "keyboard": false, "dpad": form == "tv" }),
        },
    );
    app.settle();
}

/// Whether the rail beside the groups lists `name`; the guide's channels
/// keep the focus afterwards.
fn rail_offers(app: &mut Headless, name: &str) -> bool {
    step(app.open_guide_groups());
    step(app.wait_for("id:navigation-rail >> label:Settings"));
    let offered = shown(app, &format!("id:navigation-rail >> label:{name}"));
    step(app.press_key("right"));
    offered
}

fn shown(app: &Headless, selector: &str) -> bool {
    app.screen().matches(selector).unwrap()
}

/// Channel A full screen, its play bar up.
fn play_bar(app: &mut Headless) {
    step(app.press("text:A"));
    step(app.press("text:A"));
    step(app.wait_for_within("text:▶", WAIT));
    step(app.wait_for("label:Video"));
    show_bar(app);
}

/// The bar, by a tap on the video or, on a TV, OK.
fn show_bar(app: &mut Headless) {
    if shown(app, "id:play-bar-play-pause") {
        return;
    }
    step(app.press("label:Video"));
    if !shown(app, "id:play-bar-play-pause") {
        step(app.press_key("enter"));
    }
    step(app.wait_for("id:play-bar-play-pause"));
}

/// Whether the bar's More lists `name` (left open), or `false` without More.
fn more_lists(app: &mut Headless, name: &str) -> bool {
    if !shown(app, "id:play-bar-more") {
        return false;
    }
    let open = |app: &Headless| {
        app.screen()
            .accessibility_state("id:play-bar-more")
            .is_ok_and(|state| state.expanded == Some(true))
    };
    if !open(app) {
        step(app.press("id:play-bar-more"));
        app.settle();
        assert!(open(app), "More opened");
    }
    shown(app, &format!("id:chooser-items >> text:{name}"))
}

fn active(path: &std::path::Path) -> usize {
    crate::isolated::open_database(path)
        .unwrap()
        .recording_jobs()
        .unwrap()
        .iter()
        .filter(|job| job.status.active())
        .count()
}

fn jobs(path: &std::path::Path) -> usize {
    crate::isolated::open_database(path)
        .unwrap()
        .recording_jobs()
        .unwrap()
        .len()
}

#[test]
fn android_tv_offers_record_now_and_the_library_directly() {
    fn here() {}
    let Some(home) = home(std::any::type_name_of_val(&here), "android") else {
        return;
    };
    let (url, server) = local_capture();
    let (mut app, path, _, _) = fixture(&home, Idiom::Tv, &url, None);
    report(&mut app, "tv");
    // The library shows before it holds anything.
    assert!(rail_offers(&mut app, "Recordings"));
    play_bar(&mut app);
    assert!(shown(&app, "id:play-bar-record"), "Record is in the bar");
    assert!(!more_lists(&mut app, "Record"));
    assert_eq!(jobs(&path), 0);
    drop(app);
    server.join().unwrap();
}

#[test]
fn android_phones_and_tablets_move_record_now_under_more_first_and_show_the_library_once_it_holds_one()
 {
    fn here() {}
    let Some(home) = home(std::any::type_name_of_val(&here), "android") else {
        return;
    };
    let (url, server) = local_capture();
    let (mut app, path, end) = capture_fixture(&home, Idiom::Phone, &url);
    report(&mut app, "phone");
    // Nothing recorded yet: no library.
    assert!(!rail_offers(&mut app, "Recordings"));
    play_bar(&mut app);
    // A row with room for every control shows Record too, and no More.
    assert!(shown(&app, "id:play-bar-record"), "in a roomy row");
    assert!(!shown(&app, "id:play-bar-more"));
    // A narrow window moves Record under More while Favorite stays (the
    // order itself: `play_bar::layout::ranking`'s tests).
    present(&mut app, NARROW, 1.0);
    show_bar(&mut app);
    assert!(!shown(&app, "id:play-bar-record"), "not in the row");
    assert!(shown(&app, "id:play-bar-favorite"), "Favorite stays");
    assert!(more_lists(&mut app, "Record"), "under More");
    // Record now from More records the playing channel.
    step(app.press("id:chooser-items >> text:Record"));
    step(crate::isolated::wait_outside(
        &mut app,
        "a capture starts",
        WAIT,
        || jobs(&path) == 1,
    ));
    assert_capture_end(&path, end);
    // Stopped from More as well.
    step(crate::isolated::wait_outside(
        &mut app,
        "the capture runs",
        WAIT,
        || active(&path) == 1,
    ));
    step(app.press("id:play-bar-more"));
    step(app.wait_for_within("id:chooser-items >> text:Stop recording", WAIT));
    step(app.press("id:chooser-items >> text:Stop recording"));
    step(crate::isolated::wait_outside(
        &mut app,
        "the capture stops",
        WAIT,
        || active(&path) == 0,
    ));
    // Stop can acknowledge before the capture commits. Refresh the recording
    // store once after the committed job is visible, keeping the bar up.
    step(app.run_for(Duration::from_secs(1)));
    // A tablet's report, in the same narrow window, keeps Record under More.
    report(&mut app, "tablet");
    step(app.press("id:play-bar-more"));
    step(app.wait_for_within("id:chooser-items >> text:Record", WAIT));
    assert!(!shown(&app, "id:play-bar-record"));
    // More closes on a second press; the bar's ‹ goes back to the guide.
    step(app.press("id:play-bar-more"));
    show_bar(&mut app);
    step(app.press("id:play-bar-back"));
    // The library's next read finds the recording: from then on the rail
    // offers Recordings.
    step(app.open_guide_groups());
    step(app.wait_for_within("id:navigation-rail >> label:Recordings", WAIT));
    drop(app);
    server.join().unwrap();
}

#[test]
fn android_rail_follows_a_form_change_while_open() {
    fn here() {}
    let Some(home) = home(std::any::type_name_of_val(&here), "android") else {
        return;
    };
    let (url, server) = local_capture();
    let (mut app, _, _, _) = fixture(&home, Idiom::Tv, &url, None);
    report(&mut app, "tv");
    step(app.open_guide_groups());
    let recordings = "id:navigation-rail >> label:Recordings";
    step(app.wait_for(recordings));
    report(&mut app, "tablet");
    step(app.wait_for_gone(recordings, WAIT));
    step(app.wait_for("id:navigation-rail >> label:Settings"));
    report(&mut app, "tv");
    step(app.wait_for(recordings));
    drop(app);
    server.join().unwrap();
}

#[test]
fn the_program_menu_keeps_stop_available_after_a_form_change() {
    fn here() {}
    let Some(home) = home(std::any::type_name_of_val(&here), "android") else {
        return;
    };
    let (url, server) = local_capture();
    let (mut app, path, end) = capture_fixture(&home, Idiom::Desktop, &url);
    report(&mut app, "tv");
    step(app.wait_for("text:Generated live program"));
    crate::personalization::open_program_menu(&mut app);
    step(app.press("id:menu-panel >> label:Record"));
    wait_for_menu_jobs(&mut app, &home, &[iptv_core::recording::Status::Recording]);
    assert_capture_end(&path, end);
    crate::personalization::open_program_menu(&mut app);
    let stop = "id:menu-panel >> label:Stop recording";
    step(app.wait_for(stop));
    report(&mut app, "tablet");
    step(app.press(stop));
    step(crate::isolated::wait_outside(
        &mut app,
        "the capture stops",
        WAIT,
        || active(&path) == 0,
    ));
    drop(app);
    server.join().unwrap();
}

#[test]
fn an_ipad_offers_no_record_now_and_no_empty_library() {
    fn here() {}
    let Some(home) = home(std::any::type_name_of_val(&here), "ipad") else {
        return;
    };
    let (url, server) = local_capture();
    let (mut app, path, _, _) = fixture(
        &home,
        Idiom::Pad,
        &url,
        Some(GuideFixture::Listing("Generated future program")),
    );
    report(&mut app, "tablet");
    assert!(!rail_offers(&mut app, "Recordings"));
    step(app.wait_for("text:Generated live program"));
    crate::personalization::open_program_menu(&mut app);
    step(app.wait_for("id:menu-panel >> label:Details"));
    assert!(!shown(&app, "id:menu-panel >> label:Record"));
    step(app.back());
    no_record_now(&mut app, &path);
    drop(app);
    server.join().unwrap();
}

#[test]
fn a_tizen_tv_offers_neither_record_now_nor_the_library() {
    fn here() {}
    let Some(home) = home(std::any::type_name_of_val(&here), "tizen") else {
        return;
    };
    let (url, server) = local_capture();
    let (mut app, path, _, _) = fixture(&home, Idiom::Tv, &url, None);
    report(&mut app, "tv");
    assert!(!rail_offers(&mut app, "Recordings"));
    no_record_now(&mut app, &path);
    drop(app);
    server.join().unwrap();
}

/// Neither the bar, its More, the program details nor the Record key
/// records.
fn no_record_now(app: &mut Headless, path: &std::path::Path) {
    // The first screen can already play. Adopting the full stored guide
    // clears any open program description, so let it finish before Details.
    step(app.wait_outside("stored guide adopted", WAIT, || {
        iptv_app::startup::marked("guide window shown")
    }));
    play_bar(app);
    assert!(!shown(app, "id:play-bar-record"));
    assert!(!more_lists(app, "Record"));
    step(app.press_remote(RemoteKey::Record));
    if shown(app, "id:play-bar-details") {
        step(app.press("id:play-bar-details"));
        step(app.wait_until("program details visible", WAIT, |screen| {
            screen
                .view_style("id:description-layer")
                .ok()
                .flatten()
                .is_some_and(|style| style.effective_opacity > 0.0)
        }));
        assert!(!shown(app, "id:description-layer >> label:Record"));
        step(app.press_remote(RemoteKey::Record));
    }
    // The host rejects the key synchronously. Check storage after any
    // writes already queued by the key handlers have run.
    app.settle();
    let barrier = iptv_app::hold_writer();
    step(app.wait_outside("the writer drains", WAIT, || {
        barrier.wait_entered(Duration::ZERO)
    }));
    assert_eq!(jobs(path), 0, "nothing recorded");
}

#[test]
fn a_desktop_that_cannot_stay_awake_says_so_as_record_now_starts() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("IPTV_TEST_KEEP_AWAKE", "fail")],
    ) else {
        return;
    };
    let (url, server) = local_capture();
    let (mut app, path, end) = capture_fixture(&home, Idiom::Desktop, &url);
    play_bar(&mut app);
    assert!(
        shown(&app, "id:play-bar-record"),
        "a desktop's bar has Record"
    );
    step(app.press("id:play-bar-record"));
    step(crate::isolated::wait_outside(
        &mut app,
        "a capture starts",
        WAIT,
        || jobs(&path) == 1,
    ));
    assert_capture_end(&path, end);
    step(app.wait_for_within("text:/could not keep this computer awake/", WAIT));
    show_bar(&mut app);
    step(app.wait_until("Record is ready to stop", WAIT, |screen| {
        screen
            .accessibility_state("id:play-bar-record")
            .is_ok_and(|state| !state.disabled && state.pressed == Some(nsh_core::Checked::True))
    }));
    step(app.press("id:play-bar-record"));
    drop(app);
    server.join().unwrap();
}
