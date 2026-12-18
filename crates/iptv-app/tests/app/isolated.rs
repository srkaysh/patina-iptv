//! Each scenario in a process of its own, inside one test binary.
//!
//! The app keeps its data under `$HOME` and holds process-wide state
//! (statics, thread-locals, the headless engine's threads), so two
//! scenarios cannot share a process. A scenario's `#[test]` starts with
//! [`isolated!`]. Under `cargo test` that runs this binary again for just
//! this test (`--exact <name> --nocapture --test-threads=1`, [`CHILD`]
//! naming it, a fresh, empty `$HOME`), forwards the child's output (shown
//! when it fails, or with `--nocapture`) and returns `None`; in the child
//! it returns the `$HOME` to use and the scenario runs. Under
//! cargo-nextest, whose processes run one test each, the scenario runs at
//! once with a fresh `$HOME` of its own.
//!
//! Each scenario's local time is near noon ([`time_zone`]): its process
//! gets a fixed-offset `TZ`, whatever the machine's clock and zone say, so
//! no scenario's guide (a few hours either side of now) crosses midnight
//! and no time shows a weekday prefix by chance of the hour it runs.
//!
//! At most [`JOBS`] scenario processes run at once (default 6: each is a
//! headless app with threads of its own); other tests stay as parallel as
//! the harness makes them.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tempfile::TempDir;

/// The scenario (its full test name) a child process runs.
pub const CHILD: &str = "IPTV_RS_TEST_CHILD";
/// How many scenario processes may run at once.
pub const JOBS: &str = "IPTV_RS_TEST_JOBS";
const DEFAULT_JOBS: usize = 6;
const TIMINGS: &str = "IPTV_RS_TEST_TIMINGS";
/// A file the child writes when it reaches the scenario: a name that
/// selects no test exits successfully too.
const RAN: &str = "IPTV_RS_TEST_RAN";
/// `HH:MM`: the local time scenarios start at instead of noon (e.g. 23:50
/// to see what crosses midnight).
pub const LOCAL_TIME: &str = "IPTV_RS_TEST_LOCAL_TIME";

/// `let Some(home) = isolated!() else { return };` first in a scenario:
/// the rest runs in a process of its own, `home` its `$HOME`.
macro_rules! isolated {
    () => {{
        fn here() {}
        $crate::isolated::run(::std::any::type_name_of_val(&here))
    }};
}

/// The scenario's `$HOME`, fresh and empty, removed after it.
pub enum Home {
    /// Made by the parent process, which removes it.
    Given(PathBuf),
    /// Made here (one test per process).
    Owned(TempDir),
}

impl Home {
    pub fn path(&self) -> &Path {
        match self {
            Home::Given(path) => path,
            Home::Owned(dir) => dir.path(),
        }
    }

    /// The app's native data directory inside this scenario's home.
    pub fn data_dir(&self) -> PathBuf {
        data_dir(self.path())
    }
}

// A UI may be recreated while the native recorder keeps its own store service.
// The final scenario lifetime must stop that host before libtest returns and
// native library cleanup begins; dropping Headless drains only the UI service.
impl Drop for Home {
    fn drop(&mut self) {
        let diag =
            iptv_runtime::recordings::host::stop_background_host_with_diagnostics(&self.data_dir());
        if !diag.stopped && std::thread::panicking() {
            eprintln!(
                "native recording host did not stop while the scenario was unwinding \
                 (canceled_generation={}, completed_generation={}, phase={}, active_captures={})",
                diag.canceled_generation,
                diag.completed_generation,
                diag.phase,
                diag.active_captures
            );
            return;
        }
        assert!(
            diag.stopped,
            "native recording host did not stop before isolated scenario exit \
             (canceled_generation={}, completed_generation={}, phase={}, active_captures={})",
            diag.canceled_generation, diag.completed_generation, diag.phase, diag.active_captures
        );
    }
}

pub use iptv_test_headless::{parse_wait_scale, scale_duration_by, scaled_duration, wait_scale};

/// Native app storage under an isolated scenario's home.
pub fn data_dir(home: &Path) -> PathBuf {
    if cfg!(windows) {
        home.join("Patina")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support/iptv-rs")
    } else {
        home.join(".local/share/iptv-rs")
    }
}

/// `here` is the type name of a function nested in the test:
/// `app::<module>::<test>::here`.
pub fn run(here: &str) -> Option<Home> {
    run_with_env(here, &[])
}

/// Isolate a scenario with explicit synthetic runtime fixture overrides.
pub fn run_with_env(here: &str, overrides: &[(&str, &str)]) -> Option<Home> {
    initialize_key();
    let name = here
        .strip_suffix("::here")
        .and_then(|p| p.split_once("::"))
        .map(|(_crate, name)| name)
        .unwrap_or_else(|| panic!("not a test's function: {here}"));
    match std::env::var(CHILD) {
        Ok(child) if child == name => {
            let home = std::env::var_os("HOME").expect("the parent sets HOME");
            let ran = std::env::var_os(RAN).expect("the parent names the marker");
            std::fs::write(ran, name).unwrap();
            return Some(Home::Given(PathBuf::from(home)));
        }
        Ok(child) => panic!("the process for {child} reached {name}"),
        Err(_) => {}
    }
    if one_test_per_process() {
        let home = tempfile::tempdir().unwrap();
        // SAFETY: this process runs this one test, which sets HOME before
        // anything reads the environment.
        unsafe {
            for (key, value) in overrides {
                std::env::set_var(key, value);
            }
            std::env::set_var("IPTV_TEST_SCENARIO", name);
            std::env::set_var("HOME", home.path());
            #[cfg(windows)]
            std::env::set_var("LOCALAPPDATA", home.path());
            std::env::set_var("IPTV_RS_TEST_LOCALE", "en-US");
            std::env::set_var("TZ", time_zone());
            std::env::set_var(
                "IPTV_TEST_UTC_OFFSET_MINUTES",
                test_offset_minutes().to_string(),
            );
        }
        return Some(Home::Owned(home));
    }
    let _slot = Slot::take();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let ran = dir.path().join("ran");
    std::fs::create_dir(&home).unwrap();
    let exe = std::env::current_exe().unwrap();
    let mut cmd = Command::new(&exe);
    cmd.args([name, "--exact", "--nocapture", "--test-threads=1"])
        .arg("--include-ignored")
        .env(CHILD, name)
        .env("IPTV_TEST_SCENARIO", name)
        .env(RAN, &ran)
        .env("IPTV_RS_TEST_LOCALE", "en-US")
        .env("HOME", &home)
        .env("LOCALAPPDATA", &home)
        .env("TZ", time_zone())
        .env(
            "IPTV_TEST_UTC_OFFSET_MINUTES",
            test_offset_minutes().to_string(),
        );
    if let Ok(scale) = std::env::var("IPTV_TEST_WAIT_SCALE") {
        cmd.env("IPTV_TEST_WAIT_SCALE", scale);
    }
    #[cfg(target_os = "linux")]
    let starts = dir.path().join("uncontrolled-starts");
    #[cfg(target_os = "linux")]
    {
        std::fs::write(&starts, []).unwrap();
        cmd.env("IPTV_RS_TEST_UNCONTROLLED_STARTS", &starts);
    }
    // A guide read's real-time deadline would let machine load decide what a
    // scenario shows (docs/test-stability.md). Export the variable to keep it.
    if std::env::var_os("IPTV_TEST_QUERY_DEADLINE").is_none() {
        cmd.env("IPTV_TEST_QUERY_DEADLINE", "off");
    }
    cmd.envs(overrides.iter().copied());
    let started = Instant::now();
    let stall_monitor = StallMonitor::start();
    let out = cmd
        .output()
        .unwrap_or_else(|e| panic!("{name}: cannot run {}: {e}", exe.display()));
    let max_gap = stall_monitor.stop();
    if let Some(timings) = std::env::var_os(TIMINGS) {
        let filename = format!("{}.txt", name.replace("::", "-"));
        let path = PathBuf::from(timings).join(filename);
        std::fs::write(&path, format!("{}\n", started.elapsed().as_millis()))
            .unwrap_or_else(|e| panic!("{name}: cannot write {}: {e}", path.display()));
    }
    // Through the test harness: shown when this test fails, or with
    // --nocapture.
    print!("{}", String::from_utf8_lossy(&out.stdout));
    eprint!("{}", String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        eprintln!(
            "runner stall monitor: max scheduling gap {} ms during {name}",
            max_gap.as_millis()
        );
    }
    assert!(
        out.status.success(),
        "{name} failed in its own process ({}); max scheduling gap {} ms; its output is above",
        out.status,
        max_gap.as_millis()
    );
    assert!(ran.exists(), "{name}: the child process ran no such test");
    #[cfg(target_os = "linux")]
    {
        let actual = std::fs::read(starts).unwrap().len();
        assert_eq!(
            actual, 0,
            "{name}: uncontrolled starts (including shared fixtures). Use Headless::start_controlled"
        );
    }
    None
}

const STALL_SAMPLE_INTERVAL: Duration = Duration::from_millis(100);

/// Tracks the largest monotonic gap between consecutive clock samples.
#[derive(Debug, Clone, Copy)]
struct StallTracker {
    last: Instant,
    max_gap: Duration,
}

impl StallTracker {
    fn new(start: Instant) -> Self {
        Self {
            last: start,
            max_gap: Duration::ZERO,
        }
    }

    fn record(&mut self, now: Instant) -> Duration {
        let gap = now.saturating_duration_since(self.last);
        if gap > self.max_gap {
            self.max_gap = gap;
        }
        self.last = now;
        gap
    }

    fn max_gap(&self) -> Duration {
        self.max_gap
    }
}

/// Samples a monotonic clock on a helper thread while a child scenario runs,
/// reporting the largest observed scheduling gap on completion.
struct StallMonitor {
    state: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<std::thread::JoinHandle<Duration>>,
}

impl StallMonitor {
    fn start() -> Self {
        Self::start_with_interval(STALL_SAMPLE_INTERVAL, None)
    }

    fn start_with_interval(
        interval: Duration,
        mut first_sample: Option<std::sync::mpsc::Sender<Duration>>,
    ) -> Self {
        let state = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_state = state.clone();
        let thread = std::thread::Builder::new()
            .name("scenario-stall-monitor".into())
            .spawn(move || {
                let (lock, cvar) = &*worker_state;
                let mut tracker = StallTracker::new(Instant::now());
                let mut stopped = lock.lock().unwrap_or_else(PoisonError::into_inner);
                while !*stopped {
                    let (guard, wake) = cvar
                        .wait_timeout(stopped, interval)
                        .unwrap_or_else(PoisonError::into_inner);
                    let gap = tracker.record(Instant::now());
                    if wake.timed_out()
                        && let Some(sender) = first_sample.take()
                    {
                        let _ = sender.send(gap);
                    }
                    stopped = guard;
                }
                tracker.max_gap()
            })
            .expect("spawn scenario stall monitor thread");
        Self {
            state,
            thread: Some(thread),
        }
    }

    fn stop(mut self) -> Duration {
        self.finish()
    }

    fn finish(&mut self) -> Duration {
        let (lock, cvar) = &*self.state;
        *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
        cvar.notify_all();
        self.thread
            .take()
            .and_then(|handle| handle.join().ok())
            .unwrap_or(Duration::ZERO)
    }
}

impl Drop for StallMonitor {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

/// cargo-nextest runs each test in a process of its own.
fn one_test_per_process() -> bool {
    match std::env::var("NEXTEST_EXECUTION_MODE") {
        Ok(mode) => mode == "process-per-test",
        Err(_) => std::env::var_os("NEXTEST").is_some_and(|v| v == "1"),
    }
}

static RUNNING: Mutex<usize> = Mutex::new(0);
static FREED: Condvar = Condvar::new();

/// One of the [`JOBS`] places for a scenario process.
struct Slot;

impl Slot {
    fn take() -> Self {
        let max = jobs();
        let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        while *running >= max {
            running = FREED.wait(running).unwrap_or_else(PoisonError::into_inner);
        }
        *running += 1;
        Slot
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        *RUNNING.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        FREED.notify_one();
    }
}

/// [`JOBS`] if set (a positive number), else 4.
fn jobs() -> usize {
    std::env::var(JOBS)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_JOBS)
}

/// A POSIX `TZ` with a fixed offset (no daylight saving) that makes the
/// local time now noon, or [`LOCAL_TIME`]: the app reads its offset
/// through the C library, which follows `TZ`. Timestamps stay real; only
/// the local wall clock moves.
pub fn time_zone() -> String {
    let wanted = std::env::var(LOCAL_TIME).ok().map_or(12 * 60, |t| {
        let (h, m) = t
            .split_once(':')
            .and_then(|(h, m)| Some((h.parse::<i64>().ok()?, m.parse::<i64>().ok()?)))
            .unwrap_or_else(|| panic!("{LOCAL_TIME} wants HH:MM, not {t:?}"));
        h * 60 + m
    });
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    posix_tz(wanted, now / 60 % (24 * 60))
}

// The same synthetic zone for Windows, where the OS ignores POSIX TZ.
fn test_offset_minutes() -> i32 {
    let zone = time_zone();
    let (hours, minutes) = zone[4..].split_once(':').unwrap();
    let west = hours.parse::<i32>().unwrap() * 60 + minutes.parse::<i32>().unwrap();
    if zone.as_bytes()[3] == b'-' {
        west
    } else {
        -west
    }
}

/// The `TZ` whose local minute of the day is `wanted` when UTC's is
/// `utc` (offsets kept within ±12 h: the date may differ, not the time).
fn posix_tz(wanted: i64, utc: i64) -> String {
    let mut east = (wanted - utc).rem_euclid(24 * 60);
    if east > 12 * 60 {
        east -= 24 * 60;
    }
    // POSIX counts west of Greenwich as positive.
    let west = -east;
    let sign = if west < 0 { '-' } else { '+' };
    format!("IPT{sign}{:02}:{:02}", west.abs() / 60, west.abs() % 60)
}

#[test]
fn the_time_zone_puts_local_time_where_wanted() {
    // UTC 02:00, wanted 12:00: ten hours east.
    assert_eq!(posix_tz(12 * 60, 2 * 60), "IPT-10:00");
    // UTC 21:47, wanted 12:00: 9 h 47 min west.
    assert_eq!(posix_tz(12 * 60, 21 * 60 + 47), "IPT+09:47");
    // UTC 12:00: UTC itself.
    assert_eq!(posix_tz(12 * 60, 12 * 60), "IPT+00:00");
    // Wanted 23:50 at UTC 00:10: 23 h 40 min east is 20 min west.
    assert_eq!(posix_tz(23 * 60 + 50, 10), "IPT+00:20");
}

/// Generated fixture data uses a fixed synthetic key, never the user's keychain.
pub fn initialize_key() {
    iptv_app::install_test_key([0x54; 32]);
}

pub fn open_database(
    path: impl AsRef<Path>,
) -> iptv_store_sqlite::Result<iptv_store_sqlite::Store> {
    initialize_key();
    iptv_store_sqlite::Store::open_encrypted(
        path,
        &iptv_store_sqlite::DatabaseKey::from_bytes([0x54; 32]),
    )
}

/// Waits until `done`, which reads state outside the screen (a database
/// row, a mock server's requests), `timeout` at most; the app runs
/// meanwhile. Delegates to [`crate::headless::Headless::wait_outside`].
pub fn wait_outside(
    app: &mut crate::headless::Headless,
    what: &str,
    timeout: std::time::Duration,
    done: impl Fn() -> bool,
) -> Result<(), String> {
    app.wait_outside(what, timeout, done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn wait_scale_parsing_handles_defaults_invalid_and_overflow() {
        assert_eq!(parse_wait_scale(None), 1);
        assert_eq!(parse_wait_scale(Some("")), 1);
        assert_eq!(parse_wait_scale(Some("   ")), 1);
        assert_eq!(parse_wait_scale(Some("0")), 1);
        assert_eq!(parse_wait_scale(Some("-1")), 1);
        assert_eq!(parse_wait_scale(Some("-99")), 1);
        assert_eq!(parse_wait_scale(Some("abc")), 1);
        assert_eq!(parse_wait_scale(Some("1.5")), 1);
        assert_eq!(parse_wait_scale(Some("NaN")), 1);
        assert_eq!(parse_wait_scale(Some("999999999999999999999999999999")), 1);
        assert_eq!(parse_wait_scale(Some("1")), 1);
        assert_eq!(parse_wait_scale(Some("2")), 2);
        assert_eq!(parse_wait_scale(Some("10")), 10);
    }

    #[test]
    fn scaled_duration_handles_overflow_gracefully() {
        assert_eq!(scale_duration_by(Duration::MAX, 2), Duration::MAX);
        let huge = Duration::from_secs(u64::MAX);
        assert_eq!(scale_duration_by(huge, u32::MAX), Duration::MAX);
    }

    #[test]
    fn wait_scale_factor_2_integration_check() {
        fn here() {}
        let Some(_home) = run(std::any::type_name_of_val(&here)) else {
            return;
        };
        // SAFETY: run isolates this test in a single-test process. No engine
        // or worker has started; the override lasts only for this child.
        unsafe {
            std::env::set_var("IPTV_TEST_WAIT_SCALE", "2");
        }
        assert_eq!(wait_scale(), 2);
        let d = Duration::from_millis(150);
        assert_eq!(scaled_duration(d), Duration::from_millis(300));

        let config = nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<iptv_app::App>());
        let mut app = crate::headless::Headless::start_controlled(config).unwrap();
        app.ready_for_input().unwrap();
        let start = std::time::Instant::now();
        let res = app.wait_for_within(
            "text:DoesNotExistNonexistentElement",
            Duration::from_millis(60),
        );
        let elapsed = start.elapsed();
        let error = res.unwrap_err();
        assert!(
            error.contains("DoesNotExistNonexistentElement")
                && error.contains("never happened in 120 ms"),
            "{error}"
        );
        // With factor 2, 60ms is scaled to 120ms, so elapsed should be at least ~100ms.
        assert!(
            elapsed >= Duration::from_millis(90),
            "expected scaled wait to take at least 90ms, took {elapsed:?}"
        );
    }

    #[test]
    fn wait_outside_sees_late_worker_reply_on_idle_screen_with_manual_clock_fixed() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        fn here() {}
        let Some(_home) = run(std::any::type_name_of_val(&here)) else {
            return;
        };
        let config = nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<iptv_app::App>());
        let mut app = crate::headless::Headless::start_controlled(config).unwrap();
        // Let the UI finish its initial startup render and go completely idle.
        app.wait_for_gone("id:startup-splash", Duration::from_secs(10))
            .unwrap();
        app.settle();

        let clock_before = app.clock().now();
        let ready = Arc::new(AtomicBool::new(false));
        let signal = ready.clone();
        // Release a fake worker reply well after the UI's last batch.
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            signal.store(true, Ordering::SeqCst);
        });

        app.wait_outside("late fake worker reply", Duration::from_secs(2), || {
            ready.load(Ordering::SeqCst)
        })
        .unwrap();
        worker.join().unwrap();

        assert_eq!(
            app.clock().now(),
            clock_before,
            "wait_outside must hold a manual app clock fixed while waiting on real threads"
        );
    }

    /// `docs/test-stability.md` rule 3 lists which waits move a manual clock.
    #[test]
    fn only_unpaused_screen_waits_move_a_manual_clock() {
        use nsh_core::prelude::*;

        #[component]
        fn StillApp() -> impl IntoElement {
            view().child(text("Still"))
        }

        let mut config = nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<StillApp>());
        config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = crate::headless::Headless::start(config).unwrap();
        app.first_render().unwrap();

        const ABSENT: &str = "text:Never shown";
        type Wait = fn(&mut crate::headless::Headless, Duration) -> Result<(), String>;
        let wait_for: Wait = |app, budget| app.wait_for_within(ABSENT, budget);
        let wait_until: Wait = |app, budget| {
            app.wait_until("absent text", budget, |screen| {
                screen.matches(ABSENT).unwrap()
            })
        };
        let wait_outside: Wait = |app, budget| app.wait_outside("nothing", budget, || false);

        let budget = Duration::from_millis(120);
        let moved = |app: &mut crate::headless::Headless, wait: Wait| {
            let before = app.clock().now();
            let err = wait(app, budget).unwrap_err();
            assert!(err.contains("never happened"), "{err}");
            app.clock().now().saturating_duration_since(before)
        };
        assert!(moved(&mut app, wait_for) > Duration::ZERO);
        assert!(moved(&mut app, wait_until) > Duration::ZERO);
        assert_eq!(moved(&mut app, wait_outside), Duration::ZERO);

        app.pause_clock().unwrap();
        assert_eq!(moved(&mut app, wait_for), Duration::ZERO);
        assert_eq!(moved(&mut app, wait_until), Duration::ZERO);
    }

    #[test]
    fn wait_outside_helpers_handle_requested_frames_and_clock_budget() {
        use nsh_core::prelude::*;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        static FRAME_HITS: AtomicUsize = AtomicUsize::new(0);
        FRAME_HITS.store(0, Ordering::SeqCst);

        #[component]
        fn FrameApp() -> impl IntoElement {
            let started = signal(false);
            view()
                .child(text(move || format!("started {}", started.get())))
                .child(text("Arm").on_press(move || {
                    started.set(true);
                    spawn(async move {
                        next_frame().await;
                        FRAME_HITS.fetch_add(1, Ordering::SeqCst);
                    });
                }))
        }

        let mut config = nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<FrameApp>());
        config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = crate::headless::Headless::start_controlled(config).unwrap();
        app.first_render().unwrap();

        // Dispatch Arm directly so step settling does not consume the frame.
        let arm_id = app.screen().id("Arm").unwrap();
        let before = app.clock().now();
        app.engine().control().dispatch_event(
            arm_id,
            nsh_core::EventKind::Press,
            nsh_core::EventPayload::None,
        );
        // Fixed-clock `wait_outside` runs requested frames (`fast_forward(0)`)
        // without advancing the manual clock.
        app.wait_until("Arm started", Duration::from_secs(2), |screen| {
            screen.shows("started true")
        })
        .unwrap();
        app.wait_outside("requested frame", Duration::from_secs(2), || {
            FRAME_HITS.load(Ordering::SeqCst) >= 1
        })
        .unwrap();
        assert_eq!(
            app.clock().now(),
            before,
            "wait_outside must run requested frames without advancing a manual clock"
        );

        // run_until advances up to its max_app_time budget and stops there.
        let budget = Duration::from_millis(120);
        let before_adv = app.clock().now();
        let err = app
            .run_until("advancing then stop", budget, |_| false)
            .unwrap_err();
        assert!(err.contains("never happened"), "{err}");
        let moved = app.clock().now().saturating_duration_since(before_adv);
        assert_eq!(
            moved, budget,
            "run_until moved app clock by {moved:?}, expected {budget:?}"
        );

        // run_until looks in real time before each step and sees a late reply.
        let ready = Arc::new(AtomicBool::new(false));
        let signal = ready.clone();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            signal.store(true, Ordering::SeqCst);
        });
        let before_late = app.clock().now();
        let late_budget = Duration::from_millis(400);
        app.run_until("late reply", late_budget, |_| ready.load(Ordering::SeqCst))
            .unwrap();
        let moved_late = app.clock().now().saturating_duration_since(before_late);
        assert!(
            moved_late <= late_budget,
            "run_until moved app clock by {moved_late:?}, exceeding {late_budget:?}"
        );
        worker.join().unwrap();
    }

    #[test]
    fn wait_outside_keeps_finite_animation_pending_until_explicit_advance() {
        use nsh_core::prelude::*;
        use std::sync::atomic::{AtomicBool, Ordering};

        static ANIM_DONE: AtomicBool = AtomicBool::new(false);
        ANIM_DONE.store(false, Ordering::SeqCst);

        #[component]
        fn AnimApp() -> impl IntoElement {
            let progress = animated_value(0.0);
            view()
                .child(text("Go").on_press(move || {
                    let end = progress.timing(1.0, 200.0, Easing::Linear);
                    spawn(async move {
                        let _ = end.await;
                        ANIM_DONE.store(true, Ordering::SeqCst);
                    });
                }))
                .child(view().w(px(10.0)).h(px(10.0)).bind_opacity(&progress))
        }

        let mut config = nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<AnimApp>());
        config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = crate::headless::Headless::start_controlled(config).unwrap();
        app.first_render().unwrap();

        let go_id = app.screen().id("Go").unwrap();
        app.engine().control().dispatch_event(
            go_id,
            nsh_core::EventKind::Press,
            nsh_core::EventPayload::None,
        );

        let before = app.clock().now();
        let err = app
            .wait_outside(
                "finite animation at fixed clock",
                Duration::from_millis(100),
                || ANIM_DONE.load(Ordering::SeqCst),
            )
            .unwrap_err();
        assert!(err.contains("never happened"), "{err}");
        assert_eq!(
            app.clock().now(),
            before,
            "wait_outside must not advance a manual clock for a finite native animation"
        );
        assert!(!ANIM_DONE.load(Ordering::SeqCst));

        // Explicit advance finishes the animation, and wait_outside sees it.
        app.run_for(Duration::from_millis(250)).unwrap();
        app.wait_outside("animation finished", Duration::from_secs(1), || {
            ANIM_DONE.load(Ordering::SeqCst)
        })
        .unwrap();

        // In run_until, a newly started finite animation finishes as the wait
        // advances app time.
        ANIM_DONE.store(false, Ordering::SeqCst);
        app.engine().control().dispatch_event(
            go_id,
            nsh_core::EventKind::Press,
            nsh_core::EventPayload::None,
        );
        app.run_until("animation via run_until", Duration::from_secs(1), |_| {
            ANIM_DONE.load(Ordering::SeqCst)
        })
        .unwrap();
    }

    #[test]
    fn wait_outside_helpers_handle_late_and_failed_picks() {
        use nsh_core::prelude::*;
        use std::sync::atomic::{AtomicI32, Ordering};

        static PICK_COUNT: AtomicI32 = AtomicI32::new(-1);

        #[component]
        fn PickApp() -> impl IntoElement {
            view()
                .child(text("Pick").on_press(move || {
                    let answer = pick_files(nsh_core::picker::FilePickRequest::default());
                    spawn(async move {
                        let files = answer.await;
                        PICK_COUNT.store(files.len() as i32, Ordering::SeqCst);
                    });
                }))
                .child(text("LatePick").on_press(move || {
                    spawn(async move {
                        timer(Duration::from_millis(50)).await;
                        let answer = pick_files(nsh_core::picker::FilePickRequest::default());
                        let files = answer.await;
                        PICK_COUNT.store(files.len() as i32, Ordering::SeqCst);
                    });
                }))
        }

        // 1) Late pick answered in wait_outside without advancing the manual clock.
        PICK_COUNT.store(-1, Ordering::SeqCst);
        let mut config = nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<PickApp>());
        config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = crate::headless::Headless::start_controlled(config).unwrap();
        app.first_render().unwrap();
        app.on_pick(|_| {
            vec![nsh_core::picker::PickedFile::new(
                "a.m3u",
                "audio/x-mpegurl",
                nsh_core::ImageData::new(b"#EXTM3U\n".to_vec()),
            )]
        });
        let pick_id = app.screen().id("Pick").unwrap();
        app.engine().control().dispatch_event(
            pick_id,
            nsh_core::EventKind::Press,
            nsh_core::EventPayload::None,
        );
        let before = app.clock().now();
        app.wait_outside("late pick fixed", Duration::from_secs(2), || {
            PICK_COUNT.load(Ordering::SeqCst) == 1
        })
        .unwrap();
        assert_eq!(
            app.clock().now(),
            before,
            "answering a pick in wait_outside must not enter settle or move manual clock"
        );

        // 2) Failed/cancelled pick (empty files) delivered in run_until
        //    after an app timer fires.
        PICK_COUNT.store(-1, Ordering::SeqCst);
        app.on_pick(|_| Vec::new());
        let late_id = app.screen().id("LatePick").unwrap();
        app.engine().control().dispatch_event(
            late_id,
            nsh_core::EventKind::Press,
            nsh_core::EventPayload::None,
        );
        app.run_until("late cancelled pick", Duration::from_secs(2), |_| {
            PICK_COUNT.load(Ordering::SeqCst) == 0
        })
        .unwrap();

        // 3) If a pick was already consumed outside `on_pick`, wait_outside reports
        //    the failed pick answer promptly instead of swallowing it.
        app.on_pick(|_| Vec::new());
        let picks_before = app.picks().len();
        app.engine().control().dispatch_event(
            pick_id,
            nsh_core::EventKind::Press,
            nsh_core::EventPayload::None,
        );
        // Wait until the pick request reaches the screen without `Headless::wait_until`
        // auto-answering it, then answer it directly so `Picker` sees a mismatch when
        // `wait_outside` tries to answer it.
        std::ops::DerefMut::deref_mut(&mut app)
            .wait_until("pending pick", Duration::from_secs(1), |screen| {
                screen.picks().len() > picks_before
            })
            .unwrap();
        assert!(app.pending_pick().is_some());
        app.answer_pick(Vec::new()).unwrap();
        let err = app
            .wait_outside("failed pick", Duration::from_secs(1), || false)
            .unwrap_err();
        assert!(err.contains("pending pick"), "{err}");
    }

    struct StoppingTextEngine(nsh_core::ApproxTextEngine);

    impl StoppingTextEngine {
        fn check(text: &nsh_core::AttributedText) {
            if text.text == "StopEngine" {
                panic!("simulated app stop");
            }
        }
    }

    impl nsh_core::TextEngine for StoppingTextEngine {
        type Prepared = <nsh_core::ApproxTextEngine as nsh_core::TextEngine>::Prepared;

        fn prepare(&self, text: &nsh_core::AttributedText) -> Self::Prepared {
            Self::check(text);
            self.0.prepare(text)
        }
        fn prepare_aligned(
            &self,
            text: &nsh_core::AttributedText,
            alignments: &nsh_core::AttachmentAlignments,
        ) -> Self::Prepared {
            Self::check(text);
            self.0.prepare_aligned(text, alignments)
        }
        fn prepare_with(
            &self,
            text: &nsh_core::AttributedText,
            alignments: &nsh_core::AttachmentAlignments,
            options: &nsh_core::TextOptions,
        ) -> Self::Prepared {
            Self::check(text);
            self.0.prepare_with(text, alignments, options)
        }
        fn measure(
            &self,
            prepared: &Self::Prepared,
            max_width: Option<nsh_core::Points>,
        ) -> nsh_core::Size<nsh_core::Points> {
            self.0.measure(prepared, max_width)
        }
        fn first_baseline(
            &self,
            prepared: &Self::Prepared,
            width: nsh_core::Points,
        ) -> Option<nsh_core::Points> {
            self.0.first_baseline(prepared, width)
        }
        fn uniform_input_line_height(&self) -> bool {
            self.0.uniform_input_line_height()
        }
        fn breaks_lines_greedily(&self) -> bool {
            self.0.breaks_lines_greedily()
        }
        fn draws_colors_from_text(&self) -> bool {
            self.0.draws_colors_from_text()
        }
        fn layout(
            &self,
            prepared: &Self::Prepared,
            size: nsh_core::Size<nsh_core::Points>,
        ) -> nsh_core::TextLayout {
            self.0.layout(prepared, size)
        }
        fn lines(&self, layout: &nsh_core::TextLayout) -> Vec<nsh_core::TextLine> {
            self.0.lines(layout)
        }
        fn attachments(
            &self,
            layout: &nsh_core::TextLayout,
        ) -> Vec<Option<nsh_core::Point<nsh_core::Points>>> {
            self.0.attachments(layout)
        }
        fn hit_test(
            &self,
            layout: &nsh_core::TextLayout,
            point: nsh_core::Point<nsh_core::Points>,
        ) -> nsh_core::TextPosition {
            self.0.hit_test(layout, point)
        }
    }

    #[test]
    fn wait_outside_helpers_return_promptly_when_app_exits_mid_wait() {
        use nsh_core::prelude::*;

        #[component]
        fn ExitAppView() -> impl IntoElement {
            let stop = signal(false);
            view()
                .child(text(
                    move || if stop.get() { "StopEngine" } else { "Running" },
                ))
                .child(text("ExitNow").on_press(move || {
                    stop.set(true);
                }))
                .child(text("ExitLater").on_press(move || {
                    spawn(async move {
                        timer(Duration::from_millis(50)).await;
                        stop.set(true);
                    });
                }))
        }

        // Fixed wait_outside returns promptly when engine stops mid-wait.
        let mut config =
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<ExitAppView>());
        config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = crate::headless::Headless::start_controlled_with_text_engine(config, || {
            StoppingTextEngine(nsh_core::ApproxTextEngine)
        })
        .unwrap();
        app.first_render().unwrap();
        let exit_id = app.screen().id("ExitNow").unwrap();
        app.engine().control().dispatch_event(
            exit_id,
            nsh_core::EventKind::Press,
            nsh_core::EventPayload::None,
        );
        let started = std::time::Instant::now();
        let timeout = Duration::from_secs(5);
        let err = app
            .wait_outside("never true", timeout, || false)
            .unwrap_err();
        assert!(err.contains("simulated app stop"), "{err}");
        let prompt_limit = scaled_duration(timeout) / 2;
        assert!(
            started.elapsed() < prompt_limit,
            "wait_outside spun after app stop: {:?} (limit {:?})",
            started.elapsed(),
            prompt_limit
        );
        let panics = app.into_panics();
        assert!(
            panics.iter().any(|p| p.contains("simulated app stop")),
            "expected simulated app stop panic: {panics:?}"
        );

        // Advancing run_until also returns promptly when engine stops mid-wait.
        let mut config =
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<ExitAppView>());
        config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = crate::headless::Headless::start_controlled_with_text_engine(config, || {
            StoppingTextEngine(nsh_core::ApproxTextEngine)
        })
        .unwrap();
        app.first_render().unwrap();
        let exit_later_id = app.screen().id("ExitLater").unwrap();
        app.engine().control().dispatch_event(
            exit_later_id,
            nsh_core::EventKind::Press,
            nsh_core::EventPayload::None,
        );
        let started = std::time::Instant::now();
        let err = app.run_until("never true", timeout, |_| false).unwrap_err();
        assert!(err.contains("simulated app stop"), "{err}");
        assert!(
            started.elapsed() < prompt_limit,
            "run_until spun after app stop: {:?} (limit {:?})",
            started.elapsed(),
            prompt_limit
        );
        let panics = app.into_panics();
        assert!(
            panics.iter().any(|p| p.contains("simulated app stop")),
            "expected simulated app stop panic: {panics:?}"
        );
    }

    #[test]
    fn fixed_clock_screen_waits_observe_worker_updates_frames_picks_and_exit_without_advancing_clock()
     {
        use nsh_core::prelude::*;

        #[component]
        fn FixedScreenApp() -> impl IntoElement {
            let worker_ready = signal(false);
            let frame_ready = signal(false);
            let picked = signal(String::new());
            let stop = signal(false);
            view()
                .child(text(
                    move || if stop.get() { "StopEngine" } else { "Running" },
                ))
                .child(text("WorkerSignal").on_press(move || {
                    worker_ready.set(true);
                }))
                .child(text(move || {
                    if worker_ready.get() {
                        "WorkerReady"
                    } else {
                        "WorkerPending"
                    }
                }))
                .child(text("ArmFrame").on_press(move || {
                    spawn(async move {
                        next_frame().await;
                        frame_ready.set(true);
                    });
                }))
                .child(text(move || {
                    if frame_ready.get() {
                        "FrameReady"
                    } else {
                        "FramePending"
                    }
                }))
                .child(text("Pick").on_press(move || {
                    let answer = pick_files(nsh_core::picker::FilePickRequest::default());
                    spawn(async move {
                        let files = answer.await;
                        let name = files
                            .first()
                            .map(|f| f.name.clone())
                            .unwrap_or_else(|| "none".into());
                        picked.set(name);
                    });
                }))
                .child(text(move || format!("Picked:{}", picked.get())))
                .child(text("ExitNow").on_press(move || {
                    stop.set(true);
                }))
        }

        let mut config =
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<FixedScreenApp>());
        config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = crate::headless::Headless::start_controlled_with_text_engine(config, || {
            StoppingTextEngine(nsh_core::ApproxTextEngine)
        })
        .unwrap();
        app.first_render().unwrap();

        // 1) Worker-driven screen update observed while holding the manual clock fixed.
        let before = app.clock().now();
        let control = app.engine().control();
        let worker_id = app.screen().id("WorkerSignal").unwrap();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            control.dispatch_event(
                worker_id,
                nsh_core::EventKind::Press,
                nsh_core::EventPayload::None,
            );
        });
        app.wait_until("worker screen update", Duration::from_secs(2), |screen| {
            screen.shows("WorkerReady")
        })
        .unwrap();
        app.wait_for_gone("text:WorkerPending", Duration::from_secs(2))
            .unwrap();
        worker.join().unwrap();
        assert_eq!(
            app.clock().now(),
            before,
            "controlled-clock screen wait must not advance a manual clock for worker updates"
        );

        // 2) Controlled-clock waits run requested frames without advancing the manual clock.
        let arm_id = app.screen().id("ArmFrame").unwrap();
        app.engine().control().dispatch_event(
            arm_id,
            nsh_core::EventKind::Press,
            nsh_core::EventPayload::None,
        );
        app.fast_forward(Duration::ZERO).unwrap();
        app.wait_for("text:FrameReady").unwrap();
        assert_eq!(
            app.clock().now(),
            before,
            "wait_for on a controlled clock must not advance app time"
        );

        // 3) Late file pick is answered and its screen update observed with clock fixed.
        app.on_pick(|_| {
            vec![nsh_core::picker::PickedFile::new(
                "a.m3u",
                "audio/x-mpegurl",
                nsh_core::ImageData::new(b"#EXTM3U\n".to_vec()),
            )]
        });
        let pick_id = app.screen().id("Pick").unwrap();
        app.engine().control().dispatch_event(
            pick_id,
            nsh_core::EventKind::Press,
            nsh_core::EventPayload::None,
        );
        app.wait_for("text:Picked:a.m3u").unwrap();
        assert_eq!(
            app.clock().now(),
            before,
            "answering a pick in wait_for must not advance a controlled clock"
        );

        // 4) App stop mid-wait is reported immediately with diagnostics instead of spinning.
        let exit_id = app.screen().id("ExitNow").unwrap();
        app.engine().control().dispatch_event(
            exit_id,
            nsh_core::EventKind::Press,
            nsh_core::EventPayload::None,
        );
        let started = std::time::Instant::now();
        let timeout = Duration::from_secs(5);
        let err = app.wait_for_within("text:NeverShown", timeout).unwrap_err();
        assert!(err.contains("simulated app stop"), "{err}");
        assert!(err.contains("clock=manual"), "{err}");
        assert!(err.contains("app_time_moved=0 ms"), "{err}");
        let prompt_limit = scaled_duration(timeout) / 2;
        assert!(
            started.elapsed() < prompt_limit,
            "controlled-clock screen wait spun after app stop: {:?} (limit {:?})",
            started.elapsed(),
            prompt_limit
        );
        let panics = app.into_panics();
        assert!(
            panics.iter().any(|p| p.contains("simulated app stop")),
            "expected simulated app stop panic: {panics:?}"
        );
    }

    #[test]
    fn stall_tracker_and_monitor_track_largest_monotonic_gap() {
        let t0 = Instant::now();
        let mut tracker = StallTracker::new(t0);
        assert_eq!(tracker.max_gap(), Duration::ZERO);

        assert_eq!(
            tracker.record(t0 + Duration::from_millis(100)),
            Duration::from_millis(100)
        );
        assert_eq!(
            tracker.record(t0 + Duration::from_millis(205)),
            Duration::from_millis(105)
        );
        // Simulate a 3.4s scheduling stall followed by normal 100ms ticks.
        assert_eq!(
            tracker.record(t0 + Duration::from_millis(3605)),
            Duration::from_millis(3400)
        );
        assert_eq!(
            tracker.record(t0 + Duration::from_millis(3705)),
            Duration::from_millis(100)
        );
        assert_eq!(tracker.max_gap(), Duration::from_millis(3400));

        // Equal or earlier instant saturates cleanly to zero without lowering max_gap.
        assert_eq!(
            tracker.record(t0 + Duration::from_millis(3705)),
            Duration::ZERO
        );
        assert_eq!(tracker.max_gap(), Duration::from_millis(3400));

        // Live monitor samples cleanly.
        let (sample, received) = std::sync::mpsc::channel();
        let monitor = StallMonitor::start_with_interval(Duration::from_millis(10), Some(sample));
        let first = received
            .recv_timeout(scaled_duration(Duration::from_secs(2)))
            .expect("stall monitor did not complete a sample interval");
        let observed = monitor.stop();
        assert!(observed >= first, "the monitor retains its first sample");
        assert!(
            observed >= Duration::from_millis(5),
            "expected monitor to record at least one sample gap, got {observed:?}"
        );

        // Stop wakes the monitor promptly without waiting for a long tick interval.
        let long_tick = Duration::from_secs(10);
        let long_monitor = StallMonitor::start_with_interval(long_tick, None);
        let stop_started = Instant::now();
        let _ = long_monitor.stop();
        let stop_limit = scaled_duration(Duration::from_secs(2));
        assert!(
            stop_started.elapsed() < stop_limit,
            "stall monitor stop should wake immediately without waiting for {long_tick:?}, took {:?} (limit {stop_limit:?})",
            stop_started.elapsed()
        );
    }

    #[test]
    fn wait_failure_diagnostics_include_clock_kind_app_time_delta_and_mounted_controls() {
        use nsh_core::prelude::*;

        assert_eq!(
            crate::headless::format_wait_diagnostics(
                true,
                Duration::from_millis(250),
                &["play-bar-layer", "player-banner"],
            ),
            "clock=manual, app_time_moved=250 ms, mounted_controls=[play-bar-layer, player-banner]"
        );
        assert_eq!(
            crate::headless::format_wait_diagnostics(false, Duration::ZERO, &[]),
            "clock=system, app_time_moved=0 ms, mounted_controls=[none]"
        );

        #[component]
        fn OverlayApp() -> impl IntoElement {
            view()
                .child(view().test_id("play-bar-layer").child(text("Play Bar")))
                .child(view().test_id("player-banner").child(text("Banner")))
        }

        // Controlled clock: waits report 0 ms app-time movement and mounted controls;
        // run_until reports positive app-time movement.
        let mut config = nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<OverlayApp>());
        config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = crate::headless::Headless::start_controlled(config).unwrap();
        app.first_render().unwrap();

        let err_for = app
            .wait_for_within("text:MissingElement", Duration::from_millis(30))
            .unwrap_err();
        assert!(err_for.contains("clock=manual"), "{err_for}");
        assert!(err_for.contains("app_time_moved=0 ms"), "{err_for}");
        assert!(
            err_for.contains("mounted_controls=[play-bar-layer, player-banner]"),
            "{err_for}"
        );

        let err_gone = app
            .wait_for_gone("id:play-bar-layer", Duration::from_millis(30))
            .unwrap_err();
        assert!(err_gone.contains("clock=manual"), "{err_gone}");
        assert!(err_gone.contains("app_time_moved=0 ms"), "{err_gone}");
        assert!(
            err_gone.contains("mounted_controls=[play-bar-layer, player-banner]"),
            "{err_gone}"
        );

        let err_until = app
            .wait_until("never matching", Duration::from_millis(30), |screen| {
                screen.matches("id:never-mounted-control").unwrap_or(false)
            })
            .unwrap_err();
        assert!(err_until.contains("clock=manual"), "{err_until}");
        assert!(err_until.contains("app_time_moved=0 ms"), "{err_until}");
        assert!(
            err_until.contains("mounted_controls=[play-bar-layer, player-banner]"),
            "{err_until}"
        );

        let err_outside = app
            .wait_outside("fixed outside", Duration::from_millis(30), || false)
            .unwrap_err();
        assert!(err_outside.contains("clock=manual"), "{err_outside}");
        assert!(err_outside.contains("app_time_moved=0 ms"), "{err_outside}");
        assert!(
            err_outside.contains("mounted_controls=[play-bar-layer, player-banner]"),
            "{err_outside}"
        );

        let err_adv = app
            .run_until("advancing run_until", Duration::from_millis(80), |_| false)
            .unwrap_err();
        assert!(err_adv.contains("clock=manual"), "{err_adv}");
        assert!(
            !err_adv.contains("app_time_moved=0 ms"),
            "expected run_until to move app clock: {err_adv}"
        );
        assert!(
            err_adv.contains("mounted_controls=[play-bar-layer, player-banner]"),
            "{err_adv}"
        );

        // System clock: reports clock=system.
        let sys_config = nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<OverlayApp>());
        let mut sys_app = crate::headless::Headless::start(sys_config).unwrap();
        sys_app.first_render().unwrap();
        let err_sys = sys_app
            .wait_outside("system outside", Duration::from_millis(30), || false)
            .unwrap_err();
        assert!(err_sys.contains("clock=system"), "{err_sys}");
        assert!(
            err_sys.contains("mounted_controls=[play-bar-layer, player-banner]"),
            "{err_sys}"
        );
    }
}
