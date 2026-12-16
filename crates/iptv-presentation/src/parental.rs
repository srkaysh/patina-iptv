//! Dialog flow for setting, changing and entering a parental PIN.

use iptv_core::parental::{Pin, Target};
use std::rc::Rc;

#[derive(Clone)]
pub struct PromptState {
    dialog: Dialog,
    target: Target,
    request: Rc<()>,
    retired_verify: Option<Rc<()>>,
    blocks: Option<Vec<Target>>,
    locked_on_hide: bool,
}

impl PartialEq for PromptState {
    fn eq(&self, other: &Self) -> bool {
        self.dialog == other.dialog
            && self.target == other.target
            && self.blocks == other.blocks
            && self.locked_on_hide == other.locked_on_hide
            && Rc::ptr_eq(&self.request, &other.request)
            && match (&self.retired_verify, &other.retired_verify) {
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

impl PromptState {
    pub fn new(phase: Phase, target: Target, blocks: Option<Vec<Target>>) -> Self {
        Self {
            dialog: Dialog::new(phase),
            target,
            request: Rc::new(()),
            retired_verify: None,
            blocks,
            locked_on_hide: false,
        }
    }

    pub fn request(&self) -> Rc<()> {
        self.request.clone()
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

    pub fn submit(&mut self) -> Submission {
        self.dialog.submit()
    }

    // --- Replies (moved into the machine by the next commits) ---

    pub fn fail(&mut self, message: String) {
        self.dialog.fail(message);
    }

    pub fn notice(&mut self, code: zeroize::Zeroizing<String>) {
        self.dialog.notice(code);
    }

    pub fn hold_notice(&mut self, code: zeroize::Zeroizing<String>) {
        self.dialog.hold_notice(code);
    }

    pub fn resume_notice(&mut self) -> bool {
        self.dialog.resume_notice()
    }

    pub fn clear_locked_on_hide(&mut self) {
        self.locked_on_hide = false;
    }

    pub fn matches_request(&self, request: &Rc<()>) -> bool {
        Rc::ptr_eq(&self.request, request)
    }

    /// Retire verification and suspend any recovery code until the viewer returns.
    pub fn hide(&mut self) {
        self.locked_on_hide = true;
        if self.dialog.busy
            && self.dialog.phase == Phase::Unlock
            && self.dialog.has_held_notice()
            && self.retired_verify.is_none()
        {
            self.retired_verify = Some(std::mem::replace(&mut self.request, Rc::new(())));
        }
        self.dialog.suspend_notice();
    }

    /// Acknowledge the retired reply so the viewer can try the PIN again.
    pub fn acknowledge_retired(&mut self, request: &Rc<()>) {
        if self
            .retired_verify
            .as_ref()
            .is_some_and(|retired| Rc::ptr_eq(retired, request))
        {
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
