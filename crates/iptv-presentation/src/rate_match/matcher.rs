//! The matcher: when a stream's display mode is requested, held,
//! tried, reverted and released. Timed by the caller's monotonic clock
//! ([`Matcher::deadline`], [`Matcher::tick`]); every input may come at any
//! time and stale ones (another source's token, an old request's answer)
//! do nothing.

use std::collections::{BTreeMap, BTreeSet};

use super::memory::Memory;
use super::rate::{Choice, Display, Hdr, Mode, ModeKey, Rate, SetupMode, choose_preferred};

/// Full-screen time on a channel before its mode is requested (ms).
pub const DWELL_MS: u64 = 7_000;
/// The notice before a switch: the last part of the dwell (ms).
pub const NOTICE_MS: u64 = 2_000;
/// How long a changed measured rate must hold before a new request (ms).
pub const RATE_HOLD_MS: u64 = 10_000;
/// Back within this long after a switch reverts it (ms).
pub const BACK_MS: u64 = 10_000;
/// The trial prompt's countdown before the accessibility timeouts (ms).
pub const TRIAL_MS: u64 = 15_000;
/// Each step of a request or a revert must be done within this (ms).
pub const STEP_MS: u64 = 5_000;
/// The self-check looks at windows from this long after the mode is
/// confirmed (ms).
pub const CHECK_AFTER_MS: u64 = 10_000;
/// The mode is released this long after the main player has no source (ms).
pub const NO_SOURCE_MS: u64 = 10_000;
/// Display events this soon after a request are taken for the switch's
/// own hotplug: they neither drop remembered modes nor end a trial (ms).
pub const HOTPLUG_MS: u64 = 5_000;
/// Back in the app, how long the display report before it stands for the
/// system's consent, unless the host reports again sooner (ms). The host
/// reads the preference again when the window regains the focus and
/// reports it only if it changed: a Never set meanwhile arrives in this
/// time, before the kept mode is asked for again.
pub const CONSENT_MS: u64 = 1_000;
/// The self-check fails below this share of the expected rate.
const CHECK_SHARE: f64 = 0.9;
/// Limit disruptive mode changes to the first choice and one alternative
/// for each target on this channel.
const MODE_LIMIT: usize = 2;

/// The main player's source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// The open's token: stream-scoped facts name it.
    pub token: u64,
    /// The channel's identity (its key), for a canceled notice.
    pub channel: String,
    /// The caller enables matching for this source, including
    /// catch-up and on-demand video.
    pub eligible: bool,
    /// The picture's height in lines, once the player reports its size.
    pub height: Option<u32>,
}

/// Where the main player is shown and what is over it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scene {
    /// Surface 0 shows its source full screen (with or without an
    /// overlay on top); not the guide's preview.
    pub full_screen: bool,
    /// Multiview is open: it keeps a mode and starts nothing.
    pub multiview: bool,
    /// An interactive overlay or another prompt has the focus: the notice
    /// waits (Back closes the overlay first).
    pub focused_overlay: bool,
    /// The app's window is in the foreground.
    pub foreground: bool,
}

/// One `pacing` window of a source, as far as the matcher reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pacing {
    pub token: u64,
    /// The meter's exact rate; never a declared one.
    pub measured: Option<f64>,
    pub hdr: Hdr,
    pub speed: f64,
    /// No buffering, pause, seek or other speed in the window.
    pub clean: bool,
    /// Frames released to the surface per second.
    pub rendered: f64,
    /// Frames the codec reported presented per second, where trusted.
    pub presented: Option<f64>,
    /// Fraction of trusted codec intervals outside the measured cadence.
    pub uneven_share: Option<f64>,
}

/// The host's answer to a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ack {
    Applied,
    Pending,
    /// Refused at once (no such mode, not a TV).
    Rejected,
}

/// The viewer's answer to the trial prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Keep,
    Revert,
}

/// What the app asks the host for: the `displayMode` prop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Request {
    /// The mode's id; `None`: the system's own choice.
    pub mode: Option<u32>,
    /// Higher for each new request, the same mode asked again included.
    pub serial: u64,
}

/// The trial prompt, while one is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Prompt {
    /// The request it asks about: an answer names it, and an answer for
    /// another request (a late press, a stale callback) is no answer.
    pub serial: u64,
    /// When an unanswered prompt reverts (the matcher's clock).
    pub ends_at: u64,
    /// The mode's refresh rate (Hz) and height (lines), to name it.
    pub hz: f64,
    pub lines: u32,
}

/// The matcher's state, as the transition table names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Off, or nothing that could be matched plays.
    Idle,
    /// The system says Never: nothing is requested.
    Blocked,
    /// An eligible source plays; its exact rate or HDR type is not known yet,
    /// or its mode needs no switch.
    Measuring,
    /// A switch is due once the channel has been full screen long enough.
    Dwelling,
    /// The notice before the switch shows.
    Notifying,
    /// The mode is requested and not yet active.
    Requesting,
    /// The mode is active; the self-check waits for its windows.
    Confirming,
    /// The mode is active for the first time on this display: the prompt
    /// asks whether to keep it.
    Trial,
    /// The mode is held.
    Matched,
    /// Going back to where the window was.
    Reverting,
    /// The eligible modes or this tune's attempts have run out.
    Failed,
}

/// Something worth a log line.
#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    Requested {
        mode: u32,
        width: u32,
        height: u32,
        hz: f64,
        near: bool,
        trial: bool,
    },
    Rechecked {
        mode: u32,
    },
    Confirmed {
        mode: u32,
    },
    Kept {
        mode: u32,
    },
    Reverting {
        to: u32,
        why: Revert,
    },
    Released,
    Failed {
        mode: u32,
        why: Failure,
    },
    Canceled,
    SelfCheck {
        outcome: Check,
        measured: f64,
    },
    Forgot,
}

/// Why a switch is reverted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Revert {
    /// The viewer asked: Back after the switch, or Revert in the prompt.
    Explicit,
    /// The prompt went unanswered.
    Unanswered,
    /// The self-check saw frames lost.
    SelfCheck,
}

/// What the self-check concluded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Passed,
    Failed,
    /// No presented count (before Android 14), or a deficit the codec
    /// reported before the switch already: nothing is concluded, and the
    /// mode is kept. Rendered frames alone cannot tell a mode the TV
    /// really shows from one it reports and does not.
    Inconclusive,
}

/// Why a display mode failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    NotActive,
    Rejected,
    SelfCheck,
}

/// The self-check of a confirmed mode.
#[derive(Clone, Copy, Debug)]
struct SelfCheck {
    /// Windows received from then on are fresh.
    from: u64,
    /// The display's rate when the mode was confirmed.
    display: Option<Rate>,
    /// Consecutive fresh clean windows that presented too few frames.
    bad: u8,
}

/// Consecutive clean windows with too few or uneven presentations before the
/// self-check fails: one dip is not a loss.
const BAD_WINDOWS: u8 = 2;

/// Android normally reports every five seconds. Discard duplicates and
/// runs that skip a reporting interval.
const MIN_WINDOW_MS: u64 = 2_000;
const MAX_GAP_MS: u64 = 10_000;

/// Evidence against the current output, pending the usual switch notice.
#[derive(Clone, Copy, Debug)]
struct Judder {
    mode: ModeKey,
    at: u64,
    confirmed: bool,
}

/// A clean window before a switch, the self-check's baseline.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Window {
    rendered: f64,
    presented: Option<f64>,
    uneven_share: Option<f64>,
}

impl Window {
    /// Only exact output should have even holds. Missing callbacks and
    /// separate fields distort intervals, so require full frame counts.
    fn uneven(self, measured: Rate, display: Option<Rate>) -> bool {
        display.is_some_and(|hz| measured.divides(hz))
            && self
                .presented
                .is_some_and(|fps| (CHECK_SHARE..=1.1).contains(&(fps / measured.hz())))
            && self
                .uneven_share
                .is_some_and(|share| share > 0.5 && share <= 1.0)
    }

    /// The codec reported fewer frames than were rendered already.
    fn presented_deficit(self) -> bool {
        self.presented
            .is_some_and(|presented| presented < CHECK_SHARE * self.rendered)
    }
}

/// The main player's source and how far it got.
#[derive(Clone, Debug)]
struct Session {
    token: u64,
    channel: String,
    eligible: bool,
    /// Tallest rendition seen on this tune. A temporary quality drop
    /// must not keep switching a UHD channel down to HD and back.
    height: Option<u32>,
    measured: Option<Rate>,
    /// When `measured` took its value, and whether it replaced another.
    rate_since: u64,
    rate_changed: bool,
    hdr: Option<Hdr>,
    speed: f64,
    /// Full-screen time banked, and when the running stretch started.
    dwell: u64,
    dwell_from: Option<u64>,
    /// When the notice started, and for which mode.
    notice: Option<(u64, u32)>,
    tried: BTreeMap<Rate, BTreeSet<ModeKey>>,
    last_clean: Option<Window>,
}

impl Session {
    fn dwell(&self, now: u64) -> u64 {
        self.dwell + self.dwell_from.map_or(0, |from| now.saturating_sub(from))
    }

    fn at_speed(&self) -> bool {
        (self.speed - 1.0).abs() < 0.001
    }
}

/// Where a revert returns the window.
#[derive(Clone, Debug)]
enum Prior {
    /// A mode was held before: it is requested again and held as it was.
    Held(Box<Switch>),
    /// None was: the mode active before is requested, then the request is
    /// cleared once it is active.
    Unheld(Mode),
}

/// A mode asked for, or held.
#[derive(Clone, Debug)]
struct Switch {
    mode: Mode,
    /// The stream's target rate.
    target: Rate,
    /// The measured rate when requested, for the self-check.
    measured: Rate,
    trial: bool,
    prior: Prior,
    /// When the switch was requested: Back reverts it until `BACK_MS`
    /// later. `None` for a mode held again by a revert, which Back leaves.
    at: Option<u64>,
    /// The source it was requested for, and its last clean window then.
    token: u64,
    pre: Option<Window>,
    /// Looked for again after the display lost it: confirmed, it keeps
    /// its Back window (no new one opens).
    recovered: bool,
}

#[derive(Clone, Debug)]
enum Hold {
    None,
    Requesting {
        switch: Switch,
        since: u64,
        reasserted: bool,
    },
    Active {
        switch: Switch,
        /// The trial prompt's end, while it is unanswered.
        trial: Option<u64>,
        /// The self-check, while it waits.
        check: Option<SelfCheck>,
    },
    Reverting {
        /// The mode requested.
        to: Mode,
        /// The switch held again once `to` is active; `None`: the request
        /// is cleared then.
        then: Option<Box<Switch>>,
        since: u64,
    },
}

/// The frame-rate matching policy for the main player on one display.
#[derive(Clone, Debug)]
pub struct Matcher {
    enabled: bool,
    display: Option<Display>,
    /// The display's setup remembered modes belong to, and until when
    /// display events are taken for a switch's own.
    setup: Option<(Option<String>, Vec<SetupMode>)>,
    quiet_until: u64,
    memory: Memory,
    /// What the app's file held, until the display it was for is seen.
    stored: Option<Memory>,
    session: Option<Session>,
    /// Since when the main player has had no source.
    no_source: Option<u64>,
    scene: Scene,
    hold: Hold,
    judder: Option<Judder>,
    request: Request,
    /// The system's own mode, before the first request.
    own: Option<Mode>,
    prompt_ms: u64,
    /// How long the notice shows before the request.
    notice_ms: u64,
    /// Channels whose notice was canceled with Back, until restart.
    canceled: BTreeSet<String>,
    /// Targets reverted by the viewer, until restart.
    reverted: BTreeSet<Rate>,
    /// Failed output modes on this display setup, keyed by size and rate.
    failed: BTreeSet<ModeKey>,
    /// The last target kept, and whether the app just came back.
    last_accepted: Option<Rate>,
    returning: bool,
    /// When the app came back, until the display facts are fresh again
    /// (a report since, or [`CONSENT_MS`]).
    returned_at: Option<u64>,
    notes: Vec<Note>,
}

impl Default for Matcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Matcher {
    pub fn new() -> Self {
        Self {
            enabled: false,
            display: None,
            setup: None,
            quiet_until: 0,
            memory: Memory::default(),
            stored: None,
            session: None,
            no_source: None,
            scene: Scene::default(),
            hold: Hold::None,
            judder: None,
            request: Request::default(),
            own: None,
            prompt_ms: TRIAL_MS,
            notice_ms: NOTICE_MS,
            canceled: BTreeSet::new(),
            reverted: BTreeSet::new(),
            failed: BTreeSet::new(),
            last_accepted: None,
            returning: false,
            returned_at: None,
            notes: Vec::new(),
        }
    }

    // ---- What the app reads -------------------------------------------------

    /// The `displayMode` prop.
    pub fn request(&self) -> Request {
        self.request
    }

    /// Whether the notice before a switch shows.
    pub fn notice(&self) -> bool {
        self.allowed()
            && self.session.as_ref().is_some_and(|s| s.notice.is_some())
            && self.may_start()
    }

    /// The trial prompt, while it waits for an answer.
    pub fn prompt(&self) -> Option<Prompt> {
        match &self.hold {
            Hold::Active {
                switch,
                trial: Some(ends_at),
                ..
            } => Some(Prompt {
                serial: self.request.serial,
                ends_at: *ends_at,
                hz: switch.mode.hz,
                lines: switch.mode.height,
            }),
            _ => None,
        }
    }

    /// The remembered modes, to store when [`Self::lasting`].
    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    /// Whether the remembered modes may outlive the app.
    pub fn lasting(&self) -> bool {
        self.display.as_ref().is_some_and(Display::lasting)
            && self.memory.identity == self.display.as_ref().and_then(|d| d.identity.clone())
    }

    /// What happened since the last call, for the log.
    pub fn take_notes(&mut self) -> Vec<Note> {
        std::mem::take(&mut self.notes)
    }

    pub fn phase(&self) -> Phase {
        if !self.enabled {
            return Phase::Idle;
        }
        if self
            .display
            .as_ref()
            .is_some_and(|d| !d.preference.allows())
        {
            return Phase::Blocked;
        }
        match &self.hold {
            Hold::Requesting { .. } => return Phase::Requesting,
            Hold::Reverting { .. } => return Phase::Reverting,
            Hold::Active { trial: Some(_), .. } => return Phase::Trial,
            Hold::Active { check: Some(_), .. } => return Phase::Confirming,
            _ => {}
        }
        let Some(session) = self.session.as_ref().filter(|s| s.eligible) else {
            return if matches!(self.hold, Hold::Active { .. }) {
                Phase::Matched
            } else {
                Phase::Idle
            };
        };
        if session.notice.is_some() && self.may_start() {
            return Phase::Notifying;
        }
        match self.wanted() {
            Some(_) => Phase::Dwelling,
            _ if self.session_failed(session) => Phase::Failed,
            _ if matches!(self.hold, Hold::Active { .. }) => Phase::Matched,
            _ => Phase::Measuring,
        }
    }

    // ---- Inputs ---------------------------------------------------------------

    /// Enabled: offered on this device and switched on. Turning it off
    /// releases the mode and forgets the remembered ones.
    pub fn set_enabled(&mut self, enabled: bool, now: u64) {
        if enabled == self.enabled {
            return;
        }
        self.judder = None;
        self.enabled = enabled;
        if !enabled {
            self.stored = None;
            self.release();
            if !self.memory.is_empty() {
                self.memory.clear();
                self.notes.push(Note::Forgot);
            }
        }
        self.advance(now);
    }

    /// How long the trial prompt waits, stretched by the accessibility
    /// timeouts (at least [`TRIAL_MS`]).
    pub fn set_prompt_ms(&mut self, ms: u64) {
        self.prompt_ms = ms.max(TRIAL_MS);
    }

    /// How long the notice shows before the request, stretched by the
    /// accessibility timeouts (at least [`NOTICE_MS`]): a screen reader's
    /// user hears it and still has time to press Back.
    pub fn set_notice_ms(&mut self, ms: u64) {
        self.notice_ms = ms.max(NOTICE_MS);
    }

    /// The modes the app's file held: used once the display they were
    /// remembered on is seen, and only if it may keep them.
    pub fn restore(&mut self, stored: Memory) {
        self.stored = Some(stored);
        self.adopt_stored();
    }

    /// The display as the host reports it now.
    pub fn set_display(&mut self, display: Option<Display>, now: u64) {
        // A report after a return: the consent is fresh, changed or not.
        let fresh = self.returned_at.take().is_some();
        if display == self.display {
            if fresh {
                self.advance(now);
            }
            return;
        }
        self.judder = None;
        self.display = display;
        self.check_setup(now);
        self.check_held_listed(now);
        if matches!(self.hold, Hold::None)
            && let Some(display) = &self.display
        {
            self.own = Some(display.active.clone());
        }
        self.adopt_stored();
        self.advance(now);
    }

    /// The main player's source: a new token is a new session.
    pub fn set_source(&mut self, source: Option<Source>, now: u64) {
        match source {
            None => {
                if self.session.take().is_some() || self.no_source.is_none() {
                    self.no_source = Some(now);
                }
            }
            Some(source) => {
                self.no_source = None;
                if let Some(session) = self
                    .session
                    .as_mut()
                    .filter(|s| s.token == source.token && s.eligible == source.eligible)
                {
                    // The same open: its picture's size came, or changed.
                    if source.height > session.height {
                        self.judder = None;
                        session.height = source.height;
                        self.advance(now);
                    }
                    return;
                }
                // Reconnecting the same channel retains its dwell and retry limit.
                let (dwell, tried, height) = self
                    .session
                    .as_ref()
                    .filter(|s| s.channel == source.channel && s.eligible == source.eligible)
                    .map(|s| (s.dwell(now), s.tried.clone(), s.height))
                    .unwrap_or_default();
                let eligible = self.dwelling_scene();
                self.session = Some(Session {
                    token: source.token,
                    channel: source.channel,
                    eligible: source.eligible,
                    height: height.max(source.height),
                    measured: None,
                    rate_since: now,
                    rate_changed: false,
                    hdr: None,
                    speed: 1.0,
                    dwell,
                    dwell_from: eligible.then_some(now),
                    notice: None,
                    tried,
                    last_clean: None,
                });
            }
        }
        self.judder = None;
        self.advance(now);
    }

    /// Where the main player is shown and what is over it.
    pub fn set_scene(&mut self, scene: Scene, now: u64) {
        if scene == self.scene {
            return;
        }
        let back = scene.foreground && !self.scene.foreground;
        self.judder = None;
        self.scene = scene;
        let eligible = self.dwelling_scene();
        if let Some(session) = &mut self.session {
            match (session.dwell_from, eligible) {
                (Some(from), false) => {
                    session.dwell += now.saturating_sub(from);
                    session.dwell_from = None;
                }
                (None, true) => session.dwell_from = Some(now),
                _ => {}
            }
        }
        if back {
            self.returning = true;
            self.returned_at = Some(now);
            // A step under way starts again: the window's request applies
            // again only now.
            if let Hold::Requesting { since, .. } | Hold::Reverting { since, .. } = &mut self.hold {
                *since = now;
            }
            // A trial found unanswered on return reverts.
            if self.prompt().is_some() {
                self.unanswered(now);
            }
        }
        self.advance(now);
    }

    /// A `pacing` window; another source's is ignored.
    pub fn pacing(&mut self, pacing: Pacing, now: u64) {
        let Some(session) = self.session.as_mut().filter(|s| s.token == pacing.token) else {
            return;
        };
        // Only a clean window's rate counts: one that overlapped buffering,
        // a pause, a seek or another speed may carry an older measurement.
        if pacing.clean
            && let Some(rate) = pacing.measured.and_then(Rate::from_hz)
            && session.measured != Some(rate)
        {
            session.rate_changed = session.measured.is_some();
            session.measured = Some(rate);
            session.rate_since = now;
        }
        session.speed = pacing.speed;
        let hdr_changed = session.hdr != Some(pacing.hdr);
        session.hdr = Some(pacing.hdr);
        let window = Window {
            rendered: pacing.rendered,
            presented: pacing.presented,
            uneven_share: pacing.uneven_share,
        };
        if !pacing.clean
            && let Hold::Active {
                check: Some(check), ..
            } = &mut self.hold
        {
            // A gap breaks a run of short windows.
            check.bad = 0;
        }
        if pacing.clean {
            // A failed attempt's samples must not become the comparison
            // baseline for its alternate. Wait for stable output.
            if matches!(self.hold, Hold::None | Hold::Active { check: None, .. }) {
                session.last_clean = Some(window);
            }
            self.self_check(pacing.token, window, now);
        }
        if hdr_changed {
            self.judder = None;
            self.recheck_hdr();
        } else {
            self.judder = self.check_spacing(pacing, window, now);
        }
        self.advance(now);
    }

    /// The host's `displayMode` event for request `serial`.
    pub fn acknowledged(&mut self, serial: u64, ack: Ack, active: Option<u32>, now: u64) {
        if serial != self.request.serial {
            return;
        }
        match (ack, &self.hold) {
            (Ack::Rejected, Hold::Requesting { switch, .. }) => {
                let switch = switch.clone();
                self.fail(&switch, Failure::Rejected);
            }
            (Ack::Rejected, Hold::Reverting { .. }) => self.release(),
            // A kept mode the display stopped showing (after a return, the
            // window's vote did not bring it back): looked for again, once
            // more, then failed and released, as a request is. Its rollback
            // stays where it was; no new trial.
            (Ack::Pending, Hold::Active { switch, trial, .. })
                if active != Some(switch.mode.id) =>
            {
                self.judder = None;
                // A trial whose mode was lost is asked about again once it
                // is back (its prompt closes meanwhile: Keep cannot keep a
                // mode not shown); a kept mode is not.
                let switch = Switch {
                    trial: trial.is_some(),
                    recovered: true,
                    ..switch.clone()
                };
                // The host's reading is the newer one: the display facts
                // may not have caught up yet. A mode it names that the
                // facts do not list yet is none of theirs either.
                if let Some(display) = &mut self.display {
                    match active.and_then(|id| display.mode(id).cloned()) {
                        Some(mode) => display.active = mode,
                        None => display.active.id = 0,
                    }
                }
                self.hold = Hold::Requesting {
                    switch,
                    since: now,
                    reasserted: false,
                };
            }
            (Ack::Applied, _) => {
                if let (Some(active), Some(display)) = (active, &mut self.display)
                    && let Some(mode) = display.mode(active).cloned()
                {
                    if display.active.id != mode.id {
                        self.judder = None;
                    }
                    display.active = mode;
                }
            }
            _ => {}
        }
        self.advance(now);
    }

    /// Back in full-screen playback with nothing open over it: `true` when
    /// the matcher used it (the notice is canceled for this channel, or a
    /// switch less than [`BACK_MS`] old is reverted).
    pub fn back(&mut self, now: u64) -> bool {
        if self.notice()
            && let Some(session) = &mut self.session
        {
            // Canceled for the channel: `wanted` asks for nothing more.
            session.notice = None;
            self.canceled.insert(session.channel.clone());
            self.notes.push(Note::Canceled);
            self.advance(now);
            return true;
        }
        let recent = match &self.hold {
            Hold::Requesting { switch, .. } | Hold::Active { switch, .. } => {
                switch.at.is_some_and(|at| now < at.saturating_add(BACK_MS))
            }
            _ => false,
        };
        if recent {
            self.explicit_revert(now);
            self.advance(now);
        }
        recent
    }

    /// The viewer answered the trial prompt for request `serial`
    /// ([`Prompt::serial`]).
    pub fn answer(&mut self, serial: u64, answer: Answer, now: u64) {
        // An answer after the countdown is the countdown's; one for
        // another request answers nothing.
        if self
            .prompt()
            .is_none_or(|p| now >= p.ends_at || p.serial != serial)
        {
            self.advance(now);
            return;
        }
        match answer {
            Answer::Keep => {
                if let Hold::Active { switch, trial, .. } = &mut self.hold {
                    *trial = None;
                    if let Some(key) = switch.mode.key() {
                        self.memory.accept(key);
                    }
                    self.last_accepted = Some(switch.target);
                    self.notes.push(Note::Kept {
                        mode: switch.mode.id,
                    });
                }
            }
            Answer::Revert => self.explicit_revert(now),
        }
        self.advance(now);
    }

    /// The activity is going away: the request is released.
    pub fn destroyed(&mut self, now: u64) {
        self.release();
        self.session = None;
        self.advance(now);
    }

    // ---- Time -----------------------------------------------------------------

    /// When [`Self::tick`] next has something to do.
    pub fn deadline(&self) -> Option<u64> {
        let mut at: Vec<u64> = Vec::new();
        if let Some(since) = self.no_source
            && !matches!(self.hold, Hold::None)
        {
            at.push(since + NO_SOURCE_MS);
        }
        if self.quiet_until > 0 {
            at.push(self.quiet_until);
        }
        if self.returning
            && let Some(back) = self.returned_at
        {
            at.push(back + CONSENT_MS);
        }
        match &self.hold {
            // Away from the app the window shows the system's mode: a step
            // waits for the return.
            Hold::Requesting { since, .. } | Hold::Reverting { since, .. }
                if self.scene.foreground =>
            {
                at.push(since + STEP_MS);
            }
            // Away from the app the prompt waits for the return.
            Hold::Active {
                trial: Some(ends), ..
            } if self.scene.foreground => at.push(*ends),
            _ => {}
        }
        // While the consent is read again nothing else of the session can
        // happen: its deadlines wait.
        let consent_pending = self.returning && self.returned_at.is_some();
        let held =
            |id: u32| matches!(&self.hold, Hold::Active { switch, .. } if switch.mode.id == id);
        if let Some(session) = &self.session
            && !consent_pending
            && self.wanted().is_some_and(|(mode, _)| !held(mode.id))
        {
            if !self.may_start() {
                // A change of the scene or the speed moves it on.
            } else if let Some((from, _)) = session.notice {
                at.push(from + self.notice_ms);
            } else if let Some(from) = session.dwell_from {
                // The notice: the last part of the dwell, and of the hold
                // of a changed rate.
                let banked = session.dwell;
                let mut due = from + (DWELL_MS - NOTICE_MS).saturating_sub(banked);
                if session.rate_changed {
                    due = due.max(session.rate_since + RATE_HOLD_MS - NOTICE_MS);
                }
                at.push(due);
            }
        }
        at.into_iter().min()
    }

    pub fn tick(&mut self, now: u64) {
        if self
            .returned_at
            .is_some_and(|back| now >= back + CONSENT_MS)
        {
            self.returned_at = None;
        }
        if self.quiet_until > 0 && now >= self.quiet_until {
            self.quiet_until = 0;
            self.check_setup(now);
            self.check_held_listed(now);
        }
        self.advance(now);
    }

    // ---- The rules -----------------------------------------------------------

    /// The mode the current session asks for, when it asks for a switch
    /// that may be made.
    fn wanted(&self) -> Option<(Mode, Rate)> {
        let session = self.session.as_ref().filter(|s| s.eligible)?;
        let display = self.display.as_ref()?;
        if !self.enabled || !display.preference.allows() || self.canceled.contains(&session.channel)
        {
            return None;
        }
        let (rate, hdr) = (session.measured?, session.hdr?);
        let tried = session.tried.get(&super::rate::target(rate)?);
        let judder = self.judder.filter(|j| j.confirmed).map(|j| j.mode);
        // Count the original output even when the system chose it. Only
        // one alternative may be tried for a target on this tune.
        let used = tried.map_or(0, BTreeSet::len)
            + usize::from(judder.is_some_and(|key| tried.is_none_or(|m| !m.contains(&key))));
        let usable = |mode: &Mode| {
            mode.key().is_some_and(|key| {
                if judder == Some(key) {
                    return false;
                }
                if mode.id == display.active.id {
                    return true;
                }
                !self.memory.unusable(key)
                    && !self.failed.contains(&key)
                    && (used < MODE_LIMIT || tried.is_some_and(|modes| modes.contains(&key)))
            })
        };
        let choice = choose_preferred(
            rate,
            hdr,
            session.height,
            display,
            self.own.as_ref(),
            usable,
            |key| self.memory.accepted(key),
        );
        match choice {
            Choice::Switch { mode, target, .. } if !self.reverted.contains(&target) => {
                Some((mode, target))
            }
            _ => None,
        }
    }

    fn session_failed(&self, session: &Session) -> bool {
        let (Some(rate), Some(hdr), Some(display)) = (session.measured, session.hdr, &self.display)
        else {
            return false;
        };
        let failed = |mode: &Mode| {
            mode.id == display.active.id || mode.key().is_some_and(|key| self.failed.contains(&key))
        };
        matches!(
            choose_preferred(rate, hdr, session.height, display, self.own.as_ref(), failed, |_| false),
            Choice::Switch { target, .. } if !self.reverted.contains(&target)
        )
    }

    /// Dwell counts: the channel is full screen in the foreground.
    fn dwelling_scene(&self) -> bool {
        self.scene.full_screen && !self.scene.multiview && self.scene.foreground
    }

    /// A switch may start now: full screen, no multiview, no focused
    /// overlay or prompt, at speed 1.0, nothing else in progress.
    fn may_start(&self) -> bool {
        self.dwelling_scene()
            && !self.scene.focused_overlay
            && self.session.as_ref().is_some_and(Session::at_speed)
            && matches!(self.hold, Hold::None | Hold::Active { trial: None, .. })
    }

    /// Matching may act: enabled, a display, and the system allows it.
    fn allowed(&self) -> bool {
        self.enabled && self.display.as_ref().is_some_and(|d| d.preference.allows())
    }

    fn advance(&mut self, now: u64) {
        if !self.allowed() {
            self.release();
            if let Some(session) = &mut self.session {
                session.notice = None;
            }
            return;
        }
        // Released: an ineligible source opens, or no source for a while.
        if self.session.as_ref().is_some_and(|s| !s.eligible)
            || self
                .no_source
                .is_some_and(|since| now >= since + NO_SOURCE_MS)
        {
            self.release();
        }
        // An HD fallback must not pin a later UHD channel (or a higher
        // adaptive rendition) to HD, even when its cadence already fits.
        if let Some(height) = self.session.as_ref().and_then(|s| s.height)
            && let Hold::Requesting { switch, .. } | Hold::Active { switch, .. } = &self.hold
            && height > switch.mode.height
            && self
                .own
                .as_ref()
                .is_some_and(|own| own.height > switch.mode.height)
        {
            self.release();
        }
        self.step_hold(now);
        self.step_session(now);
    }

    fn step_hold(&mut self, now: u64) {
        let active = self.display.as_ref().map(|d| d.active.id);
        match self.hold.clone() {
            Hold::None => {}
            Hold::Requesting {
                switch,
                since,
                reasserted,
            } => {
                if active == Some(switch.mode.id) {
                    self.notes.push(Note::Confirmed {
                        mode: switch.mode.id,
                    });
                    if !switch.trial {
                        self.last_accepted = Some(switch.target);
                    }
                    let display = self.display.as_ref().and_then(|d| d.active.rate());
                    self.hold = Hold::Active {
                        trial: switch.trial.then(|| now + self.prompt_ms),
                        check: Some(SelfCheck {
                            from: now + CHECK_AFTER_MS,
                            display,
                            bad: 0,
                        }),
                        // Back reverts it for 10 s from now, when it shows
                        // (a recovered one keeps the window it had).
                        switch: Switch {
                            at: if switch.recovered {
                                switch.at
                            } else {
                                Some(now)
                            },
                            recovered: false,
                            ..switch
                        },
                    };
                    // The stream may have changed while it was asked for.
                    self.recheck_hdr();
                } else if now >= since + STEP_MS && self.scene.foreground {
                    if reasserted {
                        self.fail(&switch, Failure::NotActive);
                    } else {
                        // Not active after a step: looked at once more.
                        // Asking for the same mode again changes nothing
                        // (Android drops an unchanged window request), so
                        // the request stands and the active mode is read
                        // again for one more step.
                        self.notes.push(Note::Rechecked {
                            mode: switch.mode.id,
                        });
                        self.hold = Hold::Requesting {
                            switch,
                            since: now,
                            reasserted: true,
                        };
                    }
                }
            }
            Hold::Active { trial, .. } => {
                if trial.is_some_and(|ends| now >= ends) && self.scene.foreground {
                    self.unanswered(now);
                }
            }
            Hold::Reverting { to, then, since } => {
                if active == Some(to.id) {
                    match then {
                        // Held before, held again as it was: no trial, no
                        // self-check, no Back.
                        Some(switch) => {
                            self.hold = Hold::Active {
                                switch: Switch {
                                    at: None,
                                    ..*switch
                                },
                                trial: None,
                                check: None,
                            };
                            self.recheck_hdr();
                        }
                        None => self.clear_request(),
                    }
                } else if now >= since + STEP_MS && self.scene.foreground {
                    // Missed: the request is cleared, the trial ends.
                    self.clear_request();
                }
            }
        }
    }

    fn step_session(&mut self, now: u64) {
        if self
            .judder
            .is_some_and(|j| now.saturating_sub(j.at) >= MAX_GAP_MS)
        {
            self.judder = None;
        }
        if let Some(session) = &mut self.session
            && session.rate_changed
            && now >= session.rate_since + RATE_HOLD_MS
        {
            session.rate_changed = false;
        }
        let wanted = self.wanted();
        let may_start = self.may_start();
        let last_accepted = self.last_accepted;
        let Some(session) = self.session.as_mut() else {
            return;
        };
        // Back in the app, the first decision on a measured stream with the
        // consent read again: the target kept last is asked for at once.
        if self.returning && self.returned_at.is_some() {
            session.notice = None;
            return;
        }
        let returning =
            self.returning && may_start && session.measured.is_some() && session.hdr.is_some();
        if returning {
            self.returning = false;
        }
        let Some((mode, target)) = wanted else {
            session.notice = None;
            return;
        };
        if session.rate_changed && now < session.rate_since + RATE_HOLD_MS - NOTICE_MS {
            session.notice = None;
            return;
        }
        if !may_start {
            session.notice = None;
            return;
        }
        // Already held (the window's vote is coming back after a return):
        // nothing to ask for.
        if matches!(&self.hold, Hold::Active { switch, .. } if switch.mode.id == mode.id) {
            session.notice = None;
            return;
        }
        // Back in the app: the target kept last is asked for at once, if
        // this very mode was kept on this setup and the rate is not new.
        let kept_here = mode.key().is_some_and(|key| self.memory.accepted(key));
        if returning && last_accepted == Some(target) && kept_here && !session.rate_changed {
            self.start(mode, target, now);
            return;
        }
        match session.notice {
            Some((from, id)) if id == mode.id => {
                if now >= from + self.notice_ms {
                    self.start(mode, target, now);
                }
            }
            _ => {
                session.notice =
                    (session.dwell(now) >= DWELL_MS - NOTICE_MS).then_some((now, mode.id));
            }
        }
    }

    /// Requests `mode` for the current session.
    fn start(&mut self, mode: Mode, target: Rate, now: u64) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        session.notice = None;
        // Count distinct modes when requested. A reconnect may change the
        // source token before the answer, and an unanswered trial can repeat.
        if let Some(key) = mode.key() {
            session.tried.entry(target).or_default().insert(key);
        }
        let (token, pre, measured) = (session.token, session.last_clean, session.measured);
        // Only mark the active mode failed when actually leaving it.
        // Recovery during the notice or Back must leave it untouched.
        if let Some(judder) = self.judder.take().filter(|j| j.confirmed)
            && let Some(active) = self.display.as_ref().map(|d| d.active.clone())
            && active.key() == Some(judder.mode)
        {
            session.tried.entry(target).or_default().insert(judder.mode);
            self.note_failure(&active, Failure::SelfCheck);
        }
        let prior = match &self.hold {
            Hold::Active { switch, .. } => Prior::Held(Box::new(switch.clone())),
            _ => match self.display.as_ref() {
                Some(display) => Prior::Unheld(display.active.clone()),
                None => return,
            },
        };
        let own = self.own.as_ref().is_some_and(|own| own.id == mode.id);
        let trial = !own && mode.key().is_none_or(|key| !self.memory.accepted(key));
        self.notes.push(Note::Requested {
            mode: mode.id,
            width: mode.width,
            height: mode.height,
            hz: mode.hz,
            near: mode.rate().is_some_and(|rate| !target.divides(rate)),
            trial,
        });
        self.request = Request {
            mode: Some(mode.id),
            serial: self.request.serial + 1,
        };
        self.quiet_until = now + HOTPLUG_MS;
        self.hold = Hold::Requesting {
            switch: Switch {
                measured: measured.unwrap_or(target),
                mode,
                target,
                trial,
                prior,
                at: Some(now),
                token,
                pre,
                recovered: false,
            },
            since: now,
            reasserted: false,
        };
        self.step_hold(now);
    }

    /// The self-check, on a clean window of the switch's own source: two
    /// fresh windows in a row presenting fewer than 0.9 × min(the measured
    /// rate, the display's confirmed rate) frames a second or mostly
    /// uneven intervals fail it. A healthy window passes it.
    fn self_check(&mut self, token: u64, window: Window, now: u64) {
        let Hold::Active {
            switch,
            check: Some(check),
            ..
        } = &mut self.hold
        else {
            return;
        };
        if switch.token != token
            || self.session.as_ref().and_then(|s| s.measured) != Some(switch.measured)
        {
            // Another source or cadence cannot verify the original rate.
            if let Hold::Active { check, .. } = &mut self.hold {
                *check = None;
            }
            return;
        }
        if now < check.from {
            return;
        }
        let measured = switch.measured;
        let expected = check
            .display
            .map_or(measured.hz(), |d| d.hz().min(measured.hz()));
        let uneven = window.uneven(measured, check.display);
        let outcome = match window.presented {
            None => Some(Check::Inconclusive),
            Some(presented) if !uneven && presented >= CHECK_SHARE * expected => {
                Some(Check::Passed)
            }
            // The codec reported fewer presented frames than were rendered
            // before the switch already.
            Some(_) if !uneven && switch.pre.is_some_and(Window::presented_deficit) => {
                Some(Check::Inconclusive)
            }
            Some(_) => {
                check.bad += 1;
                (check.bad >= BAD_WINDOWS).then_some(Check::Failed)
            }
        };
        let Some(outcome) = outcome else {
            return;
        };
        let failed = (outcome == Check::Failed).then(|| switch.mode.clone());
        if let Hold::Active { check, .. } = &mut self.hold {
            *check = None;
        }
        self.notes.push(Note::SelfCheck {
            outcome,
            measured: window.presented.unwrap_or(window.rendered),
        });
        if let Some(mode) = failed {
            self.note_failure(&mode, Failure::SelfCheck);
            self.revert(Revert::SelfCheck, now);
        }
    }

    /// Keep watching an already matching mode or a switch that passed.
    /// Low throughput alone could be a stream problem. Only act on
    /// repeated, trusted spacing evidence at a stable measured rate.
    fn check_spacing(&self, pacing: Pacing, window: Window, now: u64) -> Option<Judder> {
        if !pacing.clean
            || !self.allowed()
            || !self.may_start()
            || self.returning
            || now < self.quiet_until
            || matches!(self.hold, Hold::Active { check: Some(_), .. })
        {
            return None;
        }
        let display = self.display.as_ref()?;
        let active = display.mode(display.active.id)?;
        if matches!(&self.hold, Hold::Active { switch, .. } if switch.mode.id != active.id) {
            return None;
        }
        let mode = active.key()?;
        let measured = Rate::from_hz(pacing.measured?)?;
        let target = super::rate::target(measured)?;
        let session = self.session.as_ref().filter(|s| s.eligible)?;
        if now.saturating_sub(session.rate_since.max(session.dwell_from?)) < CHECK_AFTER_MS
            || !active.shows(pacing.hdr)
            || !window.uneven(measured, Some(mode.rate))
            || self.reverted.contains(&target)
            || self.canceled.contains(&session.channel)
        {
            return None;
        }
        let mut confirmed = false;
        if let Some(prev) = self.judder.filter(|j| j.mode == mode) {
            let elapsed = now.saturating_sub(prev.at);
            if elapsed < MIN_WINDOW_MS {
                return Some(prev);
            }
            confirmed = elapsed < MAX_GAP_MS;
        }
        Some(Judder {
            mode,
            at: now,
            confirmed,
        })
    }

    /// The held mode lacks the stream's new HDR type: it is released.
    fn recheck_hdr(&mut self) {
        let hdr = self.session.as_ref().and_then(|s| s.hdr);
        if let (Hold::Active { switch, .. }, Some(hdr)) = (&self.hold, hdr)
            && hdr != Hdr::Sdr
            && hdr != Hdr::Unknown
            && !switch.mode.shows(hdr)
        {
            self.release();
        }
    }

    /// The display changed: another setup drops the remembered modes and
    /// ends a trial, unless the change is a switch's own.
    fn check_setup(&mut self, now: u64) {
        // A switch's own hotplug can blank the mode list for a moment; it
        // cannot change the sink. Another identity, or no display, counts
        // at once.
        let same_sink = match (&self.display, &self.setup) {
            (Some(display), Some(before)) => display.identity == before.0,
            _ => false,
        };
        if same_sink && now < self.quiet_until {
            return;
        }
        let Some(display) = &self.display else {
            // The display is gone: what it remembered goes with it, and a
            // request for one of its modes ends.
            if self.setup.take().is_some() {
                self.clear_failures();
                if !self.memory.is_empty() {
                    self.notes.push(Note::Forgot);
                }
                self.memory = Memory::new(None);
                self.release();
            }
            return;
        };
        let setup = display.setup();
        match &self.setup {
            Some(before) if *before != setup => {
                self.clear_failures();
                let identity = setup.0.clone();
                self.setup = Some(setup);
                if !self.memory.is_empty() {
                    self.notes.push(Note::Forgot);
                }
                self.memory = Memory::new(identity);
                self.memory.modes = self.setup.as_ref().map(|s| s.1.clone()).unwrap_or_default();
                if matches!(
                    self.hold,
                    Hold::Requesting { .. }
                        | Hold::Active { trial: Some(_), .. }
                        | Hold::Reverting { .. }
                ) {
                    self.release();
                }
                // A held mode as the new table has it: gone, or with other
                // HDR types the stream may need.
                let current = match &self.hold {
                    Hold::Active { switch, .. } => Some(
                        self.display
                            .as_ref()
                            .and_then(|d| d.mode(switch.mode.id).cloned()),
                    ),
                    _ => None,
                };
                match current {
                    Some(None) => self.release(),
                    Some(Some(mode)) => {
                        if let Hold::Active { switch, .. } = &mut self.hold {
                            switch.mode = mode;
                        }
                        self.recheck_hdr();
                    }
                    None => {}
                }
            }
            Some(_) => {}
            None => {
                self.memory.identity = setup.0.clone();
                self.memory.modes = setup.1.clone();
                self.setup = Some(setup);
            }
        }
    }

    /// A held mode whose id the display no longer lists (ids are given out
    /// again when the table is rebuilt) cannot be shown: released. Not
    /// while a switch's own hotplug settles; checked again when it ends.
    fn check_held_listed(&mut self, now: u64) {
        if now < self.quiet_until {
            return;
        }
        if let (Hold::Active { switch, .. } | Hold::Requesting { switch, .. }, Some(display)) =
            (&self.hold, &self.display)
            && display.mode(switch.mode.id).is_none()
        {
            // Released, not failed: the rate may well be shown under the
            // new id, and is asked for again.
            self.release();
        }
    }

    /// Adopts the stored modes when they are this display's and it may
    /// keep them.
    fn adopt_stored(&mut self) {
        let Some(display) = &self.display else {
            return;
        };
        if let Some(stored) = self.stored.take()
            && display.lasting()
            && stored.identity == display.identity
            && self.setup.as_ref().is_some_and(|s| s.1 == stored.modes)
            && self.memory.is_empty()
        {
            self.memory = stored;
        }
    }

    /// The trial prompt went unanswered: reverted, and the source's
    /// dwell starts again, so the same channel asks again after a fresh
    /// dwell, as a trial again, until the mode is unusable (only an
    /// explicit revert stops it for good).
    fn unanswered(&mut self, now: u64) {
        let Hold::Active { switch, .. } = &self.hold else {
            return;
        };
        if let Some(key) = switch.mode.key() {
            self.memory.unanswered(key);
        }
        self.revert(Revert::Unanswered, now);
        // The source on now, whichever opened it: on a return the stream
        // may have reopened under another token.
        let eligible = self.dwelling_scene();
        if let Some(session) = self.session.as_mut() {
            session.dwell = 0;
            session.dwell_from = eligible.then_some(now);
            session.notice = None;
        }
    }

    /// Back after a switch, or Revert in the prompt: no more automatic
    /// requests for the target until restart, and its mode is tried again.
    fn explicit_revert(&mut self, now: u64) {
        let switch = match &self.hold {
            Hold::Requesting { switch, .. } | Hold::Active { switch, .. } => switch.clone(),
            _ => return,
        };
        self.reverted.insert(switch.target);
        if let Some(key) = switch.mode.key() {
            self.memory.forget(key);
        }
        if self.last_accepted == Some(switch.target) {
            self.last_accepted = None;
        }
        self.revert(Revert::Explicit, now);
    }

    /// One switch back to where the window was.
    fn revert(&mut self, why: Revert, now: u64) {
        let prior = match &self.hold {
            Hold::Requesting { switch, .. } | Hold::Active { switch, .. } => switch.prior.clone(),
            _ => return,
        };
        let (to, then) = match prior {
            Prior::Held(mut switch) => {
                // The mode held before, as the display has it now: gone,
                // or no longer showing the stream, it is not returned to.
                let hdr = self.session.as_ref().and_then(|s| s.hdr);
                match self.display.as_ref().and_then(|d| d.mode(switch.mode.id)) {
                    Some(mode)
                        if hdr.is_none_or(|h| {
                            h == Hdr::Sdr || h == Hdr::Unknown || mode.shows(h)
                        }) =>
                    {
                        switch.mode = mode.clone();
                        (switch.mode.clone(), Some(switch))
                    }
                    _ => {
                        self.release();
                        return;
                    }
                }
            }
            Prior::Unheld(mode) => (mode, None),
        };
        self.notes.push(Note::Reverting { to: to.id, why });
        self.request = Request {
            mode: Some(to.id),
            serial: self.request.serial + 1,
        };
        self.quiet_until = now + HOTPLUG_MS;
        self.hold = Hold::Reverting {
            to,
            then,
            since: now,
        };
        self.step_hold(now);
    }

    /// Release a failed request so another mode can start its own notice.
    fn fail(&mut self, switch: &Switch, why: Failure) {
        self.note_failure(&switch.mode, why);
        self.release();
    }

    fn note_failure(&mut self, mode: &Mode, why: Failure) {
        if let Some(key) = mode.key() {
            self.failed.insert(key);
            self.memory.forget(key);
        }
        self.notes.push(Note::Failed { mode: mode.id, why });
    }

    fn clear_failures(&mut self) {
        self.failed.clear();
        if let Some(session) = &mut self.session {
            session.tried.clear();
        }
    }

    /// Clears the request; any trial ends.
    fn release(&mut self) {
        if matches!(self.hold, Hold::None) && self.request.mode.is_none() {
            return;
        }
        self.notes.push(Note::Released);
        self.clear_request();
    }

    fn clear_request(&mut self) {
        self.judder = None;
        self.hold = Hold::None;
        if self.request.mode.is_some() {
            self.request = Request {
                mode: None,
                serial: self.request.serial + 1,
            };
        }
        if let Some(display) = &self.display {
            self.own = Some(display.active.clone());
        }
    }
}
