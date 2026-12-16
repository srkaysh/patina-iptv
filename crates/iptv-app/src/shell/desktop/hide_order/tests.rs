//! Order characterization (tests only, no behavior change) of closing the
//! main window while recordings run (`DesktopClose::hide_main`): playback
//! stops and the window is marked hidden. It hand-orders a PiP exit, a Stop
//! and an autoplay hold (now `player_keys::leave_for_background`, which
//! `hide_main` calls).
//!
//! Rows record the playing channel, whether a source is published, the view
//! mode, the cast-intent counter and the hidden flag at every change of the
//! first three, so they pin the order of the Stop's writes and that the
//! window is marked hidden after them. The cast intent and the hidden flag
//! are not reactive: they appear in a row only as read when a store changes,
//! and the number of Stops is checked once after the act. The PiP flag
//! is reactive, so the PiP exit shows as its own row before the Stop's.
//! Not pinned: the autoplay hold (the fixture has no guide store). Generated data
//! only. Every expected row was read from a run of the code at the time,
//! then checked against `leave_for_background`, `pip::exit` and
//! `stop_playback`.

use std::{cell::RefCell, rc::Rc};

use iptv_core::playback::PlaySource;
use nsh_core::prelude::*;

use super::*;
use crate::ViewMode;
use crate::stores::chrome::ChromeCommand;
use crate::stores::player::PlayerCommand;

/// Playing channel, source published, view mode, cast intent, hidden flag,
/// the window is the compact PiP window.
type Row = (Option<usize>, bool, ViewMode, u64, bool, bool);

/// The main window playing channel 3 full screen; `in_pip` makes the
/// window the compact picture-in-picture window first.
fn harness(in_pip: bool, stops: u64, expected: fn(u64) -> Vec<Row>) -> impl IntoElement {
    use crate::stores::shared::SharedStore;
    use crate::stores::window::FixtureStores;
    use crate::wiring::runtime_owner::{new_runtime, with_runtime};

    let directory = tempfile::tempdir().unwrap();
    let runtime = Rc::new(new_runtime(directory.path().to_owned()));
    cleanup(move || drop(directory));
    let intent = runtime.cast_intent();
    let owner = Owner::current();
    let (store, native) = crate::root::player::build_player_store();
    let shared = SharedStore::new();
    let chrome = crate::root::chrome::build_chrome_store(owner, shared.settings_facts());
    let pip = crate::root::pip::build_pip_store(owner, true);
    FixtureStores::default()
        .with(store)
        .with(shared)
        .with(chrome)
        .with(pip)
        .provide();
    store.command(PlayerCommand::SetPlaying(Some(3)));
    native
        .main()
        .source
        .set(Some(PlaySource::new("https://example.test/play.ts")));
    with_runtime(runtime.clone(), || {
        chrome.apply(ChromeCommand::ApplyMode(
            crate::kit::mode::Action::EnterFullscreen,
        ));
    });
    if in_pip {
        pip.configure_desktop();
        pip.apply_report(true, false, true);
        assert!(pip.in_window_untracked());
    }
    let observed = Rc::new(RefCell::new(Vec::new()));
    let trace = Rc::clone(&observed);
    let observe_runtime = Rc::clone(&runtime);
    let final_runtime = Rc::clone(&runtime);
    effect(move || {
        trace.borrow_mut().push((
            store.playing(),
            native.main().source.with(Option::is_some),
            chrome.mode(),
            observe_runtime.cast_intent(),
            main_hidden(),
            pip.in_window(),
        ));
    });
    let verified = signal(false);
    view()
        .child(
            view()
                .label("Close main")
                .w(px(120.))
                .h(px(40.))
                .on_press(move || {
                    with_runtime(runtime.clone(), || {
                        DesktopClose {
                            ui: owner,
                            pending: stored(None),
                        }
                        .hide_main();
                    });
                }),
        )
        .child(
            view()
                .label("Check rows")
                .w(px(180.))
                .h(px(40.))
                .on_press(move || {
                    assert_eq!(*observed.borrow(), expected(intent));
                    assert_eq!(
                        final_runtime.cast_intent(),
                        intent + stops,
                        "each Stop bumps the cast intent once"
                    );
                    assert!(main_hidden(), "the close marks the window hidden");
                    verified.set(true);
                }),
        )
        .child(text(move || {
            if verified.get() {
                "Rows verified"
            } else {
                "Ready"
            }
        }))
}

#[component]
fn HideWhilePlaying() -> impl IntoElement {
    harness(false, 1, |intent| {
        vec![
            (Some(3), true, ViewMode::Fullscreen, intent, false, false),
            (None, true, ViewMode::Fullscreen, intent + 1, false, false),
            (None, false, ViewMode::Fullscreen, intent + 1, false, false),
            (None, false, ViewMode::Guide, intent + 1, false, false),
        ]
    })
}

#[component]
fn HideWhileInPip() -> impl IntoElement {
    harness(true, 2, |intent| {
        vec![
            (Some(3), true, ViewMode::Fullscreen, intent, false, true),
            (Some(3), true, ViewMode::Fullscreen, intent, false, false),
            (None, true, ViewMode::Fullscreen, intent + 1, false, false),
            (None, false, ViewMode::Fullscreen, intent + 1, false, false),
            (None, false, ViewMode::Guide, intent + 1, false, false),
        ]
    })
}

fn run(root: nsh_core::element::Root) {
    let mut app = crate::test_support::headless::Headless::start_controlled(
        nsh_engine::EngineConfig::new(root),
    )
    .unwrap();
    app.wait_for("text:Ready").unwrap();
    app.press("label:Close main").unwrap();
    app.press("label:Check rows").unwrap();
    app.wait_for("text:Rows verified").unwrap();
}

/// Closing the main window while it plays: the Stop's writes in Stop's
/// order (clear playing, close the source, return to the Guide), one cast
/// intent, and the window marked hidden.
#[test]
fn closing_the_main_window_while_playing_stops_once_and_marks_it_hidden_after() {
    run(nsh_core::element::Root::of::<HideWhilePlaying>());
}

/// The same while the main window is the compact PiP window: `pip::exit`
/// (Close) stops, then `hide_main` stops again. The second Stop is a second
/// cast intent (`stop_playback` bumps it every time), and no other write.
#[test]
fn closing_the_compact_window_leaves_pip_then_stops_twice() {
    run(nsh_core::element::Root::of::<HideWhileInPip>());
}
