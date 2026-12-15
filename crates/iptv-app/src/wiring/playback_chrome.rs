//! Playback controls owned by the window that constructed them.
use crate::Input;
use crate::kit::mode::Action;
use crate::stores::chrome::{ChromeCommand, ChromeStore};

#[derive(Clone, Copy)]
pub(crate) struct PlaybackChrome(ChromeStore);

impl PlaybackChrome {
    pub(crate) fn new(store: ChromeStore) -> Self {
        Self(store)
    }

    pub(crate) fn fullscreen_controls(self) -> bool {
        self.0.is_alive() && self.0.fullscreen_controls()
    }

    pub(crate) fn apply_mode(self, action: Action) {
        if self.0.is_alive() {
            self.0.apply(ChromeCommand::ApplyMode(action));
        }
    }

    pub(crate) fn start_pointer_input(self) {
        if self.0.is_alive() {
            self.0.apply(ChromeCommand::SetInput(Input::Pointer));
            self.0.apply(ChromeCommand::SetLastPress(Input::Pointer));
        }
    }

    /// Record a pointer press before the pressed control hears it.
    pub(crate) fn pointer_down(self, event: &nsh_core::TouchEvent) {
        if event.phase == nsh_core::TouchPhase::Start
            && let Some(point) = event.points.iter().find(|p| p.changed)
            && self.0.is_alive()
        {
            self.0.apply(ChromeCommand::PointerDown {
                finger: point.pointer_type == nsh_core::prelude::PointerType::Touch,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, ChromeCommand, ChromeStore, Input, PlaybackChrome};
    use crate::kit::facts::SettingsFacts;
    use crate::stores::chrome::ChromeHooks;
    use nsh_core::prelude::*;

    #[test]
    fn captured_controls_follow_window_mode_changes() {
        #[component]
        fn Probe() -> impl IntoElement {
            let store = ChromeStore::new(SettingsFacts::new(signal(0)), ChromeHooks::default());
            let controls = PlaybackChrome::new(store);
            let visible = computed(move || controls.fullscreen_controls());
            assert!(!visible.get());
            controls.apply_mode(Action::EnterFullscreen);
            assert!(visible.get());
            store.apply(ChromeCommand::ApplyMode(Action::ReturnToBrowse));
            assert!(!visible.get());

            let (secondary, local) = nsh_core::element::create_root(|| {
                ChromeStore::new(SettingsFacts::new(signal(0)), ChromeHooks::default())
            });
            let closing = PlaybackChrome::new(local);
            store.apply(ChromeCommand::SetInput(Input::Touch));
            local.apply(ChromeCommand::SetLastPress(Input::Touch));
            closing.start_pointer_input();
            assert_eq!(local.input_untracked(), Input::Pointer);
            local.apply(ChromeCommand::UseLastPress);
            assert_eq!(local.input_untracked(), Input::Pointer);
            closing.apply_mode(Action::EnterFullscreen);
            assert!(closing.fullscreen_controls());
            secondary.dispose();
            closing.start_pointer_input();
            closing.apply_mode(Action::EnterFullscreen);
            assert!(!closing.fullscreen_controls());
            assert!(!visible.get());
            assert_eq!(store.input_untracked(), Input::Touch);
            view().child(text("checked controls"))
        }
        let config = nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<Probe>());
        let mut app = crate::test_support::headless::Headless::start_controlled(config).unwrap();
        app.wait_for("text:checked controls").unwrap();
    }
}
