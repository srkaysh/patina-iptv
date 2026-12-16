//! Order characterization (tests only, no behavior change) for the playback
//! session sequences that hand-order a panel call and a stop: the guide's
//! arrival adopting an early startup stream (`resume::adopt`) and another
//! playlist replacing the playing one (`player::source_left`), at the
//! boundaries a late, stale or cancelled start produces. The guide
//! blocking an early stream (`player::enforce_guide_blocks`) is not here:
//! its early branch reads the shown source, which this fixture does not
//! have, so it would read "not blocked" and pin nothing; #1085's tests
//! cover that branch. Not covered either: `adopt` restarting an early
//! stream that closed meanwhile (the `!requested` branch, which tunes).
//!
//! Each scenario drives the real entry point and records one row per change
//! of the stores a viewer sees: the playing channel, whether an early stream
//! is held, whether a source is published, the view mode, and the panel
//! shown. A row is written when a write lands, so the rows pin the order of
//! the steps, not only the end state. Generated data only: the synthetic
//! guide and one generated M3U channel. Every expected row below was read
//! from a run of the code at the time, then checked against the function
//! it pins.

use std::{cell::RefCell, rc::Rc};

use iptv_core::guide::{GroupName, Listing, Program, Schedule, SyntheticSchedule};
use iptv_core::organization::Block;
use iptv_core::playback::PlaySource;
use iptv_presentation::panels::Shown;
use nsh_core::prelude::*;

use super::Early;
use crate::ViewMode;
use crate::stores::chrome::ChromeCommand;

/// One row of the trace: playing channel, early stream held, source
/// published, view mode, panel shown.
type Row = (Option<usize>, bool, bool, ViewMode, Shown);

/// The synthetic guide with channel 1 blocked by its channel and channel 2
/// by its group.
struct BlockedSchedule;

impl Schedule for BlockedSchedule {
    fn channel_count(&self) -> usize {
        SyntheticSchedule.channel_count()
    }
    fn group_count(&self) -> usize {
        SyntheticSchedule.group_count()
    }
    fn group_start(&self, group: usize) -> usize {
        SyntheticSchedule.group_start(group)
    }
    fn program_at(&self, channel: usize, minute: i32) -> Program {
        SyntheticSchedule.program_at(channel, minute)
    }
    fn programs_between(&self, channel: usize, from: i32, minutes: i32) -> Vec<Program> {
        SyntheticSchedule.programs_between(channel, from, minutes)
    }
    fn catchup_days(&self, channel: usize) -> u8 {
        SyntheticSchedule.catchup_days(channel)
    }
    fn channel_name(&self, channel: usize) -> String {
        SyntheticSchedule.channel_name(channel)
    }
    fn group_label(&self, group: usize) -> GroupName {
        SyntheticSchedule.group_label(group)
    }
    fn listing(&self, channel: usize, program: Program) -> Option<Listing> {
        SyntheticSchedule.listing(channel, program)
    }
    fn channel_key(&self, channel: usize) -> Option<String> {
        SyntheticSchedule.channel_key(channel)
    }
    fn channel_block(&self, channel: usize) -> Block {
        match channel {
            1 => Block::Channel,
            2 => Block::Group,
            _ => Block::None,
        }
    }
}

/// The generated early stream of `Early::fixture`, under `key` (the
/// synthetic guide's channel key, or one the guide does not have).
fn early(key: String) -> Early {
    Early {
        key,
        ..Early::fixture()
    }
}

/// The stores one scenario runs against, built in the harness's root.
struct Fixture {
    owner: Owner,
    runtime: Rc<iptv_runtime::Runtime>,
    store: crate::stores::player::PlayerStore,
    player: super::super::Player,
    chrome: crate::stores::chrome::ChromeStore,
    panels: crate::stores::panels::PanelsStore,
    trace: Rc<RefCell<Vec<Row>>>,
}

impl Fixture {
    fn build(schedule: Rc<dyn Schedule>) -> Self {
        use crate::stores::shared::SharedStore;
        use crate::stores::window::FixtureStores;

        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(crate::wiring::runtime_owner::new_runtime(
            directory.path().to_owned(),
        ));
        cleanup(move || drop(directory));
        runtime.set_test_schedule(schedule);
        let owner = Owner::current();
        let (store, player) = crate::root::player::build_player_store();
        let shared = SharedStore::new();
        let chrome = crate::root::chrome::build_chrome_store(owner, shared.settings_facts());
        let panels = crate::root::panels::build_panels_store(nsh_core::time::Instant::now());
        FixtureStores::default()
            .with(store)
            .with(shared)
            .with(chrome)
            .with(panels)
            .provide();
        Self {
            owner,
            runtime,
            store,
            player,
            chrome,
            panels,
            trace: Rc::new(RefCell::new(Vec::new())),
        }
    }

    /// Records a row for every change of what the viewer sees. Install it
    /// after the starting state is set, so row 0 is that state.
    fn record(&self) {
        let (store, player, chrome, panels) = (self.store, self.player, self.chrome, self.panels);
        let trace = Rc::clone(&self.trace);
        effect(move || {
            trace.borrow_mut().push((
                store.playing(),
                player.early.with(Option::is_some),
                player.main().source.with(Option::is_some),
                chrome.mode(),
                panels.shown(),
            ));
        });
    }

    fn fullscreen(&self) {
        crate::wiring::runtime_owner::with_runtime(self.runtime.clone(), || {
            self.chrome.apply(ChromeCommand::ApplyMode(
                crate::kit::mode::Action::EnterFullscreen,
            ));
        });
    }

    fn early_playing(&self, key: Option<String>) {
        self.player
            .early
            .set(Some(early(key.expect("a channel key"))));
        self.player
            .main()
            .source
            .set(Some(PlaySource::new("https://example.test/one.ts")));
    }
}

/// One scenario: the schedule, the starting state, the act, the rows.
macro_rules! scenario {
    (
        $component:ident, $test:ident, $doc:literal,
        schedule = $schedule:expr,
        start = $start:expr,
        act = $act:expr,
        rows = $rows:expr $(,)?
    ) => {
        #[component]
        fn $component() -> impl IntoElement {
            let fixture = Fixture::build(Rc::new($schedule));
            ($start)(&fixture);
            fixture.record();
            let verified = signal(false);
            let (runtime, owner, trace) = (
                fixture.runtime.clone(),
                fixture.owner,
                Rc::clone(&fixture.trace),
            );
            view()
                .child(
                    view()
                        .label("Act")
                        .w(px(120.))
                        .h(px(40.))
                        .on_press(move || {
                            crate::wiring::runtime_owner::with_runtime(runtime.clone(), || {
                                ($act)(owner)
                            });
                        }),
                )
                .child(
                    view()
                        .label("Check rows")
                        .w(px(180.))
                        .h(px(40.))
                        .on_press(move || {
                            let expected: Vec<Row> = $rows;
                            assert_eq!(*trace.borrow(), expected);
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

        #[doc = $doc]
        #[test]
        fn $test() {
            let mut app = crate::test_support::headless::Headless::start_controlled(
                nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<$component>()),
            )
            .unwrap();
            app.wait_for("text:Ready").unwrap();
            app.press("label:Act").unwrap();
            app.press("label:Check rows").unwrap();
            app.wait_for("text:Rows verified").unwrap();
        }
    };
}

fn key_of(channel: usize) -> Option<String> {
    SyntheticSchedule.channel_key(channel)
}

scenario!(
    AdoptFullscreen,
    the_guide_arriving_adopts_the_early_stream_then_shows_the_banner_when_full_screen,
    "`adopt` while the early stream still loads and the screen is full: the early \
     stream becomes the playing channel in one write (playing set, early cleared), \
     and only afterwards the playing panel shows. The stream is kept: no stop.",
    schedule = SyntheticSchedule,
    start = |fx: &Fixture| {
        fx.early_playing(key_of(3));
        fx.fullscreen();
    },
    act = |owner| assert!(super::adopt(owner)),
    rows = vec![
        (None, true, true, ViewMode::Fullscreen, Shown::Hidden),
        (Some(3), false, true, ViewMode::Fullscreen, Shown::Hidden),
        (Some(3), false, true, ViewMode::Fullscreen, Shown::Banner),
    ],
);

scenario!(
    AdoptInGuide,
    the_guide_arriving_adopts_the_early_stream_without_a_panel_when_not_full_screen,
    "`adopt` after the viewer already left full screen: the adoption write lands and \
     no panel is shown (the panel call is guarded by the view mode read at the end).",
    schedule = SyntheticSchedule,
    start = |fx: &Fixture| fx.early_playing(key_of(3)),
    act = |owner| assert!(super::adopt(owner)),
    rows = vec![
        (None, true, true, ViewMode::Guide, Shown::Hidden),
        (Some(3), false, true, ViewMode::Guide, Shown::Hidden),
    ],
);

scenario!(
    AdoptGone,
    an_early_stream_whose_channel_is_not_in_the_guide_stops_then_returns_to_the_guide,
    "`adopt` when the guide has no row for the early key: the stream stops (early \
     cleared, source closed) and the mode returns to the Guide; no panel, and the \
     function still reports that there was an early stream.",
    schedule = SyntheticSchedule,
    start = |fx: &Fixture| {
        fx.early_playing(Some("not-in-the-guide".to_owned()));
        fx.fullscreen();
    },
    act = |owner| assert!(super::adopt(owner)),
    rows = vec![
        (None, true, true, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, true, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, false, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, false, ViewMode::Guide, Shown::Hidden),
    ],
);

scenario!(
    AdoptBlocked,
    an_early_stream_whose_channel_the_guide_blocks_stops_then_returns_to_the_guide,
    "`adopt` when the guide has the channel but not as playable (channel block): the \
     same stop and return as a channel that is gone; the channel never becomes the \
     playing channel.",
    schedule = BlockedSchedule,
    start = |fx: &Fixture| {
        fx.early_playing(key_of(1));
        fx.fullscreen();
    },
    act = |owner| assert!(super::adopt(owner)),
    rows = vec![
        (None, true, true, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, true, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, false, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, false, ViewMode::Guide, Shown::Hidden),
    ],
);

scenario!(
    AdoptBlockedByGroup,
    an_early_stream_whose_group_the_guide_blocks_stops_then_returns_to_the_guide,
    "`adopt` when the channel's group is blocked: the same stop and return as a \
     channel block.",
    schedule = BlockedSchedule,
    start = |fx: &Fixture| {
        fx.early_playing(key_of(2));
        fx.fullscreen();
    },
    act = |owner| assert!(super::adopt(owner)),
    rows = vec![
        (None, true, true, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, true, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, false, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, false, ViewMode::Guide, Shown::Hidden),
    ],
);

scenario!(
    AdoptNothing,
    adopt_without_an_early_stream_writes_nothing_and_reports_false,
    "`adopt` with no early stream (the usual guide arrival): false, and not one \
     write to playing, source, mode or panels.",
    schedule = SyntheticSchedule,
    start = |fx: &Fixture| fx.fullscreen(),
    act = |owner| assert!(!super::adopt(owner)),
    rows = vec![(None, false, false, ViewMode::Fullscreen, Shown::Hidden)],
);

scenario!(
    SourceChangedEarly,
    another_playlist_stops_an_early_stream_then_returns_to_the_guide,
    "`source_left(Replaced)` while only an early stream plays (no playing channel yet, \
     playing is None): the early stream still counts as playing, so it stops and \
     returns to the Guide. Clearing playing writes nothing here, so this pins \
     early-cleared, source-closed, Guide; the clear-playing order is the Stop \
     test's (`player_keys.rs`).",
    schedule = SyntheticSchedule,
    start = |fx: &Fixture| {
        fx.early_playing(key_of(3));
        fx.fullscreen();
    },
    act = |owner| crate::playback::player::source_left(
        owner,
        crate::playback::player::SourceLeft::Replaced,
    ),
    rows = vec![
        (None, true, true, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, true, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, false, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, false, ViewMode::Guide, Shown::Hidden),
    ],
);

scenario!(
    SourceChangedIdle,
    another_playlist_with_nothing_playing_changes_no_mode_and_no_panel,
    "`source_left(Replaced)` with nothing playing and no early stream: no stop and no \
     return to the Guide (the mode stays), only the live-channel history is \
     forgotten.",
    schedule = SyntheticSchedule,
    start = |fx: &Fixture| fx.fullscreen(),
    act = |owner| crate::playback::player::source_left(
        owner,
        crate::playback::player::SourceLeft::Replaced,
    ),
    rows = vec![(None, false, false, ViewMode::Fullscreen, Shown::Hidden)],
);

scenario!(
    RemovedEarly,
    removing_the_early_streams_playlist_stops_it_then_returns_to_the_guide,
    "`source_left(Removed)` for the playlist an early stream belongs to: it \
     stops through the stop-to-Guide owner (early cleared, source closed, Guide).",
    schedule = SyntheticSchedule,
    start = |fx: &Fixture| {
        fx.early_playing(key_of(3));
        fx.fullscreen();
    },
    act = |owner| crate::playback::player::source_left(
        owner,
        crate::playback::player::SourceLeft::Removed(iptv_runtime::model::SourceId(7)),
    ),
    rows = vec![
        (None, true, true, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, true, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, false, ViewMode::Fullscreen, Shown::Hidden),
        (None, false, false, ViewMode::Guide, Shown::Hidden),
    ],
);

scenario!(
    RemovedOther,
    removing_another_playlist_leaves_the_early_stream_playing,
    "`source_left(Removed)` for a playlist the early stream does not belong to: \
     nothing stops and no mode changes.",
    schedule = SyntheticSchedule,
    start = |fx: &Fixture| {
        fx.early_playing(key_of(3));
        fx.fullscreen();
    },
    act = |owner| crate::playback::player::source_left(
        owner,
        crate::playback::player::SourceLeft::Removed(iptv_runtime::model::SourceId(8)),
    ),
    rows = vec![(None, true, true, ViewMode::Fullscreen, Shown::Hidden)],
);

#[component]
fn PendingResume() -> impl IntoElement {
    // `source_left(Replaced)` cancels a resume that was requested but has not
    // started, so a late admission cannot start the old playlist's channel
    // (`resume::start`'s callback checks `resume_pending`).
    let fixture = Fixture::build(Rc::new(SyntheticSchedule));
    fixture.player.resume.set(super::super::Resume::Available);
    assert!(fixture.player.request_resume());
    assert!(fixture.player.resume_pending());
    let (runtime, owner, player) = (fixture.runtime.clone(), fixture.owner, fixture.player);
    let verified = signal(false);
    view()
        .child(
            view()
                .label("Act")
                .w(px(120.))
                .h(px(40.))
                .on_press(move || {
                    crate::wiring::runtime_owner::with_runtime(runtime.clone(), || {
                        crate::playback::player::source_left(
                            owner,
                            crate::playback::player::SourceLeft::Replaced,
                        )
                    });
                }),
        )
        .child(
            view()
                .label("Check resume")
                .w(px(180.))
                .h(px(40.))
                .on_press(move || {
                    assert!(!player.resume_pending());
                    assert!(!player.wants_resume(), "finished, not available again");
                    verified.set(true);
                }),
        )
        .child(text(move || {
            if verified.get() {
                "Resume verified"
            } else {
                "Ready"
            }
        }))
}

#[test]
fn a_pending_resume_is_cancelled_when_the_playlist_changes() {
    let mut app = crate::test_support::headless::Headless::start_controlled(
        nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<PendingResume>()),
    )
    .unwrap();
    app.wait_for("text:Ready").unwrap();
    app.press("label:Act").unwrap();
    app.press("label:Check resume").unwrap();
    app.wait_for("text:Resume verified").unwrap();
}
