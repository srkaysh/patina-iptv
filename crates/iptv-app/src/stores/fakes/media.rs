//! Fake `MediaPort` and store tests for [`MediaStore`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use iptv_core::cast::Command as CastCommand;
use iptv_presentation::sound::Volume;
use nsh_core::element::{Runtime, create_root};

use crate::stores::media::{MediaHooks, MediaPort, MediaStore};

type PendingTimeout = (Duration, Box<dyn FnOnce()>);

#[derive(Default)]
pub(crate) struct FakeMediaState {
    pub(crate) now_ms: Cell<u64>,
    pub(crate) drop_timeouts: Cell<bool>,
    pub(crate) cast_intercepts: Cell<bool>,
    pub(crate) silenced: Cell<bool>,
    pub(crate) calls: RefCell<Vec<String>>,
    pub(crate) cast_commands: RefCell<Vec<CastCommand>>,
    pub(crate) listen_calls: Cell<usize>,
    pub(crate) stop_calls: Cell<usize>,
    pub(crate) timeouts: RefCell<Vec<PendingTimeout>>,
}

pub(crate) struct FakeMediaPort {
    pub(crate) state: Rc<FakeMediaState>,
}

impl MediaPort for FakeMediaPort {
    fn now_ms(&self) -> u64 {
        self.state.now_ms.get()
    }

    fn schedule_timeout(&self, duration: Duration, on_fire: Box<dyn FnOnce()>) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("schedule_timeout({}ms)", duration.as_millis()));
        if !self.state.drop_timeouts.get() {
            self.state.timeouts.borrow_mut().push((duration, on_fire));
        }
    }
}

fn hooks(state: &Rc<FakeMediaState>) -> MediaHooks {
    let s1 = Rc::clone(state);
    let s2 = Rc::clone(state);
    let s3 = Rc::clone(state);
    let s4 = Rc::clone(state);
    MediaHooks {
        cast_volume: Rc::new(move |cmd| {
            s1.cast_commands.borrow_mut().push(cmd);
            s1.cast_intercepts.get()
        }),
        silenced: Rc::new(move || s2.silenced.get()),
        main_sound_on: Rc::new(move || s3.listen_calls.set(s3.listen_calls.get() + 1)),
        stop_playback: Rc::new(move || s4.stop_calls.set(s4.stop_calls.get() + 1)),
    }
}

#[test]
fn media_volume_mute_delay_and_sleep_timer_fire_stop_playback() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeMediaState::default());
    let (owner, store) = create_root(|| {
        MediaStore::new(
            FakeMediaPort {
                state: Rc::clone(&state),
            },
            hooks(&state),
        )
    });

    store.seed(
        Volume {
            level: 50,
            muted: false,
        },
        120,
    );
    assert_eq!(store.volume_level(), 50);
    assert_eq!(store.audible_volume(), 50);
    assert_eq!(store.delay_ms(), 120);

    store.step_volume(true);
    assert!(store.volume_level() > 50);
    store.toggle_mute();
    assert!(store.is_muted());
    assert_eq!(store.audible_volume(), 0);

    // Arm 15-minute sleep timer, advance virtual clock, and fire scheduled timeout.
    store.set_sleep(Some(15));
    assert_eq!(store.sleep_minutes_untracked(), Some(15));
    assert_eq!(store.sleep_remaining_minutes(), Some(15));
    assert_eq!(state.timeouts.borrow().len(), 1);
    let (dur, cb) = state.timeouts.borrow_mut().remove(0);
    state.now_ms.set(dur.as_millis() as u64);
    cb();
    assert_eq!(state.stop_calls.get(), 1);
    assert_eq!(store.sleep_minutes_untracked(), None);

    owner.dispose();
}

#[test]
fn media_cast_intercept_dropped_timeout_and_canceled_sleep_do_not_stop_playback() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeMediaState::default());
    let (owner, store) = create_root(|| {
        MediaStore::new(
            FakeMediaPort {
                state: Rc::clone(&state),
            },
            hooks(&state),
        )
    });

    // 1. Cast intercept routes volume away from local level.
    store.seed(
        Volume {
            level: 40,
            muted: false,
        },
        0,
    );
    state.cast_intercepts.set(true);
    store.set_volume(80);
    assert_eq!(store.volume_level(), 40);
    assert!(!state.cast_commands.borrow().is_empty());

    // 2. Dropped timer scheduling prevents fire_if_due from running.
    state.drop_timeouts.set(true);
    store.set_sleep(Some(10));
    assert!(state.timeouts.borrow().is_empty());
    assert_eq!(state.stop_calls.get(), 0);

    // 3. Canceled sleep timer ignores its stale timeout callback even past deadline.
    state.drop_timeouts.set(false);
    store.set_sleep(Some(5));
    let (dur, cb) = state.timeouts.borrow_mut().remove(0);
    store.set_sleep(None);
    state.now_ms.set(dur.as_millis() as u64);
    cb();
    assert_eq!(state.stop_calls.get(), 0);

    owner.dispose();
}
