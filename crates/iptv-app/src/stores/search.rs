//! Feature store for the search screen (channels and programs tabs, recent
//! searches, debounced queries, multiview "Search and add" picker, and the
//! shared cross-window program index).

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Duration;

use crate::Playback;
use iptv_epg::UnixTime;
use iptv_nav::Action;
use iptv_presentation::menu::Origin;
use iptv_presentation::search::{
    Focus, Phase, ResultId, ResultPolicy, ResultSelection as Outcome, SearchAction, SearchEffect,
    SearchState, SportsHit, Tab, select_result,
};
use iptv_search::{ChannelHit, ChannelId, ProgramHit, ProgramIndex, SearchHistory};
use nsh_core::prelude::*;

use crate::stores::ports::{BoxFuture, KeyboardPort, NoticePort, StoreNotice, TaskPort};
use crate::stores::surfaces::{Surface, SurfacesStore};

/// Typing pause before a search runs.
const DEBOUNCE: Duration = Duration::from_millis(200);
pub(crate) const LIMIT: usize = 200;

/// Whether program search can run on the current guide data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProgramSearch {
    /// No readable EPG behind the current schedule.
    Unavailable,
    Building,
    Ready,
}

/// The open search screen state.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SearchScreen {
    pub(crate) state: SearchState,
    // Only explicit interaction since the last save, never the displayed
    // snapshot. One clear invalidates pending edits in every window.
    history_epoch: (u64, u64),
    edits: SearchHistory,
    replay: Option<Rc<()>>,
    pub(crate) programs: ProgramSearch,
    /// Picking a channel for multiview (Search and add).
    pub(crate) pick: bool,
    scope: SearchScope,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SearchScope {
    Library,
    Sports,
}

/// Shared registry of every live window's [`SearchStore`] (keyed by player
/// surface: 0 is the main window), coordinating the one shared program index.
#[derive(Clone, Default)]
pub(crate) struct SearchRegistry(Rc<RefCell<Vec<(usize, SearchStore)>>>);

impl SearchRegistry {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn register(&self, surface: usize, store: SearchStore) {
        let mut windows = self.0.borrow_mut();
        windows.retain(|(s, _)| *s != surface);
        windows.push((surface, store));
    }

    fn unregister(&self, surface: usize) {
        self.0.borrow_mut().retain(|(s, _)| *s != surface);
    }

    // A merge can supersede a pending startup load. Whichever response
    // first establishes the baseline can fill untouched screens.
    fn fill_empty_history(&self, port: &dyn SearchPort) {
        let epoch = port.search_history_epoch();
        for store in self.open_stores() {
            if store.owner.is_live() && untracked(|| store.show_history()) {
                store.screen.update(|screen| {
                    if let Some(screen) = screen
                        && screen.history_epoch == epoch
                        && screen.state.history().is_empty()
                    {
                        *screen.state.history_mut() = SearchHistory::from_list(
                            port.search_history(),
                            SearchHistory::DEFAULT_CAPACITY,
                        );
                    }
                });
            }
        }
    }

    fn open_stores(&self) -> Vec<SearchStore> {
        self.0
            .borrow()
            .iter()
            .map(|(_, store)| *store)
            .filter(|store| store.is_mounted_untracked())
            .collect()
    }
}

/// The remote's action on the search screen.
fn key_action(state: &SearchState, action: Action) -> Option<SearchAction> {
    Some(match action {
        Action::MoveUp => SearchAction::Up,
        Action::MoveDown => SearchAction::Down,
        Action::MoveLeft => SearchAction::Left,
        Action::MoveRight => SearchAction::Right,
        Action::Select
            if *state.focus() == Focus::Input
                && (state.phase() == Phase::Idle || !state.keyboard_visible()) =>
        {
            SearchAction::ShowKeyboard
        }
        Action::Select => SearchAction::Ok,
        Action::Back => SearchAction::Back,
        Action::Digit(d) => SearchAction::Type(format!("{}{d}", state.query())),
        _ => return None,
    })
}

/// The guide minute a time is displayed at (as the guide rounds).
pub(crate) fn display_minute(t: UnixTime, epoch: UnixTime) -> i32 {
    iptv_core::guide::minute_in(epoch, t)
}

/// Narrow runtime and host port for [`SearchStore`].
pub(crate) trait SearchPort {
    fn is_desktop(&self) -> bool;
    fn search_history(&self) -> Vec<String>;
    fn search_history_epoch(&self) -> (u64, u64);
    fn load_search_history(&self) -> BoxFuture<Result<bool, ()>>;
    fn clear_search_history(&self) -> BoxFuture<Result<(), ()>>;
    /// True if the merge or its readback supplied a previously unknown history.
    fn merge_search_history(&self, edits: SearchHistory) -> BoxFuture<bool>;
    fn prepare_search_channels(&self, version: u64);
    fn has_program_source(&self) -> bool;
    fn has_program_index(&self) -> bool;
    fn begin_program_index(&self, version: u64) -> bool;
    fn finish_program_index(&self, version: u64) -> bool;
    fn build_program_index(&self) -> BoxFuture<Result<ProgramIndex, ()>>;
    fn install_program_index(&self, index: ProgramIndex);
    fn release_program_index(&self);
    fn search_channels(
        &self,
        query: &str,
        favorites: &BTreeSet<usize>,
        limit: usize,
    ) -> Vec<ChannelHit>;
    fn search_programs(
        &self,
        query: &str,
        favorites: &BTreeSet<usize>,
        past_without_replay: bool,
        limit: usize,
    ) -> Vec<ProgramHit>;
    fn resolve_result_channel(&self, id: &ChannelId) -> Option<usize>;
    /// Current wall time and archive days for a freshly resolved guide row.
    fn program_timing(&self, channel: usize) -> (UnixTime, u8);
    /// The channel, its number and its name.
    fn channel_info(&self, id: &ChannelId) -> Option<(usize, u32, String)>;
    fn channel_name(&self, channel: usize) -> String;
    fn guide_epoch(&self) -> UnixTime;
    fn format_clock_minute(&self, minute: i32, now_minute: i32) -> String;
}

/// Cross-feature hooks needed by [`SearchStore`].
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct SearchHooks {
    pub(crate) data_version: Rc<dyn Fn() -> u64>,
    pub(crate) show_history: Rc<dyn Fn() -> bool>,
    /// Channels show their numbers (`guide.show_channel_numbers`), observed.
    pub(crate) channel_numbers_shown: Rc<dyn Fn() -> bool>,
    pub(crate) favorites: Rc<dyn Fn() -> BTreeSet<usize>>,
    pub(crate) playing_channel: Rc<dyn Fn() -> Option<usize>>,
    pub(crate) now_minute: Rc<dyn Fn() -> i32>,
    pub(crate) return_to_browse: Rc<dyn Fn()>,
    pub(crate) multiview_list_closed: Rc<dyn Fn()>,
    pub(crate) multiview_picked: Rc<dyn Fn(usize) -> bool>,
    pub(crate) watch: Rc<dyn Fn(usize, Playback)>,
    pub(crate) open_description: Rc<dyn Fn(Origin)>,
    pub(crate) sports_offered: Rc<dyn Fn() -> bool>,
    pub(crate) sports_matches: Rc<dyn Fn(&str) -> Vec<SportsHit>>,
}

struct SearchDeps {
    surface: usize,
    registry: SearchRegistry,
    port: Rc<dyn SearchPort>,
    tasks: Rc<dyn TaskPort>,
    notices: Rc<dyn NoticePort>,
    keyboard: Rc<dyn KeyboardPort>,
    surfaces: SurfacesStore,
    hooks: SearchHooks,
}

/// Per-window store for the search screen.
#[derive(Clone, Copy)]
pub(crate) struct SearchStore {
    owner: Owner,
    screen: Signal<Option<SearchScreen>>,
    debounce_generation: Stored<u64>,
    /// Whether the screen is open under another surface, so that being on
    /// top again is a return to resume, not a first opening.
    covered: Stored<bool>,
    deps: Stored<SearchDeps>,
    /// Times the window's data-changed effect has called `on_data_changed`.
    #[cfg(test)]
    data_checks: Stored<usize>,
}

impl SearchStore {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        surface: usize,
        registry: SearchRegistry,
        port: impl SearchPort + 'static,
        tasks: impl TaskPort + 'static,
        notices: impl NoticePort + 'static,
        keyboard: impl KeyboardPort + 'static,
        surfaces: SurfacesStore,
        hooks: SearchHooks,
    ) -> Self {
        let store = Self {
            owner: Owner::current(),
            screen: signal(None),
            debounce_generation: stored(0),
            covered: stored(false),
            #[cfg(test)]
            data_checks: stored(0),
            deps: stored(SearchDeps {
                surface,
                registry: registry.clone(),
                port: Rc::new(port),
                tasks: Rc::new(tasks),
                notices: Rc::new(notices),
                keyboard: Rc::new(keyboard),
                surfaces,
                hooks,
            }),
        };
        registry.register(surface, store);
        effect(move || store.observe_surfaces());
        let cleanup_port = store.port();
        let cleanup_registry = registry;
        cleanup(move || {
            cleanup_registry.unregister(surface);
            if surface != 0 && cleanup_registry.open_stores().is_empty() {
                cleanup_port.release_program_index();
            }
        });
        store
    }

    fn port(&self) -> Rc<dyn SearchPort> {
        self.deps.with(|d| Rc::clone(&d.port))
    }

    fn tasks(&self) -> Rc<dyn TaskPort> {
        self.deps.with(|d| Rc::clone(&d.tasks))
    }

    fn notices(&self) -> Rc<dyn NoticePort> {
        self.deps.with(|d| Rc::clone(&d.notices))
    }

    fn keyboard(&self) -> Rc<dyn KeyboardPort> {
        self.deps.with(|d| Rc::clone(&d.keyboard))
    }

    fn surfaces(&self) -> SurfacesStore {
        self.deps.with(|d| d.surfaces)
    }

    /// The screen follows its place in the open surfaces: opened by a push
    /// (from the Sports hub), closed when removed, and back where it was when
    /// what covered it is gone.
    fn observe_surfaces(&self) {
        let surfaces = self.surfaces();
        let listed = surfaces.contains(&Surface::Search);
        let on_top = surfaces.is_top(&Surface::Search);
        let from_sports = surfaces.below(&Surface::Search) == Some(Surface::Sports);
        untracked(|| {
            if !self.owner.is_live() {
                return;
            }
            let mounted = self.screen.with_untracked(Option::is_some);
            match (mounted, listed) {
                (false, true) => {
                    self.covered.replace(false);
                    self.open_scoped(if from_sports {
                        SearchScope::Sports
                    } else {
                        SearchScope::Library
                    });
                }
                (true, false) => {
                    self.covered.replace(false);
                    self.close();
                }
                (true, true) if !on_top => {
                    self.covered.replace(true);
                }
                (true, true) => {
                    if self.covered.replace(false) {
                        self.resume();
                    }
                }
                (false, false) => {
                    self.covered.replace(false);
                }
            }
        });
    }

    fn hooks(&self) -> SearchHooks {
        self.deps.with(|d| d.hooks.clone())
    }

    fn surface(&self) -> usize {
        self.deps.with(|d| d.surface)
    }

    pub(crate) fn registry(&self) -> SearchRegistry {
        self.deps.with(|d| d.registry.clone())
    }

    fn is_mounted_untracked(&self) -> bool {
        self.owner.is_live() && self.screen.with_untracked(Option::is_some)
    }

    fn load_history(&self) -> SearchHistory {
        let list = self.port().search_history();
        SearchHistory::from_list(list, SearchHistory::DEFAULT_CAPACITY)
    }

    fn release_unless_open(&self) {
        if self.registry().open_stores().is_empty() {
            self.port().release_program_index();
        }
    }

    fn set_programs(&self, status: ProgramSearch) {
        if !self.owner.is_live() {
            return;
        }
        self.screen.update(|s| {
            if let Some(s) = s {
                s.programs = status;
            }
        });
    }

    /// Reads the recent searches from the store on startup.
    pub(crate) fn load_saved_history(&self) {
        let fut = self.refresh_saved_history();
        self.tasks().spawn(fut);
    }

    pub(crate) fn refresh_saved_history(&self) -> BoxFuture<()> {
        let port = self.port();
        let registry = self.registry();
        let loaded = port.load_search_history();
        Box::pin(async move {
            if !matches!(loaded.await, Ok(true)) {
                return;
            }
            registry.fill_empty_history(&*port);
        })
    }

    pub(crate) fn clear_history(&self) {
        let notices = self.notices();
        let saved = self.port().clear_search_history();
        self.screen.update(|screen| {
            if let Some(screen) = screen {
                *screen.state.history_mut() = SearchHistory::default();
                screen.edits.clear();
            }
        });
        let store = *self;
        self.tasks().spawn(Box::pin(async move {
            if saved.await.is_err() && store.owner.is_live() {
                notices.notify(StoreNotice::SearchHistoryClearFailed);
            }
        }));
    }

    fn save_history(&self) {
        let port = self.port();
        let epoch = port.search_history_epoch();
        let mut edits = SearchHistory::default();
        self.screen.update(|screen| {
            if let Some(screen) = screen {
                let pending = std::mem::take(&mut screen.edits);
                if screen.history_epoch == epoch {
                    edits = pending;
                }
            }
        });
        if !edits.is_empty() {
            let saved = port.merge_search_history(edits);
            let registry = self.registry();
            self.tasks().spawn(Box::pin(async move {
                if saved.await {
                    registry.fill_empty_history(&*port);
                }
            }));
        }
    }

    fn prepare(&self) {
        if !self.owner.is_live() {
            return;
        }
        if untracked(|| self.sports_only()) {
            return;
        }
        let version = untracked(|| (self.hooks().data_version)());
        let port = self.port();
        port.prepare_search_channels(version);
        if !port.has_program_source() {
            self.set_programs(ProgramSearch::Unavailable);
            return;
        }
        if port.has_program_index() {
            self.set_programs(ProgramSearch::Ready);
            return;
        }
        self.set_programs(ProgramSearch::Building);
        let registry = self.registry();
        self.tasks().spawn(Box::pin(async move {
            timer(Duration::from_millis(30)).await;
            if !port.begin_program_index(version) {
                return;
            }
            let index = port.build_program_index().await;
            let current = port.finish_program_index(version);
            let open = registry.open_stores();
            if !current || open.is_empty() {
                return;
            }
            let ready = match index {
                Ok(index) => {
                    port.install_program_index(index);
                    ProgramSearch::Ready
                }
                Err(()) => ProgramSearch::Unavailable,
            };
            for store in open {
                store.set_programs(ready);
                store.search_again();
            }
        }));
    }

    fn run_search(&self, query: &str) {
        if !self.owner.is_live() {
            return;
        }
        let (channels, programs) = if untracked(|| self.sports_only()) {
            (Vec::new(), Vec::new())
        } else {
            let favorites = untracked(|| (self.hooks().favorites)());
            let past_without_replay = self
                .screen
                .with_untracked(|s| s.as_ref().is_some_and(|s| s.state.past_without_replay()));
            let port = self.port();
            (
                port.search_channels(query, &favorites, LIMIT),
                port.search_programs(query, &favorites, past_without_replay, LIMIT),
            )
        };
        let sports = if untracked(|| self.sports_offered()) {
            (self.hooks().sports_matches)(query)
        } else {
            Vec::new()
        };
        self.screen.update(|s| {
            if let Some(s) = s {
                s.state
                    .set_results_with_sports(query, channels, programs, sports);
            }
        });
    }

    pub(crate) fn search_again(&self) {
        if !self.owner.is_live() {
            return;
        }
        let query = self.screen.with_untracked(|s| {
            s.as_ref()
                .filter(|s| s.state.phase() != Phase::Idle)
                .map(|s| s.state.query().to_owned())
        });
        if let Some(q) = query {
            self.run_search(&q);
        }
    }

    // Windows share indexes and history, but only this window can supersede
    // its pending query. Closing also retires it before the screen can reopen.
    fn invalidate_debounce(&self) -> u64 {
        self.debounce_generation.with(|generation| {
            *generation = generation.wrapping_add(1);
            *generation
        })
    }

    fn debounce(&self, query: String) {
        let ticket = self.invalidate_debounce();
        let store = *self;
        self.tasks().spawn(Box::pin(async move {
            timer(DEBOUNCE).await;
            if store.owner.is_live() && store.debounce_generation.with(|current| *current == ticket)
            {
                store.run_search(&query);
            }
        }));
    }

    /// Opens the search screen (or resumes a suspended one).
    pub(crate) fn open(&self) {
        self.open_scoped(SearchScope::Library);
    }

    fn open_scoped(&self, scope: SearchScope) {
        if self
            .screen
            .with_untracked(|screen| screen.as_ref().is_some_and(|screen| screen.scope != scope))
        {
            self.close();
        }
        let mounted = self.screen.with_untracked(Option::is_some);
        if mounted {
            // Back on top: the observer resumes it if it was covered.
            self.surfaces().close(&Surface::Fullscreen);
            self.surfaces().open(Surface::Search);
        } else {
            let history = if untracked(|| self.show_history()) {
                self.load_history()
            } else {
                SearchHistory::default()
            };
            let state = SearchState::new(history);
            self.screen.set(Some(SearchScreen {
                history_epoch: self.port().search_history_epoch(),
                edits: SearchHistory::default(),
                state: if scope == SearchScope::Library {
                    state.with_filter()
                } else {
                    state
                },
                replay: None,
                programs: ProgramSearch::Building,
                pick: false,
                scope,
            }));
            self.surfaces().open(Surface::Search);
            self.prepare();
        }
        (self.hooks().return_to_browse)();
    }

    /// Opens a fresh search screen picking a channel for multiview.
    pub(crate) fn open_to_pick(&self) {
        if self.screen.with_untracked(Option::is_some) {
            self.close();
        }
        let history = if untracked(|| self.show_history()) {
            self.load_history()
        } else {
            SearchHistory::default()
        };
        log::info!("iptv search: picking for multiview");
        self.screen.set(Some(SearchScreen {
            history_epoch: self.port().search_history_epoch(),
            edits: SearchHistory::default(),
            state: SearchState::new(history),
            replay: None,
            programs: ProgramSearch::Building,
            pick: true,
            scope: SearchScope::Library,
        }));
        self.surfaces().open(Surface::Search);
        self.prepare();
    }

    pub(crate) fn close(&self) {
        let picking = self
            .screen
            .with_untracked(|s| s.as_ref().is_some_and(|s| s.pick));
        if picking {
            (self.hooks().multiview_list_closed)();
        }
        self.invalidate_debounce();
        self.save_history();
        self.screen.set(None);
        // The screen first: the observer reopens a listed one with no screen.
        self.surfaces().close(&Surface::Search);
        self.surfaces().close(&Surface::Fullscreen);
        self.release_unless_open();
        self.keyboard().dismiss_keyboard();
    }

    pub(crate) fn is_open(&self) -> bool {
        self.screen.with(Option::is_some) && self.surfaces().is_top(&Surface::Search)
    }

    pub(crate) fn picking(&self) -> bool {
        self.screen.with(|s| s.as_ref().is_some_and(|s| s.pick))
    }

    pub(crate) fn sports_only(&self) -> bool {
        self.screen.with(|screen| {
            screen
                .as_ref()
                .is_some_and(|screen| screen.scope == SearchScope::Sports)
        })
    }

    /// A delayed replay belongs to this opening and this selection only.
    pub(crate) fn replay_ticket(&self) -> std::rc::Weak<()> {
        let ticket = Rc::new(());
        self.screen.update(|s| {
            if let Some(s) = s {
                s.replay = Some(ticket.clone());
            }
        });
        Rc::downgrade(&ticket)
    }

    pub(crate) fn replay_admitted(&self) {
        self.cover_with_fullscreen();
    }

    /// Resumes a covered search screen when playback leaves fullscreen.
    pub(crate) fn on_left_fullscreen(&self) {
        if self.owner.is_live() {
            self.surfaces().close(&Surface::Fullscreen);
        }
    }

    pub(crate) fn sports_offered(&self) -> bool {
        !self.picking() && (self.hooks().sports_offered)()
    }

    /// Refreshes indexes and re-runs the query when guide data changes while open.
    pub(crate) fn on_data_changed(&self) {
        #[cfg(test)]
        self.data_checks.with(|checks| *checks += 1);
        if self.owner.is_live() && self.screen.with_untracked(Option::is_some) {
            self.prepare();
            self.search_again();
        }
    }

    pub(crate) fn key(&self, action: Action) {
        let mapped = self
            .screen
            .with_untracked(|s| s.as_ref().and_then(|s| key_action(&s.state, action)));
        if let Some(a) = mapped {
            self.apply(a);
        }
    }

    pub(crate) fn apply(&self, action: SearchAction) {
        let mut effect = SearchEffect::None;
        self.screen.update(|s| {
            if let Some(s) = s {
                s.replay = None;
                effect = s.state.apply_with_history(action, |query| {
                    let epoch = self.port().search_history_epoch();
                    if s.history_epoch != epoch {
                        s.edits.clear();
                        s.history_epoch = epoch;
                    }
                    s.edits.push(query);
                });
            }
        });
        match effect {
            SearchEffect::None => {}
            SearchEffect::Search(q) => self.debounce(q),
            SearchEffect::Play(id) => self.choose(id),
            SearchEffect::Close => self.close(),
        }
    }

    fn resume(&self) {
        let mut effect = SearchEffect::None;
        self.screen.update(|s| {
            if let Some(s) = s {
                effect = s.state.resume();
            }
        });
        self.prepare();
        if let SearchEffect::Search(q) = effect {
            self.run_search(&q);
        }
    }

    fn choose(&self, id: ResultId) {
        if let ResultId::Sports(event) = &id {
            if untracked(|| self.sports_offered()) {
                self.forget_replay();
                self.save_history();
                self.keyboard().dismiss_keyboard();
                // Sports opens the game, or closes this route and the screen
                // resumes where it was.
                self.surfaces().open(Surface::Game(event.clone()));
            }
            return;
        }
        let Some(identity) = id.channel() else { return };
        if untracked(|| self.picking()) {
            let Some(channel) = self.port().resolve_result_channel(identity) else {
                return;
            };
            if (self.hooks().multiview_picked)(channel) {
                self.close();
            }
            return;
        }
        let mut hit = self.screen.with_untracked(|s| {
            s.as_ref().and_then(|s| {
                s.state
                    .programs()
                    .iter()
                    .find(|h| id.matches_program(h))
                    .cloned()
            })
        });
        let port = self.port();
        let channel = port.resolve_result_channel(identity);
        // A result may cross a program boundary or outlive its archive
        // while Search stays open, without any catalog change.
        if let (Some(hit), Some(row)) = (hit.as_mut(), channel) {
            let (now, days) = port.program_timing(row);
            hit.refresh_timing(now, days);
        }
        let policy = if self.surface() == 0 {
            ResultPolicy::Guide
        } else {
            ResultPolicy::GuideWithoutCatchUp
        };
        let outcome = select_result(&id, hit.as_ref(), channel, policy);
        let epoch = port.guide_epoch();
        match outcome {
            Outcome::Live(channel) => self.watch(channel, Playback::Live),
            Outcome::CatchUp {
                channel,
                start,
                end,
            } => {
                self.watch(
                    channel,
                    Playback::CatchUp {
                        start: display_minute(start, epoch),
                        offset: 0,
                        window: Some(iptv_guide::playback::Archive { start, end }),
                    },
                );
            }
            Outcome::Details { channel, start } => {
                (self.hooks().open_description)(Origin {
                    channel,
                    program_start: display_minute(start, epoch),
                });
            }
            Outcome::Nothing => {}
        }
    }

    fn watch(&self, channel: usize, playback: Playback) {
        self.save_history();
        (self.hooks().watch)(channel, playback);
        if playback == Playback::Live {
            self.cover_with_fullscreen();
        }
    }

    fn cover_with_fullscreen(&self) {
        self.forget_replay();
        self.surfaces().open(Surface::Fullscreen);
    }

    fn forget_replay(&self) {
        self.screen.update(|s| {
            if let Some(s) = s {
                s.replay = None;
            }
        });
    }

    pub(crate) fn read_screen<R>(&self, f: impl FnOnce(&SearchScreen) -> R) -> Option<R> {
        self.screen.with(|s| s.as_ref().map(f))
    }

    pub(crate) fn result_at(&self, i: usize) -> Option<(ResultId, Option<ProgramHit>)> {
        let (id, mut hit) = self.screen.with(|s| {
            let s = s.as_ref()?;
            match s.state.tab() {
                Tab::Channels => s
                    .state
                    .channels()
                    .get(i)
                    .map(|h| (ResultId::Channel(h.identity.clone()), None)),
                Tab::Programs => s.state.programs().get(i).map(|h| {
                    let id = ResultId::program(h);
                    (id, Some(h.clone()))
                }),
                Tab::Sports => s
                    .state
                    .sports()
                    .get(i)
                    .map(|hit| (ResultId::Sports(hit.event.key.clone()), None)),
            }
        })?;
        if let Some(identity) = id.channel() {
            let channel = self.port().resolve_result_channel(identity)?;
            if let Some(hit) = hit.as_mut() {
                hit.channel = channel;
            }
        }
        Some((id, hit))
    }

    pub(crate) fn sports_result_at(&self, index: usize) -> Option<SportsHit> {
        self.read_screen(|screen| {
            if screen.state.tab() == Tab::Sports {
                screen.state.sports().get(index).cloned()
            } else {
                None
            }
        })
        .flatten()
    }

    pub(crate) fn is_desktop(&self) -> bool {
        self.port().is_desktop()
    }

    pub(crate) fn show_history(&self) -> bool {
        (self.hooks().show_history)()
    }

    pub(crate) fn channel_row_info(&self, id: &ChannelId) -> Option<(String, bool, bool)> {
        let (c, number, name) = self.port().channel_info(id)?;
        let star = (self.hooks().favorites)().contains(&c);
        let playing = (self.hooks().playing_channel)() == Some(c);
        let name = format!("{}{name}", if star { "★ " } else { "" });
        let line = if (self.hooks().channel_numbers_shown)() {
            format!("{number}   {name}")
        } else {
            name
        };
        Some((line, star, playing))
    }

    pub(crate) fn program_row_line2(
        &self,
        channel: usize,
        start: UnixTime,
        end: UnixTime,
    ) -> String {
        let port = self.port();
        let epoch = port.guide_epoch();
        let now = (self.hooks().now_minute)();
        format!(
            "{} · {}–{}",
            port.channel_name(channel),
            port.format_clock_minute(display_minute(start, epoch), now),
            port.format_clock_minute(display_minute(end, epoch), now)
        )
    }
}

/// Test-only reads of what the window's bind steps did. They live in a
/// `#[cfg(test)]` module so the production public-function counts stay put.
#[cfg(test)]
mod bind_probe {
    use super::*;

    impl SearchStore {
        pub(crate) fn data_checks(&self) -> usize {
            self.data_checks.with(|checks| *checks)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_core::guide::Airing;
    use iptv_guide::EpgSchedule;
    use iptv_guide::combined::{CombinedSchedule, SourceSchedule};
    use iptv_guide::playback::SourceAuthority;
    use iptv_providers::SecretUrl;
    use iptv_providers::model::{M3uSourceConfig, SourceConfig};
    use iptv_search::MatchQuality;

    fn hit(airing: Airing, catchup: bool) -> ProgramHit {
        ProgramHit {
            identity: ChannelId::new(None, "synthetic-3"),
            channel: 3,
            start: 1_000,
            end: 2_800,
            title: "Synthetic".into(),
            airing,
            catchup,
            score: MatchQuality::Substring,
        }
    }

    #[test]
    fn select_result_uses_guide_policy() {
        let id = ResultId::Program {
            channel: ChannelId::new(None, "synthetic-3"),
            start: 1_000,
            end: 2_800,
        };
        assert_eq!(
            select_result(
                &id,
                Some(&hit(Airing::Live, false)),
                Some(3),
                ResultPolicy::Guide
            ),
            Outcome::Live(3)
        );
        assert_eq!(
            select_result(
                &id,
                Some(&hit(Airing::Ended, true)),
                Some(3),
                ResultPolicy::Guide
            ),
            Outcome::CatchUp {
                channel: 3,
                start: 1_000,
                end: 2_800,
            }
        );
    }

    fn part(source: i64, incarnation: &str, names: &[&str]) -> SourceSchedule {
        let mut playlist = String::from("#EXTM3U\n");
        for name in names {
            playlist.push_str(&format!(
                "#EXTINF:-1,Generated {name}\nhttps://media.example.test/{name}\n"
            ));
        }
        let catalog = iptv_providers::m3u::parse_m3u(&playlist);
        let authority = SourceAuthority::new(
            source,
            incarnation.into(),
            SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new(format!("https://playlist.example.test/{source}")),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        );
        SourceSchedule {
            id: source,
            name: format!("Generated source {source}"),
            schedule: Rc::new(
                EpgSchedule::from_catalog(
                    &catalog.groups,
                    &catalog.channels.items,
                    Default::default(),
                    1_800_000_000,
                )
                .with_source_authority(Some(std::sync::Arc::new(authority))),
            ),
        }
    }

    #[test]
    fn multiview_and_normal_selection_resolve_the_same_incarnation_qualified_identity() {
        let directory = tempfile::tempdir().unwrap();
        let owner = iptv_runtime::Runtime::new(iptv_runtime::Ports::new(
            directory.path().to_path_buf(),
            |_| panic!("synthetic search identity lookup must not open a database"),
        ));
        let before = CombinedSchedule::new(
            vec![
                part(1, "generated-original", &["A", "B"]),
                part(2, "generated-second", &["A"]),
            ],
            1_800_000_000,
        );
        owner.prepare_search_channels(1, &before);
        let hit = owner
            .search_channels("Generated A", &Default::default(), Default::default())
            .into_iter()
            .find(|hit| hit.identity.source == Some(1))
            .unwrap();
        let channel = ResultId::Channel(hit.identity.clone());
        let program = ResultId::Program {
            channel: hit.identity.clone(),
            start: 1_800_000_000,
            end: 1_800_001_800,
        };
        let after = CombinedSchedule::new(
            vec![
                part(2, "generated-second", &["A"]),
                part(1, "generated-original", &["B", "A"]),
            ],
            1_800_000_000,
        );
        assert_eq!(
            owner.resolve_search_channel(channel.channel().unwrap(), &after),
            Some(2)
        );
        assert_eq!(
            owner.resolve_search_channel(program.channel().unwrap(), &after),
            Some(2)
        );
    }
}
