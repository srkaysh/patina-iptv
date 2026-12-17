//! Frame-rate matching, run headless with the desktop prop or Android's observer
//! and player simulated (`playback/rate_match.rs`): the host's `display`
//! report, the player's `size` and `pacing` reports, and the request the
//! app sends back as the device observer's `displayMode` prop. The headless
//! app runs as an Android build (`IPTV_TEST_PLATFORM`), so the setting is
//! offered on a TV and hidden on a tablet, as on a device.
//!
//! Synthetic data only: the personalization playlist (M3U) and a generated
//! display table.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::isolated::Home;
use iptv_settings::{Settings, Value as Setting};
use nsh_core::{EventKind, EventPayload, MountItem, NodeId};
use serde_json::{Value, json};

use crate::headless::Headless;
use crate::personalization::{self, step};

/// The props the app last sent each native component.
pub(super) type Props = Arc<Mutex<HashMap<NodeId, HashMap<String, Value>>>>;

const NOTICE: &str = "id:rate-match-notice";
const PROMPT: &str = "id:keep-picture-mode";

pub(super) fn node(app: &Headless, test_id: &str) -> NodeId {
    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some(test_id))
        .unwrap_or_else(|| panic!("missing {test_id}"))
        .id
}

pub(super) fn send(app: &mut Headless, test_id: &str, name: &str, data: Value) {
    app.engine().control().dispatch_event(
        node(app, test_id),
        EventKind::NativeEvent,
        EventPayload::Native {
            name: name.into(),
            data,
        },
    );
    app.settle();
    step(app.wait(Duration::ZERO));
}

pub(super) fn prop(app: &Headless, props: &Props, test_id: &str, name: &str) -> Value {
    let id = node(app, test_id);
    props
        .lock()
        .unwrap()
        .get(&id)
        .and_then(|p| p.get(name).cloned())
        .unwrap_or(Value::Null)
}

/// The display mode the app asks for now: `modeId`, or `None` for the
/// system's own.
pub(super) fn requested(app: &Headless, props: &Props) -> Option<u64> {
    prop(app, props, "device-signals", "displayMode")["modeId"].as_u64()
}

/// 4K at 29.97 (active), 50 and 59.94; an identified TV on the device's
/// own port, so what is kept is stored.
pub(super) fn display(active: u32) -> Value {
    let mode = |id: u32, hz: f64| json!({ "id": id, "width": 3840, "height": 2160, "hz": hz });
    let hz = [29.970_029_830_932_617, 50.0, 59.940_059_661_865_234];
    json!({
        "identity": "SYN:0005:2024",
        "connection": "direct",
        "active": mode(active, hz[active as usize - 1]),
        "modes": [mode(1, hz[0]), mode(2, hz[1]), mode(3, hz[2])],
        "preference": "seamless",
    })
}

pub(super) fn pacing(token: u64, fps: f64, presented: f64) -> Value {
    json!({
        "token": token, "fps": fps, "measured": fps, "hdr": "sdr", "speed": 1.0,
        "clean": true, "decoded": fps, "rendered": fps, "presented": presented,
        "gateSkips": 0, "forced": 0,
    })
}

struct Rig {
    fixture: personalization::Fixture,
    props: Props,
}

/// The app on an Android TV whose display is `display(1)`, matching on,
/// a 50p channel playing full screen and measured: the notice is due.
fn start(here: &str) -> Option<Rig> {
    start_on(here, "tv")
}

/// [start] on an Android device of form factor `form`.
fn start_on(here: &str, form: &str) -> Option<Rig> {
    let home = crate::isolated::run_with_env(
        here,
        &[
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", "android"),
        ],
    )?;
    let mut settings = Settings::new();
    settings.set("playback.afr", Setting::Bool(true)).unwrap();
    let mut rig = launch(home, settings);
    let app = &mut rig.fixture.app;
    crate::device_settings::report(app, form, false, true);
    send(app, "device-signals", "display", display(1));
    // OK plays the channel in the preview, OK again goes full screen.
    step(app.press_key("enter"));
    step(app.run_for(Duration::from_millis(600)));
    step(app.press_key("enter"));
    step(app.run_for(Duration::from_millis(100)));
    assert_eq!(requested(app, &rig.props), None);
    let token = rig.token();
    let app = &mut rig.fixture.app;
    send(app, "video-player", "state", json!({ "state": "ready" }));
    send(
        app,
        "video-player",
        "size",
        json!({ "width": 1920, "height": 1080 }),
    );
    send(app, "video-player", "pacing", pacing(token, 50.0, 29.97));
    Some(rig)
}

fn launch(home: Home, mut settings: Settings) -> Rig {
    settings
        .set("guide.autoplay", Setting::Bool(false))
        .unwrap();
    let props: Props = Arc::default();
    let observed = props.clone();
    let fixture = personalization::start_with_setup(home, settings, move |app| {
        observe_props(app, observed);
    });
    Rig { fixture, props }
}

pub(super) fn observe_props(app: &mut Headless, observed: Props) {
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
}

#[test]
fn desktop_only_requests_refresh_matching_in_fullscreen_playback() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(std::any::type_name_of_val(&here), &[]) else {
        return;
    };
    let mut settings = Settings::new();
    settings
        .set("playback.desktop_afr", Setting::Bool(true))
        .unwrap();
    let mut rig = launch(home, settings);
    let props = rig.props.clone();
    let requested = |app: &Headless| prop(app, &props, "video-player", "matchRefresh");
    let app = &mut rig.fixture.app;
    step(app.press_key("enter"));
    step(app.run_for(Duration::from_millis(600)));
    assert_eq!(requested(app), "off");
    step(app.press_key("enter"));
    step(app.run_for(Duration::from_millis(100)));
    assert!(full_screen(app));
    assert_eq!(requested(app), "match");
    step(app.press_key("space"));
    app.settle();
    assert_eq!(requested(app), "hold");
    step(app.press_key("space"));
    // Let the automatic channel banner expire so Back leaves playback.
    step(app.run_for(Duration::from_secs(8)));
    step(app.back());
    step(app.run_for(Duration::from_millis(100)));
    assert_eq!(requested(app), "off");
}

/// Surface 0 fills the window: full-screen playback, not the preview.
fn full_screen(app: &Headless) -> bool {
    app.screen()
        .layout_nodes()
        .iter()
        .find(|n| n.test_id.as_deref() == Some("video-player"))
        .unwrap()
        .bounds
        .size
        .width
        .0
        >= 1900.0
}

impl Rig {
    /// The main player's source token, once it has one: a busy machine
    /// can take a while to tune (waited for, never assumed).
    fn token(&mut self) -> u64 {
        source_token(&mut self.fixture.app, &self.props, None)
    }
}

pub(super) fn source_token(app: &mut Headless, props: &Props, path: Option<&str>) -> u64 {
    let id = node(app, "video-player");
    let current = || {
        props
            .lock()
            .unwrap()
            .get(&id)
            .and_then(|map| map.get("source"))
            .filter(|source| {
                path.is_none_or(|path| {
                    source["url"]
                        .as_str()
                        .is_some_and(|url| url.ends_with(path))
                })
            })
            .and_then(|v| v["token"].as_u64())
    };
    if current().is_none() {
        step(
            app.wait_outside("main player source token", Duration::from_secs(10), || {
                current().is_some()
            }),
        );
    }
    current().expect("main player source token")
}

#[test]
fn a_rejected_4k_mode_offers_an_hd_trial_on_the_same_stream() {
    fn here() {}
    let Some(mut rig) = start(std::any::type_name_of_val(&here)) else {
        return;
    };
    let token = rig.token();
    let app = &mut rig.fixture.app;
    let mut facts = display(3);
    let hd = json!({"id": 4, "width": 1920, "height": 1080, "hz": 50.0});
    facts["modes"].as_array_mut().unwrap().push(hd.clone());
    send(app, "device-signals", "display", facts.clone());
    step(app.run_for(Duration::from_secs(7)));
    let first = prop(app, &rig.props, "device-signals", "displayMode");
    assert_eq!(first["modeId"], 2, "4K50");
    send(
        app,
        "device-signals",
        "displayMode",
        json!({"request": first["request"], "state": "rejected", "active": 3}),
    );
    step(app.wait_for(NOTICE));
    step(app.run_for(Duration::from_secs(2)));
    assert_eq!(requested(app, &rig.props), Some(4), "1080p50");
    facts["active"] = hd;
    send(app, "device-signals", "display", facts);
    step(app.wait_for(PROMPT));
    assert_eq!(rig.token(), token, "the player kept its open stream");
}

#[test]
fn a_reported_4k50_mode_with_uneven_25p_holds_gets_an_hd_trial() {
    fn here() {}
    let Some(mut rig) = start(std::any::type_name_of_val(&here)) else {
        return;
    };
    let token = rig.token();
    let app = &mut rig.fixture.app;
    let mut facts = display(3);
    let hd = json!({"id": 4, "width": 1920, "height": 1080, "hz": 50.0});
    facts["modes"].as_array_mut().unwrap().push(hd.clone());
    send(app, "device-signals", "display", facts.clone());
    let mut sample = pacing(token, 25.0, 25.0);
    send(app, "video-player", "pacing", sample.clone());
    step(app.run_for(Duration::from_secs(10)));
    assert_eq!(requested(app, &rig.props), Some(2));
    facts["active"] = display(2)["active"].clone();
    send(app, "device-signals", "display", facts.clone());
    step(app.wait_for(PROMPT));
    step(app.press_key("right"));
    step(app.press_key("enter"));
    step(app.wait_for_gone(PROMPT, Duration::from_secs(1)));
    step(app.run_for(Duration::from_secs(10)));
    sample["unevenShare"] = json!(0.98);
    send(app, "video-player", "pacing", sample.clone());
    assert_eq!(requested(app, &rig.props), Some(2));
    step(app.run_for(Duration::from_secs(5)));
    send(app, "video-player", "pacing", sample);
    assert_eq!(requested(app, &rig.props), Some(3), "roll back first");
    facts["active"] = display(3)["active"].clone();
    send(app, "device-signals", "display", facts.clone());
    step(app.wait_for(NOTICE));
    step(app.run_for(Duration::from_secs(2)));
    assert_eq!(requested(app, &rig.props), Some(4));
    facts["active"] = hd;
    send(app, "device-signals", "display", facts);
    step(app.wait_for(PROMPT));
    assert_eq!(rig.token(), token);
}

#[test]
fn an_initially_matching_display_with_persistent_judder_offers_an_hd_trial() {
    fn here() {}
    let Some(mut rig) = start(std::any::type_name_of_val(&here)) else {
        return;
    };
    let token = rig.token();
    let app = &mut rig.fixture.app;
    let mut facts = display(2);
    let hd = json!({"id": 4, "width": 1920, "height": 1080, "hz": 50.0});
    facts["modes"].as_array_mut().unwrap().push(hd.clone());
    send(app, "device-signals", "display", facts.clone());
    let mut sample = pacing(token, 25.0, 25.0);
    send(app, "video-player", "pacing", sample.clone());
    step(app.run_for(Duration::from_secs(10)));
    sample["unevenShare"] = json!(0.99);
    send(app, "video-player", "pacing", sample.clone());
    assert_eq!(requested(app, &rig.props), None);
    assert!(!app.screen().matches(NOTICE).unwrap());
    step(app.run_for(Duration::from_secs(5)));
    send(app, "video-player", "pacing", sample);
    step(app.wait_for(NOTICE));
    assert_eq!(requested(app, &rig.props), None);
    step(app.run_for(Duration::from_secs(2)));
    assert_eq!(requested(app, &rig.props), Some(4));
    facts["active"] = hd;
    send(app, "device-signals", "display", facts);
    step(app.wait_for(PROMPT));
    assert_eq!(rig.token(), token);
}

#[test]
fn pausing_during_the_notice_prevents_a_tv_mode_change() {
    fn here() {}
    let Some(mut rig) = start(std::any::type_name_of_val(&here)) else {
        return;
    };
    let app = &mut rig.fixture.app;
    step(app.run_for(Duration::from_millis(5500)));
    assert!(app.screen().matches(NOTICE).unwrap());
    step(app.press_key("space"));
    app.settle();
    assert_eq!(prop(app, &rig.props, "video-player", "paused"), true);
    step(app.run_for(Duration::from_secs(10)));
    assert_eq!(requested(app, &rig.props), None);
    step(app.press_key("space"));
    step(app.run_for(Duration::from_secs(10)));
    assert_eq!(requested(app, &rig.props), Some(2));
}

#[test]
fn fractional_film_uses_the_fractional_display_mode() {
    fn here() {}
    let Some(mut rig) = start(std::any::type_name_of_val(&here)) else {
        return;
    };
    let token = rig.token();
    let app = &mut rig.fixture.app;
    let mut facts = display(3);
    for (id, hz) in [(4, 24.0), (5, 23.976)] {
        facts["modes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":id, "width":3840, "height":2160, "hz":hz}));
    }
    send(app, "device-signals", "display", facts);
    send(app, "video-player", "pacing", pacing(token, 23.976, 23.976));
    step(app.run_for(Duration::from_secs(10)));
    assert_eq!(requested(app, &rig.props), Some(5));
}

#[test]
fn a_switch_after_the_dwell_and_its_trial() {
    fn here() {}
    let Some(mut rig) = start(std::any::type_name_of_val(&here)) else {
        return;
    };
    let token = rig.token();
    let props = rig.props.clone();
    let app = &mut rig.fixture.app;
    // The last 2 s of 7 s full screen: the notice, then the request.
    step(app.run_for(Duration::from_millis(4_800)));
    assert!(!app.screen().matches(NOTICE).unwrap());
    step(app.run_for(Duration::from_millis(400)));
    assert!(app.screen().matches(NOTICE).unwrap(), "the notice");
    assert_eq!(requested(app, &props), None);
    step(app.run_for(Duration::from_millis(2_000)));
    assert!(!app.screen().matches(NOTICE).unwrap());
    assert_eq!(requested(app, &props), Some(2), "50 Hz");
    // The host makes it active: first use on this TV, the prompt asks,
    // its focus on Revert.
    send(app, "device-signals", "display", display(2));
    step(app.wait_for(PROMPT));
    assert!(
        app.screen()
            .matches(&format!("{PROMPT} >> text:/50 Hz/"))
            .unwrap()
    );
    // Keep takes a move and OK.
    step(app.press_key("right"));
    step(app.press_key("enter"));
    step(app.wait_for_gone(PROMPT, Duration::from_secs(1)));
    assert_eq!(requested(app, &props), Some(2), "kept");
    // Remembered for this TV, in a file of its own.
    let stored = std::fs::read_to_string(
        crate::isolated::data_dir(rig.fixture.home.path()).join("display_modes"),
    )
    .expect("the remembered modes");
    assert!(stored.contains("accepted 3840 2160 50050"), "{stored}");
    // The self-check sees every frame presented.
    let app = &mut rig.fixture.app;
    step(app.run_for(Duration::from_secs(10)));
    send(app, "video-player", "pacing", pacing(token, 50.0, 49.9));
    assert_eq!(requested(app, &props), Some(2));
    // Stream information: the stream's rate beside the display's.
    step(app.press_key("enter"));
    step(app.wait_for("id:player-rates"));
    step(app.wait_for("text:50 fps · display 50 Hz"));
    step(app.back());
    // A zap to another 50p channel keeps the mode; the guide too.
    step(app.press_key("down"));
    step(app.run_for(Duration::from_secs(30)));
    assert_eq!(requested(app, &props), Some(2));
}

#[test]
fn back_during_the_notice_cancels_and_an_unanswered_trial_reverts() {
    fn here() {}
    let Some(mut rig) = start(std::any::type_name_of_val(&here)) else {
        return;
    };
    let props = rig.props.clone();
    let app = &mut rig.fixture.app;
    step(app.run_for(Duration::from_millis(5_500)));
    assert!(app.screen().matches(NOTICE).unwrap());
    step(app.back());
    assert!(!app.screen().matches(NOTICE).unwrap());
    assert!(full_screen(app), "Back stays in full-screen playback");
    step(app.run_for(Duration::from_secs(30)));
    assert_eq!(requested(app, &props), None, "canceled for this channel");

    // Another 50p channel: requested; nobody answers the prompt.
    let before = rig.token();
    let id = node(&rig.fixture.app, "video-player");
    let props_zap = rig.props.clone();
    let app = &mut rig.fixture.app;
    step(app.press_key("down"));
    // Advance past the zap switch delay once, then wait at fixed app time for
    // the new source token.
    step(app.run_for(Duration::from_millis(600)));
    step(
        app.wait_outside("next channel source token", Duration::from_secs(10), || {
            props_zap
                .lock()
                .unwrap()
                .get(&id)
                .and_then(|map| map.get("source"))
                .and_then(|v| v["token"].as_u64())
                .is_some_and(|token| token != before)
        }),
    );
    let token = rig.token();
    assert_ne!(token, before, "the next channel opened");
    let app = &mut rig.fixture.app;
    send(app, "video-player", "state", json!({ "state": "ready" }));
    send(
        app,
        "video-player",
        "size",
        json!({ "width": 1920, "height": 1080 }),
    );
    send(app, "video-player", "pacing", pacing(token, 50.0, 29.97));
    step(app.run_for(Duration::from_secs(8)));
    assert_eq!(requested(app, &props), Some(2));
    send(app, "device-signals", "display", display(2));
    step(app.wait_for(PROMPT));
    step(app.run_for(Duration::from_secs(16)));
    assert!(!app.screen().matches(PROMPT).unwrap());
    assert_eq!(requested(app, &props), Some(1), "back to 29.97");
    send(app, "device-signals", "display", display(1));
    assert_eq!(requested(app, &props), None, "then the system's own");
}

#[test]
fn back_right_after_a_switch_reverts_it() {
    fn here() {}
    let Some(mut rig) = start(std::any::type_name_of_val(&here)) else {
        return;
    };
    let props = rig.props.clone();
    let app = &mut rig.fixture.app;
    step(app.run_for(Duration::from_secs(8)));
    assert_eq!(requested(app, &props), Some(2));
    send(app, "device-signals", "display", display(2));
    step(app.wait_for(PROMPT));
    // Back on the prompt is Revert.
    step(app.back());
    step(app.wait_for_gone(PROMPT, Duration::from_secs(1)));
    assert_eq!(requested(app, &props), Some(1));
    assert!(full_screen(app));
}

#[test]
fn a_stored_setting_on_an_android_tablet_does_nothing() {
    fn here() {}
    let Some(mut rig) = start_on(std::any::type_name_of_val(&here), "tablet") else {
        return;
    };
    let props = rig.props.clone();
    let app = &mut rig.fixture.app;
    step(app.run_for(Duration::from_secs(10)));
    assert!(!app.screen().matches(NOTICE).unwrap());
    assert_eq!(requested(app, &props), None, "never offered: never asked");
}

/// Whether `selector`'s node was given the screen reader's focus.
fn reader_focus(app: &Headless, selector: &str) -> bool {
    let screen = app.screen();
    let id = screen.id(selector).unwrap();
    screen
        .commands()
        .iter()
        .any(|(node, c)| *node == id && *c == nsh_core::Command::AccessibilityFocus)
}

#[test]
fn a_screen_reader_follows_the_prompts_focus() {
    fn here() {}
    let Some(mut rig) = start(std::any::type_name_of_val(&here)) else {
        return;
    };
    let app = &mut rig.fixture.app;
    step(app.run_for(Duration::from_secs(8)));
    send(app, "device-signals", "display", display(2));
    step(app.wait_for(PROMPT));
    let revert = format!("{PROMPT} >> role:button[Revert]");
    let keep = format!("{PROMPT} >> role:button[Keep mode]");
    step(app.run_for(Duration::from_millis(100)));
    assert!(reader_focus(app, &revert), "on Revert when it opens");
    step(app.press_key("right"));
    step(app.run_for(Duration::from_millis(100)));
    assert!(reader_focus(app, &keep), "on Keep after a move");
}

#[test]
fn multiview_starts_no_switch() {
    fn here() {}
    let Some(mut rig) = start(std::any::type_name_of_val(&here)) else {
        return;
    };
    let props = rig.props.clone();
    let app = &mut rig.fixture.app;
    // Multiview from full-screen video before the dwell ends.
    // The control strip (M), then its Multiview.
    step(app.press_key("m"));
    step(app.wait_for("text:Multiview"));
    step(app.press("text:Multiview"));
    step(app.wait_for("id:multiview-picker"));
    step(app.run_for(Duration::from_secs(30)));
    assert!(!app.screen().matches(NOTICE).unwrap(), "no notice");
    assert_eq!(
        requested(app, &props),
        None,
        "nothing asked for in multiview"
    );
}
