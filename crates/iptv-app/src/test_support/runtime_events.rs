#![cfg(not(target_family = "wasm"))]

use std::cell::RefCell;
use std::collections::BTreeSet;

use iptv_presentation::lists::{ChannelList, FAVORITES};
use iptv_presentation::panels::Shown;
use nsh_core::element::create_root;
use nsh_core::prelude::*;

use super::*;
use crate::ViewMode;
use crate::root;
use crate::root::guide::{GuideCommand, GuideStore};
use crate::root::player::PlayerCommand;
use crate::stores::chrome::ChromeStore;
use crate::stores::fakes::playback_controllers_tests::with_fixture;
use crate::stores::panels::{PanelsPort, PanelsStore, noop_test_hooks};
use crate::stores::shared::{SharedCommand, SharedStore};
use crate::stores::window::FixtureStores;
use crate::wiring::runtime_owner::with_runtime;

fn with_runtime_fixture(test: impl FnOnce(Rc<iptv_runtime::Runtime>)) {
    let directory = tempfile::tempdir().unwrap();
    let runtime = Rc::new(iptv_runtime::Runtime::new(iptv_runtime::Ports::new(
        directory.path().to_path_buf(),
        |_| Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x44; 32])),
    )));
    runtime.set_test_schedule(Rc::new(iptv_core::guide::SyntheticSchedule));
    with_runtime(Rc::clone(&runtime), || test(runtime));
}

fn with_application(test: impl FnOnce(Rc<iptv_runtime::Runtime>)) {
    let graph = nsh_core::element::Runtime::default();
    let _entered = graph.enter();
    with_runtime_fixture(test);
}

fn favorites_root() -> (Owner, (SharedStore, GuideStore)) {
    create_root(|| {
        let shared = SharedStore::new();
        let guide = GuideStore::new(
            Rc::new(ChannelList::new(FAVORITES, vec![])),
            crate::stores::guide::GuideHooks::default(),
        );
        FixtureStores::default().with(shared).with(guide).provide();
        guide.command(GuideCommand::SelectGroup(FAVORITES));
        (shared, guide)
    })
}

#[test]
fn favorites_are_rebuilt_after_publication_and_before_the_list_tick() {
    with_application(|runtime| {
        runtime.toggle_favorite(1);
        let (owner, (shared, guide)) = favorites_root();
        let trace = Rc::new(RefCell::new(Vec::new()));
        owner.run({
            let trace = Rc::clone(&trace);
            move || {
                effect(move || {
                    let list = guide.list_rc();
                    trace.borrow_mut().push((
                        shared.favorites_contains(1),
                        shared.has_vod(),
                        shared.any_vod(),
                        list.channel(0),
                        shared.list_version(),
                    ));
                });
            }
        });
        trace.borrow_mut().clear();

        apply(
            owner,
            RuntimeEvent::FavoritesChanged {
                channels: BTreeSet::from([1]),
                has_vod: true,
                any_vod: true,
            },
        );

        let trace = trace.borrow();
        let first_list = trace.iter().find(|sample| sample.3 == Some(1)).unwrap();
        assert_eq!(*first_list, (true, true, true, Some(1), 0));
        let first_tick = trace.iter().find(|sample| sample.4 == 1).unwrap();
        assert_eq!(*first_tick, (true, true, true, Some(1), 1));
        owner.dispose();
    });
}

#[test]
fn favorite_reordering_rebuilds_the_selected_list_before_the_tick() {
    with_application(|runtime| {
        let (owner, (shared, guide)) = favorites_root();
        runtime.toggle_favorite(0);
        runtime.toggle_favorite(1);
        crate::guide::lists::favorites_changed(owner);
        let initial_first = guide.list_rc().channel(0).unwrap();
        let next_first = 1 - initial_first;
        let key = runtime.schedule().channel_key(next_first).unwrap();
        let trace = Rc::new(RefCell::new(Vec::new()));
        owner.run({
            let trace = Rc::clone(&trace);
            move || {
                effect(move || {
                    trace
                        .borrow_mut()
                        .push((guide.list_rc().channel(0), shared.list_version()));
                });
            }
        });
        trace.borrow_mut().clear();
        runtime.bind(move |event| {
            if matches!(event, RuntimeEvent::FavoriteOrderChanged) {
                apply(owner, event);
            }
        });

        runtime.reorder_favorite(&key, 0);

        assert_eq!(
            *trace.borrow(),
            [(Some(next_first), 0), (Some(next_first), 1)]
        );
        runtime.unbind();
        owner.dispose();
    });
}

#[test]
fn schedule_changes_publish_restored_focus_and_catalog_tick_in_one_batch() {
    with_application(|runtime| {
        let current = runtime.schedule();
        let previous = Rc::clone(&current);
        let (owner, (shared, guide)) = create_root(|| {
            let shared = SharedStore::new();
            let (player, _) = crate::root::player::build_player_store_with(
                crate::root::window_wiring::player_listener(Owner::current()),
            );
            let guide = GuideStore::new(
                Rc::new(ChannelList::new(iptv_presentation::lists::ALL, vec![1, 0])),
                crate::stores::guide::GuideHooks::default(),
            );
            FixtureStores::default()
                .with(shared)
                .with(guide)
                .with(player)
                .provide();
            (shared, guide)
        });
        let trace = Rc::new(RefCell::new(Vec::new()));
        owner.run({
            let trace = Rc::clone(&trace);
            move || {
                effect(move || {
                    let list = guide.list_rc();
                    trace.borrow_mut().push((
                        shared.data_version(),
                        shared.library_catalog_shown(),
                        list.channel(guide.focus_channel()),
                        list.channel(0),
                    ));
                });
            }
        });
        assert_eq!(*trace.borrow(), [(0, false, Some(1), Some(1))]);
        trace.borrow_mut().clear();

        apply(
            owner,
            RuntimeEvent::ScheduleChanged {
                previous,
                current,
                cause: ScheduleCause::Catalog {
                    has_vod: false,
                    any_vod: false,
                },
            },
        );

        assert_eq!(*trace.borrow(), [(1, true, Some(1), Some(0))]);
        owner.dispose();
    });
}

struct ObservePanelClock {
    chrome: ChromeStore,
    modes: Rc<RefCell<Vec<ViewMode>>>,
}

impl PanelsPort for ObservePanelClock {
    fn now_ms(&self) -> u64 {
        self.modes
            .borrow_mut()
            .push(untracked(|| self.chrome.mode()));
        0
    }

    fn assistive(&self) -> bool {
        false
    }

    fn schedule_at(&self, _: u64, _: Box<dyn FnOnce()>) {}
}

#[test]
fn fullscreen_resume_enters_fullscreen_before_showing_the_playback_banner() {
    #[component]
    fn Probe() -> impl IntoElement {
        with_runtime_fixture(|_| {
            let owner = Owner::current();
            let shared = SharedStore::new();
            let chrome = ChromeStore::new(
                shared.settings_facts(),
                crate::stores::chrome::ChromeHooks::default(),
            );
            let (player, _) = crate::root::player::build_player_store_with(
                crate::root::window_wiring::player_listener(Owner::current()),
            );
            let guide = crate::root::guide::build_guide_store(owner);
            let modes = Rc::new(RefCell::new(Vec::new()));
            let panels = PanelsStore::new(
                ObservePanelClock {
                    chrome,
                    modes: Rc::clone(&modes),
                },
                noop_test_hooks(),
            );
            FixtureStores::default()
                .with(chrome)
                .with(player)
                .with(guide)
                .with(panels)
                .provide();
            crate::root::live_tune::LiveTuneEpoch::new(0).provide();

            assert!(modes.borrow().is_empty());
            apply(
                owner,
                RuntimeEvent::ResumeChannel {
                    channel: 1,
                    group: None,
                    name: "Generated Channel".into(),
                },
            );

            assert_eq!(*modes.borrow(), [ViewMode::Fullscreen]);
            assert_eq!(panels.shown_untracked(), Shown::Banner);
        });
        view().child(text("Resume order verified"))
    }

    let mut app = crate::test_support::headless::Headless::start(nsh_engine::EngineConfig::new(
        nsh_core::element::Root::of::<Probe>(),
    ))
    .unwrap();
    app.wait_for("text:Resume order verified").unwrap();
}

#[test]
fn resume_channel_waits_while_the_add_playlist_wizard_is_open() {
    crate::stores::fakes::playback_controllers_tests::with_fixture(|fx| {
        let ui = fx.owner;
        ui.run(|| crate::root::live_tune::LiveTuneEpoch::new(0).provide());
        let resume = || RuntimeEvent::ResumeChannel {
            channel: 1,
            group: None,
            name: "Generated Channel 1".into(),
        };
        let mode = untracked(|| fx.chrome.mode());
        fx.wizard.open_add();
        assert!(fx.wizard.is_open_untracked());

        // The saved source finishes signing in after Add Playlist opened.
        apply(ui, resume());
        assert_eq!(crate::root::player::playing_untracked(ui), None);
        assert_eq!(untracked(|| fx.chrome.mode()), mode);
        assert!(fx.wizard.is_open_untracked());
        assert!(fx.player.wants_resume());

        // The same event is eligible when the wizard is closed.
        fx.wizard.close_after_external_import();
        apply(ui, resume());
        assert_eq!(crate::root::player::playing_untracked(ui), Some(1));
        assert_eq!(untracked(|| fx.chrome.mode()), ViewMode::Fullscreen);
        fx.dispose();
    });
}

fn combined_resume() -> RuntimeEvent {
    RuntimeEvent::ResumeChannel {
        channel: 1,
        name: "Combined channel".into(),
        group: Some("no-longer-listed".into()),
    }
}

fn assert_late_resume(event: fn() -> RuntimeEvent, name: &'static str, focus: usize) {
    with_fixture(move |fx| {
        let ui = fx.owner;
        ui.run(|| root::live_tune::LiveTuneEpoch::new(0).provide());
        fx.runtime
            .save_last_watched(None, "synthetic:1", Some("no-longer-listed"));
        crate::guide::lists::rebuild(ui, false);
        let focused = || fx.guide.list_rc().channel(fx.guide.focus_channel());
        assert_eq!(focused(), Some(0));

        let refused = |playing| {
            apply(ui, event());
            assert!(fx.player.wants_resume());
            assert_eq!(root::player::playing_untracked(ui), playing);
            assert_eq!(fx.player.startup_channel(), None);
            assert_eq!(focused(), Some(0));
            assert_eq!(root::chrome::mode_untracked(ui), ViewMode::Guide);
        };
        let key = iptv_settings::keys::RESUME_LAST_CHANNEL.as_str();
        fx.runtime
            .set_setting(key, iptv_settings::Value::Bool(false))
            .unwrap();
        refused(None);
        fx.runtime
            .set_setting(key, iptv_settings::Value::Bool(true))
            .unwrap();

        root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
        refused(Some(0));
        root::player::command(ui, PlayerCommand::SetPlaying(None));

        fx.wizard.open_add();
        refused(None);
        fx.wizard.close_after_external_import();

        apply(ui, event());
        assert_eq!(root::player::playing_untracked(ui), Some(1));
        assert_eq!(fx.player.startup_channel().as_deref(), Some(name));
        assert_eq!(focused(), Some(focus));
        assert_eq!(root::chrome::mode_untracked(ui), ViewMode::Fullscreen);
        assert_eq!(fx.panels.shown_untracked(), Shown::Banner);
        fx.dispose();
    });
}

#[test]
fn late_single_playlist_resume_falls_back_to_the_channel_for_a_missing_group() {
    assert_late_resume(|| RuntimeEvent::SourceReady(true), "Channel 2", 1);
}

#[test]
fn late_combined_resume_keeps_guide_focus_for_a_missing_group() {
    assert_late_resume(combined_resume, "Combined channel", 0);
}

#[test]
fn late_resume_does_not_reclaim_a_request_canceled_by_a_source_change() {
    with_fixture(|fx| {
        let ui = fx.owner;
        ui.run(|| root::live_tune::LiveTuneEpoch::new(0).provide());
        fx.runtime.save_last_channel(None, "synthetic:1");
        assert!(fx.player.request_resume());
        apply(ui, RuntimeEvent::SourceChanged);
        assert!(!fx.player.resume_pending());
        for event in [RuntimeEvent::SourceReady(true), combined_resume()] {
            apply(ui, event);
            assert_eq!(root::player::playing_untracked(ui), None);
            assert_eq!(fx.player.startup_channel(), None);
            assert_eq!(root::chrome::mode_untracked(ui), ViewMode::Guide);
        }
        fx.dispose();
    });
}

#[test]
fn resume_channel_changes_guide_focus_only_after_playback_starts() {
    with_application(|runtime| {
        runtime.toggle_favorite(1);
        let (owner, guide) = create_root(|| {
            let shared = SharedStore::new();
            let guide = crate::root::guide::build_guide_store(Owner::current());
            let (player, _) = crate::root::player::build_player_store_with(
                crate::root::window_wiring::player_listener(Owner::current()),
            );
            FixtureStores::default()
                .with(guide)
                .with(player)
                .with(shared)
                .provide();
            crate::root::live_tune::LiveTuneEpoch::new(0).provide();
            guide
        });
        let focused_playback = Rc::new(RefCell::new(Vec::new()));
        owner.run({
            let focused_playback = Rc::clone(&focused_playback);
            move || {
                effect(move || {
                    let list = guide.list_rc();
                    if list.entry() == FAVORITES && list.channel(guide.focus_channel()) == Some(1) {
                        focused_playback
                            .borrow_mut()
                            .push(crate::root::player::playing_untracked(owner));
                    }
                });
            }
        });

        apply(
            owner,
            RuntimeEvent::ResumeChannel {
                channel: 1,
                group: None,
                name: "Generated Channel 1".into(),
            },
        );
        let focus_updates = focused_playback.borrow().len();
        assert!(focus_updates > 0);
        assert!(
            focused_playback
                .borrow()
                .iter()
                .all(|playing| *playing == Some(1))
        );
        assert_eq!(crate::root::player::playing_untracked(owner), Some(1));

        apply(
            owner,
            RuntimeEvent::ResumeChannel {
                channel: 0,
                group: None,
                name: "Generated Channel 0".into(),
            },
        );
        assert_eq!(focused_playback.borrow().len(), focus_updates);
        assert_eq!(crate::root::player::playing_untracked(owner), Some(1));
        assert_eq!(guide.list_rc().channel(guide.focus_channel()), Some(1));
        owner.dispose();
    });
}

#[test]
fn account_limit_reaches_runtime_before_the_event_and_then_reaches_shared_facts() {
    with_application(|runtime| {
        let (owner, shared) = create_root(|| {
            let shared = SharedStore::new();
            shared.apply(SharedCommand::SetAccountStreams(Some(1)));
            FixtureStores::default().with(shared).provide();
            shared
        });
        let runtime_in_sink = Rc::downgrade(&runtime);
        runtime.bind(move |event| {
            let runtime = runtime_in_sink.upgrade().unwrap();
            let RuntimeEvent::AccountStreams(limit) = event else {
                panic!("unexpected runtime event");
            };
            assert_eq!(runtime.account_limit(), limit);
            assert_eq!(shared.account_streams(), Some(1));
            apply(owner, RuntimeEvent::AccountStreams(limit));
            assert_eq!(shared.account_streams(), limit);
        });

        runtime.emit(RuntimeEvent::AccountStreams(Some(3)));
        runtime.unbind();
        assert_eq!(runtime.account_limit(), Some(3));
        assert_eq!(shared.account_streams(), Some(3));
        owner.dispose();
    });
}

#[test]
fn library_changes_publish_the_tick_before_enforcing_external_player_state() {
    use iptv_core::parental::Target;
    use iptv_guide::playback::SourceAuthority;
    use iptv_presentation::external_player::Handoff;
    use iptv_providers::{
        SecretUrl,
        model::{M3uSourceConfig, SourceConfig},
    };

    with_application(|_| {
        let playlist = iptv_providers::m3u::parse_m3u(concat!(
            "#EXTM3U\n",
            "#EXTINF:-1,Generated channel\n",
            "https://example.test/stream.ts\n",
        ));
        let authority = SourceAuthority::new(
            1,
            "generated-profile".into(),
            SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new("https://example.test/playlist.m3u"),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        )
        .resolve(&playlist.channels.items[0]);
        let (owner, (shared, external_player)) = create_root(|| {
            let shared = SharedStore::new();
            let external_player = crate::root::external_player::build_external_player_store();
            let activated = external_player.activate(
                Handoff {
                    ticket: external_player.request_untracked(),
                    target: Target::live(1, "generated-channel"),
                },
                crate::root::external_player::ExternalTransport {
                    authority,
                    group: "generated-group".into(),
                    session: crate::host::ExternalSession::retired_for_test(),
                },
            );
            assert!(activated);
            FixtureStores::default()
                .with(external_player)
                .with(shared)
                .provide();
            (shared, external_player)
        });
        let active_at_library_tick = Rc::new(RefCell::new(Vec::new()));
        owner.run({
            let active_at_library_tick = Rc::clone(&active_at_library_tick);
            move || {
                effect(move || {
                    if shared.library_version() != 0 {
                        active_at_library_tick
                            .borrow_mut()
                            .push(untracked(|| external_player.active().is_some()));
                    }
                });
            }
        });

        apply(owner, RuntimeEvent::LibraryChanged);

        assert_eq!(*active_at_library_tick.borrow(), [true]);
        assert_eq!(shared.library_version(), 1);
        assert!(external_player.active().is_none());
        owner.dispose();
    });
}

#[test]
fn refresh_progress_updates_activity_and_identifies_terminal_trim_states() {
    use iptv_core::add_playlist::{FailureKind, ImportCounts, ImportFailure};
    use iptv_runtime::model::{Activity, SourceId};

    let done = Activity::Done(Ok(ImportCounts::default()));
    let rejected = Activity::Rejected(ImportFailure::new(FailureKind::Network));
    assert!(!should_trim_heap_after_refresh(Some(&Activity::Running(
        None
    ))));
    assert!(!should_trim_heap_after_refresh(Some(&Activity::Checking(
        None
    ))));
    assert!(should_trim_heap_after_refresh(Some(&done)));
    assert!(should_trim_heap_after_refresh(Some(&rejected)));
    assert!(should_trim_heap_after_refresh(None));

    with_application(|_| {
        let (owner, shared) = create_root(|| {
            let shared = SharedStore::new();
            FixtureStores::default().with(shared).provide();
            shared
        });
        let source = SourceId(1);

        apply(
            owner,
            RuntimeEvent::RefreshProgress(source, Some(Activity::Running(None))),
        );
        assert!(matches!(
            shared.library_activity().get(&source),
            Some(Activity::Running(None))
        ));

        apply(owner, RuntimeEvent::RefreshProgress(source, Some(done)));
        assert!(matches!(
            shared.library_activity().get(&source),
            Some(Activity::Done(_))
        ));

        apply(owner, RuntimeEvent::RefreshProgress(source, None));
        assert!(!shared.library_activity().contains_key(&source));
        owner.dispose();
    });
}
