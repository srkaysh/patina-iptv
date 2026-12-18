//! Window entry points against live, absent, and disposed store owners.

use std::cell::Cell;
use std::rc::Rc;
use std::task::{Context, Waker};

use iptv_library::{Playlist, SourceId};
use iptv_nav::Action;
use iptv_presentation::{
    chooser::Kind,
    lists::{ALL, ListId},
    menu::{MenuItem, Origin},
    panels::Control as PanelControl,
    play_bar::Control as BarControl,
    player_options::PictureSize,
    search::SearchAction,
};
use iptv_providers::model::SourceKind;
use nsh_core::element::{Root, Runtime, create_root};
use nsh_core::prelude::*;

use super::{NoTasks, chooser, menu, picker, search};
use crate::{
    root,
    stores::{
        chooser::ChooserStore,
        menu::{MenuActivation, MenuPort, MenuStore},
        ports::{BoxFuture, KeyboardPort, NoticePort, StoreNotice, TaskPort},
        search::{SearchRegistry, SearchStore},
        window::{FixtureStores, SecondaryStores, WindowSet},
    },
};

struct ReadyTasks;

impl TaskPort for ReadyTasks {
    fn spawn(&self, mut task: BoxFuture<()>) {
        assert!(
            task.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_ready(),
            "the in-memory fixture task should complete on its first poll"
        );
    }
}

struct NoUi;

impl NoticePort for NoUi {
    fn notify(&self, notice: StoreNotice) {
        panic!("unexpected window store notice: {notice:?}");
    }
}

impl KeyboardPort for NoUi {
    fn dismiss_keyboard(&self) {}
}

fn modal_stores(
    surface: usize,
    registry: SearchRegistry,
    menu_port: menu::FakeMenuPort,
    search_port: search::FakeSearchPort,
) -> (ChooserStore, MenuStore, SearchStore) {
    let chooser = ChooserStore::new(
        chooser::FakeChooserPort::default(),
        NoTasks,
        chooser::hooks(),
    );
    let surfaces = crate::stores::surfaces::SurfacesStore::new();
    let menu = MenuStore::new(
        surface,
        menu_port,
        ReadyTasks,
        NoUi,
        surfaces,
        menu::hooks(),
    );
    let search = SearchStore::new(
        surface,
        registry,
        search_port,
        ReadyTasks,
        NoUi,
        NoUi,
        surfaces,
        search::hooks(),
    );
    (chooser, menu, search)
}

fn main_fixture(
    registry: SearchRegistry,
    menu_port: menu::FakeMenuPort,
    search_port: search::FakeSearchPort,
) -> (ChooserStore, crate::stores::media::MediaStore) {
    let (chooser, menu, search) = modal_stores(0, registry, menu_port, search_port);
    let (player, _) = root::player::build_player_store();
    let (picker, media, _) =
        picker::fixture(None, chooser, crate::stores::shared::SharedStore::new());
    FixtureStores::default()
        .with(chooser)
        .with(menu)
        .with(search)
        .with(player)
        .with(picker)
        .with(media)
        .provide();
    (chooser, media)
}

fn secondary_fixture(
    parent: Owner,
    registry: SearchRegistry,
    menu_port: menu::FakeMenuPort,
    search_port: search::FakeSearchPort,
) -> (ChooserStore, crate::stores::media::MediaStore) {
    let owner = Owner::current();
    WindowSet::begin_secondary(owner);
    assert!(WindowSet::of(owner).is_none());
    assert!(owner.run(WindowSet::lookup).chooser().is_none());
    assert!(owner.run(WindowSet::lookup).picker().is_none());
    assert!(WindowSet::picker(owner).is_none());

    let directory = tempfile::tempdir().unwrap();
    let runtime = Rc::new(crate::wiring::runtime_owner::new_runtime(
        directory.path().to_owned(),
    ));
    cleanup(move || drop(directory));
    let (chooser, menu, search) = modal_stores(1, registry, menu_port, search_port);
    let shared = root::shared::build_shared_store();
    let chrome = root::chrome::build_chrome_store(owner, shared.settings_facts());
    let (player, _) = root::player::build_secondary_player_store(parent, 1);
    let (picker, media, _) = picker::fixture(Some((parent, 1)), chooser, shared);
    assert!(WindowSet::picker(owner).is_none());
    WindowSet::Secondary(Rc::new(SecondaryStores {
        channels_list: root::channels_list::build_channels_list_store(owner, chrome),
        chooser,
        chrome,
        guide: root::guide::build_secondary_guide_store(parent, owner),
        media,
        menu,
        organization: crate::stores::organization::OrganizationStore::new(
            crate::shell::ports::organization::LiveOrganizationPort::new(runtime.clone()),
            NoTasks,
            NoUi,
            NoUi,
            root::organization::hooks(owner),
        ),
        panels: root::panels::build_panels_store(shared.epoch()),
        parental: crate::stores::parental::ParentalStore::new(
            crate::shell::ports::parental::LiveParentalPort::new(runtime),
            NoTasks,
            NoUi,
            NoUi,
            crate::stores::parental::ParentalHooks::default(),
        ),
        picker,
        pip: root::pip::build_pip_store(owner, false),
        play_bar: root::play_bar::build_play_bar_store(owner, shared.epoch()),
        player,
        player_windows: root::player_windows::build_player_windows_store(),
        search,
        shared,
        tune: crate::stores::tune::TuneStore::new(1),
    }))
    .provide(owner);
    (chooser, media)
}

fn playlist(id: i64, name: &str) -> Playlist {
    Playlist {
        incarnation: "generated".into(),
        policy: Default::default(),
        id: SourceId(id),
        name: name.to_owned(),
        kind: SourceKind::M3u,
        channels: 1,
        has_movies: false,
        has_series: false,
        movies_failed: None,
        series_failed: None,
        updated_at: None,
        failed: None,
        guides: Vec::new(),
        guide_failed: false,
        user_agent: None,
        from_file: false,
        linked: false,
    }
}

#[derive(Clone, PartialEq, Props)]
struct WindowStoreFixtureProps {
    case: String,
}

#[component]
fn WindowStoreFixture(props: WindowStoreFixtureProps) -> impl IntoElement {
    match props.case.as_str() {
        "playlist-pin" => playlist_pin_follows_reordering_and_rejects_id_reuse(),
        "menu" => secondary_menu_shares_playlist_visibility_without_sharing_its_overlay(),
        "search" => search_history_is_shared_but_open_screens_are_window_local(),
        "disposed" => window_entry_points_discard_calls_after_the_owner_is_disposed(),
        "construction" => a_secondary_cannot_resolve_the_main_store_set(),
        "sports" => a_sibling_player_window_follows_settings_sports(),
        "window-limit" => every_secondary_surface_held_closes_new_window_and_multiview(),
        "sports-off" => a_sibling_player_window_has_no_sports_when_settings_turn_them_off(),
        "absent-bindings" => moved_playback_bindings_handle_absent_stores(),
        "failed-first" => a_failed_test_holds_its_main_window(),
        "failed-next" => the_next_test_opens_a_main_window(),
        other => panic!("unknown window store test case {other}"),
    }
    view().child(text("Window store checks finished"))
}

#[test]
fn w_typed_main_stores_are_hidden_during_secondary_construction() {
    let mut app = run_window_store_fixture("construction");
    // The completion text is rendered whatever the deferred checks do: wait
    // for the checks themselves (they panic on the engine thread if a bind
    // is missing, and then never record that they ran).
    app.wait_outside(
        "the deferred construction checks ran",
        std::time::Duration::from_secs(5),
        || CONSTRUCTION_CHECKS_RAN.load(std::sync::atomic::Ordering::Acquire),
    )
    .unwrap();
}

/// Set by the last step of the construction case's deferred checks.
static CONSTRUCTION_CHECKS_RAN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// One main window at a time per process. The app root activates the
/// process-wide diagnostics storage for its data directory
/// (`shell/app.rs` `ready_app`), and every fixture has its own directory, so
/// two of them alive together trip its directory check.
///
/// The lock also disposes every main window this thread installed, when it is
/// released by any way, a failed assertion included, and before the next test
/// may take it: a test needs no guard of its own to leave nothing behind.
fn one_main_window() -> MainWindowLock {
    static MAIN_WINDOW: std::sync::Mutex<()> = std::sync::Mutex::new(());
    MainWindowLock {
        _lock: MAIN_WINDOW
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    }
}

struct MainWindowLock {
    /// Released after `drop` has disposed the windows (fields drop after).
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Drop for MainWindowLock {
    fn drop(&mut self) {
        crate::shell::app::dispose_main_windows_for_window_test();
    }
}

/// Windows a test built on its own thread, disposed when the test ends by
/// any way, a failed assertion included.
///
/// A main window holds the process-wide diagnostics storage for its data
/// directory until its owner is disposed (`shell/app.rs` `ready_app`). A test
/// that panics before its own `dispose` calls would leave that storage
/// activated for a directory that is about to be removed, and the next main
/// window of the process, in another test, would trip the directory check
/// and fail with it: one broken test reported as several.
///
/// A test whose windows outlive its function holds the one-main-window lock
/// here too, so the lock is released only after the windows are gone.
#[derive(Default)]
struct Windows {
    owners: Vec<Owner>,
    /// Released after the owners are disposed (fields drop after `drop`).
    _lock: Option<MainWindowLock>,
}

impl Windows {
    fn holding(lock: MainWindowLock) -> Self {
        Self {
            owners: Vec::new(),
            _lock: Some(lock),
        }
    }

    fn adopt(&mut self, window: Owner) -> Owner {
        self.owners.push(window);
        window
    }
}

impl Drop for Windows {
    fn drop(&mut self) {
        // Secondary windows first, as the tests do themselves.
        for window in self.owners.drain(..).rev() {
            if window.is_live() {
                window.dispose();
            }
        }
    }
}

fn a_secondary_cannot_resolve_the_main_store_set() {
    // Held until the windows are disposed, which happens in the deferred
    // checks below, after this function has returned, or when they fail.
    let mut windows = Windows::holding(one_main_window());
    let directory = tempfile::tempdir().unwrap();
    let mut ports = iptv_runtime::Ports::new(directory.path().to_owned(), |_| {
        Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x44; 32]))
    });
    ports.sports_default = || true;
    let runtime = Rc::new(iptv_runtime::Runtime::new(ports));
    // The windows' effects run after this function returns, at the end of the
    // fixture's round: the runtime stays bound, and its directory alive, until
    // the fixture owner is disposed.
    crate::wiring::runtime_owner::bind_test_runtime(runtime.clone());
    cleanup(move || drop(directory));
    let (main, nested) = create_root(|| {
        let main = windows.adopt(Owner::current());
        crate::shell::app::install_main_for_window_test();
        assert!(matches!(WindowSet::of(main), Some(WindowSet::Main(_))));
        assert!(
            main.run(WindowSet::lookup)
                .main(|main| main.backup)
                .is_some()
        );
        assert!(WindowSet::picker(main).is_some());
        let (secondary, ()) = create_root(|| {
            let secondary = windows.adopt(Owner::current());
            assert!(matches!(WindowSet::of(secondary), Some(WindowSet::Main(_))));
            let observed = Rc::new(Cell::new(false));
            let during_construction = Rc::clone(&observed);
            crate::shell::app::install_secondary_for_window_test(
                secondary,
                main,
                1,
                move |owner| {
                    assert_eq!(owner, secondary);
                    assert!(WindowSet::of(owner).is_none());
                    assert!(owner.run(WindowSet::lookup).chooser().is_none());
                    assert!(owner.run(WindowSet::lookup).picker().is_none());
                    assert!(WindowSet::picker(owner).is_none());
                    assert_missing_main_only_features(owner);
                    during_construction.set(true);
                },
            );
            assert!(observed.get(), "the production installer ran the probe");
            assert!(matches!(
                WindowSet::of(secondary),
                Some(WindowSet::Secondary(_))
            ));
            assert!(
                secondary
                    .run(WindowSet::lookup)
                    .main(|main| main.backup)
                    .is_none()
            );
            assert!(
                secondary
                    .run(WindowSet::lookup)
                    .main(|main| main.settings)
                    .is_none()
            );
            assert_installed_pickers(main, secondary);
            assert_construction_binds(main, secondary, 1);
            assert_missing_main_only_features(secondary);
            let before = crate::root::shared::settings_version(secondary);
            runtime.bind(move |event| {
                crate::wiring::runtime_events::apply(main, event);
            });
            let key = iptv_settings::keys::SPORTS_ENABLED;
            assert!(runtime.setting_flag(key));
            runtime
                .set_setting(key.as_str(), iptv_settings::Value::Bool(false))
                .unwrap();
            assert_eq!(crate::root::shared::settings_version(main), before + 1);
            assert_eq!(crate::root::shared::settings_version(secondary), before + 1);
            runtime.unbind();
        });
        secondary
    });
    let sibling = sibling_window_installs_its_own_binds(main, &mut windows);
    // The fixture runs inside one reactive round: the windows' effects
    // wait for its end, so reading what they did needs an effect made
    // after theirs, which runs after them in creation order. The windows
    // are disposed from it, since a disposed effect never runs.
    after_the_windows_effects(move || {
        assert_shared_binds(main, "main window");
        assert_shared_binds(nested, "a player window nested in the main root");
        assert_shared_binds(sibling, "a player window beside the main root");
        nested.dispose();
        assert!(WindowSet::of(nested).is_none());
        assert!(root::live_tune::LiveTuneEpoch::of(nested).is_none());
        assert!(WindowSet::picker(nested).is_none());
        sibling.dispose();
        assert!(WindowSet::of(sibling).is_none());
        assert!(root::live_tune::LiveTuneEpoch::of(sibling).is_none());
        assert!(matches!(WindowSet::of(main), Some(WindowSet::Main(_))));
        main.dispose();
        drop(windows);
        CONSTRUCTION_CHECKS_RAN.store(true, std::sync::atomic::Ordering::Release);
    });
}

/// Runs `check` once, after the effects the fixture queued so far.
fn after_the_windows_effects(check: impl FnOnce() + 'static) {
    let check = std::cell::RefCell::new(Some(check));
    effect(move || {
        if let Some(check) = check.borrow_mut().take() {
            untracked(check);
        }
    });
}

/// Each window's construction ran the binds its features need. A missing
/// bind would otherwise degrade silently: these handles read as absent.
fn assert_construction_binds(main: Owner, secondary: Owner, surface: usize) {
    let tune_surface =
        |owner: Owner| root::live_tune::LiveTuneEpoch::of(owner).map(|epoch| epoch.surface);
    assert_eq!(tune_surface(main), Some(0), "main window tune epoch");
    assert_eq!(
        tune_surface(secondary),
        Some(surface),
        "a player window tunes its own surface"
    );
    assert!(
        crate::playback::player::cast_playback(main).is_bound(),
        "the main window's playback reaches its cast store"
    );
    assert!(
        !crate::playback::player::cast_playback(secondary).is_bound(),
        "a player window keeps local transport"
    );
    let recordings = main
        .run(WindowSet::lookup)
        .main(|main| main.recordings)
        .expect("main window recordings store");
    assert!(recordings.is_bound(), "main window started recordings");
}

/// The binds every window runs through `bind_window`: each one's effect has
/// run at least once, which the counters record (they move only inside
/// those effects). Call it after the fixture's effects have run.
fn assert_shared_binds(owner: Owner, window: &str) {
    let lookup = || owner.run(WindowSet::lookup);
    assert!(
        lookup().menu().expect("menu store").bind_runs() > 0,
        "{window}: menu bind"
    );
    assert!(
        lookup().panels().expect("panels store").offer_runs() > 0,
        "{window}: offered panel controls bind"
    );
    assert!(
        lookup().search().expect("search store").data_checks() > 0,
        "{window}: search data effect"
    );
}

/// Production mounts a desktop player window beside the main window, not
/// inside it (`shell/app.rs`, `player_windows::windows`): nothing the main
/// root provides is visible from the secondary root by context lookup. The
/// root is created outside the main root's closure, with the same main window
/// still live (a second main window in one fixture would trip the process-wide
/// diagnostics storage and the kit's window facts). It takes surface 2: the
/// nested window is still live and the search registry is keyed by surface.
fn sibling_window_installs_its_own_binds(main: Owner, windows: &mut Windows) -> Owner {
    let (secondary, ()) = create_root(|| {
        let secondary = windows.adopt(Owner::current());
        assert!(
            WindowSet::of(secondary).is_none(),
            "a sibling root cannot see the main window's stores"
        );
        crate::shell::app::install_secondary_for_window_test(secondary, main, 2, |_| {});
    });
    assert!(matches!(WindowSet::of(main), Some(WindowSet::Main(_))));
    assert!(matches!(
        WindowSet::of(secondary),
        Some(WindowSet::Secondary(_))
    ));
    assert_construction_binds(main, secondary, 2);
    assert_missing_main_only_features(secondary);
    secondary
}

fn assert_installed_pickers(main: Owner, secondary: Owner) {
    let main_picker = WindowSet::picker(main).unwrap();
    let secondary_picker = WindowSet::picker(secondary).unwrap();

    secondary_picker.open_panel(PanelControl::SleepTimer);
    assert_eq!(
        root::chooser::open_kind(secondary),
        Some(Kind::Presented("playback-sleep")),
        "the installed secondary picker must open the secondary chooser"
    );
    assert_eq!(root::chooser::open_kind(main), None);
    root::chooser::close(secondary);

    main_picker.open_panel(PanelControl::AudioOffset);
    assert_eq!(
        root::chooser::open_kind(main),
        Some(Kind::Presented("playback-delay")),
        "the installed main picker must open the main chooser"
    );
    assert_eq!(root::chooser::open_kind(secondary), None);
    root::chooser::close(main);

    assert_eq!(
        root::shared::picture_for_channel(main, None),
        PictureSize::Normal
    );
    secondary_picker.open_panel(PanelControl::Scaling);
    assert_eq!(
        root::chooser::open_kind(secondary),
        Some(Kind::Presented("playback-picture"))
    );
    assert_eq!(root::chooser::open_kind(main), None);
    let chooser = secondary.run(WindowSet::lookup).chooser().unwrap();
    let row = PictureSize::ALL
        .iter()
        .position(|size| *size == PictureSize::Zoom)
        .unwrap();
    chooser.press_row(row, Some(chooser.presented_pick(row).unwrap()), || {});
    assert_eq!(root::chooser::open_kind(secondary), None);
    assert_eq!(
        root::shared::picture_for_channel(main, None),
        PictureSize::Zoom
    );
    assert_eq!(
        root::shared::picture_for_channel(secondary, None),
        PictureSize::Zoom
    );
}

fn run_window_store_fixture(case: &'static str) -> crate::test_support::headless::Headless {
    // MenuStore allocates a scroll element reference during construction.
    let root = Root::new::<WindowStoreFixture>(move || WindowStoreFixtureProps {
        case: case.to_owned(),
    });
    let mut app = crate::test_support::headless::Headless::start_controlled(
        nsh_engine::EngineConfig::new(root),
    )
    .unwrap();
    app.wait_for("text:Window store checks finished").unwrap();
    app
}

#[test]
fn w_playlist_pin_follows_reordering_and_rejects_id_reuse() {
    run_window_store_fixture("playlist-pin");
}

fn playlist_pin_follows_reordering_and_rejects_id_reuse() {
    let (owner, ()) = create_root(|| {
        let first = playlist(1, "First");
        let second = playlist(2, "Second");
        let port = menu::FakeMenuPort::new(vec![first.clone(), second.clone()]);
        let mut hooks = menu::hooks();
        let pending = Rc::new(Cell::new(None));
        let waiting = pending.clone();
        hooks.settings_guarded = Rc::new(move |run| waiting.set(Some(run)));
        let store = MenuStore::new(
            0,
            port.clone(),
            ReadyTasks,
            NoUi,
            crate::stores::surfaces::SurfacesStore::new(),
            hooks,
        );
        assert!(store.open_group_options(ALL));
        let request = || {
            store.perform(
                MenuItem::TogglePlaylist(SourceId(1)),
                MenuActivation::SELECT,
            );
            pending.take().expect("pending settings approval")
        };
        let resume = request();
        let mut replacement = first;
        replacement.incarnation = "replacement".into();
        port.replace_playlists(vec![replacement.clone(), second.clone()]);
        resume();
        assert!(port.playlists()[0].policy.enabled);

        let resume = request();
        port.replace_playlists(vec![second, replacement]);
        resume();
        assert!(!port.playlists()[1].policy.enabled);
        assert!(port.playlists()[0].policy.enabled);
    });
    owner.dispose();
}

#[test]
fn w_secondary_menu_shares_playlist_visibility_without_sharing_its_overlay() {
    run_window_store_fixture("menu");
}

fn secondary_menu_shares_playlist_visibility_without_sharing_its_overlay() {
    let menus = menu::FakeMenuPort::new(vec![playlist(1, "First"), playlist(2, "Second")]);
    let searches = search::FakeSearchPort::default();
    let registry = SearchRegistry::new();
    let (main, ()) = create_root(|| {
        let main = Owner::current();
        let (main_chooser, main_media) =
            main_fixture(registry.clone(), menus.clone(), searches.clone());
        main_media.set_volume(50);
        WindowSet::picker(main).unwrap().open(BarControl::Volume);
        assert_eq!(
            root::chooser::open_kind(main),
            Some(Kind::Presented("playback-volume"))
        );

        let (secondary, ()) = create_root(|| {
            let secondary = Owner::current();
            assert!(WindowSet::picker(main).is_some());
            assert!(WindowSet::picker(secondary).is_none());
            let (secondary_chooser, secondary_media) =
                secondary_fixture(main, registry, menus, searches);
            assert_eq!(root::chooser::open_kind(secondary), None);
            WindowSet::picker(secondary)
                .unwrap()
                .open_panel(PanelControl::SleepTimer);
            assert_eq!(
                root::chooser::open_kind(secondary),
                Some(Kind::Presented("playback-sleep"))
            );
            assert_eq!(
                root::chooser::open_kind(main),
                Some(Kind::Presented("playback-volume"))
            );
            secondary_chooser.pick(2);
            assert_eq!(secondary_media.sleep_minutes_untracked(), Some(30));
            assert_eq!(main_media.sleep_minutes_untracked(), None);
            assert_eq!(main_media.volume_level(), 50);
            assert_eq!(secondary_chooser.open_kind(), None);
            let secondary_volume = secondary_media.volume_level();
            main_chooser.pick(7);
            assert_eq!(main_media.volume_level(), 70);
            assert_eq!(secondary_media.volume_level(), secondary_volume);

            let item = MenuItem::TogglePlaylist(SourceId(1));
            let check = |owner: Owner| {
                owner
                    .run(WindowSet::lookup)
                    .menu()
                    .expect("the fixtures both offer a menu")
                    .panel_view()
                    .rows
                    .into_iter()
                    .find(|row| row.item == Some(item))
                    .and_then(|row| row.playlist_checked)
            };
            assert!(root::menu::open_group_options(secondary, ALL));
            assert_eq!(check(secondary), Some(true));
            assert!(!root::menu::is_menu_open(main));
            root::menu::perform(secondary, item);
            assert_eq!(check(secondary), Some(false));

            assert!(root::menu::open_group_options(main, ALL));
            assert_eq!(check(main), Some(false));
            root::menu::close(secondary);
            assert!(root::menu::is_menu_open(main));
        });
        secondary.dispose();
    });
    main.dispose();
}

#[test]
fn w_search_history_is_shared_but_open_screens_are_window_local() {
    run_window_store_fixture("search");
}

fn search_history_is_shared_but_open_screens_are_window_local() {
    let menus = menu::FakeMenuPort::default();
    let searches = search::FakeSearchPort::new(vec!["synthetic query".into()]);
    let registry = SearchRegistry::new();
    let history = |owner: Owner| {
        owner
            .run(WindowSet::lookup)
            .search()
            .expect("the fixtures both offer search")
            .read_screen(|screen| screen.state.history().to_list())
    };
    let (main, ()) = create_root(|| {
        let main = Owner::current();
        main_fixture(registry.clone(), menus.clone(), searches.clone());
        root::search::open(main);
        let (secondary, ()) = create_root(|| {
            let secondary = Owner::current();
            secondary_fixture(main, registry.clone(), menus.clone(), searches.clone());
            assert_eq!(history(secondary), None);
            root::search::open(secondary);
            assert_eq!(history(secondary), Some(vec!["synthetic query".into()]));
            root::search::clear_history(secondary);
            assert_eq!(history(secondary), Some(Vec::new()));

            assert_eq!(history(main), Some(vec!["synthetic query".into()]));
            root::search::close(secondary);
            assert!(root::search::is_open(main));
        });
        secondary.dispose();
        root::search::load_saved_history(main);
        let (reopened, ()) = create_root(|| {
            let reopened = Owner::current();
            secondary_fixture(main, registry, menus, searches);
            root::search::open(reopened);
            assert_eq!(history(reopened), Some(Vec::new()));
            assert_eq!(history(main), Some(vec!["synthetic query".into()]));
        });
        reopened.dispose();
    });
    main.dispose();
}

/// These entry points still receive Owners from observers and delayed tasks.
/// Invoke the operations directly so a stale owner cannot hide behind host filtering.
fn assert_missing_window_entry_points(owner: Owner) {
    let origin = Origin {
        channel: 0,
        program_start: 0,
    };
    let id = SourceId(1);

    assert!(WindowSet::picker(owner).is_none());
    root::play_bar::open_more_for_test(owner, Vec::new());
    root::chooser::open_remove_missing(owner, String::new(), Vec::new(), Vec::new());
    root::chooser::show_receivers(owner, Vec::new(), iptv_presentation::cast::Discovery::Idle);
    root::chooser::close_if_cast_or_airplay(owner);
    root::chooser::close_silent(owner);
    root::chooser::close(owner);
    assert!(!root::chooser::is_open(owner, false));
    assert!(!root::chooser::is_any_open(owner));
    assert!(!root::chooser::is_any_open_untracked(owner));
    assert!(root::chooser::open_kind(owner).is_none());
    assert!(root::chooser::open_kind_untracked(owner).is_none());

    root::menu::open(owner);
    root::menu::open_at(owner, 0);
    root::menu::open_channel(owner, 0);
    root::menu::open_timeline_context(owner);
    root::menu::open_description(owner, origin);
    root::menu::open_playlist_order(owner, id);
    root::menu::offer_external_player_reset(owner, ListId::All);
    assert!(!root::menu::open_group_options(owner, ALL));
    assert!(!root::menu::has_group_options(owner, ALL));
    assert!(!root::menu::open_empty_group_settings(owner));
    assert!(!root::menu::empty_group_settings_available(owner));
    root::menu::key_description(owner, Action::Select);
    root::menu::key_menu(owner, Action::Select);
    root::menu::perform(owner, MenuItem::TogglePlaylist(id));
    root::menu::catalog_changed(owner);
    let schedule = menu::FakeMenuPort::default().schedule();
    root::menu::invalidate_shifted_context(owner, schedule.clone(), schedule);
    root::menu::close_description(owner);
    root::menu::back(owner);
    root::menu::close_silent(owner);
    root::menu::close(owner);
    assert!(!root::menu::is_menu_open(owner));
    assert!(!root::menu::is_playlist_popup_open(owner));
    assert!(!root::menu::is_description_open(owner));
    assert!(!root::menu::is_description_open_untracked(owner));
    assert!(!root::menu::has_horizontal_stepper(owner));

    root::search::open(owner);
    root::search::open_to_pick(owner);
    root::search::load_saved_history(owner);
    root::search::key(owner, Action::Select);
    root::search::apply(owner, SearchAction::Clear);
    root::search::clear_history(owner);
    root::search::close(owner);
    assert!(!root::search::is_open(owner));
    assert!(!root::search::picking(owner));
}

#[test]
fn w_window_entry_points_discard_calls_after_the_owner_is_disposed() {
    run_window_store_fixture("disposed");
}

fn window_entry_points_discard_calls_after_the_owner_is_disposed() {
    let (main, ()) = create_root(|| {
        let main = Owner::current();
        let menus = menu::FakeMenuPort::new(vec![playlist(1, "First"), playlist(2, "Second")]);
        let searches = search::FakeSearchPort::default();
        let registry = SearchRegistry::new();
        let (_, main_media) = main_fixture(registry.clone(), menus.clone(), searches.clone());
        main_media.set_volume(50);
        WindowSet::picker(main).unwrap().open(BarControl::Volume);
        assert!(root::menu::open_group_options(main, ALL));
        root::search::open(main);

        let (secondary, ()) = create_root(|| {
            let secondary = Owner::current();
            assert!(WindowSet::picker(secondary).is_none());
            secondary_fixture(main, registry, menus, searches);
            WindowSet::picker(secondary)
                .unwrap()
                .open_panel(PanelControl::SleepTimer);
            root::search::open_to_pick(secondary);
            assert_eq!(
                root::chooser::open_kind(secondary),
                Some(Kind::Presented("playback-sleep"))
            );
            assert!(root::search::picking(secondary));
        });
        secondary.dispose();
        assert_missing_window_entry_points(secondary);
        assert_missing_main_only_features(secondary);
        assert_missing_organization_and_parental_stores(secondary);
        assert_missing_playback_facts(secondary);
        assert_eq!(
            root::chooser::open_kind(main),
            Some(Kind::Presented("playback-volume"))
        );
        assert!(WindowSet::picker(main).is_some());
        assert_eq!(main_media.volume_level(), 50);
        assert_eq!(main_media.sleep_minutes_untracked(), None);
        assert!(root::menu::is_menu_open(main));
        assert!(root::search::is_open(main));
        assert!(!root::search::picking(main));
    });
    main.dispose();
}

#[test]
fn w_absent_window_stores_keep_entry_point_fallbacks() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let (window, ()) = create_root(|| {
        let window = Owner::current();
        FixtureStores::default().provide();
        assert_missing_window_entry_points(window);

        assert_missing_main_only_features(window);
        assert_missing_organization_and_parental_stores(window);
        assert_missing_playback_facts(window);
        for overlay in crate::shell::overlays::Overlay::ALL {
            assert!(!overlay.is_open(window), "{overlay:?} requires its store");
        }
        assert!(crate::shell::overlays::top_overlay(window).is_none());
    });
    window.dispose();
}

#[test]
fn w_moved_playback_bindings_handle_absent_stores() {
    run_window_store_fixture("absent-bindings");
}

fn moved_playback_bindings_handle_absent_stores() {
    let directory = tempfile::tempdir().unwrap();
    let app = Rc::new(crate::wiring::runtime_owner::new_runtime(
        directory.path().to_owned(),
    ));
    crate::wiring::runtime_owner::with_runtime(app, || {
        let (window, ()) = create_root(|| {
            let window = Owner::current();
            FixtureStores::default().provide();
            crate::kit::viewport::provide(Size::new(px(1280.0), px(800.0)));

            root::panels::bind_offered(window);
            root::play_bar::bind(window);
            root::multiview::bind_picker(window);

            // A hook can be created before its store is provided to the window.
            let panels = root::panels::build_panels_store(std::time::Instant::now());
            (panels.hooks().touch_zap_apply)(iptv_presentation::touch_zap::Outcome::Cancel, 0.0);
            assert!(panels.swipe_preview().is_none());
            assert!(!root::play_bar::shown(window));
            assert!(!root::multiview::picker_is_open(window));
        });
        window.dispose();
    });
}

fn assert_missing_main_only_features(window: Owner) {
    use iptv_core::cast::Command;
    let origin = Origin {
        channel: 0,
        program_start: 0,
    };

    root::cast::open(window);
    assert!(root::cast::store(window).is_none());
    root::cast::select_airplay(window);
    root::cast::bump_airplay_menu(window);

    root::cast::stop(window);
    root::cast::pairing_key(window, Action::Select);
    root::cast::close_pairing(window);
    root::cast::show_airplay_setup(window);
    assert!(!root::cast::available(window));
    assert!(!root::cast::picker_open(window));
    assert!(!root::cast::pairing_open(window));
    assert!(!root::cast::is_busy(window));
    assert!(!root::cast::is_remote(window));
    for button in [
        iptv_presentation::cast::CastButton::Cast,
        iptv_presentation::cast::CastButton::AirPlay,
    ] {
        assert_eq!(
            root::cast::destination(window, button),
            iptv_presentation::cast::DestinationLook::default()
        );
    }
    assert!(!root::cast::airplay_offered(window));
    assert_eq!(root::cast::local_playback_restriction(window), None);
    assert!(!root::cast::refuse_local_playback(window));
    assert!(!root::cast::destination_selected(
        window,
        "synthetic destination"
    ));
    assert!(!root::cast::set_paused(window, true));
    assert!(!root::cast::change(window, 0));
    assert!(!root::cast::volume(window, Command::Volume(45)));
    assert!(root::cast::supports(window, Command::Pause));

    root::backup::export(window);
    root::backup::probe_pickers(window);
    root::backup::request_restore(window);
    let pickers = crate::stores::backup::Pickers::of(crate::host::PLATFORM);
    assert_eq!(root::backup::pickers().create, pickers.create);
    assert_eq!(root::backup::pickers().open, pickers.open);
    assert_eq!(
        root::backup::offered("general.backup"),
        crate::host::HAS_WORKERS && pickers.create
    );

    root::recordings::open(window);
    root::recordings::bind(window);
    root::recordings::on_startup_recovered(window);
    root::recordings::current(window, None);
    root::recordings::toggle_current(window);
    root::recordings::record_details(window, origin);
    root::recordings::record_origin(window, origin);
    root::recordings::remember(window, origin);
    root::recordings::invalidate_context(window, |_| panic!("no recording store can check shifts"));
    root::recordings::subscribe(window);
    assert!(!root::recordings::library_offered(window));
    assert!(!root::recordings::available(window, 0));
    assert!(!root::recordings::recording_active(window));
    assert!(!root::recordings::is_busy_or_starting(window));
    assert!(!root::recordings::details_can_record(window, origin, 0));
    assert!(root::recordings::channel_menu_action(window, origin).is_none());
    assert!(!root::recordings::perform_channel_action(
        window,
        origin,
        MenuItem::RecordNow
    ));

    root::settings_screen::open(window);
    root::settings_screen::key(window, Action::Select);
    root::settings_screen::close(window);
    assert!(!root::settings_screen::is_open(window));
    assert!(!root::settings_screen::back(window));

    root::playlists::open(window);
    root::playlists::choose_for_management(window);
    root::playlists::close(window);
    root::vod::open(window, iptv_core::vod::Kind::Movie);
    root::vod::open_shelf(window, iptv_core::vod::Shelf::ContinueWatching);

    root::remote_editor::open(window);
    root::epg_sources::open(window, SourceId(1));
    root::wizard::open_add(window);
    root::wizard::open_first_run(window);
    assert!(!root::wizard::is_open_untracked(window));

    root::updates::open(window);
    root::updates::key(window, Action::Select);
    root::updates::notice_key(window, Action::Select);
    root::updates::dismiss_notice(window);
    root::updates::back(window);
    assert!(!root::updates::overlay_open(window));
    assert!(!root::updates::notice_open(window));

    root::rate_match::back_from_prompt(window);
    assert!(!root::rate_match::prompt_open(window));
    assert!(!root::rate_match::back(window));
}

fn assert_missing_organization_and_parental_stores(window: Owner) {
    root::parental::protected_settings(
        window,
        Box::new(|| {
            panic!("an absent parental store cannot grant the settings request");
        }),
    );
    crate::wiring::navigation::request_if(
        window,
        iptv_core::parental::Target::settings(),
        || panic!("an absent parental store cannot check the request"),
        || panic!("an absent parental store cannot grant the request"),
    );

    root::organization::open(
        window,
        SourceId(1),
        iptv_library::OrganizationScope::Channels,
        None,
    );
    root::organization::open_playlist_reorder(window, Some(SourceId(1)));
    assert!(!root::organization::is_open(window));
    assert!(!root::organization::guide_order_open(window));
}

fn assert_missing_playback_facts(window: Owner) {
    use iptv_presentation::panels::{Pick, Shown};
    assert_eq!(root::chrome::input(window), crate::Input::Keys);
    assert_eq!(root::chrome::input_untracked(window), crate::Input::Keys);
    assert!(!root::chrome::keys_shown(window));
    assert!(!root::chrome::back_controls(window));
    assert!(matches!(root::chrome::mode(window), crate::ViewMode::Guide));
    assert!(matches!(
        root::chrome::mode_untracked(window),
        crate::ViewMode::Guide
    ));
    assert!(!root::chrome::is_alive(window));
    assert!(!root::chrome::has_store_startup_failure(window));
    assert!(!root::chrome::back_guard_armed(window));
    assert!(!root::chrome::back_guard_armed_reactive(window));
    assert!(!root::chrome::expire_back_guard(window, 100));
    assert!(!root::chrome::take_back_guard(window, 100));

    assert_eq!(root::guide::focus_now(window), 0);
    assert_eq!(root::guide::focus_now_untracked(window), 0);
    assert_eq!(root::guide::focus_channel(window), 0);
    assert_eq!(root::guide::focus_channel_untracked(window), 0);
    assert!(matches!(
        root::guide::focus_pane(window),
        crate::guide::Pane::Guide
    ));
    assert_eq!(root::guide::list_len(window), 0);
    assert_eq!(root::guide::list_entry(window), 0);
    assert_eq!(root::guide::list_entry_untracked(window), 0);
    assert_eq!(
        root::guide::defaults(window),
        (false, iptv_presentation::lists::Opening::Settled)
    );
    assert_eq!(root::guide::bump_preview_wait(window), 0);
    assert!(!root::guide::preview_wait_matches(window, 0));
    assert!(!root::guide::focus_preview(window, true));

    root::media::set_delay_ms(window, 25);
    root::media::set_sleep(window, Some(5));
    root::media::set_volume(window, 45);
    root::media::step_volume(window, true);
    root::media::toggle_mute(window);
    root::media::unmute_if_muted(window);
    assert_eq!(root::media::delay_ms(window), 0);
    assert_eq!(root::media::delay_ms_untracked(window), 0);
    assert_eq!(root::media::audible_volume(window), 0);
    assert!(!root::media::is_local_muted(window));
    assert!(!root::media::is_muted(window));

    root::panels::push_digit(window, 1, 1, |_| {
        panic!("no panels store can resolve digits")
    });
    root::panels::backspace_digit(window, 1, |_| panic!("no panels store can resolve digits"));
    assert!(matches!(root::panels::shown(window), Shown::Hidden));
    assert!(matches!(
        root::panels::shown_untracked(window),
        Shown::Hidden
    ));
    assert!(matches!(root::panels::select(window), Pick::Nothing));
    assert!(root::panels::channel_number_digits(window).is_empty());
    assert!(!root::panels::channel_number_active(window));
    assert!(!root::panels::captures_input(window));

    root::pip::configure_unsupported(window);
    assert!(!root::pip::supported(window));
    assert_eq!(root::pip::offered_in_strip(window), None);
    assert!(!root::pip::active(window));
    assert!(!root::pip::beside_app(window, true));
    assert!(!root::pip::in_window(window));
    assert!(!root::pip::in_window_untracked(window));
    assert!(!root::pip::can_enter(window, true));
    assert!(root::pip::ui_shown(window));

    root::play_bar::hide(window);
    assert!(!root::play_bar::shown(window));
    assert!(!root::play_bar::holding_untracked(window));

    assert_eq!(root::player::surface(window), None);
    assert!(matches!(
        root::player::playback(window),
        crate::Playback::Live
    ));
    assert!(matches!(
        root::player::playback_untracked(window),
        crate::Playback::Live
    ));
    assert!(!root::player::paused(window));
    assert!(!root::player::paused_untracked(window));
    assert!(!root::player::touch_zapped_untracked(window));

    root::player_windows::admit_auxiliary(window, "synthetic".into(), |_| {
        panic!("a missing window store must not admit playback");
    });
    root::player_windows::subscribe(window);
    assert_eq!(root::player_windows::session_count(window), 0);
    assert!(root::player_windows::sessions(window).is_empty());
    assert!(root::player_windows::sessions_untracked(window).is_empty());
    assert!(!root::player_windows::any_open(window));
    assert!(!root::player_windows::is_playing_channel(
        window,
        "synthetic"
    ));
    assert!(!root::player_windows::is_playing_channel_untracked(
        window,
        "synthetic"
    ));
    assert!(!root::player_windows::is_on(
        window,
        iptv_presentation::heard::Player::Main
    ));
    assert!(!root::multiview::is_open(window));
    assert!(!root::multiview::picker_is_open(window));

    assert_eq!(root::shared::guide_data(window), 0);
    assert_eq!(root::shared::guide_pages(window), 0);
    assert_eq!(root::shared::data_version(window), 0);
    assert_eq!(root::shared::list_version(window), 0);
    assert_eq!(root::shared::settings_version(window), 0);
    assert_eq!(root::shared::now_ms(window), 0);
    assert!(!root::shared::favorites_contains(window, 0));
    assert!(!root::shared::library_catalog_shown(window));
    assert!(!root::shared::library_catalog_shown_untracked(window));
    assert!(!root::shared::has_vod(window));
    assert!(!root::shared::any_vod(window));
}

#[cfg(not(target_arch = "wasm32"))]
mod history_order {
    use super::*;
    use crate::shell::ports::search::LiveSearchPort;
    use iptv_runtime::commands::{load_search_history, save_search_history};
    use std::cell::RefCell;

    // Delay delivery only. LiveSearchPort submits its commands immediately to
    // the real writer. The next read is a barrier for all preceding commands.
    #[derive(Clone, Default)]
    struct Tasks(Rc<RefCell<Vec<BoxFuture<()>>>>);

    impl TaskPort for Tasks {
        fn spawn(&self, task: BoxFuture<()>) {
            self.0.borrow_mut().push(task);
        }
    }

    #[derive(Debug, Clone, Copy)]
    enum Case {
        Untouched,
        DisposeOnly,
        ClearThenClose,
        ClearThenNewQuery,
        NewQueryThenStaleClose,
        PreClearTouch,
        Reselect,
        BothSave,
        DisposedLoad,
        FailedClear,
        RecoveredLoad,
        ReplacedLoad,
        RejectedMerge,
        OpenDuringReadback,
        LoadBeforeOpen,
        LoadBeforeClose,
        LoadAfterClose,
        ClearBeforeLoad,
        HiddenBeforeClose,
    }

    #[derive(Clone, Default)]
    struct ClearFailures(Rc<Cell<usize>>);

    impl NoticePort for ClearFailures {
        fn notify(&self, notice: StoreNotice) {
            assert!(matches!(notice, StoreNotice::SearchHistoryClearFailed));
            self.0.set(self.0.get() + 1);
        }
    }

    fn check(case: Case, expected: &[&str]) {
        use Case::*;
        let ui = Runtime::default();
        let _entered = ui.enter();
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let runtime = || {
            let rt = Rc::new(iptv_runtime::Runtime::new(iptv_runtime::Ports::new(
                dir.path().to_owned(),
                |_| Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x44; 32])),
            )));
            rt.start_services();
            rt
        };
        let saved = |rt: &iptv_runtime::Runtime| {
            let legacy = dir.path().join("search-history.json");
            executor.block_on(load_search_history(rt, legacy)).unwrap()
        };
        let rt = runtime();
        let legacy = dir.path().join("search-history.json");
        if matches!(case, RecoveredLoad) {
            std::fs::create_dir(&legacy).unwrap();
        } else {
            executor
                .block_on(save_search_history(&rt, vec!["older".into()]))
                .unwrap();
        }
        let tasks = Tasks::default();
        let failures = ClearFailures::default();
        let registry = SearchRegistry::new();
        let window = |surface| {
            create_root(|| {
                let mut hooks = search::hooks();
                hooks.show_history = Rc::new(move || !matches!(case, HiddenBeforeClose));
                let store = SearchStore::new(
                    surface,
                    registry.clone(),
                    LiveSearchPort::new(rt.clone()),
                    tasks.clone(),
                    failures.clone(),
                    NoUi,
                    crate::stores::surfaces::SurfacesStore::new(),
                    hooks,
                );
                FixtureStores::default().with(store).provide();
                store
            })
        };
        let screen = |store: SearchStore| {
            store
                .read_screen(|s| s.state.history().to_list())
                .expect("mounted search")
        };
        let submit = |owner, store| {
            root::search::apply(owner, SearchAction::Type("newer".into()));
            root::search::apply(owner, SearchAction::Ok);
            assert_eq!(screen(store).first().unwrap(), "newer");
        };
        let close = |owner| {
            root::search::key(owner, Action::Back);
            assert!(!root::search::is_open(owner));
        };

        let reject_insert = || {
            let raw = rusqlite::Connection::open(dir.path().join("iptv.sqlite")).unwrap();
            let hex = "44".repeat(32);
            raw.pragma_update(None, "key", format!("x'{hex}'")).unwrap();
            raw.execute_batch(
                "CREATE TRIGGER reject_history BEFORE INSERT ON search_history
                 BEGIN SELECT RAISE(ABORT, 'synthetic history failure'); END;",
            )
            .unwrap();
        };
        let (main, main_store) = window(0);
        root::search::load_saved_history(main);
        let startup = tasks.0.borrow_mut().pop().expect("startup read");
        if matches!(case, RecoveredLoad) {
            // This FIFO barrier uses a different legacy path. The first
            // request failed, but its reconciliation has not yet started.
            let barrier = load_search_history(&rt, dir.path().join("absent.json"));
            assert!(executor.block_on(barrier).unwrap().is_empty());
            std::fs::remove_dir(&legacy).unwrap();
            std::fs::write(&legacy, br#"["older"]"#).unwrap();
        } else {
            assert_eq!(saved(&rt), ["older"]);
        }
        assert!(!rt.search_history_loaded());
        match case {
            Untouched
            | DisposeOnly
            | ClearThenClose
            | ClearThenNewQuery
            | BothSave
            | Reselect
            | PreClearTouch
            | NewQueryThenStaleClose => {
                executor.block_on(startup);
                let (secondary, other) = window(1);
                root::search::open(secondary);
                assert_eq!(screen(other), ["older"]);
                match case {
                    BothSave | NewQueryThenStaleClose => {
                        if matches!(case, BothSave) {
                            root::search::apply(secondary, SearchAction::Type("another".into()));
                            root::search::apply(secondary, SearchAction::Ok);
                        }
                        root::search::open(main);
                        submit(main, main_store);
                        close(main);
                        assert_eq!(saved(&rt), ["newer", "older"]);
                    }
                    Untouched => {}
                    PreClearTouch => {
                        submit(secondary, other);
                        root::search::clear_history(main);
                        root::search::clear_history(main);
                    }
                    _ => {
                        root::search::clear_history(main);
                        assert!(rt.search_history().is_empty());
                        assert!(saved(&rt).is_empty());
                    }
                }
                if matches!(case, Reselect) {
                    root::search::apply(
                        secondary,
                        SearchAction::Pick(iptv_presentation::search::Focus::History(
                            "older".into(),
                        )),
                    );
                }
                if matches!(case, ClearThenNewQuery) {
                    submit(secondary, other);
                }
                if !matches!(case, DisposeOnly) {
                    close(secondary);
                }
                secondary.dispose();
            }
            FailedClear => {
                executor.block_on(startup);
                std::fs::create_dir(&legacy).unwrap();
                root::search::clear_history(main);
                executor.block_on(tasks.0.borrow_mut().pop().unwrap());
                assert_eq!(failures.0.get(), 1);
                let (secondary, _) = window(1);
                root::search::clear_history(secondary);
                let failed = tasks.0.borrow_mut().pop().unwrap();
                secondary.dispose();
                executor.block_on(failed);
                std::fs::remove_dir(&legacy).unwrap();
            }
            OpenDuringReadback => {
                executor.block_on(startup);
                let (secondary, other) = window(1);
                root::search::open(secondary);
                assert_eq!(screen(other), ["older"]);
                submit(secondary, other);
                reject_insert();
                close(secondary);
                let mut save = tasks.0.borrow_mut().pop().expect("merge reply");
                // Queue the gate after the failed write and before polling
                // its reply, so reconciliation cannot complete yet.
                let gate = rt.host_handle().hold_writer().unwrap();
                assert!(rt.search_history_loaded());
                let readback_started = std::future::poll_fn(|cx| {
                    assert!(save.as_mut().poll(cx).is_pending());
                    if rt.search_history_loaded() {
                        std::task::Poll::Pending
                    } else {
                        std::task::Poll::Ready(())
                    }
                });
                executor.block_on(async {
                    tokio::time::timeout(std::time::Duration::from_secs(10), readback_started)
                        .await
                        .expect("failed merge should start readback");
                });
                root::search::open(main);
                assert!(screen(main_store).is_empty());
                gate.release();
                executor.block_on(save);
                assert_eq!(rt.search_history(), expected);
                assert_eq!(screen(main_store), expected);
                secondary.dispose();
            }
            RecoveredLoad | ReplacedLoad | RejectedMerge => {
                root::search::open(main);
                assert!(screen(main_store).is_empty());
                let (secondary, other) = window(1);
                root::search::open(secondary);
                submit(secondary, other);
                if matches!(case, RejectedMerge) {
                    reject_insert();
                }
                if matches!(case, ReplacedLoad | RejectedMerge) {
                    close(secondary);
                    let save = tasks.0.borrow_mut().pop().expect("merge reply");
                    executor.block_on(startup);
                    assert!(screen(main_store).is_empty());
                    executor.block_on(save);
                } else {
                    executor.block_on(startup);
                    assert_eq!(screen(other), ["newer"], "preserve the local edit");
                }
                assert_eq!(rt.search_history(), expected);
                assert_eq!(screen(main_store), expected);
                secondary.dispose();
            }
            DisposedLoad => {
                let (secondary, _) = window(1);
                root::search::load_saved_history(secondary);
                let stale = tasks.0.borrow_mut().pop().unwrap();
                secondary.dispose();
                root::search::clear_history(main);
                executor.block_on(stale);
                executor.block_on(startup);
            }
            LoadBeforeOpen => {
                executor.block_on(startup);
                root::search::open(main);
                assert_eq!(screen(main_store), ["older"]);
                submit(main, main_store);
                close(main);
            }
            LoadBeforeClose | LoadAfterClose | ClearBeforeLoad | HiddenBeforeClose => {
                root::search::open(main);
                assert!(screen(main_store).is_empty());
                submit(main, main_store);
                assert_eq!(screen(main_store), ["newer"]);
                if matches!(case, LoadAfterClose) {
                    close(main);
                    let save = tasks.0.borrow_mut().pop().expect("merge reply");
                    executor.block_on(startup);
                    assert!(!rt.search_history_loaded());
                    executor.block_on(save);
                } else {
                    if matches!(case, ClearBeforeLoad) {
                        root::search::clear_history(main);
                        assert!(saved(&rt).is_empty());
                    }
                    executor.block_on(startup);
                    close(main);
                }
            }
        }

        // Search debounce is unrelated to history. Neither it nor a delayed
        // save acknowledgement can submit the synchronous writes above.
        let cache = rt.search_history();
        let stored = saved(&rt);
        tasks.0.borrow_mut().clear();
        main.dispose();
        assert!(rt.drain_services());
        drop(rt);
        let fresh = runtime();
        assert!(!fresh.search_history_loaded());
        let reopened = saved(&fresh);
        assert!(fresh.drain_services());
        assert_eq!(stored, reopened);
        assert_eq!(cache, reopened);
        assert_eq!(reopened, expected, "{case:?}");
        assert_eq!(failures.0.get(), usize::from(matches!(case, FailedClear)));
    }

    #[test]
    fn only_a_live_owner_reports_a_failed_clear() {
        check(Case::FailedClear, &[]);
    }
    #[test]
    fn untouched() {
        check(Case::Untouched, &["older"]);
    }
    #[test]
    fn dispose_only() {
        check(Case::DisposeOnly, &[]);
    }
    #[test]
    fn clear_then_close() {
        check(Case::ClearThenClose, &[]);
    }
    #[test]
    fn clear_then_new_query() {
        check(Case::ClearThenNewQuery, &["newer"]);
    }
    #[test]
    fn new_query_then_stale_close() {
        check(Case::NewQueryThenStaleClose, &["newer", "older"]);
    }
    #[test]
    fn load_before_open() {
        check(Case::LoadBeforeOpen, &["newer", "older"]);
    }
    #[test]
    fn load_before_close() {
        check(Case::LoadBeforeClose, &["newer", "older"]);
    }
    #[test]
    fn load_after_close() {
        check(Case::LoadAfterClose, &["newer", "older"]);
    }
    #[test]
    fn clear_before_load() {
        check(Case::ClearBeforeLoad, &[]);
    }
    #[test]
    fn hidden_before_close() {
        check(Case::HiddenBeforeClose, &["newer", "older"]);
    }

    #[test]
    fn a_query_confirmed_before_clear_is_not_saved_on_close() {
        check(Case::PreClearTouch, &[]);
    }
    #[test]
    fn selecting_the_same_row_after_clear_is_a_new_interaction() {
        check(Case::Reselect, &["older"]);
    }
    #[test]
    fn concurrent_queries_are_ordered_by_save_admission() {
        check(Case::BothSave, &["another", "newer", "older"]);
    }
    #[test]
    fn a_disposed_windows_delayed_read_cannot_undo_a_clear() {
        check(Case::DisposedLoad, &[]);
    }
    #[test]
    fn a_recovered_startup_read_fills_only_untouched_screens() {
        check(Case::RecoveredLoad, &["older"]);
    }
    #[test]
    fn a_merge_superseding_startup_fills_an_untouched_window() {
        check(Case::ReplacedLoad, &["newer", "older"]);
    }
    #[test]
    fn a_rejected_merge_superseding_startup_restores_the_untouched_window() {
        check(Case::RejectedMerge, &["older"]);
    }
    #[test]
    fn a_window_opened_during_readback_receives_the_recovered_history() {
        check(Case::OpenDuringReadback, &["older"]);
    }
}

// Player windows are a desktop feature.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn w_every_secondary_surface_held_closes_new_window_and_multiview() {
    run_window_store_fixture("window-limit");
}

#[test]
fn w_a_sibling_player_window_follows_settings_sports() {
    run_window_store_fixture("sports");
}

#[test]
fn w_a_sibling_player_window_has_no_sports_when_settings_turn_them_off() {
    run_window_store_fixture("sports-off");
}

/// Production mounts desktop player windows beside the main window, not
/// inside it (`shell/app.rs` `ui`). The construction case nests its
/// secondary root inside the main one and so inherits every context; this
/// case builds the two as siblings and installs the player window with the
/// production installer. Settings → Sports controls Sports in both.
fn a_sibling_player_window_follows_settings_sports() {
    sibling_player_window(true);
}

/// The same topology with Settings → Sports off from the start. The live
/// off switch reaches the shared preference through an effect that does not
/// run inside this synchronous fixture, so the off state is set up front.
fn a_sibling_player_window_has_no_sports_when_settings_turn_them_off() {
    sibling_player_window(false);
}

/// New window and multiview's second tile both end when player windows
/// hold every surface but the main one.
fn every_secondary_surface_held_closes_new_window_and_multiview() {
    let _main_window = one_main_window();
    let directory = tempfile::tempdir().unwrap();
    let ports = iptv_runtime::Ports::new(directory.path().to_owned(), |_| {
        Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x44; 32]))
    });
    let runtime = Rc::new(iptv_runtime::Runtime::new(ports));
    crate::wiring::runtime_owner::with_runtime(runtime, || {
        let (main, ()) = create_root(crate::shell::app::install_main_for_window_test);
        root::player::command(main, root::player::PlayerCommand::SetPlaying(Some(0)));
        let secondary = crate::playback::player::SURFACES - 1;
        let mut new_window = Vec::new();
        let mut second_tile = Vec::new();
        for held in 0..=secondary {
            assert_eq!(root::player_windows::session_count(main), held);
            new_window.push(untracked(|| {
                crate::playback::player_windows::can_open_window(main)
            }));
            second_tile
                .push(untracked(|| crate::playback::multiview::availability(main)).available());
            root::player_windows::admit_auxiliary(main, format!("generated-{held}"), |_| true);
        }
        let until_full: Vec<bool> = (0..=secondary).map(|held| held < secondary).collect();
        assert_eq!(new_window, until_full, "New window");
        assert_eq!(second_tile, until_full, "multiview");
        // The app root holds process-wide diagnostics storage for this
        // directory: release it before the next test's main window.
        main.dispose();
    });
}

/// Scores are hidden in this window's listings: the viewer's choice, with the
/// replay shield (a replay stays hidden in every window).
fn scores_hidden(window: Owner) -> bool {
    root::sports_watch::score_privacy(window).hides_history()
}

fn sibling_player_window(sports_on: bool) {
    let _main_window = one_main_window();
    let directory = tempfile::tempdir().unwrap();
    let mut ports = iptv_runtime::Ports::new(directory.path().to_owned(), |_| {
        Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x44; 32]))
    });
    ports.sports_default = if sports_on { || true } else { || false };
    let runtime = Rc::new(iptv_runtime::Runtime::new(ports));
    crate::wiring::runtime_owner::with_runtime(runtime.clone(), || {
        let mut windows = Windows::default();
        let (main, ()) = create_root(crate::shell::app::install_main_for_window_test);
        let main = windows.adopt(main);
        let (secondary, ()) = create_root(|| {
            let secondary = Owner::current();
            crate::shell::app::install_secondary_for_window_test(secondary, main, 1, |_| {});
        });
        let secondary = windows.adopt(secondary);
        assert_eq!(
            runtime.setting_flag(iptv_settings::keys::SPORTS_ENABLED),
            sports_on
        );
        assert_eq!(
            root::sports::store(main).is_some(),
            sports_on,
            "main window follows Settings → Sports"
        );
        assert_eq!(
            root::sports::store(secondary).is_some(),
            sports_on,
            "player window follows Settings → Sports"
        );
        // Recently Watched follows the Scores choice in both windows.
        assert!(scores_hidden(main));
        assert!(scores_hidden(secondary));
        // A scored programme title in history, read through each window's own
        // listing classifier: hidden while Scores are hidden, shown after.
        let scored = "Generated 2-1 Other";
        let history_title = |window: Owner| {
            window.run(|| crate::kit::listing_labels::history_title(scored.to_owned(), true))
        };
        assert_eq!(history_title(main), "");
        assert_eq!(history_title(secondary), "");
        if let Some(hub) = root::sports::store(main) {
            hub.control(crate::stores::sports::SportsControl::Scores);
            assert_eq!(history_title(main), scored);
            assert_eq!(
                history_title(secondary),
                scored,
                "player window: the listing classifier follows Scores"
            );
            assert!(!scores_hidden(main));
            assert!(
                !scores_hidden(secondary),
                "player window: Recently Watched shows scores when Shown"
            );
        }
        // The hub's open state is the main window's: Back in a player window
        // never follows it into the guide.
        if let Some(hub) = root::sports::store(main) {
            hub.show(false);
            assert!(hub.is_open());
            // The main window shows the hub; the player window, sharing the
            // store, never counts it as its own.
            assert_eq!(root::player::surface(main), Some(0));
            assert_eq!(root::chrome::mode(secondary), crate::ViewMode::Guide);
            assert!(root::sports::visible(main), "the main window shows its hub");
            assert!(
                !root::sports::visible(secondary),
                "player window: the main window's hub is not its own"
            );
            assert!(
                root::sports::restore_preview(main),
                "Back in main follows its hub"
            );
            assert!(
                !root::sports::restore_preview(secondary),
                "player window: Back does not follow the main window's open hub"
            );
        }
        // A player window is display-only for Sports: its Search offers no
        // Sports results and never acts on the main window's hub, even while
        // the main window's hub is exploring fixtures.
        if let Some(hub) = root::sports::store(main) {
            hub.configure_fixtures(true, true);
            hub.explore();
            assert!(hub.exploring());
            assert!(
                !root::sports::search_offered(secondary),
                "player window: Search offers no Sports while the main hub explores"
            );
            let event = iptv_core::sports::Event {
                key: iptv_core::sports::EventKey("generated-event".to_owned()),
                league: iptv_core::sports::LeagueKey("generated-league".to_owned()),
                participants: Vec::new(),
                interval: iptv_core::sports::Interval::new(1_800_000_000, 1_800_003_600),
                status: iptv_core::sports::EventStatus::Scheduled,
                scores: None,
            };
            hub.publish(Some(crate::stores::sports::Snapshot {
                events: vec![event.clone()],
                ..Default::default()
            }));
            assert!(hub.event(&event.key).is_some(), "the hub holds the event");
            assert!(
                root::sports::search_offered(main),
                "the main window offers Search Sports"
            );
            root::sports::set_search_index_for_test(
                main,
                iptv_runtime::sports::SportsSnapshot::default()
                    .with_searchable_event(event.clone(), vec!["generated".to_owned()]),
            );
            assert_eq!(
                root::sports::search_matches(main, "generated").len(),
                1,
                "the main window finds the event in the shared index"
            );
            assert!(
                root::sports::search_matches(secondary, "generated").is_empty(),
                "player window: Search finds no Sports results"
            );
            // Search opens a game by pushing a `Game` route that only the main
            // window's Sports observes; a player window's Search is never
            // offered Sports results to choose.
            assert!(
                !root::sports::search_offered(secondary),
                "player window: Search never opens the main window's hub"
            );
            assert!(hub.exploring(), "the main hub is left as it was");
        }
        // Closing the player window leaves the main window's Sports intact.
        secondary.dispose();
        assert_eq!(root::sports::store(main).is_some(), sports_on);
        main.dispose();
    });
}

/// A main window of its own on `directory`, with no guard of its own: the
/// one-main-window lock the test holds disposes it.
fn main_window_on(directory: &std::path::Path) {
    let ports = iptv_runtime::Ports::new(directory.to_owned(), |_| {
        Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x44; 32]))
    });
    let runtime = Rc::new(iptv_runtime::Runtime::new(ports));
    crate::wiring::runtime_owner::with_runtime(runtime, || {
        let (_main, ()) = create_root(crate::shell::app::install_main_for_window_test);
    });
}

/// Set once the first test of the cascade holds its main window, just before
/// it fails.
static FIRST_HOLDS_ITS_WINDOW: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The cascade this guards: one failed test, and two more that pass alone
/// fail in the same process. The first test fails holding its main window and
/// its app is torn down only later; the next, running meanwhile, must still be
/// able to open one on another directory.
#[test]
fn w_a_failed_test_leaves_no_main_window_for_the_next_to_trip_over() {
    let mut first =
        crate::test_support::headless::Headless::start_controlled(nsh_engine::EngineConfig::new(
            Root::new::<WindowStoreFixture>(|| WindowStoreFixtureProps {
                case: "failed-first".to_owned(),
            }),
        ))
        .unwrap();
    first
        .wait_outside(
            "the first test holds its main window",
            std::time::Duration::from_secs(5),
            || FIRST_HOLDS_ITS_WINDOW.load(std::sync::atomic::Ordering::Acquire),
        )
        .unwrap();
    // The first test's app stays up, as a failed test's does until its
    // thread gets to drop it, while the next test opens a main window of its
    // own on another directory and finishes.
    run_window_store_fixture("failed-next");
    let panics = first.into_panics();
    assert!(
        panics
            .iter()
            .any(|panic| panic.ends_with("generated failure of the first test")),
        "the first test failed, as set up: {panics:?}"
    );
    assert_eq!(panics.len(), 1, "and nothing else did: {panics:?}");
}

fn a_failed_test_holds_its_main_window() {
    let _main_window = one_main_window();
    let directory = tempfile::tempdir().unwrap();
    main_window_on(directory.path());
    FIRST_HOLDS_ITS_WINDOW.store(true, std::sync::atomic::Ordering::Release);
    panic!("generated failure of the first test");
}

fn the_next_test_opens_a_main_window() {
    let _main_window = one_main_window();
    let directory = tempfile::tempdir().unwrap();
    main_window_on(directory.path());
}

#[test]
fn w_a_player_window_follows_settings_sports_off_and_on_again() {
    // The off and on switches reach the shared preference through an effect
    // in the engine, so the steps below are driven by the state they wait
    // for, not by the test thread (docs/test-stability.md categories 3, 4).
    let root = Root::new::<SportsToggleFixture>(|| ());
    let mut app = crate::test_support::headless::Headless::start_controlled(
        nsh_engine::EngineConfig::new(root),
    )
    .unwrap();
    app.wait_for("text:Sports toggle checks finished").unwrap();
}

#[component]
fn SportsToggleFixture() -> impl IntoElement {
    let done = signal(false);
    a_player_window_follows_settings_sports_off_and_on_again(done);
    view().child(text(move || {
        if done.get() {
            "Sports toggle checks finished"
        } else {
            "Sports toggle checks running"
        }
    }))
}

/// Turns Settings → Sports off and on again while a player window is open,
/// and checks that the window follows the main window each time. Every step
/// runs when the state it needs has been published, never on a timer.
fn a_player_window_follows_settings_sports_off_and_on_again(done: Signal<bool>) {
    let mut windows = Windows::holding(one_main_window());
    let directory = tempfile::tempdir().unwrap();
    let mut ports = iptv_runtime::Ports::new(directory.path().to_owned(), |_| {
        Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x44; 32]))
    });
    ports.sports_default = || true;
    let runtime = Rc::new(iptv_runtime::Runtime::new(ports));
    // The windows' effects run after this function returns, in the engine's
    // next round: the runtime stays bound, and its directory alive, until the
    // fixture owner is disposed. A scoped `with_runtime` would end first, and
    // the effects would build a runtime of their own on the host's data directory.
    crate::wiring::runtime_owner::bind_test_runtime(runtime.clone());
    cleanup(move || drop(directory));
    let (main, ()) = create_root(crate::shell::app::install_main_for_window_test);
    let main = windows.adopt(main);
    let (secondary, ()) = create_root(|| {
        let secondary = windows.adopt(Owner::current());
        crate::shell::app::install_secondary_for_window_test(secondary, main, 1, |_| {});
    });
    // Released, with the windows disposed first, by the last step or if a
    // step fails and the app is torn down.
    let windows = std::cell::RefCell::new(Some(windows));
    runtime.bind(move |event| {
        crate::wiring::runtime_events::apply(main, event);
    });
    let key = iptv_settings::keys::SPORTS_ENABLED;
    let step = Rc::new(Cell::new(0u8));
    effect(move || {
        // Both reads are tracked: each publication of the preference re-runs this.
        let main_on = root::sports::store(main).is_some();
        let player_on = root::sports::store(secondary).is_some();
        assert_eq!(
            main_on, player_on,
            "the player window follows the main window"
        );
        untracked(|| {
            crate::wiring::runtime_owner::with_runtime(runtime.clone(), || {
                match (step.get(), player_on) {
                    (0, true) => {
                        step.set(1);
                        runtime
                            .set_setting(key.as_str(), iptv_settings::Value::Bool(false))
                            .unwrap();
                    }
                    (0, false) => panic!("player window: Sports on at the start"),
                    (1, false) => {
                        step.set(2);
                        runtime
                            .set_setting(key.as_str(), iptv_settings::Value::Bool(true))
                            .unwrap();
                    }
                    (2, true) => {
                        step.set(3);
                        runtime.unbind();
                        secondary.dispose();
                        main.dispose();
                        // The next fixture may install its own main window.
                        windows.borrow_mut().take();
                        done.set(true);
                    }
                    _ => {}
                }
            });
        });
    });
}
