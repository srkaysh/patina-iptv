//! Standalone store for live-TV frame-rate matching (`iptv_presentation::rate_match::Matcher`).

use std::rc::Rc;
use std::time::Duration;

use iptv_presentation::rate_match::{
    Ack, Answer, Display, Matcher, Memory, Note, Pacing, Prompt, Scene, Source,
};
use nsh_core::prelude::*;

/// Host display-mode, clock, persistence, and accessibility port for [`RateMatchStore`].
pub(crate) trait RateMatchPort {
    fn now_ms(&self) -> u64;
    fn schedule_timeout(&self, duration: Duration, on_fire: Box<dyn FnOnce()>);
    fn request_display_mode(&self, mode_id: Option<u32>, request_serial: u64);
    fn load_memory(&self) -> Option<Memory>;
    fn save_memory(&self, memory: &Memory, lasting: bool);
    fn announce_prompt(&self);
}

/// Main-window store for frame-rate matching policy and trial prompt state.
#[derive(Clone, Copy)]
pub(crate) struct RateMatchStore {
    matcher: Stored<Matcher>,
    armed: Stored<Option<u64>>,
    notice: Signal<bool>,
    prompt: Signal<Option<Prompt>>,
    /// The prompt's focus: 0 Revert, 1 Keep.
    focus: Signal<usize>,
    /// Bumped each second while the prompt counts down.
    second: Signal<u64>,
    port: Stored<Rc<dyn RateMatchPort>>,
}

impl RateMatchStore {
    pub(crate) fn new(port: impl RateMatchPort + 'static) -> Self {
        let port: Rc<dyn RateMatchPort> = Rc::new(port);
        let mut matcher = Matcher::new();
        if let Some(memory) = port.load_memory() {
            matcher.restore(memory);
        }
        Self {
            matcher: stored(matcher),
            armed: stored(None),
            notice: signal(false),
            prompt: signal(None),
            focus: signal(0),
            second: signal(0),
            port: stored(port),
        }
    }

    fn port(self) -> Rc<dyn RateMatchPort> {
        self.port.with(|p| Rc::clone(p))
    }

    pub(crate) fn notice_shown(self) -> bool {
        self.notice.get()
    }

    pub(crate) fn prompt_open(self) -> bool {
        self.prompt.with(Option::is_some)
    }

    pub(crate) fn prompt(self) -> Option<Prompt> {
        self.prompt.get()
    }

    pub(crate) fn prompt_serial_untracked(self) -> Option<u64> {
        self.prompt.with_untracked(|p| p.map(|p| p.serial))
    }

    pub(crate) fn focus(self) -> usize {
        self.focus.get()
    }

    pub(crate) fn remaining_seconds(self) -> u64 {
        self.second.get();
        let ends = self.prompt.with(|p| p.map_or(0, |p| p.ends_at));
        ends.saturating_sub(self.port().now_ms()).div_ceil(1000)
    }

    pub(crate) fn set_timeouts(self, prompt_ms: u64, notice_ms: u64) {
        self.matcher.with(|m| {
            m.set_prompt_ms(prompt_ms);
            m.set_notice_ms(notice_ms);
        });
    }

    pub(crate) fn set_enabled(self, on: bool) {
        self.update(|m, now| m.set_enabled(on, now));
    }

    pub(crate) fn set_display(self, facts: Option<Display>) {
        self.update(|m, now| m.set_display(facts, now));
    }

    pub(crate) fn set_source(self, source: Option<Source>) {
        self.update(|m, now| m.set_source(source, now));
    }

    pub(crate) fn set_scene(self, scene: Scene) {
        self.update(|m, now| m.set_scene(scene, now));
    }

    pub(crate) fn acknowledged(self, request: u64, ack: Ack, active: Option<u32>) {
        self.update(|m, now| m.acknowledged(request, ack, active, now));
    }

    pub(crate) fn pacing(self, pacing: Pacing) {
        self.update(|m, now| m.pacing(pacing, now));
    }

    pub(crate) fn back(self) -> bool {
        let mut used = false;
        self.update(|m, now| used = m.back(now));
        used
    }

    pub(crate) fn key(self, action: iptv_nav::Action) {
        use iptv_nav::Action;
        match action {
            Action::MoveLeft | Action::MoveUp => self.focus.set(0),
            Action::MoveRight | Action::MoveDown => self.focus.set(1),
            Action::Select if self.focus.get_untracked() == 1 => self.answer_current(Answer::Keep),
            Action::Select | Action::Back => self.answer_current(Answer::Revert),
            _ => {}
        }
    }

    pub(crate) fn answer_current(self, answer: Answer) {
        self.answer_to(self.prompt_serial_untracked(), answer);
    }

    pub(crate) fn answer_to(self, serial: Option<u64>, answer: Answer) {
        let Some(serial) = serial else {
            return;
        };
        self.update(|m, now| m.answer(serial, answer, now));
    }

    fn update(self, change: impl FnOnce(&mut Matcher, u64)) {
        let port = self.port();
        let now = port.now_ms();
        let (notes, request, memory, lasting, notice, prompt) = self.matcher.with(|m| {
            let before = m.memory().clone();
            change(m, now);
            let notes = m.take_notes();
            let memory = m.memory();
            (
                notes,
                m.request(),
                (*memory != before).then(|| memory.clone()),
                m.lasting(),
                m.notice(),
                m.prompt(),
            )
        });
        for note in &notes {
            log_note(note);
        }
        port.request_display_mode(request.mode, request.serial);
        if let Some(memory) = memory {
            port.save_memory(&memory, lasting);
        }
        if notice != self.notice.get_untracked() {
            self.notice.set(notice);
        }
        let opened = prompt.is_some() && self.prompt.with_untracked(Option::is_none);
        if prompt != self.prompt.get_untracked() {
            self.prompt.set(prompt);
        }
        if let Some(prompt) = prompt.filter(|_| opened) {
            self.focus.set(0);
            port.announce_prompt();
            self.count_down(prompt.ends_at);
        }
        self.arm();
    }

    fn arm(self) {
        let Some(at) = self.matcher.with(|m| m.deadline()) else {
            return;
        };
        if self.armed.get() == Some(at) {
            return;
        }
        self.armed.replace(Some(at));
        let port = self.port();
        let wait = at.saturating_sub(port.now_ms());
        port.schedule_timeout(
            Duration::from_millis(wait),
            Box::new(move || {
                if self.armed.get() != Some(at) {
                    return;
                }
                self.armed.replace(None);
                if self.port().now_ms() >= at {
                    self.update(|m, now| m.tick(now));
                } else {
                    self.arm();
                }
            }),
        );
    }

    fn count_down(self, ends_at: u64) {
        self.port().schedule_timeout(
            Duration::from_secs(1),
            Box::new(move || {
                if self
                    .prompt
                    .with_untracked(|p| p.is_some_and(|p| p.ends_at == ends_at))
                {
                    self.second.update(|s| *s += 1);
                    self.count_down(ends_at);
                }
            }),
        );
    }
}

fn log_note(note: &Note) {
    match note {
        Note::Requested {
            mode,
            width,
            height,
            hz,
            near,
            trial,
        } => log::info!(
            "iptv rate match: request mode {mode} ({width}x{height} at {hz:.3} Hz) near={near} trial={trial}"
        ),
        Note::Rechecked { mode } => {
            log::info!("iptv rate match: mode {mode} not active yet, looking again")
        }
        Note::Confirmed { mode } => log::info!("iptv rate match: mode {mode} active"),
        Note::Kept { mode } => log::info!("iptv rate match: mode {mode} kept"),
        Note::Reverting { to, why } => {
            log::info!("iptv rate match: reverting to mode {to} ({why:?})")
        }
        Note::Released => log::info!("iptv rate match: released"),
        Note::Failed { mode, why } => log::info!("iptv rate match: mode {mode} failed ({why:?})"),
        Note::Canceled => log::info!("iptv rate match: canceled for this channel"),
        Note::SelfCheck { outcome, measured } => {
            log::info!("iptv rate match: self-check {outcome:?} at {measured:.2} frames/s");
        }
        Note::Forgot => log::info!("iptv rate match: remembered modes forgotten"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::create_root;
    use std::cell::{Cell, RefCell};

    type ScheduledTimer = (Duration, Box<dyn FnOnce()>);

    #[derive(Default)]
    struct FakeRateMatchPort {
        now_ms: Cell<u64>,
        timers: RefCell<Vec<ScheduledTimer>>,
        requests: RefCell<Vec<(Option<u32>, u64)>>,
        announced: Cell<usize>,
    }

    impl RateMatchPort for Rc<FakeRateMatchPort> {
        fn now_ms(&self) -> u64 {
            self.now_ms.get()
        }
        fn schedule_timeout(&self, duration: Duration, on_fire: Box<dyn FnOnce()>) {
            self.timers.borrow_mut().push((duration, on_fire));
        }
        fn request_display_mode(&self, mode_id: Option<u32>, request_serial: u64) {
            self.requests.borrow_mut().push((mode_id, request_serial));
        }
        fn load_memory(&self) -> Option<Memory> {
            None
        }
        fn save_memory(&self, _memory: &Memory, _lasting: bool) {}
        fn announce_prompt(&self) {
            self.announced.set(self.announced.get() + 1);
        }
    }

    #[test]
    fn disabled_store_starts_idle_and_key_navigation_toggles_focus() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let port = Rc::new(FakeRateMatchPort::default());

        let (owner, store) = create_root(|| RateMatchStore::new(Rc::clone(&port)));
        assert!(!store.notice_shown());
        assert!(!store.prompt_open());
        assert!(!store.back());

        store.key(iptv_nav::Action::MoveRight);
        assert_eq!(store.focus(), 1);
        store.key(iptv_nav::Action::MoveLeft);
        assert_eq!(store.focus(), 0);

        owner.dispose();
    }
}
