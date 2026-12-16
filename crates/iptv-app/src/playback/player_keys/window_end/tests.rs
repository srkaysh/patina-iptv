//! Order characterization (tests only) of a player window's stream ending
//! (`window_stream_ended`): the compact window exits, then, in one batch,
//! the pause clears and the window returns to its guide. A window that is
//! not compact has no exit row.
//!
//! Rows record the compact flag, the paused flag and the view mode at every
//! change of those stores. The pending-zap cancel and the browse-playback
//! reset run in the same batch as the rest, so no row tells where they land
//! among the batch's steps (the order within the batch is not pinned). The
//! armed scenario adds a guide store, a schedule, a pending zap and a browse
//! preview waiting to start: after the act the zap and the preview are both
//! gone (read once after the act, like the rows). Generated data only.

use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;

use super::*;
use crate::ViewMode;
use crate::stores::chrome::ChromeCommand;
use crate::stores::guide::GuideCommand;
use crate::stores::player::PlayerCommand;
use crate::wiring::playback_chrome::PlaybackChrome;

/// Compact window, paused, view mode.
type Row = (bool, bool, ViewMode);

fn harness(in_pip: bool, armed: bool, rows: fn() -> Vec<Row>) -> impl IntoElement {
    use crate::stores::shared::SharedStore;
    use crate::stores::window::FixtureStores;
    use crate::wiring::runtime_owner::{new_runtime, with_runtime};

    let directory = tempfile::tempdir().unwrap();
    let runtime = Rc::new(new_runtime(directory.path().to_owned()));
    cleanup(move || drop(directory));
    let owner = Owner::current();
    let (store, _native) = crate::root::player::build_player_store();
    let shared = SharedStore::new();
    let chrome = crate::root::chrome::build_chrome_store(owner, shared.settings_facts());
    let pip = crate::root::pip::build_pip_store(owner, true);
    let mut stores = FixtureStores::default()
        .with(store)
        .with(shared)
        .with(chrome)
        .with(pip);
    let guide = armed.then(|| {
        runtime.set_test_schedule(Rc::new(crate::playback::browse_playback::tests::catalog(
            7,
            "generated",
            false,
        )));
        let guide = with_runtime(runtime.clone(), || {
            crate::root::guide::build_guide_store(owner)
        });
        stores = stores.clone().with(guide);
        guide
    });
    stores.provide();
    if let Some(guide) = guide {
        use iptv_guide::combined::capture_live;
        use iptv_presentation::browse_playback::{BrowsePlayback, Policy, Surface, Target};
        let schedule = runtime.schedule();
        let target = |channel, surface| Target {
            channel: capture_live(&*schedule, channel).unwrap(),
            source: None,
            surface,
        };
        // A zap to the second channel waits, and a preview of the first
        // waits to start.
        store.command(PlayerCommand::SchedulePendingZap {
            target: target(1, Surface::Player),
            touch: true,
        });
        let mut browse = BrowsePlayback::default();
        let policy = Policy {
            autoplay: true,
            delay_ms: 100,
            ..Policy::default()
        };
        browse.focus(Some(target(0, Surface::Guide)), policy, 0);
        guide.command(GuideCommand::SetBrowsePlayback(browse));
        assert!(store.pending_zap_untracked().is_some());
        assert_eq!(guide.browse_deadline_untracked(), Some(100));
    }
    store.command(PlayerCommand::SetPaused(true));
    with_runtime(runtime.clone(), || {
        chrome.apply(ChromeCommand::ApplyMode(
            crate::kit::mode::Action::EnterFullscreen,
        ));
    });
    if in_pip {
        pip.configure_desktop();
        pip.apply_report(true, false, true);
    }
    let observed = Rc::new(RefCell::new(Vec::new()));
    let trace = Rc::clone(&observed);
    effect(move || {
        trace
            .borrow_mut()
            .push((pip.in_window(), store.paused(), chrome.mode()));
    });
    let verified = signal(false);
    view()
        .child(
            view()
                .label("Stream ended")
                .w(px(120.))
                .h(px(40.))
                .on_press(move || {
                    with_runtime(runtime.clone(), || {
                        window_stream_ended(owner, PlaybackChrome::new(chrome));
                    });
                }),
        )
        .child(
            view()
                .label("Check rows")
                .w(px(180.))
                .h(px(40.))
                .on_press(move || {
                    assert_eq!(*observed.borrow(), rows());
                    if let Some(guide) = guide {
                        assert!(
                            store.pending_zap_untracked().is_none(),
                            "the pending zap is canceled"
                        );
                        assert_eq!(
                            guide.browse_deadline_untracked(),
                            None,
                            "the browse preview is reset"
                        );
                    }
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
fn EndedCompact() -> impl IntoElement {
    harness(true, false, || {
        vec![
            (true, true, ViewMode::Fullscreen),
            (false, true, ViewMode::Fullscreen),
            (false, false, ViewMode::Guide),
        ]
    })
}

#[component]
fn EndedFullWindow() -> impl IntoElement {
    harness(false, false, || {
        vec![
            (false, true, ViewMode::Fullscreen),
            (false, false, ViewMode::Guide),
        ]
    })
}

#[component]
fn EndedWithZapAndPreview() -> impl IntoElement {
    harness(false, true, || {
        vec![
            (false, true, ViewMode::Fullscreen),
            (false, false, ViewMode::Guide),
        ]
    })
}

fn run(root: nsh_core::element::Root) {
    let mut app = crate::test_support::headless::Headless::start_controlled(
        nsh_engine::EngineConfig::new(root),
    )
    .unwrap();
    app.wait_for("text:Ready").unwrap();
    app.press("label:Stream ended").unwrap();
    app.press("label:Check rows").unwrap();
    app.wait_for("text:Rows verified").unwrap();
}

/// In the compact window: the exit lands first (its own row), then the
/// pause clear and the return to the guide land together.
#[test]
fn a_compact_windows_ended_stream_leaves_compact_then_unpauses_and_returns_to_the_guide() {
    run(nsh_core::element::Root::of::<EndedCompact>());
}

/// Not compact: no exit row; the pause clear and the return land together.
#[test]
fn a_full_windows_ended_stream_unpauses_and_returns_to_the_guide_in_one_step() {
    run(nsh_core::element::Root::of::<EndedFullWindow>());
}

/// A pending zap and a browse preview waiting to start are both dropped
/// when the stream ends (the same two calls `stop_current` runs).
#[test]
fn a_windows_ended_stream_cancels_its_pending_zap_and_browse_preview() {
    run(nsh_core::element::Root::of::<EndedWithZapAndPreview>());
}
