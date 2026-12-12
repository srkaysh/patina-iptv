//! Fake `RateMatchPort` and store tests for [`RateMatchStore`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use iptv_nav::Action;
use iptv_presentation::rate_match::{
    Ack, Connection, Display, Memory, Mode, Preference, Scene, Source,
};
use nsh_core::element::{Runtime, create_root};

use crate::stores::rate_match::{RateMatchPort, RateMatchStore};

type PendingTimeout = (Duration, Box<dyn FnOnce()>);

#[derive(Default)]
pub(crate) struct FakeRateMatchState {
    pub(crate) now_ms: Cell<u64>,
    pub(crate) memory: RefCell<Option<Memory>>,
    pub(crate) fail_load_memory: Cell<bool>,
    pub(crate) fail_save_memory: Cell<bool>,
    pub(crate) calls: RefCell<Vec<String>>,
    pub(crate) requested_modes: RefCell<Vec<(Option<u32>, u64)>>,
    pub(crate) saved_memories: RefCell<Vec<bool>>,
    pub(crate) announced: Cell<usize>,
    pub(crate) timeouts: RefCell<Vec<PendingTimeout>>,
}

pub(crate) struct FakeRateMatchPort {
    pub(crate) state: Rc<FakeRateMatchState>,
}

impl RateMatchPort for FakeRateMatchPort {
    fn now_ms(&self) -> u64 {
        self.state.now_ms.get()
    }

    fn schedule_timeout(&self, duration: Duration, on_fire: Box<dyn FnOnce()>) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("schedule_timeout({}ms)", duration.as_millis()));
        self.state.timeouts.borrow_mut().push((duration, on_fire));
    }

    fn request_display_mode(&self, mode_id: Option<u32>, request_serial: u64) {
        self.state.calls.borrow_mut().push(format!(
            "request_display_mode({mode_id:?}, {request_serial})"
        ));
        self.state
            .requested_modes
            .borrow_mut()
            .push((mode_id, request_serial));
    }

    fn load_memory(&self) -> Option<Memory> {
        self.state.calls.borrow_mut().push("load_memory".to_owned());
        if self.state.fail_load_memory.get() {
            return None;
        }
        self.state.memory.borrow().clone()
    }

    fn save_memory(&self, memory: &Memory, lasting: bool) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("save_memory({lasting})"));
        if !self.state.fail_save_memory.get() {
            *self.state.memory.borrow_mut() = Some(memory.clone());
        }
        self.state.saved_memories.borrow_mut().push(lasting);
    }

    fn announce_prompt(&self) {
        self.state
            .calls
            .borrow_mut()
            .push("announce_prompt".to_owned());
        self.state.announced.set(self.state.announced.get() + 1);
    }
}

fn sample_display() -> Display {
    let m60 = Mode {
        id: 1,
        width: 1920,
        height: 1080,
        hz: 60.0,
        hdr: None,
    };
    let m50 = Mode {
        id: 2,
        width: 1920,
        height: 1080,
        hz: 50.0,
        hdr: None,
    };
    Display {
        identity: Some("disp-1".to_owned()),
        connection: Connection::Direct,
        active: m60.clone(),
        modes: vec![m60, m50],
        preference: Preference::Always,
    }
}

#[test]
fn rate_match_enabled_display_source_dwell_switch_and_trial_prompt() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeRateMatchState::default());
    let (owner, store) = create_root(|| {
        RateMatchStore::new(FakeRateMatchPort {
            state: Rc::clone(&state),
        })
    });

    assert!(!store.notice_shown());
    assert!(!store.prompt_open());
    assert_eq!(store.focus(), 0);
    assert!(!store.back());

    store.set_timeouts(10_000, 1_000);
    store.set_enabled(true);
    store.set_display(Some(sample_display()));
    store.set_source(Some(Source {
        token: 1,
        channel: "ch-0".to_owned(),
        eligible: true,
        height: Some(1080),
    }));
    store.set_scene(Scene {
        full_screen: true,
        multiview: false,
        focused_overlay: false,
        foreground: true,
    });
    store.pacing(iptv_presentation::rate_match::Pacing {
        token: 1,
        measured: Some(50.0),
        hdr: iptv_presentation::rate_match::Hdr::Sdr,
        speed: 1.0,
        clean: true,
        rendered: 50.0,
        presented: Some(50.0),
        uneven_share: None,
    });

    // Drain scheduled timers as virtual clock advances through dwell & notice.
    for _ in 0..5 {
        if state
            .requested_modes
            .borrow()
            .last()
            .is_some_and(|(m, _)| m.is_some())
        {
            break;
        }
        let pending: Vec<_> = state.timeouts.borrow_mut().drain(..).collect();
        if pending.is_empty() {
            break;
        }
        for (dur, cb) in pending {
            state
                .now_ms
                .set(state.now_ms.get().saturating_add(dur.as_millis() as u64));
            cb();
        }
    }

    // A mode switch must have been requested; acknowledge it and verify trial prompt / key flow.
    let (Some(mode_id), serial) = state
        .requested_modes
        .borrow()
        .last()
        .copied()
        .expect("clean 50 fps pacing must request a mode switch")
    else {
        panic!(
            "expected a concrete mode id to be requested; calls={:?} requested={:?}",
            state.calls.borrow(),
            state.requested_modes.borrow()
        );
    };
    store.acknowledged(serial, Ack::Applied, Some(mode_id));
    assert!(
        store.prompt_open(),
        "applying an unremembered mode must open the trial prompt"
    );
    assert!(state.announced.get() >= 1);
    assert_eq!(store.remaining_seconds(), 15);
    store.key(Action::MoveRight);
    assert_eq!(store.focus(), 1);
    store.key(Action::Select);
    assert!(!store.prompt_open());
    assert!(!state.saved_memories.borrow().is_empty());

    owner.dispose();
}

#[test]
fn rate_match_rejected_switch_and_missing_memory_do_not_open_prompt() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeRateMatchState::default());
    state.fail_load_memory.set(true);
    let (owner, store) = create_root(|| {
        RateMatchStore::new(FakeRateMatchPort {
            state: Rc::clone(&state),
        })
    });

    assert!(state.calls.borrow().iter().any(|c| c == "load_memory"));
    store.set_timeouts(10_000, 1_000);
    store.set_enabled(true);
    store.set_display(Some(sample_display()));
    store.set_source(Some(Source {
        token: 1,
        channel: "ch-0".to_owned(),
        eligible: true,
        height: Some(1080),
    }));
    store.set_scene(Scene {
        full_screen: true,
        multiview: false,
        focused_overlay: false,
        foreground: true,
    });
    store.pacing(iptv_presentation::rate_match::Pacing {
        token: 1,
        measured: Some(50.0),
        hdr: iptv_presentation::rate_match::Hdr::Sdr,
        speed: 1.0,
        clean: true,
        rendered: 50.0,
        presented: Some(50.0),
        uneven_share: None,
    });
    for _ in 0..5 {
        if state
            .requested_modes
            .borrow()
            .last()
            .is_some_and(|(m, _)| m.is_some())
        {
            break;
        }
        let pending: Vec<_> = state.timeouts.borrow_mut().drain(..).collect();
        if pending.is_empty() {
            break;
        }
        for (dur, cb) in pending {
            state
                .now_ms
                .set(state.now_ms.get().saturating_add(dur.as_millis() as u64));
            cb();
        }
    }
    let (Some(_mode_id), serial) = state
        .requested_modes
        .borrow()
        .last()
        .copied()
        .expect("clean 50 fps pacing must request a mode switch before rejection")
    else {
        panic!(
            "expected a concrete mode id to be requested; calls={:?} requested={:?}",
            state.calls.borrow(),
            state.requested_modes.borrow()
        );
    };

    // Rejecting the requested mode clears the pending request, leaves prompt closed,
    // and never announces.
    store.acknowledged(serial, Ack::Rejected, Some(1));
    assert!(
        matches!(
            state.requested_modes.borrow().last().copied(),
            Some((None, cleared_serial)) if cleared_serial != serial
        ),
        "rejecting a mode switch must clear the pending request: {:?}",
        state.requested_modes.borrow()
    );
    assert!(!store.prompt_open());
    assert_eq!(state.announced.get(), 0);

    owner.dispose();
}
