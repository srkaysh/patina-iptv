//! Contract tests for Patina's headless test harness and the NSH behaviors it
//! relies on (`settle`, manual/paused clock waits, gesture timing, `press`
//! failure semantics, and `on_pick` timeout reporting).
//!
//! Run `headless_contract::` first whenever updating `nsh.rev`. If a test here
//! fails after an NSH bump, audit the tests that depend on the old behavior
//! before updating the expected contract.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use nsh_core::element::{Root, signal, spawn};
use nsh_core::geometry::point;
use nsh_core::prelude::*;
use nsh_core::time::Clock;
use nsh_engine::EngineConfig;
use tokio::sync::oneshot;

use crate::headless::{FROZEN_CLOCK_ADVICE, add_frozen_clock_note, format_frozen_clock_note};
use crate::{AppHeadlessExt, Headless};

/// Held workers' receivers, one entry per app (the key is the app's `gate`
/// prop): an app takes only its own, so tests running side by side on the
/// libtest threads cannot take each other's (one shared slot let the second
/// install overwrite the first).
static WORKER_GATES: Mutex<BTreeMap<u32, oneshot::Receiver<&'static str>>> =
    Mutex::new(BTreeMap::new());
static NEXT_WORKER_GATE: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, PartialEq, Props)]
struct HeldWorkerProps {
    gate: u32,
}

/// A root for [`HeldWorkerApp`] with a gate of its own, and the sender that
/// releases that gate's worker with the label to show.
fn held_worker_root() -> (Root, oneshot::Sender<&'static str>) {
    let (tx, rx) = oneshot::channel();
    let gate = NEXT_WORKER_GATE.fetch_add(1, Ordering::SeqCst);
    WORKER_GATES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(gate, rx);
    (
        Root::new::<HeldWorkerApp>(move || HeldWorkerProps { gate }),
        tx,
    )
}

#[component]
fn HeldWorkerApp(props: HeldWorkerProps) -> impl IntoElement {
    let label = signal("Initial");
    let rx = WORKER_GATES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&props.gate);
    if let Some(rx) = rx {
        let _task = spawn(async move {
            if let Ok(next) = rx.await {
                label.set(next);
            }
        });
    }
    view().child(text(move || label.get()))
}

#[component]
fn ShortTimerApp() -> impl IntoElement {
    let fired = signal(false);
    let _timer = set_timeout(Duration::from_millis(10), move || {
        fired.set(true);
    });
    view().child(text(move || {
        if fired.get() {
            "Timer fired"
        } else {
            "Waiting"
        }
    }))
}

/// How long [`LongTimerApp`]'s timer runs: far more app time than a wait that
/// passes real time can carry the clock through before a test reads it.
const LONG_TIMER_MS: u64 = 60_000;

/// An app with one long timer, armed as it mounts.
#[component]
fn LongTimerApp() -> impl IntoElement {
    let fired = signal(false);
    let _timer = set_timeout(Duration::from_millis(LONG_TIMER_MS), move || {
        fired.set(true);
    });
    view().child(text(move || {
        if fired.get() {
            "Timer fired"
        } else {
            "Waiting"
        }
    }))
}

/// The app clock's wall time at which [`LongTimerApp`]'s timer comes due, as
/// the engine says it, not as the test works it out: a manual clock moves
/// while a first wait passes real time, and the engine arms a timer from its
/// own frame time, which can stand a frame behind the clock.
fn long_timer_due_ms(app: &mut Headless) -> f64 {
    app.wait_for("text:Waiting").unwrap();
    let left = app
        .next_app_timer()
        .expect("the engine has the timer pending");
    assert!(
        left > Duration::from_millis(LONG_TIMER_MS / 2)
            && left <= Duration::from_millis(LONG_TIMER_MS),
        "the next app timer is the long timer, due in {left:?}"
    );
    app.clock().unix_ms() + left.as_secs_f64() * 1000.0
}

#[component]
fn StaticApp() -> impl IntoElement {
    view().child(text("Steady"))
}

#[component]
fn DraggableBoxApp() -> impl IntoElement {
    view()
        .test_id("drag-box")
        .w(px(200.0))
        .h(px(200.0))
        .child(text("Drag me"))
}

#[component]
fn DisabledButtonApp() -> impl IntoElement {
    view().child(
        view()
            .test_id("disabled-btn")
            .disabled(true)
            .on_press(|| {})
            .child(text("Disabled")),
    )
}

static ENABLE_GATE: Mutex<Option<oneshot::Receiver<()>>> = Mutex::new(None);
static PRESS_ONCE_COUNT: AtomicUsize = AtomicUsize::new(0);

#[component]
fn DelayedEnableButtonApp() -> impl IntoElement {
    let disabled = signal(true);
    let pressed = signal(false);
    let rx = ENABLE_GATE.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(rx) = rx {
        let _task = spawn(async move {
            if rx.await.is_ok() {
                disabled.set(false);
            }
        });
    }
    view().child(
        view()
            .test_id("delayed-btn")
            .disabled(move || disabled.get())
            .on_press(move || pressed.set(true))
            .child(text(
                move || if pressed.get() { "Pressed" } else { "Pending" },
            )),
    )
}

#[component]
fn SinglePressApp() -> impl IntoElement {
    view().child(
        view()
            .test_id("once-btn")
            .on_press(|| {
                PRESS_ONCE_COUNT.fetch_add(1, Ordering::SeqCst);
            })
            .child(text("Tap once")),
    )
}

#[component]
fn LongPressOnlyApp() -> impl IntoElement {
    let triggered = signal(false);
    view().child(
        view()
            .test_id("long-press-only")
            .on_long_press(move || triggered.set(true))
            .child(text(move || {
                if triggered.get() {
                    "Long pressed"
                } else {
                    "Hold me"
                }
            })),
    )
}

#[component]
fn SplashApp() -> impl IntoElement {
    let splash = signal(true);
    let _timer = set_timeout(Duration::from_millis(150), move || {
        splash.set(false);
    });
    view()
        .child(when(
            move || !splash.get(),
            || view().child(text("Splash cleared")),
        ))
        .child(when(
            move || splash.get(),
            || view().test_id("startup-splash").child(text("Loading")),
        ))
}

/// How long [`DebouncedApp`] waits, in app time, before it publishes.
const DEBOUNCE: Duration = Duration::from_millis(300);

/// Publishes its result only after [`DEBOUNCE`] of app time, from a task
/// waiting on an app timer: what an import's progress loop, a debounce or a
/// refresh publication does (`owner.delay`, NSH's `timer`).
#[component]
fn DebouncedApp() -> impl IntoElement {
    let published = signal(false);
    let _task = spawn(async move {
        timer(DEBOUNCE).await;
        published.set(true);
    });
    view().child(text(move || {
        if published.get() {
            "Published"
        } else {
            "Pending"
        }
    }))
}

/// [`RealTimeWorkApp`]'s worker, released by its test alone.
static REAL_TIME_GATE: Mutex<Option<oneshot::Receiver<()>>> = Mutex::new(None);

/// Shows `Done` once a worker outside app time answers (a socket, SQLite, a
/// Tokio task): what a real-time wait is for.
#[component]
fn RealTimeWorkApp() -> impl IntoElement {
    let done = signal(false);
    let rx = REAL_TIME_GATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(rx) = rx {
        let _task = spawn(async move {
            if rx.await.is_ok() {
                done.set(true);
            }
        });
    }
    view().child(text(move || if done.get() { "Done" } else { "Working" }))
}

#[test]
fn settle_returns_while_worker_is_still_held() {
    let (root, release) = held_worker_root();
    let mut app = Headless::start(EngineConfig::new(root)).unwrap();
    app.wait_for("text:Initial").unwrap();

    // `settle` returns `true` promptly without waiting for external/background
    // work still held on a gate.
    assert!(
        app.settle(),
        "settle() must complete without waiting on a held worker"
    );
    assert!(app.shows("Initial"));
    assert!(!app.shows("Released"));

    // Releasing the gate lets the background task complete and update the screen.
    release.send("Released").unwrap();
    app.wait_for("text:Released").unwrap();
    assert!(app.shows("Released"));
}

#[test]
fn settle_on_system_clock_waits_for_short_timer() {
    let mut app = Headless::start(EngineConfig::new(Root::of::<ShortTimerApp>())).unwrap();
    app.settle();
    app.wait(Duration::ZERO).unwrap();
    assert!(
        app.shows("Timer fired"),
        "expected settle() on system clock to wait for a 10 ms timer"
    );
}

#[test]
fn controlled_wait_rejects_hidden_clock_advancement() {
    let mut app = Headless::start_controlled(EngineConfig::new(Root::of::<StaticApp>())).unwrap();
    app.wait_for("text:Steady").unwrap();
    let clock = app.clock().clone();
    let err = app
        .wait_outside("synthetic worker", Duration::from_secs(1), || {
            clock.advance_to(clock.now() + Duration::from_millis(1));
            true
        })
        .expect_err("a real-time wait cannot move controlled time");
    assert!(err.contains("category 3"), "{err}");
}

#[test]
fn audit_reports_only_the_first_wait_on_a_persistent_control() {
    const CHILD: &str = "IPTV_AUDIT_CONTRACT_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let mut app =
            Headless::start_controlled(EngineConfig::new(Root::of::<LongPressOnlyApp>())).unwrap();
        app.wait_for("id:long-press-only").unwrap();
        app.long_press("id:long-press-only").unwrap();
        app.wait_for("id:long-press-only").unwrap();
        app.wait_for("id:long-press-only").unwrap();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "headless_contract::audit_reports_only_the_first_wait_on_a_persistent_control",
        ])
        .env(CHILD, "1")
        .env("IPTV_TEST_STABILITY_DIR", dir.path())
        .env_remove("IPTV_TEST_SETTLE_AUDIT")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "audit child failed with {}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let file = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let raw = std::fs::read_to_string(file).unwrap();
    assert!(!raw.contains("long-press-only"));
    let events: Vec<serde_json::Value> = raw
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), 2, "{raw}");
    assert_eq!(events[0]["action"], "controlled_start");
    assert_eq!(events[1]["category"], 4);
    assert_eq!(events[1]["action"], "long_press");
    assert!(
        events[1]["site"]
            .as_str()
            .unwrap()
            .contains("headless_contract.rs")
    );
}

#[test]
fn asserting_quiescence_keeps_controlled_time_fixed() {
    let mut app = Headless::start_controlled(EngineConfig::new(Root::of::<StaticApp>())).unwrap();
    app.wait_for("text:Steady").unwrap();
    let before = app.clock().unix_ms();
    app.assert_quiet(Duration::from_millis(10));
    assert_eq!(app.clock().unix_ms(), before);
}

#[test]
fn wait_until_on_manual_clock_advances_in_100ms_steps_up_to_timeout() {
    let mut config = EngineConfig::new(Root::of::<StaticApp>());
    config.clock = Clock::manual(SystemTime::now());
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:Steady").unwrap();

    let clock = app.clock().clone();
    let start = clock.now();
    let timeout = Duration::from_millis(250);
    let scaled = crate::isolated::scaled_duration(timeout);
    let stamps = RefCell::new(Vec::new());

    let err = app
        .wait_until("never true", timeout, |screen| {
            stamps.borrow_mut().push(clock.now());
            screen.matches("text:Never").unwrap_or(false)
        })
        .expect_err("wait_until must time out when predicate stays false");
    assert!(
        err.contains("never true never happened"),
        "unexpected error: {err}"
    );

    let stamps = stamps.into_inner();
    assert!(
        stamps.len() >= 2,
        "expected multiple observations across manual-clock wait, got {}",
        stamps.len()
    );
    for pair in stamps.windows(2) {
        let step = pair[1].saturating_duration_since(pair[0]);
        assert!(
            step <= Duration::from_millis(100),
            "manual-clock wait jumped {} ms between looks (limit 100 ms)",
            step.as_millis()
        );
    }

    let total = clock.now().saturating_duration_since(start);
    assert_eq!(
        total, scaled,
        "expected wait_until to advance manual clock by the full scaled timeout"
    );
}

#[test]
fn wait_for_after_pause_clock_times_out_in_real_time_without_moving_clock() {
    let mut config = EngineConfig::new(Root::of::<StaticApp>());
    config.clock = Clock::manual(SystemTime::now());
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:Steady").unwrap();
    app.pause_clock().unwrap();

    let app_start = app.clock().now();
    let wall_start = Instant::now();
    let timeout = Duration::from_millis(120);
    let scaled = crate::isolated::scaled_duration(timeout);

    let err = app
        .wait_for_within("text:Missing", timeout)
        .expect_err("missing target must time out");
    assert!(err.contains("never happened"), "unexpected error: {err}");
    assert_eq!(
        app.clock().now(),
        app_start,
        "wait_for_within must not advance a paused manual clock"
    );
    assert!(
        wall_start.elapsed() >= scaled.saturating_sub(Duration::from_millis(20)),
        "paused-clock wait_for_within returned too early: {:?} < {:?}",
        wall_start.elapsed(),
        scaled
    );
}

#[test]
fn wait_after_pause_clock_only_passes_real_time_and_run_for_moves_exact_app_time() {
    let mut config = EngineConfig::new(Root::of::<StaticApp>());
    config.clock = Clock::manual(SystemTime::now());
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:Steady").unwrap();
    app.pause_clock().unwrap();

    let app_start = app.clock().now();
    let wall_start = Instant::now();
    app.wait(Duration::from_millis(80)).unwrap();
    assert_eq!(
        app.clock().now(),
        app_start,
        "wait() must not advance a paused manual clock"
    );
    assert!(
        wall_start.elapsed() >= Duration::from_millis(60),
        "wait() on a paused clock should elapse real time, elapsed {:?}",
        wall_start.elapsed()
    );

    let step = Duration::from_millis(250);
    app.run_for(step).unwrap();
    assert_eq!(
        app.clock().now().saturating_duration_since(app_start),
        step,
        "run_for() must advance the manual clock by exactly the requested duration"
    );
}

#[test]
fn drag_on_paused_clock_advances_expected_gesture_time() {
    let mut config = EngineConfig::new(Root::of::<DraggableBoxApp>());
    config.clock = Clock::manual(SystemTime::now());
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:drag-box").unwrap();
    app.pause_clock().unwrap();

    let before = app.clock().now();
    app.drag("id:drag-box", point(px(50.0), px(0.0))).unwrap();
    let elapsed = app.clock().now().saturating_duration_since(before);

    // Default DragOptions uses LANDING = 100 ms (5 display frames at 16.667 ms
    // since 6 * 16.667 ms > 100 ms) plus ceil(50 / 10) = 5 drag-step frames
    // = 10 display frames total.
    let expected = Duration::from_micros(16_667) * 10;
    assert_eq!(
        elapsed, expected,
        "drag(50 px) on a paused clock moved app time by {:?}, expected {:?}",
        elapsed, expected
    );
}

#[test]
fn nsh_press_fails_immediately_on_missing_or_disabled_target() {
    let mut app = Headless::start(EngineConfig::new(Root::of::<DisabledButtonApp>())).unwrap();
    app.wait_for("id:disabled-btn").unwrap();

    assert_eq!(app.screen().press_target("id:missing-btn"), Ok(None));
    assert_eq!(app.screen().press_target("id:disabled-btn"), Ok(None));

    let started = Instant::now();
    let missing_err = (*app)
        .press("id:missing-btn")
        .expect_err("NSH press on a missing target must fail");
    let disabled_err = (*app)
        .press("id:disabled-btn")
        .expect_err("NSH press on a disabled target must fail");

    assert!(
        started.elapsed() < Duration::from_secs(1),
        "NSH press should fail immediately, took {:?}",
        started.elapsed()
    );
    assert!(
        !missing_err.is_empty() && !disabled_err.is_empty(),
        "expected descriptive errors: missing={missing_err:?}, disabled={disabled_err:?}"
    );
}

#[test]
fn wait_until_with_on_pick_reports_full_timeout() {
    let mut app = Headless::start(EngineConfig::new(Root::of::<StaticApp>())).unwrap();
    app.wait_for("text:Steady").unwrap();
    app.on_pick(|_| Vec::new());

    let timeout = Duration::from_millis(150);
    let scaled = crate::isolated::scaled_duration(timeout);
    let err = app
        .wait_until("picker target", timeout, |screen| {
            screen.matches("text:Never").unwrap_or(false)
        })
        .expect_err("wait_until must time out");

    let expected = format!("picker target never happened in {} ms", scaled.as_millis());
    assert!(
        err.contains(&expected),
        "expected timeout error to name full timeout `{expected}`, got: {err}"
    );
}

#[test]
fn press_waits_for_held_worker_to_enable_button_while_press_now_fails() {
    let (tx, rx) = oneshot::channel();
    *ENABLE_GATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(rx);

    let mut config = EngineConfig::new(Root::of::<DelayedEnableButtonApp>());
    config.clock = Clock::manual(SystemTime::now());
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:delayed-btn").unwrap();

    // While the worker is held, the button is disabled and press_now fails immediately.
    let err = app
        .press_now("id:delayed-btn")
        .expect_err("press_now must fail immediately while button is disabled");
    assert!(err.contains("disabled"), "unexpected error: {err}");

    let before = app.clock().now();
    // Release the worker; `press` waits for the button to become enabled without
    // advancing the manual clock, then presses it once.
    tx.send(()).unwrap();
    app.press("id:delayed-btn").unwrap();
    assert_eq!(
        app.clock().now(),
        before,
        "waiting inside press() must hold a manual clock still"
    );
    app.wait_for("text:Pressed").unwrap();
    assert!(app.shows("Pressed"));
}

/// With the input unmounted, `act` (an input action on it) must wait: the
/// worker is released from another thread the moment the action starts, so
/// the input mounts while the action is already looking for it. (Released
/// first, the action would find it, and the test would pass without the wait;
/// the architecture check on the wrapper is what holds that line.)
fn acts_once_the_input_mounts(
    (mut app, release): (Headless, oneshot::Sender<()>),
    act: impl FnOnce(&mut Headless) -> Result<(), String>,
) -> Headless {
    app.wait_for("text:typed:").unwrap();
    assert_eq!(app.screen().matches("id:late-field"), Ok(false));
    let (starting, started) = std::sync::mpsc::channel::<()>();
    let worker = std::thread::spawn(move || {
        started.recv().unwrap();
        release.send(()).unwrap();
    });
    starting.send(()).unwrap();
    act(&mut app).unwrap();
    worker.join().unwrap();
    assert_eq!(app.screen().matches("id:late-field"), Ok(true));
    app
}

#[test]
fn type_text_waits_for_the_input_to_mount() {
    let mut app: Headless = acts_once_the_input_mounts(start_type_field(), |app| {
        app.type_text("id:late-field", "abc")
    });
    app.wait_for("text:typed:abc").unwrap();
}

#[test]
fn clear_waits_for_the_input_to_mount() {
    let _app: Headless =
        acts_once_the_input_mounts(start_clear_field(), |app| app.clear("id:late-field"));
}

#[test]
fn submit_waits_for_the_input_to_mount() {
    let _app: Headless =
        acts_once_the_input_mounts(start_submit_field(), |app| app.submit("id:late-field"));
}

#[test]
fn compose_waits_for_the_input_to_mount() {
    let _app: Headless = acts_once_the_input_mounts(start_compose_field(), |app| {
        app.compose("id:late-field", "ab")
    });
}

#[test]
fn raw_nsh_type_text_fails_at_once_on_an_unmounted_input() {
    let (mut app, _release): (Headless, _) = start_raw_field();
    app.wait_for("text:typed:").unwrap();
    let started = Instant::now();
    let err = (*app)
        .type_text("id:late-field", "abc")
        .expect_err("NSH type_text on a missing input must fail");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "took {:?}",
        started.elapsed()
    );
    assert!(!err.is_empty());
}

#[test]
fn press_sends_tap_only_once() {
    PRESS_ONCE_COUNT.store(0, Ordering::SeqCst);
    let mut app = Headless::start(EngineConfig::new(Root::of::<SinglePressApp>())).unwrap();
    app.wait_for("id:once-btn").unwrap();

    app.press("id:once-btn").unwrap();
    assert_eq!(
        PRESS_ONCE_COUNT.load(Ordering::SeqCst),
        1,
        "press() must dispatch the tap exactly once"
    );
}

#[test]
fn long_press_on_long_press_only_target_dispatches_promptly() {
    let mut app = Headless::start(EngineConfig::new(Root::of::<LongPressOnlyApp>())).unwrap();
    app.wait_for("id:long-press-only").unwrap();

    let started = Instant::now();
    app.long_press("id:long-press-only").unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "long_press() on an on_long_press-only target must not stall for WAIT, took {:?}",
        started.elapsed()
    );
    app.wait_for("text:Long pressed").unwrap();
    assert!(app.shows("Long pressed"));
}

#[test]
fn start_controlled_installs_and_pauses_manual_clock() {
    let mut app =
        Headless::start_controlled(EngineConfig::new(Root::of::<ShortTimerApp>())).unwrap();
    assert!(
        app.clock().is_manual(),
        "start_controlled must install a manual clock when config uses the system clock"
    );
    app.wait_for("text:Waiting").unwrap();
    let app_start = app.clock().now();
    let err = app
        .wait_for_within("text:Timer fired", Duration::from_millis(80))
        .expect_err("paused clock wait must not fire a 10 ms app timer");
    assert!(err.contains("never happened"), "unexpected error: {err}");
    assert_eq!(
        app.clock().now(),
        app_start,
        "start_controlled must keep app time frozen during waits"
    );

    app.run_for(Duration::from_millis(10)).unwrap();
    app.wait_for("text:Timer fired").unwrap();
    assert!(app.shows("Timer fired"));

    // Caller-provided manual clocks are preserved.
    let mut custom = EngineConfig::new(Root::of::<StaticApp>());
    custom.clock = Clock::manual(SystemTime::UNIX_EPOCH);
    let custom_app = Headless::start_controlled(custom).unwrap();
    assert_eq!(custom_app.clock().unix_ms(), 0.0);
}

#[test]
fn run_until_advances_app_time_step_by_step_up_to_limit() {
    let mut app =
        Headless::start_controlled(EngineConfig::new(Root::of::<ShortTimerApp>())).unwrap();
    app.wait_for("text:Waiting").unwrap();
    let before = app.clock().now();
    app.run_until("short timer fires", Duration::from_millis(250), |screen| {
        screen.shows("Timer fired")
    })
    .unwrap();
    let moved = app.clock().now().saturating_duration_since(before);
    assert!(
        moved > Duration::ZERO && moved <= crate::headless::PROGRESS_FRAME,
        "expected run_until to fire the 10 ms timer in one step, moved {moved:?}"
    );

    let mut steady =
        Headless::start_controlled(EngineConfig::new(Root::of::<StaticApp>())).unwrap();
    steady.wait_for("text:Steady").unwrap();
    let start = steady.clock().now();
    let limit = Duration::from_millis(200);
    let err = steady
        .run_until("never happens", limit, |screen| screen.shows("Never"))
        .expect_err("run_until must fail once max_app_time is exhausted");
    assert!(
        err.contains("never happened in 200 ms of app time"),
        "unexpected error: {err}"
    );
    assert_eq!(
        steady.clock().now().saturating_duration_since(start),
        limit,
        "run_until must stop at exactly max_app_time"
    );
}

/// A controlled app whose clock stands at a fractional millisecond count.
fn fractional_clock_app(root: Root, nanos: u64) -> Headless {
    let mut config = EngineConfig::new(root);
    config.clock = Clock::manual(SystemTime::UNIX_EPOCH + Duration::from_nanos(nanos));
    Headless::start_controlled(config).unwrap()
}

#[test]
fn fast_forward_to_never_lands_short_of_a_fractional_moment() {
    // Origins and marks whose difference has a fraction of a millisecond that
    // a truncating `as u64` jump loses, from a small epoch count to one in the
    // trillions of milliseconds where `f64` has a resolution near 240 ns.
    for (origin_ns, ahead_ms) in [
        (123_456_789_u64, 1_000.4),
        (123_456_789, 999.999_9),
        (123_456_789, 0.000_001),
        (1_787_000_000_123_456_789, 1_000.4),
        (1_787_000_000_123_456_789, 1_000.000_000_1),
        (1_787_000_000_999_999_999, 59_999.999),
        (1_787_000_000_000_000_000, 1_000.0),
    ] {
        let mut app = fractional_clock_app(Root::of::<StaticApp>(), origin_ns);
        app.wait_for("text:Steady").unwrap();
        let start = app.clock().unix_ms();
        let at = start + ahead_ms;
        app.fast_forward_to(at).unwrap();
        let now = app.clock().unix_ms();
        assert!(
            now >= at,
            "origin {origin_ns} ns, {ahead_ms} ms ahead: the clock reads {now}, short of {at}"
        );
        assert!(
            now - at < 0.01,
            "origin {origin_ns} ns, {ahead_ms} ms ahead: the clock reads {now}, \
             more than 10 µs past {at}"
        );
    }
}

#[test]
fn fast_forward_to_the_moment_it_stands_at_moves_nothing_and_a_past_moment_fails() {
    let mut app = fractional_clock_app(Root::of::<StaticApp>(), 123_456_789);
    app.wait_for("text:Steady").unwrap();
    let here = app.clock().now();
    let at = app.clock().unix_ms();
    app.fast_forward_to(at).unwrap();
    assert_eq!(
        app.clock().now(),
        here,
        "the moment it stands at is no jump"
    );

    app.fast_forward_to(at + 5.0).unwrap();
    let there = app.clock().now();
    let err = app
        .fast_forward_to(at + 4.999)
        .expect_err("a moment already past is an error");
    assert!(err.contains("already past"), "unexpected error: {err}");
    for bad in [f64::NAN, f64::INFINITY] {
        let err = app.fast_forward_to(bad).expect_err("not a finite time");
        assert!(err.contains("not a finite time"), "unexpected error: {err}");
    }
    assert_eq!(
        app.clock().now(),
        there,
        "a refused jump leaves app time alone"
    );
}

#[test]
fn run_until_past_runs_a_timer_due_a_fraction_after_the_moment() {
    // Control: the due moment read from the app is the moment the timer runs.
    let mut control = fractional_clock_app(Root::of::<LongTimerApp>(), 123_456_789);
    let due_ms = long_timer_due_ms(&mut control);
    control.fast_forward_to(due_ms - 0.001).unwrap();
    control.wait_for("text:Waiting").unwrap();
    control.fast_forward_to(due_ms + 0.001).unwrap();
    control.wait_for("text:Timer fired").unwrap();

    // A moment a fraction of a millisecond before the timer comes due.
    let mut app = fractional_clock_app(Root::of::<LongTimerApp>(), 123_456_789);
    let due_ms = long_timer_due_ms(&mut app);
    let at = due_ms - 0.000_5;
    app.fast_forward_to(at).unwrap();
    assert!(app.clock().unix_ms() >= at);
    assert!(
        app.shows("Waiting") && !app.shows("Timer fired"),
        "the jump to the moment leaves the timer a fraction short of due"
    );
    app.run_until_past(at, "the timer fires", |screen| screen.shows("Timer fired"))
        .unwrap();
    assert!(app.clock().unix_ms() >= at);
    assert!(app.shows("Timer fired"));
}

#[test]
fn run_until_past_does_not_return_before_the_moment_and_stops_a_frame_after_it() {
    // `done` already holds, but the moment has not passed: time still runs up
    // to it.
    let mut app = fractional_clock_app(Root::of::<StaticApp>(), 123_456_789);
    app.wait_for("text:Steady").unwrap();
    let at = app.clock().unix_ms() + 250.000_5;
    app.run_until_past(at, "steady text", |screen| screen.shows("Steady"))
        .unwrap();
    assert!(app.clock().unix_ms() >= at, "returned before the moment");

    // `done` never holds: the limit is the time left plus one frame, no more.
    let mut app = fractional_clock_app(Root::of::<StaticApp>(), 123_456_789);
    app.wait_for("text:Steady").unwrap();
    let start = app.clock().now();
    let at = app.clock().unix_ms() + 250.0;
    let err = app
        .run_until_past(at, "never happens", |screen| screen.shows("Never"))
        .expect_err("done never holds");
    assert!(
        err.contains("never happened in 350 ms of app time"),
        "unexpected error: {err}"
    );
    let moved = app.clock().now().saturating_duration_since(start);
    assert!(
        (Duration::from_millis(350)..Duration::from_millis(350) + Duration::from_micros(10))
            .contains(&moved),
        "the limit is the time left and one frame, moved {moved:?}"
    );

    // A moment already past leaves one frame for `done`: the timer, due 50 ms
    // after the jump, runs within it.
    let mut app = fractional_clock_app(Root::of::<LongTimerApp>(), 123_456_789);
    let due_ms = long_timer_due_ms(&mut app);
    app.fast_forward_to(due_ms - 50.0).unwrap();
    app.wait_for("text:Waiting").unwrap();
    let at = app.clock().unix_ms() - 5.0;
    app.run_until_past(at, "the timer fires", |screen| screen.shows("Timer fired"))
        .unwrap();
}

#[test]
fn controlled_first_wait_clears_startup_splash_via_run_until() {
    let mut app = Headless::start_controlled(EngineConfig::new(Root::of::<SplashApp>())).unwrap();
    app.wait_for("id:startup-splash").unwrap();
    assert!(app.screen().matches("id:startup-splash").unwrap());
    app.wait_for("text:Splash cleared").unwrap();
    assert!(app.shows("Splash cleared"));
    assert!(!app.screen().matches("id:startup-splash").unwrap());

    // First-call run_until respects max_app_time (including Duration::ZERO)
    // without an unbudgeted readiness advance.
    let mut budgeted =
        Headless::start_controlled(EngineConfig::new(Root::of::<SplashApp>())).unwrap();
    let before = budgeted.clock().now();
    let err = budgeted
        .run_until(
            "splash cleared with zero budget",
            Duration::ZERO,
            |screen| screen.shows("Splash cleared"),
        )
        .expect_err("zero-budget run_until must not advance app time past the splash");
    assert!(
        err.contains("never happened in 0 ms of app time"),
        "unexpected error: {err}"
    );
    assert_eq!(
        budgeted.clock().now(),
        before,
        "zero-budget run_until must leave the manual clock untouched"
    );
}

/// How many `Create` items an observer set up now sees: `[in the batches
/// the start applied, in later ones]`.
fn observe_creates(app: &mut Headless) -> Arc<[AtomicUsize; 2]> {
    let creates: Arc<[AtomicUsize; 2]> = Arc::default();
    let counted = creates.clone();
    app.observe(move |step, batch| {
        let created = batch
            .items
            .iter()
            .filter(|item| matches!(item, nsh_core::MountItem::Create { .. }))
            .count();
        counted[usize::from(step != "open")].fetch_add(created, Ordering::SeqCst);
    });
    creates
}

/// #792: pausing a controlled start's clock applies what the engine sent by
/// then, before a launch's setup hook can observe. An observer set before
/// anything else is applied still sees those batches; one set later sees
/// only what comes after it.
#[test]
fn an_observer_set_up_after_the_start_sees_the_batches_the_start_applied() {
    // The first frame, applied before anything observes (`settle` names no
    // step, as the drain in `pause_clock` comes before its step's name).
    let mut app = Headless::start(EngineConfig::new(Root::of::<StaticApp>())).unwrap();
    assert!(app.settle());
    assert!(app.shows("Steady"));
    let creates = observe_creates(&mut app);
    assert!(creates[0].load(Ordering::SeqCst) > 0, "the start's views");
    assert_eq!(creates[1].load(Ordering::SeqCst), 0);

    let (root, release) = held_worker_root();
    let mut app = Headless::start(EngineConfig::new(root)).unwrap();
    app.wait_for("text:Initial").unwrap();
    release.send("Released").unwrap();
    app.wait_for("text:Released").unwrap();
    let creates = observe_creates(&mut app);
    assert_eq!(
        creates[0].load(Ordering::SeqCst),
        0,
        "an observer set after later batches sees none from before"
    );
}

/// What awaits app-time work on a paused clock can never see it: the wait
/// passes real time only. Its timeout says the clock is paused, when the
/// next app timer is due and what to use instead (PR #797's guide refresh;
/// `docs/test-stability.md` category 3), ahead of the screen it lists, and
/// the clock stays where it was.
#[test]
fn a_paused_clock_wait_for_app_time_work_names_the_pending_timer() {
    let mut app =
        Headless::start_controlled(EngineConfig::new(Root::of::<DebouncedApp>())).unwrap();
    app.wait_for("text:Pending").unwrap();
    let app_start = app.clock().now();
    let timeout = Duration::from_millis(80);
    let scaled = crate::isolated::scaled_duration(timeout);
    let note = format!(
        "never happened in {} ms; the app clock is paused and the next app timer is due in {} \
         ms of app time: {}",
        scaled.as_millis(),
        DEBOUNCE.as_millis(),
        FROZEN_CLOCK_ADVICE
    );

    let err = app
        .wait_for_within("text:Published", timeout)
        .expect_err("a paused clock never reaches the debounce");
    assert!(err.contains(&note), "wait_for_within: {err}");
    assert!(
        err.find(&note) < err.find("(clock=manual"),
        "the note leads the diagnostics: {err}"
    );
    let err = app
        .wait_until("published", timeout, |screen| screen.shows("Published"))
        .expect_err("a paused clock never reaches the debounce");
    assert!(err.contains(&note), "wait_until: {err}");
    let err = app
        .wait_for_gone("text:Pending", timeout)
        .expect_err("a paused clock never reaches the debounce");
    assert!(err.contains(&note), "wait_for_gone: {err}");
    let err = app
        .wait_outside("published outside", timeout, || false)
        .expect_err("a paused clock never reaches the debounce");
    assert!(err.contains(&note), "wait_outside: {err}");
    assert_eq!(app.clock().now(), app_start, "the waits held the clock");

    // What the note advises: a wait that moves app time sees it.
    app.run_until("published", DEBOUNCE * 2, |screen| {
        screen.shows("Published")
    })
    .unwrap();
    assert_eq!(
        app.clock().now().saturating_duration_since(app_start),
        DEBOUNCE
    );
}

/// The note changes nothing else: an ordinary wait for real-time work on a
/// paused clock still passes, a timeout with no app timer pending gets no
/// note, and run_until's own (app-time) timeout keeps its wording.
#[test]
fn a_paused_clock_wait_for_real_time_work_still_passes_without_a_note() {
    let (release, rx) = oneshot::channel();
    *REAL_TIME_GATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(rx);
    let mut app =
        Headless::start_controlled(EngineConfig::new(Root::of::<RealTimeWorkApp>())).unwrap();
    app.wait_for("text:Working").unwrap();
    let app_start = app.clock().now();
    release.send(()).unwrap();
    app.wait_for("text:Done").unwrap();
    assert_eq!(app.clock().now(), app_start);

    let err = app
        .wait_for_within("text:Missing", Duration::from_millis(40))
        .expect_err("nothing shows `Missing`");
    assert!(err.contains("never happened in "), "{err}");
    assert!(
        !err.contains(FROZEN_CLOCK_ADVICE),
        "no app timer pending, no note: {err}"
    );

    let mut timed =
        Headless::start_controlled(EngineConfig::new(Root::of::<DebouncedApp>())).unwrap();
    timed.wait_for("text:Pending").unwrap();
    let err = timed
        .run_until("published", Duration::from_millis(100), |screen| {
            screen.shows("Published")
        })
        .expect_err("100 ms of app time ends before the debounce");
    assert!(
        !err.contains(FROZEN_CLOCK_ADVICE),
        "run_until moves the clock: {err}"
    );
}

/// The note goes right after a real-time timeout, and nowhere else.
#[test]
fn the_frozen_clock_note_goes_after_a_real_time_timeout_only() {
    assert_eq!(format_frozen_clock_note(None), None);
    let note = format_frozen_clock_note(Some(Duration::from_millis(250))).unwrap();
    assert!(
        note.starts_with(
            "the app clock is paused and the next app timer is due in 250 ms of app time: "
        ),
        "{note}"
    );
    assert!(
        format_frozen_clock_note(Some(Duration::ZERO))
            .unwrap()
            .contains("next app timer is due now: ")
    );

    assert_eq!(
        add_frozen_clock_note(
            "`text:A` showing never happened in 5000 ms; on screen: [\"B\"] (clock=manual)".into(),
            "NOTE"
        ),
        "`text:A` showing never happened in 5000 ms; NOTE; on screen: [\"B\"] (clock=manual)"
    );
    assert_eq!(
        add_frozen_clock_note(
            "alert dialog `T` never opened in 80 ms (clock=manual)".into(),
            "NOTE"
        ),
        "alert dialog `T` never opened in 80 ms; NOTE (clock=manual)"
    );
    for untouched in [
        "x never happened in 200 ms of app time (clock=manual)",
        "x never happened: app exited",
        "no view matches `text:A`",
    ] {
        assert_eq!(add_frozen_clock_note(untouched.into(), "NOTE"), untouched);
    }
}

#[component]
fn PickOnceApp() -> impl IntoElement {
    let status = signal("Idle");
    view()
        .child(
            view()
                .test_id("pick-now")
                .on_press(move || {
                    let _task = spawn(async move {
                        let _ = nsh_core::element::pick_files(
                            nsh_core::picker::FilePickRequest::new(false, 1),
                        )
                        .await;
                        status.set("Picked");
                    });
                })
                .child(text("Pick")),
        )
        .child(text(move || status.get()))
}

#[test]
fn wait_timeout_after_on_pick_reports_sanitized_picker_diagnostics() {
    use nsh_core::{ImageData, picker::PickedFile};

    let mut app = Headless::start_controlled(EngineConfig::new(Root::of::<PickOnceApp>())).unwrap();
    app.wait_for("text:Idle").unwrap();
    app.on_pick(|_| {
        vec![PickedFile::new(
            "/secret/dir/synthetic.m3u?token=leak#frag",
            "audio/x-mpegurl",
            ImageData::new(b"#EXTM3U\n".to_vec()),
        )]
    });
    app.press("id:pick-now").unwrap();
    app.wait_for("text:Picked").unwrap();

    let err = app
        .wait_for_within("text:NeverAppears", Duration::from_millis(40))
        .expect_err("nothing shows `NeverAppears`");
    assert!(err.contains("picks_seen=1"), "{err}");
    assert!(err.contains("picks_answered=1"), "{err}");
    assert!(err.contains("pending_pick=false"), "{err}");
    assert!(err.contains("last_pick_files=[synthetic.m3u]"), "{err}");
    assert!(!err.contains("/secret"), "path prefix leaked: {err}");
    assert!(!err.contains("token=leak"), "query string leaked: {err}");
    assert!(!err.contains("#frag"), "fragment leaked: {err}");
}

/// An app whose input mounts only once a worker outside app time answers (a
/// Tokio task, SQLite): what a screen that opens its search field after a
/// load does. Each test takes its own app and gate, so tests that run side by
/// side cannot take each other's gate. `$start` starts the app on a held
/// clock and returns the gate's release.
macro_rules! late_field_app {
    ($app:ident, $gate:ident, $start:ident) => {
        static $gate: Mutex<Option<oneshot::Receiver<()>>> = Mutex::new(None);

        #[component]
        fn $app() -> impl IntoElement {
            let mounted = signal(false);
            let typed = signal(String::new());
            let rx = $gate.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(rx) = rx {
                let _task = spawn(async move {
                    if rx.await.is_ok() {
                        mounted.set(true);
                    }
                });
            }
            view()
                .child(text(move || format!("typed:{}", typed.get())))
                .child(when(
                    move || mounted.get(),
                    move || {
                        nsh_base::input()
                            .test_id("late-field")
                            .on_change(move |value: &str| typed.set(value.to_owned()))
                    },
                ))
        }

        fn $start() -> (Headless, oneshot::Sender<()>) {
            let (tx, rx) = oneshot::channel();
            *$gate.lock().unwrap_or_else(|e| e.into_inner()) = Some(rx);
            let app = Headless::start_controlled(EngineConfig::new(Root::of::<$app>())).unwrap();
            (app, tx)
        }
    };
}

late_field_app!(TypeFieldApp, TYPE_FIELD_GATE, start_type_field);
late_field_app!(ClearFieldApp, CLEAR_FIELD_GATE, start_clear_field);
late_field_app!(SubmitFieldApp, SUBMIT_FIELD_GATE, start_submit_field);
late_field_app!(ComposeFieldApp, COMPOSE_FIELD_GATE, start_compose_field);
late_field_app!(RawFieldApp, RAW_FIELD_GATE, start_raw_field);

/// A future that wakes itself and stays pending: an engine task that keeps
/// itself running, as a polling loop with no await on the outside does.
struct Spin;

impl std::future::Future for Spin {
    type Output = ();

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        cx.waker().wake_by_ref();
        std::task::Poll::Pending
    }
}

/// A button whose press starts a task that keeps waking itself and draws
/// nothing: the engine is never idle, and no batch comes.
#[component]
fn QuietSpinApp() -> impl IntoElement {
    view().child(
        view()
            .test_id("spin-btn")
            .on_press(|| {
                // The task is the step's work for the rest of the scenario.
                std::mem::forget(spawn(async {
                    loop {
                        Spin.await;
                    }
                }));
            })
            .child(text("Spin")),
    )
}

/// How long [`BlockedEngineApp`]'s press holds the engine thread.
const ENGINE_BLOCKED: Duration = Duration::from_millis(2_400);

/// A button whose press holds the engine thread for [`ENGINE_BLOCKED`], as a
/// long synchronous job (a hash, an fsync) or a starved thread does: the
/// engine answers nothing meanwhile, so no batch comes and no idle is said.
#[component]
fn BlockedEngineApp() -> impl IntoElement {
    view().child(
        view()
            .test_id("spin-btn")
            .on_press(|| {
                let (_held, never) = std::sync::mpsc::channel::<()>();
                let _ = never.recv_timeout(ENGINE_BLOCKED);
            })
            .child(text("Block")),
    )
}

/// Runs `test` again as a child process (one audit file per process) with the
/// settle audit set to `mode`, and returns the settle rows it wrote.
fn settle_rows(test: &str, mode: Option<&str>) -> Vec<serde_json::Value> {
    settle_rows_with(test, mode, &[])
}

/// [`settle_rows`] with more environment for the child.
fn settle_rows_with(
    test: &str,
    mode: Option<&str>,
    env: &[(&str, &str)],
) -> Vec<serde_json::Value> {
    const CHILD: &str = "IPTV_SETTLE_CONTRACT_CHILD";
    let dir = tempfile::tempdir().unwrap();
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", test])
        .env(CHILD, "1")
        .env("IPTV_TEST_STABILITY_DIR", dir.path())
        .env_remove("IPTV_TEST_SETTLE_AUDIT");
    if let Some(mode) = mode {
        command.env("IPTV_TEST_SETTLE_AUDIT", mode);
    }
    command.envs(env.iter().copied());
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "settle child failed with {}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let file = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let raw = std::fs::read_to_string(file).unwrap();
    for private in ["spin-btn", "Spin", "Block", "Steady"] {
        assert!(!raw.contains(private), "the audit logged UI data: {raw}");
    }
    raw.lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|row| row["section"] == "settle")
        .collect()
}

fn in_settle_child() -> bool {
    std::env::var_os("IPTV_SETTLE_CONTRACT_CHILD").is_some()
}

#[test]
fn settle_audit_is_off_unless_asked_for() {
    if in_settle_child() {
        let mut app =
            Headless::start_controlled(EngineConfig::new(Root::of::<QuietSpinApp>())).unwrap();
        app.wait_for("id:spin-btn").unwrap();
        app.press("id:spin-btn").unwrap();
        return;
    }
    let rows = settle_rows(
        "headless_contract::settle_audit_is_off_unless_asked_for",
        None,
    );
    assert!(rows.is_empty(), "{rows:?}");
}

use iptv_test_headless::settle_exit::{self, Exit, Probe, exit_of};

/// A row's exit is what `exit_of` says of its own readings: no assertion
/// here depends on how fast the machine was.
fn assert_row_follows_its_readings(row: &serde_json::Value, probe: Probe) {
    let elapsed = Duration::from_micros(row["elapsed_us"].as_u64().unwrap());
    let (exit, basis) = exit_of(row["action"].as_str().unwrap(), elapsed, probe);
    assert_eq!(row["exit"], exit.as_str(), "{row}");
    assert_eq!(row["basis"], basis, "{row}");
}

/// A step with nothing left to run: the engine answers the probe idle.
#[test]
fn settle_exit_idle_when_the_engine_has_nothing_left() {
    if in_settle_child() {
        let mut app =
            Headless::start_controlled(EngineConfig::new(Root::of::<SinglePressApp>())).unwrap();
        app.wait_for("id:once-btn").unwrap();
        app.press("id:once-btn").unwrap();
        return;
    }
    let rows = settle_rows(
        "headless_contract::settle_exit_idle_when_the_engine_has_nothing_left",
        Some("probe-await"),
    );
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["action"], "press");
    assert_eq!(rows[0]["probe_busy"], false, "{rows:?}");
    assert_eq!(rows[0]["probe_unanswered"], false, "{rows:?}");
    assert_row_follows_its_readings(&rows[0], Probe::Idle);
}

/// A task that keeps waking itself and draws nothing: the engine is never
/// idle and no batch comes, so on a paused manual clock NSH ends the press by
/// its quiet fallback after QUIET (100 ms). The probe's answer is awaited,
/// not timed: the engine answers "not idle" by construction.
#[test]
fn settle_exit_quiet_when_the_engine_keeps_itself_busy_and_draws_nothing() {
    if in_settle_child() {
        let mut app =
            Headless::start_controlled(EngineConfig::new(Root::of::<QuietSpinApp>())).unwrap();
        app.wait_for("id:spin-btn").unwrap();
        app.press("id:spin-btn").unwrap();
        return;
    }
    let test =
        "headless_contract::settle_exit_quiet_when_the_engine_keeps_itself_busy_and_draws_nothing";
    let rows = settle_rows(test, Some("probe-await"));
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    assert_eq!(row["action"], "press");
    assert!(
        row["elapsed_us"].as_u64().unwrap() >= 100_000,
        "the quiet fallback waits QUIET in real time: {row}"
    );
    assert_eq!(row["probe_busy"], true, "{row}");
    assert_eq!(row["probe_unanswered"], false, "{row}");
    assert_row_follows_its_readings(row, Probe::Busy);
    // Without the probe the readings cannot tell this from a slow idle.
    let rows = settle_rows(test, Some("1"));
    assert_eq!(rows[0]["probe_busy"], serde_json::Value::Null, "{rows:?}");
    assert_row_follows_its_readings(&rows[0], Probe::None);
}

/// An engine thread held for longer than NSH's 2 s limit never answers the
/// step's flush: the press ends at the limit, which `done()` ignores.
#[test]
fn settle_exit_limit_when_the_engine_thread_is_blocked() {
    if in_settle_child() {
        let mut app =
            Headless::start_controlled(EngineConfig::new(Root::of::<BlockedEngineApp>())).unwrap();
        app.wait_for("id:spin-btn").unwrap();
        app.press("id:spin-btn").unwrap();
        return;
    }
    let rows = settle_rows(
        "headless_contract::settle_exit_limit_when_the_engine_thread_is_blocked",
        Some("1"),
    );
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    assert!(row["elapsed_us"].as_u64().unwrap() >= 2_000_000, "{row}");
    assert_eq!(row["exit"], "limit", "{row}");
    assert_eq!(row["basis"], "over_limit", "{row}");
}

/// Every branch of `exit_of`, and both edges of each band.
#[test]
fn settle_exit_of_decides_every_branch() {
    let ms = Duration::from_millis;
    let probes = [Probe::None, Probe::Unanswered, Probe::Busy, Probe::Idle];
    // Under QUIET the quiet fallback cannot have run: idle whatever the probe.
    for probe in probes {
        for elapsed in [Duration::ZERO, ms(99)] {
            assert_eq!(
                exit_of("press", elapsed, probe),
                (Exit::Idle, "under_quiet")
            );
        }
    }
    // From QUIET up to the limit the probe decides.
    for elapsed in [ms(100), ms(1_000), ms(1_999)] {
        assert_eq!(
            exit_of("press", elapsed, Probe::Busy),
            (Exit::Quiet, "probe_busy")
        );
        assert_eq!(
            exit_of("press", elapsed, Probe::Unanswered),
            (Exit::Quiet, "probe_unanswered")
        );
        assert_eq!(
            exit_of("press", elapsed, Probe::Idle),
            (Exit::Idle, "probe_idle")
        );
        assert_eq!(
            exit_of("press", elapsed, Probe::None),
            (Exit::Undetermined, "unprobed")
        );
    }
    // At the limit and past it, an action that spends no time outside its
    // settle ended at the limit, whatever the probe.
    for probe in probes {
        for elapsed in [ms(2_000), ms(60_000)] {
            assert_eq!(
                exit_of("press", elapsed, probe),
                (Exit::Limit, "over_limit")
            );
        }
    }
    // A gesture's own frames can take that long before its final settle (a
    // 1,500-point drag is 150 display frames, 2.5 s on the system clock, and
    // then settles idle at once): its whole time says nothing, whatever the
    // probe answered.
    for action in settle_exit::GESTURES {
        for probe in probes {
            for elapsed in [ms(2_000), ms(60_000)] {
                assert_eq!(
                    exit_of(action, elapsed, probe),
                    (Exit::Undetermined, "gesture_time"),
                    "{action} {probe:?} {elapsed:?}"
                );
            }
        }
    }
    // A gesture under the limit is judged as any step.
    assert_eq!(
        exit_of("drag", ms(1_999), Probe::Busy),
        (Exit::Quiet, "probe_busy")
    );
    assert_eq!(Probe::sent(None), Probe::Unanswered);
    assert_eq!(Probe::sent(Some(true)), Probe::Busy);
    assert_eq!(Probe::sent(Some(false)), Probe::Idle);
}

/// Every action the wrapper audits is classified: either it spends real time
/// outside its last settle (`GESTURES`), or it does not. A new action must be
/// added to one list, or the settle audit would read a long gesture as a limit.
#[test]
fn settle_exit_every_audited_action_is_classified() {
    const SETTLE_ONLY: [&str; 16] = [
        "press",
        "press_now",
        "type_text",
        "clear",
        "paste",
        "submit",
        "compose",
        "press_at",
        "wheel",
        "hover",
        "right_click",
        "drop_files",
        "drop_text",
        "set_sheet_detent",
        "press_key",
        "back",
    ];
    let source = include_str!("../../../iptv-test-headless/src/lib.rs");
    let mut audited: Vec<&str> = source
        .match_indices("self.input(\"")
        .map(|(at, found)| {
            let rest = &source[at + found.len()..];
            &rest[..rest.find('"').unwrap()]
        })
        .collect();
    audited.sort_unstable();
    let mut classified: Vec<&str> = SETTLE_ONLY
        .iter()
        .chain(settle_exit::GESTURES.iter())
        .copied()
        .collect();
    classified.sort_unstable();
    assert_eq!(
        audited, classified,
        "classify the new action in settle_exit::GESTURES or SETTLE_ONLY"
    );
}

/// Reads `const <name>: Duration = Duration::from_millis(<n>);` (or
/// `from_secs`) from NSH's headless runner, in milliseconds.
fn nsh_duration_ms(source: &str, name: &str) -> u64 {
    let line = source
        .lines()
        .find(|line| {
            line.trim_start()
                .starts_with(&format!("const {name}: Duration"))
        })
        .unwrap_or_else(|| panic!("NSH no longer declares `const {name}: Duration`"));
    let number = |unit: &str| {
        let after = line.split(unit).nth(1)?;
        after
            .split(')')
            .next()?
            .trim()
            .replace('_', "")
            .parse::<u64>()
            .ok()
    };
    number("Duration::from_millis(")
        .or_else(|| number("Duration::from_secs(").map(|secs| secs * 1_000))
        .unwrap_or_else(|| panic!("cannot read NSH's {name} from `{line}`"))
}

/// The audit mirrors two private NSH constants; if NSH moves either, the
/// exits would be misread, so this reads NSH's source and compares.
#[test]
fn settle_exit_constants_equal_nsh_testing_source() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../nsh-patina/crates/nsh-testing/src/headless/mod.rs");
    let source = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("NSH's runner is a path dependency, read {path:?}: {err}"));
    assert_eq!(
        nsh_duration_ms(&source, "QUIET"),
        settle_exit::QUIET.as_millis() as u64
    );
    assert_eq!(
        nsh_duration_ms(&source, "SETTLE"),
        settle_exit::LIMIT.as_millis() as u64
    );
}

#[test]
fn settle_exit_nsh_source_reader_reads_both_units() {
    let source = "    const QUIET: Duration = Duration::from_millis(1_00);\nconst SETTLE: Duration = Duration::from_secs(2);\n";
    assert_eq!(nsh_duration_ms(source, "QUIET"), 100);
    assert_eq!(nsh_duration_ms(source, "SETTLE"), 2_000);
}

/// The audit's only message to an engine is the probe. With the audit off, or
/// reading clocks only, no engine message is sent.
#[test]
fn settle_audit_sends_the_engine_nothing_unless_probing() {
    if in_settle_child() {
        let expected: usize = std::env::var("IPTV_SETTLE_EXPECT_PROBES")
            .unwrap()
            .parse()
            .unwrap();
        let mut app =
            Headless::start_controlled(EngineConfig::new(Root::of::<SinglePressApp>())).unwrap();
        app.wait_for("id:once-btn").unwrap();
        app.press("id:once-btn").unwrap();
        app.press("id:once-btn").unwrap();
        assert_eq!(settle_exit::probes_sent(), expected);
        return;
    }
    let test = "headless_contract::settle_audit_sends_the_engine_nothing_unless_probing";
    for (mode, expected) in [
        (None, "0"),
        (Some("0"), "0"),
        (Some("1"), "0"),
        (Some("probe-await"), "2"),
    ] {
        settle_rows_with(test, mode, &[("IPTV_SETTLE_EXPECT_PROBES", expected)]);
    }
    // And nothing else in the crate reaches an engine: `lib.rs` has its one
    // `control()` call from before the audit (`next_app_timer`), and the
    // audit has the probe's.
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../iptv-test-headless/src");
    let mut calls = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        for (n, line) in std::fs::read_to_string(&path).unwrap().lines().enumerate() {
            if line.contains(".control()") && !line.trim_start().starts_with("//") {
                calls.push(format!(
                    "{}:{}",
                    path.file_name().unwrap().to_string_lossy(),
                    n + 1
                ));
            }
        }
    }
    calls.sort();
    let files: Vec<_> = calls.iter().map(|c| c.split(':').next().unwrap()).collect();
    assert_eq!(files, ["audit.rs", "lib.rs"], "{calls:?}");
}

// ---------------------------------------------------------------------------
// Failure context: every failing wait and action names the off-engine work in
// flight and how the previous step ended (`iptv_test_headless::failure_context`).
// ---------------------------------------------------------------------------

use iptv_test_headless::failure_context::{self, Previous};

/// A screen condition that never holds: no view has this id.
fn never_shown(screen: &nsh_testing::Screen) -> bool {
    screen.matches("id:never") == Ok(true)
}

/// One failure the child provoked: the path, its error, and which settle row
/// (by order) is the step before it.
type Failure = (String, String, usize);

/// Drives every failure path of the wrapper that a test can make fail at
/// once (`run_for`, `fast_forward` and `idle` fail only with the engine gone), after one `press` that
/// succeeds, with a ledger token held when `IPTV_FAILURE_HOLD` is set, and
/// writes what failed to `IPTV_FAILURE_CONTEXT_OUT`. Each wait is meant to
/// fail: its short timeout bounds a failure, it is no wait a test relies on.
fn provoke_every_failure() {
    let out = std::env::var("IPTV_FAILURE_CONTEXT_OUT").unwrap();
    let hold = std::env::var_os("IPTV_FAILURE_HOLD").is_some();
    let mut app =
        Headless::start_controlled(EngineConfig::new(Root::of::<SinglePressApp>())).unwrap();
    app.wait_for("id:once-btn").unwrap();
    // Settle row 0.
    app.press("id:once-btn").unwrap();
    let line = line!() + 1;
    let held = hold.then(|| iptv_import::work_ledger::begin_here("test.hold"));
    let short = Duration::from_millis(200);
    let mut failures: Vec<Failure> = Vec::new();
    let mut failed = |path: &str, result: Result<(), String>, previous_row: usize| {
        let err = result.expect_err(path);
        failures.push((path.to_owned(), err, previous_row));
    };
    // The press is still pending in the audit: each wait names it.
    failed("wait_for_within", app.wait_for_within("id:never", short), 0);
    failed("wait_for_gone", app.wait_for_gone("id:once-btn", short), 0);
    failed("wait_until", app.wait_until("never", short, never_shown), 0);
    failed(
        "wait_outside",
        app.wait_outside("never", short, || false),
        0,
    );
    failed("wait_for_dialog", app.wait_for_dialog("Never", short), 0);
    failed("run_until", app.run_until("never", short, never_shown), 0);
    failed(
        "run_until_past",
        app.run_until_past(f64::NAN, "never", |_| true),
        0,
    );
    failed("fast_forward_to", app.fast_forward_to(f64::NAN), 0);
    failed("wait_for_import", app.wait_for_import("nope:x"), 0);
    // An action's target wait that fails outright (a bad selector).
    failed("press target", app.press("nope:x"), 0);
    failed("long_press target", app.long_press("nope:x"), 0);
    failed("type_text target", app.type_text("nope:x", "a"), 0);
    // An action whose target wait times out and NSH's own action fails
    // (settle row 1); it names the press before it (row 0).
    failed("press", app.press("id:missing"), 0);
    // An action that fails at once (row 2) names the failed press (row 1).
    failed("press_now", app.press_now("id:missing"), 1);
    if hold {
        let name = format!("test.hold@{}:{line} (1)", file!());
        std::fs::write(format!("{out}.token"), name).unwrap();
    }
    drop(held);
    if let Ok(expected) = std::env::var("IPTV_SETTLE_EXPECT_PROBES") {
        assert_eq!(
            settle_exit::probes_sent(),
            expected.parse::<usize>().unwrap(),
            "a failure's context sent the engine a probe"
        );
    }
    std::fs::write(&out, serde_json::to_string(&failures).unwrap()).unwrap();
}

/// Runs `test`'s child with the settle audit in `mode`, holding a token or
/// not, and returns the failures it provoked, the settle rows, and the held
/// token's name.
fn provoked_failures(
    test: &str,
    mode: Option<&str>,
    hold: bool,
    probes: Option<&str>,
) -> (Vec<Failure>, Vec<serde_json::Value>, Option<String>) {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("failures.json");
    let out = out.to_str().unwrap();
    let mut env = vec![("IPTV_FAILURE_CONTEXT_OUT", out)];
    if hold {
        env.push(("IPTV_FAILURE_HOLD", "1"));
    }
    if let Some(probes) = probes {
        env.push(("IPTV_SETTLE_EXPECT_PROBES", probes));
    }
    let rows = settle_rows_with(test, mode, &env);
    let failures = serde_json::from_str(&std::fs::read_to_string(out).unwrap()).unwrap();
    let token = std::fs::read_to_string(format!("{out}.token")).ok();
    (failures, rows, token)
}

/// The ledger part of a failure's context, exactly.
fn in_flight_of(err: &str) -> &str {
    let start = err
        .find(failure_context::MARK)
        .unwrap_or_else(|| panic!("no failure context: {err}"))
        + failure_context::MARK.len();
    let len = err[start..].find(';').unwrap();
    &err[start..start + len]
}

/// What a failure says of the step `row` recorded.
fn previous_of(row: &serde_json::Value) -> String {
    format!(
        "; previous step: {} ended {} ({})]",
        row["action"].as_str().unwrap(),
        row["exit"].as_str().unwrap(),
        row["basis"].as_str().unwrap()
    )
}

/// A ledger token held while every wait, clock step and action fails: each error names
/// it (and nothing else) and the exit the audit recorded for the step before.
#[test]
fn failure_names_the_work_in_flight_and_the_previous_exit() {
    let test = "headless_contract::failure_names_the_work_in_flight_and_the_previous_exit";
    if in_settle_child() {
        provoke_every_failure();
        return;
    }
    let (failures, rows, token) = provoked_failures(test, Some("1"), true, None);
    let token = token.unwrap();
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(failures.len(), 14, "{failures:?}");
    for (path, err, row) in &failures {
        assert_eq!(in_flight_of(err), token, "{path}: {err}");
        assert!(err.ends_with(&previous_of(&rows[*row])), "{path}: {err}");
        assert_eq!(
            err.matches(failure_context::MARK).count(),
            1,
            "{path}: {err}"
        );
    }
}

/// With nothing in flight the context says so.
#[test]
fn failure_says_when_no_work_is_in_flight() {
    let test = "headless_contract::failure_says_when_no_work_is_in_flight";
    if in_settle_child() {
        provoke_every_failure();
        return;
    }
    let (failures, rows, _) = provoked_failures(test, Some("1"), false, None);
    assert_eq!(failures.len(), 14, "{failures:?}");
    for (path, err, row) in &failures {
        assert_eq!(in_flight_of(err), "none", "{path}: {err}");
        assert!(err.ends_with(&previous_of(&rows[*row])), "{path}: {err}");
    }
}

/// With the settle audit off the context says so, and still names the work.
#[test]
fn failure_says_when_the_settle_audit_is_off() {
    let test = "headless_contract::failure_says_when_the_settle_audit_is_off";
    if in_settle_child() {
        provoke_every_failure();
        return;
    }
    let (failures, rows, token) = provoked_failures(test, None, true, None);
    assert!(rows.is_empty(), "{rows:?}");
    let token = token.unwrap();
    for (path, err, _) in &failures {
        assert_eq!(in_flight_of(err), token, "{path}: {err}");
        assert!(
            err.ends_with("; previous step: settle audit off]"),
            "{path}: {err}"
        );
    }
}

/// Probing, the failures send the engine nothing: the only probes are the
/// three actions' own (`press`, the failed `press`, `press_now`).
#[test]
fn failure_context_sends_the_engine_nothing() {
    let test = "headless_contract::failure_context_sends_the_engine_nothing";
    if in_settle_child() {
        provoke_every_failure();
        return;
    }
    let (failures, rows, token) = provoked_failures(test, Some("probe-await"), true, Some("3"));
    assert_eq!(rows.len(), 3, "{rows:?}");
    let token = token.unwrap();
    for (path, err, _) in &failures {
        assert_eq!(in_flight_of(err), token, "{path}: {err}");
    }
}

/// Every phrase of the context, and that it is added once.
#[test]
fn failure_context_phrases() {
    let held = [("a@x.rs:1".to_owned(), 2), ("b".to_owned(), 1)];
    let ended = Previous::Ended {
        action: "press",
        exit: Exit::Quiet,
        basis: "probe_busy",
    };
    assert_eq!(
        failure_context::format(Some(&held), ended),
        " [in flight: a@x.rs:1 (2), b (1); previous step: press ended quiet (probe_busy)]"
    );
    assert_eq!(
        failure_context::format(Some(&[]), Previous::NoStep),
        " [in flight: none; previous step: none]"
    );
    assert_eq!(
        failure_context::format(None, Previous::AuditOff),
        " [in flight: ledger off; previous step: settle audit off]"
    );
    let once = failure_context::append("boom".into(), None, Previous::NoStep);
    assert_eq!(once, "boom [in flight: ledger off; previous step: none]");
    assert_eq!(
        failure_context::append(once.clone(), Some(&held), ended),
        once
    );
}

/// Runs `test`'s child with no audit at all (`IPTV_TEST_STABILITY_DIR` and
/// `IPTV_TEST_SETTLE_AUDIT` unset), holding a token, and returns the failures
/// it provoked and the token's name.
fn provoked_failures_without_audit(test: &str) -> (Vec<Failure>, String) {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("failures.json");
    let out = out.to_str().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test])
        .env("IPTV_SETTLE_CONTRACT_CHILD", "1")
        .env("IPTV_FAILURE_CONTEXT_OUT", out)
        .env("IPTV_FAILURE_HOLD", "1")
        .env_remove("IPTV_TEST_STABILITY_DIR")
        .env_remove("IPTV_TEST_SETTLE_AUDIT")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "failure child failed with {}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let failures = serde_json::from_str(&std::fs::read_to_string(out).unwrap()).unwrap();
    let token = std::fs::read_to_string(format!("{out}.token")).unwrap();
    (failures, token)
}

/// With no audit at all (no `IPTV_TEST_STABILITY_DIR`), every failure says
/// the settle audit is off and still names the work in flight.
#[test]
fn failure_says_when_there_is_no_audit_at_all() {
    let test = "headless_contract::failure_says_when_there_is_no_audit_at_all";
    if in_settle_child() {
        provoke_every_failure();
        return;
    }
    let (failures, token) = provoked_failures_without_audit(test);
    assert_eq!(failures.len(), 14, "{failures:?}");
    for (path, err, _) in &failures {
        assert_eq!(in_flight_of(err), token, "{path}: {err}");
        assert!(
            err.ends_with("; previous step: settle audit off]"),
            "{path}: {err}"
        );
    }
}

/// A real nested failure: `wait_for_import` on a manual clock fails inside
/// `run_until` (its 20 s of app time pass with nothing shown), and both add
/// the context; the error carries it once. The 20 s bound only ends a
/// deliberate failure.
#[test]
fn a_nested_failure_carries_the_context_once() {
    let test = "headless_contract::a_nested_failure_carries_the_context_once";
    if in_settle_child() {
        let mut app =
            Headless::start_controlled(EngineConfig::new(Root::of::<SinglePressApp>())).unwrap();
        app.wait_for("id:once-btn").unwrap();
        let line = line!() + 1;
        let _held = iptv_import::work_ledger::begin_here("test.hold");
        let err = app.wait_for_import("id:never").unwrap_err();
        assert!(
            err.contains("never happened in 20000 ms of app time"),
            "not run_until's failure: {err}"
        );
        assert_eq!(err.matches(failure_context::MARK).count(), 1, "{err}");
        assert_eq!(
            in_flight_of(&err),
            format!("test.hold@{}:{line} (1)", file!()),
            "{err}"
        );
        assert!(err.ends_with("; previous step: none]"), "{err}");
        return;
    }
    settle_rows(test, Some("1"));
}

/// Presses the spinning app twice; between the presses, with
/// `IPTV_FAILURE_PROVOKE` set, fails five waits while the first press's settle
/// row is still pending (its probe sent and not yet read by the audit), and
/// writes their errors to `IPTV_FAILURE_CONTEXT_OUT`.
fn press_twice_failing_between() {
    let mut app =
        Headless::start_controlled(EngineConfig::new(Root::of::<QuietSpinApp>())).unwrap();
    app.wait_for("id:spin-btn").unwrap();
    app.press("id:spin-btn").unwrap();
    if std::env::var_os("IPTV_FAILURE_PROVOKE").is_some() {
        let short = Duration::from_millis(200);
        let errors = [
            app.wait_for_within("id:never", short),
            app.wait_for_gone("id:spin-btn", short),
            app.wait_until("never", short, never_shown),
            app.wait_outside("never", short, || false),
            app.wait_for_dialog("Never", short),
        ]
        .map(|result| result.unwrap_err());
        let out = std::env::var("IPTV_FAILURE_CONTEXT_OUT").unwrap();
        std::fs::write(out, serde_json::to_string(&errors).unwrap()).unwrap();
    }
    app.press("id:spin-btn").unwrap();
}

/// A failure never touches the pending step's probe: the settle rows of a run
/// that fails five waits while a step is pending are the rows of a run that
/// does not, and the failures say `probe_unread` where timing does not decide.
#[test]
fn a_failure_leaves_the_settle_rows_as_they_are() {
    let test = "headless_contract::a_failure_leaves_the_settle_rows_as_they_are";
    if in_settle_child() {
        press_twice_failing_between();
        return;
    }
    let quiet = settle_rows(test, Some("probe-await"));
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("errors.json");
    let out = out.to_str().unwrap();
    let failing = settle_rows_with(
        test,
        Some("probe-await"),
        &[
            ("IPTV_FAILURE_PROVOKE", "1"),
            ("IPTV_FAILURE_CONTEXT_OUT", out),
        ],
    );
    assert_eq!(quiet.len(), 2, "{quiet:?}");
    assert_eq!(failing.len(), 2, "{failing:?}");
    for (plain, failed) in quiet.iter().zip(&failing) {
        for field in ["action", "probe_busy", "probe_unanswered"] {
            assert_eq!(plain[field], failed[field], "{field}: {plain} vs {failed}");
        }
        // The spinning app is never idle: the engine's own answer.
        assert_eq!(failed["probe_busy"], true, "{failed}");
        assert_row_follows_its_readings(plain, Probe::Busy);
        assert_row_follows_its_readings(failed, Probe::Busy);
    }
    // What the failures said of the pending press: its timing, and
    // `probe_unread` where the timing does not decide.
    let elapsed = Duration::from_micros(failing[0]["elapsed_us"].as_u64().unwrap());
    let (exit, basis) = exit_of("press", elapsed, Probe::None);
    let basis = if exit == Exit::Undetermined {
        failure_context::PROBE_UNREAD
    } else {
        basis
    };
    let said = format!("; previous step: press ended {} ({basis})]", exit.as_str());
    let errors: Vec<String> = serde_json::from_str(&std::fs::read_to_string(out).unwrap()).unwrap();
    assert_eq!(errors.len(), 5);
    for err in &errors {
        assert!(err.ends_with(&said), "{err}");
    }
}

/// The work-ledger recorder is report-only: a record it cannot open
/// (`IPTV_TEST_WORK_LEDGER_DIR` names a regular file) is reported and left
/// off, and the app starts and runs as usual.
#[test]
fn a_work_ledger_record_that_cannot_open_never_stops_the_app() {
    const CHILD: &str = "IPTV_LEDGER_CONTRACT_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let mut app = Headless::start_controlled(EngineConfig::new(Root::of::<SinglePressApp>()))
            .expect("the app starts without its work-ledger record");
        app.wait_for("id:once-btn").unwrap();
        app.press("id:once-btn").unwrap();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let not_a_directory = dir.path().join("synthetic-file");
    std::fs::write(&not_a_directory, b"synthetic").unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "headless_contract::a_work_ledger_record_that_cannot_open_never_stops_the_app",
            // The child's report goes to its stderr only uncaptured.
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("IPTV_TEST_WORK_LEDGER_DIR", &not_a_directory)
        .env_remove("IPTV_TEST_STABILITY_DIR")
        .env_remove("IPTV_TEST_SETTLE_AUDIT")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "ledger child failed with {}\n{}\n{stderr}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
    );
    assert!(
        stderr.contains("failed to open the work ledger record"),
        "{stderr}"
    );
    assert_eq!(
        std::fs::read(&not_a_directory).unwrap(),
        b"synthetic",
        "nothing was written over the file"
    );
}
