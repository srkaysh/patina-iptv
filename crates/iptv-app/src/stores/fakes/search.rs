use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    rc::Rc,
};

use iptv_epg::UnixTime;
use iptv_search::{ChannelHit, ChannelId, ProgramHit, ProgramIndex};

use crate::stores::{
    ports::BoxFuture,
    search::{SearchHooks, SearchPort},
};

/// The search repositories of multiple windows can share one history.
#[derive(Clone, Default)]
pub(crate) struct FakeSearchPort {
    /// What every channel result resolves to.
    pub(crate) channel: Option<(usize, u32, String)>,
    program: Option<ProgramHit>,
    resolve_override: Rc<Cell<Option<Option<usize>>>>,
    timing: Rc<Cell<(UnixTime, u8)>>,
    history: Rc<RefCell<Option<Vec<String>>>>,
    clear: Rc<Cell<u64>>,
}

impl FakeSearchPort {
    pub(crate) fn new(history: Vec<String>) -> Self {
        let port = Self::default();
        port.history.replace(Some(history));
        port
    }
}

impl SearchPort for FakeSearchPort {
    fn is_desktop(&self) -> bool {
        true
    }

    fn search_history(&self) -> Vec<String> {
        self.history.borrow().clone().unwrap_or_default()
    }

    fn search_history_epoch(&self) -> (u64, u64) {
        (0, self.clear.get())
    }

    fn load_search_history(&self) -> BoxFuture<Result<bool, ()>> {
        Box::pin(async { Ok(true) })
    }

    fn clear_search_history(&self) -> BoxFuture<Result<(), ()>> {
        self.clear.set(self.clear.get() + 1);
        self.history.replace(Some(Vec::new()));
        Box::pin(async { Ok(()) })
    }

    fn merge_search_history(&self, edits: iptv_search::SearchHistory) -> BoxFuture<bool> {
        use iptv_search::SearchHistory;
        let loading = self.history.borrow().is_none();
        let mut history =
            SearchHistory::from_list(self.search_history(), SearchHistory::DEFAULT_CAPACITY);
        history.merge(&edits);
        self.history.replace(Some(history.to_list()));
        Box::pin(async move { loading })
    }

    fn prepare_search_channels(&self, _version: u64) {}

    fn has_program_source(&self) -> bool {
        self.program.is_some()
    }

    fn has_program_index(&self) -> bool {
        self.program.is_some()
    }

    fn begin_program_index(&self, _version: u64) -> bool {
        false
    }

    fn finish_program_index(&self, _version: u64) -> bool {
        false
    }

    fn build_program_index(&self) -> BoxFuture<Result<ProgramIndex, ()>> {
        Box::pin(async { Err(()) })
    }

    fn install_program_index(&self, _index: ProgramIndex) {}

    fn release_program_index(&self) {}

    fn search_channels(
        &self,
        _query: &str,
        _favorites: &BTreeSet<usize>,
        _limit: usize,
    ) -> Vec<ChannelHit> {
        Vec::new()
    }

    fn search_programs(
        &self,
        _query: &str,
        _favorites: &BTreeSet<usize>,
        _past_without_replay: bool,
        _limit: usize,
    ) -> Vec<ProgramHit> {
        self.program.clone().into_iter().collect()
    }

    fn resolve_result_channel(&self, id: &ChannelId) -> Option<usize> {
        if let Some(override_row) = self.resolve_override.get() {
            return override_row;
        }
        self.program
            .as_ref()
            .filter(|hit| &hit.identity == id)
            .map(|hit| hit.channel)
    }

    fn program_timing(&self, _channel: usize) -> (UnixTime, u8) {
        self.timing.get()
    }

    fn channel_info(&self, _id: &ChannelId) -> Option<(usize, u32, String)> {
        self.channel.clone()
    }

    fn channel_name(&self, _channel: usize) -> String {
        String::new()
    }

    fn guide_epoch(&self) -> UnixTime {
        0
    }

    fn format_clock_minute(&self, _minute: i32, _now_minute: i32) -> String {
        String::new()
    }
}

/// Callbacks for a window with no active playback or search results.
pub(crate) fn hooks() -> SearchHooks {
    SearchHooks {
        data_version: Rc::new(|| 0),
        show_history: Rc::new(|| true),
        channel_numbers_shown: Rc::new(|| true),
        favorites: Rc::new(BTreeSet::new),
        playing_channel: Rc::new(|| None),
        now_minute: Rc::new(|| 0),
        return_to_browse: Rc::new(|| {}),
        multiview_list_closed: Rc::new(|| {}),
        multiview_picked: Rc::new(|_| false),
        watch: Rc::new(|_, _| {}),
        open_description: Rc::new(|_| {}),
        sports_offered: Rc::new(|| false),
        sports_matches: Rc::new(|_| Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::{
        ports::{KeyboardPort, NoticePort, StoreNotice, TaskPort},
        search::{SearchRegistry, SearchStore},
    };
    use iptv_presentation::search::SearchAction;
    use nsh_core::element::{Runtime, create_root};
    use nsh_core::prelude::*;

    /// Drops what the store schedules: this test watches its reads only.
    struct Quiet;

    impl TaskPort for Quiet {
        fn spawn(&self, _task: BoxFuture<()>) {}
    }

    impl NoticePort for Quiet {
        fn notify(&self, _notice: StoreNotice) {}
    }

    impl KeyboardPort for Quiet {
        fn dismiss_keyboard(&self) {}
    }

    #[test]
    fn tap_and_remote_recheck_the_program_clock_before_playback() {
        use crate::Playback;
        use iptv_core::guide::Airing;
        use iptv_nav::Action;
        use iptv_presentation::search::{Focus, ResultId};

        let rt = Runtime::default();
        let _entered = rt.enter();
        // A one-minute airing starts 45 seconds into its guide cell.
        // Rounding up for playback would select the following occurrence.
        let start = 1_245;
        let end = start + 60;
        let replay = Playback::CatchUp {
            start: 20,
            offset: 0,
            window: Some(iptv_guide::playback::Archive { start, end }),
        };
        for tap in [false, true] {
            for (airing, now, expected) in [
                (Airing::Upcoming, start, Some(Playback::Live)),
                (Airing::Live, end, Some(replay)),
                (Airing::Ended, start + iptv_epg::DAY, Some(replay)),
                (Airing::Ended, start + iptv_epg::DAY + 1, None),
            ] {
                let identity = ChannelId::new(None, "generated");
                let port = FakeSearchPort {
                    program: Some(ProgramHit {
                        identity: identity.clone(),
                        channel: 3,
                        start,
                        end,
                        title: "Generated".into(),
                        airing,
                        catchup: airing != Airing::Upcoming,
                        score: iptv_search::MatchQuality::Exact,
                    }),
                    ..Default::default()
                };
                let timing = port.timing.clone();
                let actions = Rc::new(RefCell::new(Vec::new()));
                let mut callbacks = hooks();
                let watches = actions.clone();
                let descriptions = actions.clone();
                callbacks.watch = Rc::new(move |c, p| watches.borrow_mut().push((c, Some(p))));
                callbacks.open_description = Rc::new(move |origin| {
                    assert_eq!(origin.program_start, 20);
                    descriptions.borrow_mut().push((origin.channel, None))
                });
                let (owner, store) = create_root(|| {
                    SearchStore::new(
                        0,
                        SearchRegistry::new(),
                        port,
                        Quiet,
                        Quiet,
                        Quiet,
                        crate::stores::surfaces::SurfacesStore::new(),
                        callbacks,
                    )
                });
                store.open();
                store.apply(SearchAction::Type("Generated".into()));
                store.search_again();
                let focus = Focus::Result(ResultId::Program {
                    channel: identity,
                    start,
                    end,
                });
                store.key(Action::Select);
                assert_eq!(
                    store.read_screen(|s| s.state.focus().clone()),
                    Some(focus.clone())
                );
                timing.set((now, 1));
                if tap {
                    store.apply(SearchAction::Pick(focus));
                } else {
                    store.key(Action::Select);
                }
                assert_eq!(*actions.borrow(), [(3, expected)], "tap={tap}, now={now}");
                if expected == Some(replay) {
                    // A request without admission must leave the results usable.
                    assert!(store.is_open());
                    let original = store.replay_ticket();
                    store.close();
                    store.open();
                    assert!(original.upgrade().is_none());
                    let fresh = store.replay_ticket();
                    assert!(fresh.upgrade().is_some());
                    store.replay_admitted();
                    assert!(!store.is_open());
                    assert!(fresh.upgrade().is_none());
                }
                owner.dispose();
            }
        }
    }

    #[test]
    fn a_guide_refresh_while_search_is_open_follows_only_the_data_version() {
        let rt = Runtime::default();
        let _entered = rt.enter();
        let (owner, (store, version, runs)) = create_root(|| {
            let store = SearchStore::new(
                0,
                SearchRegistry::new(),
                FakeSearchPort::default(),
                Quiet,
                Quiet,
                Quiet,
                crate::stores::surfaces::SurfacesStore::new(),
                hooks(),
            );
            let version = signal(0_u64);
            let runs = Rc::new(Cell::new(0));
            let counted = Rc::clone(&runs);
            // As the shell does: refresh Search whenever the guide data changes.
            effect(move || {
                let _ = version.get();
                counted.set(counted.get() + 1);
                store.on_data_changed();
            });
            (store, version, runs)
        });
        store.open();
        version.set(1);
        let refreshed = runs.get();
        store.apply(SearchAction::Type("Generated".into()));
        assert_eq!(
            runs.get(),
            refreshed,
            "typing must not re-run the data-change refresh"
        );
        version.set(2);
        assert_eq!(runs.get(), refreshed + 1);
        owner.dispose();
    }

    #[test]
    fn search_follows_its_place_in_the_open_surfaces() {
        use crate::stores::surfaces::{Surface, SurfacesStore};
        use iptv_core::sports::EventKey;

        let rt = Runtime::default();
        let _entered = rt.enter();
        let surfaces = SurfacesStore::new();
        let (owner, store) = create_root(|| {
            SearchStore::new(
                0,
                SearchRegistry::new(),
                FakeSearchPort::default(),
                Quiet,
                Quiet,
                Quiet,
                surfaces,
                hooks(),
            )
        });
        let query = |store: &SearchStore| store.read_screen(|s| s.state.query().to_owned());
        store.open();
        store.apply(SearchAction::Type("Generated".into()));
        assert!(store.is_open());

        // A game opened over it covers it; the query is kept, and it is on
        // top again when the game goes.
        let keyboard = |store: &SearchStore| {
            store
                .read_screen(|s| s.state.keyboard_visible())
                .unwrap_or_default()
        };
        assert!(keyboard(&store));
        surfaces.open(Surface::Game(EventKey("game".into())));
        assert!(!store.is_open());
        assert_eq!(query(&store).as_deref(), Some("Generated"));
        surfaces.close_game();
        assert!(store.is_open());
        assert_eq!(query(&store).as_deref(), Some("Generated"));
        assert!(!keyboard(&store), "it resumed, as from playback");

        // Full-screen video covers it the same way.
        surfaces.open(Surface::Fullscreen);
        assert!(!store.is_open());
        store.on_left_fullscreen();
        assert!(store.is_open());

        // Removing its route closes the screen.
        surfaces.close(&Surface::Search);
        assert_eq!(query(&store), None);
        assert!(!surfaces.contains_untracked(&Surface::Fullscreen));
        owner.dispose();
    }

    #[test]
    fn secondary_window_downgrades_catchup_to_details_while_preserving_other_outcomes() {
        use crate::Playback;
        use iptv_core::guide::Airing;
        use iptv_presentation::search::{Focus, ResultId};

        let rt = Runtime::default();
        let _entered = rt.enter();
        let start = 1_245;
        let end = start + 60;
        let replay = Playback::CatchUp {
            start: 20,
            offset: 0,
            window: Some(iptv_guide::playback::Archive { start, end }),
        };

        // Main (surface 0) vs secondary (surface 1) across refreshed timing states
        // and an unavailable channel.
        let cases = [
            // Upcoming -> refreshed to Live: both surfaces play live.
            (
                "upcoming-refreshed-to-live",
                Airing::Upcoming,
                false,
                start,
                Some(3),
                Some(Some(Playback::Live)),
                Some(Some(Playback::Live)),
            ),
            // Live -> refreshed to Ended with archive: main replays, secondary opens Details.
            (
                "live-refreshed-to-ended-catchup",
                Airing::Live,
                true,
                end,
                Some(3),
                Some(Some(replay)),
                Some(None),
            ),
            // Ended with archive: main replays, secondary opens Details.
            (
                "ended-with-catchup",
                Airing::Ended,
                true,
                start + iptv_epg::DAY,
                Some(3),
                Some(Some(replay)),
                Some(None),
            ),
            // Ended past archive expiry: both open Details.
            (
                "ended-archive-expired",
                Airing::Ended,
                true,
                start + iptv_epg::DAY + 1,
                Some(3),
                Some(None),
                Some(None),
            ),
            // Still upcoming: both open Details.
            (
                "upcoming-stays-upcoming",
                Airing::Upcoming,
                false,
                start - 10,
                Some(3),
                Some(None),
                Some(None),
            ),
            // Channel disappeared after search: neither surface acts.
            (
                "channel-unavailable",
                Airing::Ended,
                true,
                start + iptv_epg::DAY,
                None,
                None,
                None,
            ),
        ];

        for (label, airing, catchup, now, resolved, expected_main, expected_secondary) in cases {
            for (surface, expected) in [(0usize, expected_main), (1usize, expected_secondary)] {
                let identity = ChannelId::new(None, "generated");
                let port = FakeSearchPort {
                    program: Some(ProgramHit {
                        identity: identity.clone(),
                        channel: 3,
                        start,
                        end,
                        title: "Generated".into(),
                        airing,
                        catchup,
                        score: iptv_search::MatchQuality::Exact,
                    }),
                    ..Default::default()
                };
                let timing = port.timing.clone();
                let resolve_override = port.resolve_override.clone();
                let actions = Rc::new(RefCell::new(Vec::new()));
                let mut callbacks = hooks();
                let watches = actions.clone();
                let descriptions = actions.clone();
                callbacks.watch = Rc::new(move |c, p| watches.borrow_mut().push((c, Some(p))));
                callbacks.open_description = Rc::new(move |origin| {
                    assert_eq!(origin.program_start, 20);
                    descriptions.borrow_mut().push((origin.channel, None));
                });
                let (owner, store) = create_root(|| {
                    SearchStore::new(
                        surface,
                        SearchRegistry::new(),
                        port,
                        Quiet,
                        Quiet,
                        Quiet,
                        crate::stores::surfaces::SurfacesStore::new(),
                        callbacks,
                    )
                });
                store.open();
                store.apply(SearchAction::Type("Generated".into()));
                store.search_again();
                timing.set((now, 1));
                resolve_override.set(Some(resolved));
                let focus = Focus::Result(ResultId::Program {
                    channel: identity,
                    start,
                    end,
                });
                store.apply(SearchAction::Pick(focus));
                let expected_vec: Vec<_> = expected.into_iter().map(|p| (3, p)).collect();
                assert_eq!(
                    *actions.borrow(),
                    expected_vec,
                    "case={label}, surface={surface}"
                );
                owner.dispose();
            }
        }
    }
}
