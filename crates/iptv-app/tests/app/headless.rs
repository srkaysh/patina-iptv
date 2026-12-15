//! App-specific headless test helpers built as an extension trait on
//! [`iptv_test_headless::Headless`].

pub use iptv_test_headless::{
    FROZEN_CLOCK_ADVICE, Headless, IMPORT, PROGRESS_FRAME, add_frozen_clock_note,
    format_frozen_clock_note, format_wait_diagnostics,
};

use nsh_core::PayloadValue;
use nsh_core::keymap::{KeyMatch, Keymap, Keystroke};
use nsh_core::{EventKind, EventPayload, KeyEvent, ROOT_ID};
use nsh_tv::RemoteKey;
use std::time::Duration;

/// A raw remote key phase ([`AppHeadlessExt::remote_phase`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyPhase {
    Down,
    Repeat,
    Up,
    /// A platform-cancelled key-up, with no tap or hold action.
    Cancel,
}

/// App-aware navigation, settings, play-bar, and TV-remote helpers for
/// [`Headless`].
#[allow(dead_code)]
pub trait AppHeadlessExt {
    /// Assert UI quiescence after a transition has already been acknowledged.
    #[track_caller]
    fn assert_quiet(&mut self, quiet: Duration);

    /// Open groups through the retained navigation, corner Back or keyboard route.
    fn open_guide_groups(&mut self) -> Result<(), String>;

    /// Settings → Playlists (the rail's Settings, then its Playlists page).
    fn open_settings_playlists(&mut self) -> Result<(), String>;

    /// Open a source's full management controls in Settings → Playlists.
    fn open_playlist_actions(&mut self, name: &str) -> Result<(), String>;

    /// Sorted visible texts inside a panel node identified by `panel_id`.
    fn panel_texts(&self, panel_id: &str) -> Vec<String>;

    /// Closes the settings after any playlist task has finished.
    fn close_settings(&mut self) -> Result<(), String>;

    /// Presses a play-bar action directly or via the More chooser.
    fn play_bar_option(&mut self, name: &str) -> Result<(), String>;

    /// Auto-repeat a named shortcut in the main window, outside text input.
    fn repeat_key_binding(&mut self, key: &str, keymap: &Keymap) -> Result<KeyMatch, String>;

    /// Deliver a hardware-only remote key through the mounted raw listener.
    fn press_remote(&mut self, key: RemoteKey) -> Result<(), String>;

    /// Route a remote event to the app root or a specific auxiliary root.
    fn press_remote_in(&mut self, key: RemoteKey, test_id: Option<&str>) -> Result<(), String>;

    /// One raw phase of a remote key as Android reports it.
    fn remote_phase(&mut self, key: RemoteKey, phase: KeyPhase) -> Result<(), String>;

    /// Like [`Self::remote_phase`], with a monotonic source timestamp (ms).
    fn remote_phase_timed(
        &mut self,
        key: RemoteKey,
        phase: KeyPhase,
        event_ms: u64,
    ) -> Result<(), String>;

    /// Queues a timed remote key phase onto the engine without settling first.
    fn queue_remote_phase_timed(
        &mut self,
        key: RemoteKey,
        phase: KeyPhase,
        event_ms: u64,
    ) -> Result<(), String>;

    /// Blurs the mounted app root (simulating focus loss while a hold is pending).
    fn remote_blur(&mut self) -> Result<(), String>;

    /// A quick tap of a remote key: down and up at the same instant.
    fn remote_tap(&mut self, key: RemoteKey) -> Result<(), String>;

    /// A quick tap of a raw DOM key name through the mounted raw key listener.
    fn raw_key_tap(&mut self, name: &'static str) -> Result<(), String>;
}

fn remote_input_root(app: &Headless) -> Result<nsh_core::NodeId, String> {
    let nodes = app.screen().layout_nodes();
    nodes
        .iter()
        .find(|node| node.test_id.as_deref() == Some("remote-input-root"))
        .or_else(|| {
            nodes
                .iter()
                .find(|node| node.id != ROOT_ID && node.parent == ROOT_ID)
        })
        .map(|node| node.id)
        .ok_or_else(|| "missing mounted app root".to_owned())
}

fn remote_phase_with(
    app: &mut Headless,
    key: RemoteKey,
    phase: KeyPhase,
    event_ms: Option<u64>,
    settle: bool,
) -> Result<(), String> {
    app.ready_for_input()?;
    let mut event = KeyEvent::default();
    let name = match key {
        RemoteKey::Up => "ArrowUp",
        RemoteKey::Down => "ArrowDown",
        RemoteKey::Left => "ArrowLeft",
        RemoteKey::Right => "ArrowRight",
        RemoteKey::Ok => "Enter",
        RemoteKey::Menu => "ContextMenu",
        RemoteKey::PlayPause => "MediaPlayPause",
        RemoteKey::Pause => "MediaPause",
        RemoteKey::Previous => "MediaTrackPrevious",
        RemoteKey::Back => "GoBack",
        RemoteKey::Digit(d) => ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"][d as usize],
        _ => nsh_tv::transport::TABLE
            .iter()
            .find(|entry| entry.key == key)
            .map(|entry| entry.dom_code)
            .ok_or_else(|| format!("missing raw phase event for {key:?}"))?,
    };
    event.key = if nsh_tv::transport::TABLE
        .iter()
        .any(|entry| entry.key == key)
    {
        "Unidentified"
    } else {
        name
    }
    .into();
    event.code = match key {
        RemoteKey::Digit(d) => format!("Digit{d}").into(),
        _ => name.into(),
    };
    event.repeat = phase == KeyPhase::Repeat;
    event.cancelled = phase == KeyPhase::Cancel;
    if let Some(event_ms) = event_ms {
        event.timestamp = event_ms as f64;
    }
    let root_id = remote_input_root(app)?;
    app.step(format!("remote {key:?} {phase:?}"));
    let kind = match phase {
        KeyPhase::Up | KeyPhase::Cancel => EventKind::KeyUp,
        KeyPhase::Down | KeyPhase::Repeat => EventKind::KeyDown,
    };
    app.engine()
        .control()
        .dispatch_event(root_id, kind, EventPayload::Key(event));
    if settle {
        app.settle();
        app.wait(Duration::ZERO)?;
    }
    Ok(())
}

impl AppHeadlessExt for Headless {
    fn assert_quiet(&mut self, quiet: Duration) {
        assert!(
            self.idle(quiet).unwrap(),
            "UI never became quiet for {quiet:?}"
        );
    }

    fn open_guide_groups(&mut self) -> Result<(), String> {
        self.ready_for_input()?;
        if self.screen().layout_nodes().iter().any(|node| {
            node.test_id.as_deref() == Some("guide-groups") && node.bounds.size.width.0 > 0.0
        }) {
            // Live TV is the second rail destination in every language. It
            // restores group focus and activates the main window without tuning.
            return self.press("id:navigation-rail >> role:tab >> nth=1");
        }
        let back = "id:guide-corner-back >> label:Groups";
        if self.screen().matches(back)? {
            self.press(back)
        } else {
            self.press_key("tab")
        }
    }

    fn open_settings_playlists(&mut self) -> Result<(), String> {
        self.ready_for_input()?;
        let page = "id:settings-content >> role:tab[Playlists]";
        if !self.screen().matches(page)? {
            let item = "id:navigation-rail >> label:Settings";
            if !self.screen().matches(item)? {
                self.open_guide_groups()?;
                self.wait_for(item)?;
            }
            self.press(item)?;
            self.wait_for(page)?;
        }
        self.press(page)?;
        // Its rows: the playlists first (many push the commands below).
        self.wait_until("the Playlists page", Duration::from_secs(5), |screen| {
            screen
                .matches("id:settings-content >> text:Add a playlist")
                .unwrap_or(false)
                || screen
                    .matches("id:settings-content >> role:checkbox")
                    .unwrap_or(false)
        })
    }

    fn open_playlist_actions(&mut self, name: &str) -> Result<(), String> {
        if !self.screen().matches("id:playlists-screen")? {
            self.open_settings_playlists()?;
            let manage = "id:settings-content >> text:Manage playlists";
            if !self.screen().matches(manage)? {
                self.press_key("right")?;
                while !self.screen().matches(manage)? {
                    let previous = self.panel_texts("settings-content");
                    self.press_key("pagedown")?;
                    if previous == self.panel_texts("settings-content") {
                        break;
                    }
                }
            }
            self.press(manage)?;
        }
        let list = "id:playlists-list";
        let source = format!("{list} >> text:{name}");
        self.wait_for(list)?;
        if !self.screen().matches(&source)? {
            let half_page = self
                .screen()
                .layout_nodes()
                .into_iter()
                .find(|node| node.test_id.as_deref() == Some("playlists-list"))
                .map(|node| nsh_core::prelude::px(node.bounds.size.height.0 / 2.0))
                .ok_or_else(|| "the playlist picker has no scroll viewport".to_owned())?;
            while !self.screen().matches(&source)? {
                self.scroll(list, half_page)
                    .map_err(|err| format!("could not find playlist {name}: {err}"))?;
            }
        }
        self.press(&source)?;
        self.wait_for("id:playlist-actions-list")
    }

    fn panel_texts(&self, panel_id: &str) -> Vec<String> {
        let nodes = self.screen().layout_nodes();
        let Some(panel) = nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some(panel_id))
            .map(|n| n.id)
        else {
            return Vec::new();
        };
        let parent: std::collections::HashMap<_, _> =
            nodes.iter().map(|n| (n.id, n.parent)).collect();
        let inside = |mut id| {
            while let Some(&up) = parent.get(&id) {
                if up == panel {
                    return true;
                }
                id = up;
            }
            false
        };
        let mut found: Vec<(String, f32)> = nodes
            .iter()
            .filter(|n| inside(n.id))
            .filter_map(|n| Some((n.text.as_ref()?.text.text.to_string(), n.bounds.origin.y.0)))
            .collect();
        found.sort_by(|a, b| a.1.total_cmp(&b.1));
        found.into_iter().map(|t| t.0).collect()
    }

    fn close_settings(&mut self) -> Result<(), String> {
        self.wait_for_gone("id:playlists-task", Duration::from_secs(10))?;
        let close = "id:settings-content >> text:Close";
        if self.screen().matches(close)? {
            self.press(close)?;
        } else {
            for _ in 0..3 {
                if !self.screen().matches("id:settings-screen")? {
                    break;
                }
                self.back()?;
            }
        }
        self.wait_for_gone("id:settings-screen", Duration::from_secs(5))
    }

    fn play_bar_option(&mut self, name: &str) -> Result<(), String> {
        let direct = format!("id:play-bar-layer >> label:{name}");
        if self.screen().matches(&direct)? {
            return self.press(&direct);
        }
        self.press("id:play-bar-more")?;
        self.press(&format!("id:chooser-items >> text:{name}"))
    }

    fn repeat_key_binding(&mut self, key: &str, keymap: &Keymap) -> Result<KeyMatch, String> {
        self.ready_for_input()?;
        let stroke = Keystroke::parse_with(key, false).map_err(|e| e.to_string())?;
        let found = keymap.find(stroke, false, true);
        self.step(format!("repeat named shortcut {key}: {found:?}"));
        if let Some(id) = found.fired() {
            self.engine().control().dispatch_event(
                ROOT_ID,
                EventKind::KeyCommand,
                EventPayload::Value(PayloadValue::Number(f64::from(id))),
            );
        }
        self.settle();
        self.wait(Duration::ZERO)?;
        Ok(found)
    }

    fn press_remote(&mut self, key: RemoteKey) -> Result<(), String> {
        self.press_remote_in(key, None)
    }

    fn press_remote_in(&mut self, key: RemoteKey, test_id: Option<&str>) -> Result<(), String> {
        self.ready_for_input()?;
        let mut event = KeyEvent::default();
        if let Some(transported) = nsh_tv::transport::TABLE
            .iter()
            .find(|entry| entry.key == key)
        {
            event.code = transported.dom_code.into();
        } else {
            event.key = match key {
                RemoteKey::Back => "GoBack",
                RemoteKey::Menu => "ContextMenu",
                RemoteKey::Stop => "MediaStop",
                RemoteKey::Play => "MediaPlay",
                RemoteKey::Pause => "MediaPause",
                RemoteKey::PlayPause => "MediaPlayPause",
                _ => return Err(format!("missing raw event for {key:?}")),
            }
            .into();
        }
        let root_id = match test_id {
            Some(id) => self
                .screen()
                .layout_nodes()
                .into_iter()
                .find(|node| node.test_id.as_deref() == Some(id))
                .map(|node| node.id)
                .ok_or("missing mounted app root")?,
            None => remote_input_root(self)?,
        };
        self.step(format!("press remote {key:?}"));
        let control = self.engine().control();
        control.dispatch_event(
            root_id,
            EventKind::KeyDown,
            EventPayload::Key(event.clone()),
        );
        control.dispatch_event(root_id, EventKind::KeyUp, EventPayload::Key(event));
        self.settle();
        self.wait(Duration::ZERO)
    }

    fn remote_phase(&mut self, key: RemoteKey, phase: KeyPhase) -> Result<(), String> {
        remote_phase_with(self, key, phase, None, true)
    }

    fn remote_phase_timed(
        &mut self,
        key: RemoteKey,
        phase: KeyPhase,
        event_ms: u64,
    ) -> Result<(), String> {
        remote_phase_with(self, key, phase, Some(event_ms), true)
    }

    fn queue_remote_phase_timed(
        &mut self,
        key: RemoteKey,
        phase: KeyPhase,
        event_ms: u64,
    ) -> Result<(), String> {
        remote_phase_with(self, key, phase, Some(event_ms), false)
    }

    fn remote_blur(&mut self) -> Result<(), String> {
        self.ready_for_input()?;
        let root_id = remote_input_root(self)?;
        self.step("remote blur");
        self.engine()
            .control()
            .dispatch_event(root_id, EventKind::Blur, EventPayload::None);
        self.settle();
        self.wait(Duration::ZERO)
    }

    fn remote_tap(&mut self, key: RemoteKey) -> Result<(), String> {
        self.remote_phase(key, KeyPhase::Down)?;
        self.remote_phase(key, KeyPhase::Up)
    }

    fn raw_key_tap(&mut self, name: &'static str) -> Result<(), String> {
        for kind in [EventKind::KeyDown, EventKind::KeyUp] {
            self.ready_for_input()?;
            let mut event = KeyEvent::default();
            event.key = name.into();
            event.code = name.into();
            let root_id = remote_input_root(self)?;
            self.step(format!("raw key {name} {kind:?}"));
            self.engine()
                .control()
                .dispatch_event(root_id, kind, EventPayload::Key(event));
            self.settle();
            self.wait(Duration::ZERO)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod panic_guard_tests {
    use std::{
        panic::{AssertUnwindSafe, catch_unwind},
        time::Duration,
    };

    use nsh_core::{
        element::{Root, effect, signal},
        prelude::*,
    };
    use nsh_engine::EngineConfig;

    use super::Headless;

    #[component]
    fn HandlerPanicApp() -> impl IntoElement {
        view().child(text("Trigger panic").on_press(|| panic!("deliberate app handler panic")))
    }

    #[component]
    fn EffectPanicApp() -> impl IntoElement {
        let trigger = signal(false);
        effect(move || {
            if trigger.get() {
                panic!("deliberate app effect panic");
            }
        });
        view().child(text("Trigger effect").on_press(move || trigger.set(true)))
    }

    #[component]
    fn TimerPanicApp() -> impl IntoElement {
        let _timer = set_timeout(Duration::from_millis(50), || {
            panic!("deliberate app timer panic");
        });
        view().child(text("Timer armed"))
    }

    #[component]
    fn ShutdownPanicApp() -> impl IntoElement {
        nsh_core::element::desktop::on_app_quit(|| {
            panic!("deliberate app shutdown panic");
            #[allow(unreachable_code)]
            async {}
        });
        view().child(text("Shutdown armed"))
    }

    #[component]
    fn CleanApp() -> impl IntoElement {
        view().child(text("All good"))
    }

    fn panic_text(err: Box<dyn std::any::Any + Send>) -> String {
        err.downcast_ref::<String>()
            .cloned()
            .or_else(|| err.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_default()
    }

    #[test]
    fn app_headless_fails_on_caught_handler_panic() {
        let err = catch_unwind(AssertUnwindSafe(|| {
            let mut app =
                Headless::start(EngineConfig::new(Root::of::<HandlerPanicApp>())).unwrap();
            app.wait_for("text:Trigger panic").unwrap();
            app.press("text:Trigger panic").unwrap();
        }))
        .expect_err("handler panic must fail when Headless drops");
        let msg = panic_text(err);
        assert!(
            msg.contains("deliberate app handler panic"),
            "unexpected panic message: {msg}"
        );
    }

    #[test]
    fn app_headless_fails_on_caught_effect_panic() {
        let err = catch_unwind(AssertUnwindSafe(|| {
            let mut app = Headless::start(EngineConfig::new(Root::of::<EffectPanicApp>())).unwrap();
            app.wait_for("text:Trigger effect").unwrap();
            app.press("text:Trigger effect").unwrap();
        }))
        .expect_err("effect panic must fail when Headless drops");
        let msg = panic_text(err);
        assert!(
            msg.contains("deliberate app effect panic"),
            "unexpected panic message: {msg}"
        );
    }

    #[test]
    fn app_headless_fails_on_caught_timer_panic() {
        let err = catch_unwind(AssertUnwindSafe(|| {
            let config = EngineConfig::new(Root::of::<TimerPanicApp>());
            let mut app = Headless::start_controlled(config).unwrap();
            app.wait_for("text:Timer armed").unwrap();
            app.run_for(Duration::from_millis(100)).unwrap();
        }))
        .expect_err("timer panic must fail when Headless drops");
        let msg = panic_text(err);
        assert!(
            msg.contains("deliberate app timer panic"),
            "unexpected panic message: {msg}"
        );
    }

    #[test]
    fn app_headless_fails_on_caught_shutdown_panic() {
        let err = catch_unwind(AssertUnwindSafe(|| {
            let mut app =
                Headless::start(EngineConfig::new(Root::of::<ShutdownPanicApp>())).unwrap();
            app.wait_for("text:Shutdown armed").unwrap();
        }))
        .expect_err("shutdown cleanup panic must fail when Headless drops");
        let msg = panic_text(err);
        assert!(
            msg.contains("deliberate app shutdown panic"),
            "unexpected panic message: {msg}"
        );
    }

    #[test]
    fn app_headless_isolates_caught_panics_between_two_apps() {
        let mut clean = Headless::start(EngineConfig::new(Root::of::<CleanApp>())).unwrap();
        let mut panicking =
            Headless::start(EngineConfig::new(Root::of::<HandlerPanicApp>())).unwrap();
        clean.wait_for("text:All good").unwrap();
        panicking.wait_for("text:Trigger panic").unwrap();
        panicking.press("text:Trigger panic").unwrap();

        let caught = panicking.into_panics();
        assert_eq!(caught.len(), 1, "expected one panic: {caught:?}");
        assert!(
            caught[0].contains("deliberate app handler panic"),
            "unexpected panic message: {:?}",
            caught
        );
        // Dropping `clean` must succeed with zero panics recorded for its thread.
        drop(clean);
    }

    #[test]
    fn app_headless_does_not_double_panic_when_test_already_unwinding() {
        let err = catch_unwind(AssertUnwindSafe(|| {
            let mut app =
                Headless::start(EngineConfig::new(Root::of::<HandlerPanicApp>())).unwrap();
            app.wait_for("text:Trigger panic").unwrap();
            app.press("text:Trigger panic").unwrap();
            panic!("outer test failure");
        }))
        .expect_err("outer test panic should unwind without aborting");
        let msg = panic_text(err);
        assert!(
            msg.contains("outer test failure"),
            "expected outer panic to remain intact: {msg}"
        );
    }
}
