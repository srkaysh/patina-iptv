//! Dialog flow for setting, changing and entering a parental PIN.

use iptv_core::parental::{Pin, Target};
use std::sync::atomic::{AtomicU64, Ordering};

/// A PIN request the machine issued. Every request has its own id, unique
/// across prompts, so a reply is judged by comparing ids and never by a
/// closure of the owner's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestId(u64);

impl RequestId {
    fn issue() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// What the prompt waits for from its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Pending {
    Nothing,
    /// The owner's verification or credential write.
    Reply {
        id: RequestId,
        verifying: bool,
    },
    /// The owner applies a grant and answers with
    /// [`PromptState::grant_applied`].
    Applying {
        id: RequestId,
        then: Applying,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Applying {
    /// A verified PIN's grant.
    Verified,
    /// A committed credential's grant; the code waits for the answer.
    Committed(zeroize::Zeroizing<String>),
}

/// The modal's whole flow, from open to close: entry, focus, the requests
/// it issues and the replies that come back. The owner runs the effects
/// ([`Effect`]) and reports what it read and what happened as events
/// ([`Reply`], [`PromptState::grant_applied`]); closures, grants and
/// credentials never enter this crate.
#[derive(Clone, PartialEq)]
pub struct PromptState {
    dialog: Dialog,
    target: Target,
    blocks: Option<Vec<Target>>,
    locked_on_hide: bool,
    pending: Pending,
    /// A verification the window hid while it ran: its reply is
    /// acknowledged, not applied.
    retired_verify: Option<RequestId>,
}

/// What the owner does next.
pub enum Effect {
    /// Nothing.
    None,
    /// Verify `pin` for `target`; answer with a [`Reply`].
    Verify {
        request: RequestId,
        target: Target,
        pin: Pin,
    },
    /// Change the PIN; answer with a [`Reply`].
    Change {
        request: RequestId,
        old: Option<Pin>,
        new: Pin,
    },
    /// Set a new PIN with a recovery code; answer with a [`Reply`].
    Recover {
        request: RequestId,
        code: zeroize::Zeroizing<String>,
        new: Pin,
    },
    /// Apply the grant the owner holds, then answer with
    /// [`PromptState::grant_applied`].
    ApplyGrant { request: RequestId },
    /// Hand the grant the owner holds to the caller that asked for it and
    /// close.
    HandOffGrant,
    /// The caller's work may go on: close and complete.
    Finish,
    /// The request is no longer wanted: close, completing and cancelling
    /// nothing.
    CloseQuietly,
    /// A terminal error: close, cancel the request, and tell the viewer
    /// when `notify`.
    CloseCancelling { notify: bool },
    /// The reply is not applied (a test can wait for this).
    Discard,
}

/// What the owner's completion for this prompt is, read when a reply
/// arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handoff {
    /// The caller only waits to continue.
    None,
    /// The caller takes the verified grant.
    Plain,
    /// The caller takes the grant and has work to cancel.
    Cancellable,
}

/// How a failed request ended, as far as the flow branches on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    /// The runtime is unavailable (no PIN, storage, owner closed): a
    /// cancellable request ends.
    Unavailable,
    /// The viewer can try again (wrong PIN, rate limit, locked, invalid).
    Retry,
}

#[derive(Debug)]
pub enum Outcome {
    /// The PIN was verified; the owner holds the grant.
    Verified,
    /// A credential was written; the owner holds its grant, the code is
    /// the recovery code to show.
    Committed(zeroize::Zeroizing<String>),
    Failed {
        kind: FailureKind,
        message: String,
    },
}

/// The owner's reply to a request, with the facts read when it arrived.
pub struct Reply {
    pub request: RequestId,
    pub outcome: Outcome,
    /// The caller still wants this request (read at the reply).
    pub current: bool,
    pub handoff: Handoff,
}

impl PromptState {
    pub fn new(phase: Phase, target: Target, blocks: Option<Vec<Target>>) -> Self {
        Self {
            dialog: Dialog::new(phase),
            target,
            blocks,
            locked_on_hide: false,
            pending: Pending::Nothing,
            retired_verify: None,
        }
    }

    /// A prompt that holds a recovery code until the PIN is verified again
    /// (a closed window's result, delivered to the main window).
    pub fn with_held_notice(target: Target, code: zeroize::Zeroizing<String>) -> Self {
        let mut state = Self::new(Phase::Unlock, target, None);
        state.locked_on_hide = true;
        state.dialog.hold_notice(code);
        state
    }

    // --- What the prompt shows ---

    pub fn phase(&self) -> Phase {
        self.dialog.phase
    }

    pub fn focus(&self) -> usize {
        self.dialog.focus
    }

    pub fn busy(&self) -> bool {
        self.dialog.busy
    }

    pub fn message(&self) -> &str {
        &self.dialog.message
    }

    pub fn masked_input(&self) -> String {
        self.dialog.masked_input()
    }

    pub fn recovery_code(&self) -> &str {
        &self.dialog.recovery
    }

    pub fn has_held_notice(&self) -> bool {
        self.dialog.has_held_notice()
    }

    /// The blocked list this prompt manages, copied when it opened.
    pub fn blocks(&self) -> Option<&[Target]> {
        self.blocks.as_deref()
    }

    pub fn is_managing(&self) -> bool {
        self.blocks.is_some()
    }

    /// The target whose PIN is being asked: settings while a held recovery
    /// code waits, else the one the prompt opened for.
    pub fn verify_target(&self) -> Target {
        if self.dialog.has_held_notice() {
            Target::settings()
        } else {
            self.target.clone()
        }
    }

    pub fn locked_on_hide(&self) -> bool {
        self.locked_on_hide
    }

    // --- Focus: the controls' count and the cancel control per prompt ---

    fn control_count(&self) -> usize {
        self.blocks.as_ref().map_or_else(
            || match self.dialog.phase {
                Phase::Recovery => 3,
                Phase::RecoveryNotice => 2,
                _ => 14,
            },
            |b| b.len() + 2,
        )
    }

    fn cancel_index(&self) -> usize {
        self.blocks.as_ref().map_or_else(
            || match self.dialog.phase {
                Phase::Recovery => 2,
                Phase::RecoveryNotice => 1,
                _ => 13,
            },
            |b| b.len() + 1,
        )
    }

    pub fn cancel_focused(&self) -> bool {
        self.dialog.focus == self.cancel_index()
    }

    pub fn move_focus(&mut self, step: isize) {
        let count = self.control_count();
        self.dialog.move_focus(step, count);
    }

    pub fn focus_first(&mut self) {
        self.dialog.focus = 0;
    }

    /// Whether OK at the focused control submits what was typed.
    pub fn ok_submits_at_focus(&self) -> bool {
        matches!(self.dialog.focus, 0..=8 | 10) && self.dialog.ok_submits()
    }

    // --- Entry ---

    pub fn digit(&mut self, digit: u8) {
        self.dialog.digit(digit);
    }

    pub fn key_digit(&mut self, digit: u8) {
        self.dialog.key_digit(digit);
    }

    pub fn erase(&mut self) {
        self.dialog.erase();
    }

    pub fn recover(&mut self) {
        self.dialog.recover();
    }

    pub fn set_recovery_text(&mut self, text: &str) {
        self.dialog.recovery.clear();
        self.dialog.recovery.push_str(&text.to_ascii_lowercase());
    }

    // --- Requests and replies ---

    /// Submits what was entered: the request to run, if any.
    pub fn submit(&mut self) -> Effect {
        let target = self.verify_target();
        match self.dialog.submit() {
            Submission::None => Effect::None,
            Submission::Done => Effect::Finish,
            Submission::Verify(pin) => Effect::Verify {
                request: self.issue(true),
                target,
                pin,
            },
            Submission::Change { old, new } => Effect::Change {
                request: self.issue(false),
                old,
                new,
            },
            Submission::Recover { code, new } => Effect::Recover {
                request: self.issue(false),
                code,
                new,
            },
        }
    }

    fn issue(&mut self, verifying: bool) -> RequestId {
        let id = RequestId::issue();
        self.pending = Pending::Reply { id, verifying };
        id
    }

    /// The owner's reply to a request.
    pub fn reply(&mut self, reply: Reply) -> Effect {
        let Reply {
            request,
            outcome,
            current,
            handoff,
        } = reply;
        let verifying = match self.pending {
            Pending::Reply { id, verifying } if id == request => verifying,
            _ => {
                self.acknowledge_retired(request);
                return Effect::Discard;
            }
        };
        self.pending = Pending::Nothing;
        let held = self.dialog.has_held_notice();
        match outcome {
            Outcome::Verified => {
                if !held && !current {
                    return Effect::CloseQuietly;
                }
                if !held && handoff != Handoff::None {
                    return Effect::HandOffGrant;
                }
                self.pending = Pending::Applying {
                    id: request,
                    then: Applying::Verified,
                };
                Effect::ApplyGrant { request }
            }
            Outcome::Committed(code) => {
                if self.locked_on_hide {
                    // Hidden: the result waits for the PIN, its grant unused.
                    self.dialog.hold_notice(code);
                    return Effect::None;
                }
                self.pending = Pending::Applying {
                    id: request,
                    then: Applying::Committed(code),
                };
                Effect::ApplyGrant { request }
            }
            Outcome::Failed { kind, message } => {
                if kind == FailureKind::Unavailable
                    && verifying
                    && !held
                    && handoff == Handoff::Cancellable
                {
                    return Effect::CloseCancelling { notify: current };
                }
                if !held {
                    self.locked_on_hide = false;
                }
                self.dialog.fail(message);
                Effect::None
            }
        }
    }

    /// The owner applied the grant [`Effect::ApplyGrant`] asked for.
    pub fn grant_applied(&mut self, request: RequestId, result: Result<(), String>) -> Effect {
        let then = match std::mem::replace(&mut self.pending, Pending::Nothing) {
            Pending::Applying { id, then } if id == request => then,
            other => {
                self.pending = other;
                return Effect::Discard;
            }
        };
        match (then, result) {
            (Applying::Verified, Err(message)) => {
                self.dialog.fail(message);
                Effect::None
            }
            (Applying::Verified, Ok(())) => {
                if self.dialog.resume_notice() {
                    self.locked_on_hide = false;
                    Effect::None
                } else {
                    Effect::Finish
                }
            }
            (Applying::Committed(code), Ok(())) => {
                self.dialog.notice(code);
                Effect::None
            }
            (Applying::Committed(code), Err(_)) => {
                self.dialog.hold_notice(code);
                Effect::None
            }
        }
    }

    /// Retire verification and suspend any recovery code until the viewer returns.
    pub fn hide(&mut self) {
        self.locked_on_hide = true;
        if self.dialog.busy
            && self.dialog.phase == Phase::Unlock
            && self.dialog.has_held_notice()
            && self.retired_verify.is_none()
            && let Pending::Reply {
                id,
                verifying: true,
            } = self.pending
        {
            self.retired_verify = Some(id);
            self.pending = Pending::Nothing;
        }
        self.dialog.suspend_notice();
    }

    /// Acknowledge the retired reply so the viewer can try the PIN again.
    fn acknowledge_retired(&mut self, request: RequestId) {
        if self.retired_verify == Some(request) {
            self.retired_verify = None;
            self.dialog.fail(String::new());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Unlock,
    Old,
    New,
    Confirm,
    Recovery,
    RecoveryNotice,
}
/// Entry, focus and the setup/change/recovery transitions are portable state.
/// Native work consumes secrets, so async UI tasks never clone a PIN.
#[derive(Clone, PartialEq, Eq)]
pub struct Dialog {
    phase: Phase,
    focus: usize,
    busy: bool,
    message: String,
    input: Pin,
    old: Option<Pin>,
    new: Option<Pin>,
    recovery: zeroize::Zeroizing<String>,
    // A credential result hidden at an authentication boundary is never
    // rendered until the shell has verified the current PIN again.
    held_notice: zeroize::Zeroizing<String>,
    changing: bool,
    setup: bool,
    /// The last digit came from a number key (or typing), not the
    /// on-screen keypad.
    keyed: bool,
}
pub enum Submission {
    None,
    Verify(Pin),
    Change {
        old: Option<Pin>,
        new: Pin,
    },
    Recover {
        code: zeroize::Zeroizing<String>,
        new: Pin,
    },
    Done,
}
impl Dialog {
    /// Display only the number of entered digits.
    pub fn masked_input(&self) -> String {
        "•".repeat(self.input.len())
    }

    pub fn new(phase: Phase) -> Self {
        Self {
            phase,
            focus: 0,
            busy: false,
            message: String::new(),
            input: Pin::default(),
            old: None,
            new: None,
            recovery: zeroize::Zeroizing::new(String::new()),
            held_notice: zeroize::Zeroizing::new(String::new()),
            changing: phase == Phase::Old,
            setup: phase == Phase::New,
            keyed: false,
        }
    }
    /// A digit pressed on the on-screen keypad (by OK or touch).
    pub fn digit(&mut self, digit: u8) {
        if !self.busy {
            self.input.push(digit);
            self.keyed = false;
        }
    }
    /// Delete on the on-screen keypad: removes the last digit, and the
    /// viewer is on the keypad now, so OK goes on pressing its keys.
    pub fn erase(&mut self) {
        self.input.erase();
        self.keyed = false;
    }
    /// A digit typed with a number key or a keyboard.
    pub fn key_digit(&mut self, digit: u8) {
        if !self.busy {
            self.input.push(digit);
            self.keyed = true;
        }
    }
    pub fn move_focus(&mut self, step: isize, count: usize) {
        self.focus = self
            .focus
            .saturating_add_signed(step)
            .min(count.saturating_sub(1));
    }
    pub fn recover(&mut self) {
        self.input.clear();
        self.old = None;
        self.new = None;
        self.phase = Phase::Recovery;
        self.focus = 0;
        self.message.clear();
    }
    pub fn fail(&mut self, message: String) {
        self.busy = false;
        self.input.clear();
        self.old = None;
        self.new = None;
        self.recovery.clear();
        self.phase = if self.setup {
            Phase::New
        } else if self.changing {
            Phase::Old
        } else {
            Phase::Unlock
        };
        self.focus = 0;
        self.message = message;
    }
    pub fn notice(&mut self, code: zeroize::Zeroizing<String>) {
        self.held_notice.clear();
        self.busy = false;
        self.phase = Phase::RecoveryNotice;
        self.recovery = code;
        self.message.clear();
        self.focus = 0;
    }
    /// Keep a committed recovery result private while the window is hidden.
    pub fn hold_notice(&mut self, code: zeroize::Zeroizing<String>) {
        self.held_notice = code;
        self.recovery.clear();
        self.input.clear();
        self.old = None;
        self.new = None;
        self.busy = false;
        self.phase = Phase::Unlock;
        self.focus = 0;
        self.message.clear();
        self.setup = false;
        self.changing = false;
    }
    pub fn has_held_notice(&self) -> bool {
        !self.held_notice.is_empty()
    }
    pub fn suspend_notice(&mut self) {
        if self.phase == Phase::RecoveryNotice {
            let code = std::mem::take(&mut self.recovery);
            self.hold_notice(code);
        }
    }
    /// The shell calls this only after authoritative PIN verification.
    pub fn resume_notice(&mut self) -> bool {
        if self.held_notice.is_empty() {
            return false;
        }
        let code = std::mem::take(&mut self.held_notice);
        self.notice(code);
        true
    }
    /// Whether OK on a digit key submits rather than pressing that key
    /// (#282: one rule for every remote, in place of the
    /// `parental.pin_input` setting). It does when the digits entered so
    /// far end with one typed on number keys: that viewer is not using the
    /// keypad, so OK means done. A viewer entering digits with arrows and
    /// OK keeps pressing keys, whatever the PIN's length, and submits with
    /// the keypad's Continue.
    pub fn ok_submits(&self) -> bool {
        self.keyed
            && !self.input.is_empty()
            && !matches!(self.phase, Phase::Recovery | Phase::RecoveryNotice)
    }

    pub fn submit(&mut self) -> Submission {
        if self.busy {
            return Submission::None;
        }
        if self.phase == Phase::RecoveryNotice {
            return Submission::Done;
        }
        if self.phase == Phase::Recovery {
            if self.recovery.len() != 32 || !self.recovery.bytes().all(|b| b.is_ascii_hexdigit()) {
                self.message = "Enter the 32-character recovery code".into();
                return Submission::None;
            }
            self.phase = Phase::New;
            self.focus = 0;
            self.input.clear();
            return Submission::None;
        }
        if !self.input.valid() {
            self.message = "Use four to eight digits".into();
            return Submission::None;
        }
        self.message.clear();
        match self.phase {
            Phase::Unlock => {
                self.busy = true;
                Submission::Verify(self.input.take())
            }
            Phase::Old => {
                self.old = Some(self.input.take());
                self.phase = Phase::New;
                self.focus = 0;
                Submission::None
            }
            Phase::New => {
                self.new = Some(self.input.take());
                self.phase = Phase::Confirm;
                self.focus = 0;
                Submission::None
            }
            Phase::Confirm => {
                if self
                    .new
                    .as_ref()
                    .is_none_or(|pin| pin.bytes() != self.input.bytes())
                {
                    self.input.clear();
                    self.new = None;
                    self.phase = Phase::New;
                    self.focus = 0;
                    self.message = "PINs did not match; choose a new PIN".into();
                    return Submission::None;
                }
                self.input.clear();
                self.busy = true;
                let new = self.new.take().unwrap();
                if self.recovery.is_empty() {
                    Submission::Change {
                        old: self.old.take(),
                        new,
                    }
                } else {
                    Submission::Recover {
                        code: std::mem::take(&mut self.recovery),
                        new,
                    }
                }
            }
            _ => Submission::None,
        }
    }
}
#[cfg(test)]
mod dialog_tests {
    use super::*;
    fn enter(dialog: &mut Dialog, text: &str) {
        for digit in text.bytes() {
            dialog.digit(digit - b'0');
        }
    }
    fn key(dialog: &mut Dialog, text: &str) {
        for digit in text.bytes() {
            dialog.key_digit(digit - b'0');
        }
    }
    #[test]
    fn ok_submits_only_after_number_keys() {
        // A six-digit PIN on the keypad: OK never submits on its own, so
        // the fifth and sixth digits can be pressed.
        let mut d = Dialog::new(Phase::Unlock);
        enter(&mut d, "123456");
        assert_eq!(d.input.len(), 6);
        assert!(!d.ok_submits(), "OK still presses the focused key");
        // The same PIN on number keys: OK submits after the last digit.
        let mut d = Dialog::new(Phase::Unlock);
        key(&mut d, "1234");
        assert!(d.ok_submits());
        key(&mut d, "56");
        assert!(d.ok_submits());
        assert!(matches!(d.submit(), Submission::Verify(pin) if pin.bytes() == b"123456"));
        // The latest digit decides: a keypad press after number keys
        // returns OK to the keypad.
        let mut d = Dialog::new(Phase::Unlock);
        key(&mut d, "1234");
        enter(&mut d, "5");
        assert!(!d.ok_submits());
        // A digit typed by mistake on number keys and removed with the
        // keypad's Delete: OK presses keys again.
        let mut d = Dialog::new(Phase::Unlock);
        enter(&mut d, "1234");
        key(&mut d, "9");
        assert!(d.ok_submits());
        d.erase();
        assert_eq!(d.input.len(), 4);
        assert!(!d.ok_submits());
        // Setting a new six-digit PIN, by keypad then by number keys.
        let mut setup = Dialog::new(Phase::New);
        enter(&mut setup, "246813");
        assert!(!setup.ok_submits());
        setup.submit();
        assert_eq!(setup.phase, Phase::Confirm);
        assert!(!setup.ok_submits(), "nothing entered yet");
        key(&mut setup, "246813");
        assert!(setup.ok_submits());
        assert!(
            matches!(setup.submit(), Submission::Change { new, .. } if new.bytes() == b"246813")
        );
        let mut recovery = Dialog::new(Phase::Unlock);
        key(&mut recovery, "1");
        recovery.recover();
        assert!(!recovery.ok_submits());
    }
    #[test]
    fn setup_requires_confirmation_and_clears_mismatch() {
        let mut d = Dialog::new(Phase::New);
        enter(&mut d, "2468");
        assert_eq!(d.masked_input(), "••••");
        d.focus = 11;
        assert!(matches!(d.submit(), Submission::None));
        assert_eq!(d.phase, Phase::Confirm);
        assert_eq!(d.focus, 0);
        enter(&mut d, "2469");
        d.focus = 11;
        assert!(matches!(d.submit(), Submission::None));
        assert_eq!(d.phase, Phase::New);
        assert_eq!(d.focus, 0);
        assert!(d.input.is_empty());
        enter(&mut d, "1357");
        d.submit();
        enter(&mut d, "1357");
        assert!(matches!(d.submit(), Submission::Change { old: None, .. }));
        assert!(d.input.is_empty());
        assert!(d.busy);
        d.focus = 11;
        d.fail("Retry".into());
        assert_eq!(d.focus, 0);
        let mut changing = Dialog::new(Phase::Old);
        enter(&mut changing, "2468");
        changing.focus = 11;
        changing.submit();
        assert_eq!(changing.phase, Phase::New);
        assert_eq!(changing.focus, 0);
    }
    #[test]
    fn hidden_notice_is_private_until_verified_and_survives_a_failed_pin() {
        let code = "0123456789abcdef0123456789abcdef";
        let mut d = Dialog::new(Phase::New);
        d.hold_notice(zeroize::Zeroizing::new(code.into()));
        assert_eq!(d.phase, Phase::Unlock);
        assert!(d.recovery.is_empty());
        d.fail("Incorrect PIN".into());
        assert_eq!(d.phase, Phase::Unlock);
        assert!(d.has_held_notice());
        assert!(d.recovery.is_empty());
        assert!(d.resume_notice()); // the shell has now verified the PIN
        assert_eq!(d.phase, Phase::RecoveryNotice);
        assert_eq!(d.recovery.as_str(), code);
        d.suspend_notice();
        assert!(d.recovery.is_empty());
        assert_eq!(d.phase, Phase::Unlock);
        assert!(d.resume_notice());
        assert_eq!(d.recovery.as_str(), code);
    }

    #[test]
    fn recovery_never_disables_protection_without_replacing_pin() {
        let mut d = Dialog::new(Phase::Unlock);
        d.focus = 12;
        d.recover();
        assert_eq!(d.focus, 0, "recovery starts at its own first control");
        d.focus = 1;
        d.recovery.push_str("0123456789abcdef0123456789abcdef");
        assert!(matches!(d.submit(), Submission::None));
        assert_eq!(d.phase, Phase::New);
        assert_eq!(d.focus, 0, "new PIN starts at its own first control");
        enter(&mut d, "2468");
        d.submit();
        enter(&mut d, "2468");
        assert!(matches!(d.submit(), Submission::Recover { .. }));
    }
}

#[cfg(test)]
mod reply_tests {
    use super::*;
    use zeroize::Zeroizing;

    fn code() -> Zeroizing<String> {
        Zeroizing::new("0123456789abcdef0123456789abcdef".into())
    }

    fn key(state: &mut PromptState, digits: &str) {
        for digit in digits.bytes() {
            state.key_digit(digit - b'0');
        }
    }

    /// An unlock prompt whose PIN is submitted: the prompt and its request.
    fn verifying() -> (PromptState, RequestId) {
        let mut state = PromptState::new(Phase::Unlock, Target::settings(), None);
        key(&mut state, "1234");
        match state.submit() {
            Effect::Verify { request, .. } => (state, request),
            _ => panic!("a PIN to verify"),
        }
    }

    /// A new PIN set up and confirmed: the prompt and its write request.
    fn committing() -> (PromptState, RequestId) {
        let mut state = PromptState::new(Phase::New, Target::settings(), None);
        key(&mut state, "2468");
        assert!(matches!(state.submit(), Effect::None));
        key(&mut state, "2468");
        match state.submit() {
            Effect::Change { request, .. } => (state, request),
            _ => panic!("a credential to write"),
        }
    }

    fn reply(request: RequestId, outcome: Outcome, current: bool, handoff: Handoff) -> Reply {
        Reply {
            request,
            outcome,
            current,
            handoff,
        }
    }

    fn failed(kind: FailureKind) -> Outcome {
        Outcome::Failed {
            kind,
            message: "no".into(),
        }
    }

    #[test]
    fn every_submission_issues_its_own_request() {
        let (mut state, first) = verifying();
        assert!(matches!(
            state.reply(reply(
                first,
                failed(FailureKind::Retry),
                true,
                Handoff::None
            )),
            Effect::None
        ));
        key(&mut state, "1234");
        let Effect::Verify { request, .. } = state.submit() else {
            panic!("a second PIN to verify");
        };
        assert_ne!(request, first);
        let (_, other_prompt) = verifying();
        assert_ne!(other_prompt, request, "ids differ across prompts");
    }

    #[test]
    fn a_verified_pin_is_applied_handed_on_or_dropped_by_what_the_caller_wants() {
        // (current, handoff) -> effect, for a prompt without a held notice.
        let table = [
            (true, Handoff::None, "apply"),
            (true, Handoff::Plain, "hand-off"),
            (true, Handoff::Cancellable, "hand-off"),
            (false, Handoff::None, "close"),
            (false, Handoff::Plain, "close"),
            (false, Handoff::Cancellable, "close"),
        ];
        for (current, handoff, expected) in table {
            let (mut state, request) = verifying();
            let effect = state.reply(reply(request, Outcome::Verified, current, handoff));
            let got = match effect {
                Effect::ApplyGrant { .. } => "apply",
                Effect::HandOffGrant => "hand-off",
                Effect::CloseQuietly => "close",
                _ => "other",
            };
            assert_eq!(got, expected, "current {current}, {handoff:?}");
        }
    }

    #[test]
    fn a_verified_pin_for_a_held_notice_is_applied_whatever_the_caller_says() {
        for handoff in [Handoff::None, Handoff::Plain, Handoff::Cancellable] {
            for current in [true, false] {
                let mut state = PromptState::with_held_notice(Target::settings(), code());
                key(&mut state, "1234");
                let Effect::Verify {
                    request, target, ..
                } = state.submit()
                else {
                    panic!("a PIN to verify");
                };
                assert_eq!(target, Target::settings());
                let effect = state.reply(reply(request, Outcome::Verified, current, handoff));
                assert!(
                    matches!(effect, Effect::ApplyGrant { .. }),
                    "{handoff:?}, current {current}"
                );
            }
        }
    }

    #[test]
    fn an_applied_grant_closes_the_prompt_or_shows_the_held_code() {
        let (mut state, request) = verifying();
        assert!(matches!(
            state.reply(reply(request, Outcome::Verified, true, Handoff::None)),
            Effect::ApplyGrant { .. }
        ));
        assert!(matches!(
            state.grant_applied(request, Ok(())),
            Effect::Finish
        ));

        let mut held = PromptState::with_held_notice(Target::settings(), code());
        key(&mut held, "1234");
        let Effect::Verify { request, .. } = held.submit() else {
            panic!("a PIN to verify");
        };
        held.reply(reply(request, Outcome::Verified, true, Handoff::None));
        assert!(matches!(held.grant_applied(request, Ok(())), Effect::None));
        assert_eq!(held.phase(), Phase::RecoveryNotice);
        assert_eq!(held.recovery_code(), code().as_str());
        assert!(!held.locked_on_hide(), "back on screen");
    }

    #[test]
    fn a_refused_grant_shows_its_message_and_leaves_the_prompt_for_a_retry() {
        let (mut state, request) = verifying();
        state.reply(reply(request, Outcome::Verified, true, Handoff::None));
        assert!(matches!(
            state.grant_applied(request, Err("Locked".into())),
            Effect::None
        ));
        assert_eq!(state.message(), "Locked");
        assert!(!state.busy());
        assert_eq!(state.phase(), Phase::Unlock);
    }

    #[test]
    fn a_committed_credential_shows_its_code_unless_the_window_was_hidden() {
        let (mut state, request) = committing();
        let effect = state.reply(reply(
            request,
            Outcome::Committed(code()),
            true,
            Handoff::None,
        ));
        assert!(matches!(effect, Effect::ApplyGrant { .. }));
        assert!(matches!(state.grant_applied(request, Ok(())), Effect::None));
        assert_eq!(state.phase(), Phase::RecoveryNotice);
        assert_eq!(state.recovery_code(), code().as_str());

        // The grant could not be applied: the code waits for the PIN.
        let (mut state, request) = committing();
        state.reply(reply(
            request,
            Outcome::Committed(code()),
            true,
            Handoff::None,
        ));
        assert!(matches!(
            state.grant_applied(request, Err("x".into())),
            Effect::None
        ));
        assert_eq!(state.phase(), Phase::Unlock);
        assert!(state.has_held_notice());
        assert_eq!(state.recovery_code(), "");

        // Hidden while the write ran: no grant is applied at all.
        let (mut state, request) = committing();
        state.hide();
        let effect = state.reply(reply(
            request,
            Outcome::Committed(code()),
            true,
            Handoff::None,
        ));
        assert!(matches!(effect, Effect::None));
        assert_eq!(state.phase(), Phase::Unlock);
        assert!(state.has_held_notice());
        assert_eq!(state.recovery_code(), "");
    }

    #[test]
    fn terminal_errors_end_a_cancellable_request_and_only_a_verification() {
        for kind in [FailureKind::Unavailable, FailureKind::Retry] {
            for handoff in [Handoff::None, Handoff::Plain, Handoff::Cancellable] {
                for current in [true, false] {
                    let (mut state, request) = verifying();
                    let effect = state.reply(reply(request, failed(kind), current, handoff));
                    let closes =
                        kind == FailureKind::Unavailable && handoff == Handoff::Cancellable;
                    match (closes, effect) {
                        (true, Effect::CloseCancelling { notify }) => assert_eq!(notify, current),
                        (false, Effect::None) => {
                            assert!(!state.busy());
                            assert_eq!(state.message(), "no");
                        }
                        (_, other) => panic!(
                            "{kind:?} {handoff:?} current {current}: closes {closes}, got {}",
                            effect_name(&other)
                        ),
                    }
                }
            }
        }
        // A credential write that fails never closes the prompt.
        let (mut state, request) = committing();
        let effect = state.reply(reply(
            request,
            failed(FailureKind::Unavailable),
            true,
            Handoff::Cancellable,
        ));
        assert!(matches!(effect, Effect::None));
        assert_eq!(state.phase(), Phase::New);
    }

    #[test]
    fn a_failure_with_a_held_notice_keeps_the_hidden_state() {
        let mut state = PromptState::with_held_notice(Target::settings(), code());
        key(&mut state, "1234");
        let Effect::Verify { request, .. } = state.submit() else {
            panic!("a PIN to verify");
        };
        let effect = state.reply(reply(
            request,
            failed(FailureKind::Unavailable),
            true,
            Handoff::Cancellable,
        ));
        assert!(
            matches!(effect, Effect::None),
            "a held code is never closed"
        );
        assert!(
            state.locked_on_hide(),
            "still hidden until the PIN is right"
        );
        assert!(state.has_held_notice());
        assert_eq!(state.message(), "no");
    }

    #[test]
    fn a_failure_on_screen_lifts_the_hidden_lock() {
        let (mut state, request) = verifying();
        state.hide();
        assert!(state.locked_on_hide());
        state.reply(reply(
            request,
            failed(FailureKind::Retry),
            true,
            Handoff::None,
        ));
        assert!(!state.locked_on_hide());
    }

    #[test]
    fn a_reply_for_another_request_is_discarded_and_changes_nothing() {
        let (mut state, request) = verifying();
        let (_, other) = verifying();
        let before = state.clone();
        for outcome in [
            Outcome::Verified,
            Outcome::Committed(code()),
            failed(FailureKind::Unavailable),
        ] {
            let effect = state.reply(reply(other, outcome, true, Handoff::Cancellable));
            assert!(matches!(effect, Effect::Discard));
            assert!(state == before, "the prompt is untouched");
        }
        // The prompt's own request is still answerable once, then not again.
        assert!(matches!(
            state.reply(reply(
                request,
                failed(FailureKind::Retry),
                true,
                Handoff::None
            )),
            Effect::None
        ));
        assert!(matches!(
            state.reply(reply(
                request,
                failed(FailureKind::Retry),
                true,
                Handoff::None
            )),
            Effect::Discard
        ));
    }

    #[test]
    fn a_verification_retired_by_hiding_is_acknowledged_so_the_pin_can_be_tried_again() {
        // A recovery code is held, the PIN is being checked again, and the
        // window hides: the reply to that check is dropped, not applied.
        let mut state = PromptState::with_held_notice(Target::settings(), code());
        key(&mut state, "1234");
        let Effect::Verify { request, .. } = state.submit() else {
            panic!("a PIN to verify");
        };
        assert!(state.busy());
        state.hide();
        let effect = state.reply(reply(request, Outcome::Verified, true, Handoff::None));
        assert!(matches!(effect, Effect::Discard));
        assert!(!state.busy(), "the viewer can try the PIN again");
        assert_eq!(state.phase(), Phase::Unlock);
        assert!(state.has_held_notice(), "the code is still held");
        // Acknowledged once.
        assert!(matches!(
            state.reply(reply(request, Outcome::Verified, true, Handoff::None)),
            Effect::Discard
        ));
    }

    #[test]
    fn a_grant_answer_for_no_request_is_discarded() {
        let (mut state, request) = verifying();
        assert!(matches!(
            state.grant_applied(request, Ok(())),
            Effect::Discard
        ));
        state.reply(reply(request, Outcome::Verified, true, Handoff::None));
        let (_, other) = verifying();
        assert!(matches!(
            state.grant_applied(other, Ok(())),
            Effect::Discard
        ));
        assert!(matches!(
            state.grant_applied(request, Ok(())),
            Effect::Finish
        ));
    }

    fn effect_name(effect: &Effect) -> &'static str {
        match effect {
            Effect::None => "None",
            Effect::Verify { .. } => "Verify",
            Effect::Change { .. } => "Change",
            Effect::Recover { .. } => "Recover",
            Effect::ApplyGrant { .. } => "ApplyGrant",
            Effect::HandOffGrant => "HandOffGrant",
            Effect::Finish => "Finish",
            Effect::CloseQuietly => "CloseQuietly",
            Effect::CloseCancelling { .. } => "CloseCancelling",
            Effect::Discard => "Discard",
        }
    }
}
