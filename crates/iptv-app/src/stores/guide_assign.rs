//! Standalone store for "Choose guide data…" (`guide_assign_view`).
//!
//! Owns the modal picker state and request epoch privately under its window's
//! NSH owner, talks to the runtime and shell through narrow ports, and exposes
//! typed commands and read-only fact projections (no localized wording).

use std::cell::RefCell;
use std::rc::Rc;

use iptv_nav::Action;
use iptv_presentation::library::guide_assign::{Effect, Key, Picker, Row, Subject};
use iptv_presentation::request_state::Epoch;
use iptv_runtime::data::assign::{Applied, Choice, Current};
use iptv_runtime::model::{GuideChannel, SourceId};
use nsh_core::prelude::{Signal, Stored, signal, stored};

use crate::stores::ports::{BoxFuture, KeyboardPort, NoticePort, StoreNotice, TaskPort};

/// Resolved playlist channel for opening the guide-data chooser.
pub(crate) struct ResolvedChannel {
    pub(crate) playlist: SourceId,
    pub(crate) incarnation: Option<String>,
    pub(crate) key: String,
    pub(crate) name: String,
}

/// Loaded guide candidates, source titles in priority order, and current binding.
pub(crate) struct LoadedGuideData {
    pub(crate) channels: Vec<GuideChannel>,
    pub(crate) feeds: Vec<(iptv_epg::FeedId, String)>,
    pub(crate) current: Current,
}

/// Read-only fact describing the channel's current guide binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NowFact {
    NoGuide,
    Bound {
        name: String,
        source: String,
        is_override: bool,
    },
    PendingOverride,
    Unmatched,
}

/// Read-only fact describing a single row in the guide chooser list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RowFact {
    Search,
    Filter {
        all: bool,
        matches: usize,
    },
    Automatic,
    NoGuide,
    Channel {
        name: String,
        epg_channel: String,
        source: String,
        assigned: bool,
    },
}

/// Narrow runtime boundary for [`GuideAssignStore`].
pub(crate) trait GuideAssignPort {
    fn resolve_channel(&self, channel: usize) -> Option<ResolvedChannel>;
    fn load(&self, playlist: SourceId, key: String) -> BoxFuture<LoadedGuideData>;
    fn choose(
        &self,
        playlist: SourceId,
        incarnation: Option<String>,
        key: String,
        choice: Choice,
        on_done: Box<dyn FnOnce(Applied)>,
    );
}

struct Ports {
    runtime: Rc<dyn GuideAssignPort>,
    tasks: Rc<dyn TaskPort>,
    notices: Rc<dyn NoticePort>,
    keyboard: Rc<dyn KeyboardPort>,
}

/// Feature store for the guide-data assignment modal.
#[derive(Clone, Copy)]
pub(crate) struct GuideAssignStore {
    picker: Signal<Option<Picker>>,
    incarnation: Stored<RefCell<Option<String>>>,
    epoch: Stored<Epoch>,
    ports: Stored<Ports>,
}

impl GuideAssignStore {
    pub(crate) fn new(
        runtime: impl GuideAssignPort + 'static,
        tasks: impl TaskPort + 'static,
        notices: impl NoticePort + 'static,
        keyboard: impl KeyboardPort + 'static,
    ) -> Self {
        Self {
            picker: signal(None),
            incarnation: stored(RefCell::new(None)),
            epoch: stored(Epoch::default()),
            ports: stored(Ports {
                runtime: Rc::new(runtime),
                tasks: Rc::new(tasks),
                notices: Rc::new(notices),
                keyboard: Rc::new(keyboard),
            }),
        }
    }

    pub(crate) fn is_open(self) -> bool {
        self.is_alive() && self.picker.with(Option::is_some)
    }

    /// Opens the chooser for catalog channel `channel` of the playlist on
    /// screen, or shows a notice when none is available.
    pub(crate) fn open(self, channel: usize) {
        let Some((runtime, tasks, notices)) = self.ports.try_with(|ports| {
            (
                Rc::clone(&ports.runtime),
                Rc::clone(&ports.tasks),
                Rc::clone(&ports.notices),
            )
        }) else {
            return;
        };
        let Some(resolved) = runtime.resolve_channel(channel) else {
            let _ = self.next_request();
            notices.notify(StoreNotice::NoPlaylistOnScreen);
            return;
        };
        let request = self.next_request();
        let _ = self
            .incarnation
            .try_with(|slot| *slot.borrow_mut() = resolved.incarnation.clone());
        self.picker.set(Some(Picker::new(Subject {
            playlist: resolved.playlist,
            current: Current::default(),
            name: resolved.name.clone(),
            key: resolved.key.clone(),
            channels: Vec::new(),
            feeds: Vec::new(),
        })));
        let playlist = resolved.playlist;
        let key = resolved.key;
        let name = resolved.name;
        let load_future = runtime.load(playlist, key.clone());
        tasks.spawn(Box::pin(async move {
            let loaded = load_future.await;
            if !self.is_current(request) {
                return;
            }
            if loaded.channels.is_empty() && !has_existing_assignment(&loaded.current) {
                self.close();
                if let Some(notices) = self.notices_port() {
                    notices.notify(StoreNotice::NoGuideDataStored);
                }
                return;
            }
            let subject = Subject {
                playlist,
                current: loaded.current,
                name,
                key,
                channels: loaded.channels,
                feeds: loaded.feeds,
            };
            self.picker.set(Some(Picker::new(subject)));
        }));
    }

    pub(crate) fn close(self) {
        let Some(_) = self.epoch.try_with(Epoch::advance) else {
            return;
        };
        let was_open = self.picker.with_untracked(Option::is_some);
        if was_open {
            self.picker.set(None);
            if let Some(keyboard) = self.keyboard_port() {
                keyboard.dismiss_keyboard();
            }
        }
    }

    /// A remote action while the chooser is open.
    pub(crate) fn key(self, action: Action) {
        let key = match action {
            Action::MoveUp => Key::Up,
            Action::MoveDown => Key::Down,
            Action::PageUp | Action::ChannelUp => Key::PageUp,
            Action::PageDown | Action::ChannelDown => Key::PageDown,
            Action::Select => Key::Ok,
            Action::Back | Action::ShowMenu => Key::Back,
            _ => return,
        };
        let was_typing = self.is_typing_untracked();
        self.apply(|picker| picker.key(key));
        if was_typing
            && self.is_open()
            && !self.is_typing_untracked()
            && let Some(keyboard) = self.keyboard_port()
        {
            keyboard.dismiss_keyboard();
        }
    }

    /// The platform's Back: ends typing, then closes.
    pub(crate) fn back(self) -> bool {
        if !self.is_open() {
            return false;
        }
        self.key(Action::Back);
        true
    }

    pub(crate) fn tap(self, index: usize) {
        let was_typing = self.is_typing_untracked();
        self.apply(|picker| picker.tap(index));
        if was_typing
            && self.is_open()
            && !self.is_typing_untracked()
            && let Some(keyboard) = self.keyboard_port()
        {
            keyboard.dismiss_keyboard();
        }
    }

    /// The system software keyboard was dismissed (for example, Back on
    /// Android TV while the IME was open): leave typing mode and return
    /// remote focus to the app.
    pub(crate) fn keyboard_hidden(self) {
        if !self.is_typing_untracked() {
            return;
        }
        self.set_typing(false);
        if let Some(keyboard) = self.keyboard_port() {
            keyboard.dismiss_keyboard();
        }
    }

    pub(crate) fn set_query(self, text: &str) {
        if !self.is_alive() {
            return;
        }
        let changed = self
            .picker
            .with_untracked(|state| state.as_ref().is_some_and(|picker| picker.query() != text));
        if changed {
            self.apply(|picker| {
                picker.set_query(text);
                None
            });
        }
    }

    pub(crate) fn submit(self) {
        if !self.is_alive() || self.picker.with_untracked(Option::is_none) {
            return;
        }
        self.apply(|picker| {
            picker.submit();
            None
        });
        if let Some(keyboard) = self.keyboard_port() {
            keyboard.dismiss_keyboard();
        }
    }

    pub(crate) fn set_typing(self, typing: bool) {
        if !self.is_alive() {
            return;
        }
        let changed = self.picker.with_untracked(|state| {
            state
                .as_ref()
                .is_some_and(|picker| picker.typing() != typing)
        });
        if changed {
            self.apply(|picker| {
                picker.set_typing(typing);
                None
            });
        }
    }

    // --- Read-only fact projections ----------------------------------------

    pub(crate) fn channel_name(self) -> Option<String> {
        self.read(|picker| picker.subject().name.clone())
    }

    pub(crate) fn now_fact(self) -> Option<NowFact> {
        self.read(project_now_fact)
    }

    pub(crate) fn is_busy(self) -> bool {
        self.read(Picker::busy).unwrap_or(false)
    }

    pub(crate) fn row_count(self) -> usize {
        self.read(Picker::len).unwrap_or(0)
    }

    pub(crate) fn focus_index(self) -> Option<usize> {
        self.read(Picker::focus_index)
    }

    pub(crate) fn is_typing(self) -> bool {
        self.read(Picker::typing).unwrap_or(false)
    }

    pub(crate) fn query(self) -> String {
        self.read(|picker| picker.query().to_owned())
            .unwrap_or_default()
    }

    pub(crate) fn row_is_current(self, index: usize) -> bool {
        self.read(|picker| picker.row(index).is_some_and(|row| picker.is_current(&row)))
            .unwrap_or(false)
    }

    pub(crate) fn row_fact(self, index: usize) -> Option<RowFact> {
        self.read(|picker| match picker.row(index)? {
            Row::Search => Some(RowFact::Search),
            Row::Filter => Some(RowFact::Filter {
                all: picker.all(),
                matches: picker.matches(),
            }),
            Row::Automatic => Some(RowFact::Automatic),
            Row::NoGuide => Some(RowFact::NoGuide),
            Row::Channel(..) => picker.channel(index).map(|c| RowFact::Channel {
                name: c.name.clone().unwrap_or_else(|| c.epg_channel.clone()),
                epg_channel: c.epg_channel.clone(),
                source: picker.feed_name(c.feed).to_owned(),
                assigned: c.assigned,
            }),
        })
        .flatten()
    }

    // --- Private helpers ---------------------------------------------------

    fn runtime_port(self) -> Option<Rc<dyn GuideAssignPort>> {
        self.ports.try_with(|ports| Rc::clone(&ports.runtime))
    }

    fn notices_port(self) -> Option<Rc<dyn NoticePort>> {
        self.ports.try_with(|ports| Rc::clone(&ports.notices))
    }

    fn keyboard_port(self) -> Option<Rc<dyn KeyboardPort>> {
        self.ports.try_with(|ports| Rc::clone(&ports.keyboard))
    }

    fn next_request(self) -> u64 {
        self.epoch.try_with(|epoch| epoch.advance()).unwrap_or(0)
    }

    fn is_current(self, request: u64) -> bool {
        self.epoch.try_with(|current| current.current()) == Some(request)
    }

    fn is_alive(self) -> bool {
        self.epoch.try_with(|_| ()).is_some()
    }

    fn is_typing_untracked(self) -> bool {
        self.is_alive()
            && self
                .picker
                .with_untracked(|state| state.as_ref().is_some_and(Picker::typing))
    }

    fn read<R>(self, read: impl FnOnce(&Picker) -> R) -> Option<R> {
        if !self.is_alive() {
            return None;
        }
        self.picker.with(|state| state.as_ref().map(read))
    }

    fn apply(self, edit: impl FnOnce(&mut Picker) -> Option<Effect>) {
        if !self.is_alive() || self.picker.with_untracked(Option::is_none) {
            return;
        }
        let mut pending = None;
        self.picker.update(|state| {
            if let Some(picker) = state.as_mut() {
                let subject = picker.subject();
                let (playlist, key) = (subject.playlist, subject.key.clone());
                pending = edit(picker).map(|effect| (playlist, key, effect));
            }
        });
        if let Some((playlist, key, effect)) = pending {
            self.perform(playlist, key, effect);
        }
    }

    fn perform(self, playlist: SourceId, key: String, effect: Effect) {
        match effect {
            Effect::Type => {}
            Effect::Close => self.close(),
            Effect::Choose(choice) => {
                log::info!("iptv guide choice: {}", choice_name(&choice));
                let request = self.next_request();
                let incarnation = self
                    .incarnation
                    .try_with(|slot| slot.borrow().clone())
                    .flatten();
                let Some(runtime) = self.runtime_port() else {
                    return;
                };
                runtime.choose(
                    playlist,
                    incarnation,
                    key,
                    choice,
                    Box::new(move |applied| {
                        if self.is_current(request) {
                            if let Some(notices) = self.notices_port() {
                                notices.notify(applied_notice(applied));
                            }
                            self.close();
                        }
                    }),
                );
            }
        }
    }
}

fn has_existing_assignment(current: &Current) -> bool {
    matches!(
        current.choice,
        Some(Choice::Channel { .. } | Choice::NoGuide)
    ) || current.bound.is_some()
        || current.has_legacy_override
}

fn project_now_fact(picker: &Picker) -> NowFact {
    let subject = picker.subject();
    let bound = subject.current.bound.as_ref().map(|(feed, id, kind)| {
        let name = subject
            .channels
            .iter()
            .find(|c| c.feed == *feed && c.epg_channel == *id)
            .and_then(|c| c.name.clone())
            .unwrap_or_else(|| id.clone());
        NowFact::Bound {
            name,
            source: picker.feed_name(*feed).to_owned(),
            is_override: matches!(kind, iptv_epg::MatchKind::Override),
        }
    });
    match (&subject.current.choice, bound) {
        (Some(Choice::NoGuide), _) => NowFact::NoGuide,
        (_, Some(bound)) => bound,
        (Some(Choice::Channel { .. }), None) => NowFact::PendingOverride,
        (None, None) if subject.current.has_legacy_override => NowFact::PendingOverride,
        _ => NowFact::Unmatched,
    }
}

/// For the log: the kind of choice, no ids.
fn choice_name(choice: &Choice) -> &'static str {
    match choice {
        Choice::Automatic => "automatic",
        Choice::NoGuide => "no guide",
        Choice::Channel { .. } => "a guide channel",
    }
}

fn applied_notice(applied: Applied) -> StoreNotice {
    match applied {
        Applied::Now => StoreNotice::GuideDataChanged,
        Applied::Downloading => StoreNotice::GuideDataDownloading,
        Applied::Later => StoreNotice::GuideDataLater,
        Applied::Failed => StoreNotice::GuideDataSaveFailed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::create_root;

    use crate::stores::fakes::guide_assign::FakePort;

    fn test_store(port: &Rc<FakePort>) -> GuideAssignStore {
        GuideAssignStore::new(
            Rc::clone(port),
            Rc::clone(port),
            Rc::clone(port),
            Rc::clone(port),
        )
    }

    fn sample_loaded() -> LoadedGuideData {
        LoadedGuideData {
            channels: vec![
                GuideChannel {
                    feed: iptv_epg::FeedId(2),
                    epg_channel: "alt-news".into(),
                    name: Some("Alt News".into()),
                    assigned: false,
                },
                GuideChannel {
                    feed: iptv_epg::FeedId(1),
                    epg_channel: "one".into(),
                    name: Some("Guide One".into()),
                    assigned: true,
                },
            ],
            feeds: vec![
                (iptv_epg::FeedId(1), "Main Guide".into()),
                (iptv_epg::FeedId(2), "Alt Guide".into()),
            ],
            current: Current::default(),
        }
    }

    #[test]
    fn the_log_names_no_channel_and_every_outcome_maps_to_a_notice() {
        let chosen = Choice::Channel {
            feed: iptv_epg::FeedId(1),
            epg_channel: "private.id".into(),
        };
        assert_eq!(choice_name(&chosen), "a guide channel");
        assert_eq!(choice_name(&Choice::Automatic), "automatic");
        assert_eq!(choice_name(&Choice::NoGuide), "no guide");
        assert_eq!(applied_notice(Applied::Now), StoreNotice::GuideDataChanged);
        assert_eq!(
            applied_notice(Applied::Downloading),
            StoreNotice::GuideDataDownloading
        );
        assert_eq!(applied_notice(Applied::Later), StoreNotice::GuideDataLater);
        assert_eq!(
            applied_notice(Applied::Failed),
            StoreNotice::GuideDataSaveFailed
        );
    }

    #[test]
    fn open_loads_channels_in_feed_order_and_narrows_with_filter_and_query() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let port = Rc::new(FakePort::default());
            port.push_channel(SourceId(1), "ch-3", "Test Channel Three");
            let load_tx = port.push_load();

            let store = test_store(&port);
            assert!(!store.is_open());
            store.open(2);
            assert!(store.is_open());
            assert_eq!(store.channel_name().as_deref(), Some("Test Channel Three"));
            assert_eq!(store.now_fact(), Some(NowFact::Unmatched));

            load_tx.send(sample_loaded()).ok();
            port.poll_tasks();

            // Feed 1 ("Guide One") is sorted ahead of Feed 2 ("Alt News") by the holder.
            assert_eq!(store.row_count(), 6);
            assert_eq!(store.row_fact(0), Some(RowFact::Search));
            assert_eq!(store.row_fact(2), Some(RowFact::Automatic));
            assert_eq!(store.row_fact(3), Some(RowFact::NoGuide));
            assert!(!store.row_is_current(2));
            assert_eq!(store.row_fact(99), None);
            assert_eq!(
                store.row_fact(4),
                Some(RowFact::Channel {
                    name: "Guide One".into(),
                    epg_channel: "one".into(),
                    source: "Main Guide".into(),
                    assigned: true,
                })
            );
            assert_eq!(
                store.row_fact(5),
                Some(RowFact::Channel {
                    name: "Alt News".into(),
                    epg_channel: "alt-news".into(),
                    source: "Alt Guide".into(),
                    assigned: false,
                })
            );

            // Toggle unused-only filter (row 1).
            store.tap(1);
            assert_eq!(
                store.row_fact(1),
                Some(RowFact::Filter {
                    all: false,
                    matches: 1,
                })
            );
            assert_eq!(store.row_count(), 5);
            assert_eq!(
                store.row_fact(4),
                Some(RowFact::Channel {
                    name: "Alt News".into(),
                    epg_channel: "alt-news".into(),
                    source: "Alt Guide".into(),
                    assigned: false,
                })
            );

            // Narrow by query and submit.
            store.set_typing(true);
            assert!(store.is_typing());
            store.set_query("alt");
            assert_eq!(store.query(), "alt");
            store.submit();
            assert!(!store.is_typing());
            assert_eq!(port.keyboard_dismissals.get(), 1);
        });
        owner.dispose();
    }

    #[test]
    fn open_without_playlist_or_guide_channels_notifies_and_stays_closed() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let port = Rc::new(FakePort::default());
            port.push_missing_channel();
            let store = test_store(&port);

            store.open(0);
            assert!(!store.is_open());
            assert_eq!(
                *port.notices.borrow(),
                vec![StoreNotice::NoPlaylistOnScreen]
            );

            port.push_channel(SourceId(1), "ch-1", "Channel One");
            let empty_tx = port.push_load();
            store.open(0);
            assert!(store.is_open());
            empty_tx
                .send(LoadedGuideData {
                    channels: Vec::new(),
                    feeds: Vec::new(),
                    current: Current::default(),
                })
                .ok();
            port.poll_tasks();
            assert!(!store.is_open());
            assert_eq!(
                port.notices.borrow().last().cloned(),
                Some(StoreNotice::NoGuideDataStored)
            );
        });
        owner.dispose();
    }

    #[test]
    fn reopening_while_load_is_pending_drops_retired_reply() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let port = Rc::new(FakePort::default());
            port.push_channel(SourceId(1), "ch-1", "First Channel");
            let first_load = port.push_load();
            port.push_channel(SourceId(1), "ch-2", "Second Channel");
            let second_load = port.push_load();

            let store = test_store(&port);
            store.open(0);
            port.poll_tasks();
            assert_eq!(store.channel_name().as_deref(), Some("First Channel"));

            // Close and reopen for a different channel before the first load returns.
            store.close();
            store.open(1);
            port.poll_tasks();
            assert_eq!(store.channel_name().as_deref(), Some("Second Channel"));

            // Resolving the retired first load with empty data must not close or overwrite.
            first_load
                .send(LoadedGuideData {
                    channels: Vec::new(),
                    feeds: Vec::new(),
                    current: Current::default(),
                })
                .ok();
            port.poll_tasks();
            assert!(store.is_open());
            assert_eq!(store.channel_name().as_deref(), Some("Second Channel"));
            assert!(port.notices.borrow().is_empty());

            // Resolving the current second load populates the reopened dialog.
            second_load.send(sample_loaded()).ok();
            port.poll_tasks();
            assert!(store.is_open());
            assert_eq!(store.row_count(), 6);
        });
        owner.dispose();
    }

    #[test]
    fn reopening_while_save_is_pending_drops_retired_completion_while_save_completes() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let port = Rc::new(FakePort::default());
            port.push_channel(SourceId(1), "ch-3", "Channel Three");
            let load1 = port.push_load();
            port.push_channel(SourceId(1), "ch-3", "Channel Three");
            let load2 = port.push_load();

            let store = test_store(&port);
            store.open(2);
            load1.send(sample_loaded()).ok();
            port.poll_tasks();

            // Choose "No guide data" (row 3): save is accepted and pending.
            store.tap(3);
            assert!(store.is_busy());
            assert_eq!(port.chosen.borrow().len(), 1);
            assert_eq!(port.chosen.borrow()[0].2, Choice::NoGuide);

            // Close and reopen while save is still in flight.
            store.close();
            store.open(2);
            load2.send(sample_loaded()).ok();
            port.poll_tasks();
            assert!(store.is_open());
            assert!(!store.is_busy());

            // When the retired save completes, it must neither close nor toast.
            port.complete_oldest_save(Applied::Now);
            assert!(store.is_open());
            assert!(port.notices.borrow().is_empty());
        });
        owner.dispose();
    }

    #[test]
    fn back_ends_typing_before_closing_and_disposing_owner_ignores_late_callbacks() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let port = Rc::new(FakePort::default());
        let (owner, store) = create_root(|| {
            port.push_channel(SourceId(1), "ch-3", "Channel Three");
            let load = port.push_load();
            let store = test_store(&port);
            store.open(2);
            load.send(sample_loaded()).ok();
            port.poll_tasks();

            store.set_typing(true);
            assert!(store.is_typing());
            assert!(store.back());
            assert!(store.is_open());
            assert!(!store.is_typing());

            // Start a save, then dispose the owner before the save finishes.
            store.tap(3);
            assert_eq!(port.chosen.borrow().len(), 1);
            store
        });

        owner.dispose();
        // Late callback and direct store calls after owner disposal must be safe no-ops.
        port.complete_oldest_save(Applied::Now);
        store.close();
        store.tap(1);
        store.set_query("ignored");
        store.set_typing(true);
        store.submit();
        assert!(!store.is_open());
        assert_eq!(store.channel_name(), None);
        assert_eq!(store.now_fact(), None);
        assert!(port.notices.borrow().is_empty());
    }

    #[test]
    fn now_fact_variants_and_happy_path_save_completion() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let port = Rc::new(FakePort::default());
            let store = test_store(&port);

            // 1. Bound override with unnamed channel falls back to epg_channel id.
            port.push_channel(SourceId(1), "ch-1", "Channel One");
            let load1 = port.push_load();
            store.open(0);
            load1
                .send(LoadedGuideData {
                    channels: vec![GuideChannel {
                        feed: iptv_epg::FeedId(1),
                        epg_channel: "raw.id".into(),
                        name: None,
                        assigned: true,
                    }],
                    feeds: vec![(iptv_epg::FeedId(1), "Main Guide".into())],
                    current: Current {
                        choice: Some(Choice::Channel {
                            feed: iptv_epg::FeedId(1),
                            epg_channel: "raw.id".into(),
                        }),
                        bound: Some((
                            iptv_epg::FeedId(1),
                            "raw.id".into(),
                            iptv_epg::MatchKind::Override,
                        )),
                        has_legacy_override: false,
                    },
                })
                .ok();
            port.poll_tasks();
            assert_eq!(
                store.now_fact(),
                Some(NowFact::Bound {
                    name: "raw.id".into(),
                    source: "Main Guide".into(),
                    is_override: true,
                })
            );
            assert_eq!(
                store.row_fact(4),
                Some(RowFact::Channel {
                    name: "raw.id".into(),
                    epg_channel: "raw.id".into(),
                    source: "Main Guide".into(),
                    assigned: true,
                })
            );
            assert!(store.row_is_current(4));
            assert!(!store.row_is_current(2));

            // 2. NoGuide choice and PendingOverride choice.
            port.push_channel(SourceId(1), "ch-2", "Channel Two");
            let load2 = port.push_load();
            store.open(1);
            load2
                .send(LoadedGuideData {
                    channels: sample_loaded().channels,
                    feeds: sample_loaded().feeds,
                    current: Current {
                        choice: Some(Choice::NoGuide),
                        bound: None,
                        has_legacy_override: false,
                    },
                })
                .ok();
            port.poll_tasks();
            assert_eq!(store.now_fact(), Some(NowFact::NoGuide));

            port.push_channel(SourceId(1), "ch-3", "Channel Three");
            let load3 = port.push_load();
            store.open(2);
            load3
                .send(LoadedGuideData {
                    channels: sample_loaded().channels,
                    feeds: sample_loaded().feeds,
                    current: Current {
                        choice: Some(Choice::Channel {
                            feed: iptv_epg::FeedId(9),
                            epg_channel: "pending".into(),
                        }),
                        bound: None,
                        has_legacy_override: false,
                    },
                })
                .ok();
            port.poll_tasks();
            assert_eq!(store.now_fact(), Some(NowFact::PendingOverride));

            // 3. Happy-path save completion emits notice, closes dialog, dismisses keyboard.
            store.tap(3); // No guide data
            assert!(store.is_busy());
            port.complete_oldest_save(Applied::Now);
            assert!(!store.is_open());
            assert_eq!(*port.notices.borrow(), vec![StoreNotice::GuideDataChanged]);
            assert_eq!(port.keyboard_dismissals.get(), 1);
        });
        owner.dispose();
    }

    #[test]
    fn pending_load_resolving_after_owner_disposal_is_ignored() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let port = Rc::new(FakePort::default());
        let load_tx = port.push_load();
        let (owner, store) = create_root(|| {
            port.push_channel(SourceId(1), "ch-1", "Channel One");
            let store = test_store(&port);
            store.open(0);
            port.poll_tasks();
            store
        });
        owner.dispose();
        load_tx.send(sample_loaded()).ok();
        port.poll_tasks();
        assert!(!store.is_open());
        assert!(port.notices.borrow().is_empty());
    }

    #[test]
    fn open_stays_open_when_channels_empty_if_channel_has_override() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let port = Rc::new(FakePort::default());
            port.push_channel(SourceId(1), "ch-1", "Channel One");
            let load_tx = port.push_load();

            let store = test_store(&port);
            store.open(0);
            load_tx
                .send(LoadedGuideData {
                    channels: Vec::new(),
                    feeds: Vec::new(),
                    current: Current {
                        choice: Some(Choice::Channel {
                            feed: iptv_epg::FeedId(9),
                            epg_channel: "removed.epg".into(),
                        }),
                        bound: None,
                        has_legacy_override: false,
                    },
                })
                .ok();
            port.poll_tasks();

            assert!(
                store.is_open(),
                "chooser must stay open so an existing override can be cleared"
            );
            assert!(port.notices.borrow().is_empty());
            assert_eq!(store.now_fact(), Some(NowFact::PendingOverride));
            // Automatic (row 2) is selectable and saves Choice::Automatic.
            store.tap(2);
            assert!(store.is_busy());
            assert_eq!(port.chosen.borrow().len(), 1);
            assert_eq!(port.chosen.borrow()[0].2, Choice::Automatic);

            // Unbound legacy/non-feed override also keeps the chooser open and
            // allows resetting to Automatic.
            port.push_channel(SourceId(1), "ch-2", "Channel Two");
            let legacy_tx = port.push_load();
            store.close();
            store.open(1);
            legacy_tx
                .send(LoadedGuideData {
                    channels: Vec::new(),
                    feeds: Vec::new(),
                    current: Current {
                        choice: None,
                        bound: None,
                        has_legacy_override: true,
                    },
                })
                .ok();
            port.poll_tasks();
            assert!(
                store.is_open(),
                "chooser must stay open for an unbound legacy override"
            );
            assert_eq!(store.now_fact(), Some(NowFact::PendingOverride));
            store.tap(2);
            assert!(store.is_busy());
            assert_eq!(port.chosen.borrow().len(), 2);
            assert_eq!(port.chosen.borrow()[1].2, Choice::Automatic);
        });
        owner.dispose();
    }

    #[test]
    fn leaving_typing_via_back_tap_or_keyboard_hidden_dismisses_keyboard() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let port = Rc::new(FakePort::default());
            port.push_channel(SourceId(1), "ch-3", "Channel Three");
            let load = port.push_load();

            let store = test_store(&port);
            store.open(2);
            load.send(sample_loaded()).ok();
            port.poll_tasks();

            // Back while typing ends typing and dismisses the keyboard.
            store.set_typing(true);
            assert!(store.back());
            assert!(store.is_open());
            assert!(!store.is_typing());
            assert_eq!(port.keyboard_dismissals.get(), 1);

            // System IME dismissal ends typing and dismisses/returns focus,
            // so the very next Back closes the chooser.
            store.set_typing(true);
            store.keyboard_hidden();
            assert!(!store.is_typing());
            assert_eq!(port.keyboard_dismissals.get(), 2);

            // Tapping Filter while typing ends typing and dismisses keyboard.
            store.set_typing(true);
            store.tap(1);
            assert!(!store.is_typing());
            assert_eq!(port.keyboard_dismissals.get(), 3);

            // Now a single Back closes the chooser cleanly.
            assert!(store.back());
            assert!(!store.is_open());
            assert_eq!(port.keyboard_dismissals.get(), 4);
            // Back when already closed returns false.
            assert!(!store.back());
        });
        owner.dispose();
    }

    #[test]
    fn assignment_presence_and_current_binding_precedence_preserve_empty_and_automatic_cases() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let port = Rc::new(FakePort::default());
            let store = test_store(&port);

            // 1. Choice::Automatic alone with no bound match or legacy override does not
            //    keep an empty chooser open.
            port.push_channel(SourceId(1), "ch-auto", "Auto Channel");
            let auto_empty = port.push_load();
            store.open(0);
            auto_empty
                .send(LoadedGuideData {
                    channels: Vec::new(),
                    feeds: Vec::new(),
                    current: Current {
                        choice: Some(Choice::Automatic),
                        bound: None,
                        has_legacy_override: false,
                    },
                })
                .ok();
            port.poll_tasks();
            assert!(!store.is_open());
            assert_eq!(
                port.notices.borrow().last().cloned(),
                Some(StoreNotice::NoGuideDataStored)
            );

            // 2. Choice::NoGuide beats a stale bound override and stays open with no
            //    candidates so the viewer can switch back to Automatic or close with Back.
            port.push_channel(SourceId(1), "ch-noguide", "No Guide Channel");
            let noguide_tx = port.push_load();
            store.open(1);
            noguide_tx
                .send(LoadedGuideData {
                    channels: Vec::new(),
                    feeds: vec![(iptv_epg::FeedId(1), "Main Guide".into())],
                    current: Current {
                        choice: Some(Choice::NoGuide),
                        bound: Some((
                            iptv_epg::FeedId(1),
                            "stale.epg".into(),
                            iptv_epg::MatchKind::Override,
                        )),
                        has_legacy_override: true,
                    },
                })
                .ok();
            port.poll_tasks();
            assert!(store.is_open());
            assert_eq!(store.now_fact(), Some(NowFact::NoGuide));
            assert!(store.back());
            assert!(!store.is_open());

            // 3. Automatic bound match uses catalog channel name + feed title and marks
            //    is_override = false; when bound id is absent from channels, falls back to id.
            port.push_channel(SourceId(1), "ch-bound", "Bound Channel");
            let bound_tx = port.push_load();
            store.open(2);
            let mut loaded = sample_loaded();
            loaded.current = Current {
                choice: Some(Choice::Automatic),
                bound: Some((
                    iptv_epg::FeedId(1),
                    "one".into(),
                    iptv_epg::MatchKind::TvgId,
                )),
                has_legacy_override: false,
            };
            bound_tx.send(loaded).ok();
            port.poll_tasks();
            assert_eq!(
                store.now_fact(),
                Some(NowFact::Bound {
                    name: "Guide One".into(),
                    source: "Main Guide".into(),
                    is_override: false,
                })
            );

            port.push_channel(SourceId(1), "ch-missing-bound", "Missing Bound Channel");
            let missing_bound_tx = port.push_load();
            store.close();
            store.open(3);
            missing_bound_tx
                .send(LoadedGuideData {
                    channels: Vec::new(),
                    feeds: Vec::new(),
                    current: Current {
                        choice: None,
                        bound: Some((
                            iptv_epg::FeedId(7),
                            "missing.id".into(),
                            iptv_epg::MatchKind::Name,
                        )),
                        has_legacy_override: false,
                    },
                })
                .ok();
            port.poll_tasks();
            assert!(store.is_open());
            assert_eq!(
                store.now_fact(),
                Some(NowFact::Bound {
                    name: "missing.id".into(),
                    source: String::new(),
                    is_override: false,
                })
            );
        });
        owner.dispose();
    }
}
