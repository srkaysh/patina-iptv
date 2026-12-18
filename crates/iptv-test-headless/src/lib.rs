//! Shared headless test harness wrapper with timeout scaling, panic capture,
//! file-picker answering, and target-waiting presses.
//!
//! Direct wait methods (`wait_for`, `wait_for_within`, `wait_for_gone`, and
//! `wait_until`) scale their timeout deadlines by [`wait_scale`]. Methods
//! advancing simulated time (`run_for`, `wait`, `fast_forward`,
//! `fast_forward_to`) remain unscaled to preserve deterministic test
//! advancement and playback timing. To reach a wall-clock moment, never
//! compute the jump from `clock().unix_ms()` by hand: use `fast_forward_to`,
//! or `run_until_past` when an app timer set for that moment must run.
//!
//! A real-time wait (`wait_for`, `wait_for_within`, `wait_for_gone`,
//! `wait_until`, `wait_outside`, `wait_for_dialog`) that times out while the
//! app clock is held still says so when an app timer is pending: what it
//! awaited may need app time, which only `run_for`, `run_until` and
//! `wait_for_import` pass ([`FROZEN_CLOCK_ADVICE`]).
//!
//! These end a failing step's error with [`failure_context`]: the waits
//! (`ready_for_input`, `wait_for`, `wait_for_within`, `wait_for_gone`,
//! `wait_until`, `wait_outside`, `wait_for_dialog`, `run_until`,
//! `run_until_past`, `wait_for_import`), the clock steps (`run_for`,
//! `fast_forward`, `fast_forward_to`, `idle`) and every input action this
//! wrapper defines (`press` … `back`, their target waits included). The
//! context is the off-engine work in flight at that moment (ledger names and
//! counts) and how the previous action ended (the settle audit's exit), e.g.
//! `[in flight: lane.push@…:1590 (2); previous step: press ended quiet
//! (probe_busy)]`. A passing step gets nothing, and building it sends the
//! engine nothing and reads no probe. `pause_clock`, `resume_clock` and
//! calls reached through `Deref` to `nsh_testing::Headless` (`first_render`,
//! `next_change`, …) carry none.

mod audit;
#[doc(hidden)]
pub mod failure_context;
pub mod panic_guard;
#[doc(hidden)]
pub mod settle_exit;

pub use panic_guard::{PanicGuard, ThreadRecorder};

use nsh_core::picker::{Pick, PickedFile};
use nsh_core::{MountBatch, TextEngine};
use nsh_engine::EngineConfig;
use nsh_testing::{DragOptions, Screen};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Default timeout for playlist and guide imports in headless scenarios.
pub const IMPORT: Duration = Duration::from_secs(20);

/// The app time an import's progress loop sleeps between two reports
/// (`iptv_runtime`'s `PROGRESS_FRAME`). What the loop does once the import
/// ends (show the playlist, stop playback, keep a guide check) waits behind
/// it: wait for that with [`Headless::run_until`] or
/// [`Headless::wait_for_import`].
pub const PROGRESS_FRAME: Duration = Duration::from_millis(100);

/// Parses a wait scale factor from an environment variable value or raw string.
/// Returns 1 for missing, empty, invalid, non-positive, or overflow values.
pub fn parse_wait_scale(raw: Option<&str>) -> u32 {
    raw.and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|&v| v >= 1)
        .unwrap_or(1)
}

/// Factor scaling scenario waits and timeouts (default 1).
pub fn wait_scale() -> u32 {
    let var = std::env::var("IPTV_TEST_WAIT_SCALE").ok();
    parse_wait_scale(var.as_deref())
}

/// Scales duration `d` by `factor` with saturation.
pub fn scale_duration_by(d: Duration, factor: u32) -> Duration {
    d.saturating_mul(factor)
}

/// Scales duration `d` by [`wait_scale`].
pub fn scaled_duration(d: Duration) -> Duration {
    scale_duration_by(d, wait_scale())
}

/// What the user picks for a pick the app asks for ([`Headless::on_pick`]).
type PickHandler = Box<dyn FnMut(&Pick) -> Vec<PickedFile> + Send>;

/// Strips directory prefixes and query/fragment suffixes so picker diagnostics
/// never leak host paths or credentials.
fn sanitize_pick_name(name: &str) -> String {
    let without_query = name.split(['?', '#']).next().unwrap_or("");
    without_query
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_owned()
}

/// The files the user picks ([`Headless::on_pick`]), and how many picks they
/// answered.
pub struct Picker {
    handler: Mutex<PickHandler>,
    answered: AtomicUsize,
    last_answer_names: Mutex<Vec<String>>,
    last_answer_error: Mutex<Option<String>>,
}

impl Picker {
    fn answer(&self, pick: &Pick) -> Vec<PickedFile> {
        self.answered.fetch_add(1, Ordering::SeqCst);
        let files = (self.handler.lock().unwrap_or_else(|e| e.into_inner()))(pick);
        let names = files
            .iter()
            .map(|file| sanitize_pick_name(&file.name))
            .collect();
        *self
            .last_answer_names
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = names;
        files
    }

    fn record_answer_error(&self, err: &str) {
        *self
            .last_answer_error
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(err.to_owned());
    }

    fn clear_answer_error(&self) {
        *self
            .last_answer_error
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// A pick the app asked for that nobody answered yet.
    fn pending(&self, screen: &Screen) -> bool {
        screen.picks().len() > self.answered.load(Ordering::SeqCst)
    }

    fn diagnostics(&self, screen: &Screen) -> String {
        let picks_seen = screen.picks().len();
        let picks_answered = self.answered.load(Ordering::SeqCst);
        let pending_pick = self.pending(screen);
        let files = self
            .last_answer_names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .join(", ");
        let mut out = format!(
            "picks_seen={picks_seen}, picks_answered={picks_answered}, pending_pick={pending_pick}, last_pick_files=[{files}]"
        );
        if let Some(err) = self
            .last_answer_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_deref()
        {
            out.push_str(", last_pick_error=");
            out.push_str(err);
        }
        out
    }
}

const TRANSIENT_CONTROL_IDS: &[&str] = &[
    "startup-splash",
    "play-bar-layer",
    "player-panels",
    "player-top-bar",
    "player-controls",
    "player-actions",
    "player-banner",
    "player-card",
    "chooser-items",
    "menu-layer",
    "description-layer",
    "channel-list-layer",
    "multiview-picker",
    "multiview-menu",
    "settings-layer",
    "settings-screen",
    "settings-editor",
    "playlists-screen",
    "playlists-task",
    "parental-layer",
    "quit-confirm",
    "swipe-preview",
    "keep-picture-mode",
    "favorites-editor",
    "search-screen",
    "vod-screen",
    "app-update-panel",
    "app-update-notice",
    "play-bar-airplay-picker",
    "store-startup-failure",
    "store-recovery-confirm-fresh",
    "remote-editor-screen",
    "organization-screen",
    "custom-groups-screen",
    "guide-sources-screen",
    "guide-inspection-screen",
    "guide-repair-screen",
    "recording-delete-confirmation",
];

fn mounted_transient_controls(screen: &Screen) -> Vec<&'static str> {
    let nodes = screen.layout_nodes();
    TRANSIENT_CONTROL_IDS
        .iter()
        .copied()
        .filter(|target| {
            nodes
                .iter()
                .any(|node| node.test_id.as_deref() == Some(*target))
        })
        .collect()
}

/// Formats clock and transient-control diagnostics appended to wait errors.
pub fn format_wait_diagnostics(
    is_manual_clock: bool,
    app_time_moved: Duration,
    mounted_controls: &[&str],
) -> String {
    let clock_kind = if is_manual_clock { "manual" } else { "system" };
    let controls = if mounted_controls.is_empty() {
        "none".to_owned()
    } else {
        mounted_controls.join(", ")
    };
    format!(
        "clock={clock_kind}, app_time_moved={} ms, mounted_controls=[{controls}]",
        app_time_moved.as_millis()
    )
}

/// What a real-time wait that timed out while the app clock was held still
/// is told to try instead (`docs/test-stability.md` category 3).
pub const FROZEN_CLOCK_ADVICE: &str = "if the awaited result needs app time, use run_until or \
     wait_for_import (docs/test-stability.md category 3)";

/// How long a timed-out wait asks the engine when its next timer is due
/// ([`Headless`]'s frozen-clock note) before leaving the note out.
const NEXT_TIMER_ANSWER: Duration = Duration::from_secs(1);

/// Formats the note a real-time wait adds when it timed out on a held app
/// clock while an app timer was pending: `next_timer` is the app time until
/// the engine's next timer, task timer or clock alarm comes due. `None`
/// (nothing scheduled) gives no note: no app timer could have ended the wait.
pub fn format_frozen_clock_note(next_timer: Option<Duration>) -> Option<String> {
    let due = next_timer?;
    let when = if due.is_zero() {
        "now".to_owned()
    } else {
        format!("in {} ms of app time", due.as_millis())
    };
    Some(format!(
        "the app clock is paused and the next app timer is due {when}: {FROZEN_CLOCK_ADVICE}"
    ))
}

/// Puts `note` right after the timeout in a wait's error (`… never happened
/// in 5000 ms`, `… never opened in 5000 ms`), ahead of the screen it lists.
/// An error that is no real-time timeout (`… ms of app time`, a bad
/// selector) is returned as it was.
pub fn add_frozen_clock_note(err: String, note: &str) -> String {
    match real_time_timeout_end(&err) {
        Some(end) => format!("{}; {note}{}", &err[..end], &err[end..]),
        None => err,
    }
}

/// Where the timeout of a wait that ran out of real time ends in its error
/// (after `… never happened in 5000 ms`), if it is one.
fn real_time_timeout_end(err: &str) -> Option<usize> {
    let (start, phrase) = [" never happened in ", " never opened in "]
        .into_iter()
        .find_map(|phrase| err.find(phrase).map(|start| (start, phrase)))?;
    let after = start + phrase.len();
    let digits = err[after..]
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(err.len() - after);
    let unit = after + digits;
    if digits == 0 || !err[unit..].starts_with(" ms") {
        return None;
    }
    let end = unit + " ms".len();
    (!err[end..].starts_with(" of app time")).then_some(end)
}

/// A wrapper around [`nsh_testing::Headless`] that scales wait timeouts,
/// answers late file picks, waits for press/drag targets, and fails the test
/// if its engine thread caught any panics.
///
/// Field declaration order is load-bearing: `inner` is declared before `panics`
/// so Rust drops and joins the engine thread before [`PanicGuard`] checks
/// recorded panics (catching panics during root disposal and shutdown too).
pub struct Headless {
    audit: Option<audit::Audit>,
    /// The off-engine work in flight at each action (report-only).
    tokens: Option<audit::Tokens>,
    inner: nsh_testing::Headless,
    ready_for_input: bool,
    picker: Option<Arc<Picker>>,
    clock_paused: bool,
    panics: PanicGuard,
    /// The batches the app's first drain applied (the step NSH names
    /// `open`), kept for the test's first [`Headless::observe`].
    opening: Arc<Mutex<Vec<MountBatch>>>,
}

impl Headless {
    fn wait_diagnostics(&self, app_start: nsh_core::time::Instant) -> String {
        let moved = self.clock().now().saturating_duration_since(app_start);
        let mounted = mounted_transient_controls(self.screen());
        let mut diag = format_wait_diagnostics(self.clock().is_manual(), moved, &mounted);
        if let Some(picker) = &self.picker {
            diag.push_str(", ");
            diag.push_str(&picker.diagnostics(self.screen()));
        }
        diag
    }

    fn enrich_wait_error(&self, err: String, app_start: nsh_core::time::Instant) -> String {
        format!("{err} ({})", self.wait_diagnostics(app_start))
    }

    /// The app time until the engine's next timer, task timer or clock
    /// alarm comes due, asked of the engine (which first runs what is
    /// queued and due now, without moving the clock, as settling does).
    /// `None` if nothing is scheduled or the engine did not answer within
    /// `NEXT_TIMER_ANSWER`.
    pub fn next_app_timer(&self) -> Option<Duration> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.inner
            .engine()
            .control()
            .flush_until_due(move |_idle, due, _reading| {
                let _ = tx.send(due);
            });
        let due = rx.recv_timeout(NEXT_TIMER_ANSWER).ok().flatten()?;
        Some(due.saturating_duration_since(self.clock().now()))
    }

    /// Explains a real-time wait that timed out while the app clock was
    /// `held` (paused, or held by [`Headless::wait_outside`]): what it
    /// awaited may need app time, which such a wait never passes, so it
    /// names the next pending app timer and the waits that move the clock
    /// ([`FROZEN_CLOCK_ADVICE`]). Anything else is returned as it was.
    fn explain_frozen_clock(&self, result: Result<(), String>, held: bool) -> Result<(), String> {
        match result {
            Err(err)
                if held && self.clock().is_manual() && real_time_timeout_end(&err).is_some() =>
            {
                let Some(note) = format_frozen_clock_note(self.next_app_timer()) else {
                    return Err(err);
                };
                Err(add_frozen_clock_note(err, &note))
            }
            result => result,
        }
    }

    /// Waits for the initial frame and for the startup splash to clear before
    /// dispatching user input (and before the first non-splash wait on a
    /// paused manual clock, using [`Headless::run_until`] so the splash timer
    /// can finish).
    pub fn ready_for_input(&mut self) -> Result<(), String> {
        let result = self.ready_for_input_steps();
        self.with_failure_context(result)
    }

    fn ready_for_input_steps(&mut self) -> Result<(), String> {
        if !self.ready_for_input {
            self.wait_until_raw("initial app frame", Duration::from_secs(20), |screen| {
                !screen.layout_nodes().is_empty()
            })?;
            if self.clock().is_manual() && self.clock_paused {
                self.run_until_raw(
                    "`id:startup-splash` gone",
                    Duration::from_secs(20),
                    |screen| screen.matches("id:startup-splash") == Ok(false),
                )?;
            } else {
                self.wait_for_gone_raw("id:startup-splash", Duration::from_secs(20))?;
            }
            self.ready_for_input = true;
        }
        Ok(())
    }

    /// On a paused manual clock, ensures the startup splash has cleared before
    /// the test's first wait runs (since paused waits do not advance app time).
    fn ensure_ready_for_controlled_wait(&mut self) -> Result<(), String> {
        if !self.ready_for_input && self.clock().is_manual() && self.clock_paused {
            self.ready_for_input()?;
        }
        Ok(())
    }

    /// Waits with a manual clock held still until `selector` resolves to an
    /// enabled press target. Invalid or ambiguous selectors fail immediately;
    /// timeouts fall through so NSH's own press reports missing/disabled state.
    fn wait_for_press_target(&mut self, selector: &str) -> Result<(), String> {
        let result = self.wait_for_press_target_steps(selector);
        self.with_failure_context(result)
    }

    fn wait_for_press_target_steps(&mut self, selector: &str) -> Result<(), String> {
        if self.screen().press_target(selector)?.is_some() {
            return Ok(());
        }
        let immediate_err = std::cell::RefCell::new(None::<String>);
        let wait_res = self.with_paused_clock(|app| {
            app.wait_until_raw(
                &format!("`{selector}` pressable"),
                nsh_testing::WAIT,
                |screen| match screen.press_target(selector) {
                    Ok(Some(_)) => true,
                    Ok(None) => false,
                    Err(err) => {
                        *immediate_err.borrow_mut() = Some(err);
                        true
                    }
                },
            )
        });
        if let Some(err) = immediate_err.into_inner() {
            return Err(err);
        }
        match wait_res {
            Ok(()) => Ok(()),
            Err(err) if err.contains(" never happened in ") => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// Waits with a manual clock held still until `selector` matches an enabled
    /// long-press target. NSH's `long_press` accepts `LongPress`, `Press`, or
    /// `Touch` handlers, so `on_long_press`-only controls (which return `None`
    /// from `Screen::press_target`) are treated as ready once mounted and
    /// enabled. Invalid or ambiguous selectors fail immediately; timeouts fall
    /// through to NSH's own `long_press` error.
    fn wait_for_long_press_target(&mut self, selector: &str) -> Result<(), String> {
        let result = self.wait_for_long_press_target_steps(selector);
        self.with_failure_context(result)
    }

    fn wait_for_long_press_target_steps(&mut self, selector: &str) -> Result<(), String> {
        let ready = |screen: &Screen| -> Result<bool, String> {
            if screen.press_target(selector)?.is_some() {
                return Ok(true);
            }
            if !screen.matches(selector)? {
                return Ok(false);
            }
            screen.enabled(selector)
        };
        if ready(self.screen())? {
            return Ok(());
        }
        let immediate_err = std::cell::RefCell::new(None::<String>);
        let wait_res = self.with_paused_clock(|app| {
            app.wait_until_raw(
                &format!("`{selector}` long-pressable"),
                nsh_testing::WAIT,
                |screen| match ready(screen) {
                    Ok(found) => found,
                    Err(err) => {
                        *immediate_err.borrow_mut() = Some(err);
                        true
                    }
                },
            )
        });
        if let Some(err) = immediate_err.into_inner() {
            return Err(err);
        }
        match wait_res {
            Ok(()) => Ok(()),
            Err(err) if err.contains(" never happened in ") => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// Waits with a manual clock held still until `selector` matches a visible
    /// view. Every input action without a stricter target check waits through
    /// it first (`drag`, `type_text`, `clear`, `paste`, `submit`, `compose`,
    /// `scroll`, `wheel`, `hover`, `right_click`, `drop_files`, `drop_text`,
    /// `set_sheet_detent`), as `press` waits for a pressable target.
    /// Invalid selectors fail immediately; timeouts fall through to NSH's own
    /// error for the action.
    fn wait_for_view_target(&mut self, selector: &str) -> Result<(), String> {
        let result = self.wait_for_view_target_steps(selector);
        self.with_failure_context(result)
    }

    fn wait_for_view_target_steps(&mut self, selector: &str) -> Result<(), String> {
        if self.screen().matches(selector)? {
            return Ok(());
        }
        let immediate_err = std::cell::RefCell::new(None::<String>);
        let wait_res = self.with_paused_clock(|app| {
            app.wait_until_raw(
                &format!("`{selector}` visible"),
                nsh_testing::WAIT,
                |screen| match screen.matches(selector) {
                    Ok(found) => found,
                    Err(err) => {
                        *immediate_err.borrow_mut() = Some(err);
                        true
                    }
                },
            )
        });
        if let Some(err) = immediate_err.into_inner() {
            return Err(err);
        }
        match wait_res {
            Ok(()) => Ok(()),
            Err(err) if err.contains(" never happened in ") => Ok(()),
            Err(err) => Err(err),
        }
    }

    fn input(
        &mut self,
        action: &'static str,
        send: impl FnOnce(&mut nsh_testing::Headless) -> Result<(), String>,
    ) -> Result<(), String> {
        if let Some(tokens) = &mut self.tokens {
            tokens.action(action);
        }
        if let Some(audit) = &mut self.audit {
            audit.snapshot(self.inner.screen(), action);
        }
        let watch = self
            .audit
            .as_mut()
            .and_then(|audit| audit.step_start(&self.inner));
        let result = send(&mut self.inner);
        if let (Some(audit), Some(watch)) = (&mut self.audit, watch) {
            audit.step_end(&self.inner, action, watch);
        }
        if result.is_err()
            && let Some(audit) = &mut self.audit
        {
            audit.clear();
        }
        // The failing action's own step is pending now: name the one before.
        result.map_err(|err| self.add_failure_context(err, false))
    }

    /// `result` with [`failure_context`] added to its error: the work in
    /// flight now and how the last action ended. Nothing on success.
    fn with_failure_context<T>(&mut self, result: Result<T, String>) -> Result<T, String> {
        result.map_err(|err| self.add_failure_context(err, true))
    }

    /// `err` with [`failure_context`] at its end (once: an error that has it
    /// keeps it). `pending` counts an action whose settle row is not written
    /// yet as the previous step. Sends the engine nothing.
    fn add_failure_context(&mut self, err: String, pending: bool) -> String {
        if err.contains(failure_context::MARK) {
            return err;
        }
        let previous = match &mut self.audit {
            Some(audit) => audit.previous_step(pending),
            None => failure_context::Previous::AuditOff,
        };
        failure_context::append(err, audit::in_flight().as_deref(), previous)
    }

    /// Advance app time while observing overlap with injected delays.
    #[track_caller]
    pub fn run_for(&mut self, time: Duration) -> Result<(), String> {
        let result = self.run_for_steps(time);
        self.with_failure_context(result)
    }

    #[track_caller]
    fn run_for_steps(&mut self, time: Duration) -> Result<(), String> {
        if !time.is_zero()
            && let Some(audit) = &mut self.audit
        {
            audit.check_pending("run_for", 3);
        }
        self.inner.run_for(time)
    }

    /// Jump app time while observing overlap with injected delays.
    #[track_caller]
    pub fn fast_forward(&mut self, time: Duration) -> Result<(), String> {
        let result = self.fast_forward_steps(time);
        self.with_failure_context(result)
    }

    #[track_caller]
    fn fast_forward_steps(&mut self, time: Duration) -> Result<(), String> {
        if !time.is_zero()
            && let Some(audit) = &mut self.audit
        {
            audit.check_pending("fast_forward", 3);
        }
        self.inner.fast_forward(time)
    }

    /// Jumps app time to the wall-clock moment `at_unix_ms` (milliseconds
    /// since the Unix epoch, as the app clock's `unix_ms()` counts them), so a
    /// test never does that arithmetic by hand.
    ///
    /// Guarantee: when this returns `Ok`, `clock().unix_ms() >= at_unix_ms`
    /// and the clock stands no more than a few microseconds past it. The
    /// jump is rounded up, never truncated to whole milliseconds, because the
    /// app clock counts fractions of a millisecond and a step that lands
    /// short of the mark leaves its timers unrun (category 3). Jumping to the
    /// moment it already stands at is a no-op. A moment already past is an
    /// error, and so is a value that is not a finite number; the clock is not
    /// moved in either case.
    ///
    /// Only the wall clock is promised. A timer armed in the app's instants
    /// for the same moment can come due a fraction of a millisecond later: to
    /// see what such a timer does, follow with [`Headless::run_until_past`].
    #[track_caller]
    pub fn fast_forward_to(&mut self, at_unix_ms: f64) -> Result<(), String> {
        let result = self.fast_forward_to_steps(at_unix_ms);
        self.with_failure_context(result)
    }

    #[track_caller]
    fn fast_forward_to_steps(&mut self, at_unix_ms: f64) -> Result<(), String> {
        if !at_unix_ms.is_finite() {
            return Err(format!("fast_forward_to({at_unix_ms}): not a finite time"));
        }
        let clock = self.clock().clone();
        let now = clock.unix_ms();
        if now > at_unix_ms {
            return Err(format!(
                "fast_forward_to: the app is already past {at_unix_ms} ms, by {} ms",
                now - at_unix_ms
            ));
        }
        // The clock adds the jump to its origin in floating point, and a
        // millisecond count in the trillions has a resolution of about
        // 240 ns, so a jump rounded up to the nanosecond can still read one
        // step short. Widen it by a nanosecond, then two, then four..., until
        // the clock reads the moment (a microsecond at most).
        let mut spare = 0_u64;
        while clock.unix_ms() < at_unix_ms {
            if spare > 2_048 {
                return Err(format!(
                    "fast_forward_to: the app clock reads {} ms after the jump to {at_unix_ms} ms",
                    clock.unix_ms()
                ));
            }
            let left_ns = ((at_unix_ms - clock.unix_ms()) * 1e6).ceil() as u64;
            self.fast_forward(Duration::from_nanos(left_ns.max(1) + spare))?;
            spare = (spare * 2).max(1);
        }
        Ok(())
    }

    /// A quiet UI can still have in-flight worker results.
    #[track_caller]
    pub fn idle(&mut self, quiet: Duration) -> Result<bool, String> {
        let result = self.idle_steps(quiet);
        self.with_failure_context(result)
    }

    #[track_caller]
    fn idle_steps(&mut self, quiet: Duration) -> Result<bool, String> {
        let result = self.inner.idle(quiet);
        if matches!(result, Ok(true))
            && let Some(audit) = &mut self.audit
        {
            audit.check_pending("idle", 2);
        }
        result
    }

    pub fn press(&mut self, selector: &str) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_press_target(selector)?;
        self.input("press", |inner| inner.press(selector))
    }

    /// Presses `selector` immediately without waiting for it to appear or
    /// become enabled (for negative assertions and optional-control probes).
    pub fn press_now(&mut self, selector: &str) -> Result<(), String> {
        self.ready_for_input()?;
        self.input("press_now", |inner| inner.press(selector))
    }

    pub fn long_press(&mut self, selector: &str) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_long_press_target(selector)?;
        self.input("long_press", |inner| inner.long_press(selector))
    }

    pub fn wait_for_dialog(&mut self, title: &str, timeout: Duration) -> Result<(), String> {
        let result = self.wait_for_dialog_steps(title, timeout);
        self.with_failure_context(result)
    }

    fn wait_for_dialog_steps(&mut self, title: &str, timeout: Duration) -> Result<(), String> {
        if let Some(audit) = &mut self.audit {
            audit.clear();
        }
        self.ensure_ready_for_controlled_wait()?;
        let held = self.clock_paused;
        let app_start = self.clock().now();
        let scaled = scaled_duration(timeout);
        let deadline = Instant::now() + scaled;
        while !self
            .inner
            .pending_dialog()
            .is_some_and(|dialog| dialog.title.as_deref() == Some(title))
        {
            if self.inner.screen().sent(&nsh_core::Command::ExitApp) {
                return Err(self.enrich_wait_error(
                    format!("app exited before alert dialog `{title}` opened"),
                    app_start,
                ));
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                let err = self.enrich_wait_error(
                    format!(
                        "alert dialog `{title}` never opened in {} ms",
                        scaled.as_millis()
                    ),
                    app_start,
                );
                return self.explain_frozen_clock(Err(err), held);
            };
            self.inner
                .next_change(left.min(Duration::from_millis(50)))
                .map_err(|err| self.enrich_wait_error(err, app_start))?;
        }
        self.check_wait_clock(app_start)
    }

    fn check_wait_clock(&self, start: nsh_core::time::Instant) -> Result<(), String> {
        if self.clock_paused && self.clock().now() != start {
            return Err("controlled app time moved during a real-time wait (docs/test-stability.md category 3)".into());
        }
        Ok(())
    }

    pub fn drag(
        &mut self,
        selector: &str,
        by: nsh_core::geometry::Point<nsh_core::prelude::Points>,
    ) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_view_target(selector)?;
        self.input("drag", |inner| {
            inner.drag(selector, by, DragOptions::default())
        })
    }

    pub fn drag_and_hold(
        &mut self,
        selector: &str,
        by: nsh_core::geometry::Point<nsh_core::prelude::Points>,
    ) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_view_target(selector)?;
        self.input("drag_and_hold", |inner| {
            inner.drag_and_hold(selector, by, DragOptions::default())
        })
    }

    /// Types `text` into the input `selector` names once it is mounted; NSH's
    /// own `type_text` fails at once on a missing input.
    pub fn type_text(&mut self, selector: &str, text: &str) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_view_target(selector)?;
        self.input("type_text", |inner| inner.type_text(selector, text))
    }

    /// Clears the input `selector` names once it is mounted.
    pub fn clear(&mut self, selector: &str) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_view_target(selector)?;
        self.input("clear", |inner| inner.clear(selector))
    }

    /// Pastes `content` into the input `selector` names once it is mounted.
    pub fn paste(&mut self, selector: &str, content: &nsh_core::PasteEvent) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_view_target(selector)?;
        self.input("paste", |inner| inner.paste(selector, content))
    }

    /// Sends the return key to the input `selector` names once it is mounted.
    pub fn submit(&mut self, selector: &str) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_view_target(selector)?;
        self.input("submit", |inner| inner.submit(selector))
    }

    /// Composes `text` in the input `selector` names once it is mounted.
    pub fn compose(&mut self, selector: &str, text: &str) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_view_target(selector)?;
        self.input("compose", |inner| inner.compose(selector, text))
    }

    /// Presses `selector` at `at` once it is a pressable target, as
    /// [`Headless::press`] waits for it.
    pub fn press_at(
        &mut self,
        selector: &str,
        at: nsh_core::geometry::Point<nsh_core::prelude::Points>,
    ) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_press_target(selector)?;
        self.input("press_at", |inner| inner.press_at(selector, at))
    }

    /// Long-presses `selector` at `at` once it is a long-pressable target, as
    /// [`Headless::long_press`] waits for it.
    pub fn long_press_at(
        &mut self,
        selector: &str,
        at: nsh_core::geometry::Point<nsh_core::prelude::Points>,
    ) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_long_press_target(selector)?;
        self.input("long_press_at", |inner| inner.long_press_at(selector, at))
    }

    /// Scrolls the view `selector` names by `distance` once it is mounted.
    pub fn scroll(
        &mut self,
        selector: &str,
        distance: nsh_core::prelude::Points,
    ) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_view_target(selector)?;
        self.input("scroll", |inner| inner.scroll(selector, distance))
    }

    /// Turns the mouse wheel over the view `selector` names by `delta` once
    /// it is mounted.
    pub fn wheel(
        &mut self,
        selector: &str,
        delta: nsh_core::geometry::Point<nsh_core::prelude::Points>,
    ) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_view_target(selector)?;
        self.input("wheel", |inner| inner.wheel(selector, delta))
    }

    /// Hovers the view `selector` names once it is mounted.
    pub fn hover(&mut self, selector: &str) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_view_target(selector)?;
        self.input("hover", |inner| inner.hover(selector))
    }

    /// Right-clicks the view `selector` names once it is mounted.
    pub fn right_click(&mut self, selector: &str) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_view_target(selector)?;
        self.input("right_click", |inner| inner.right_click(selector))
    }

    /// Drops files on the view `selector` names once it is mounted.
    pub fn drop_files(&mut self, selector: &str, uris: Vec<String>) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_view_target(selector)?;
        self.input("drop_files", |inner| inner.drop_files(selector, uris))
    }

    /// Drops text on the view `selector` names once it is mounted.
    pub fn drop_text(&mut self, selector: &str, text: &str, html: &str) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_view_target(selector)?;
        self.input("drop_text", |inner| inner.drop_text(selector, text, html))
    }

    /// Moves the sheet `selector` names to `detent` once it is mounted.
    pub fn set_sheet_detent(
        &mut self,
        selector: &str,
        detent: nsh_core::SheetDetent,
    ) -> Result<(), String> {
        self.ready_for_input()?;
        self.wait_for_view_target(selector)?;
        self.input("set_sheet_detent", |inner| {
            inner.set_sheet_detent(selector, detent)
        })
    }

    pub fn press_key(&mut self, key: &str) -> Result<(), String> {
        self.ready_for_input()?;
        self.input("press_key", |inner| inner.press_key(key))
    }

    pub fn back(&mut self) -> Result<(), String> {
        self.ready_for_input()?;
        self.input("back", |inner| inner.back())
    }

    /// Process-wide `nsh-extra` registry shared across `Headless` instances in
    /// the same process so overlapping roots (e.g. cold-start restart tests) do
    /// not deadlock on `FakeShare`'s `FAKES_IN_USE` condvar.
    fn extra_registry() -> nsh_core::element::Registry {
        static EXTRA: std::sync::LazyLock<nsh_core::element::Registry> =
            std::sync::LazyLock::new(nsh_extra::registry);
        EXTRA.clone()
    }

    /// Starts the headless application runner with `config`.
    pub fn start(config: EngineConfig) -> std::io::Result<Self> {
        Self::start_with_text_engine(config, || nsh_core::ApproxTextEngine)
    }

    /// Starts the headless runner with a paused manual clock so app time moves
    /// only when the test asks (`run_for`, `run_until`, `fast_forward`, or
    /// timed gestures).
    ///
    /// If `config.clock` is not already manual, installs
    /// `Clock::manual(SystemTime::now())`. Caller-supplied manual clocks must
    /// not be frame-driven (`with_frames()`), because `pause_clock` rejects
    /// frame-driven clocks.
    pub fn start_controlled(config: EngineConfig) -> std::io::Result<Self> {
        Self::start_controlled_with_text_engine(config, || nsh_core::ApproxTextEngine)
    }

    /// Starts the headless runner with a custom text engine and a paused
    /// manual clock.
    ///
    /// Caller-supplied manual clocks must not use `with_frames()`, because
    /// `pause_clock` rejects frame-driven clocks.
    pub fn start_controlled_with_text_engine<M, F>(
        mut config: EngineConfig,
        factory: F,
    ) -> std::io::Result<Self>
    where
        M: TextEngine + 'static,
        F: FnOnce() -> M + Send + 'static,
    {
        if !config.clock.is_manual() {
            config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::now());
        }
        let mut app = Self::launch(config, factory, true)?;
        app.pause_clock().map_err(std::io::Error::other)?;
        Ok(app)
    }

    /// Starts the headless runner using a custom text engine.
    pub fn start_with_text_engine<M, F>(config: EngineConfig, factory: F) -> std::io::Result<Self>
    where
        M: TextEngine + 'static,
        F: FnOnce() -> M + Send + 'static,
    {
        Self::launch(config, factory, false)
    }

    fn launch<M, F>(mut config: EngineConfig, factory: F, controlled: bool) -> std::io::Result<Self>
    where
        M: TextEngine + 'static,
        F: FnOnce() -> M + Send + 'static,
    {
        let audit = audit::Audit::open(controlled)?;
        // The work-ledger recorder is report-only: one that cannot open
        // says why and stays off, and the app starts as usual.
        let tokens = audit::Tokens::open().unwrap_or_else(|err| {
            eprintln!("failed to open the work ledger record, recording nothing: {err}");
            None
        });
        config.ui_sets.push(Self::extra_registry());
        let (panics, recorder) = PanicGuard::new();
        match nsh_testing::Headless::start_with_text_engine(config, move || {
            recorder.register_current_thread();
            factory()
        }) {
            Ok(mut inner) => {
                let opening: Arc<Mutex<Vec<MountBatch>>> = Arc::default();
                let kept = opening.clone();
                inner.observe(move |step, batch| {
                    if step == "open" {
                        kept.lock().unwrap().push(MountBatch {
                            items: batch.items.clone(),
                        });
                    }
                });
                Ok(Self {
                    audit,
                    tokens,
                    inner,
                    ready_for_input: false,
                    picker: None,
                    clock_paused: false,
                    panics,
                    opening,
                })
            }
            Err(err) => {
                let _ = panics.into_panics();
                Err(err)
            }
        }
    }

    /// Calls `observer` with each batch applied from now on and the step it
    /// came in, as [`nsh_testing::Headless::observe`] (one observer: a later
    /// call replaces it).
    ///
    /// An observer set before anything more is applied (a launch's setup
    /// hook) also sees the batches the app's start applied: pausing a
    /// controlled start's clock applies what the engine sent by then, which
    /// on a slow runner is the first frame, so a recorder set up after
    /// [`Headless::start_controlled`] would miss what mounted in it (#792).
    pub fn observe(&mut self, mut observer: impl FnMut(&str, &MountBatch) + Send + 'static) {
        let opening = std::mem::take(&mut *self.opening.lock().unwrap());
        if self.inner.applied() == opening.len() as u64 {
            for batch in &opening {
                observer("open", batch);
            }
        }
        self.inner.observe(observer);
    }

    /// Drains panics caught on this engine thread so far while continuing to
    /// watch it for later panics (including during shutdown).
    pub fn take_panics(&mut self) -> Vec<String> {
        self.panics.take_panics()
    }

    /// Shuts down the engine and returns all panics caught on its thread
    /// without asserting.
    pub fn into_panics(self) -> Vec<String> {
        let Self { inner, panics, .. } = self;
        drop(inner);
        panics.into_panics()
    }

    /// Pauses a manual clock so waits and settling do not advance app time.
    pub fn pause_clock(&mut self) -> Result<(), String> {
        self.inner.pause_clock()?;
        self.clock_paused = true;
        Ok(())
    }

    /// Resumes a paused manual clock.
    pub fn resume_clock(&mut self) -> Result<(), String> {
        self.inner.resume_clock()?;
        self.clock_paused = false;
        Ok(())
    }

    /// Runs `f` with a manual clock paused, restoring its earlier paused state
    /// on every return path (errors included).
    fn with_paused_clock<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        let should_pause = self.clock().is_manual() && !self.clock_paused;
        if should_pause {
            self.pause_clock()?;
        }
        let result = f(self);
        if should_pause {
            let resume = self.resume_clock();
            return result.and_then(|value| resume.map(|()| value));
        }
        result
    }

    /// The user picks the files `handler` returns whenever the app asks
    /// (`Picker.pickFiles`), as [`nsh_testing::Headless::on_pick`]. A step
    /// answers only a pick asked for before it settles, and the app asks from
    /// a task that may run later; the waits below answer such a late pick.
    pub fn on_pick(&mut self, handler: impl FnMut(&Pick) -> Vec<PickedFile> + Send + 'static) {
        let picker = Arc::new(Picker {
            handler: Mutex::new(Box::new(handler)),
            // Picks asked for before this one were answered already.
            answered: AtomicUsize::new(self.inner.picks().len()),
            last_answer_names: Mutex::new(Vec::new()),
            last_answer_error: Mutex::new(None),
        });
        let steps = picker.clone();
        self.inner.on_pick(move |pick| steps.answer(pick));
        self.picker = Some(picker);
    }

    /// Waits up to `timeout` for `done`, answering every pick the app asks
    /// for meanwhile ([`Headless::on_pick`]). The time left: the caller's own
    /// wait then checks `done` (and reports it) as it would have.
    fn answering_picks(
        &mut self,
        timeout: Duration,
        done: impl Fn(&Screen) -> bool,
    ) -> Result<Duration, String> {
        let Some(picker) = self.picker.clone() else {
            return Ok(timeout);
        };
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let waited = self
                .inner
                .wait_until("a pick or the condition", left, |screen| {
                    picker.pending(screen) || done(screen)
                });
            if waited.is_err() || !picker.pending(self.inner.screen()) {
                return Ok(deadline.saturating_duration_since(Instant::now()));
            }
            let Some(pick) = self.inner.pending_pick() else {
                return Ok(deadline.saturating_duration_since(Instant::now()));
            };
            let files = picker.answer(&pick);
            if let Err(err) = self.inner.answer_pick(files) {
                picker.record_answer_error(&err);
                return Err(format!("answering pending pick failed: {err}"));
            }
            picker.clear_answer_error();
        }
    }

    /// Checks whether the screen currently displays an exact plain text string.
    ///
    /// Rejects selector prefixes (`id:`, `text:`, `role:`, `label:`, `view:`)
    /// because [`nsh_testing::Headless::shows`] compares plain text; passing a
    /// selector always returns `false`. Use `app.screen().matches(selector).unwrap()`
    /// for selectors.
    #[track_caller]
    pub fn shows(&self, text: &str) -> bool {
        assert!(
            !["id:", "text:", "role:", "label:", "view:"]
                .iter()
                .any(|p| text.starts_with(p)),
            "`shows` compares plain text; use `screen().matches({text:?})`"
        );
        self.inner.shows(text)
    }

    /// Replaces the remaining-budget timeout reported by `nsh_testing` after
    /// [`Self::answering_picks`] consumed part or all of `full` with the full
    /// wait timeout so timeout errors never report `0 ms`.
    fn rewrite_wait_timeout(err: String, reported: Duration, full: Duration) -> String {
        if reported == full {
            return err;
        }
        let from = format!(" never happened in {} ms", reported.as_millis());
        let to = format!(" never happened in {} ms", full.as_millis());
        err.replacen(&from, &to, 1)
    }

    /// The step `waitFor(<selector>)`: applies batches until a view on
    /// screen matches `selector`, waiting scaled [`nsh_testing::WAIT`] at most.
    #[track_caller]
    pub fn wait_for(&mut self, selector: &str) -> Result<(), String> {
        self.wait_for_within(selector, nsh_testing::WAIT)
    }

    /// Returns whether `selector` explicitly targets `id:startup-splash`
    /// (alone or as a compound segment).
    fn targets_startup_splash(selector: &str) -> bool {
        selector
            .split(">>")
            .any(|segment| segment.trim() == "id:startup-splash")
    }

    /// [`Headless::wait_for`], waiting scaled `timeout` at most.
    ///
    /// On a controlled clock, the first wait for a non-splash selector runs
    /// [`Headless::ready_for_input`] first to clear the startup splash before
    /// `timeout` begins.
    #[track_caller]
    pub fn wait_for_within(&mut self, selector: &str, timeout: Duration) -> Result<(), String> {
        let result = self.wait_for_within_steps(selector, timeout);
        self.with_failure_context(result)
    }

    #[track_caller]
    fn wait_for_within_steps(&mut self, selector: &str, timeout: Duration) -> Result<(), String> {
        if !Self::targets_startup_splash(selector) {
            self.ensure_ready_for_controlled_wait()?;
        }
        if let Some(audit) = &mut self.audit {
            audit.wait(self.inner.screen(), selector);
        }
        let held = self.clock_paused;
        let app_start = self.clock().now();
        let timeout = scaled_duration(timeout);
        let left = self
            .answering_picks(timeout, |screen| screen.matches(selector).unwrap_or(true))
            .map_err(|err| self.enrich_wait_error(err, app_start))?;
        let result = self
            .inner
            .wait_for_within(selector, left)
            .map_err(|err| Self::rewrite_wait_timeout(err, left, timeout))
            .map_err(|err| self.enrich_wait_error(err, app_start));
        if result.is_ok() {
            self.check_wait_clock(app_start)?;
        }
        self.explain_frozen_clock(result, held)
    }

    /// The step `waitFor(<selector>, gone)`: applies batches until no view
    /// on screen matches `selector`, waiting scaled `timeout` at most.
    pub fn wait_for_gone(&mut self, selector: &str, timeout: Duration) -> Result<(), String> {
        let result = self.wait_for_gone_steps(selector, timeout);
        self.with_failure_context(result)
    }

    fn wait_for_gone_steps(&mut self, selector: &str, timeout: Duration) -> Result<(), String> {
        if let Some(audit) = &mut self.audit {
            audit.clear();
        }
        self.ensure_ready_for_controlled_wait()?;
        let app_start = self.clock().now();
        let held = self.clock_paused;
        let result = self.wait_for_gone_raw(selector, timeout);
        if result.is_ok() {
            self.check_wait_clock(app_start)?;
        }
        self.explain_frozen_clock(result, held)
    }

    fn wait_for_gone_raw(&mut self, selector: &str, timeout: Duration) -> Result<(), String> {
        let app_start = self.clock().now();
        let timeout = scaled_duration(timeout);
        let left = self
            .answering_picks(timeout, |screen| !screen.matches(selector).unwrap_or(false))
            .map_err(|err| self.enrich_wait_error(err, app_start))?;
        self.inner
            .wait_for_gone(selector, left)
            .map_err(|err| Self::rewrite_wait_timeout(err, left, timeout))
            .map_err(|err| self.enrich_wait_error(err, app_start))
    }

    /// Answers any file pick the app has asked for and nobody answered yet,
    /// while the manual clock is paused and bounded by `deadline`.
    fn answer_pending_picks(&mut self, deadline: Instant) -> Result<(), String> {
        let Some(picker) = self.picker.clone() else {
            return Ok(());
        };
        while Instant::now() < deadline && picker.pending(self.inner.screen()) {
            let Some(pick) = self.inner.pending_pick() else {
                return Err("a pending pick disappeared before it could be answered".into());
            };
            let files = picker.answer(&pick);
            if let Err(err) = self.inner.answer_pick(files) {
                picker.record_answer_error(&err);
                return Err(err);
            }
            picker.clear_answer_error();
        }
        Ok(())
    }

    /// Applies batches until `done` holds for the screen, scaled `timeout` at most.
    ///
    /// On a controlled clock ([`Headless::start_controlled`]), waits in real
    /// time without advancing app time. On an unpaused manual clock, moves the
    /// clock as [`Headless::wait_for`] does.
    pub fn wait_until(
        &mut self,
        what: &str,
        timeout: Duration,
        done: impl Fn(&Screen) -> bool,
    ) -> Result<(), String> {
        let result = self.wait_until_steps(what, timeout, done);
        self.with_failure_context(result)
    }

    fn wait_until_steps(
        &mut self,
        what: &str,
        timeout: Duration,
        done: impl Fn(&Screen) -> bool,
    ) -> Result<(), String> {
        if let Some(audit) = &mut self.audit {
            audit.clear();
        }
        self.ensure_ready_for_controlled_wait()?;
        let app_start = self.clock().now();
        let held = self.clock_paused;
        let result = self.wait_until_raw(what, timeout, done);
        if result.is_ok() {
            self.check_wait_clock(app_start)?;
        }
        self.explain_frozen_clock(result, held)
    }

    fn wait_until_raw(
        &mut self,
        what: &str,
        timeout: Duration,
        done: impl Fn(&Screen) -> bool,
    ) -> Result<(), String> {
        let app_start = self.clock().now();
        let timeout = scaled_duration(timeout);
        let left = self
            .answering_picks(timeout, &done)
            .map_err(|err| self.enrich_wait_error(err, app_start))?;
        self.inner
            .wait_until(what, left, done)
            .map_err(|err| Self::rewrite_wait_timeout(err, left, timeout))
            .map_err(|err| self.enrich_wait_error(err, app_start))
    }

    /// Moves a manual clock forward step by step (up to `max_app_time`) until
    /// `done` holds, looking in real time before each step so background work
    /// (such as an import's progress loop) is not outrun.
    ///
    /// On a system clock, polls in real time (at least every 50 ms) up to
    /// scaled `max_app_time`.
    pub fn run_until(
        &mut self,
        what: &str,
        max_app_time: Duration,
        done: impl Fn(&Screen) -> bool,
    ) -> Result<(), String> {
        let result = self.run_until_steps(what, max_app_time, done);
        self.with_failure_context(result)
    }

    fn run_until_steps(
        &mut self,
        what: &str,
        max_app_time: Duration,
        done: impl Fn(&Screen) -> bool,
    ) -> Result<(), String> {
        if let Some(audit) = &mut self.audit {
            audit.clear();
        }
        if !self.clock().is_manual() {
            let app_start = self.clock().now();
            let scaled = scaled_duration(max_app_time);
            let deadline = Instant::now() + scaled;
            let result = loop {
                if let Err(err) = self.answer_pending_picks(deadline) {
                    break Err(err);
                }
                if done(self.screen()) {
                    break Ok(());
                }
                if Instant::now() >= deadline {
                    break Err(format!(
                        "{what} never happened in {} ms",
                        scaled.as_millis()
                    ));
                }
                let left = deadline.saturating_duration_since(Instant::now());
                let slice = left.min(Duration::from_millis(50));
                let picker = self.picker.clone();
                match self.inner.wait_until(what, slice, |screen| {
                    done(screen) || picker.as_ref().is_some_and(|p| p.pending(screen))
                }) {
                    Ok(()) => {
                        if done(self.screen()) {
                            break Ok(());
                        }
                    }
                    Err(err) if err.contains(" never happened in ") => {
                        if done(self.screen()) {
                            break Ok(());
                        }
                    }
                    Err(err) => {
                        if err.contains("the app left") && done(self.screen()) {
                            break Ok(());
                        }
                        break Err(err);
                    }
                }
            };
            return result.map_err(|err| self.enrich_wait_error(err, app_start));
        }
        self.run_until_raw(what, max_app_time, done)
    }

    /// Drives app time until the wall-clock moment `at_unix_ms` (see
    /// [`Headless::fast_forward_to`]) has passed **and** `done` holds, at most
    /// the time left to it and one [`PROGRESS_FRAME`] more. Use it when what
    /// the test awaits is an app timer set for that moment: such a timer is
    /// armed in the app's instants and can come due a fraction of a
    /// millisecond after the moment's wall-clock reading, so a jump or a step
    /// that ends exactly on it stops short with the timer due but never run
    /// (category 3).
    ///
    /// Guarantee: when this returns `Ok`, `clock().unix_ms() >= at_unix_ms`
    /// and `done` held on the screen at that point; it never returns before
    /// the moment, whatever `done` says. A moment already past leaves one
    /// frame of app time for `done`. On a system clock the same limit is
    /// real time, scaled as [`Headless::run_until`] scales it. Errors as
    /// `run_until` does.
    pub fn run_until_past(
        &mut self,
        at_unix_ms: f64,
        what: &str,
        done: impl Fn(&Screen) -> bool,
    ) -> Result<(), String> {
        let result = self.run_until_past_steps(at_unix_ms, what, done);
        self.with_failure_context(result)
    }

    fn run_until_past_steps(
        &mut self,
        at_unix_ms: f64,
        what: &str,
        done: impl Fn(&Screen) -> bool,
    ) -> Result<(), String> {
        if !at_unix_ms.is_finite() {
            return Err(format!(
                "run_until_past({at_unix_ms}): not a finite time ({what})"
            ));
        }
        let clock = self.clock().clone();
        let left_ms = (at_unix_ms - clock.unix_ms()).max(0.0);
        let limit = Duration::from_nanos((left_ms * 1e6).ceil() as u64) + PROGRESS_FRAME;
        self.run_until(what, limit, |screen| {
            clock.unix_ms() >= at_unix_ms && done(screen)
        })
    }

    fn run_until_raw(
        &mut self,
        what: &str,
        max_app_time: Duration,
        done: impl Fn(&Screen) -> bool,
    ) -> Result<(), String> {
        let app_start = self.clock().now();
        let step = PROGRESS_FRAME;
        let result = self.with_paused_clock(|app| {
            let mut advanced = Duration::ZERO;
            loop {
                app.inner.fast_forward(Duration::ZERO)?;
                app.answer_pending_picks(Instant::now() + scaled_duration(step))?;
                if done(app.screen()) {
                    return Ok(());
                }
                if advanced >= max_app_time {
                    return Err(format!(
                        "{what} never happened in {} ms of app time",
                        max_app_time.as_millis()
                    ));
                }
                let look = scaled_duration(step.min(max_app_time - advanced));
                let look_deadline = Instant::now() + look;
                loop {
                    app.inner.fast_forward(Duration::ZERO)?;
                    app.answer_pending_picks(look_deadline)?;
                    if done(app.screen()) {
                        return Ok(());
                    }
                    let Some(left) = look_deadline.checked_duration_since(Instant::now()) else {
                        break;
                    };
                    let slice = left.min(Duration::from_millis(50));
                    let picker = app.picker.clone();
                    match app.inner.wait_until(what, slice, |screen| {
                        done(screen) || picker.as_ref().is_some_and(|p| p.pending(screen))
                    }) {
                        Ok(()) => {
                            if done(app.screen()) {
                                return Ok(());
                            }
                        }
                        Err(err) if err.contains(" never happened in ") => {
                            if done(app.screen()) {
                                return Ok(());
                            }
                        }
                        Err(err) => {
                            if err.contains("the app left") && done(app.screen()) {
                                return Ok(());
                            }
                            return Err(err);
                        }
                    }
                }
                let delta = step.min(max_app_time - advanced);
                app.inner.run_for(delta)?;
                advanced += delta;
                if app.inner.screen().sent(&nsh_core::Command::ExitApp) && !done(app.screen()) {
                    return Err(format!("{what} never happened: app exited"));
                }
            }
        });
        result.map_err(|err| self.enrich_wait_error(err, app_start))
    }

    /// Waits until `done`, which reads state outside the screen (a database
    /// row, a mock server's requests, a native fake), scaled `timeout` at
    /// most; the app runs meanwhile. Unlike [`Headless::wait_until`], which
    /// looks again only when the app sends a batch (so an idle screen would
    /// wait out the whole timeout), this looks again at least every 50 ms.
    ///
    /// On a manual clock, the clock stays fixed so real-thread latency cannot
    /// push app timers (such as the play bar's auto-hide) ahead of the awaited
    /// work. Use [`Headless::run_until`] or [`nsh_testing::Headless::run_for`] when the
    /// awaited event itself requires an app timer to fire.
    pub fn wait_outside(
        &mut self,
        what: &str,
        timeout: Duration,
        done: impl FnMut() -> bool,
    ) -> Result<(), String> {
        let result = self.wait_outside_steps(what, timeout, done);
        self.with_failure_context(result)
    }

    fn wait_outside_steps(
        &mut self,
        what: &str,
        timeout: Duration,
        done: impl FnMut() -> bool,
    ) -> Result<(), String> {
        if let Some(audit) = &mut self.audit {
            audit.clear();
        }
        self.ensure_ready_for_controlled_wait()?;
        let app_start = self.clock().now();
        let scaled = scaled_duration(timeout);
        let deadline = Instant::now() + scaled;
        let done = std::cell::RefCell::new(done);
        let result = self.with_paused_clock(|app| {
            loop {
                if app.clock().is_manual() {
                    app.inner.fast_forward(Duration::ZERO)?;
                }
                app.answer_pending_picks(deadline)?;
                if (done.borrow_mut())() {
                    return Ok(());
                }
                if Instant::now() >= deadline {
                    return Err(format!(
                        "{what} never happened in {} ms",
                        scaled.as_millis()
                    ));
                }
                let left = deadline.saturating_duration_since(Instant::now());
                let slice = left.min(Duration::from_millis(50));
                let picker = app.picker.clone();
                match app.inner.wait_until(what, slice, |screen| {
                    picker.as_ref().is_some_and(|p| p.pending(screen)) || (done.borrow_mut())()
                }) {
                    Ok(()) => {
                        if (done.borrow_mut())() {
                            return Ok(());
                        }
                    }
                    Err(err) if err.contains(" never happened in ") => {
                        if (done.borrow_mut())() {
                            return Ok(());
                        }
                        if Instant::now() >= deadline {
                            return Err(format!(
                                "{what} never happened in {} ms",
                                scaled.as_millis()
                            ));
                        }
                    }
                    Err(err) => {
                        if err.contains("the app left") && (done.borrow_mut())() {
                            return Ok(());
                        }
                        return Err(err);
                    }
                }
            }
        });
        let result = result.map_err(|err| self.enrich_wait_error(err, app_start));
        // A manual clock stood still for the whole wait.
        if result.is_ok() {
            self.check_wait_clock(app_start)?;
        }
        self.explain_frozen_clock(result, true)
    }

    /// Waits for an import's result at the pace of real time.
    pub fn wait_for_import(&mut self, selector: &str) -> Result<(), String> {
        let result = self.wait_for_import_steps(selector);
        self.with_failure_context(result)
    }

    fn wait_for_import_steps(&mut self, selector: &str) -> Result<(), String> {
        self.ensure_ready_for_controlled_wait()?;
        let _ = self.screen().matches(selector)?;
        if !self.clock().is_manual() {
            return self.wait_for_within(selector, IMPORT);
        }
        self.run_until(selector, IMPORT, |screen| screen.matches(selector).unwrap())
    }
}

impl Deref for Headless {
    type Target = nsh_testing::Headless;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for Headless {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}
