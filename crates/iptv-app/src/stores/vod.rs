//! On-demand (Movies, Shows, Continue watching, Recently added) feature store.
//!
//! Owns the private `Signal<Screen>` for the VOD browser, shelves, and details
//! screen, talks to the runtime through [`VodPort`], and delegates cross-feature
//! operations (parental prompts, playback handoff, rail navigation, empty-state
//! library actions) through [`VodHooks`] wired by the composition root.

use std::{cell::Cell, rc::Rc};

use iptv_core::parental::Target;
use iptv_core::playback::PlaySource;
use iptv_core::vod::{
    Card, Category, Details, DiscoveryQuery, Episode, Key, Kind, Playing, Shelf, Sort,
};
use iptv_nav::Action;
use iptv_presentation::vod::{
    BackOutcome, CatalogGroup, Control, Destination, EmptyAction, Operation, Screen, SourceVod,
    VodState,
};
use iptv_runtime::model::SourceId;
use iptv_runtime::model::{VodListPage as ListPage, VodListQuery as ListQuery};
use nsh_core::prelude::*;

use crate::stores::ports::{BoxFuture, TaskPort};
use iptv_core::vod::DetailsRecovery;

/// Where the viewer is when a playing episode of a series ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Watched {
    FullScreen,
    Details,
    Elsewhere,
}

/// Typed status/error message emitted by [`VodStore`]; the view translates each
/// variant into localized text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VodMessage {
    LoadFailed,
    DetailsUnavailable,
    PlaybackUnavailable,
    CapacityFull,
    EmbySignIn,
    EmbyUnreachable,
    ReadyForNext,
    TrailerUnavailable,
}

impl VodMessage {
    const fn tag(self) -> &'static str {
        match self {
            Self::LoadFailed => "vod.load_failed",
            Self::DetailsUnavailable => "vod.details_unavailable",
            Self::PlaybackUnavailable => "vod.playback_unavailable",
            Self::CapacityFull => "vod.capacity_full",
            Self::EmbySignIn => "vod.emby_sign_in",
            Self::EmbyUnreachable => "vod.emby_unreachable",
            Self::ReadyForNext => "vod.ready_for_next",
            Self::TrailerUnavailable => "vod.trailer_unavailable",
        }
    }

    fn from_tag(tag: &str) -> Option<Self> {
        match tag {
            "vod.load_failed" => Some(Self::LoadFailed),
            "vod.details_unavailable" => Some(Self::DetailsUnavailable),
            "vod.playback_unavailable" => Some(Self::PlaybackUnavailable),
            "vod.capacity_full" => Some(Self::CapacityFull),
            "vod.emby_sign_in" => Some(Self::EmbySignIn),
            "vod.emby_unreachable" => Some(Self::EmbyUnreachable),
            "vod.ready_for_next" => Some(Self::ReadyForNext),
            "vod.trailer_unavailable" => Some(Self::TrailerUnavailable),
            _ => None,
        }
    }
}

/// Typed status fact for the VOD screen header/details footer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VodStatusFact {
    Error(VodMessage),
    Loading,
    Notice(VodMessage),
    Idle,
}

/// Top-level chrome, navigation, and status facts for the VOD screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VodChrome {
    pub(crate) in_browser: bool,
    pub(crate) has_details: bool,
    pub(crate) is_shelf: bool,
    pub(crate) shelf: Option<Shelf>,
    pub(crate) kind: Kind,
    pub(crate) sort: Sort,
    pub(crate) control: Control,
    pub(crate) busy: bool,
    pub(crate) one_pane: bool,
    pub(crate) shows_navigation: bool,
    pub(crate) shows_categories: bool,
    pub(crate) destination: Destination,
    pub(crate) destinations: Vec<Destination>,
    pub(crate) can_retry: bool,
    pub(crate) error: Option<VodMessage>,
    pub(crate) notice: Option<VodMessage>,
    pub(crate) status: VodStatusFact,
    pub(crate) show_empty: bool,
    pub(crate) empty_state: Option<VodState>,
    pub(crate) empty_action: Option<EmptyAction>,
}

/// Catalog, search, and category-pane facts for the VOD browser and shelves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VodCatalogView {
    pub(crate) cards_len: usize,
    pub(crate) columns: usize,
    pub(crate) has_more: bool,
    pub(crate) has_previous: bool,
    pub(crate) focused_key: Option<Key>,
    pub(crate) focused_index: Option<usize>,
    pub(crate) search_visible: bool,
    pub(crate) search_focused: bool,
    pub(crate) search_text: String,
    pub(crate) source_name: Option<String>,
    pub(crate) category_count: usize,
    pub(crate) chosen_category_index: usize,
    pub(crate) active_category_name: Option<String>,
    pub(crate) continue_watching: bool,
}

/// Focused hero/preview card and season count.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct VodHeroView {
    pub(crate) card: Option<Card>,
    pub(crate) seasons_count: Option<usize>,
    pub(crate) backdrop: Option<(Key, String)>,
}

/// A rendered episode belongs to one series in one playlist incarnation.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct EpisodeRow {
    series: Key,
    incarnation: String,
    pub(crate) episode: Episode,
}

/// Details-screen and episode-list facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VodDetailsView {
    pub(crate) is_series: bool,
    pub(crate) episodes_empty: bool,
    pub(crate) season: u32,
    pub(crate) season_episodes_len: usize,
    pub(crate) chosen_episode_index: Option<usize>,
    pub(crate) selected_episode: Option<Key>,
    pub(crate) resumes: bool,
    pub(crate) has_next_episode: bool,
    pub(crate) is_blocked: bool,
    pub(crate) has_trailer: bool,
}

/// A Details failure and its safe recovery action.
pub(crate) type DetailsFailure = (VodMessage, DetailsRecovery);

/// Narrow runtime and settings port for [`VodStore`].
pub(crate) trait VodPort {
    fn sort_choice(&self) -> Sort;
    fn set_sort_choice(&self, sort: Sort);
    fn autoplay_next_episode(&self) -> bool;
    fn discovery_cancel(&self);
    fn parental_content_closed(&self);
    fn parental_allowed(&self, key: &Key) -> bool;
    fn parental_explicitly_blocked(&self, key: &Key) -> bool;
    fn parental_check(&self, key: Key) -> BoxFuture<bool>;
    fn reserve_viewing(&self, surface: usize, source: SourceId) -> bool;
    fn queued_progress(&self, query: &ListQuery) -> Option<BoxFuture<()>>;
    fn list(&self, query: ListQuery, await_progress: bool) -> BoxFuture<Result<ListPage, ()>>;
    fn vod_details(&self, key: Key) -> BoxFuture<Result<Details, DetailsFailure>>;
    fn vod_preview(
        &self,
        key: Key,
        cancel: iptv_import::CancelToken,
    ) -> BoxFuture<Result<Details, ()>>;
    fn vod_is_incarnation(&self, source: i64, incarnation: String) -> BoxFuture<Result<bool, ()>>;
    fn vod_retry_details(
        &self,
        key: Key,
        incarnation: String,
    ) -> BoxFuture<Result<Details, DetailsFailure>>;
    fn vod_play(
        &self,
        details: Details,
        key: Key,
        restart: bool,
    ) -> BoxFuture<Result<(Playing, PlaySource), VodMessage>>;
    fn refresh_playlist(&self, source: SourceId);
    /// Opens a trailer URL with the platform's browser or video app.
    /// Returns false when no handler on the device could take it.
    fn open_trailer(&self, url: String) -> BoxFuture<bool>;
}

type ParentalRequestFn = Rc<dyn Fn(Target, Box<dyn Fn() -> bool>, Box<dyn FnOnce()>)>;

/// Cross-feature callbacks wired by the composition root so [`VodStore`] never
/// depends on playback, parental, recordings, guide, or library screens directly.
#[derive(Clone)]
pub(crate) struct VodHooks {
    pub(crate) request_parental: ParentalRequestFn,
    pub(crate) block_parental: Rc<dyn Fn(Target, bool)>,
    pub(crate) enforce_parental: Rc<dyn Fn()>,
    pub(crate) vod_playing_none: Rc<dyn Fn() -> bool>,
    pub(crate) vod_playing_item_is: Rc<dyn Fn(&Key) -> bool>,
    pub(crate) vod_playing_key_is: Rc<dyn Fn(&Key) -> bool>,
    pub(crate) vod_playing_ended_is: Rc<dyn Fn(&Key) -> bool>,
    pub(crate) where_watched: Rc<dyn Fn(&Key) -> Watched>,
    pub(crate) play_vod: Rc<dyn Fn(Playing, PlaySource, bool)>,
    pub(crate) stop_playback: Rc<dyn Fn()>,
    pub(crate) open_sports: Rc<dyn Fn()>,
    pub(crate) sports_offered: Rc<dyn Fn() -> bool>,
    pub(crate) open_recordings: Rc<dyn Fn()>,
    pub(crate) open_add_playlist: Rc<dyn Fn()>,
    pub(crate) open_playlist_on_demand: Rc<dyn Fn(SourceId)>,
    pub(crate) source_vods: Rc<dyn Fn(Kind) -> Vec<SourceVod>>,
    pub(crate) navigation_offered: Rc<dyn Fn() -> (bool, bool)>,
}

impl Default for VodHooks {
    fn default() -> Self {
        Self {
            request_parental: Rc::new(|_, current, done| {
                if current() {
                    done();
                }
            }),
            block_parental: Rc::new(|_, _| {}),
            enforce_parental: Rc::new(|| {}),
            vod_playing_none: Rc::new(|| true),
            vod_playing_item_is: Rc::new(|_| false),
            vod_playing_key_is: Rc::new(|_| false),
            vod_playing_ended_is: Rc::new(|_| false),
            where_watched: Rc::new(|_| Watched::Elsewhere),
            play_vod: Rc::new(|_, _, _| {}),
            stop_playback: Rc::new(|| {}),
            open_sports: Rc::new(|| {}),
            sports_offered: Rc::new(|| false),
            open_recordings: Rc::new(|| {}),
            open_add_playlist: Rc::new(|| {}),
            open_playlist_on_demand: Rc::new(|_| {}),
            source_vods: Rc::new(|_| Vec::new()),
            navigation_offered: Rc::new(|| (true, false)),
        }
    }
}

#[derive(Default)]
struct ProgressRefresh {
    // Paging keeps the screen generation (and pending focus movement). Its
    // read still takes precedence over a background refresh.
    foreground_read: u64,
    // Details and PIN requests change the screen generation while the list
    // remains the same. A query change or another shelf starts a new list.
    list: u64,
    deferred: Option<u64>,
}

fn publish_list(screen: &mut Screen, generation: u64, list: ListPage, append: bool) {
    let ListPage { page, filters } = list;
    if let Some((sources, categories)) = filters {
        screen.publish_catalog(generation, page, sources, categories, append);
    } else if append {
        screen.publish(generation, page.cards, page.more, true);
    } else {
        screen.publish_window(generation, page);
    }
}

struct Deps {
    port: Rc<dyn VodPort>,
    tasks: Rc<dyn TaskPort>,
    hooks: VodHooks,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrailerOpen {
    Pending(u64),
    Failed(u64),
}

#[derive(Clone)]
struct EndedEpisode {
    key: Key,
    generation: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct VodStore {
    owner: Owner,
    screen: Signal<Screen>,
    deps: Stored<Rc<Deps>>,
    progress_refresh: Stored<ProgressRefresh>,
    episode_end_generation: Stored<u64>,
    trailer_open: Signal<Option<TrailerOpen>>,
}

impl VodStore {
    pub(crate) fn new(
        port: impl VodPort + 'static,
        tasks: impl TaskPort + 'static,
        hooks: VodHooks,
    ) -> Self {
        Self {
            owner: Owner::current(),
            screen: signal(Screen::default()),
            progress_refresh: stored(ProgressRefresh::default()),
            episode_end_generation: stored(0),
            trailer_open: signal(None),
            deps: stored(Rc::new(Deps {
                port: Rc::new(port),
                tasks: Rc::new(tasks),
                hooks,
            })),
        }
    }

    pub(crate) fn is_live(self) -> bool {
        self.owner.is_live()
    }

    /// Whether this store is still live and its current screen generation still
    /// accepts asynchronous replies for `generation`.
    fn accepts_reply(self, generation: u64) -> bool {
        self.is_live() && self.screen.with_untracked(|s| s.accepts_reply(generation))
    }

    fn deps(self) -> Option<Rc<Deps>> {
        self.deps.try_with(|d| Rc::clone(d))
    }

    fn edit<R>(self, f: impl FnOnce(&mut Screen) -> R) -> R {
        let mut result = None;
        self.screen.update(|s| result = Some(f(s)));
        result.unwrap()
    }

    // --- Tracked view projections ---

    pub(crate) fn is_open(self) -> bool {
        self.screen.with(|s| s.open)
    }

    pub(crate) fn chrome(self) -> VodChrome {
        self.screen.with(|s| {
            let error = s.error.as_deref().and_then(VodMessage::from_tag);
            let trailer_notice = (s.open
                && s.details.is_some()
                && self.trailer_open.get() == Some(TrailerOpen::Failed(s.generation)))
            .then_some(VodMessage::TrailerUnavailable);
            let notice =
                trailer_notice.or_else(|| s.notice.as_deref().and_then(VodMessage::from_tag));
            let status = if let Some(msg) = trailer_notice {
                VodStatusFact::Notice(msg)
            } else if let Some(msg) = error {
                VodStatusFact::Error(msg)
            } else if s.busy {
                VodStatusFact::Loading
            } else if let Some(msg) = notice {
                VodStatusFact::Notice(msg)
            } else {
                VodStatusFact::Idle
            };
            VodChrome {
                in_browser: !s.is_shelf() && s.details.is_none(),
                has_details: s.details.is_some(),
                is_shelf: s.is_shelf(),
                shelf: s.shelf,
                kind: s.query.kind,
                sort: s.query.sort,
                control: s.control,
                busy: s.busy,
                one_pane: s.one_pane(),
                shows_navigation: s.shows_navigation(),
                shows_categories: s.shows_categories(),
                destination: s.destination,
                destinations: s.destinations().to_vec(),
                can_retry: s.retry.is_some() && !s.busy,
                error,
                notice,
                status,
                show_empty: s.cards.is_empty() && !s.busy && s.error.is_none(),
                empty_state: s.empty_state(),
                empty_action: s.empty_action(),
            }
        })
    }

    pub(crate) fn catalog(self) -> VodCatalogView {
        self.screen.with(|s| {
            let source_name = s
                .query
                .source
                .and_then(|id| s.sources.iter().find(|src| src.id == id))
                .map(|src| src.name.clone());
            let chosen_category_index = if s.query.continue_watching {
                0
            } else {
                s.query
                    .category
                    .as_ref()
                    .and_then(|key| {
                        s.categories
                            .iter()
                            .position(|c| (c.source, c.id.clone()) == *key)
                    })
                    .map_or(1, |at| at + 2)
            };
            let active_category_name = s.query.category.as_ref().and_then(|(source, id)| {
                s.categories
                    .iter()
                    .find(|c| c.source == *source && c.id == *id)
                    .map(|c| c.name.clone())
            });
            VodCatalogView {
                cards_len: s.cards.len(),
                columns: s.columns.max(1),
                has_more: s.has_more,
                has_previous: s.has_previous(),
                focused_key: s.focused.clone(),
                focused_index: s.focused_index(),
                search_visible: s.search_open || !s.query.text.is_empty(),
                search_focused: s.control == Control::Search && s.search_open,
                search_text: s.query.text.clone(),
                source_name,
                category_count: s.categories.len() + 2,
                chosen_category_index,
                active_category_name,
                continue_watching: s.query.continue_watching,
            }
        })
    }

    pub(crate) fn hero(self) -> VodHeroView {
        self.screen.with(|s| {
            let card = if let Some(details) = &s.details {
                Some(details.item.clone())
            } else if let Some(preview) = &s.preview
                && s.focused.as_ref() == Some(&preview.item.key)
            {
                Some(preview.item.clone())
            } else {
                s.focused
                    .as_ref()
                    .and_then(|key| s.cards.iter().find(|c| &c.key == key))
                    .cloned()
            };
            let metadata = s.details.as_ref().or_else(|| {
                s.preview
                    .as_ref()
                    .filter(|d| s.focused.as_ref() == Some(&d.item.key))
            });
            VodHeroView {
                card,
                seasons_count: metadata
                    .filter(|d| d.item.key.kind == Kind::Series)
                    .map(|d| d.seasons().len()),
                backdrop: metadata.and_then(|d| Some((d.item.key.clone(), d.backdrop.clone()?))),
            }
        })
    }

    pub(crate) fn details(self) -> VodDetailsView {
        let deps = self.deps();
        self.screen.with(|s| {
            let is_series = s
                .details
                .as_ref()
                .is_some_and(|d| d.item.key.kind == Kind::Series);
            let episodes_empty = s.details.as_ref().is_some_and(|d| d.episodes.is_empty());
            let season_episodes_len = s
                .details
                .as_ref()
                .map(|d| {
                    d.episodes
                        .iter()
                        .filter(|e| Some(e.season) == s.season)
                        .count()
                })
                .unwrap_or(0);
            let chosen_episode_index = s.details.as_ref().and_then(|d| {
                d.episodes
                    .iter()
                    .filter(|e| Some(e.season) == s.season)
                    .position(|e| Some(&e.key) == s.episode.as_ref())
            });
            let has_next_episode = s.details.as_ref().is_some_and(|d| {
                s.episode
                    .as_ref()
                    .is_some_and(|key| d.next_episode(key).is_some())
            });
            let is_blocked = deps.as_ref().is_some_and(|deps| {
                s.details
                    .as_ref()
                    .is_some_and(|d| deps.port.parental_explicitly_blocked(&d.item.key))
            });
            VodDetailsView {
                is_series,
                episodes_empty,
                season: s.season.unwrap_or(1),
                season_episodes_len,
                chosen_episode_index,
                selected_episode: s.episode.clone(),
                resumes: s.resumes(),
                has_next_episode,
                is_blocked,
                has_trailer: s.trailer_url().is_some(),
            }
        })
    }

    pub(crate) fn card_at(self, index: usize) -> Option<Card> {
        self.screen.with(|s| s.cards.get(index).cloned())
    }

    pub(crate) fn episode_at(self, index: usize) -> Option<EpisodeRow> {
        self.screen.with(|s| {
            let details = s.details.as_ref()?;
            let episode = details
                .episodes
                .iter()
                .filter(|e| Some(e.season) == s.season)
                .nth(index)?;
            Some(EpisodeRow {
                series: details.item.key.clone(),
                incarnation: details.incarnation.clone(),
                episode: episode.clone(),
            })
        })
    }

    pub(crate) fn category_at(self, index: usize) -> Option<Category> {
        self.screen.with(|s| {
            index
                .checked_sub(2)
                .and_then(|i| s.categories.get(i))
                .cloned()
        })
    }

    pub(crate) fn is_category_selected(self, index: usize) -> bool {
        self.screen.with(|s| match index {
            0 => s.query.continue_watching,
            1 => !s.query.continue_watching && s.query.category.is_none(),
            _ => index
                .checked_sub(2)
                .and_then(|i| s.categories.get(i))
                .is_some_and(|c| s.query.category.as_ref() == Some(&(c.source, c.id.clone()))),
        })
    }

    pub(crate) fn focused_index_untracked(self) -> Option<usize> {
        self.screen.with_untracked(|s| s.focused_index())
    }

    // --- Cross-store queries/mutations used by root coordinators ---

    pub(crate) fn returns_to(self, key: &Key) -> bool {
        self.is_live() && self.screen.with(|s| s.returns_to(key))
    }

    pub(crate) fn returns_to_untracked(self, key: &Key) -> bool {
        self.is_live() && self.screen.with_untracked(|s| s.returns_to(key))
    }

    pub(crate) fn details_item_is(self, series: &Key) -> bool {
        self.is_live()
            && self
                .screen
                .with_untracked(|s| s.details.as_ref().is_some_and(|d| &d.item.key == series))
    }

    pub(crate) fn return_from_player(self, details: Details, played: &Key, saved: bool) {
        if !self.is_live() {
            return;
        }
        self.screen
            .update(|s| s.return_from_player(details, played, saved));
    }

    pub(crate) fn mark_watched(self, details: &mut Details, key: &Key, saved: bool) {
        if !self.is_live() {
            return;
        }
        self.screen.update(|s| s.watched(details, key, saved));
    }

    pub(crate) fn enforce_parental(self, allowed: impl Fn(&Key) -> bool) {
        if !self.is_live() {
            return;
        }
        let denied = self.screen.with_untracked(|s| {
            s.cards
                .iter()
                .filter(|c| c.plot.is_some() || c.poster.is_some())
                .map(|c| &c.key)
                .chain(s.preview.iter().map(|d| &d.item.key))
                .filter(|key| !allowed(key))
                .cloned()
                .collect::<Vec<_>>()
        });
        if !denied.is_empty() {
            self.screen.update(|s| s.redact_metadata(&denied));
        }
        let blocked_details = self.screen.with_untracked(|s| {
            s.details
                .as_ref()
                .and_then(|d| (!allowed(&d.item.key)).then(|| d.item.key.clone()))
        });
        let Some(key) = blocked_details else {
            return;
        };
        match self.edit(|s| s.close_blocked_details(&key)) {
            Some(BackOutcome::Reload { through }) => self.load(false, Some(through)),
            Some(BackOutcome::Stay) => {
                if let Some(deps) = self.deps() {
                    self.spawn_deferred_refresh(deps);
                }
            }
            Some(BackOutcome::Closed) | None => {}
        }
    }

    // --- Reactive browser effects (empty state, navigation, preview) ---

    pub(crate) fn bind_browser_effects(self) {
        let Some(deps) = self.deps() else {
            return;
        };
        // 1. Empty-state VodState tracker.
        let kind = computed(move || self.screen.with(|s| s.query.kind));
        let source_vods = Rc::clone(&deps.hooks.source_vods);
        let state = computed(move || VodState::of(&source_vods(kind.get())));
        let first = Cell::new(true);
        effect(move || {
            let state = state.get();
            let Some(untitled) = self.screen.with_untracked(|s| {
                (s.library != state).then(|| s.cards.is_empty() && s.details.is_none())
            }) else {
                first.set(false);
                return;
            };
            self.screen.update(|s| s.set_library(state));
            if untitled && !first.replace(false) {
                self.reload(false);
            }
        });

        // 2. Offered navigation destinations.
        let nav_offered = Rc::clone(&deps.hooks.navigation_offered);
        let sports_offered = Rc::clone(&deps.hooks.sports_offered);
        let offered = computed(move || (nav_offered(), sports_offered()));
        effect(move || {
            let ((catalogs, recordings), sports) = offered.get();
            self.screen.update(|screen| {
                screen.set_navigation(catalogs, recordings);
                screen.set_sports_navigation(sports);
            });
        });

        // 3. Debounced focused-card preview fetch (only while browser is open without details).
        let preview = computed(move || {
            self.screen.with(|s| {
                (s.open && s.details.is_none())
                    .then(|| s.focused.clone().map(|key| (key, s.generation)))
                    .flatten()
            })
        });
        effect(move || {
            let Some((key, generation)) = preview.get() else {
                return;
            };
            let Some(deps) = self.deps() else {
                return;
            };
            let cancel = iptv_import::CancelToken::new();
            let on_drop = cancel.clone();
            cleanup(move || on_drop.cancel());
            let tasks = Rc::clone(&deps.tasks);
            tasks.spawn(Box::pin(async move {
                timer(std::time::Duration::from_millis(250)).await;
                if !self.is_live()
                    || cancel.is_canceled()
                    || !self.screen.with_untracked(|s| {
                        s.open
                            && s.details.is_none()
                            && s.generation == generation
                            && s.focused.as_ref() == Some(&key)
                    })
                {
                    return;
                }
                if let Ok(details) = deps.port.vod_preview(key, cancel.clone()).await
                    && self.is_live()
                    && !cancel.is_canceled()
                    && deps.port.parental_allowed(&details.item.key)
                {
                    self.screen.update(|s| {
                        s.publish_preview(generation, details);
                    });
                }
            }));
        });
    }

    // --- Commands ---

    pub(crate) fn set_compact(self, compact: bool) {
        if self.is_live() {
            self.screen.update(|s| s.set_compact(compact));
        }
    }

    pub(crate) fn set_columns(self, columns: usize) {
        if self.is_live() && self.screen.with_untracked(|s| s.columns != columns) {
            self.screen.update(|s| s.columns = columns);
        }
    }

    pub(crate) fn set_control(self, control: Control) {
        if self.is_live() {
            self.screen.update(|s| s.control = control);
        }
    }

    pub(crate) fn activate_control(self, control: Control) {
        if !self.is_live() {
            return;
        }
        self.screen.update(|s| s.control = control);
        self.activate();
    }

    pub(crate) fn open_categories(self) {
        if self.is_live() {
            self.screen.update(|s| s.open_categories());
        }
    }

    pub(crate) fn choose_category_group(self, group: CatalogGroup) {
        if !self.is_live() {
            return;
        }
        self.screen.update(|s| s.choose_catalog_group(group));
        self.reload(false);
    }

    pub(crate) fn set_search_text(self, text: &str) {
        if !self.is_live() {
            return;
        }
        self.screen.update(|s| s.query.text = text.into());
        self.reload(false);
    }

    pub(crate) fn close_search(self) {
        if self.is_live() {
            self.screen.update(|s| s.close_search());
        }
    }

    pub(crate) fn cycle_season(self, step: isize) {
        if self.is_live() {
            self.screen.update(|s| s.cycle_season(step));
        }
    }

    pub(crate) fn select_and_play_episode(self, row: &EpisodeRow) {
        if !self.is_live() {
            return;
        }
        let key = &row.episode.key;
        if self.edit(|s| {
            s.details
                .as_ref()
                .is_some_and(|d| d.item.key == row.series && d.incarnation == row.incarnation)
                && s.select_episode(key.clone())
        }) {
            self.play_key(key.clone(), false);
        }
    }

    pub(crate) fn open(self, kind: Kind) {
        let Some(deps) = self.deps() else {
            return;
        };
        if !self.is_live() {
            return;
        }
        let sort = deps.port.sort_choice();
        self.screen.update(|s| {
            s.begin_sorted(kind, sort);
        });
        self.reload(false);
    }

    pub(crate) fn open_shelf(self, shelf: Shelf) {
        if !self.is_live() {
            return;
        }
        self.screen.update(|s| {
            s.begin_shelf(shelf);
        });
        self.reload(false);
    }

    pub(crate) fn close(self) {
        let Some(deps) = self.deps() else {
            return;
        };
        if (deps.hooks.vod_playing_none)() {
            deps.port.parental_content_closed();
        }
        deps.port.discovery_cancel();
        self.screen.update(Screen::close);
    }

    pub(crate) fn back(self) -> bool {
        let Some(deps) = self.deps() else {
            return true;
        };
        if (deps.hooks.vod_playing_none)() {
            deps.port.parental_content_closed();
        }
        let outcome = self.edit(Screen::back);
        (deps.hooks.enforce_parental)();
        match outcome {
            BackOutcome::Closed => deps.port.discovery_cancel(),
            BackOutcome::Reload { through } => self.load(false, Some(through)),
            BackOutcome::Stay => self.spawn_deferred_refresh(deps),
        }
        true
    }

    pub(crate) fn cycle_sort(self) {
        let Some(deps) = self.deps() else {
            return;
        };
        let sort = self.edit(|s| {
            s.cycle_sort();
            s.query.sort
        });
        self.reload(false);
        deps.port.set_sort_choice(sort);
    }

    pub(crate) fn cycle_source(self) {
        self.screen.update(Screen::cycle_source);
        self.reload(false);
    }

    pub(crate) fn cycle_category(self) {
        self.screen.update(Screen::cycle_category);
        self.reload(false);
    }

    pub(crate) fn choose_destination(self, destination: Destination) {
        self.screen.update(|s| s.destination = destination);
        self.activate_navigation();
    }

    pub(crate) fn activate_navigation(self) {
        let Some(deps) = self.deps() else {
            return;
        };
        match self.screen.with_untracked(|s| s.destination) {
            Destination::Live => self.close(),
            Destination::Sports => {
                if (deps.hooks.sports_offered)() {
                    self.close();
                    (deps.hooks.open_sports)();
                }
            }
            Destination::Movies | Destination::Shows => {
                let kind = if self
                    .screen
                    .with_untracked(|s| s.destination == Destination::Shows)
                {
                    Kind::Series
                } else {
                    Kind::Movie
                };
                if self.screen.with_untracked(|s| s.query.kind == kind) {
                    self.screen.update(|s| s.open_categories());
                } else {
                    self.open(kind);
                }
            }
            Destination::Recordings => {
                self.close();
                (deps.hooks.open_recordings)();
            }
        }
    }

    pub(crate) fn run_empty_action(self) {
        let Some(deps) = self.deps() else {
            return;
        };
        let Some(action) = self.screen.with_untracked(|s| s.empty_action()) else {
            return;
        };
        match action {
            EmptyAction::AddPlaylist => {
                self.close();
                (deps.hooks.open_add_playlist)();
            }
            EmptyAction::PlaylistSettings(id) => {
                self.close();
                (deps.hooks.open_playlist_on_demand)(SourceId(id));
            }
            EmptyAction::Retry(id) | EmptyAction::Refresh(id) => {
                deps.port.refresh_playlist(SourceId(id));
            }
        }
    }

    pub(crate) fn reload(self, append: bool) {
        self.load(append, None);
    }

    pub(crate) fn load_more_if_idle(self) {
        if !self.screen.with_untracked(|s| s.busy) {
            self.reload(true);
        }
    }

    pub(crate) fn load_previous_if_idle(self) {
        if !self.screen.with_untracked(|s| s.busy) {
            self.load_previous(false);
        }
    }

    fn begin_list_read(self, replace: bool) -> u64 {
        self.progress_refresh.with(|progress| {
            if replace {
                progress.list = progress.list.wrapping_add(1);
                progress.deferred = None;
            }
            progress.foreground_read = progress.foreground_read.wrapping_add(1);
            progress.list
        })
    }

    async fn refresh_progress(self, list: u64, port: &dyn VodPort) {
        while self.is_live() {
            let (current, revision) = self
                .progress_refresh
                .with(|state| (state.list, state.foreground_read));
            if current != list {
                return;
            }
            let read = self.screen.with_untracked(|s| {
                if !s.open {
                    return None;
                }
                if s.busy || s.details.is_some() {
                    self.progress_refresh
                        .with(|state| state.deferred = Some(list));
                    return None;
                }
                let request = if let Some(shelf) = s.shelf {
                    ListQuery::DiscoveryWindow {
                        shelf,
                        anchor: s.focused.clone(),
                        start: s.start,
                        loaded: s.end.saturating_sub(s.start),
                    }
                } else {
                    ListQuery::Catalog {
                        query: s.query.clone(),
                        offset: 0,
                        at_least: s.end,
                    }
                };
                Some((request, s.generation, s.focused.clone()))
            });
            let Some((request, generation, focus)) = read else {
                return;
            };
            let result = port.list(request, true).await;
            if !self.is_live() {
                return;
            }
            if self.progress_refresh.with(|state| state.foreground_read) != revision
                || self.screen.with_untracked(|s| s.generation != generation)
            {
                continue;
            }
            if let Ok(page) = result {
                if self.screen.with_untracked(|s| {
                    s.focused != focus
                        && s.focused
                            .as_ref()
                            .is_some_and(|key| !page.page.cards.iter().any(|card| &card.key == key))
                }) {
                    continue;
                }
                self.screen.update(|s| {
                    if s.accepts_reply(generation) && !s.busy {
                        publish_list(s, generation, page, false);
                    }
                });
            }
            return;
        }
    }

    fn spawn_deferred_refresh(self, deps: Rc<Deps>) {
        let list = self.progress_refresh.with(|state| state.deferred);
        if let Some(list) = list {
            let tasks = Rc::clone(&deps.tasks);
            tasks.spawn(Box::pin(async move {
                if self.is_live() {
                    self.refresh_if_deferred(list, &*deps.port).await;
                }
            }));
        }
    }

    async fn refresh_if_deferred(self, list: u64, port: &dyn VodPort) {
        if self.progress_refresh.with(|state| {
            if state.deferred == Some(list) {
                state.deferred = None;
                true
            } else {
                false
            }
        }) {
            self.refresh_progress(list, port).await;
        }
    }

    fn load(self, append: bool, keep: Option<u32>) {
        let Some(deps) = self.deps() else {
            return;
        };
        let list = self.begin_list_read(!append);
        let (query, shelf, generation, offset, anchor, through) = self.edit(|s| {
            let through = match keep {
                Some(end) if !append && !s.is_shelf() => end,
                _ => 0,
            };
            let offset = if append {
                s.begin_more()
            } else {
                s.reload();
                0
            };
            let anchor = if append {
                None
            } else {
                s.shelf.and(s.focused.clone())
            };
            (
                s.query.clone(),
                s.shelf,
                s.generation,
                offset,
                anchor,
                through,
            )
        });
        let tasks = Rc::clone(&deps.tasks);
        tasks.spawn(Box::pin(async move {
            if !self.accepts_reply(generation) {
                return;
            }
            let request = match (shelf, anchor) {
                (Some(shelf), Some(key)) => ListQuery::Around { shelf, key },
                (Some(shelf), None) => {
                    ListQuery::Discovery(DiscoveryQuery::after(shelf, offset as usize))
                }
                (None, _) => ListQuery::Catalog {
                    query,
                    offset,
                    at_least: through,
                },
            };
            let mut queued = if append {
                None
            } else {
                deps.port.queued_progress(&request)
            };
            let mut result = deps.port.list(request.clone(), queued.is_none()).await;
            if result.is_err() && queued.take().is_some() && self.accepts_reply(generation) {
                result = deps.port.list(request, true).await;
            }
            if !self.is_live() {
                return;
            }
            self.screen.update(|s| {
                if !s.accepts_reply(generation) {
                    return;
                }
                match result {
                    Ok(list) => publish_list(s, generation, list, append),
                    Err(()) => s.fail(
                        VodMessage::LoadFailed.tag(),
                        if append {
                            Operation::More { offset }
                        } else if through > 0 {
                            Operation::Through { through }
                        } else {
                            Operation::List
                        },
                    ),
                }
            });
            if let Some(queued) = queued {
                queued.await;
                self.refresh_progress(list, &*deps.port).await;
            } else if append {
                self.refresh_if_deferred(list, &*deps.port).await;
            }
        }));
    }

    fn load_previous(self, step_up: bool) {
        let Some(deps) = self.deps() else {
            return;
        };
        let Some((query, start, generation)) = self.edit(|s| {
            let start = s.start;
            s.begin_previous().map(|query| (query, start, s.generation))
        }) else {
            return;
        };
        let list = self.begin_list_read(false);
        let tasks = Rc::clone(&deps.tasks);
        tasks.spawn(Box::pin(async move {
            if !self.is_live()
                || !self
                    .screen
                    .with_untracked(|s| s.accepts_reply(generation) && s.start == start)
            {
                return;
            }
            let result = deps.port.list(ListQuery::Discovery(query), true).await;
            if !self.is_live() {
                return;
            }
            self.screen.update(|s| {
                if !s.accepts_reply(generation) {
                    return;
                }
                match result {
                    Ok(list) => s.finish_previous(generation, start, list.page, step_up),
                    Err(()) => s.fail(
                        VodMessage::LoadFailed.tag(),
                        Operation::Previous { start, step_up },
                    ),
                }
            });
            self.refresh_if_deferred(list, &*deps.port).await;
        }));
    }

    pub(crate) fn retry(self) {
        if !self.is_live() {
            return;
        }
        let Some(operation) = self.screen.with_untracked(|s| s.retry_operation()) else {
            return;
        };
        match operation {
            Operation::List => self.reload(false),
            Operation::Through { through } => self.load(false, Some(through)),
            Operation::More { .. } => self.reload(true),
            Operation::Previous { step_up, .. } => self.load_previous(step_up),
            Operation::Details { key, incarnation } => self.request_details(key, Some(incarnation)),
            Operation::Play {
                item,
                key,
                restart,
                incarnation,
            } => self.retry_play(item, key, restart, incarnation),
        }
    }

    fn retry_play(self, item: Key, key: Key, restart: bool, incarnation: String) {
        let Some(deps) = self.deps() else {
            return;
        };
        let generation = self.screen.with_untracked(|s| s.generation);
        let target = Target::vod(&item);
        let current = Box::new(move || self.accepts_reply(generation));
        (deps.hooks.request_parental)(
            target,
            current,
            Box::new(move || {
                if !self.accepts_reply(generation) {
                    return;
                }
                let Some(deps) = self.deps() else {
                    return;
                };
                let generation = self.edit(|s| s.begin_operation());
                let tasks = Rc::clone(&deps.tasks);
                tasks.spawn(Box::pin(async move {
                    let Some(result) = self
                        .retry_owned_details(
                            &*deps.port,
                            generation,
                            item.clone(),
                            incarnation.clone(),
                            VodMessage::PlaybackUnavailable,
                        )
                        .await
                    else {
                        return;
                    };
                    if !self.is_live() {
                        return;
                    }
                    let ready = self.edit(|s| {
                        if !s.finish_operation(generation) {
                            return false;
                        }
                        match result {
                            Ok(details) => s.accept_retried_details(
                                details,
                                &item,
                                &key,
                                &incarnation,
                                VodMessage::PlaybackUnavailable.tag(),
                            ),
                            Err((message, recovery)) => {
                                match recovery {
                                    DetailsRecovery::Retry(incarnation) => s.fail(
                                        message.tag(),
                                        Operation::Play {
                                            item: item.clone(),
                                            key: key.clone(),
                                            restart,
                                            incarnation,
                                        },
                                    ),
                                    DetailsRecovery::PlaylistChanged => s.reject_replaced_playlist(
                                        generation,
                                        VodMessage::PlaybackUnavailable.tag(),
                                    ),
                                    DetailsRecovery::SelectAgain => {
                                        s.fail_without_retry(message.tag())
                                    }
                                }
                                false
                            }
                        }
                    });
                    if ready {
                        self.play_key(key, restart);
                    }
                }));
            }),
        );
    }

    /// The preflight only avoids unnecessary work. The runtime verifies the
    /// same incarnation in the credential snapshot before contacting the provider.
    async fn retry_owned_details(
        self,
        port: &dyn VodPort,
        generation: u64,
        key: Key,
        incarnation: String,
        unavailable: VodMessage,
    ) -> Option<Result<Details, DetailsFailure>> {
        let current = port
            .vod_is_incarnation(key.source, incarnation.clone())
            .await;
        if !self.accepts_reply(generation) {
            return None;
        }
        Some(match current {
            Ok(true) => port.vod_retry_details(key, incarnation).await,
            Ok(false) => Err((unavailable, DetailsRecovery::PlaylistChanged)),
            Err(()) => Err((unavailable, DetailsRecovery::Retry(incarnation))),
        })
    }

    pub(crate) fn select(self, key: Key) {
        self.request_details(key, None);
    }

    fn request_details(self, key: Key, expected: Option<String>) {
        let Some(deps) = self.deps() else {
            return;
        };
        if expected.is_none() && !(deps.hooks.vod_playing_item_is)(&key) {
            deps.port.parental_content_closed();
        }
        let generation = self.screen.with_untracked(|s| s.generation);
        let target = Target::vod(&key);
        let current = Box::new(move || self.accepts_reply(generation));
        (deps.hooks.request_parental)(
            target,
            current,
            Box::new(move || {
                if self.accepts_reply(generation) {
                    self.select_authorized(key, expected);
                }
            }),
        );
    }

    fn select_authorized(self, key: Key, expected: Option<String>) {
        let Some(deps) = self.deps() else {
            return;
        };
        let list = self.progress_refresh.with(|state| state.list);
        let generation = self.edit(|s| s.begin_details(key.clone()));
        let tasks = Rc::clone(&deps.tasks);
        tasks.spawn(Box::pin(async move {
            let result = if let Some(incarnation) = expected {
                let Some(result) = self
                    .retry_owned_details(
                        &*deps.port,
                        generation,
                        key.clone(),
                        incarnation,
                        VodMessage::DetailsUnavailable,
                    )
                    .await
                else {
                    return;
                };
                result
            } else {
                deps.port.vod_details(key.clone()).await
            };
            if !self.is_live() {
                return;
            }
            let failed = result.is_err();
            self.screen.update(|s| {
                if !s.finish_operation(generation) {
                    return;
                }
                match result {
                    Ok(details) => s.show_details(details),
                    Err((message, recovery)) => match recovery {
                        DetailsRecovery::Retry(incarnation) => {
                            s.fail(message.tag(), Operation::Details { key, incarnation });
                        }
                        DetailsRecovery::PlaylistChanged => {
                            s.reject_replaced_playlist(generation, message.tag());
                        }
                        DetailsRecovery::SelectAgain => s.fail_without_retry(message.tag()),
                    },
                }
            });
            if failed {
                self.refresh_if_deferred(list, &*deps.port).await;
            }
        }));
    }

    pub(crate) fn play(self, restart: bool) {
        let target = self.screen.with_untracked(|s| {
            let d = s.details.as_ref()?;
            if d.item.key.kind == Kind::Movie {
                Some(d.item.key.clone())
            } else {
                s.episode.clone()
            }
        });
        if let Some(key) = target {
            self.play_key(key, restart);
        }
    }

    fn play_key(self, key: Key, restart: bool) {
        let Some(deps) = self.deps() else {
            return;
        };
        let Some((item, incarnation)) = self.screen.with_untracked(|s| {
            s.details
                .as_ref()
                .filter(|_| s.open)
                .map(|d| (d.item.key.clone(), d.incarnation.clone()))
        }) else {
            return;
        };
        let generation = self.edit(Screen::supersede_operation);
        let parent = (key.kind == Kind::Episode).then(|| Target::vod(&item));
        let key_target = Target::vod(&key);
        // Keep the actual episode, including a Next choice, through both PINs.
        // A refresh can reorder the list or move focus without changing it.
        let selected = key.clone();
        let current = move || {
            self.is_live()
                && self.screen.with_untracked(|s| {
                    s.accepts_reply(generation)
                        && s.details.as_ref().is_some_and(|details| {
                            details.item.key == item
                                && details.incarnation == incarnation
                                && (selected == item
                                    || details.episodes.iter().any(|e| e.key == selected))
                        })
                })
        };
        let parent_current = current.clone();
        let request = Rc::clone(&deps.hooks.request_parental);
        let run = move || {
            if !current() {
                return;
            }
            request(
                key_target,
                Box::new(current.clone()),
                Box::new(move || {
                    if current()
                        && let Some(details) = self.screen.with_untracked(|s| s.details.clone())
                    {
                        self.play_authorized(details, key, restart, true, None);
                    }
                }),
            );
        };
        if let Some(parent) = parent {
            (deps.hooks.request_parental)(parent, Box::new(parent_current), Box::new(run));
        } else {
            run();
        }
    }

    fn play_authorized(
        self,
        details: Details,
        key: Key,
        restart: bool,
        full_screen: bool,
        after: Option<EndedEpisode>,
    ) {
        let Some(deps) = self.deps() else {
            return;
        };
        let generation = self.edit(|s| s.begin_operation());
        let failed = Operation::Play {
            item: details.item.key.clone(),
            key: key.clone(),
            restart,
            incarnation: details.incarnation.clone(),
        };
        let series = details.item.key.clone();
        let tasks = Rc::clone(&deps.tasks);
        tasks.spawn(Box::pin(async move {
            let result = deps.port.vod_play(details, key, restart).await;
            let not_played = {
                let after = after.clone();
                let deps = Rc::clone(&deps);
                move || {
                    if let Some(ended) = &after
                        && self.owns_episode_end(ended, &deps.hooks)
                    {
                        (deps.hooks.stop_playback)();
                    }
                }
            };
            if !self.is_live() {
                return;
            }
            if self.screen.with_untracked(|s| s.generation != generation) {
                not_played();
                return;
            }
            self.screen.update(|s| s.busy = false);
            if let Some(ended) = &after {
                let held = self.owns_episode_end(ended, &deps.hooks);
                let there = matches!(
                    ((deps.hooks.where_watched)(&series), full_screen),
                    (Watched::FullScreen, true) | (Watched::Details, false)
                );
                if !held || !there {
                    not_played();
                    return;
                }
            }
            match result {
                Ok((playing, source)) => {
                    if !deps.port.reserve_viewing(0, SourceId(playing.key.source)) {
                        self.screen.update(|s| {
                            s.fail(VodMessage::CapacityFull.tag(), failed);
                        });
                        not_played();
                        return;
                    }
                    (deps.hooks.play_vod)(playing, source, full_screen);
                    if full_screen {
                        deps.port.discovery_cancel();
                        self.screen.update(|s| s.hand_to_player());
                    }
                }
                Err(message) => {
                    self.screen.update(|s| {
                        s.fail(message.tag(), failed);
                    });
                    not_played();
                }
            }
        }));
    }

    fn owns_episode_end(self, ended: &EndedEpisode, hooks: &VodHooks) -> bool {
        self.episode_end_generation
            .with(|generation| *generation == ended.generation)
            && (hooks.vod_playing_ended_is)(&ended.key)
    }

    pub(crate) fn on_episode_ended(
        self,
        ended: Key,
        mut details: Details,
        next_key: Key,
        next_season: u32,
    ) {
        let Some(deps) = self.deps() else {
            return;
        };
        if !(deps.hooks.vod_playing_key_is)(&ended) {
            return;
        }
        // Reaching EOF again after a seek can keep both the key and the
        // native source. Each EOF still owns only its own continuation.
        let generation = self.episode_end_generation.with(|generation| {
            *generation = generation.wrapping_add(1);
            *generation
        });
        self.mark_watched(&mut details, &ended, true);
        let autoplay = deps.port.autoplay_next_episode();
        match (deps.hooks.where_watched)(&details.item.key) {
            Watched::FullScreen | Watched::Details if autoplay => self.autoplay_next(
                EndedEpisode {
                    key: ended,
                    generation,
                },
                details,
                next_key,
                next_season,
            ),
            watched => self.wait_for_next(watched, details, &ended, next_key, next_season),
        }
    }

    fn wait_for_next(self, watched: Watched, details: Details, ended: &Key, key: Key, season: u32) {
        let Some(deps) = self.deps() else {
            return;
        };
        match watched {
            Watched::FullScreen => self.screen.update(|s| {
                s.reopen_for_next_episode(details, key, season, VodMessage::ReadyForNext.tag());
            }),
            Watched::Details => {
                (deps.hooks.stop_playback)();
                self.screen.update(|s| {
                    s.select_next_episode(
                        &details,
                        ended,
                        key,
                        Some(VodMessage::ReadyForNext.tag()),
                    );
                });
            }
            Watched::Elsewhere => (deps.hooks.stop_playback)(),
        }
    }

    fn autoplay_next(self, ended: EndedEpisode, details: Details, key: Key, season: u32) {
        let Some(deps) = self.deps() else {
            return;
        };
        let series = details.item.key.clone();
        let generation = self.screen.with_untracked(|s| s.generation);
        let tasks = Rc::clone(&deps.tasks);
        tasks.spawn(Box::pin(async move {
            let series_allowed = deps.port.parental_check(series.clone()).await;
            let next_allowed = series_allowed && deps.port.parental_check(key.clone()).await;
            // Seeking back into the same episode cancels automatic advance.
            if !self.is_live() || !self.owns_episode_end(&ended, &deps.hooks) {
                return;
            }
            let generation_current = self.screen.with_untracked(|s| s.generation) == generation;
            if !series_allowed || !generation_current {
                (deps.hooks.stop_playback)();
                return;
            }
            match (deps.hooks.where_watched)(&series) {
                Watched::FullScreen if next_allowed => {
                    self.play_authorized(details, key, false, true, Some(ended))
                }
                Watched::Details if next_allowed => {
                    let current = self.edit(|s| {
                        if s.select_next_episode(&details, &ended.key, key.clone(), None) {
                            s.details.clone()
                        } else {
                            None
                        }
                    });
                    if let Some(current) = current {
                        self.play_authorized(current, key, false, false, Some(ended));
                    } else {
                        (deps.hooks.stop_playback)();
                    }
                }
                watched => self.wait_for_next(watched, details, &ended.key, key, season),
            }
        }));
    }

    pub(crate) fn next_episode(self) {
        let target = self.screen.with_untracked(|s| {
            s.details.as_ref().and_then(|d| {
                s.episode
                    .as_ref()
                    .and_then(|key| d.next_episode(key))
                    .map(|e| e.key.clone())
            })
        });
        if let Some(key) = target {
            self.play_key(key, false);
        }
    }

    pub(crate) fn toggle_block(self) {
        let Some(deps) = self.deps() else {
            return;
        };
        if let Some(key) = self
            .screen
            .with_untracked(|s| s.details.as_ref().map(|d| d.item.key.clone()))
        {
            let blocked = !deps.port.parental_explicitly_blocked(&key);
            let target = Target::vod(&key);
            (deps.hooks.block_parental)(target, blocked);
        }
    }

    /// Opens the provider trailer link with the platform's browser or video
    /// app. The details page and its focus stay untouched, so returning from
    /// the trailer lands back on the Trailer control; a handler that refuses
    /// the link reports a notice instead.
    fn open_trailer(self) {
        let Some(deps) = self.deps() else {
            return;
        };
        let Some((url, generation, key)) = self.screen.with_untracked(|s| {
            if !s.open {
                return None;
            }
            let key = &s.details.as_ref()?.item.key;
            s.trailer_url().map(|url| (url, s.generation, key.clone()))
        }) else {
            return;
        };
        let pending = TrailerOpen::Pending(generation);
        if self.trailer_open.get_untracked() == Some(pending) {
            return;
        }
        if !deps.port.parental_allowed(&key) {
            (deps.hooks.enforce_parental)();
            return;
        }
        self.trailer_open.set(Some(pending));
        let opened = deps.port.open_trailer(url);
        deps.tasks.spawn(Box::pin(async move {
            let opened = opened.await;
            if self.accepts_reply(generation) {
                self.trailer_open
                    .set((!opened).then_some(TrailerOpen::Failed(generation)));
            }
        }));
    }

    fn activate(self) {
        let control = self.screen.with_untracked(|s| s.control);
        match control {
            Control::Navigation => self.activate_navigation(),
            Control::Catalog => {
                if let Some(key) = self.screen.with_untracked(|s| s.focused.clone()) {
                    self.select(key);
                } else {
                    self.run_empty_action();
                }
            }
            Control::Source => self.cycle_source(),
            Control::Category
                if self
                    .screen
                    .with_untracked(|s| !s.is_shelf() && s.details.is_none()) =>
            {
                self.screen.update(|s| s.enter_catalog());
            }
            Control::Category => self.cycle_category(),
            Control::Sort => self.cycle_sort(),
            Control::Continue => {
                self.screen
                    .update(|s| s.query.continue_watching = !s.query.continue_watching);
                self.reload(false);
            }
            Control::Play | Control::Episodes => self.play(false),
            Control::Restart => self.play(true),
            Control::Seasons => self.screen.update(|s| s.cycle_season(1)),
            Control::Next => self.next_episode(),
            Control::Trailer => self.open_trailer(),
            Control::Block => self.toggle_block(),
            Control::Retry => self.retry(),
            Control::Search => self.screen.update(|s| s.open_search()),
        }
    }

    pub(crate) fn key(self, action: Action) {
        if !self.is_live() {
            return;
        }
        if action == Action::Back {
            self.back();
            return;
        }
        if self.screen.with_untracked(|s| s.busy) {
            return;
        }
        let control = self.screen.with_untracked(|s| s.control);
        if self
            .screen
            .with_untracked(|s| !s.is_shelf() && s.details.is_none())
        {
            match action {
                Action::MoveLeft | Action::MoveRight => self.screen.update(|s| {
                    s.browse_horizontal(if action == Action::MoveLeft { -1 } else { 1 })
                }),
                Action::MoveUp | Action::MoveDown => {
                    let changed = self
                        .edit(|s| s.browse_vertical(if action == Action::MoveUp { -1 } else { 1 }));
                    if changed {
                        self.reload(false);
                    } else if self.screen.with_untracked(|s| {
                        s.control == Control::Catalog
                            && s.focused_index()
                                .is_some_and(|at| s.more_below(at, s.columns.max(1)))
                    }) {
                        self.reload(true);
                    }
                }
                Action::Select => self.activate(),
                _ => {}
            }
            return;
        }
        if self.screen.with_untracked(|s| s.details.is_some()) {
            match action {
                Action::MoveLeft | Action::MoveRight => self.screen.update(|s| {
                    s.detail_horizontal(if action == Action::MoveLeft { -1 } else { 1 })
                }),
                Action::MoveUp | Action::MoveDown => self
                    .screen
                    .update(|s| s.detail_vertical(if action == Action::MoveUp { -1 } else { 1 })),
                Action::Select => self.activate(),
                _ => {}
            }
            return;
        }
        match action {
            Action::MoveLeft => self.screen.update(|s| {
                if control == Control::Seasons {
                    s.cycle_season(-1)
                } else if control == Control::Episodes {
                    s.move_episode(-1)
                } else {
                    s.move_control(-1)
                }
            }),
            Action::MoveRight => self.screen.update(|s| {
                if control == Control::Seasons {
                    s.cycle_season(1)
                } else if control == Control::Episodes {
                    s.move_episode(1)
                } else {
                    s.move_control(1)
                }
            }),
            Action::MoveUp => {
                let at_top = self.screen.with_untracked(|s| {
                    control == Control::Catalog
                        && s.cards
                            .first()
                            .is_some_and(|c| Some(&c.key) == s.focused.as_ref())
                });
                if at_top && self.screen.with_untracked(|s| s.has_previous()) {
                    self.load_previous(true);
                    return;
                }
                self.screen.update(|s| match control {
                    Control::Catalog if s.cards.is_empty() => s.move_control(-1),
                    Control::Catalog if at_top => s.move_control(-1),
                    Control::Catalog => s.move_focus(-1),
                    Control::Episodes => s.control = Control::Seasons,
                    _ => s.move_control(-1),
                })
            }
            Action::MoveDown => {
                self.screen.update(|s| match control {
                    Control::Catalog if s.cards.is_empty() => s.move_control(1),
                    Control::Catalog => s.move_focus(1),
                    Control::Episodes => s.move_control(1),
                    _ => s.move_control(1),
                });
                let more = self.screen.with_untracked(|s| {
                    s.control == Control::Catalog
                        && s.focused_index().is_some_and(|at| s.more_below(at, 1))
                });
                if more {
                    self.reload(true);
                }
            }
            Action::Select => self.activate(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::create_root;
    use std::cell::RefCell;
    use std::task::{Context, Poll, Waker};

    #[derive(Default)]
    struct TestQueue(RefCell<Vec<BoxFuture<()>>>);
    impl TestQueue {
        fn pump(&self) {
            let waker = Waker::noop();
            let mut cx = Context::from_waker(waker);
            loop {
                let pending: Vec<_> = self.0.borrow_mut().drain(..).collect();
                if pending.is_empty() {
                    break;
                }
                let mut progressed = false;
                let mut remaining = Vec::new();
                for mut fut in pending {
                    match fut.as_mut().poll(&mut cx) {
                        Poll::Ready(()) => progressed = true,
                        Poll::Pending => remaining.push(fut),
                    }
                }
                self.0.borrow_mut().extend(remaining);
                if !progressed {
                    break;
                }
            }
        }
    }

    #[derive(Clone)]
    struct QueuePort(Rc<TestQueue>);
    impl TaskPort for QueuePort {
        fn spawn(&self, task: BoxFuture<()>) {
            self.0.0.borrow_mut().push(task);
        }
    }

    use crate::stores::fakes::vod::{FakeVodPort, FakeVodState, card};

    #[test]
    fn open_loads_catalog_persists_sort_and_enforces_parental_redaction() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let state = Rc::new(RefCell::new(FakeVodState {
            sort: Sort::Year,
            cards: vec![card("a"), card("b")],
            ..Default::default()
        }));

        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });

        store.open(Kind::Movie);
        queue.pump();

        assert!(store.is_open());
        assert_eq!(store.chrome().sort, Sort::Year);
        assert_eq!(store.catalog().cards_len, 2);

        // Redacting blocked card strips plot and poster without dropping the card.
        let key_a = card("a").key;
        store.enforce_parental(|k| k != &key_a);
        assert!(store.card_at(0).unwrap().plot.is_none());
        assert!(store.card_at(1).unwrap().plot.is_some());

        // Cycling sort persists the new sort choice through the port.
        store.cycle_sort();
        queue.pump();
        assert_eq!(state.borrow().sort, store.chrome().sort);

        // Closing cancels in-flight discovery and notifies parental_content_closed.
        store.close();
        assert!(!store.is_open());
        assert_eq!(state.borrow().cancels, 1);
        assert_eq!(state.borrow().closed_parental, 1);

        owner.dispose();
        // Post-disposal calls are safe no-ops.
        store.key(Action::Back);
        store.close();
        store.enforce_parental(|_| false);
        assert!(!store.returns_to_untracked(&key_a));
    }

    /// Back's label asks a tracked question and the handler an untracked
    /// one: both must say no once the store's window is gone.
    #[test]
    fn a_disposed_store_returns_to_no_title_for_the_label_as_for_the_handler() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::default()),
                QueuePort(Rc::default()),
                VodHooks::default(),
            )
        });
        let details = show();
        let key = details.item.key.clone();
        // The details are open, then the title plays full screen over them.
        store.return_from_player(details, &key, false);
        store.screen.update(Screen::hand_to_player);
        assert!(
            store.returns_to_untracked(&key),
            "the handler, while it lives"
        );
        assert!(store.returns_to(&key), "the label, while it lives");
        owner.dispose();
        assert!(!store.returns_to_untracked(&key), "the handler");
        assert!(!store.returns_to(&key), "the label");
    }

    fn show() -> Details {
        let mut item = card("series");
        item.key.kind = Kind::Series;
        Details {
            item,
            incarnation: "synthetic".into(),
            backdrop: None,
            trailer: None,
            resume_episode: None,
            episodes: (1..=3)
                .map(|number| Episode {
                    key: Key {
                        source: 1,
                        kind: Kind::Episode,
                        id: format!("series:{number}"),
                    },
                    number,
                    season: 1,
                    title: format!("Generated episode {number}"),
                    plot: None,
                    duration_secs: None,
                    progress: Default::default(),
                })
                .collect(),
        }
    }

    #[test]
    fn details_retry_preflight_cannot_launch_after_its_screen_loses_ownership() {
        retry_preflight_loses_ownership(false);
    }

    #[test]
    fn playback_retry_preflight_cannot_launch_after_its_screen_loses_ownership() {
        retry_preflight_loses_ownership(true);
    }

    fn retry_preflight_loses_ownership(playback: bool) {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        for close in [true, false] {
            let queue = Rc::new(TestQueue::default());
            let details = show();
            let item = details.item.key.clone();
            let incarnation = details.incarnation.clone();
            let (release, reply) = futures_channel::oneshot::channel();
            let state = Rc::new(RefCell::new(FakeVodState {
                cards: vec![details.item.clone()],
                incarnation_reply: Some(reply),
                retry_details: Some(details.clone()),
                ..Default::default()
            }));
            let (owner, store) = create_root(|| {
                VodStore::new(
                    FakeVodPort(Rc::clone(&state)),
                    QueuePort(Rc::clone(&queue)),
                    VodHooks::default(),
                )
            });
            let operation = if playback {
                Operation::Play {
                    item: item.clone(),
                    key: details.episodes[0].key.clone(),
                    restart: false,
                    incarnation,
                }
            } else {
                Operation::Details {
                    key: item.clone(),
                    incarnation,
                }
            };
            store.screen.update(|screen| {
                screen.begin(Kind::Series);
                screen.fail(VodMessage::DetailsUnavailable.tag(), operation);
            });
            store.retry();
            queue.pump();
            assert!(state.borrow().incarnation_reply.is_none());
            assert!(state.borrow().retry_details.is_some());

            if close {
                store.close();
            } else {
                store.select(item);
                queue.pump();
                assert!(
                    store
                        .screen
                        .with_untracked(|screen| screen.details.is_some())
                );
            }
            release.send(true).unwrap();
            queue.pump();
            assert!(
                state.borrow().retry_details.is_some(),
                "a superseded Retry must not request details (closed: {close})"
            );
            owner.dispose();
        }
    }

    #[test]
    fn retry_retires_a_source_changed_after_a_successful_preflight() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        for playback in [true, false] {
            let queue = Rc::new(TestQueue::default());
            let details = show();
            let item = details.item.key.clone();
            let incarnation = details.incarnation.clone();
            let state = Rc::new(RefCell::new(FakeVodState {
                retry_failure: Some((
                    VodMessage::DetailsUnavailable,
                    DetailsRecovery::PlaylistChanged,
                )),
                ..Default::default()
            }));
            let (owner, store) = create_root(|| {
                VodStore::new(
                    FakeVodPort(Rc::clone(&state)),
                    QueuePort(Rc::clone(&queue)),
                    VodHooks::default(),
                )
            });
            store.screen.update(|screen| {
                screen.begin(Kind::Series);
                let operation = if playback {
                    screen.show_details(details.clone());
                    Operation::Play {
                        item,
                        key: details.episodes[0].key.clone(),
                        restart: false,
                        incarnation,
                    }
                } else {
                    Operation::Details {
                        key: item,
                        incarnation,
                    }
                };
                screen.fail(VodMessage::DetailsUnavailable.tag(), operation);
            });
            assert!(store.chrome().can_retry);
            // The fake's preflight accepts the original identity, then the
            // credential snapshot returns the typed replacement outcome.
            store.retry();
            queue.pump();
            assert!(state.borrow().retry_failure.is_none());
            assert_eq!(
                store.chrome().error,
                Some(if playback {
                    VodMessage::PlaybackUnavailable
                } else {
                    VodMessage::DetailsUnavailable
                })
            );
            assert!(!store.chrome().can_retry);
            assert!(!store.chrome().has_details);
            assert!(state.borrow().plays.is_empty());
            owner.dispose();
        }
    }

    #[test]
    fn episode_tap_follows_the_rendered_key_only_in_its_original_series_and_playlist() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let state = Rc::new(RefCell::new(FakeVodState::default()));
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });
        store.screen.update(|s| {
            s.begin(Kind::Series);
            s.show_details(show());
        });
        let rendered = store.episode_at(1).unwrap();
        let tap = || store.select_and_play_episode(&rendered);
        let mut changed_series = show();
        changed_series.item.key.id = "another-series".into();
        let mut changed_playlist = show();
        changed_playlist.incarnation = "another-incarnation".into();
        for replacement in [changed_series, changed_playlist] {
            store.screen.update(|s| s.show_details(replacement));
            tap();
            queue.pump();
            assert!(state.borrow().plays.is_empty());
        }
        let mut moved = show();
        moved.episodes.swap(1, 2);
        store.screen.update(|s| s.show_details(moved));
        tap();
        queue.pump();
        assert_eq!(
            state.borrow().plays,
            [(rendered.episode.key.clone(), false)]
        );
        let fresh = store.episode_at(1).unwrap();
        assert_ne!(fresh.episode.key, rendered.episode.key);
        store.select_and_play_episode(&fresh);
        queue.pump();
        assert_eq!(state.borrow().plays[1], (fresh.episode.key, false));
        owner.dispose();
    }

    #[test]
    fn next_episode_pin_keeps_a_moved_choice_and_rejects_a_removed_choice() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        for removed in [true, false] {
            let queue = Rc::new(TestQueue::default());
            let state = Rc::new(RefCell::new(FakeVodState::default()));
            let held = Rc::new(RefCell::new(None));
            let pin = Rc::clone(&held);
            let (owner, store) = create_root(|| {
                VodStore::new(
                    FakeVodPort(Rc::clone(&state)),
                    QueuePort(Rc::clone(&queue)),
                    VodHooks {
                        request_parental: Rc::new(move |_, current, done| {
                            *pin.borrow_mut() = Some((current, done));
                        }),
                        ..VodHooks::default()
                    },
                )
            });
            let mut details = show();
            let chosen = details.episodes[1].key.clone();
            store.screen.update(|s| {
                s.begin(Kind::Series);
                s.show_details(details.clone());
            });
            let rendered = store.episode_at(1).unwrap();
            store.next_episode();
            let (current, allow_series) = held.borrow_mut().take().unwrap();
            assert!(current());
            allow_series();
            let (current, allow_episode) = held.borrow_mut().take().unwrap();
            details.episodes.swap(1, 2);
            if removed {
                details.episodes.pop();
            }
            let replacement = details.episodes[1].key.clone();
            store.screen.update(|s| s.show_details(details));
            assert_eq!(current(), !removed);
            allow_episode();
            queue.pump();
            let grant = || {
                let (current, done) = held.borrow_mut().take().unwrap();
                assert!(current());
                done();
            };
            if removed {
                store.select_and_play_episode(&rendered);
                assert!(held.borrow().is_none());
                assert!(state.borrow().plays.is_empty());
                store.select_and_play_episode(&store.episode_at(1).unwrap());
                grant();
                grant();
                queue.pump();
                assert_eq!(state.borrow().plays, [(replacement, false)]);
            } else {
                assert_eq!(state.borrow().plays, [(chosen.clone(), false)]);
                // The fake rejects playback. Retry reads the same series again
                // and needs fresh authorization for the original episode.
                state.borrow_mut().retry_details = Some(show());
                store.retry();
                grant();
                queue.pump();
                grant();
                grant();
                queue.pump();
                assert_eq!(
                    state.borrow().plays,
                    [(chosen.clone(), false), (chosen, false)]
                );
                let mut gone = show();
                gone.episodes.remove(1);
                state.borrow_mut().retry_details = Some(gone);
                store.retry();
                grant();
                queue.pump();
                assert!(held.borrow().is_none());
                assert_eq!(state.borrow().plays.len(), 2);
            }
            owner.dispose();
        }
    }

    #[test]
    fn resuming_the_ended_episode_cancels_autoplay_during_access_and_resolution() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let state = Rc::new(RefCell::new(FakeVodState {
            autoplay: true,
            ..Default::default()
        }));
        let ended = Rc::new(Cell::new(true));
        let still_ended = Rc::clone(&ended);
        let published = Rc::new(RefCell::new(Vec::new()));
        let plays = Rc::clone(&published);
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks {
                    where_watched: Rc::new(|_| Watched::FullScreen),
                    vod_playing_key_is: Rc::new(|_| true),
                    vod_playing_ended_is: Rc::new(move |_| still_ended.get()),
                    play_vod: Rc::new(move |playing, _, _| plays.borrow_mut().push(playing.key)),
                    stop_playback: Rc::new(|| panic!("must not stop a restarted episode")),
                    ..VodHooks::default()
                },
            )
        });
        let details = show();
        let first = details.episodes[0].key.clone();
        let second = details.episodes[1].key.clone();
        let finish = || store.on_episode_ended(first.clone(), details.clone(), second.clone(), 1);
        finish();
        ended.set(false);
        queue.pump();
        assert!(state.borrow().plays.is_empty());
        for restart in [true, false] {
            ended.set(true);
            let (release, held) = futures_channel::oneshot::channel();
            state.borrow_mut().play_reply = Some(held);
            finish();
            queue.pump();
            assert!(state.borrow().play_reply.is_none());
            ended.set(!restart);
            release.send(()).unwrap();
            queue.pump();
            assert_eq!(published.borrow().len(), usize::from(!restart));
        }
        assert_eq!(*published.borrow(), [second]);
        owner.dispose();
    }

    #[test]
    fn replaying_and_ending_the_same_episode_retires_its_first_autoplay() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let state = Rc::new(RefCell::new(FakeVodState {
            autoplay: true,
            ..Default::default()
        }));
        let published = Rc::new(RefCell::new(Vec::new()));
        let plays = Rc::clone(&published);
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks {
                    where_watched: Rc::new(|_| Watched::FullScreen),
                    vod_playing_key_is: Rc::new(|_| true),
                    vod_playing_ended_is: Rc::new(|_| true),
                    play_vod: Rc::new(move |playing, _, _| plays.borrow_mut().push(playing.key)),
                    stop_playback: Rc::new(|| panic!("the retired EOF must not stop playback")),
                    ..VodHooks::default()
                },
            )
        });
        let details = show();
        let first = details.episodes[0].key.clone();
        let second = details.episodes[1].key.clone();
        let finish = || store.on_episode_ended(first.clone(), details.clone(), second.clone(), 1);

        let (release_old, old_source) = futures_channel::oneshot::channel();
        state.borrow_mut().play_reply = Some(old_source);
        finish();
        queue.pump();
        assert!(state.borrow().play_reply.is_none());

        // The first resolver was still pending throughout seek back and EOF.
        // The second EOF now owns autoplay but still awaits parental access.
        let (allow_new, new_access) = futures_channel::oneshot::channel();
        state.borrow_mut().parental_reply = Some(new_access);
        finish();
        queue.pump();
        assert!(state.borrow().parental_reply.is_none());

        release_old.send(()).unwrap();
        queue.pump();
        assert!(
            published.borrow().is_empty(),
            "the first EOF published a source"
        );

        let (release_new, new_source) = futures_channel::oneshot::channel();
        state.borrow_mut().play_reply = Some(new_source);
        allow_new.send(true).unwrap();
        queue.pump();
        assert!(state.borrow().play_reply.is_none());
        release_new.send(()).unwrap();
        queue.pump();
        assert_eq!(*published.borrow(), [second]);
        owner.dispose();
    }

    /// The PIN prompt for an on-demand title names that title's own kind: a
    /// movie, a series or an episode is never asked for as a live channel.
    #[test]
    fn a_title_pin_request_names_the_titles_own_kind() {
        use iptv_core::parental::ContentKind;
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        for (kind, expected) in [
            (Kind::Movie, ContentKind::Movie),
            (Kind::Series, ContentKind::Series),
            (Kind::Episode, ContentKind::Episode),
        ] {
            let queue = Rc::new(TestQueue::default());
            let state = Rc::new(RefCell::new(FakeVodState::default()));
            let asked = Rc::new(RefCell::new(Vec::new()));
            let record = Rc::clone(&asked);
            let (owner, store) = create_root(|| {
                VodStore::new(
                    FakeVodPort(Rc::clone(&state)),
                    QueuePort(Rc::clone(&queue)),
                    VodHooks {
                        request_parental: Rc::new(move |target, _, _| {
                            record.borrow_mut().push(target);
                        }),
                        ..VodHooks::default()
                    },
                )
            });
            let key = Key {
                source: 7,
                kind,
                id: "generated-title".into(),
            };
            store.select(key);
            assert_eq!(
                *asked.borrow(),
                [Target {
                    source: 7,
                    kind: expected,
                    id: "generated-title".into(),
                }],
                "{kind:?}"
            );
            owner.dispose();
        }
    }

    #[test]
    fn progress_refresh_preserves_a_title_choice_waiting_for_authorization() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let first = card("a");
        let next = card("b");
        let state = Rc::new(RefCell::new(FakeVodState {
            cards: vec![first.clone()],
            ..Default::default()
        }));
        let request = Rc::new(RefCell::new(None));
        let parental = Rc::clone(&request);
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks {
                    request_parental: Rc::new(move |_, current, done| {
                        *parental.borrow_mut() = Some((current, done));
                    }),
                    ..VodHooks::default()
                },
            )
        });
        store.open(Kind::Movie);
        queue.pump();
        let (save, waiting) = futures_channel::oneshot::channel();
        state.borrow_mut().progress_reply = Some(waiting);
        store.activate_control(Control::Continue);
        queue.pump();
        assert_eq!(store.catalog().cards_len, 1);
        store.select(first.key.clone());

        state.borrow_mut().cards.push(next);
        save.send(()).unwrap();
        queue.pump();
        assert_eq!(store.catalog().cards_len, 2);
        let (current, done) = request.borrow_mut().take().unwrap();
        assert!(current());
        done();
        queue.pump();
        assert!(store.details_item_is(&first.key));
        owner.dispose();
    }

    #[test]
    fn returning_from_details_refreshes_the_list_after_queued_progress_commits() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let first = card("a");
        let state = Rc::new(RefCell::new(FakeVodState {
            cards: vec![first.clone()],
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });
        store.open(Kind::Movie);
        queue.pump();
        let (save, waiting) = futures_channel::oneshot::channel();
        state.borrow_mut().progress_reply = Some(waiting);
        store.activate_control(Control::Continue);
        queue.pump();
        store.select(first.key.clone());
        queue.pump();
        assert!(store.details_item_is(&first.key));

        state.borrow_mut().cards.push(card("b"));
        save.send(()).unwrap();
        queue.pump();
        assert!(store.details_item_is(&first.key));
        store.back();
        queue.pump();
        assert_eq!(store.catalog().cards_len, 2);
        assert_eq!(store.catalog().focused_key, Some(first.key));
        owner.dispose();
    }

    #[test]
    fn blocking_details_refreshes_the_list_after_queued_progress_commits() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let first = card("a");
        let (save, waiting) = futures_channel::oneshot::channel();
        let state = Rc::new(RefCell::new(FakeVodState {
            cards: vec![first.clone()],
            progress_reply: Some(waiting),
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });
        store.open_shelf(Shelf::ContinueWatching);
        queue.pump();
        store.select(first.key.clone());
        queue.pump();
        assert!(store.details_item_is(&first.key));

        state.borrow_mut().cards.push(card("b"));
        save.send(()).unwrap();
        queue.pump();
        assert_eq!(store.catalog().cards_len, 1);
        store.enforce_parental(|key| key != &first.key);
        queue.pump();
        assert!(!store.details_item_is(&first.key));
        assert_eq!(store.catalog().cards_len, 2);
        owner.dispose();
    }

    #[test]
    fn blocking_details_reloads_continue_watching_after_playback() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let first = card("a");
        let next = card("b");
        let state = Rc::new(RefCell::new(FakeVodState {
            cards: vec![first.clone(), next.clone()],
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });
        store.open_shelf(Shelf::ContinueWatching);
        queue.pump();
        store.select(first.key.clone());
        queue.pump();
        let details = store.screen.with_untracked(|s| s.details.clone().unwrap());
        store.screen.update(Screen::hand_to_player);
        state.borrow_mut().cards.swap(0, 1);
        store.return_from_player(details, &first.key, true);
        assert_eq!(store.card_at(0).unwrap().key, first.key);

        store.enforce_parental(|key| key != &first.key);
        queue.pump();
        assert!(!store.details_item_is(&first.key));
        assert_eq!(store.card_at(0).unwrap().key, next.key);
        assert_eq!(store.catalog().focused_key, Some(first.key));
        owner.dispose();
    }

    #[test]
    fn progress_refresh_keeps_discovery_pages_loaded_during_the_save() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let cards: Vec<_> = (0..90).map(|id| card(&id.to_string())).collect();
        let first = cards[0].key.clone();
        let state = Rc::new(RefCell::new(FakeVodState {
            cards,
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });
        let (save, waiting) = futures_channel::oneshot::channel();
        state.borrow_mut().progress_reply = Some(waiting);
        store.open_shelf(Shelf::ContinueWatching);
        queue.pump();
        assert_eq!(store.catalog().cards_len, 40);
        let (page, waiting) = futures_channel::oneshot::channel();
        state.borrow_mut().list_reply = Some(waiting);
        store.load_more_if_idle();
        queue.pump();
        assert!(store.chrome().busy);

        let recent = card("recent");
        state.borrow_mut().cards.insert(0, recent.clone());
        save.send(()).unwrap();
        queue.pump();
        assert!(store.chrome().busy);
        page.send(()).unwrap();
        queue.pump();
        assert_eq!(store.catalog().cards_len, 80);
        assert_eq!(store.catalog().focused_key, Some(first));
        assert_eq!(store.card_at(0).unwrap().key, recent.key);
        assert!(!store.chrome().busy);
        owner.dispose();
    }

    #[test]
    fn failed_details_leave_the_visible_catalog_refreshed() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let first = card("a");
        let state = Rc::new(RefCell::new(FakeVodState {
            cards: vec![first.clone()],
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });
        store.open(Kind::Movie);
        queue.pump();
        let (save, waiting) = futures_channel::oneshot::channel();
        state.borrow_mut().progress_reply = Some(waiting);
        store.activate_control(Control::Continue);
        queue.pump();

        let (details, waiting) = futures_channel::oneshot::channel();
        {
            let mut state = state.borrow_mut();
            state.cards.clear();
            state.details_reply = Some(waiting);
        }
        store.select(first.key);
        queue.pump();
        assert!(store.chrome().busy);
        let recent = card("recent");
        state.borrow_mut().cards.push(recent.clone());
        save.send(()).unwrap();
        queue.pump();
        details.send(()).unwrap();
        queue.pump();
        assert_eq!(store.chrome().error, Some(VodMessage::DetailsUnavailable));
        assert_eq!(store.card_at(0).unwrap().key, recent.key);
        owner.dispose();
    }

    #[test]
    fn failed_load_projects_typed_error_fact_and_retry_recovers() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let state = Rc::new(RefCell::new(FakeVodState {
            fail_catalog: true,
            cards: vec![card("x")],
            ..Default::default()
        }));

        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });

        store.open(Kind::Movie);
        queue.pump();

        let chrome = store.chrome();
        assert_eq!(chrome.error, Some(VodMessage::LoadFailed));
        assert_eq!(chrome.status, VodStatusFact::Error(VodMessage::LoadFailed));
        assert!(chrome.can_retry);

        // Retry recovers once the port succeeds.
        state.borrow_mut().fail_catalog = false;
        store.retry();
        queue.pump();

        let chrome = store.chrome();
        assert_eq!(chrome.error, None);
        assert_eq!(chrome.status, VodStatusFact::Idle);
        assert_eq!(store.catalog().cards_len, 1);

        owner.dispose();
    }

    #[test]
    fn retrying_a_shelf_page_preserves_the_loaded_titles_and_focused_key() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let cards: Vec<_> = (0..90).map(|id| card(&format!("title-{id}"))).collect();
        let first = cards[0].key.clone();
        let next_page_first = cards[40].key.clone();
        let later_page_first = cards[80].key.clone();
        let state = Rc::new(RefCell::new(FakeVodState {
            cards,
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });

        store.open_shelf(Shelf::ContinueWatching);
        queue.pump();
        assert_eq!(store.catalog().cards_len, 40);
        state.borrow_mut().fail_next_catalog = true;
        store.load_more_if_idle();
        queue.pump();
        assert_eq!(store.chrome().error, Some(VodMessage::LoadFailed));
        assert_eq!(store.catalog().cards_len, 40);
        assert_eq!(store.catalog().focused_key, Some(first.clone()));
        assert_eq!(
            store.screen.with_untracked(Screen::retry_operation),
            Some(Operation::More { offset: 40 })
        );

        store.retry();
        queue.pump();
        assert_eq!(store.chrome().error, None);
        assert_eq!(store.catalog().cards_len, 80);
        assert_eq!(store.catalog().focused_key, Some(first));
        assert_eq!(store.card_at(40).unwrap().key, next_page_first);
        store.load_more_if_idle();
        queue.pump();
        assert_eq!(store.catalog().cards_len, 90);
        assert_eq!(store.card_at(80).unwrap().key, later_page_first);
        assert!(!store.catalog().has_more);

        owner.dispose();
    }

    #[test]
    fn a_late_catalog_reply_cannot_replace_the_newly_opened_shelf() {
        for fail_catalog in [false, true] {
            check_late_catalog_reply(fail_catalog);
        }
    }

    fn check_late_catalog_reply(fail_catalog: bool) {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let (release, waiting) = futures_channel::oneshot::channel();
        let state = Rc::new(RefCell::new(FakeVodState {
            fail_next_catalog: fail_catalog,
            list_reply: Some(waiting),
            cards: vec![card("old-catalog")],
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });

        store.open(Kind::Movie);
        queue.pump();
        assert!(store.chrome().busy);
        let shelf_card = card("new-shelf");
        state.borrow_mut().cards = vec![shelf_card.clone()];
        store.open_shelf(Shelf::ContinueWatching);
        queue.pump();
        assert!(!store.chrome().busy);
        assert_eq!(store.card_at(0).unwrap().key, shelf_card.key);

        release.send(()).expect("old query remains held");
        queue.pump();
        assert_eq!(store.catalog().cards_len, 1);
        assert_eq!(store.catalog().focused_key, Some(shelf_card.key));
        assert_eq!(store.chrome().error, None);
        owner.dispose();
    }

    #[test]
    fn open_trailer_normalizes_and_passes_the_link_to_the_port() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let first = card("a");
        let state = Rc::new(RefCell::new(FakeVodState {
            cards: vec![first.clone()],
            trailer: Some("fakeVideo01".into()),
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });
        store.open(Kind::Movie);
        queue.pump();
        store.select(first.key);
        queue.pump();

        store.key(Action::MoveRight);
        store.key(Action::MoveRight);
        assert_eq!(store.chrome().control, Control::Trailer);
        store.key(Action::Select);
        queue.pump();
        assert_eq!(
            state.borrow().opened_trailers,
            vec!["https://www.youtube.com/watch?v=fakeVideo01".to_owned()]
        );
        assert_eq!(store.chrome().status, VodStatusFact::Idle);
        assert_eq!(store.chrome().control, Control::Trailer);
        owner.dispose();
    }

    #[test]
    fn open_trailer_reports_a_notice_when_no_handler_takes_the_link() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let first = card("a");
        let state = Rc::new(RefCell::new(FakeVodState {
            cards: vec![first.clone()],
            trailer: Some("https://www.youtube.com/watch?v=fakeVideo01".into()),
            fail_trailer_open: true,
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });
        store.open(Kind::Movie);
        queue.pump();
        store.select(first.key);
        queue.pump();

        store.play(false);
        queue.pump();
        assert_eq!(
            store.chrome().status,
            VodStatusFact::Error(VodMessage::PlaybackUnavailable)
        );

        store.open_trailer();
        queue.pump();
        assert_eq!(state.borrow().opened_trailers.len(), 1);
        assert_eq!(
            store.chrome().status,
            VodStatusFact::Notice(VodMessage::TrailerUnavailable)
        );

        assert!(store.chrome().can_retry);
        state.borrow_mut().fail_trailer_open = false;
        store.open_trailer();
        queue.pump();
        assert_eq!(store.chrome().notice, None);
        assert!(store.chrome().can_retry);

        state.borrow_mut().fail_trailer_open = true;
        store.open_trailer();
        queue.pump();
        assert_eq!(store.chrome().notice, Some(VodMessage::TrailerUnavailable));
        store.back();
        assert_eq!(store.chrome().notice, None);
        owner.dispose();
    }

    #[test]
    fn trailer_opens_and_notices_belong_to_the_current_details() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let first = card("a");
        let second = card("b");
        let (release, pending) = futures_channel::oneshot::channel();
        let state = Rc::new(RefCell::new(FakeVodState {
            cards: vec![first.clone(), second.clone()],
            trailer: Some("fakeVideo01".into()),
            fail_trailer_open: true,
            trailer_reply: Some(pending),
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });
        store.open(Kind::Movie);
        queue.pump();
        store.select(first.key);
        queue.pump();
        store.open_trailer();
        store.open_trailer();
        queue.pump();
        assert_eq!(state.borrow().opened_trailers.len(), 1);

        store.back();
        store.select(second.key);
        queue.pump();
        assert!(store.chrome().has_details);
        assert_eq!(store.chrome().notice, None);
        store.open_trailer();
        queue.pump();
        assert_eq!(store.chrome().notice, Some(VodMessage::TrailerUnavailable));

        release.send(()).expect("the old handler is waiting");
        queue.pump();
        assert_eq!(store.chrome().notice, Some(VodMessage::TrailerUnavailable));

        state.borrow_mut().block_parental = true;
        store.open_trailer();
        queue.pump();
        assert_eq!(state.borrow().opened_trailers.len(), 2);
        store.back();
        assert_eq!(store.chrome().notice, None);
        owner.dispose();
    }

    #[test]
    fn open_trailer_without_a_usable_link_does_nothing() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let first = card("a");
        let state = Rc::new(RefCell::new(FakeVodState {
            cards: vec![first.clone()],
            trailer: Some("https://bad host/trailer".into()),
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });
        store.open(Kind::Movie);
        queue.pump();
        store.select(first.key);
        queue.pump();

        store.open_trailer();
        queue.pump();
        assert!(state.borrow().opened_trailers.is_empty());
        assert_eq!(store.chrome().status, VodStatusFact::Idle);
        owner.dispose();
    }

    #[test]
    fn stale_pin_for_select_and_retry_play_is_rejected_after_close_reopen_or_dispose() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        for dispose in [false, true] {
            let queue = Rc::new(TestQueue::default());
            let details = show();
            let first = card("a");
            let state = Rc::new(RefCell::new(FakeVodState {
                cards: vec![first.clone()],
                retry_details: Some(details.clone()),
                ..Default::default()
            }));
            type HeldPin = (Box<dyn Fn() -> bool>, Box<dyn FnOnce()>);
            let held: Rc<RefCell<Vec<HeldPin>>> = Rc::new(RefCell::new(Vec::new()));
            let held_hook = Rc::clone(&held);
            let hooks = VodHooks {
                request_parental: Rc::new(move |_, current, done| {
                    held_hook.borrow_mut().push((current, done));
                }),
                ..VodHooks::default()
            };
            let (owner, store) = create_root(|| {
                VodStore::new(
                    FakeVodPort(Rc::clone(&state)),
                    QueuePort(Rc::clone(&queue)),
                    hooks,
                )
            });

            // 1. Hold PIN for `select`, then close+reopen (or dispose).
            store.open(Kind::Movie);
            queue.pump();
            store.select(first.key.clone());
            let (select_current, select_done) = held.borrow_mut().pop().expect("select PIN");
            assert!(select_current());

            if dispose {
                owner.dispose();
            } else {
                store.close();
                store.open(Kind::Movie);
                queue.pump();
            }
            assert!(!select_current());
            select_done();
            queue.pump();
            if !dispose {
                assert!(!store.chrome().has_details);
            }

            if dispose {
                continue;
            }

            // 2. Hold PIN for `retry` of a failed Play operation, then close+reopen.
            store.screen.update(|screen| {
                screen.show_details(details.clone());
                screen.fail(
                    VodMessage::PlaybackUnavailable.tag(),
                    Operation::Play {
                        item: details.item.key.clone(),
                        key: details.episodes[0].key.clone(),
                        restart: false,
                        incarnation: details.incarnation.clone(),
                    },
                );
            });
            store.retry();
            let (retry_current, retry_done) = held.borrow_mut().pop().expect("retry_play PIN");
            assert!(retry_current());

            store.close();
            store.open(Kind::Series);
            queue.pump();
            assert!(!retry_current());
            let reopened = store.screen.with_untracked(|s| s.generation);
            retry_done();
            queue.pump();
            assert!(
                state.borrow().retry_details.is_some(),
                "stale retry fetched details"
            );
            assert_eq!(store.screen.with_untracked(|s| s.generation), reopened);
            assert_eq!(store.chrome().status, VodStatusFact::Idle);
            assert_eq!(store.chrome().notice, None);
            assert!(!store.chrome().has_details);
            assert!(state.borrow().plays.is_empty());

            // 3. Also verify disposal rejects a held `retry_play` PIN cleanly.
            store.screen.update(|screen| {
                screen.show_details(details.clone());
                screen.fail(
                    VodMessage::PlaybackUnavailable.tag(),
                    Operation::Play {
                        item: details.item.key.clone(),
                        key: details.episodes[0].key.clone(),
                        restart: false,
                        incarnation: details.incarnation.clone(),
                    },
                );
            });
            store.retry();
            let (disposed_current, disposed_done) =
                held.borrow_mut().pop().expect("disposed retry_play PIN");
            assert!(disposed_current());
            owner.dispose();
            assert!(!disposed_current());
            disposed_done();
            queue.pump();
            assert!(state.borrow().plays.is_empty());
        }
    }

    #[test]
    fn trailer_reply_after_close_and_reopen_same_details_does_not_surface_stale_notice() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let first = card("a");
        let (release, pending) = futures_channel::oneshot::channel();
        let state = Rc::new(RefCell::new(FakeVodState {
            cards: vec![first.clone()],
            trailer: Some("fakeVideo01".into()),
            fail_trailer_open: true,
            trailer_reply: Some(pending),
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });
        store.open(Kind::Movie);
        queue.pump();
        store.select(first.key.clone());
        queue.pump();
        store.open_trailer();
        queue.pump();
        assert_eq!(state.borrow().opened_trailers.len(), 1);

        // Close and reopen the exact same movie's details before the old trailer reply arrives.
        store.close();
        store.open(Kind::Movie);
        queue.pump();
        store.select(first.key);
        queue.pump();
        assert!(store.chrome().has_details);
        assert_eq!(store.chrome().notice, None);

        let reopened = store.trailer_open.get_untracked();
        release.send(()).expect("old trailer reply waiting");
        queue.pump();
        assert!(
            store.trailer_open.get_untracked() == reopened,
            "stale trailer completion changed the reopened screen"
        );
        assert_eq!(
            store.chrome().notice,
            None,
            "stale trailer failure from closed screen must not leak onto reopened details"
        );
        owner.dispose();
    }

    /// An episode ending without autoplay opens the series details
    /// (`vod_episode_end.rs`); Android's and the iPad's picture-in-picture
    /// window cannot show them.
    #[test]
    fn the_series_details_opening_behind_the_picture_in_picture_window_dismiss_it() {
        use crate::playback::pip;
        use crate::stores::fakes::playback_controllers_tests::{
            pip::enter_system_window, with_fixture,
        };

        with_fixture(|fx| {
            let ui = fx.owner;
            enter_system_window(ui);
            let dismiss = move || pip::prop(ui, 0).expect("surface 0's prop").dismiss;
            assert_eq!(dismiss(), 0);

            fx.vod.screen.update(|s| s.open = true);
            assert_eq!(dismiss(), 1, "the host is asked to close its window");

            // The host's report: the app shows again, on the screen that opened.
            pip::on_state(ui, true, false, false);
            assert!(pip::ui_shown(ui));
            assert_eq!(dismiss(), 1, "asked once");
            fx.dispose();
        });
    }

    /// Whether Down with the focus on card `at` of five asks for the next
    /// page, on the poster grid or on a shelf's list.
    fn down_loads_more(shelf: bool, at: usize, has_more: bool) -> bool {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());
        let cards: Vec<_> = ["a", "b", "c", "d", "e"].into_iter().map(card).collect();
        let state = Rc::new(RefCell::new(FakeVodState {
            cards: cards.clone(),
            ..Default::default()
        }));
        let (owner, store) = create_root(|| {
            VodStore::new(
                FakeVodPort(Rc::clone(&state)),
                QueuePort(Rc::clone(&queue)),
                VodHooks::default(),
            )
        });
        store.open(Kind::Movie);
        queue.pump();
        if shelf {
            store.open_shelf(Shelf::ContinueWatching);
            queue.pump();
        }
        store.screen.update(|s| {
            assert_eq!(s.is_shelf(), shelf);
            assert_eq!(s.cards.len(), 5);
            s.has_more = has_more;
            s.columns = 2;
            s.control = Control::Catalog;
            s.focused = Some(cards[at].key.clone());
        });
        // The port takes the held reply when the list is asked for.
        let (_release, held) = futures_channel::oneshot::channel();
        state.borrow_mut().list_reply = Some(held);
        store.key(Action::MoveDown);
        queue.pump();
        let asked = state.borrow().list_reply.is_none();
        owner.dispose();
        asked
    }

    #[test]
    fn down_on_the_last_row_of_the_poster_grid_loads_more() {
        // Two columns, asked after the move: from the second card on, the
        // focus ends with no loaded card below it.
        assert_eq!(
            [0, 1, 2, 3, 4].map(|at| down_loads_more(false, at, true)),
            [false, true, true, true, true]
        );
        assert!(!down_loads_more(false, 4, false));
    }

    #[test]
    fn down_onto_the_last_title_of_a_shelf_loads_more() {
        // A row of one, whatever the grid's width: the move onto the last
        // card, or a press on it.
        assert_eq!(
            [0, 1, 2, 3, 4].map(|at| down_loads_more(true, at, true)),
            [false, false, false, true, true]
        );
        assert!(!down_loads_more(true, 4, false));
    }
}
