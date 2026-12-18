//! Standalone store for per-window sound controls (volume, mute, audio delay)
//! and the sleep timer.

use std::rc::Rc;
use std::time::Duration;

use iptv_core::cast::Command as CastCommand;
use iptv_presentation::player_options::SleepTimer;
use iptv_presentation::sound::{VOLUME_STEP, Volume};
use nsh_core::prelude::*;

/// Host port for clock reads and sleep-timer scheduling.
pub(crate) trait MediaPort {
    /// Current monotonic app time in milliseconds.
    fn now_ms(&self) -> u64;
    /// Schedules `on_fire` to run after `duration`.
    fn schedule_timeout(&self, duration: Duration, on_fire: Box<dyn FnOnce()>);
}

/// Cross-feature callbacks for [`MediaStore`].
#[derive(Clone)]
pub(crate) struct MediaHooks {
    pub(crate) cast_volume: Rc<dyn Fn(CastCommand) -> bool>,
    pub(crate) silenced: Rc<dyn Fn() -> bool>,
    pub(crate) main_sound_on: Rc<dyn Fn()>,
    pub(crate) stop_playback: Rc<dyn Fn()>,
}

/// Per-window sound and sleep-timer store.
#[derive(Clone, Copy)]
pub(crate) struct MediaStore {
    volume: Signal<Volume>,
    delay_ms: Signal<i32>,
    sleep: Signal<SleepTimer>,
    port: Stored<Rc<dyn MediaPort>>,
    hooks: Stored<MediaHooks>,
}

impl MediaStore {
    pub(crate) fn new(port: impl MediaPort + 'static, hooks: MediaHooks) -> Self {
        Self {
            volume: signal(Volume::default()),
            delay_ms: signal(0),
            sleep: signal(SleepTimer::default()),
            port: stored(Rc::new(port) as Rc<dyn MediaPort>),
            hooks: stored(hooks),
        }
    }

    fn port(self) -> Rc<dyn MediaPort> {
        self.port.with(|p| Rc::clone(p))
    }

    fn hooks(self) -> MediaHooks {
        self.hooks.with(|h| h.clone())
    }

    /// Seeds initial volume and audio delay (used when opening a secondary player window).
    pub(crate) fn seed(self, volume: Volume, delay_ms: i32) {
        self.volume.set(volume);
        self.delay_ms.set(delay_ms);
    }

    pub(crate) fn volume(self) -> Volume {
        self.volume.get()
    }

    pub(crate) fn volume_level(self) -> u8 {
        self.volume.with(|v| v.level)
    }

    pub(crate) fn is_local_muted(self) -> bool {
        self.volume.with(|v| v.muted)
    }

    /// Whether this player is effectively muted, including audio ownership by another window.
    pub(crate) fn is_muted(self) -> bool {
        self.volume.with(|v| v.muted) || (self.hooks().silenced)()
    }

    /// The level currently audible on this player, including audio ownership.
    pub(crate) fn audible_volume(self) -> u8 {
        if self.is_muted() {
            0
        } else {
            self.volume.with(|v| v.level)
        }
    }

    pub(crate) fn delay_ms(self) -> i32 {
        self.delay_ms.get()
    }

    pub(crate) fn delay_ms_untracked(self) -> i32 {
        self.delay_ms.get_untracked()
    }

    pub(crate) fn set_delay_ms(self, ms: i32) {
        self.delay_ms.set(ms);
    }

    /// Updates only the local mute flag (used when syncing secondary-window audio ownership).
    pub(crate) fn set_local_muted(self, muted: bool) {
        if self.volume.with_untracked(|v| v.muted) != muted {
            self.volume.update(|v| v.muted = muted);
        }
    }

    /// Clears local mute if currently muted (used when audio focus returns to the main window).
    pub(crate) fn unmute_if_muted(self) {
        self.set_local_muted(false);
    }

    pub(crate) fn step_volume(self, up: bool) {
        let delta = if up { VOLUME_STEP } else { -VOLUME_STEP };
        if (self.hooks().cast_volume)(CastCommand::StepVolume(delta as i8)) {
            return;
        }
        self.change_volume(|v| v.step(delta));
        self.log_volume();
    }

    pub(crate) fn toggle_mute(self) {
        if (self.hooks().cast_volume)(CastCommand::ToggleMute) {
            return;
        }
        let muted = !untracked(|| self.is_muted());
        self.change_volume(|v| v.muted = muted);
        self.log_volume();
    }

    pub(crate) fn set_volume(self, level: i32) {
        if (self.hooks().cast_volume)(CastCommand::Volume(level.clamp(0, 100) as u8)) {
            return;
        }
        self.change_volume(|v| v.set(level));
    }

    pub(crate) fn sleep_minutes_untracked(self) -> Option<u32> {
        self.sleep.with_untracked(|t| t.minutes())
    }

    pub(crate) fn sleep_remaining_minutes(self) -> Option<u64> {
        let now = self.port().now_ms();
        self.sleep.with(|t| t.remaining_minutes(now))
    }

    pub(crate) fn set_sleep(self, minutes: Option<u32>) {
        match minutes {
            None => self.sleep.update(|t| t.cancel()),
            Some(minutes) => {
                let port = self.port();
                let now = port.now_ms();
                self.sleep.update(|t| t.set(minutes, now));
                port.schedule_timeout(
                    Duration::from_secs(u64::from(minutes) * 60),
                    Box::new(move || {
                        let mut fired = false;
                        let now = self.port().now_ms();
                        self.sleep.update(|t| fired = t.fire_if_due(now));
                        if fired {
                            log::info!("iptv sleep timer: stopping playback");
                            (self.hooks().stop_playback)();
                        }
                    }),
                );
            }
        }
    }

    fn change_volume(self, change: impl FnOnce(&mut Volume)) {
        batch(|| {
            self.volume.update(change);
            if !self.volume.with_untracked(|v| v.muted) {
                (self.hooks().main_sound_on)();
            }
        });
    }

    fn log_volume(self) {
        let v = self.volume.get_untracked();
        log::info!(
            "iptv volume: {}%{}",
            v.level,
            if v.muted { ", muted" } else { "" }
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::create_root;
    use std::cell::{Cell, RefCell};

    type ScheduledTimer = (Duration, Box<dyn FnOnce()>);

    #[derive(Default)]
    struct FakeMediaPort {
        now_ms: Cell<u64>,
        timers: RefCell<Vec<ScheduledTimer>>,
    }

    impl FakeMediaPort {
        fn advance_and_fire(&self, ms: u64) {
            self.now_ms.set(self.now_ms.get() + ms);
            let pending: Vec<_> = self.timers.borrow_mut().drain(..).collect();
            for (_, cb) in pending {
                cb();
            }
        }
    }

    impl MediaPort for Rc<FakeMediaPort> {
        fn now_ms(&self) -> u64 {
            self.now_ms.get()
        }

        fn schedule_timeout(&self, duration: Duration, on_fire: Box<dyn FnOnce()>) {
            self.timers.borrow_mut().push((duration, on_fire));
        }
    }

    #[test]
    fn volume_mute_cast_intercept_and_audible_window_ownership() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let port = Rc::new(FakeMediaPort::default());
        let cast_commands = Rc::new(RefCell::new(Vec::new()));
        let cast_intercepts = Rc::new(Cell::new(false));
        let other_audible = Rc::new(Cell::new(false));
        let main_sound_on_calls = Rc::new(Cell::new(0usize));

        let (owner, store) = create_root(|| {
            MediaStore::new(
                Rc::clone(&port),
                MediaHooks {
                    cast_volume: {
                        let cmds = Rc::clone(&cast_commands);
                        let intercepts = Rc::clone(&cast_intercepts);
                        Rc::new(move |cmd| {
                            cmds.borrow_mut().push(cmd);
                            intercepts.get()
                        })
                    },
                    silenced: {
                        let other = Rc::clone(&other_audible);
                        Rc::new(move || other.get())
                    },
                    main_sound_on: {
                        let calls = Rc::clone(&main_sound_on_calls);
                        Rc::new(move || calls.set(calls.get() + 1))
                    },
                    stop_playback: Rc::new(|| {}),
                },
            )
        });

        store.set_volume(60);
        assert_eq!(store.audible_volume(), 60);
        assert_eq!(main_sound_on_calls.get(), 1);

        // When another window is audible, main reports muted / audible_volume == 0.
        other_audible.set(true);
        assert!(store.is_muted());
        assert_eq!(store.audible_volume(), 0);
        // Toggling mute unmutes and reclaims main audio focus.
        store.toggle_mute();
        assert!(!store.is_local_muted());
        assert_eq!(main_sound_on_calls.get(), 2);

        // When cast intercepts volume commands, local volume stays untouched.
        other_audible.set(false);
        cast_intercepts.set(true);
        store.step_volume(false);
        assert_eq!(store.volume_level(), 60);
        assert_eq!(cast_commands.borrow().len(), 3);

        owner.dispose();
    }

    #[test]
    fn sleep_timer_fires_only_when_due_and_not_cancelled() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let port = Rc::new(FakeMediaPort::default());
        let stopped = Rc::new(Cell::new(0usize));

        let (owner, store) = create_root(|| {
            MediaStore::new(
                Rc::clone(&port),
                MediaHooks {
                    cast_volume: Rc::new(|_| false),
                    silenced: Rc::new(|| false),
                    main_sound_on: Rc::new(|| {}),
                    stop_playback: {
                        let stopped = Rc::clone(&stopped);
                        Rc::new(move || stopped.set(stopped.get() + 1))
                    },
                },
            )
        });

        store.set_sleep(Some(15));
        assert_eq!(store.sleep_minutes_untracked(), Some(15));
        assert_eq!(store.sleep_remaining_minutes(), Some(15));

        // Cancelling prevents the already-scheduled timeout from stopping playback.
        store.set_sleep(None);
        assert_eq!(store.sleep_minutes_untracked(), None);
        port.advance_and_fire(15 * 60 * 1000);
        assert_eq!(stopped.get(), 0);

        // A live timer fires when its deadline is reached.
        store.set_sleep(Some(5));
        port.advance_and_fire(5 * 60 * 1000);
        assert_eq!(stopped.get(), 1);

        owner.dispose();
    }
}
