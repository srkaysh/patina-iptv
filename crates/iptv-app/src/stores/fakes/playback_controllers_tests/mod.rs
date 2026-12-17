//! Tests-only baseline pinning the playback controllers before step C:
//! write order, batching/grouping, tracked vs untracked reads, and
//! closed-window timer/continuation behavior.

mod external_player;
mod interruption;
mod media;
mod multiview;
mod on_demand;
pub(crate) use on_demand::{sample_job, sample_vod};
pub(crate) mod pip;
mod present;
mod recording_holds;
mod recover;
mod resume;
pub(crate) mod seeded;
mod surface_readers;
pub(crate) mod tile;
mod watch_time;

use std::any::Any;
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use iptv_presentation::lists::{ALL, ChannelList};
use nsh_core::element::create_root;
use nsh_core::prelude::*;

use super::{NoTasks, cast, chooser, menu, search};
use crate::playback::player::Player;
use crate::root;
use crate::stores::player::PlayerListener;
use crate::stores::{
    cast::CastStore,
    channels_list::ChannelsListStore,
    chooser::ChooserStore,
    chrome::ChromeStore,
    external_player::ExternalPlayerStore,
    guide::GuideStore,
    menu::MenuStore,
    multiview::MultiviewStore,
    panels::PanelsStore,
    pip::PipStore,
    play_bar::PlayBarStore,
    player::PlayerStore,
    player_windows::PlayerWindowsStore,
    ports::{KeyboardPort, NoticePort, StoreNotice},
    search::{SearchRegistry, SearchStore},
    shared::SharedStore,
    vod::VodStore,
    window::FixtureStores as WindowFixtureStores,
    wizard::WizardStore,
};
use crate::wiring::runtime_owner::with_runtime;

/// Upper bound for waiting on background runtime/SQLite setup inside a
/// `Headless` host; large enough for instrumented (`llvm-cov`) CI builds.
pub(super) const HOST_WAIT: Duration = Duration::from_secs(60);

/// Silent `NoticePort` + `KeyboardPort` for controller tests.
pub(crate) struct QuietUi;

impl NoticePort for QuietUi {
    fn notify(&self, _notice: StoreNotice) {}
}

impl KeyboardPort for QuietUi {
    fn dismiss_keyboard(&self) {}
}

/// Complete set of stores mounted under one window owner for playback controller tests.
#[allow(dead_code)]
pub(crate) struct FixtureStores {
    pub(crate) owner: Owner,
    pub(crate) runtime: Rc<iptv_runtime::Runtime>,
    pub(crate) shared: SharedStore,
    pub(crate) chrome: ChromeStore,
    pub(crate) player_store: PlayerStore,
    pub(crate) player: Player,
    pub(crate) multiview: MultiviewStore,
    pub(crate) pip: PipStore,
    pub(crate) external_player: ExternalPlayerStore,
    pub(crate) panels: PanelsStore,
    pub(crate) play_bar: PlayBarStore,
    pub(crate) channels_list: ChannelsListStore,
    pub(crate) chooser: ChooserStore,
    pub(crate) menu: MenuStore,
    pub(crate) search: SearchStore,
    pub(crate) guide: GuideStore,
    pub(crate) cast: CastStore,
    pub(crate) player_windows: PlayerWindowsStore,
    pub(crate) vod: VodStore,
    pub(crate) wizard: WizardStore,
}

impl FixtureStores {
    /// The choice the main surface is starting (admitted, no first picture
    /// yet). Tests ask the selection only through these three, so that the
    /// state can change owner without touching a test body.
    pub(crate) fn starting(&self) -> Option<crate::kit::tune_ticket::TuneId> {
        crate::root::live_tune::selection_facts(self.owner).starting
    }

    /// A replacement was requested before `session` ever played: Back must
    /// not restore it.
    pub(crate) fn abandoned(&self, session: u64) -> bool {
        crate::root::live_tune::selection_facts(self.owner).abandoned(session)
    }

    /// Last Channel's target: the last committed channel while a start is
    /// provisional, otherwise the one before the current.
    pub(crate) fn previous_key(&self) -> Option<String> {
        crate::root::live_tune::previous_key(self.owner)
    }

    /// A choice is requested but not yet admitted (a PIN, a capacity wait or
    /// a switch delay).
    pub(crate) fn waiting_for_admission(&self) -> bool {
        crate::root::live_tune::selection_facts(self.owner)
            .waiting
            .is_some()
    }

    pub(crate) fn new(runtime: Rc<iptv_runtime::Runtime>) -> Self {
        Self::with_cast_notices(runtime, QuietUi)
    }

    pub(crate) fn with_cast_notices(
        runtime: Rc<iptv_runtime::Runtime>,
        notices: impl NoticePort + 'static,
    ) -> Self {
        Self::build(runtime, notices, None)
    }

    /// A window whose player's listener is the tune's with `adjust` applied
    /// (a recording report, say).
    pub(crate) fn with_listener(
        runtime: Rc<iptv_runtime::Runtime>,
        adjust: impl FnOnce(PlayerListener) -> PlayerListener + 'static,
    ) -> Self {
        Self::build(runtime, QuietUi, Some(Box::new(adjust)))
    }

    fn build(
        runtime: Rc<iptv_runtime::Runtime>,
        notices: impl NoticePort + 'static,
        adjust: Option<Box<dyn FnOnce(PlayerListener) -> PlayerListener>>,
    ) -> Self {
        let rt_for_root = Rc::clone(&runtime);
        let (owner, stores) = create_root(move || {
            let ui = Owner::current();
            let epoch = Instant::now();
            // One list for the window, as the app builds it; Sports installs against it.
            let surfaces = crate::stores::surfaces::SurfacesStore::new();
            let shared = root::shared::build_shared_store();
            let chrome = root::chrome::build_chrome_store(
                ui,
                crate::kit::facts::SettingsFacts::new(signal(0)),
            );
            let mut listener = crate::root::window_wiring::player_listener(ui);
            if let Some(adjust) = adjust {
                listener = adjust(listener);
            }
            let (player_store, player) = root::player::build_player_store_with(listener);
            let multiview = root::multiview::build_multiview_store(ui);
            let pip = root::pip::build_pip_store(ui, true);
            let external_player = root::external_player::build_external_player_store();
            let panels = root::panels::build_panels_store(epoch);
            let play_bar = root::play_bar::build_play_bar_store(ui, epoch);
            let channels_list = root::channels_list::build_channels_list_store(ui, chrome);
            let chooser = ChooserStore::new(
                chooser::FakeChooserPort::default(),
                NoTasks,
                chooser::hooks(),
            );
            let menu = MenuStore::new(
                0,
                menu::FakeMenuPort::default(),
                NoTasks,
                QuietUi,
                surfaces,
                menu::hooks(),
            );
            let search = SearchStore::new(
                0,
                SearchRegistry::default(),
                search::FakeSearchPort::default(),
                NoTasks,
                QuietUi,
                QuietUi,
                surfaces,
                search::hooks(),
            );
            let guide = GuideStore::new(
                Rc::new(ChannelList::new(ALL, vec![])),
                crate::stores::guide::GuideHooks::default(),
            );
            let cast = CastStore::new(
                true,
                cast::FakeCastPort {
                    state: Rc::new(cast::FakeCastState::default()),
                },
                NoTasks,
                notices,
                QuietUi,
                cast::hooks(),
            );
            let player_windows = root::player_windows::build_player_windows_store();
            let vod = VodStore::new(
                super::vod::FakeVodPort(Rc::new(RefCell::new(super::vod::FakeVodState::default()))),
                NoTasks,
                crate::stores::vod::VodHooks::default(),
            );
            let wizard = WizardStore::new(
                crate::shell::ports::wizard::LiveWizardPort::new(Rc::clone(&rt_for_root)),
                NoTasks,
                QuietUi,
                QuietUi,
                crate::shell::ports::LiveClipboardPort,
                crate::stores::wizard::WizardHooks {
                    request_settings_access: Rc::new(|f| f()),
                    restore_availability: Rc::new(|| (false, false)),
                    request_restore: Rc::new(|| {}),
                    request_sync: Rc::new(|| {}),
                    sports_available: Rc::new(|| false),
                    explore_sports: Rc::new(|| {}),
                    on_playlist_added: Rc::new(|_| {}),
                    ask_before_leaving: Rc::new(|| false),
                },
            );
            WindowFixtureStores::default()
                .with(surfaces)
                .with(shared)
                .with(chrome)
                .with(player_store)
                .with(multiview)
                .with(pip)
                .with(external_player)
                .with(panels)
                .with(play_bar)
                .with(channels_list)
                .with(chooser)
                .with(menu)
                .with(search)
                .with(guide)
                .with(cast)
                .with(player_windows)
                .with(vod)
                .with(wizard)
                .provide();
            (
                shared,
                chrome,
                player_store,
                player,
                multiview,
                pip,
                external_player,
                panels,
                play_bar,
                channels_list,
                chooser,
                menu,
                search,
                guide,
                cast,
                player_windows,
                vod,
                wizard,
            )
        });
        Self {
            owner,
            runtime,
            shared: stores.0,
            chrome: stores.1,
            player_store: stores.2,
            player: stores.3,
            multiview: stores.4,
            pip: stores.5,
            external_player: stores.6,
            panels: stores.7,
            play_bar: stores.8,
            channels_list: stores.9,
            chooser: stores.10,
            menu: stores.11,
            search: stores.12,
            guide: stores.13,
            cast: stores.14,
            player_windows: stores.15,
            vod: stores.16,
            wizard: stores.17,
        }
    }

    pub(crate) fn dispose(self) {
        self.owner.dispose();
    }
}

/// Runs a synchronous reactive test inside `Headless` with full NSH environment,
/// viewport, manual clock, and synthetic `iptv_runtime::Runtime`. Any panic is
/// caught and re-raised immediately on the test thread (no `wait_for` timeout).
pub(crate) fn with_fixture(test: impl FnOnce(FixtureStores) + Send + 'static) {
    run_headless_timer(Duration::ZERO, move |rt| {
        let fixture = FixtureStores::new(rt);
        test(fixture);
        Box::new(|| {})
    });
}

/// Records effect runs of `observe` under `owner` into a shared trace vector.
pub(crate) fn record_effect<T: 'static>(
    owner: Owner,
    observe: impl Fn() -> T + 'static,
) -> Rc<RefCell<Vec<T>>> {
    let trace = Rc::new(RefCell::new(Vec::new()));
    let out = Rc::clone(&trace);
    owner.run(move || {
        effect(move || {
            let value = observe();
            out.borrow_mut().push(value);
        });
    });
    trace
}

type TimerCallback = Box<dyn FnOnce(Rc<iptv_runtime::Runtime>) -> Box<dyn FnOnce() + Send> + Send>;

static TIMER_SETUP: Mutex<Option<TimerCallback>> = Mutex::new(None);
static TIMER_AFTER: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
static TIMER_PANIC: Mutex<Option<Box<dyn Any + Send>>> = Mutex::new(None);
static TIMER_DIR: Mutex<Option<tempfile::TempDir>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[component]
fn TimerHost() -> impl IntoElement {
    let host_owner = Owner::current();
    let ready = signal(false);
    crate::wiring::tasks::bind_owner(host_owner);
    drop(spawn(async move {
        let Some(setup) = lock(&TIMER_SETUP).take() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let runtime = Rc::new(iptv_runtime::Runtime::new(iptv_runtime::Ports::new(
            dir.path().to_path_buf(),
            |_| Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x56; 32])),
        )));
        runtime.set_test_schedule(Rc::new(iptv_core::guide::SyntheticSchedule));
        runtime.start_services();
        let refreshed = runtime.parental_refresh().await;
        *lock(&TIMER_DIR) = Some(dir);
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            refreshed.expect("parental_refresh");
            with_runtime(Rc::clone(&runtime), || setup(Rc::clone(&runtime)))
        }));
        match outcome {
            Ok(after) => *lock(&TIMER_AFTER) = Some(after),
            Err(payload) => *lock(&TIMER_PANIC) = Some(payload),
        }
        ready.set(true);
    }));
    view().child(text(move || {
        if ready.get() {
            "TimerHost ready"
        } else {
            "TimerHost mounted"
        }
    }))
}

/// Runs an async setup closure inside `Headless` with `parental_refresh()` done
/// and `with_runtime` active across each step; `done` is called once the async
/// closure returns, and any panic is re-raised immediately on the test thread.
pub(crate) fn run_headless_async(
    setup: impl FnOnce(Rc<iptv_runtime::Runtime>) -> crate::stores::ports::BoxFuture<()>
    + Send
    + 'static,
) {
    type AsyncSetup =
        Box<dyn FnOnce(Rc<iptv_runtime::Runtime>) -> crate::stores::ports::BoxFuture<()> + Send>;
    static ASYNC_SETUP: Mutex<Option<AsyncSetup>> = Mutex::new(None);
    static ASYNC_PANIC: Mutex<Option<Box<dyn Any + Send>>> = Mutex::new(None);
    static ASYNC_DIR: Mutex<Option<tempfile::TempDir>> = Mutex::new(None);
    static ASYNC_LOCK: Mutex<()> = Mutex::new(());

    #[component]
    fn AsyncHost() -> impl IntoElement {
        let host_owner = Owner::current();
        let ready = signal(false);
        crate::wiring::tasks::bind_owner(host_owner);
        drop(spawn(async move {
            let Some(setup) = lock(&ASYNC_SETUP).take() else {
                return;
            };
            let dir = tempfile::tempdir().unwrap();
            let runtime = Rc::new(iptv_runtime::Runtime::new(iptv_runtime::Ports::new(
                dir.path().to_path_buf(),
                |_| Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x57; 32])),
            )));
            runtime.start_services();
            let refreshed = runtime.parental_refresh().await;
            *lock(&ASYNC_DIR) = Some(dir);
            let fut = catch_unwind(AssertUnwindSafe(|| {
                refreshed.expect("parental_refresh");
                with_runtime(Rc::clone(&runtime), || setup(Rc::clone(&runtime)))
            }));
            match fut {
                Ok(mut fut) => {
                    let outcome = std::future::poll_fn(|cx| {
                        match catch_unwind(AssertUnwindSafe(|| {
                            with_runtime(Rc::clone(&runtime), || fut.as_mut().poll(cx))
                        })) {
                            Ok(std::task::Poll::Ready(())) => std::task::Poll::Ready(Ok(())),
                            Ok(std::task::Poll::Pending) => std::task::Poll::Pending,
                            Err(payload) => std::task::Poll::Ready(Err(payload)),
                        }
                    })
                    .await;
                    if let Err(payload) = outcome {
                        *lock(&ASYNC_PANIC) = Some(payload);
                    }
                }
                Err(payload) => *lock(&ASYNC_PANIC) = Some(payload),
            }
            ready.set(true);
        }));
        view().child(text(move || {
            if ready.get() {
                "AsyncHost ready"
            } else {
                "AsyncHost mounted"
            }
        }))
    }

    let _guard = lock(&ASYNC_LOCK);
    *lock(&ASYNC_SETUP) = Some(Box::new(setup));
    *lock(&ASYNC_PANIC) = None;

    let root = nsh_testing::windowed_root::<AsyncHost>();
    let mut config = nsh_engine::EngineConfig::new(root);
    config.environment.idiom = nsh_core::platform::Idiom::Desktop;
    config.environment.os = nsh_core::platform::Os::Linux;
    config.environment.window = nsh_core::geometry::Size::new(
        nsh_core::geometry::Points(1280.0),
        nsh_core::geometry::Points(720.0),
    );
    config.clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = crate::test_support::headless::Headless::start_controlled(config).unwrap();
    app.wait_for_within("text:AsyncHost ready", HOST_WAIT)
        .unwrap();
    if let Some(payload) = lock(&ASYNC_PANIC).take() {
        *lock(&ASYNC_DIR) = None;
        resume_unwind(payload);
    }
    *lock(&ASYNC_DIR) = None;
}

/// Runs `setup` inside `Headless` on a manual clock (outside the component
/// mount batch so `effect()` runs synchronously and `batch()` grouping is
/// observable), advances virtual time by `advance`, then invokes the returned
/// assertion closure on the test thread.
pub(crate) fn run_headless_timer(
    advance: Duration,
    setup: impl FnOnce(Rc<iptv_runtime::Runtime>) -> Box<dyn FnOnce() + Send> + Send + 'static,
) {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = lock(&LOCK);
    *lock(&TIMER_SETUP) = Some(Box::new(setup));
    *lock(&TIMER_AFTER) = None;
    *lock(&TIMER_PANIC) = None;

    let root = nsh_testing::windowed_root::<TimerHost>();
    let mut config = nsh_engine::EngineConfig::new(root);
    config.environment.idiom = nsh_core::platform::Idiom::Desktop;
    config.environment.os = nsh_core::platform::Os::Linux;
    config.environment.window = nsh_core::geometry::Size::new(
        nsh_core::geometry::Points(1280.0),
        nsh_core::geometry::Points(720.0),
    );
    config.clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = crate::test_support::headless::Headless::start_controlled(config).unwrap();
    app.wait_for_within("text:TimerHost ready", HOST_WAIT)
        .unwrap();
    if let Some(payload) = lock(&TIMER_PANIC).take() {
        *lock(&TIMER_DIR) = None;
        resume_unwind(payload);
    }
    if !advance.is_zero() {
        app.fast_forward(advance).unwrap();
    }
    let after = lock(&TIMER_AFTER).take().unwrap();
    after();
    *lock(&TIMER_DIR) = None;
}
