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
//! Two more scenarios add the stores the first two lack. With a guide store,
//! a schedule and a zap waiting on the second channel, the autoplay hold is
//! read as the held channel key in the rows: `browse_playback::hold` records
//! the zap target while the zap waits, and the Stop cancels that zap, so
//! the held key being the guide's own focus (the first channel) shows the
//! hold ran after the Stop. With a parental store whose PIN prompt is open,
//! the prompt closing is its own row, before any write of the Stop.
//! Not pinned: an in-flight PIN verification (the fake port answers at
//! once), the hold's value when the guide has no focused channel. Generated
//! data only. Every expected row was read from a run of the code at the
//! time, then checked against `leave_for_background`, `pip::exit`,
//! `stop_playback` and `parental::hidden`.

use std::{cell::RefCell, rc::Rc};

use iptv_core::playback::PlaySource;
use nsh_core::prelude::*;

use super::*;
use crate::ViewMode;
use crate::stores::chrome::ChromeCommand;
use crate::stores::player::PlayerCommand;

/// Playing channel, source published, view mode, cast intent, hidden flag,
/// the window is the compact PiP window, the autoplay hold (`None` without a
/// guide store or no hold), the PIN prompt is open.
type Row = (
    Option<usize>,
    bool,
    ViewMode,
    u64,
    bool,
    bool,
    Option<Option<String>>,
    bool,
);

/// What the window has besides the player, chrome and PiP stores.
#[derive(Clone, Copy, Default)]
struct Extras {
    /// The window is the compact picture-in-picture window first.
    in_pip: bool,
    /// A guide store, a schedule and a pending zap to the second channel.
    zap: bool,
    /// A parental store with its PIN prompt open.
    prompt: bool,
}

/// The main window playing channel 3 full screen.
fn harness(
    extras: Extras,
    stops: u64,
    expected: fn(u64, &[String]) -> Vec<Row>,
) -> impl IntoElement {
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
    let mut stores = FixtureStores::default()
        .with(store)
        .with(shared)
        .with(chrome)
        .with(pip);
    let mut keys = Vec::new();
    let guide = extras.zap.then(|| {
        runtime.set_test_schedule(Rc::new(crate::playback::browse_playback::tests::catalog(
            7,
            "generated",
            false,
        )));
        keys = (0..2)
            .map(|channel| runtime.schedule().channel_key(channel).unwrap())
            .collect();
        let guide = with_runtime(runtime.clone(), || {
            crate::root::guide::build_guide_store(owner)
        });
        stores = stores.clone().with(guide);
        guide
    });
    let parental = extras.prompt.then(|| {
        use crate::stores::fakes::parental::{FakeParentalPort, FakeParentalState};
        let state = Rc::new(FakeParentalState::default());
        state.has_pin.set(true);
        state.check_locked.set(true);
        let parental = crate::stores::parental::ParentalStore::new(
            FakeParentalPort { state },
            ReadyTasks,
            NoNotices,
            NoKeyboard,
            crate::stores::parental::ParentalHooks::default(),
        );
        parental.request(iptv_core::parental::Target::live(1, "generated"), || {});
        assert!(parental.is_open(), "the PIN prompt opens");
        stores = stores.clone().with(parental);
        parental
    });
    stores.provide();
    if extras.zap {
        // The zap waits on the second channel: while it does, the hold
        // records that channel, the one thing the Stop's cancel changes.
        use iptv_guide::combined::capture_live;
        let schedule = runtime.schedule();
        store.command(PlayerCommand::SchedulePendingZap {
            target: iptv_presentation::browse_playback::Target {
                channel: capture_live(&*schedule, 1).unwrap(),
                source: None,
                surface: iptv_presentation::browse_playback::Surface::Player,
            },
            touch: false,
        });
    }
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
    if extras.in_pip {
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
            guide.and_then(|guide| guide.autoplay_held()),
            parental.is_some_and(|parental| parental.is_open()),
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
                    assert_eq!(*observed.borrow(), expected(intent, &keys));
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
    harness(Extras::default(), 1, |intent, _| {
        vec![
            (
                Some(3),
                true,
                ViewMode::Fullscreen,
                intent,
                false,
                false,
                None,
                false,
            ),
            (
                None,
                true,
                ViewMode::Fullscreen,
                intent + 1,
                false,
                false,
                None,
                false,
            ),
            (
                None,
                false,
                ViewMode::Fullscreen,
                intent + 1,
                false,
                false,
                None,
                false,
            ),
            (
                None,
                false,
                ViewMode::Guide,
                intent + 1,
                false,
                false,
                None,
                false,
            ),
        ]
    })
}

#[component]
fn HideWhileInPip() -> impl IntoElement {
    let extras = Extras {
        in_pip: true,
        ..Extras::default()
    };
    harness(extras, 2, |intent, _| {
        vec![
            (
                Some(3),
                true,
                ViewMode::Fullscreen,
                intent,
                false,
                true,
                None,
                false,
            ),
            (
                Some(3),
                true,
                ViewMode::Fullscreen,
                intent,
                false,
                false,
                None,
                false,
            ),
            (
                None,
                true,
                ViewMode::Fullscreen,
                intent + 1,
                false,
                false,
                None,
                false,
            ),
            (
                None,
                false,
                ViewMode::Fullscreen,
                intent + 1,
                false,
                false,
                None,
                false,
            ),
            (
                None,
                false,
                ViewMode::Guide,
                intent + 1,
                false,
                false,
                None,
                false,
            ),
        ]
    })
}

#[component]
fn HideWithPendingZap() -> impl IntoElement {
    let extras = Extras {
        zap: true,
        ..Extras::default()
    };
    harness(extras, 1, |intent, keys| {
        // The hold ran after the Stop cancelled the zap to the second
        // channel (`keys[1]`): it records the guide's own focus (the
        // first). Before the Stop it would have recorded the zap target.
        vec![
            (
                Some(3),
                true,
                ViewMode::Fullscreen,
                intent,
                false,
                false,
                None,
                false,
            ),
            (
                None,
                true,
                ViewMode::Fullscreen,
                intent + 1,
                false,
                false,
                None,
                false,
            ),
            (
                None,
                false,
                ViewMode::Fullscreen,
                intent + 1,
                false,
                false,
                None,
                false,
            ),
            (
                None,
                false,
                ViewMode::Guide,
                intent + 1,
                false,
                false,
                None,
                false,
            ),
            (
                None,
                false,
                ViewMode::Guide,
                intent + 1,
                false,
                false,
                Some(Some(keys[0].clone())),
                false,
            ),
        ]
    })
}

#[component]
fn HideWithPinPrompt() -> impl IntoElement {
    let extras = Extras {
        prompt: true,
        ..Extras::default()
    };
    harness(extras, 1, |intent, _| {
        // The prompt closes in its own row, before the Stop's first write.
        vec![
            (
                Some(3),
                true,
                ViewMode::Fullscreen,
                intent,
                false,
                false,
                None,
                true,
            ),
            (
                Some(3),
                true,
                ViewMode::Fullscreen,
                intent,
                false,
                false,
                None,
                false,
            ),
            (
                None,
                true,
                ViewMode::Fullscreen,
                intent + 1,
                false,
                false,
                None,
                false,
            ),
            (
                None,
                false,
                ViewMode::Fullscreen,
                intent + 1,
                false,
                false,
                None,
                false,
            ),
            (
                None,
                false,
                ViewMode::Guide,
                intent + 1,
                false,
                false,
                None,
                false,
            ),
        ]
    })
}

struct ReadyTasks;
impl crate::stores::ports::TaskPort for ReadyTasks {
    fn spawn(&self, mut task: crate::stores::ports::BoxFuture<()>) {
        use std::task::{Context, Poll, Waker};
        assert!(matches!(
            task.as_mut().poll(&mut Context::from_waker(Waker::noop())),
            Poll::Ready(())
        ));
    }
}

struct NoNotices;
impl crate::stores::ports::NoticePort for NoNotices {
    fn notify(&self, _: crate::stores::ports::StoreNotice) {}
}

struct NoKeyboard;
impl crate::stores::ports::KeyboardPort for NoKeyboard {
    fn dismiss_keyboard(&self) {}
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

/// The viewer closes the window while a zap waits: the Stop cancels it, and
/// the hold, which runs after the Stop, records the guide's own focus (the
/// first channel), not the cancelled zap's target.
#[test]
fn closing_the_main_window_holds_autoplay_after_the_stop_cancels_the_zap() {
    run(nsh_core::element::Root::of::<HideWithPendingZap>());
}

/// An open PIN prompt retires when the window hides, before the Stop.
#[test]
fn closing_the_main_window_retires_the_pin_prompt_before_the_stop() {
    run(nsh_core::element::Root::of::<HideWithPinPrompt>());
}
