//! Standalone store for per-window picture-in-picture state.

use std::rc::Rc;

use iptv_presentation::capabilities;
use iptv_presentation::pip::{Change, OnLeave, Pip};
use nsh_core::prelude::*;

/// Cross-owner hooks for [`PipStore`].
#[derive(Clone)]
pub(crate) struct PipHooks {
    pub(crate) now_ms: Rc<dyn Fn() -> u64>,
    pub(crate) paused: Rc<dyn Fn() -> bool>,
    pub(crate) video_size: Rc<dyn Fn() -> Option<(u32, u32)>>,
    pub(crate) listen_choice: Rc<dyn Fn() -> bool>,
    pub(crate) listen_heard: Rc<dyn Fn() -> bool>,
    pub(crate) listen_sounding: Rc<dyn Fn() -> bool>,
    pub(crate) listen_select: Rc<dyn Fn()>,
    pub(crate) toggle_paused: Rc<dyn Fn()>,
    /// Whether the window's previous and next channel buttons mean
    /// something: a channel plays, not a movie, an episode or a recording.
    pub(crate) zappable: Rc<dyn Fn() -> bool>,
    pub(crate) zap: Rc<dyn Fn(isize)>,
    pub(crate) exit_back_to_app: Rc<dyn Fn()>,
    pub(crate) exit_close: Rc<dyn Fn()>,
}

/// Per-window store for picture-in-picture state (`iptv_presentation::pip::Pip`).
#[derive(Clone, Copy)]
pub(crate) struct PipStore {
    state: Signal<Pip>,
    is_main_window: bool,
    hooks: Stored<PipHooks>,
}

impl PipStore {
    pub(crate) fn new(is_main_window: bool, hooks: PipHooks) -> Self {
        Self {
            state: signal(Pip::default()),
            is_main_window,
            hooks: stored(hooks),
        }
    }

    pub(crate) fn is_main_window(self) -> bool {
        self.is_main_window
    }

    fn hooks(self) -> PipHooks {
        self.hooks.with(|h| h.clone())
    }

    pub(crate) fn now_ms(self) -> u64 {
        (self.hooks().now_ms)()
    }

    pub(crate) fn paused(self) -> bool {
        (self.hooks().paused)()
    }

    pub(crate) fn video_size(self) -> Option<(u32, u32)> {
        (self.hooks().video_size)()
    }

    pub(crate) fn zappable(self) -> bool {
        (self.hooks().zappable)()
    }

    pub(crate) fn listen_choice(self) -> bool {
        (self.hooks().listen_choice)()
    }

    pub(crate) fn listen_heard(self) -> bool {
        (self.hooks().listen_heard)()
    }

    pub(crate) fn listen_sounding(self) -> bool {
        (self.hooks().listen_sounding)()
    }

    pub(crate) fn listen_select(self) {
        (self.hooks().listen_select)();
    }

    pub(crate) fn toggle_paused(self) {
        (self.hooks().toggle_paused)();
    }

    pub(crate) fn zap(self, delta: isize) {
        (self.hooks().zap)(delta);
    }

    pub(crate) fn exit_back_to_app(self) {
        (self.hooks().exit_back_to_app)();
    }

    pub(crate) fn exit_close(self) {
        (self.hooks().exit_close)();
    }

    pub(crate) fn in_window(self) -> bool {
        self.state.with(Pip::in_window)
    }

    pub(crate) fn in_window_untracked(self) -> bool {
        self.state.with_untracked(Pip::in_window)
    }

    pub(crate) fn active(self) -> bool {
        self.state.with(|p| p.active)
    }

    pub(crate) fn beside_app(self, is_ipad: bool) -> bool {
        is_ipad && self.state.with(|p| p.active && !p.separate)
    }

    pub(crate) fn ui_shown(self) -> bool {
        self.state.with(Pip::ui_shown)
    }

    pub(crate) fn supported(self) -> bool {
        self.state.with(|p| p.supported)
    }

    pub(crate) fn offered_in_strip(self) -> bool {
        self.state.with(|p| !p.reported || p.supported)
    }

    pub(crate) fn can_enter(self, playing: bool) -> bool {
        self.state.with(|p| p.can_enter(playing))
    }

    pub(crate) fn disabled_reason(self, playing: bool) -> Option<capabilities::Reason> {
        self.state.with(|p| capabilities::pip(p, playing).reason())
    }

    pub(crate) fn disabled_reason_untracked(self, playing: bool) -> Option<capabilities::Reason> {
        self.state
            .with_untracked(|p| capabilities::pip(p, playing).reason())
    }

    /// The `pip` prop's `auto`, `enter` and `dismiss`.
    pub(crate) fn prop(self, on_leave: OnLeave, playing: bool) -> (bool, u64, u64) {
        self.state
            .with(|p| (p.auto_enter(on_leave, playing), p.requests, p.dismissals))
    }

    pub(crate) fn system_window(self) -> bool {
        self.state.with(Pip::system_window)
    }

    /// Asks the host to close the system's window, if it is open.
    pub(crate) fn dismiss(self) -> bool {
        let mut next = self.state.get_untracked();
        let asked = next.dismiss();
        if asked {
            self.state.set(next);
        }
        asked
    }

    pub(crate) fn configure_desktop(self) {
        self.state.update(|p| {
            p.separate = true;
            p.report(true, false, false);
        });
    }

    pub(crate) fn configure_unsupported(self) {
        self.state.update(|p| {
            p.report(false, false, false);
        });
    }

    pub(crate) fn request(self, playing: bool) -> bool {
        let mut asked = false;
        self.state.update(|p| asked = p.request(playing));
        asked
    }

    /// Applies a host `pip` state report. Returns `Some((change, supported))`
    /// only when the state actually changed.
    pub(crate) fn apply_report(
        self,
        supported: bool,
        tv: bool,
        active: bool,
    ) -> Option<(Change, bool)> {
        let current = self.state.get_untracked();
        let mut next = current;
        let change = next.report(supported, tv, active);
        if next == current {
            return None;
        }
        self.state.set(next);
        Some((change, next.supported))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::create_root;

    #[test]
    fn desktop_android_and_ipad_pip_states_stay_distinct() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, store) = create_root(|| {
            PipStore::new(
                true,
                PipHooks {
                    now_ms: Rc::new(|| 0),
                    paused: Rc::new(|| false),
                    video_size: Rc::new(|| None),
                    listen_choice: Rc::new(|| false),
                    listen_heard: Rc::new(|| false),
                    listen_sounding: Rc::new(|| false),
                    listen_select: Rc::new(|| {}),
                    toggle_paused: Rc::new(|| {}),
                    zappable: Rc::new(|| true),
                    zap: Rc::new(|_| {}),
                    exit_back_to_app: Rc::new(|| {}),
                    exit_close: Rc::new(|| {}),
                },
            )
        });

        assert!(!store.supported());
        assert!(store.offered_in_strip());
        assert!(store.ui_shown());

        // Android / iPad in-activity PiP (separate == false).
        assert_eq!(
            store.apply_report(true, false, false),
            Some((Change::None, true))
        );
        assert!(store.supported());
        assert!(store.can_enter(true));
        assert!(store.request(true));
        assert_eq!(
            store.apply_report(true, false, true),
            Some((Change::Entered, true))
        );
        assert!(store.active());
        assert!(!store.in_window());
        assert!(store.beside_app(true));
        assert!(!store.beside_app(false));
        assert!(!store.ui_shown());

        // Leaving PiP restores ui_shown.
        assert_eq!(
            store.apply_report(true, false, false),
            Some((Change::Left, true))
        );
        assert!(store.ui_shown());

        // Desktop compact window sets separate = true -> in_window() becomes true when active.
        store.configure_desktop();
        assert_eq!(
            store.apply_report(true, false, true),
            Some((Change::Entered, true))
        );
        assert!(store.in_window());
        assert!(!store.beside_app(true));

        owner.dispose();
    }
}
