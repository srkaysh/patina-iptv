//! Per-window chrome state store.
//!
//! Owns window-local chrome signals: input mode (`Input`), last pointer press
//! kind, view mode (`mode::Mode`), key timing stats, exit-confirmation
//! deadline, Long-Back guard, quit confirmation choice, startup store failure
//! recovery state, and (under `test-support`) synthetic performance probe.

use std::rc::Rc;

use iptv_presentation::library_recovery::Action as RecoveryAction;
use nsh_core::prelude::*;

use crate::kit::facts::{InputFacts, SettingsFacts};
use crate::kit::{mode, ui_kit};
use crate::shell::{desktop, startup_view};
#[cfg(feature = "test-support")]
use crate::wiring::performance_probe;
use crate::{Input, Stats, ViewMode};

/// Cross-feature callbacks needed by chrome views (`quit_confirm_view`,
/// `startup_recovery_view`).
#[derive(Clone)]
pub(crate) struct ChromeHooks {
    pub(crate) quit_confirm_choose: Rc<dyn Fn(desktop::quit_confirm::Choice)>,
    pub(crate) recovery_activate: Rc<dyn Fn(RecoveryAction)>,
    pub(crate) recovery_cancel_fresh: Rc<dyn Fn()>,
    pub(crate) recovery_confirm_fresh: Rc<dyn Fn()>,
    pub(crate) recovery_covered: Rc<dyn Fn() -> bool>,
}

#[cfg(test)]
impl Default for ChromeHooks {
    fn default() -> Self {
        Self {
            quit_confirm_choose: Rc::new(|_| {}),
            recovery_activate: Rc::new(|_| {}),
            recovery_cancel_fresh: Rc::new(|| {}),
            recovery_confirm_fresh: Rc::new(|| {}),
            recovery_covered: Rc::new(|| false),
        }
    }
}

/// Typed state transitions for [`ChromeStore`].
pub(crate) enum ChromeCommand {
    SetInput(Input),
    SetLastPress(Input),
    UseLastPress,
    PointerDown {
        finger: bool,
    },
    PointerInput,
    ApplyMode(mode::Action),
    RecordKeyStat {
        elapsed_us: u128,
    },
    #[cfg(feature = "test-support")]
    SetPerformance(Option<performance_probe::Probe>),
    SetQuitConfirm(Option<desktop::quit_confirm::Choice>),
    SetStoreStartupFailure(Option<startup_view::StoreFailure>),
    BackGuardPressed,
    BackGuardLongBack(u64),
    SetExitDeadline(Option<u64>),
    ApplyLastPress,
}

/// Per-window chrome state.
#[derive(Clone, Copy)]
pub(crate) struct ChromeStore {
    input: Signal<Input>,
    last_press: Signal<Input>,
    mode: mode::Mode,
    stats: Signal<Stats>,
    #[cfg(feature = "test-support")]
    performance: Signal<Option<performance_probe::Probe>>,
    quit_confirm: Signal<Option<desktop::quit_confirm::Choice>>,
    store_startup_failure: Signal<Option<startup_view::StoreFailure>>,
    store_failure_scroll: ui_kit::FocusScroll,
    back_guard: Signal<iptv_nav::BackGuard>,
    exit_deadline: Signal<Option<u64>>,
    hooks: Stored<Rc<ChromeHooks>>,
}

impl ChromeStore {
    pub(crate) fn new(settings: SettingsFacts, hooks: ChromeHooks) -> Self {
        Self {
            last_press: signal(if crate::host::ANDROID || crate::host::IPAD {
                Input::Touch
            } else {
                Input::Pointer
            }),
            input: signal(
                if matches!(
                    idiom(),
                    nsh_core::platform::Idiom::Phone | nsh_core::platform::Idiom::Pad
                ) {
                    Input::Touch
                } else {
                    Input::Keys
                },
            ),
            mode: mode::Mode::new(settings),
            stats: signal(Stats::default()),
            #[cfg(feature = "test-support")]
            performance: signal(None),
            quit_confirm: signal(None),
            store_startup_failure: signal(None),
            store_failure_scroll: ui_kit::FocusScroll::new(),
            back_guard: signal(iptv_nav::BackGuard::default()),
            exit_deadline: signal(None),
            hooks: stored(Rc::new(hooks)),
        }
    }

    pub(crate) fn hooks(self) -> Rc<ChromeHooks> {
        self.hooks.with(|h| Rc::clone(h))
    }

    pub(crate) fn input_facts(&self) -> InputFacts {
        InputFacts::new(self.input)
    }

    pub(crate) fn input(&self) -> Input {
        self.input.get()
    }

    pub(crate) fn input_untracked(&self) -> Input {
        self.input.get_untracked()
    }

    pub(crate) fn keys_shown(&self) -> bool {
        self.input.get().key_hints()
    }

    pub(crate) fn back_controls(&self) -> bool {
        let _ = crate::kit::viewport::size();
        let remote_back = matches!(
            idiom(),
            nsh_core::platform::Idiom::Tv | nsh_core::platform::Idiom::Terminal
        );
        self.input.get().back_controls(remote_back)
    }

    pub(crate) fn mode(&self) -> ViewMode {
        self.mode.get()
    }

    /// Exclusive player controls, independent of the size of the video canvas.
    pub(crate) fn fullscreen_controls(&self) -> bool {
        self.mode() == ViewMode::Fullscreen
    }

    pub(crate) fn stats(&self) -> Stats {
        self.stats.get()
    }

    /// Whether this window's NSH reactive scope is still live (not disposed).
    pub(crate) fn is_alive(&self) -> bool {
        untracked(|| self.stats.try_get()).is_some()
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn performance_untracked(&self) -> Option<performance_probe::Probe> {
        self.performance.get_untracked()
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn record_performance_render(&self, token: u64) -> bool {
        let mut first = false;
        self.performance.update(|probe| {
            if let Some(probe) = probe {
                first = probe.record_first_render(token);
            }
        });
        first
    }

    pub(crate) fn quit_confirm(&self) -> Option<desktop::quit_confirm::Choice> {
        self.quit_confirm.get()
    }

    pub(crate) fn quit_confirm_untracked(&self) -> Option<desktop::quit_confirm::Choice> {
        self.quit_confirm.get_untracked()
    }

    pub(crate) fn store_startup_failure(&self) -> Option<startup_view::StoreFailure> {
        self.store_startup_failure.get()
    }

    pub(crate) fn store_startup_failure_untracked(&self) -> Option<startup_view::StoreFailure> {
        self.store_startup_failure.get_untracked()
    }

    pub(crate) fn has_store_startup_failure(&self) -> bool {
        self.store_startup_failure.with(Option::is_some)
    }

    pub(crate) fn store_failure_scroll(&self) -> ui_kit::FocusScroll {
        self.store_failure_scroll
    }

    pub(crate) fn back_guard_armed(&self) -> bool {
        self.back_guard.with_untracked(iptv_nav::BackGuard::armed)
    }

    pub(crate) fn back_guard_armed_reactive(&self) -> bool {
        self.back_guard.with(iptv_nav::BackGuard::armed)
    }

    pub(crate) fn expire_back_guard(&self, now_ms: u64) -> bool {
        let mut expired = false;
        self.back_guard.update(|g| expired = g.expire(now_ms));
        expired
    }

    pub(crate) fn take_back_guard(&self, now_ms: u64) -> bool {
        let mut swallowed = false;
        self.back_guard.update(|g| swallowed = g.take(now_ms));
        swallowed
    }

    pub(crate) fn exit_deadline(&self) -> Option<u64> {
        self.exit_deadline.get()
    }

    pub(crate) fn exit_deadline_untracked(&self) -> Option<u64> {
        self.exit_deadline.get_untracked()
    }

    pub(crate) fn apply(&self, cmd: ChromeCommand) {
        match cmd {
            ChromeCommand::SetInput(input) => self.input.set(input),
            ChromeCommand::SetLastPress(input) => self.last_press.set(input),
            ChromeCommand::UseLastPress => {
                self.input.set(self.last_press.get_untracked());
            }
            ChromeCommand::PointerDown { finger } => {
                self.last_press.set(Input::of_press(finger));
            }
            ChromeCommand::PointerInput => {
                if self.input.get_untracked() != Input::Pointer {
                    self.last_press.set(Input::Pointer);
                    self.input.set(Input::Pointer);
                }
            }
            ChromeCommand::ApplyMode(action) => self.mode.apply(action),
            ChromeCommand::RecordKeyStat { elapsed_us } => {
                self.stats.update(|s| {
                    s.keys += 1;
                    s.last_us = elapsed_us;
                    s.max_us = s.max_us.max(elapsed_us);
                });
            }
            #[cfg(feature = "test-support")]
            ChromeCommand::SetPerformance(probe) => self.performance.set(probe),
            ChromeCommand::SetQuitConfirm(choice) => self.quit_confirm.set(choice),
            ChromeCommand::SetStoreStartupFailure(failure) => {
                self.store_startup_failure.set(failure);
            }
            ChromeCommand::BackGuardPressed => {
                self.back_guard.update(iptv_nav::BackGuard::pressed);
            }
            ChromeCommand::BackGuardLongBack(now_ms) => {
                self.back_guard.update(|g| g.long_back(now_ms));
            }
            ChromeCommand::SetExitDeadline(deadline) => self.exit_deadline.set(deadline),
            ChromeCommand::ApplyLastPress => {
                self.input.set(self.last_press.get_untracked());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_store_tracks_input_mode_and_disposal_liveness() {
        #[component]
        fn Probe() -> impl IntoElement {
            let settings = SettingsFacts::new(signal(0));
            let store = ChromeStore::new(settings, ChromeHooks::default());
            assert!(store.is_alive());
            store.apply(ChromeCommand::PointerDown { finger: true });
            store.apply(ChromeCommand::SetExitDeadline(None));
            store.apply(ChromeCommand::ApplyLastPress);
            assert_eq!(store.input_untracked(), Input::Touch);
            store.apply(ChromeCommand::RecordKeyStat { elapsed_us: 420 });
            assert_eq!(store.stats().keys, 1);
            assert_eq!(store.stats().max_us, 420);
            view().child(text("verified"))
        }
        let mut app = crate::test_support::headless::Headless::start(
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<Probe>()),
        )
        .unwrap();
        app.wait_for("text:verified").unwrap();
        drop(app);
    }
}
