//! Favorite and recently watched channels, kept in the store (its
//! `favorites` and `watch_history` tables), so they survive refreshes and
//! restarts. `Ui::favorites` holds their catalog channels on screen (stars,
//! search ranking); the Favorites and Recently watched lists are built from
//! here (`lists.rs`).
//!
//! # One favorites list
//!
//! Every playlist's favorites are one list in one order. A Favorites view
//! (one playlist, or All playlists) shows the list filtered to the
//! favorites it can show, and a reorder in a view trades places among the
//! favorites it shows ([`Favorites::place`]): every other favorite (another
//! playlist's, a hidden playlist's, one whose channel is missing from the
//! latest update) keeps its place.
//!
//! The list in memory is the truth. It is read once from the store (the
//! first time a guide is prepared after a reset), and every edit is applied
//! to it at once and queued as the same operation for the store's writer
//! lane, where queued edits commit together in order. Memory and store
//! start from the same list and apply the same operations in the same
//! order, so they agree. When a commit fails, its edits are dropped and the
//! saved list, read right after on the same lane, is installed with the
//! edits still queued replayed onto it. Results from the writer lane are
//! handled in the order they were queued.
//!
//! Watch history goes to one writer thread in order (on a host without
//! workers, a browser, to the store's writer lane, [`queue_on_writer`]).
//! The synthetic guide keeps everything in memory only.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use crate::error::AdapterError as StoreError;
pub(crate) use crate::store_service::{Counted, UNSAVED_EDITS};
use crate::store_service::{FavoriteKey, FavoriteOp, FavoriteWrite, OpQueue, Settled};
use iptv_core::favorites::{Favorites, KeyIndex, Recent, diff};
use iptv_core::guide::Schedule;
use iptv_library::SourceId;
#[cfg(all(test, feature = "native"))]
use iptv_providers::model::ContentKind;
#[cfg(all(test, feature = "native"))]
use iptv_store_sqlite::Store;

/// Notices for favorite edits the store could not save.
pub(crate) const ORDER_NOT_SAVED: &str =
    iptv_core::message::key("Couldn't save the order. Try again.");
pub(crate) const CHANGE_NOT_SAVED: &str =
    iptv_core::message::key("Couldn't save the favorite change.");
pub(crate) const MISSING_NOT_REMOVED: &str =
    iptv_core::message::key("Couldn't remove the missing favorites. Try again.");
pub(crate) const DELETE_NOT_DONE: &str =
    iptv_core::message::key("Couldn't delete the playlist. Try again.");

/// The owner of favorites starred while no playlist is on screen (the
/// synthetic guide): kept in memory only. Stored playlist ids start at 1.
const SYNTHETIC: SourceId = SourceId(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Load {
    /// Not read since the last reset.
    #[default]
    Unloaded,
    Loading,
    Loaded,
}

/// An awaited edit, or a barrier over the edits made before it.
struct Waiter {
    /// The first edit not settled when it was registered.
    from: u64,
    /// The last edit it covers.
    through: u64,
    ok: bool,
    done: futures_channel::oneshot::Sender<bool>,
}

/// Something queued on the store's writer lane for favorites, by the order
/// it was queued in ([`Lane`]).
enum LaneResult {
    Drain(Result<Option<Settled>, StoreError>),
    /// The saved list, with the last edit committed when it was read.
    Snapshot {
        initial: bool,
        loaded: Result<crate::store_service::FavoritesLoaded, StoreError>,
    },
    Missing {
        generation: u64,
        missing: Result<Vec<FavoriteKey>, StoreError>,
    },
}

#[derive(Default)]
struct Lane {
    next: u64,
    handled: u64,
    ready: BTreeMap<u64, LaneResult>,
}

#[derive(Default)]
pub(crate) struct State {
    source: Option<SourceId>,
    combined_sources: Vec<SourceId>,
    /// The one favorites list, every playlist's.
    list: Favorites<FavoriteKey>,
    /// Live Undo actions, invalidated by the next membership edit to their key.
    pending_undos: Vec<(FavoriteKey, Weak<()>)>,
    load: Load,
    /// Edits made before the list was read: applied to `list`, sent once
    /// the read installs.
    held: Vec<(u64, FavoriteOp)>,
    /// Edits sent to the writer lane and not yet settled, in order.
    unsettled: VecDeque<(u64, FavoriteOp)>,
    next_op: u64,
    ops: Arc<Mutex<OpQueue>>,
    lane: Lane,
    waiters: Vec<Waiter>,
    /// Each playlist's uid ([`iptv_store_sqlite::Store::source_uids`]).
    uids: HashMap<SourceId, String>,
    /// Playlists being deleted: shown nowhere, edits naming them refused.
    leaving: BTreeSet<SourceId>,
    /// Deleted playlists, by id and uid: a saved list read before the delete
    /// and handled after it must not bring their favorites back.
    forgotten: Vec<(SourceId, String)>,
    /// The saved list could not be read after a failed commit: edits are
    /// refused until a read succeeds.
    read_only: bool,
    /// A notice for a failed edit was shown and no edit has committed since.
    notified: bool,
    /// Favorites missing from their playlists' latest updates, as last counted.
    missing: Vec<FavoriteKey>,
    /// Sets of missing favorites the person dismissed the notice for, by
    /// fingerprint: the notice comes back when the set changes.
    dismissed: BTreeSet<u64>,
    missing_requested: u64,
    missing_pending: bool,
    missing_dirty: bool,
    /// A batch came back busy and has not committed or failed yet: count
    /// the missing favorites again once it does.
    busy_outstanding: bool,
    /// Identity of this list's owner since the last reset.
    epoch: Rc<()>,
    recent: Recent,
    /// Each cooperative clear tracks playback since it was queued.
    recent_clears: Vec<Weak<RecentClear>>,
    history_revision: u64,
    /// The catalog on screen, by key.
    index: KeyIndex,
    /// The source has movies or shows.
    has_vod: bool,
    /// Some enabled source has movies or shows (the cross-source shelves).
    any_vod: bool,
    /// Reset identity and request order. Only a successful application advances
    /// authority: a newer failed read must not suppress an older valid result.
    vod_epoch: Rc<()>,
    vod_requested: u64,
    vod_applied: u64,
    writer: Option<mpsc::Sender<Write>>,
    unsaved: Arc<AtomicUsize>,
    /// A write queued on the store's writer lane failed since the last barrier
    /// (hosts without workers).
    failed: Arc<AtomicBool>,
    /// Busy retries wait on this instead of the host's timer: a test drives
    /// them by hand. It outlives a reset.
    #[cfg(test)]
    retry_clock: Option<RetryClock>,
}

struct RecentClear {
    sources: Vec<SourceId>,
    watched: std::cell::RefCell<BTreeSet<FavoriteKey>>,
}

#[cfg(test)]
type RetryClock = Rc<dyn Fn(std::time::Duration) -> crate::LocalTask>;

impl State {
    fn reset(&mut self) {
        // A previous root's epoch-bound writer must not accept more writes.
        // Keep tracking its outstanding writes until they finish. Favorite
        // edits already queued on the store's writer lane still commit
        // there, before this owner's first read of the list.
        *self = Self {
            index: std::mem::take(&mut self.index),
            unsaved: self.unsaved.clone(),
            #[cfg(test)]
            retry_clock: self.retry_clock.take(),
            ..Self::default()
        };
    }

    fn send(&mut self, services: crate::store_service::Services, write: Write) {
        if self.writer.is_none() {
            let (tx, rx) = mpsc::channel();
            let unsaved = self.unsaved.clone();
            // The writer belongs to this owner's application epoch.
            let execution = services.ports().execution.clone();
            if let Err(error) = execution.worker(
                "iptv-favorites".into(),
                Box::new(move || write_all(&services, rx, unsaved)),
            ) {
                // Nothing is cached or counted: the next change tries again,
                // and reads do not wait for a write no writer has.
                log::error!("iptv favorites: cannot start the writer: {error}");
                return;
            }
            self.writer = Some(tx);
        }
        let tx = self.writer.as_ref().expect("the writer was started");
        if !matches!(write, Write::Barrier(_) | Write::Shutdown(_)) {
            self.unsaved.fetch_add(1, Ordering::AcqRel);
        }
        if tx.send(write).is_err() {
            log::warn!("iptv favorites: the writer stopped");
        }
        // A write that never reached the thread is never saved; it stays
        // counted, so reads keep going behind the writer's queue.
    }

    pub(crate) fn with_catalog(catalog: &dyn Schedule) -> Self {
        Self {
            index: KeyIndex::build(catalog),
            ..Self::default()
        }
    }

    /// The key a favorite has in the view on screen: the channel's own key
    /// with one playlist shown, the combined key with All playlists.
    fn view_key(&self, (source, channel): &FavoriteKey) -> Option<String> {
        if self.leaving.contains(source) {
            return None;
        }
        if self.synthetic() {
            return (*source == SYNTHETIC).then(|| channel.clone());
        }
        if self.source == Some(*source) {
            Some(channel.clone())
        } else if self.source.is_none() && self.combined_sources.contains(source) {
            Some(iptv_guide::combined::qualified_key(source.0, channel))
        } else {
            None
        }
    }

    /// No playlist is on screen: the synthetic guide.
    fn synthetic(&self) -> bool {
        self.source.is_none() && self.combined_sources.is_empty()
    }

    /// The favorite a view key names, if its playlist is on screen.
    fn owner_of(&self, key: &str) -> Option<FavoriteKey> {
        let owned = if self.synthetic() {
            (SYNTHETIC, key.to_owned())
        } else if let Some(source) = self.source {
            (source, key.to_owned())
        } else {
            let (s, k) = iptv_guide::combined::split_key(key)?;
            let source = SourceId(s);
            if !self.combined_sources.contains(&source) {
                return None;
            }
            (source, k.to_owned())
        };
        (!self.leaving.contains(&owned.0)).then_some(owned)
    }

    /// The favorites the view on screen shows, in order: those of a shown
    /// playlist whose channel is in the catalog.
    fn shown(&self) -> Vec<(FavoriteKey, String)> {
        self.list
            .keys()
            .iter()
            .filter_map(|key| {
                let view = self.view_key(key)?;
                self.index.get(&view).is_some().then(|| (key.clone(), view))
            })
            .collect()
    }

    /// The favorites the view on screen shows, as the guide lists them:
    /// [`State::shown`] less the channels the person hid.
    fn visible(&self, catalog: &dyn Schedule) -> Vec<(FavoriteKey, String)> {
        self.list
            .keys()
            .iter()
            .filter_map(|key| {
                let view = self.view_key(key)?;
                let channel = self.index.get(&view)?;
                (!catalog.channel_hidden(channel)).then(|| (key.clone(), view))
            })
            .collect()
    }

    /// Installs a list read on the writer lane with the playlists' uids at
    /// that time: a deleted playlist's favorites in it are forgotten.
    fn install_saved(&mut self, saved: crate::store_service::FavoritesLoaded) {
        // Deleted playlists' identities go before the replay: a later edit
        // for a new playlist given the same id must not meet the old uid.
        let gone: Vec<SourceId> = saved
            .uids
            .iter()
            .filter(|(source, uid)| self.forgotten.contains(&(*source, uid.clone())))
            .map(|(source, _)| *source)
            .collect();
        self.uids = saved
            .uids
            .into_iter()
            .filter(|(source, _)| !gone.contains(source))
            .collect();
        let favorites = saved
            .favorites
            .into_iter()
            .filter(|(source, _)| !gone.contains(source))
            .collect();
        self.install_snapshot(favorites, saved.committed);
    }

    /// Playlists' uids read on the reader, which may predate a delete.
    fn learn_uids(&mut self, uids: Vec<(SourceId, String)>) {
        for (source, uid) in uids {
            if !self.forgotten.contains(&(source, uid.clone())) {
                self.uids.insert(source, uid);
            }
        }
    }

    /// Drops what a saved list read before a playlist's delete still has of
    /// that playlist.
    fn drop_forgotten(&mut self) {
        let forgotten: Vec<SourceId> = self
            .forgotten
            .iter()
            .filter(|(source, uid)| self.uids.get(source) == Some(uid))
            .map(|(source, _)| *source)
            .collect();
        for source in forgotten {
            self.uids.remove(&source);
            self.list.remove_where(|(id, _)| *id == source);
        }
    }

    fn channels(&self) -> Vec<usize> {
        self.list
            .keys()
            .iter()
            .filter_map(|key| self.index.get(&self.view_key(key)?))
            .collect()
    }

    fn uid(&self, source: SourceId) -> Option<String> {
        self.uids.get(&source).cloned()
    }

    fn set_op(&self, (source, channel): FavoriteKey, on: bool) -> FavoriteOp {
        FavoriteOp::Set {
            uid: self.uid(source),
            source,
            channel,
            on,
        }
    }

    fn place_op(&self, view: Vec<FavoriteKey>) -> FavoriteOp {
        FavoriteOp::Place {
            view: view
                .into_iter()
                .map(|(source, channel)| (source, self.uid(source), channel))
                .collect(),
        }
    }

    /// Whether an edit for `source` with `uid` still applies here, as the
    /// store decides ([`iptv_store_sqlite::Store::apply_favorite_ops`]).
    fn applies(&self, source: SourceId, uid: &Option<String>) -> bool {
        match (self.uids.get(&source), uid) {
            (Some(known), Some(uid)) => known == uid,
            _ => true,
        }
    }

    fn apply(&mut self, op: &FavoriteOp) {
        match op {
            FavoriteOp::Set {
                source,
                uid,
                channel,
                on,
            } => {
                if self.applies(*source, uid) {
                    self.list.set(&(*source, channel.clone()), *on);
                }
            }
            FavoriteOp::Place { view } => {
                let view: Vec<FavoriteKey> = view
                    .iter()
                    .filter(|(source, uid, _)| self.applies(*source, uid))
                    .map(|(source, _, channel)| (*source, channel.clone()))
                    .collect();
                self.list.place(&view);
            }
            FavoriteOp::RemoveMissing {
                source,
                uid,
                channel,
            } => {
                if self.applies(*source, uid) {
                    self.list.set(&(*source, channel.clone()), false);
                }
            }
        }
    }

    fn first_unsettled(&self) -> u64 {
        let held = self.held.first().map(|(id, _)| *id);
        let sent = self.unsettled.front().map(|(id, _)| *id);
        held.into_iter()
            .chain(sent)
            .min()
            .unwrap_or(self.next_op + 1)
    }

    /// Settles the edits through `through`: `ok` when they committed.
    fn settle(&mut self, through: u64, ok: bool) {
        while self.unsettled.front().is_some_and(|(id, _)| *id <= through) {
            self.unsettled.pop_front();
        }
        let first = self.first_unsettled();
        for waiter in &mut self.waiters {
            if !ok && waiter.from <= through {
                waiter.ok = false;
            }
        }
        let (done, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.waiters)
            .into_iter()
            .partition(|waiter| waiter.through < first);
        self.waiters = waiting;
        for waiter in done {
            let _ = waiter.done.send(waiter.ok);
        }
    }

    /// Fails every waiter (the list could not be read).
    fn fail_waiters(&mut self) {
        for waiter in std::mem::take(&mut self.waiters) {
            let _ = waiter.done.send(false);
        }
    }

    /// Installs a saved list that has every edit through `committed`, and
    /// replays the edits still unsettled after it.
    fn install_snapshot(&mut self, saved: Vec<FavoriteKey>, committed: u64) {
        self.list = Favorites::from_keys(saved);
        let replay: Vec<FavoriteOp> = self
            .unsettled
            .iter()
            .filter(|(id, _)| *id > committed)
            .map(|(_, op)| op.clone())
            .collect();
        for op in &replay {
            self.apply(op);
        }
    }
}

type PendingWrite = FavoriteWrite;

struct VodRequest {
    epoch: Rc<()>,
    revision: u64,
}

/// Reserve before queuing work, independently from the newest applied result.
fn begin_vod_request(owner: &super::Runtime) -> VodRequest {
    owner.organization.favorites().with(|state| {
        let mut state = state.borrow_mut();
        state.vod_requested = match state.vod_requested.checked_add(1) {
            Some(next) => next,
            None => {
                state.vod_epoch = Rc::new(());
                state.vod_applied = 0;
                1
            }
        };
        VodRequest {
            epoch: state.vod_epoch.clone(),
            revision: state.vod_requested,
        }
    })
}

/// Even an unchanged successful result fences older reads. An error/unknown
/// result never reaches here and cannot discard valid work still in flight.
fn apply_vod_availability(state: &mut State, request: &VodRequest, any_vod: bool) -> bool {
    if !Rc::ptr_eq(&state.vod_epoch, &request.epoch) || request.revision <= state.vod_applied {
        return false;
    }
    state.vod_applied = request.revision;
    let changed = state.any_vod != any_vod;
    state.any_vod = any_vod;
    changed
}

/// Refresh just the cross-source availability, leaving the guide and its
/// favorites intact. Policy/deletion callers await this nonblocking read;
/// completed background imports schedule it. Errors retain the last good value.
pub(crate) fn refresh_vod_availability(
    owner: &Rc<super::Runtime>,
) -> impl std::future::Future<Output = ()> + use<> {
    let request = begin_vod_request(owner);
    let services = owner.services();
    let read = services.favorites().any_enabled_vod();
    let owner = owner.clone();
    async move {
        let Ok(any_vod) = read.await else { return };
        if !services.is_current() {
            return;
        }
        let changed = owner
            .organization
            .favorites()
            .with(|state| apply_vod_availability(&mut state.borrow_mut(), &request, any_vod));
        if changed {
            publish(&owner);
        }
    }
}

/// A store write for watch history, in the order made.
enum Write {
    ClearHistory,
    ClearRecent(Vec<SourceId>),
    Barrier(futures_channel::oneshot::Sender<bool>),
    Shutdown(mpsc::Sender<bool>),
    Watched {
        source: SourceId,
        key: String,
        at: i64,
    },
    WatchTime {
        source: SourceId,
        key: String,
        elapsed_ms: u64,
    },
}

/// Writes sent to the writer thread and not yet committed (or dropped with
/// their deleted playlist).
fn unsaved(owner: &super::Runtime) -> Arc<AtomicUsize> {
    owner.organization.favorites().borrow().unsaved.clone()
}

fn cooperative_failure(owner: &super::Runtime) -> Arc<AtomicBool> {
    owner.organization.favorites().borrow().failed.clone()
}

/// A new app root reads the persisted lists again, including an applied
/// restore.
pub fn reset(owner: &super::Runtime) {
    finish_queue(owner);
    owner.organization.favorites().borrow_mut().reset();
}

/// The store is being replaced (a corrupt library set aside, a backup
/// restored in its place): the favorites read from it, and edits queued for
/// it, go with it. Nothing is written to the store being replaced.
pub(crate) fn discard(owner: &super::Runtime) {
    let ops = owner
        .organization
        .favorites()
        .with(|state| state.borrow().ops.clone());
    {
        let mut queue = ops.lock().unwrap_or_else(|e| e.into_inner());
        queue.ops.clear();
        queue.retry_pending = false;
        queue.finishing = true;
        queue.discarded = true;
    }
    owner.organization.favorites().borrow_mut().reset();
}

/// The owner of the favorite edit queue is going: one last drain on the
/// writer lane commits whatever it holds, also edits that wait on a busy
/// retry's timer. It runs after the drains queued
/// before it and before anything queued after (a new owner's first read).
fn finish_queue(owner: &super::Runtime) {
    let (ops, unsettled) = owner.organization.favorites().with(|state| {
        let state = state.borrow();
        (state.ops.clone(), !state.unsettled.is_empty())
    });
    ops.lock().unwrap_or_else(|e| e.into_inner()).finishing = true;
    // Only with edits not yet settled: queued, waiting on a timer, or taken
    // by a drain that may yet put them back (busy) after this. Its result
    // belongs to no owner: what it commits is read back.
    if unsettled {
        drop(owner.services().favorites().drain(ops, false));
    }
}

// ---------------------------------------------------------------------------
// The writer lane

/// Queues `request` on the store's writer lane for favorites. Results are
/// handled in the order queued, which is the order the lane runs them in.
fn on_lane<F>(owner: &Rc<super::Runtime>, request: F)
where
    F: std::future::Future<Output = LaneResult> + 'static,
{
    let (seq, epoch) = owner.organization.favorites().with(|state| {
        let mut state = state.borrow_mut();
        state.lane.next += 1;
        (state.lane.next, state.epoch.clone())
    });
    let task_owner = owner.clone();
    let spawned = owner.try_spawn(async move {
        let result = request.await;
        let owner = task_owner;
        let current = owner.organization.favorites().with(|state| {
            let mut state = state.borrow_mut();
            if !Rc::ptr_eq(&state.epoch, &epoch) {
                return false;
            }
            state.lane.ready.insert(seq, result);
            true
        });
        if current {
            handle_lane(&owner);
        }
    });
    if !spawned {
        // No task host: nothing can deliver the result. Count it handled
        // so later results are not held behind it.
        owner.organization.favorites().with(|state| {
            let mut state = state.borrow_mut();
            if state.lane.handled + 1 == seq {
                state.lane.handled = seq;
            }
        });
    }
}

fn handle_lane(owner: &Rc<super::Runtime>) {
    let mut changed = false;
    let mut notice = None;
    let mut missing_again = false;
    loop {
        let next = owner.organization.favorites().with(|state| {
            let mut state = state.borrow_mut();
            let seq = state.lane.handled + 1;
            let result = state.lane.ready.remove(&seq)?;
            state.lane.handled = seq;
            Some(result)
        });
        let Some(result) = next else { break };
        let services = owner.services();
        // What to do once the state is no longer borrowed.
        let (mut read_again, mut send) = (false, false);
        let mut retry = None;
        owner.organization.favorites().with(|state| {
            let mut state = state.borrow_mut();
            match result {
                LaneResult::Drain(Ok(None)) => {}
                LaneResult::Drain(Ok(Some(Settled::Committed {
                    through,
                    skipped,
                    kept,
                    saved,
                }))) => {
                    state.settle(through, true);
                    state.notified = false;
                    if std::mem::take(&mut state.busy_outstanding) {
                        missing_again = true;
                    }
                    // A removal kept a favorite whose channel came back
                    // before it committed: install the list read right
                    // after the commit, with later edits replayed.
                    match saved {
                        Some(saved) => {
                            state.install_saved(saved);
                            state.read_only = false;
                            changed = true;
                            missing_again = true;
                        }
                        None if !kept.is_empty() => read_again = true,
                        None => {}
                    }
                    // The store skipped edits for a playlist memory still
                    // has: they disagree. Read the list again.
                    read_again |= skipped
                        .iter()
                        .any(|id| state.uids.contains_key(id) && !state.leaving.contains(id));
                }
                LaneResult::Drain(Ok(Some(Settled::Busy { attempt }))) => {
                    retry = (attempt > 0).then_some(attempt);
                    // A count may run before they commit: count again after.
                    state.busy_outstanding = true;
                }
                LaneResult::Drain(Ok(Some(Settled::Failed { through, snapshot }))) => {
                    state.busy_outstanding = false;
                    state.settle(through, false);
                    match snapshot {
                        Some(saved) => state.install_saved(saved),
                        None => state.read_only = true,
                    }
                    changed = true;
                    missing_again = true;
                    if !std::mem::replace(&mut state.notified, true) {
                        notice = Some(CHANGE_NOT_SAVED);
                    }
                }
                LaneResult::Drain(Err(error)) => {
                    if !services.is_current() {
                        return;
                    }
                    // The drain never ran: its edits were not committed and
                    // the saved list cannot be read now.
                    log::warn!("iptv favorites: could not save ({error})");
                    let taken: Vec<u64> = {
                        let mut queue = state.ops.lock().unwrap_or_else(|e| e.into_inner());
                        queue.draining = false;
                        // No retry is owed for what is dropped here.
                        queue.retry_pending = false;
                        queue.busy = 0;
                        queue.ops.drain(..).map(|(id, _)| id).collect()
                    };
                    let through = taken
                        .last()
                        .copied()
                        .unwrap_or_else(|| state.unsettled.back().map_or(0, |(id, _)| *id));
                    state.settle(through, false);
                    state.read_only = true;
                    if !std::mem::replace(&mut state.notified, true) {
                        notice = Some(CHANGE_NOT_SAVED);
                    }
                }
                LaneResult::Snapshot { initial, loaded } => match loaded {
                    Ok(loaded) => {
                        state.notified = false;
                        if initial {
                            state.uids = loaded.uids.into_iter().collect();
                            install_initial(&mut state, loaded.favorites);
                            state.drop_forgotten();
                            send = true;
                        } else {
                            state.install_saved(loaded);
                            state.read_only = false;
                        }
                        changed = true;
                        missing_again = true;
                    }
                    Err(error) => {
                        log::warn!("iptv favorites: could not read the saved favorites ({error})");
                        if initial {
                            // Edits held for the read are not saved, and are
                            // said not to be: none may be saved later.
                            state.load = Load::Unloaded;
                            if !state.held.is_empty()
                                && !std::mem::replace(&mut state.notified, true)
                            {
                                notice = Some(CHANGE_NOT_SAVED);
                            }
                            state.held.clear();
                            state.list = Favorites::default();
                        } else {
                            state.read_only = true;
                        }
                        state.fail_waiters();
                        changed = true;
                    }
                },
                LaneResult::Missing {
                    generation,
                    missing,
                } => {
                    state.missing_pending = false;
                    if let Ok(missing) = missing
                        && generation == state.missing_requested
                    {
                        changed |= state.missing != missing;
                        state.missing = missing;
                    }
                    if std::mem::take(&mut state.missing_dirty) {
                        missing_again = true;
                    }
                }
            }
        });
        if send {
            send_held(owner);
            // A barrier over no edits resolves once the read installs.
            owner
                .organization
                .favorites()
                .with(|state| state.borrow_mut().settle(0, true));
        }
        if let Some(attempt) = retry {
            retry_drain(owner, attempt);
        }
        if read_again {
            log::warn!("iptv favorites: saved favorites differ; reading them again");
            missing_again = true;
            resync(owner);
        }
    }
    if missing_again {
        count_missing(owner);
    }
    if changed {
        publish(owner);
        owner.emit(super::RuntimeEvent::FavoriteOrderChanged);
    }
    if let Some(notice) = notice {
        owner.emit(super::RuntimeEvent::Notify(notice));
    }
}

fn synthetic_op(op: &FavoriteOp) -> bool {
    match op {
        FavoriteOp::Set { source, .. } => *source == SYNTHETIC,
        FavoriteOp::Place { view } => view.iter().all(|(source, _, _)| *source == SYNTHETIC),
        FavoriteOp::RemoveMissing { source, .. } => *source == SYNTHETIC,
    }
}

/// The database was busy: drains again after a wait, without holding the
/// writer lane meanwhile.
fn retry_drain(owner: &Rc<super::Runtime>, attempt: u32) {
    let epoch = owner
        .organization
        .favorites()
        .with(|state| state.borrow().epoch.clone());
    let delay = retry_wait(owner, busy_backoff(attempt));
    let task_owner = owner.clone();
    owner.spawn(async move {
        delay.await;
        let owner = task_owner;
        let (current, ops) = owner.organization.favorites().with(|state| {
            let state = state.borrow();
            (Rc::ptr_eq(&state.epoch, &epoch), state.ops.clone())
        });
        if current {
            let drain = owner.services().favorites().drain(ops, true);
            on_lane(&owner, async move { LaneResult::Drain(drain.await) });
        }
    });
}

/// How long busy retry `attempt` (from 1) waits: the schedule's step, and
/// its last step past the end. The store allows only as many retries as the
/// schedule has steps, so the waits are bounded.
fn busy_backoff(attempt: u32) -> std::time::Duration {
    use crate::store_service::BUSY_BACKOFF_MS;
    let index = (attempt.max(1) as usize - 1).min(BUSY_BACKOFF_MS.len() - 1);
    std::time::Duration::from_millis(BUSY_BACKOFF_MS[index])
}

fn retry_wait(
    owner: &Rc<super::Runtime>,
    wait: std::time::Duration,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()>>> {
    #[cfg(test)]
    if let Some(clock) = owner
        .organization
        .favorites()
        .with(|state| state.borrow().retry_clock.clone())
    {
        return clock(wait);
    }
    Box::pin(owner.delay(wait))
}

fn install_initial(state: &mut State, saved: Vec<FavoriteKey>) {
    // Edits made before the read are replayed onto it, then sent. The
    // synthetic guide's stay in memory only, and go with it.
    state.list = Favorites::from_keys(saved);
    let held: Vec<_> = std::mem::take(&mut state.held)
        .into_iter()
        .filter(|(_, op)| !synthetic_op(op))
        .collect();
    for (_, op) in &held {
        state.apply(op);
    }
    state.held = held;
    state.load = Load::Loaded;
}

/// Sends the edits held back while the list was read.
fn send_held(owner: &Rc<super::Runtime>) {
    let held = owner
        .organization
        .favorites()
        .with(|state| std::mem::take(&mut state.borrow_mut().held));
    enqueue_all(owner, held);
}

/// Reads the saved list again, after every edit queued so far, and
/// installs it with the edits made after replayed onto it.
pub(crate) fn resync(owner: &Rc<super::Runtime>) {
    let ops = owner
        .organization
        .favorites()
        .with(|state| state.borrow().ops.clone());
    let load = owner.services().favorites().load(ops);
    on_lane(owner, async move {
        LaneResult::Snapshot {
            initial: false,
            loaded: load.await,
        }
    });
}

fn enqueue_all(owner: &Rc<super::Runtime>, ops: Vec<(u64, FavoriteOp)>) {
    if ops.is_empty() {
        return;
    }
    let schedule = owner.organization.favorites().with(|state| {
        let mut state = state.borrow_mut();
        state.unsettled.extend(ops.iter().cloned());
        let mut queue = state.ops.lock().unwrap_or_else(|e| e.into_inner());
        queue.ops.extend(ops);
        !std::mem::replace(&mut queue.draining, true)
    });
    if schedule {
        let ops = owner
            .organization
            .favorites()
            .with(|state| state.borrow().ops.clone());
        let drain = owner.services().favorites().drain(ops, false);
        on_lane(owner, async move { LaneResult::Drain(drain.await) });
    }
}

/// Reads the saved list if no read has installed since the last reset.
/// Resolves once it is installed; false if it could not be read.
fn ensure_loaded(owner: &Rc<super::Runtime>) -> impl std::future::Future<Output = bool> + use<> {
    let (start, wait) = owner.organization.favorites().with(|state| {
        let mut state = state.borrow_mut();
        match state.load {
            Load::Loaded => (false, None),
            load => {
                let (done, wait) = futures_channel::oneshot::channel();
                let from = state.first_unsettled();
                let through = state.next_op;
                state.waiters.push(Waiter {
                    from,
                    through,
                    ok: true,
                    done,
                });
                state.load = Load::Loading;
                (load == Load::Unloaded, Some(wait))
            }
        }
    });
    if start {
        let ops = owner
            .organization
            .favorites()
            .with(|state| state.borrow().ops.clone());
        let load = owner.services().favorites().load(ops);
        on_lane(owner, async move {
            LaneResult::Snapshot {
                initial: true,
                loaded: load.await,
            }
        });
    }
    let owner = owner.clone();
    async move {
        let Some(wait) = wait else { return true };
        // A waiter registered with no edits resolves when the read installs
        // (`install_initial` runs `settle` through `send_held`'s edits).
        let ok = wait.await.unwrap_or(false);
        let loaded = owner
            .organization
            .favorites()
            .with(|state| state.borrow().load == Load::Loaded);
        ok || loaded
    }
}

/// Applies `op` to the list now and queues it for the store. With
/// `awaited`, resolves once it is settled: true when it committed.
fn issue(
    owner: &Rc<super::Runtime>,
    op: FavoriteOp,
    awaited: bool,
) -> Option<futures_channel::oneshot::Receiver<bool>> {
    issue_all(owner, vec![op], awaited)
}

/// Applies `ops` to the list now and queues them for the store together,
/// so they commit in one transaction or not at all. With `awaited`,
/// resolves once they are settled: true when they committed. An edit made
/// before an unrelated failure does not make them fail.
fn issue_all(
    owner: &Rc<super::Runtime>,
    ops: Vec<FavoriteOp>,
    awaited: bool,
) -> Option<futures_channel::oneshot::Receiver<bool>> {
    let ready = |ok: bool| {
        awaited.then(|| {
            let (done, wait) = futures_channel::oneshot::channel();
            let _ = done.send(ok);
            wait
        })
    };
    let outcome = owner.organization.favorites().with(|state| {
        let mut state = state.borrow_mut();
        if state.read_only {
            return Err(());
        }
        let mut stored = Vec::new();
        for op in ops {
            if let FavoriteOp::Set {
                source, channel, ..
            }
            | FavoriteOp::RemoveMissing {
                source, channel, ..
            } = &op
            {
                state
                    .pending_undos
                    .retain(|((saved_source, saved_channel), ticket)| {
                        ticket.strong_count() > 0
                            && (saved_source != source || saved_channel != channel)
                    });
            }
            state.apply(&op);
            // The synthetic guide's edits stay in memory: nothing to save
            // or wait for, and no id, so they settle no edit before them.
            if synthetic_op(&op) {
                continue;
            }
            if matches!(
                op,
                FavoriteOp::Set { on: false, .. } | FavoriteOp::RemoveMissing { .. }
            ) {
                state.missing_dirty = true;
            }
            state.next_op += 1;
            stored.push((state.next_op, op));
        }
        let (Some(&(first, _)), Some(&(last, _))) = (stored.first(), stored.last()) else {
            return Ok((Vec::new(), None, false, false));
        };
        let wait = awaited.then(|| {
            let (done, wait) = futures_channel::oneshot::channel();
            state.waiters.push(Waiter {
                from: first,
                through: last,
                ok: true,
                done,
            });
            wait
        });
        let loaded = state.load == Load::Loaded;
        let unloaded = state.load == Load::Unloaded;
        if !loaded {
            state.held.extend(stored.iter().cloned());
        }
        Ok((stored, wait, loaded, unloaded))
    });
    let Ok((stored, wait, loaded, unloaded)) = outcome else {
        // The saved list could not be read after a failure: refuse, and
        // try the read again.
        owner.emit(super::RuntimeEvent::Notify(CHANGE_NOT_SAVED));
        resync(owner);
        return ready(false);
    };
    if loaded {
        enqueue_all(owner, stored);
    } else if unloaded {
        // No read is under way (the last one failed): edits held for it
        // must not wait for a guide to be prepared again.
        drop(ensure_loaded(owner));
    }
    count_missing_if_dirty(owner);
    if wait.is_none() {
        return ready(true);
    }
    wait
}

fn count_missing_if_dirty(owner: &Rc<super::Runtime>) {
    let dirty = owner.organization.favorites().with(|state| {
        let state = state.borrow();
        state.missing_dirty && !state.missing_pending
    });
    if dirty {
        count_missing(owner);
    }
}

/// Counts the shown playlists' favorites missing from their latest updates,
/// on the writer lane after every edit queued before it. A late count for an
/// older request is dropped.
fn count_missing(owner: &Rc<super::Runtime>) {
    let request = owner.organization.favorites().with(|state| {
        let mut state = state.borrow_mut();
        if state.load != Load::Loaded {
            state.missing_dirty = true;
            return None;
        }
        if state.missing_pending {
            state.missing_dirty = true;
            return None;
        }
        state.missing_dirty = false;
        state.missing_pending = true;
        state.missing_requested += 1;
        let sources: Vec<SourceId> = match state.source {
            Some(source) => vec![source],
            None => state.combined_sources.clone(),
        };
        Some((state.missing_requested, sources))
    });
    let Some((generation, sources)) = request else {
        return;
    };
    let read = owner.services().favorites().missing(sources);
    on_lane(owner, async move {
        LaneResult::Missing {
            generation,
            missing: read.await,
        }
    });
}

/// Resolves once every favorite edit made so far is settled: true when all
/// of them committed. Also waits for the first read of the list.
fn settled(owner: &Rc<super::Runtime>) -> impl std::future::Future<Output = bool> + use<> {
    // Held edits wait for a read: start one if none is under way (the last
    // one failed). A failed read fails this barrier.
    let held = owner.organization.favorites().with(|state| {
        let state = state.borrow();
        state.load == Load::Unloaded && !state.held.is_empty()
    });
    if held {
        drop(ensure_loaded(owner));
    }
    let wait = owner.organization.favorites().with(|state| {
        let mut state = state.borrow_mut();
        let from = state.first_unsettled();
        let through = state.next_op;
        if from > through && state.load != Load::Loading {
            return None;
        }
        let (done, wait) = futures_channel::oneshot::channel();
        state.waiters.push(Waiter {
            from,
            through,
            ok: true,
            done,
        });
        Some(wait)
    });
    async move {
        match wait {
            Some(wait) => wait.await.unwrap_or(false),
            None => true,
        }
    }
}

/// The source whose catalog is about to be shown: its recent channels, and
/// the favorites list if it has not been read yet. The same source keeps
/// its in-memory lists (writes may still be on their way).
pub async fn prepare_source(
    owner: &std::rc::Rc<super::Runtime>,
    source: Option<SourceId>,
) -> Option<impl FnOnce() + use<>> {
    let generation = owner.imports.generation.get();
    let id = source?;
    let services = owner.services();
    let history_revision = owner
        .organization
        .favorites()
        .with(|state| state.borrow().history_revision);
    let request = begin_vod_request(owner);
    let after_writes = unsaved(owner).load(Ordering::Acquire) > 0;
    let loaded = if after_writes && !flush_history(owner).await {
        Err(UNSAVED_EDITS)
    } else {
        owner
            .services()
            .favorites()
            .source_data(id, after_writes)
            .await
    };
    if !services.is_current() || owner.imports.generation.get() != generation {
        return None;
    }
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(error) => {
            log::warn!("iptv favorites: store unavailable ({error})");
            return None;
        }
    };
    if !ensure_loaded(owner).await {
        log::warn!("iptv favorites: the saved favorites could not be read");
    }
    if !services.is_current() || owner.imports.generation.get() != generation {
        return None;
    }
    let (has_vod, any_vod, recent, uids) =
        (loaded.has_vod, loaded.any_vod, loaded.recent, loaded.uids);
    let owner = owner.clone();
    Some(move || {
        let changed = owner.organization.favorites().with(|state| {
            let mut state = state.borrow_mut();
            state.has_vod = has_vod;
            state.learn_uids(uids);
            if services.is_current()
                && let Some(any_vod) = any_vod
            {
                apply_vod_availability(&mut state, &request, any_vod);
            }
            if state.source == source {
                return false;
            }
            state.source = source;
            state.combined_sources.clear();
            state.recent = Recent::from_keys(
                recent
                    .into_iter()
                    .filter(|_| state.history_revision == history_revision),
            );
            true
        });
        // A refresh may have dropped or restored channels.
        let _ = changed;
        count_missing(&owner);
    })
}

/// The enabled playlists' recent channels, and the favorites list if it
/// has not been read yet.
pub async fn prepare_combined(
    owner: &std::rc::Rc<super::Runtime>,
) -> Option<impl FnOnce() + use<>> {
    let history_revision = owner
        .organization
        .favorites()
        .with(|state| state.borrow().history_revision);
    let generation = owner.imports.generation.get();
    let services = owner.services();
    let request = begin_vod_request(owner);
    use iptv_guide::combined::qualified_key;
    let after_writes = unsaved(owner).load(Ordering::Acquire) > 0;
    if after_writes && !flush_history(owner).await {
        return None;
    }
    let loaded = owner
        .services()
        .favorites()
        .combined_data(after_writes)
        .await;
    if !services.is_current() || owner.imports.generation.get() != generation {
        return None;
    }
    let Ok(loaded) = loaded else {
        return None;
    };
    if !ensure_loaded(owner).await {
        log::warn!("iptv favorites: the saved favorites could not be read");
    }
    if !services.is_current() || owner.imports.generation.get() != generation {
        return None;
    }
    let (ids, recent, has_vod, uids) = (loaded.sources, loaded.recent, loaded.has_vod, loaded.uids);
    let owner = owner.clone();
    Some(move || {
        let changed = owner.organization.favorites().with(|state| {
            let mut state = state.borrow_mut();
            let previous = state.combined_sources.clone();
            state.learn_uids(uids);
            let changed = state.source.is_some() || previous != ids;
            state.source = None;
            state.combined_sources = ids.clone();
            if previous != ids && state.history_revision == history_revision {
                state.recent = Recent::from_keys(
                    recent
                        .into_iter()
                        .filter(|(source, _)| ids.contains(source))
                        .map(|(source, key)| qualified_key(source.0, &key)),
                );
            }
            // Every enabled playlist is on screen.
            if let Some(has_vod) = has_vod {
                state.has_vod = has_vod;
                if services.is_current() {
                    apply_vod_availability(&mut state, &request, has_vod);
                }
            }
            changed
        });
        // A refresh may have dropped or restored channels.
        let _ = changed;
        count_missing(&owner);
    })
}

/// Index the installed catalog before the shell restores its lists.
pub(crate) fn rebuild_index(owner: &super::Runtime, catalog: &dyn Schedule) {
    let index = KeyIndex::build(catalog);
    owner
        .organization
        .favorites()
        .with(|s| s.borrow_mut().index = index);
}

pub(crate) fn vod_availability(owner: &super::Runtime) -> (bool, bool) {
    owner.organization.favorites().with(|s| {
        let state = s.borrow();
        (state.has_vod, state.any_vod)
    })
}

pub fn publish(owner: &super::Runtime) {
    let event = owner
        .organization
        .favorites()
        .with(|s| changed_event(&s.borrow()));
    owner.emit(event);
}

fn changed_event(state: &State) -> super::RuntimeEvent {
    super::RuntimeEvent::FavoritesChanged {
        channels: state.channels().into_iter().collect::<BTreeSet<_>>(),
        has_vod: state.has_vod,
        any_vod: state.any_vod,
    }
}

/// The favorites on screen as catalog channels, in their order.
pub fn favorite_channels(owner: &super::Runtime) -> Vec<usize> {
    owner
        .organization
        .favorites()
        .with(|s| s.borrow().channels())
}

/// The recently watched channels on screen, newest first.
pub fn recent_channels(owner: &super::Runtime) -> Vec<usize> {
    owner.organization.favorites().with(|s| {
        let s = s.borrow();
        s.recent.channels(&s.index)
    })
}

/// The catalog channel with `key`.
pub fn channel_of(owner: &super::Runtime, key: &str) -> Option<usize> {
    owner
        .organization
        .favorites()
        .with(|s| s.borrow().index.get(key))
}

/// Changes favorites through their catalog channels (the editor works on
/// sets of them): what `f` adds or removes is saved by key.
pub fn edit(owner: &Rc<super::Runtime>, f: impl FnOnce(&mut BTreeSet<usize>)) {
    let before: BTreeSet<usize> = favorite_channels(owner).into_iter().collect();
    let mut after = before.clone();
    f(&mut after);
    let (added, removed) = diff(&before, &after);
    if added.is_empty() && removed.is_empty() {
        return;
    }
    let catalog = owner.schedule();
    for (channels, on) in [(added, true), (removed, false)] {
        for key in channels.into_iter().filter_map(|c| catalog.channel_key(c)) {
            set_key(owner, &key, on);
        }
    }
    publish_edit(owner);
}

fn publish_edit(owner: &super::Runtime) {
    publish(owner);
    owner.emit(super::RuntimeEvent::FavoriteOrderChanged);
}

/// Adds `channel` (catalog) to the favorites or removes it.
pub fn toggle(owner: &Rc<super::Runtime>, channel: usize) {
    edit(owner, |set| {
        if !set.remove(&channel) {
            set.insert(channel);
        }
    });
}

/// Stars or unstars the favorite a view key names. A new favorite goes to
/// the end of the whole list.
fn set_key(owner: &Rc<super::Runtime>, key: &str, on: bool) {
    let op = owner.organization.favorites().with(|s| {
        let s = s.borrow();
        let owned = s.owner_of(key)?;
        (s.list.contains(&owned) != on).then(|| s.set_op(owned, on))
    });
    if let Some(op) = op {
        issue(owner, op, false);
    }
}

/// A removed favorite's position in the full order, including favorites
/// from other playlists and channels missing from the catalog.
pub struct FavoriteRemoval {
    key: FavoriteKey,
    uid: Option<String>,
    position: usize,
    ticket: Rc<()>,
}

pub(crate) fn remove_for_undo(owner: &Rc<super::Runtime>, key: &str) -> Option<FavoriteRemoval> {
    let removal = owner.organization.favorites().with(|s| {
        let s = s.borrow();
        let key = s.owner_of(key)?;
        let position = s.list.keys().iter().position(|favorite| *favorite == key)?;
        Some(FavoriteRemoval {
            uid: s.uid(key.0),
            key,
            position,
            ticket: Rc::new(()),
        })
    })?;
    set_key(owner, key, false);
    let removed = owner.organization.favorites().with(|s| {
        let mut s = s.borrow_mut();
        if s.list.contains(&removal.key) {
            return false;
        }
        s.pending_undos
            .push((removal.key.clone(), Rc::downgrade(&removal.ticket)));
        true
    });
    if removed {
        publish_edit(owner);
    }
    removed.then_some(removal)
}

pub(crate) fn undo_removal(owner: &Rc<super::Runtime>, removal: FavoriteRemoval) {
    let ops = owner.organization.favorites().with(|s| {
        let mut s = s.borrow_mut();
        let source = removal.key.0;
        let ticket = Rc::downgrade(&removal.ticket);
        if !s
            .pending_undos
            .iter()
            .any(|(_, pending)| pending.ptr_eq(&ticket))
            || s.leaving.contains(&source)
            || (source != SYNTHETIC && s.uids.get(&source) != removal.uid.as_ref())
            || s.list.contains(&removal.key)
        {
            return None;
        }
        let keys = s.list.keys();
        let tail = &keys[removal.position.min(keys.len())..];
        // Add and assign places in one writer transaction. The restored
        // favorite takes the first place in this suffix, shifting its members
        // down in their current order.
        let order = std::iter::once(removal.key.clone())
            .chain(tail.iter().cloned())
            .collect();
        let ops = vec![s.set_op(removal.key, true), s.place_op(order)];
        // The catalog may have lost this channel while the toast was open.
        s.missing_dirty |= source != SYNTHETIC;
        Some(ops)
    });
    if let Some(ops) = ops {
        issue_all(owner, ops, false);
        publish_edit(owner);
    }
}

/// A live channel started playing (by key).
pub fn played(owner: &super::Runtime, key: &str) {
    let source = owner.organization.favorites().with(|s| {
        let mut s = s.borrow_mut();
        s.recent.played(key);
        let source = s.owner_of(key);
        s.recent_clears.retain(|clear| {
            let Some(clear) = clear.upgrade() else {
                return false;
            };
            if let Some(key) = &source
                && clear.sources.contains(&key.0)
            {
                clear.watched.borrow_mut().insert(key.clone());
            }
            true
        });
        source
    });
    if let Some((source, key)) = source {
        owner
            .organization
            .watch_sort_dirty()
            .borrow_mut()
            .insert(source);
        send(
            owner,
            Write::Watched {
                source,
                key,
                at: crate::time::now_unix(),
            },
        );
    }
}

pub(crate) fn watch_time(owner: &super::Runtime, source: SourceId, key: String, elapsed_ms: u64) {
    owner
        .organization
        .watch_sort_dirty()
        .borrow_mut()
        .insert(source);
    send(
        owner,
        Write::WatchTime {
            source,
            key,
            elapsed_ms,
        },
    );
}

fn send(owner: &super::Runtime, write: Write) {
    let services = owner.services();
    if !services.has_workers() {
        queue_on_writer(owner, write);
        return;
    }
    owner
        .organization
        .favorites()
        .borrow_mut()
        .send(services, write);
}

fn counted(owner: &super::Runtime) -> Counted {
    Counted::new(unsaved(owner))
}

/// A store open or an expired epoch can discard the job before its
/// closure runs. Count that as a failure as well as a failed SQLite edit.
struct ReportFailure(Option<std::sync::Arc<std::sync::atomic::AtomicBool>>);

impl Drop for ReportFailure {
    fn drop(&mut self) {
        if let Some(failed) = &self.0 {
            failed.store(true, Ordering::Release);
        }
    }
}

/// A host without workers (a browser) has no writer thread: each write is
/// a job on the store's writer lane, which runs them in the order queued,
/// after the writes of other modules queued before them, and persists each
/// commit (`store_host`). A write that fails is logged and lost, unlike
/// the thread's, which keeps it at the head and retries: the next barrier
/// answers false, as the thread's would while it retries.
fn queue_on_writer(owner: &super::Runtime, write: Write) {
    let services = owner.services();
    let failed = cooperative_failure(owner);
    let barrier = |done: Box<dyn FnOnce(bool) + Send>| {
        let failed = failed.clone();
        // A barrier that cannot be queued is dropped, and its waiter hears
        // that nothing was saved.
        drop(services.writer_barrier(move || {
            done(!failed.swap(false, Ordering::AcqRel));
            Ok(())
        }));
    };
    let operation = match write {
        Write::Barrier(done) => {
            return barrier(Box::new(move |saved| {
                let _ = done.send(saved);
            }));
        }
        Write::Shutdown(done) => {
            return barrier(Box::new(move |saved| {
                let _ = done.send(saved);
            }));
        }
        Write::ClearHistory => PendingWrite::ClearHistory,
        Write::ClearRecent(sources) => PendingWrite::ClearRecent(sources),
        Write::Watched { source, key, at } => PendingWrite::Watched { source, key, at },
        Write::WatchTime {
            source,
            key,
            elapsed_ms,
        } => PendingWrite::WatchTime {
            source,
            key,
            elapsed_ms,
        },
    };
    let counted = counted(owner);
    let failure = ReportFailure(Some(failed));
    services
        .favorites()
        .enqueue_write(operation, move |result| {
            let _counted = &counted;
            let mut failure = failure;
            match result {
                Ok(()) | Err(StoreError::SourceNotFound(_)) => {
                    failure.0 = None;
                }
                Err(error) => {
                    log::warn!("iptv favorites: could not save ({error})");
                }
            }
        });
}

/// Clear in writer order so older queued plays cannot resurrect deleted history.
pub fn clear_history(owner: &super::Runtime) -> impl std::future::Future<Output = bool> + use<> {
    owner
        .organization
        .watch_sort_dirty()
        .borrow_mut()
        .extend(owner.shown_sources());
    send(owner, Write::ClearHistory);
    let (tx, rx) = futures_channel::oneshot::channel();
    send(owner, Write::Barrier(tx));
    owner.organization.favorites().with(|state| {
        let mut state = state.borrow_mut();
        state.history_revision += 1;
        state.recent = Recent::default();
    });
    publish(owner);
    async move { rx.await.unwrap_or(false) }
}

/// Clears the recently watched channels on screen (#770): the live watch
/// history of the playlists the list shows (the one shown, or every
/// playlist of a combined guide). Their watch time, other playlists'
/// history and on-demand progress stay. In writer order, as
/// [`clear_history`].
pub fn clear_recent(owner: &super::Runtime) -> impl std::future::Future<Output = bool> + use<> {
    let sources = owner.shown_sources();
    // The Last and Oldest watched sorts read this history.
    owner
        .organization
        .watch_sort_dirty()
        .borrow_mut()
        .extend(sources.iter().copied());
    owner.organization.favorites().borrow_mut().history_revision += 1;
    let completion: std::pin::Pin<Box<dyn std::future::Future<Output = bool>>> =
        if owner.services().has_workers() {
            let (tx, rx) = futures_channel::oneshot::channel();
            send(owner, Write::ClearRecent(sources));
            send(owner, Write::Barrier(tx));
            owner.organization.favorites().borrow_mut().recent = Recent::default();
            publish(owner);
            Box::pin(async move { rx.await.unwrap_or(false) })
        } else {
            clear_recent_cooperatively(owner, sources)
        };
    completion
}

/// The cooperative lane drops failed writes. Leave those rows available to
/// retry until this particular clear succeeds, preserving any later playback.
fn clear_recent_cooperatively(
    owner: &super::Runtime,
    sources: Vec<SourceId>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool>>> {
    let state = owner.organization.favorites();
    let scoped_sources = if sources.is_empty() && state.borrow().synthetic() {
        vec![SYNTHETIC]
    } else {
        sources.clone()
    };
    let clear = Rc::new(RecentClear {
        sources: scoped_sources,
        watched: Default::default(),
    });
    let tracker = Rc::downgrade(&clear);
    owner.organization.favorites().with(|state| {
        let mut state = state.borrow_mut();
        state
            .recent_clears
            .retain(|clear| clear.strong_count() != 0);
        state.recent_clears.push(tracker.clone());
    });
    let services = owner.services();
    let favorites = Rc::downgrade(state);
    let emit = owner.bound_events();
    let saved = services.favorites().clear_recent(sources, counted(owner));
    let completed = async move {
        let saved = saved.await;
        if let Err(error) = &saved {
            log::warn!("iptv favorites: could not save ({error})");
        } else if services.is_current()
            && let Some(state) = favorites.upgrade()
        {
            let event = {
                let mut state = state.borrow_mut();
                if let Some(at) = state
                    .recent_clears
                    .iter()
                    .position(|pending| pending.ptr_eq(&tracker))
                {
                    state.recent_clears.remove(at);
                    let watched = clear.watched.borrow();
                    let recent = Recent::from_keys(
                        state
                            .recent
                            .keys()
                            .iter()
                            .filter(|key| {
                                state.owner_of(key).is_none_or(|key| {
                                    !clear.sources.contains(&key.0) || watched.contains(&key)
                                })
                            })
                            .cloned(),
                    );
                    let changed = state.recent != recent;
                    state.recent = recent;
                    changed.then(|| changed_event(&state))
                } else {
                    None
                }
            };
            if let Some(event) = event {
                emit(event);
            }
        }
        saved.is_ok()
    };
    if !owner.has_tasks() {
        return Box::pin(completed);
    }
    let (done, reply) = futures_channel::oneshot::channel();
    owner.spawn(async move {
        let _ = done.send(completed.await);
    });
    Box::pin(async move { reply.await.unwrap_or(false) })
}

/// Resolves once the watch history written so far is saved.
async fn flush_history(owner: &super::Runtime) -> bool {
    let (tx, rx) = futures_channel::oneshot::channel();
    send(owner, Write::Barrier(tx));
    rx.await.unwrap_or(false)
}

/// Resolves once the favorite and history edits made so far are saved;
/// false when they could not be.
pub async fn flush(owner: &Rc<super::Runtime>) -> bool {
    let favorites = settled(owner);
    let history = flush_history(owner).await;
    favorites.await && history
}

/// Root teardown only: queued edits outlive their UI owner and drain first.
/// Favorite edits get a last drain on the store's writer lane
/// ([`finish_queue`]), which drains before the store closes.
pub fn flush_on_shutdown(owner: &super::Runtime) -> bool {
    finish_queue(owner);
    let writer = owner.organization.favorites().borrow_mut().writer.take();
    let Some(writer) = writer else { return true };
    let deadline = crate::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let (tx, rx) = mpsc::channel();
        if writer.send(Write::Shutdown(tx)).is_err() {
            return false;
        }
        match rx.recv_timeout(deadline.saturating_duration_since(crate::time::Instant::now())) {
            Ok(true) => return true,
            Ok(false) if crate::time::Instant::now() < deadline => {
                // A busy database retains the head edit. Keep the engine alive
                // for bounded retries instead of treating a failed attempt as
                // a completed shutdown barrier.
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            _ => return false,
        }
    }
}

fn write_all(
    services: &super::store_service::Services,
    rx: Receiver<Write>,
    unsaved: std::sync::Arc<AtomicUsize>,
) {
    write_all_with(rx, |write| {
        let operation = write.clone();
        let result = services.favorites().persist_blocking(operation);
        // Deleting a playlist also deletes its customization/history. A queued
        // change whose owner was explicitly removed must not block other sources.
        if matches!(&result, Err(StoreError::SourceNotFound(_))) {
            unsaved.fetch_sub(1, Ordering::AcqRel);
            return true;
        }
        if let Err(e) = result {
            log::warn!("iptv favorites: could not save ({e})");
            return false;
        }
        unsaved.fetch_sub(1, Ordering::AcqRel);
        true
    });
}

/// A failed operation stays at the head of the queue. Neither later writes nor
/// barriers may skip it; barriers and an idle retry timer retry changes in order.
fn write_all_with(rx: Receiver<Write>, mut persist: impl FnMut(&PendingWrite) -> bool) {
    let mut pending = VecDeque::new();
    loop {
        let received = if pending.is_empty() {
            rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        } else {
            rx.recv_timeout(std::time::Duration::from_millis(250))
        };
        let barrier: Option<Box<dyn FnOnce(bool)>> = match received {
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Ok(write) => match write {
                Write::ClearHistory => {
                    pending.push_back(PendingWrite::ClearHistory);
                    None
                }
                Write::ClearRecent(sources) => {
                    pending.push_back(PendingWrite::ClearRecent(sources));
                    None
                }
                Write::Barrier(done) => Some(Box::new(move |saved| {
                    let _ = done.send(saved);
                })),
                Write::Shutdown(done) => Some(Box::new(move |saved| {
                    let _ = done.send(saved);
                })),
                Write::WatchTime {
                    source,
                    key,
                    elapsed_ms,
                } => {
                    pending.push_back(PendingWrite::WatchTime {
                        source,
                        key,
                        elapsed_ms,
                    });
                    None
                }
                Write::Watched { source, key, at } => {
                    pending.push_back(PendingWrite::Watched { source, key, at });
                    None
                }
            },
        };
        while let Some(write) = pending.front() {
            if !persist(write) {
                break;
            }
            pending.pop_front();
        }
        if let Some(done) = barrier {
            done(pending.is_empty());
        }
    }
    if !pending.is_empty() {
        log::warn!(
            "iptv favorites: writer stopped with {} unsaved changes",
            pending.len()
        );
    }
}

// ---------------------------------------------------------------------------
// Order

/// The view keys of the favorites on screen, in order.
pub fn ordered_keys(owner: &super::Runtime) -> Vec<String> {
    owner.organization.favorites().with(|s| {
        s.borrow()
            .shown()
            .into_iter()
            .map(|(_, view)| view)
            .collect()
    })
}

/// Capture the playlist before the lookup can yield. Numeric IDs and even
/// all the channel keys can be reused while its reply is pending.
pub(crate) fn reset_order(
    owner: &Rc<super::Runtime>,
    source: SourceId,
) -> impl std::future::Future<Output = Result<(), crate::Error>> + use<> {
    let owner = Rc::clone(owner);
    let current_uid = move |owner: &super::Runtime| {
        owner.organization.favorites().with(|s| {
            let s = s.borrow();
            if s.source == Some(source) && !s.leaving.contains(&source) {
                s.uid(source)
            } else {
                None
            }
        })
    };
    let uid = current_uid(&owner);
    let keys = ordered_keys(&owner);
    async move {
        let uid = uid.ok_or(StoreError::Unavailable(ORDER_NOT_SAVED))?;
        let order = crate::commands::favorite_provider_order(&owner, source, keys).await?;
        #[cfg(feature = "test-support")]
        owner
            .wait_boundary_hold("store_results", "favorite_order_read")
            .await;
        // save_order stamps the current UID and issues the edit before its first await.
        if current_uid(&owner).as_ref() != Some(&uid) {
            return Err(StoreError::Unavailable(ORDER_NOT_SAVED).into());
        }
        Ok(save_order(&owner, FavoritesView::Playlist(source), order).await?)
    }
}

/// How many favorites the guide's Favorites list shows: those on screen
/// less the channels the person hid (what a draft order can hold).
pub fn visible_count(owner: &super::Runtime) -> usize {
    let catalog = owner.schedule();
    owner
        .organization
        .favorites()
        .with(|s| s.borrow().visible(&*catalog).len())
}

/// Moves a favorite to `index` in the view on screen. The view's favorites
/// trade places; every other favorite keeps its own.
pub fn reorder(owner: &Rc<super::Runtime>, key: &str, index: usize) {
    let op = owner.organization.favorites().with(|s| {
        let s = s.borrow();
        let mut view: Vec<FavoriteKey> = s.shown().into_iter().map(|(key, _)| key).collect();
        let owned = s.owner_of(key)?;
        let from = view.iter().position(|k| *k == owned)?;
        let moved = view.remove(from);
        view.insert(index.min(view.len()), moved);
        Some(s.place_op(view))
    });
    if let Some(op) = op {
        issue(owner, op, false);
        publish(owner);
        owner.emit(super::RuntimeEvent::FavoriteOrderChanged);
    }
}

/// The view's order after saving `draft` (view keys): `draft`'s favorites
/// take, in its order, the places they hold now, and every other one keeps
/// its own. A draft open while the list changed shows this.
pub fn rebased_order(owner: &super::Runtime, draft: &[String]) -> Vec<String> {
    let catalog = owner.schedule();
    owner.organization.favorites().with(|s| {
        let s = s.borrow();
        let visible = s.visible(&*catalog);
        // Only the draft's rows still shown take part: one that left must
        // not hand its place to a favorite that came back.
        let shown: std::collections::HashSet<&String> =
            visible.iter().map(|(_, view)| view).collect();
        let view: Vec<FavoriteKey> = draft
            .iter()
            .filter(|key| shown.contains(key))
            .filter_map(|key| s.owner_of(key))
            .collect();
        let mut list = s.list.clone();
        list.place(&view);
        let shown: std::collections::HashSet<&FavoriteKey> =
            visible.iter().map(|(key, _)| key).collect();
        list.keys()
            .iter()
            .filter(|key| shown.contains(key))
            .filter_map(|key| s.view_key(key))
            .collect()
    })
}

/// Which Favorites view an order was made in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FavoritesView {
    /// One playlist's.
    Playlist(SourceId),
    /// All playlists'.
    All,
}

/// Saves the order `order` (view keys) made in `view` by place assignment,
/// as one edit. Refused when that view is no longer on screen, so an
/// order never lands on another playlist with the same channel ids.
/// Resolves once it is committed; an error when it is not.
pub(crate) async fn save_order(
    owner: &Rc<super::Runtime>,
    view: FavoritesView,
    order: Vec<String>,
) -> Result<(), StoreError> {
    let op = owner.organization.favorites().with(|s| {
        let s = s.borrow();
        let current = match s.source {
            Some(source) => Some(FavoritesView::Playlist(source)),
            None if !s.combined_sources.is_empty() => Some(FavoritesView::All),
            None => None,
        };
        (current == Some(view)).then(|| {
            let keys: Vec<FavoriteKey> = order.iter().filter_map(|key| s.owner_of(key)).collect();
            s.place_op(keys)
        })
    });
    let Some(op) = op else {
        return Err(StoreError::Unavailable(ORDER_NOT_SAVED));
    };
    let wait = issue(owner, op, true).expect("an awaited edit");
    publish(owner);
    owner.emit(super::RuntimeEvent::FavoriteOrderChanged);
    if wait.await.unwrap_or(false) {
        Ok(())
    } else {
        Err(StoreError::Unavailable(ORDER_NOT_SAVED))
    }
}

// ---------------------------------------------------------------------------
// Missing favorites

/// The favorites of the view on screen whose channels are missing from
/// their playlists' latest updates, in the favorites order.
pub fn missing(owner: &super::Runtime) -> Vec<FavoriteKey> {
    owner.organization.favorites().with(|s| {
        let s = s.borrow();
        s.missing
            .iter()
            .filter(|key| {
                s.list.contains(*key)
                    && s.view_key(key)
                        .is_some_and(|view| s.index.get(&view).is_none())
            })
            .cloned()
            .collect()
    })
}

fn fingerprint(missing: &[FavoriteKey]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut sorted: Vec<&FavoriteKey> = missing.iter().collect();
    sorted.sort();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    sorted.hash(&mut hasher);
    hasher.finish()
}

/// Whether the person dismissed the notice for the missing favorites of the
/// view on screen, as they are now.
pub fn missing_dismissed(owner: &super::Runtime) -> bool {
    let print = fingerprint(&missing(owner));
    owner
        .organization
        .favorites()
        .with(|s| s.borrow().dismissed.contains(&print))
}

/// Dismisses the notice for the missing favorites of the view on screen
/// until that set changes.
pub fn dismiss_missing(owner: &super::Runtime) {
    let print = fingerprint(&missing(owner));
    owner
        .organization
        .favorites()
        .with(|s| s.borrow_mut().dismissed.insert(print));
}

/// Unstars `keys` (as confirmed), as one batch, those still missing when
/// it commits. Resolves once committed; false when it was not.
pub fn remove_missing(
    owner: &Rc<super::Runtime>,
    keys: Vec<FavoriteKey>,
) -> impl std::future::Future<Output = bool> + use<> {
    // Only those still missing: one whose channel came back while the
    // question was open stays, as does one that is back when the removal
    // commits (the store checks again).
    let still = missing(owner);
    let ops = owner.organization.favorites().with(|s| {
        let s = s.borrow();
        keys.into_iter()
            .filter(|key| still.contains(key))
            .map(|(source, channel)| FavoriteOp::RemoveMissing {
                uid: s.uid(source),
                source,
                channel,
            })
            .collect::<Vec<_>>()
    });
    let wait = issue_all(owner, ops, true).expect("an awaited edit");
    publish(owner);
    owner.emit(super::RuntimeEvent::FavoriteOrderChanged);
    let owner = owner.clone();
    async move {
        let ok = wait.await.unwrap_or(false);
        if !ok {
            owner.emit(super::RuntimeEvent::Notify(MISSING_NOT_REMOVED));
        }
        ok
    }
}

// ---------------------------------------------------------------------------
// Deleting a playlist

/// A playlist is about to be deleted: its favorites leave every view and
/// keep their places, and edits naming them are refused. Resolves once
/// every earlier favorite edit is settled, so none can reach the store
/// after the delete: false when the saved list could not be read back
/// after a failure, and the delete must not go ahead.
pub(crate) fn begin_leaving(
    owner: &Rc<super::Runtime>,
    source: SourceId,
) -> impl std::future::Future<Output = bool> + use<> {
    owner
        .organization
        .favorites()
        .with(|s| s.borrow_mut().leaving.insert(source));
    publish(owner);
    owner.emit(super::RuntimeEvent::FavoriteOrderChanged);
    let settled = settled(owner);
    let owner = owner.clone();
    async move {
        settled.await;
        !owner
            .organization
            .favorites()
            .with(|s| s.borrow().read_only)
    }
}

/// The delete of `source` finished: when `deleted`, its favorites (removed
/// with the playlist) leave memory; otherwise they are shown again.
pub(crate) fn end_leaving(owner: &Rc<super::Runtime>, source: SourceId, deleted: bool) {
    owner.organization.favorites().with(|s| {
        let mut s = s.borrow_mut();
        s.leaving.remove(&source);
        if deleted {
            s.list.remove_where(|(id, _)| *id == source);
            if let Some(uid) = s.uids.remove(&source) {
                s.forgotten.push((source, uid));
            }
            s.missing.retain(|(id, _)| *id != source);
        }
    });
    publish(owner);
    owner.emit(super::RuntimeEvent::FavoriteOrderChanged);
}

#[cfg(test)]
mod one_list_tests {
    use super::*;
    use iptv_guide::combined::qualified_key;

    fn key(source: u64, channel: &str) -> FavoriteKey {
        (SourceId(source as _), channel.to_owned())
    }

    /// Alpha (1) and Beta (2) on screen together, with every channel in
    /// the catalog except those named `missing`.
    fn combined(list: &[FavoriteKey], missing: &[&str]) -> State {
        let mut state = State {
            source: None,
            combined_sources: vec![SourceId(1), SourceId(2)],
            list: Favorites::from_keys(list.iter().cloned()),
            load: Load::Loaded,
            ..State::default()
        };
        state.index = KeyIndex::from_keys(
            list.iter()
                .filter(|(_, channel)| !missing.contains(&channel.as_str()))
                .flat_map(|(source, channel)| [qualified_key(source.0, channel), channel.clone()]),
        );
        state
    }

    fn view(state: &State) -> Vec<String> {
        state.shown().into_iter().map(|(_, view)| view).collect()
    }

    #[test]
    fn each_view_filters_the_one_list() {
        let list = [key(1, "a1"), key(2, "b1"), key(1, "a2"), key(1, "gone")];
        let mut state = combined(&list, &["gone"]);
        assert_eq!(
            view(&state),
            [
                qualified_key(1, "a1"),
                qualified_key(2, "b1"),
                qualified_key(1, "a2")
            ]
        );
        // Beta hidden: its favorite keeps its place, unseen.
        state.combined_sources = vec![SourceId(1)];
        assert_eq!(
            view(&state),
            [qualified_key(1, "a1"), qualified_key(1, "a2")]
        );
        // Alpha alone.
        state.source = Some(SourceId(1));
        assert_eq!(view(&state), ["a1", "a2"]);
        assert_eq!(state.owner_of("a2"), Some(key(1, "a2")));
        // A playlist being deleted shows nowhere and can't be edited.
        state.leaving.insert(SourceId(1));
        assert!(view(&state).is_empty());
        assert_eq!(state.owner_of("a2"), None);
    }

    #[test]
    fn a_reorder_in_one_view_keeps_every_other_favorite_in_place() {
        // A1, B1, A2: move A2 first with All playlists, then A1 first in Alpha.
        let list = [key(1, "a1"), key(2, "b1"), key(1, "a2")];
        let mut state = combined(&list, &[]);
        let op = state.place_op(vec![key(1, "a2"), key(1, "a1"), key(2, "b1")]);
        state.apply(&op);
        assert_eq!(
            state.list.keys(),
            [key(1, "a2"), key(1, "a1"), key(2, "b1")]
        );
        state.source = Some(SourceId(1));
        let op = state.place_op(vec![key(1, "a1"), key(1, "a2")]);
        state.apply(&op);
        assert_eq!(
            state.list.keys(),
            [key(1, "a1"), key(1, "a2"), key(2, "b1")]
        );
        // A new star is last of the whole list.
        let op = state.set_op(key(2, "b2"), true);
        state.apply(&op);
        assert_eq!(state.list.keys().last(), Some(&key(2, "b2")));
    }

    #[test]
    fn a_hidden_playlists_favorites_return_to_their_places() {
        let list = [key(1, "a1"), key(2, "b1"), key(1, "a2"), key(2, "b2")];
        let mut state = combined(&list, &[]);
        state.combined_sources = vec![SourceId(1)];
        let op = state.place_op(vec![key(1, "a2"), key(1, "a1")]);
        state.apply(&op);
        state.combined_sources = vec![SourceId(1), SourceId(2)];
        assert_eq!(
            view(&state),
            [
                qualified_key(1, "a2"),
                qualified_key(2, "b1"),
                qualified_key(1, "a1"),
                qualified_key(2, "b2")
            ]
        );
    }

    #[test]
    fn a_draft_rebases_onto_favorites_that_joined_it() {
        // Live A1, B1, A2 with Beta hidden; the draft moves A2 first; Beta
        // is shown again: the draft shows A2, B1, A1.
        let list = [key(1, "a1"), key(2, "b1"), key(1, "a2")];
        let mut state = combined(&list, &[]);
        let draft = [qualified_key(1, "a2"), qualified_key(1, "a1")];
        let mut rebased = state.list.clone();
        rebased.place(
            &draft
                .iter()
                .filter_map(|k| state.owner_of(k))
                .collect::<Vec<_>>(),
        );
        state.list = rebased;
        assert_eq!(
            view(&state),
            [
                qualified_key(1, "a2"),
                qualified_key(2, "b1"),
                qualified_key(1, "a1")
            ]
        );
    }

    #[test]
    fn edits_for_a_playlist_whose_id_was_reused_do_not_apply() {
        let mut state = combined(&[key(1, "a1")], &[]);
        state.uids.insert(SourceId(1), "generated-new".into());
        state.apply(&FavoriteOp::Set {
            source: SourceId(1),
            uid: Some("generated-old".into()),
            channel: "a2".into(),
            on: true,
        });
        assert_eq!(state.list.keys(), [key(1, "a1")]);
    }

    /// 2,000 favorites over three playlists: a held run of single moves,
    /// each a place assignment over the whole list, stays well inside a
    /// frame budget per move.
    #[test]
    fn a_large_list_reorders_quickly() {
        let list: Vec<FavoriteKey> = (0..2_000)
            .map(|i| key(i % 3 + 1, &format!("generated-{i}")))
            .collect();
        let mut state = combined(&list, &[]);
        state.combined_sources = vec![SourceId(1), SourceId(2), SourceId(3)];
        state.index = KeyIndex::from_keys(
            list.iter()
                .map(|(source, channel)| qualified_key(source.0, channel)),
        );
        let started = std::time::Instant::now();
        for step in 0..100 {
            let mut view: Vec<FavoriteKey> = state.shown().into_iter().map(|(k, _)| k).collect();
            let moved = view.remove(1_000 + step);
            view.insert(step, moved);
            let op = state.place_op(view);
            state.apply(&op);
        }
        assert_eq!(state.list.len(), 2_000);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "100 moves took {:?}",
            started.elapsed()
        );
    }

    /// A saved list read before a playlist's delete, and handled after it,
    /// does not bring the deleted playlist's favorites back.
    #[test]
    fn a_snapshot_from_before_a_delete_forgets_the_deleted_playlist() {
        let list = [key(1, "a1"), key(2, "b1")];
        let mut state = combined(&list, &[]);
        state.uids.insert(SourceId(1), "generated-alpha".into());
        state.uids.insert(SourceId(2), "generated-beta".into());
        state.list.remove_where(|(id, _)| *id == SourceId(2));
        let uid = state.uids.remove(&SourceId(2)).unwrap();
        state.forgotten.push((SourceId(2), uid));
        // The late snapshot still has Beta, with its old uid.
        state.uids.insert(SourceId(2), "generated-beta".into());
        state.install_snapshot(list.to_vec(), 0);
        state.drop_forgotten();
        assert_eq!(state.list.keys(), [key(1, "a1")]);
        assert!(!state.uids.contains_key(&SourceId(2)));
        // A new playlist given the same id keeps its own favorites.
        state.uids.insert(SourceId(2), "generated-new".into());
        state.install_snapshot(vec![key(1, "a1"), key(2, "n1")], 0);
        state.drop_forgotten();
        assert_eq!(state.list.keys(), [key(1, "a1"), key(2, "n1")]);
    }

    /// A list read before a playlist was deleted, handled after a new
    /// playlist got its id and a star: the new star survives the replay,
    /// and the old playlist's favorites stay forgotten.
    #[test]
    fn a_late_list_keeps_a_new_playlists_star_on_a_reused_id() {
        let mut state = combined(&[key(1, "a1")], &[]);
        state.forgotten.push((SourceId(2), "generated-old".into()));
        state.uids.insert(SourceId(2), "generated-new".into());
        let star = state.set_op(key(2, "n1"), true);
        state.apply(&star);
        state.unsettled.push_back((5, star));
        state.install_saved(crate::store_service::FavoritesLoaded {
            favorites: vec![key(1, "a1"), key(2, "old1")],
            uids: vec![
                (SourceId(1), "generated-alpha".into()),
                (SourceId(2), "generated-old".into()),
            ],
            committed: 4,
        });
        assert_eq!(state.list.keys(), [key(1, "a1"), key(2, "n1")]);
    }

    /// A failed batch: memory becomes the saved list read right after it,
    /// with the edits still queued replayed, and nothing replayed twice.
    #[test]
    fn a_failed_batch_installs_the_saved_list_and_replays_later_edits() {
        let list = [key(1, "a1"), key(1, "a2")];
        let mut state = combined(&list, &[]);
        let edits = [
            state.set_op(key(1, "a3"), true),
            state.place_op(vec![key(1, "a2"), key(1, "a1")]),
            state.set_op(key(2, "b1"), true),
        ];
        for (id, op) in edits.iter().enumerate() {
            state.apply(op);
            state.unsettled.push_back((id as u64 + 1, op.clone()));
        }
        state.next_op = 3;
        let (done, mut saved) = futures_channel::oneshot::channel();
        state.waiters.push(Waiter {
            from: 2,
            through: 2,
            ok: true,
            done,
        });
        let (done, mut later) = futures_channel::oneshot::channel();
        state.waiters.push(Waiter {
            from: 3,
            through: 3,
            ok: true,
            done,
        });
        // Edits 1 and 2 failed; the saved list is the one before them.
        state.settle(2, false);
        state.install_snapshot(list.to_vec(), 2);
        assert_eq!(
            state.list.keys(),
            [key(1, "a1"), key(1, "a2"), key(2, "b1")]
        );
        assert_eq!(saved.try_recv().unwrap(), Some(false));
        assert_eq!(later.try_recv().unwrap(), None, "not settled yet");
        state.settle(3, true);
        assert_eq!(later.try_recv().unwrap(), Some(true));
        assert!(state.unsettled.is_empty());
    }
}

#[cfg(test)]
mod writer_tests {
    use super::*;

    #[test]
    fn failed_changes_retry_in_order_before_a_barrier_can_succeed() {
        let (tx, rx) = mpsc::channel();
        tx.send(Write::Watched {
            source: SourceId(1),
            key: "generated-a".into(),
            at: 1,
        })
        .unwrap();
        tx.send(Write::WatchTime {
            source: SourceId(1),
            key: "generated-a".into(),
            elapsed_ms: 5,
        })
        .unwrap();
        let (first, mut first_result) = futures_channel::oneshot::channel();
        tx.send(Write::Barrier(first)).unwrap();
        let (retry, mut retry_result) = futures_channel::oneshot::channel();
        tx.send(Write::Barrier(retry)).unwrap();
        tx.send(Write::Watched {
            source: SourceId(2),
            key: "generated-b".into(),
            at: 123,
        })
        .unwrap();
        let (last, mut last_result) = futures_channel::oneshot::channel();
        tx.send(Write::Barrier(last)).unwrap();
        drop(tx);
        let mut attempts = 0;
        let mut persisted = Vec::new();
        write_all_with(rx, |write| {
            attempts += 1;
            if attempts <= 3 {
                return false;
            }
            persisted.push(match write {
                PendingWrite::WatchTime { elapsed_ms, .. } => {
                    assert_eq!(*elapsed_ms, 5);
                    "duration"
                }
                PendingWrite::ClearHistory => "clear",
                PendingWrite::ClearRecent(_) => "clear recent",
                PendingWrite::Watched { source, at, .. } if *source == SourceId(1) => {
                    assert_eq!(*at, 1);
                    "played"
                }
                PendingWrite::Watched { source, at, .. } => {
                    assert_eq!((*source, *at), (SourceId(2), 123));
                    "history"
                }
            });
            true
        });
        assert_eq!(first_result.try_recv().unwrap(), Some(false));
        assert_eq!(retry_result.try_recv().unwrap(), Some(true));
        assert_eq!(last_result.try_recv().unwrap(), Some(true));
        assert_eq!(persisted, ["played", "duration", "history"]);
    }

    #[test]
    fn history_clear_is_ordered_between_older_and_newer_plays() {
        let (tx, rx) = mpsc::channel();
        let watched = |key: &str| Write::Watched {
            source: SourceId(1),
            key: key.into(),
            at: 1,
        };
        tx.send(watched("old")).unwrap();
        tx.send(Write::ClearHistory).unwrap();
        tx.send(watched("new")).unwrap();
        drop(tx);
        let mut retained = Vec::new();
        write_all_with(rx, |write| {
            match write {
                PendingWrite::Watched { key, .. } => retained.push(key.clone()),
                PendingWrite::ClearHistory => retained.clear(),
                _ => unreachable!(),
            }
            true
        });
        assert_eq!(retained, ["new"]);
    }

    #[test]
    fn repeated_flushes_cannot_clear_a_persistent_failure() {
        let (tx, rx) = mpsc::channel();
        tx.send(Write::Watched {
            source: SourceId(1),
            key: "generated".into(),
            at: 1,
        })
        .unwrap();
        let mut answers = Vec::new();
        for _ in 0..3 {
            let (done, result) = futures_channel::oneshot::channel();
            tx.send(Write::Barrier(done)).unwrap();
            answers.push(result);
        }
        drop(tx);
        let mut attempts = 0;
        write_all_with(rx, |_| {
            attempts += 1;
            false
        });
        assert_eq!(attempts, 4);
        for mut result in answers {
            assert_eq!(result.try_recv().unwrap(), Some(false));
        }
    }
}

#[cfg(all(test, feature = "native"))]
mod vod_availability_tests {
    use super::*;
    use crate::{Ports, Runtime};
    use std::cell::Cell;

    #[test]
    fn reordered_availability_reads_and_old_service_epochs_cannot_publish() {
        let directory = tempfile::tempdir().unwrap();
        let owner = Rc::new(Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x72; 32]))
        })));
        owner.start_services();
        owner
            .organization
            .favorites()
            .with(|state| state.borrow_mut().any_vod = true);
        let events = Rc::new(Cell::new(0));
        let reported = events.clone();
        owner.bind(move |event| {
            if matches!(event, super::super::RuntimeEvent::FavoritesChanged { .. }) {
                reported.set(reported.get() + 1);
            }
        });
        // Poll the newer success first; the older reply cannot replace it.
        let earlier = refresh_vod_availability(&owner);
        let newer = refresh_vod_availability(&owner);
        owner.services().block_on(newer);
        assert!(!owner.organization.favorites().with(|s| s.borrow().any_vod));
        assert_eq!(events.get(), 1);
        owner.services().block_on(earlier);
        assert!(!owner.organization.favorites().with(|s| s.borrow().any_vod));
        assert_eq!(events.get(), 1);
        owner
            .organization
            .favorites()
            .with(|state| state.borrow_mut().any_vod = true);
        let retired = refresh_vod_availability(&owner);
        assert!(owner.drain_services());
        owner.start_services();
        owner.services().block_on(retired);
        assert!(owner.organization.favorites().with(|s| s.borrow().any_vod));
        assert_eq!(events.get(), 1);
        let reset_request = refresh_vod_availability(&owner);
        reset(&owner);
        owner
            .organization
            .favorites()
            .with(|state| state.borrow_mut().any_vod = true);
        owner.services().block_on(reset_request);
        assert!(owner.organization.favorites().with(|s| s.borrow().any_vod));
        assert_eq!(events.get(), 1);
        assert!(owner.drain_services());
    }

    #[test]
    fn a_failed_newer_guide_read_does_not_discard_a_valid_availability_reply() {
        use std::{
            future::Future,
            task::{Context, Waker},
        };
        let directory = tempfile::tempdir().unwrap();
        let owner = Rc::new(Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x74; 32]))
        })));
        owner.start_services();
        owner
            .organization
            .favorites()
            .with(|s| s.borrow_mut().any_vod = true);
        let valid = refresh_vod_availability(&owner); // reads the empty library
        let (writer, inbox) = mpsc::channel();
        owner.organization.favorites().borrow_mut().writer = Some(writer);
        unsaved(&owner).store(1, Ordering::Release);
        // A newer guide preparation reserves, but a failed persistence barrier
        // prevents its read/install. Its reservation carries no new authority.
        let mut failed = std::pin::pin!(prepare_source(&owner, Some(SourceId(74))));
        let mut context = Context::from_waker(Waker::noop());
        assert!(failed.as_mut().poll(&mut context).is_pending());
        let Write::Barrier(reply) = inbox
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap()
        else {
            panic!("guide preparation must await its favorite-write barrier")
        };
        reply.send(false).unwrap();
        assert!(owner.services().block_on(failed).is_none());
        owner.services().block_on(valid);
        assert!(!owner.organization.favorites().with(|s| s.borrow().any_vod));
        owner.organization.favorites().borrow_mut().writer.take();
        unsaved(&owner).store(0, Ordering::Release);
        assert!(owner.drain_services());
    }

    #[test]
    fn a_newer_unchanged_success_still_rejects_an_older_different_value() {
        let owner = Runtime::default();
        let older = begin_vod_request(&owner);
        let newer = begin_vod_request(&owner);
        owner.organization.favorites().with(|s| {
            let mut state = s.borrow_mut();
            assert!(!apply_vod_availability(&mut state, &newer, false));
            assert!(!apply_vod_availability(&mut state, &older, true));
            assert!(!state.any_vod);
        });
    }

    /// A newer shelf read can finish while an already-read guide waits to
    /// install. It reports the still-mounted guide's index and does not cancel
    /// that preparation; only its older global availability value is fenced.
    #[test]
    fn dynamic_availability_keeps_the_mounted_index_and_allows_pending_guide_install() {
        use iptv_providers::{
            SecretUrl,
            model::{M3uSourceConfig, Source, SourceConfig},
        };
        let directory = tempfile::tempdir().unwrap();
        let key = crate::model::DatabaseKey::from_bytes([0x73; 32]);
        let mut store = Store::open_encrypted(directory.path().join("iptv.sqlite"), &key).unwrap();
        let source = |name: &str| Source {
            name: name.into(),
            config: SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new("https://example.test/generated-guide.m3u"),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        };
        let old = store
            .add_source(&source("Generated mounted source"))
            .unwrap();
        let next = store.add_source(&source("Generated next source")).unwrap();
        drop(store);
        let owner = Rc::new(Runtime::new(Ports::new(
            directory.path().into(),
            move |_| Ok(key.clone()),
        )));
        owner.set_test_schedule(Rc::new(iptv_core::guide::SyntheticSchedule));
        owner.start_services();
        let mounted = owner.schedule();
        let channel = mounted.channel_key(0).unwrap();
        owner.organization.favorites().with(|state| {
            let mut state = state.borrow_mut();
            state.source = Some(old);
            state.list = Favorites::from_keys([(old, channel)]);
            state.load = Load::Loaded;
            state.has_vod = true;
            state.any_vod = true;
        });
        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let reported = events.clone();
        owner.bind(move |event| {
            if let super::super::RuntimeEvent::FavoritesChanged {
                channels,
                has_vod,
                any_vod,
            } = event
            {
                reported.borrow_mut().push((channels, has_vod, any_vod));
            }
        });
        // The next guide's data has loaded, but its actual installation is held.
        let install = owner
            .services()
            .block_on(prepare_source(&owner, Some(next)))
            .unwrap();
        owner.services().block_on(refresh_vod_availability(&owner));
        assert!(Rc::ptr_eq(&mounted, &owner.schedule()));
        assert_eq!(
            owner.organization.favorites().with(|s| s.borrow().source),
            Some(old)
        );
        assert_eq!(*events.borrow(), vec![(BTreeSet::from([0]), true, false)]);
        // A superseded availability ticket must not discard the prepared guide.
        install();
        owner.organization.favorites().with(|state| {
            let state = state.borrow();
            assert_eq!(state.source, Some(next));
            assert!(state.channels().is_empty(), "the next source shows none");
            assert!(!state.has_vod);
            assert!(!state.any_vod);
        });
        assert!(owner.drain_services());
    }

    #[test]
    fn an_unavailable_read_keeps_the_last_good_shelf_availability() {
        let directory = tempfile::tempdir().unwrap();
        let owner = Rc::new(Runtime::new(Ports::new(directory.path().into(), |_| {
            Err(StoreError::Unavailable("generated availability read failure").into())
        })));
        owner.start_services();
        owner
            .organization
            .favorites()
            .with(|state| state.borrow_mut().any_vod = true);
        owner.services().block_on(refresh_vod_availability(&owner));
        assert!(owner.organization.favorites().with(|s| s.borrow().any_vod));
        assert!(owner.drain_services());
    }
}

#[cfg(all(test, feature = "native"))]
mod start_tests {
    use super::*;
    use crate::execution::{Execution, Job, Lane, Tasks};

    /// Native lanes and tasks whose workers cannot start (a thread-spawn
    /// failure).
    struct NoThreads;
    impl Execution for NoThreads {
        fn lane(&self, name: &'static str) -> std::io::Result<Box<dyn Lane>> {
            crate::native::execution::NativeExecution.lane(name)
        }
        fn worker(&self, _: String, _: Job) -> std::io::Result<()> {
            Err(std::io::Error::other("synthetic: no threads left"))
        }
        fn tasks(&self) -> Box<dyn Tasks> {
            crate::native::execution::NativeExecution.tasks()
        }
    }

    struct Unpolled;
    impl crate::execution::CooperativeHost for Unpolled {
        fn spawn(&self, _: crate::execution::Task) {}
        fn delay(&self, _: std::time::Duration) -> crate::execution::Task {
            Box::pin(std::future::pending())
        }
        fn now(&self) -> std::time::Duration {
            std::time::Duration::ZERO
        }
    }

    /// A runtime on a cooperative executor (a browser's), over a store
    /// file in `directory`, with one synthetic playlist on screen.
    fn cooperative(directory: &std::path::Path) -> (crate::Runtime, SourceId) {
        let ports = crate::Ports::with_adapters(
            directory.to_owned(),
            |_| Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x5c; 32])),
            std::sync::Arc::new(crate::native::network::NativeNetwork),
            std::sync::Arc::new(crate::execution::Cooperative::new(std::sync::Arc::new(
                Unpolled,
            ))),
            crate::native::entropy,
        );
        let owner = crate::Runtime::new(ports);
        owner.start_services();
        let source = owner
            .services()
            .blocking(|store| {
                store.add_source(&iptv_providers::model::Source {
                    name: "Synthetic favorites".into(),
                    config: iptv_providers::model::SourceConfig::M3u(
                        iptv_providers::model::M3uSourceConfig {
                            location: iptv_providers::SecretUrl::new(
                                "https://example.invalid/favorites.m3u",
                            ),
                            user_agent: None,
                            referrer: None,
                            origin: None,
                        },
                    ),
                })
            })
            .unwrap();
        owner
            .organization
            .favorites()
            .with(|state| state.borrow_mut().source = Some(source));
        (owner, source)
    }

    fn poll<T>(future: std::pin::Pin<&mut impl std::future::Future<Output = T>>) -> Option<T> {
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        match future.poll(&mut context) {
            std::task::Poll::Ready(value) => Some(value),
            std::task::Poll::Pending => None,
        }
    }

    /// Polls the tasks the runtime spawned until none makes progress.
    fn run_tasks(tasks: &std::rc::Rc<std::cell::RefCell<Vec<crate::execution::LocalTask>>>) {
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            let pending: Vec<_> = std::mem::take(&mut *tasks.borrow_mut());
            if pending.is_empty() {
                return;
            }
            let before = pending.len();
            let mut still = Vec::new();
            for mut task in pending {
                if task.as_mut().poll(&mut context).is_pending() {
                    still.push(task);
                }
            }
            let progressed = still.len() < before || !tasks.borrow().is_empty();
            tasks.borrow_mut().extend(still);
            if !progressed {
                return;
            }
        }
    }

    /// The browser's path: favorite edits are queued on the store's writer
    /// lane, which runs them in order when the host runs it, and the
    /// result reaches the list through a task.
    #[test]
    fn without_workers_changes_are_saved_on_the_stores_writer_in_order() {
        let directory = tempfile::tempdir().unwrap();
        let (owner, source) = cooperative(directory.path());
        let owner = Rc::new(owner);
        let tasks = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let spawned = tasks.clone();
        owner.bind_tasks(
            move |task| spawned.borrow_mut().push(task),
            |_| Box::pin(std::future::pending()),
        );
        let notices = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = notices.clone();
        owner.bind(move |event| {
            if matches!(event, crate::RuntimeEvent::Notify(_)) {
                seen.set(seen.get() + 1);
            }
        });
        let loaded = ensure_loaded(&owner);
        let mut loaded = std::pin::pin!(loaded);
        assert_eq!(poll(loaded.as_mut()), None, "read on the writer lane");
        set_key(&owner, "synthetic-a", true);
        set_key(&owner, "synthetic-b", true);
        set_key(&owner, "synthetic-a", false);
        set_key(&owner, "synthetic-c", true);
        played(&owner, "synthetic-b");
        // A blocking request runs the writer's queue up to it, as a turn of
        // the host's loop would.
        owner.services().blocking(|_| Ok(())).unwrap();
        run_tasks(&tasks);
        assert_eq!(poll(loaded.as_mut()), Some(true));
        {
            let flushed = flush(&owner);
            let mut flushed = std::pin::pin!(flushed);
            assert_eq!(
                poll(flushed.as_mut()),
                None,
                "the barrier waits for the writes"
            );
            let (keys, recent) = owner
                .services()
                .blocking(move |store| {
                    Ok((
                        store.favorite_keys(source)?,
                        store.recent(Some(source), Some(ContentKind::Live), 10)?,
                    ))
                })
                .unwrap();
            assert_eq!(keys, ["synthetic-b", "synthetic-c"]);
            assert_eq!(recent.len(), 1);
            run_tasks(&tasks);
            assert_eq!(poll(flushed.as_mut()), Some(true), "everything was saved");
        }
        assert_eq!(unsaved(&owner).load(Ordering::Acquire), 0);
        assert_eq!(notices.get(), 0, "nothing tells the user changes are lost");

        // What a relaunch reads.
        assert!(owner.drain_services());
        drop(owner);
        let (owner, _) = cooperative(directory.path());
        let keys = owner
            .services()
            .blocking(move |store| store.favorite_keys(source))
            .unwrap();
        assert_eq!(keys, ["synthetic-b", "synthetic-c"]);
    }

    #[test]
    fn without_workers_a_failed_history_write_is_reported_by_the_next_barrier() {
        let directory = tempfile::tempdir().unwrap();
        let (owner, _) = cooperative(directory.path());
        let owner = Rc::new(owner);
        // A playlist the store does not have is dropped, as natively; a
        // store error is not.
        owner
            .organization
            .favorites()
            .with(|state| state.borrow_mut().source = Some(SourceId(999)));
        played(&owner, "synthetic-gone");
        let first = flush(&owner);
        let mut first = std::pin::pin!(first);
        assert_eq!(poll(first.as_mut()), None, "queued");
        owner.services().blocking(|_| Ok(())).unwrap();
        assert_eq!(poll(first.as_mut()), Some(true));
        cooperative_failure(&owner).store(true, Ordering::Release);
        let failed = flush(&owner);
        let mut failed = std::pin::pin!(failed);
        assert_eq!(poll(failed.as_mut()), None, "queued");
        let next = flush(&owner);
        let mut next = std::pin::pin!(next);
        assert_eq!(poll(next.as_mut()), None, "queued");
        owner.services().blocking(|_| Ok(())).unwrap();
        assert_eq!(poll(failed.as_mut()), Some(false));
        assert_eq!(poll(next.as_mut()), Some(true), "reported once");
    }

    #[test]
    fn failed_cooperative_recent_clear_keeps_rows_and_can_be_retried() {
        let directory = tempfile::tempdir().unwrap();
        let (owner, source) = cooperative(directory.path());
        owner.catalog.set_shown_source(Some(source));
        let keys = || {
            owner
                .organization
                .favorites()
                .borrow()
                .recent
                .keys()
                .to_vec()
        };
        let saved_count = || {
            owner
                .services()
                .blocking(move |store| store.recent(Some(source), Some(ContentKind::Live), 10))
                .unwrap()
                .len()
        };

        played(&owner, "synthetic-a");
        assert_eq!(saved_count(), 1);
        let raw = rusqlite::Connection::open(directory.path().join("iptv.sqlite")).unwrap();
        let key = "5c".repeat(32);
        raw.pragma_update(None, "key", format!("x'{key}'")).unwrap();
        raw.execute_batch(
            "CREATE TRIGGER generated_clear_failure BEFORE DELETE ON watch_history
             BEGIN SELECT RAISE(ABORT, 'synthetic clear failure'); END;",
        )
        .unwrap();
        let failed = owner.clear_recent_channels();
        played(&owner, "synthetic-b");
        assert_eq!(saved_count(), 2);
        assert_eq!(poll(std::pin::pin!(failed).as_mut()), Some(false));
        assert_eq!(keys(), ["synthetic-b", "synthetic-a"]);

        raw.execute_batch("DROP TRIGGER generated_clear_failure")
            .unwrap();
        let retried = owner.clear_recent_channels();
        played(&owner, "synthetic-a");
        assert_eq!(saved_count(), 1);
        assert_eq!(poll(std::pin::pin!(retried).as_mut()), Some(true));
        assert_eq!(keys(), ["synthetic-a"]);
    }

    #[test]
    fn cooperative_clear_reconciles_recent_rows_after_combined_membership_changes() {
        use iptv_guide::combined::qualified_key;

        let directory = tempfile::tempdir().unwrap();
        let (owner, source) = cooperative(directory.path());
        let owner = Rc::new(owner);
        let added = owner
            .services()
            .blocking(move |store| {
                let mut other = store.source(source)?.unwrap().source;
                other.name = "Synthetic second playlist".into();
                store.add_source(&other)
            })
            .unwrap();
        owner.catalog.set_shown_source(None);
        owner.imports.status.with(|status| {
            let mut status = status.borrow_mut();
            status.combined = true;
            status.enabled = vec![source];
        });
        owner.organization.favorites().with(|state| {
            let mut state = state.borrow_mut();
            state.source = None;
            state.combined_sources = vec![source];
            state.load = Load::Loaded;
        });
        played(&owner, &qualified_key(source.0, "synthetic-old"));
        owner.services().blocking(|_| Ok(())).unwrap();

        let mut prepare = std::pin::pin!(prepare_combined(&owner));
        assert!(poll(prepare.as_mut()).is_none(), "read queued");
        owner.services().blocking_read(|_| Ok(())).unwrap();
        let install = poll(prepare.as_mut())
            .flatten()
            .expect("catalog preparation");
        let saved = owner.clear_recent_channels();
        install();
        let later = qualified_key(source.0, "synthetic-later");
        let unrelated = qualified_key(added.0, "synthetic-unrelated");
        played(&owner, &later);
        played(&owner, &unrelated);
        owner.services().blocking(|_| Ok(())).unwrap();
        assert_eq!(poll(std::pin::pin!(saved).as_mut()), Some(true));
        assert_eq!(
            owner.organization.favorites().borrow().recent.keys(),
            [unrelated, later],
        );
    }

    #[test]
    fn reset_retires_the_writer_and_keeps_counting_previous_writes() {
        let owner = crate::Runtime::default();
        let (writer, inbox) = mpsc::channel();
        owner.organization.favorites().borrow_mut().writer = Some(writer);
        let pending = counted(&owner);
        let previous_failure = cooperative_failure(&owner);

        reset(&owner);

        assert!(matches!(
            inbox.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        assert_eq!(unsaved(&owner).load(Ordering::Acquire), 1);
        previous_failure.store(true, Ordering::Release);
        assert!(!cooperative_failure(&owner).load(Ordering::Acquire));
        drop(pending);
        assert_eq!(unsaved(&owner).load(Ordering::Acquire), 0);
    }

    #[test]
    fn a_writer_that_cannot_start_is_not_kept_and_its_writes_are_not_owed() {
        let mut ports = crate::Ports::for_tests();
        ports.execution = std::sync::Arc::new(NoThreads);
        let owner = crate::Runtime::new(ports);
        owner.start_services();
        watch_time(&owner, SourceId(1), "synthetic-channel".into(), 1_000);
        watch_time(&owner, SourceId(1), "synthetic-channel".into(), 1_000);
        assert_eq!(unsaved(&owner).load(Ordering::Acquire), 0);
        assert!(owner.organization.favorites().borrow().writer.is_none());
        assert!(owner.drain_services());
    }
}

/// The one list against a store, with the native writer lane and tasks.
#[cfg(all(test, feature = "native"))]
mod store_tests {
    use super::*;
    use crate::Runtime;
    use iptv_guide::combined::qualified_key;
    use std::time::Duration;

    fn run(test: impl AsyncFnOnce(Rc<Runtime>)) {
        let directory = tempfile::tempdir().unwrap();
        let ports = crate::Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x59; 32]))
        });
        let owner = Rc::new(Runtime::new(ports));
        owner.bind_tasks(
            |task| drop(tokio::task::spawn_local(task)),
            |duration| Box::pin(tokio::time::sleep(duration)),
        );
        owner.start_services();
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&executor, async {
            tokio::time::timeout(Duration::from_secs(15), test(owner.clone()))
                .await
                .expect("favorites scenario timed out");
        });
        assert!(owner.drain_services());
    }

    /// Adds a playlist with channels `channels` (stored ids) to the store.
    async fn playlist(owner: &Rc<Runtime>, name: &str, channels: &[&str]) -> SourceId {
        let name = name.to_owned();
        let body: String = std::iter::once("#EXTM3U\n".to_owned())
            .chain(channels.iter().map(|id| {
                format!("#EXTINF:-1 tvg-id=\"{id}\",{id}\nhttps://example.invalid/{id}.ts\n")
            }))
            .collect();
        let ids: Vec<String> = channels.iter().map(|id| (*id).to_owned()).collect();
        owner
            .services()
            .call(move |store| {
                let source = store.add_source(&iptv_providers::model::Source {
                    name,
                    config: iptv_providers::model::SourceConfig::M3u(
                        iptv_providers::model::M3uSourceConfig {
                            location: iptv_providers::SecretUrl::new(
                                "https://example.invalid/generated.m3u",
                            ),
                            user_agent: None,
                            referrer: None,
                            origin: None,
                        },
                    ),
                })?;
                let mut parsed = iptv_providers::m3u::parse_m3u(&body);
                for (channel, id) in parsed.channels.items.iter_mut().zip(&ids) {
                    channel.id = iptv_providers::ContentId::from_stored(id.clone());
                }
                store.replace_catalog(source, &parsed.groups, &parsed.channels.items, &[], &[])?;
                Ok(source)
            })
            .await
            .unwrap()
    }

    /// Shows `sources` together (All playlists) with every channel of
    /// `channels` in the catalog.
    fn show_combined(owner: &Runtime, sources: &[SourceId], channels: &[(SourceId, &str)]) {
        owner.organization.favorites().with(|state| {
            let mut state = state.borrow_mut();
            state.source = None;
            state.combined_sources = sources.to_vec();
            state.index = KeyIndex::from_keys(
                channels
                    .iter()
                    .map(|(source, id)| qualified_key(source.0, id)),
            );
        });
    }

    fn key(source: SourceId, id: &str) -> FavoriteKey {
        (source, id.to_owned())
    }

    fn memory(owner: &Runtime) -> Vec<FavoriteKey> {
        owner
            .organization
            .favorites()
            .with(|state| state.borrow().list.keys().to_vec())
    }

    async fn saved(owner: &Rc<Runtime>) -> Vec<FavoriteKey> {
        assert!(flush(owner).await, "every edit committed");
        owner
            .services()
            .call(|store| store.all_favorites())
            .await
            .unwrap()
    }

    /// One preparation serves a playlist alone and All playlists: each
    /// installs its own view, and history cleared meanwhile empties the
    /// recent channels of a playlist alone but leaves those of All playlists.
    #[test]
    fn preparation_installs_a_playlist_alone_and_all_playlists() {
        run(async |owner| {
            let alpha = playlist(&owner, "Alpha", &["a1"]).await;
            let beta = playlist(&owner, "Beta", &["b1"]).await;
            show_combined(&owner, &[alpha, beta], &[(alpha, "a1"), (beta, "b1")]);
            assert!(ensure_loaded(&owner).await);
            played(&owner, &qualified_key(alpha.0, "a1"));
            played(&owner, &qualified_key(beta.0, "b1"));
            assert!(flush(&owner).await);
            let view = || {
                owner.organization.favorites().with(|state| {
                    let state = state.borrow();
                    let mut recent = state.recent.keys().to_vec();
                    recent.sort();
                    (state.source, state.combined_sources.clone(), recent)
                })
            };
            let revise = || {
                owner
                    .organization
                    .favorites()
                    .with(|state| state.borrow_mut().history_revision += 1);
            };

            prepare_source(&owner, Some(alpha)).await.unwrap()();
            assert_eq!(view(), (Some(alpha), vec![], vec!["a1".to_owned()]));
            prepare_combined(&owner).await.unwrap()();
            let both = vec![qualified_key(alpha.0, "a1"), qualified_key(beta.0, "b1")];
            assert_eq!(view(), (None, vec![alpha, beta], both.clone()));

            let install = prepare_source(&owner, Some(beta)).await.unwrap();
            revise();
            install();
            assert_eq!(view(), (Some(beta), vec![], vec![]));
            let install = prepare_combined(&owner).await.unwrap();
            revise();
            install();
            assert_eq!(view(), (None, vec![alpha, beta], vec![]));
        });
    }

    /// Stars, unstars, single moves and overlapping saves of two views:
    /// memory and store apply the same edits in the same order and agree.
    #[test]
    fn memory_and_store_agree_after_interleaved_edits() {
        run(async |owner| {
            let alpha = playlist(&owner, "Alpha", &["a1", "a2", "a3"]).await;
            let beta = playlist(&owner, "Beta", &["b1", "b2"]).await;
            let all = [
                (alpha, "a1"),
                (alpha, "a2"),
                (alpha, "a3"),
                (beta, "b1"),
                (beta, "b2"),
            ];
            show_combined(&owner, &[alpha, beta], &all);
            assert!(ensure_loaded(&owner).await);
            let q = |source: SourceId, id: &str| qualified_key(source.0, id);
            for (source, id) in [(alpha, "a1"), (beta, "b1"), (alpha, "a2"), (beta, "b2")] {
                set_key(&owner, &q(source, id), true);
            }
            set_key(&owner, &q(beta, "b2"), false);
            reorder(&owner, &q(alpha, "a2"), 0);
            // Alpha's own view, then Beta's, saved one after the other.
            let alpha_save = {
                owner.organization.favorites().with(|s| {
                    let mut s = s.borrow_mut();
                    s.source = Some(alpha);
                    s.index = KeyIndex::from_keys(["a1", "a2", "a3"].map(String::from));
                });
                set_key(&owner, "a3", true);
                save_order(
                    &owner,
                    FavoritesView::Playlist(alpha),
                    vec!["a3".into(), "a1".into(), "a2".into()],
                )
            };
            alpha_save.await.unwrap();
            show_combined(&owner, &[alpha, beta], &all);
            save_order(
                &owner,
                FavoritesView::All,
                vec![q(beta, "b1"), q(alpha, "a3")],
            )
            .await
            .unwrap();
            assert_eq!(
                memory(&owner),
                [
                    key(beta, "b1"),
                    key(alpha, "a1"),
                    key(alpha, "a3"),
                    key(alpha, "a2")
                ]
            );
            assert_eq!(saved(&owner).await, memory(&owner));
        });
    }

    #[test]
    fn undo_restores_the_persisted_position_among_missing_and_other_playlist_favorites() {
        run(async |owner| {
            let alpha = playlist(&owner, "Alpha", &["a1", "a2", "a3"]).await;
            let beta = playlist(&owner, "Beta", &["b1", "b2"]).await;
            let q = |source: SourceId, id: &str| qualified_key(source.0, id);
            show_combined(
                &owner,
                &[alpha, beta],
                &[(alpha, "a1"), (alpha, "a2"), (alpha, "a3"), (beta, "b1")],
            );
            assert!(ensure_loaded(&owner).await);
            let original = [
                key(alpha, "gone"),
                key(beta, "b1"),
                key(alpha, "a2"),
                key(beta, "gone"),
                key(alpha, "a3"),
            ];
            for (source, id) in &original {
                set_key(&owner, &q(*source, id), true);
            }
            let removed = remove_for_undo(&owner, &q(alpha, "a2")).unwrap();
            assert!(remove_for_undo(&owner, &q(alpha, "a2")).is_none());
            assert!(!memory(&owner).contains(&key(alpha, "a2")));
            // Undo still refers to the original playlist when the view has changed.
            show_combined(&owner, &[beta], &[(beta, "b1"), (beta, "b2")]);
            set_key(&owner, &q(beta, "b2"), true);
            undo_removal(&owner, removed);
            let expected: Vec<_> = original.into_iter().chain([key(beta, "b2")]).collect();
            assert_eq!(memory(&owner), expected);
            assert_eq!(saved(&owner).await, expected);

            show_combined(&owner, &[alpha, beta], &[(alpha, "a2")]);
            let channel = q(alpha, "a2");
            let old = remove_for_undo(&owner, &channel).unwrap();
            set_key(&owner, &channel, true);
            set_key(&owner, &channel, false);
            undo_removal(&owner, old);
            assert!(!saved(&owner).await.contains(&key(alpha, "a2")));
        });
    }

    /// Edits made before the list is first read are applied once: onto the
    /// saved list, then saved.
    #[test]
    fn edits_before_the_first_read_are_replayed_once() {
        run(async |owner| {
            let alpha = playlist(&owner, "Alpha", &["a1", "a2"]).await;
            owner
                .services()
                .call(move |store| {
                    store.set_favorite(alpha, &iptv_providers::ContentId::from_stored("a1"), true)
                })
                .await
                .unwrap();
            show_combined(&owner, &[alpha], &[(alpha, "a1"), (alpha, "a2")]);
            set_key(&owner, &qualified_key(alpha.0, "a2"), true);
            let first = ensure_loaded(&owner);
            let second = ensure_loaded(&owner);
            assert!(first.await && second.await);
            assert_eq!(memory(&owner), [key(alpha, "a1"), key(alpha, "a2")]);
            assert_eq!(saved(&owner).await, memory(&owner));
        });
    }

    /// While a playlist is being deleted its favorites show nowhere and
    /// keep their places; an edit made before the delete commits first.
    #[test]
    fn a_deleted_playlists_favorites_leave_after_earlier_edits() {
        run(async |owner| {
            let alpha = playlist(&owner, "Alpha", &["a1", "a2"]).await;
            let beta = playlist(&owner, "Beta", &["b1"]).await;
            let all = [(alpha, "a1"), (alpha, "a2"), (beta, "b1")];
            show_combined(&owner, &[alpha, beta], &all);
            assert!(ensure_loaded(&owner).await);
            let q = |source: SourceId, id: &str| qualified_key(source.0, id);
            set_key(&owner, &q(alpha, "a1"), true);
            set_key(&owner, &q(beta, "b1"), true);
            set_key(&owner, &q(alpha, "a2"), true);
            reorder(&owner, &q(alpha, "a2"), 0);
            let leaving = begin_leaving(&owner, beta);
            assert_eq!(ordered_keys(&owner), [q(alpha, "a2"), q(alpha, "a1")]);
            // Refused: Beta is leaving.
            set_key(&owner, &q(beta, "b1"), false);
            assert!(leaving.await);
            assert_eq!(
                saved(&owner).await,
                [key(alpha, "a2"), key(alpha, "a1"), key(beta, "b1")]
            );
            owner
                .services()
                .call(move |store| store.delete_source(beta))
                .await
                .unwrap();
            end_leaving(&owner, beta, true);
            assert_eq!(memory(&owner), [key(alpha, "a2"), key(alpha, "a1")]);
            assert_eq!(saved(&owner).await, memory(&owner));
            // A failed delete shows the favorites again, in place.
            let leaving = begin_leaving(&owner, alpha);
            assert!(leaving.await);
            end_leaving(&owner, alpha, false);
            assert_eq!(ordered_keys(&owner), [q(alpha, "a2"), q(alpha, "a1")]);
        });
    }

    /// A draft rebased after a refresh: a row that left does not hand its
    /// place to a favorite that came back.
    #[test]
    fn a_rebased_draft_keeps_a_returning_favorite_in_its_place() {
        run(async |owner| {
            let alpha = playlist(&owner, "Alpha", &["a", "b", "c", "d"]).await;
            let q = |id: &str| qualified_key(alpha.0, id);
            // Saved B, D, A, C with D missing; the draft orders C, A, B.
            owner.organization.favorites().with(|state| {
                let mut state = state.borrow_mut();
                state.list = Favorites::from_keys(["b", "d", "a", "c"].map(|id| key(alpha, id)));
                state.load = Load::Loaded;
            });
            show_combined(
                &owner,
                &[alpha],
                &[(alpha, "a"), (alpha, "c"), (alpha, "d")],
            );
            // A refresh dropped B and brought D back.
            let rebased = rebased_order(&owner, &[q("c"), q("a"), q("b")]);
            assert_eq!(rebased, [q("d"), q("c"), q("a")]);
        });
    }

    /// The first read failed: edits made after it neither save nor hang
    /// what waits for them (a barrier resolves, unsaved).
    #[test]
    fn edits_after_a_failed_first_read_do_not_hang_a_barrier() {
        let directory = tempfile::tempdir().unwrap();
        let ports = crate::Ports::new(directory.path().into(), |_| {
            Err(StoreError::Unavailable("generated key failure").into())
        });
        let owner = Rc::new(Runtime::new(ports));
        owner.bind_tasks(
            |task| drop(tokio::task::spawn_local(task)),
            |duration| Box::pin(tokio::time::sleep(duration)),
        );
        owner.start_services();
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let notices = Rc::new(std::cell::RefCell::new(Vec::new()));
        let heard = notices.clone();
        owner.bind(move |event| {
            if let crate::RuntimeEvent::Notify(text) = event {
                heard.borrow_mut().push(text);
            }
        });
        tokio::task::LocalSet::new().block_on(&executor, async {
            tokio::time::timeout(Duration::from_secs(15), async {
                show_combined(&owner, &[SourceId(1)], &[(SourceId(1), "a")]);
                assert!(!ensure_loaded(&owner).await);
                assert!(notices.borrow().is_empty(), "nothing was lost yet");
                set_key(&owner, &qualified_key(1, "a"), true);
                assert!(!flush(&owner).await, "nothing was saved");
                // The star was dropped with the failed read, and said so.
                assert_eq!(*notices.borrow(), [CHANGE_NOT_SAVED]);
                assert!(memory(&owner).is_empty());
            })
            .await
            .expect("the barrier resolved");
        });
        assert!(owner.drain_services());
    }

    /// The store file through a connection of the test's own.
    fn raw(directory: &std::path::Path) -> rusqlite::Connection {
        let connection = rusqlite::Connection::open(directory.join("iptv.sqlite")).unwrap();
        let key: String = [0x59_u8; 32].iter().map(|b| format!("{b:02x}")).collect();
        connection
            .pragma_update(None, "key", format!("x'{key}'"))
            .unwrap();
        connection
    }

    /// A real SQLite failure fails a batch: its edits are dropped, the
    /// saved list read right after it is installed, an edit queued after
    /// the failing batch is replayed onto it and saved, and a notice says
    /// the change was not saved.
    #[test]
    fn a_failed_batch_installs_the_saved_list_and_replays_the_next_edit() {
        let directory = tempfile::tempdir().unwrap();
        let ports = crate::Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x59; 32]))
        });
        let owner = Rc::new(Runtime::new(ports));
        owner.bind_tasks(
            |task| drop(tokio::task::spawn_local(task)),
            |duration| Box::pin(tokio::time::sleep(duration)),
        );
        owner.start_services();
        let notices = Rc::new(std::cell::RefCell::new(Vec::new()));
        let heard = notices.clone();
        owner.bind(move |event| {
            if let crate::RuntimeEvent::Notify(text) = event {
                heard.borrow_mut().push(text);
            }
        });
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let home = directory.path().to_owned();
        tokio::task::LocalSet::new().block_on(&executor, async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let alpha = playlist(&owner, "Alpha", &["a", "b", "poison", "c"]).await;
                let all = [(alpha, "a"), (alpha, "b"), (alpha, "poison"), (alpha, "c")];
                show_combined(&owner, &[alpha], &all);
                assert!(ensure_loaded(&owner).await);
                let q = |id: &str| qualified_key(alpha.0, id);
                set_key(&owner, &q("a"), true);
                set_key(&owner, &q("b"), true);
                assert!(flush(&owner).await);
                raw(&home)
                    .execute_batch(
                        "CREATE TRIGGER generated_poison BEFORE INSERT ON favorites
                         WHEN NEW.channel_id = 'poison'
                         BEGIN SELECT RAISE(ABORT, 'generated failure'); END;",
                    )
                    .unwrap();
                // Hold the writer lane, so the failing batch and the edit
                // after it are drained separately.
                let (entered, wait_entered) = std::sync::mpsc::channel();
                let (release, released) = std::sync::mpsc::channel::<()>();
                let hold = owner.services().call(move |_| {
                    entered.send(()).unwrap();
                    released.recv().unwrap();
                    Ok(())
                });
                wait_entered.recv().unwrap();
                // Batch 1: a reorder and the failing star.
                reorder(&owner, &q("b"), 0);
                set_key(&owner, &q("poison"), true);
                let (entered2, wait_entered2) = std::sync::mpsc::channel();
                let (release2, released2) = std::sync::mpsc::channel::<()>();
                let hold2 = owner.services().call(move |_| {
                    entered2.send(()).unwrap();
                    released2.recv().unwrap();
                    Ok(())
                });
                release.send(()).unwrap();
                // Batch 1 ran and failed; the lane waits in the second hold.
                wait_entered2.recv().unwrap();
                set_key(&owner, &q("c"), true);
                release2.send(()).unwrap();
                hold.await.unwrap();
                hold2.await.unwrap();
                // Once the failure is handled, what was queued after it saves.
                while notices.borrow().is_empty() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                assert!(flush(&owner).await);
                let expected = [key(alpha, "a"), key(alpha, "b"), key(alpha, "c")];
                assert_eq!(memory(&owner), expected);
                assert_eq!(saved(&owner).await, expected);
                assert_eq!(*notices.borrow(), [CHANGE_NOT_SAVED]);
            })
            .await
            .expect("favorites scenario timed out");
        });
        assert!(owner.drain_services());
    }

    /// Busy retries wait on this clock, which the test advances by hand:
    /// each wait asked for is recorded, and ends when the test fires it.
    #[derive(Clone, Default)]
    struct ManualClock(Rc<std::cell::RefCell<Vec<RetryWait>>>);
    type RetryWait = (Duration, Option<tokio::sync::oneshot::Sender<()>>);

    impl ManualClock {
        fn install(owner: &Runtime) -> Self {
            let clock = Self::default();
            let waits = clock.0.clone();
            owner.organization.favorites().with(|state| {
                state.borrow_mut().retry_clock = Some(Rc::new(move |wait| {
                    let (fire, fired) = tokio::sync::oneshot::channel();
                    waits.borrow_mut().push((wait, Some(fire)));
                    Box::pin(async move {
                        let _ = fired.await;
                    })
                }));
            });
            clock
        }

        fn waits(&self) -> Vec<Duration> {
            self.0.borrow().iter().map(|(wait, _)| *wait).collect()
        }

        /// Until `count` retries have asked for their wait.
        async fn asked(&self, count: usize) {
            while self.0.borrow().len() < count {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        fn fire(&self, index: usize) {
            if let Some(fire) = self.0.borrow_mut()[index].1.take() {
                let _ = fire.send(());
            }
        }
    }

    /// Another connection takes the store's write lock and holds it until
    /// the returned sender is used: the store's own busy wait runs out.
    fn hold_write_lock(
        home: &std::path::Path,
    ) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
        let home = home.to_owned();
        let (locked, wait_locked) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let raw = raw(&home);
            raw.execute_batch("BEGIN IMMEDIATE").unwrap();
            locked.send(()).unwrap();
            let _ = released.recv();
            raw.execute_batch("COMMIT").unwrap();
        });
        wait_locked.recv().unwrap();
        (release, holder)
    }

    #[test]
    fn busy_retry_waits_follow_the_schedule_and_stop_growing() {
        let waits: Vec<u128> = (0..=7).map(|a| busy_backoff(a).as_millis()).collect();
        assert_eq!(waits, [50, 50, 100, 200, 400, 800, 800, 800]);
    }

    /// A busy database (another connection holds the write lock past the
    /// store's own wait): the batch goes back to the head of the queue and
    /// is retried after the first step of the backoff, without holding the
    /// writer lane. An edit made meanwhile and a read of the list in between
    /// leave each edit saved once, in memory and in the store.
    #[test]
    fn a_busy_batch_is_retried_later_and_saved_once() {
        let directory = tempfile::tempdir().unwrap();
        let ports = crate::Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x59; 32]))
        });
        let owner = Rc::new(Runtime::new(ports));
        owner.bind_tasks(
            |task| drop(tokio::task::spawn_local(task)),
            |duration| Box::pin(tokio::time::sleep(duration)),
        );
        owner.start_services();
        let clock = ManualClock::install(&owner);
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let home = directory.path().to_owned();
        tokio::task::LocalSet::new().block_on(&executor, async {
            tokio::time::timeout(Duration::from_secs(40), async {
                let alpha = playlist(&owner, "Alpha", &["a", "b", "c"]).await;
                let all = [(alpha, "a"), (alpha, "b"), (alpha, "c")];
                show_combined(&owner, &[alpha], &all);
                assert!(ensure_loaded(&owner).await);
                let q = |id: &str| qualified_key(alpha.0, id);
                set_key(&owner, &q("a"), true);
                assert!(flush(&owner).await);
                let (release, holder) = hold_write_lock(&home);
                set_key(&owner, &q("b"), true);
                // The batch came back busy: its retry waits on the clock.
                clock.asked(1).await;
                assert_eq!(clock.waits(), [Duration::from_millis(50)]);
                // Meanwhile: another edit and a read of the saved list.
                set_key(&owner, &q("c"), true);
                resync(&owner);
                release.send(()).unwrap();
                holder.join().unwrap();
                clock.fire(0);
                assert!(flush(&owner).await, "saved after the lock went");
                assert_eq!(clock.waits().len(), 1, "one retry saved both edits");
                let expected = [key(alpha, "a"), key(alpha, "b"), key(alpha, "c")];
                assert_eq!(saved(&owner).await, expected);
                for _ in 0..100 {
                    if memory(&owner) == expected {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                assert_eq!(memory(&owner), expected);
            })
            .await
            .expect("favorites scenario timed out");
        });
        assert!(owner.drain_services());
    }

    /// Edits waiting on a busy retry's timer when the owner resets are not
    /// lost: a last drain on the writer lane commits them before the next
    /// owner's first read, and the old timer drains nothing after it.
    #[test]
    fn a_reset_commits_edits_waiting_on_a_busy_retry() {
        let directory = tempfile::tempdir().unwrap();
        let ports = crate::Ports::new(directory.path().into(), |_| {
            Ok(crate::model::DatabaseKey::from_bytes([0x59; 32]))
        });
        let owner = Rc::new(Runtime::new(ports));
        owner.bind_tasks(
            |task| drop(tokio::task::spawn_local(task)),
            |duration| Box::pin(tokio::time::sleep(duration)),
        );
        owner.start_services();
        let clock = ManualClock::install(&owner);
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let home = directory.path().to_owned();
        tokio::task::LocalSet::new().block_on(&executor, async {
            tokio::time::timeout(Duration::from_secs(40), async {
                let alpha = playlist(&owner, "Alpha", &["a"]).await;
                show_combined(&owner, &[alpha], &[(alpha, "a")]);
                assert!(ensure_loaded(&owner).await);
                let (release, holder) = hold_write_lock(&home);
                set_key(&owner, &qualified_key(alpha.0, "a"), true);
                clock.asked(1).await;
                // The last drain is queued now and waits for the lock.
                reset(&owner);
                release.send(()).unwrap();
                holder.join().unwrap();
                show_combined(&owner, &[alpha], &[(alpha, "a")]);
                assert!(ensure_loaded(&owner).await);
                assert_eq!(memory(&owner), [key(alpha, "a")]);
                clock.fire(0);
                assert!(flush(&owner).await);
                assert_eq!(saved(&owner).await, [key(alpha, "a")]);
                assert_eq!(memory(&owner), [key(alpha, "a")]);
                assert_eq!(clock.waits().len(), 1);
            })
            .await
            .expect("favorites scenario timed out");
        });
        assert!(owner.drain_services());
    }

    // These fixtures expect a nonempty count. Clear the previous result so
    // even a repeated count publishes a change. An edit flush alone does not
    // wait for the missing-favorites read on the same lane.
    async fn recount_missing(owner: &Rc<Runtime>) -> Vec<FavoriteKey> {
        let changed = Rc::new(tokio::sync::Notify::new());
        let signal = changed.clone();
        owner.bind(move |event| {
            if matches!(event, crate::RuntimeEvent::FavoriteOrderChanged) {
                signal.notify_one();
            }
        });
        // Loading the initial snapshot starts a count of its own. Let it
        // publish before clearing the list and requesting the next generation.
        while owner
            .organization
            .favorites()
            .with(|s| s.borrow().missing_pending)
        {
            changed.notified().await;
        }
        let generation = owner.organization.favorites().with(|state| {
            let mut state = state.borrow_mut();
            state.missing.clear();
            state.missing_requested + 1
        });
        count_missing(owner);
        loop {
            changed.notified().await;
            let completed = owner.organization.favorites().with(|state| {
                let state = state.borrow();
                state.missing_requested == generation && !state.missing_pending
            });
            if completed {
                break;
            }
        }
        owner.unbind();
        missing(owner)
    }

    /// Only playlists with a successful update are counted, and a failed
    /// update keeps the last count: missing means "not in the last catalog
    /// that was installed", never "not seen during a refresh".
    #[test]
    fn missing_favorites_count_only_settled_catalogs_across_a_failed_update() {
        run(async |owner| {
            let alpha = playlist(&owner, "Alpha", &["a1"]).await;
            let fresh = owner
                .services()
                .call(|store| {
                    store.add_source(&iptv_providers::model::Source {
                        name: "Generated never imported".into(),
                        config: iptv_providers::model::SourceConfig::M3u(
                            iptv_providers::model::M3uSourceConfig {
                                location: iptv_providers::SecretUrl::new(
                                    "https://example.invalid/fresh.m3u",
                                ),
                                user_agent: None,
                                referrer: None,
                                origin: None,
                            },
                        ),
                    })
                })
                .await
                .unwrap();
            owner
                .services()
                .call(move |store| {
                    for (source, id) in [(alpha, "a1"), (alpha, "a-gone"), (fresh, "f1")] {
                        store.set_favorite(
                            source,
                            &iptv_providers::ContentId::from_stored(id),
                            true,
                        )?;
                    }
                    Ok(())
                })
                .await
                .unwrap();
            show_combined(&owner, &[alpha, fresh], &[(alpha, "a1")]);
            assert!(ensure_loaded(&owner).await);
            // The playlist still loading its first update counts nothing.
            assert_eq!(recount_missing(&owner).await, [key(alpha, "a-gone")]);
            // An update that fails keeps the catalog, and the count.
            owner
                .services()
                .call(move |store| {
                    store.record_import_failure(alpha, crate::model::ImportErrorKind::Network)
                })
                .await
                .unwrap();
            // A fresh count, not the last one kept.
            assert_eq!(recount_missing(&owner).await, [key(alpha, "a-gone")]);
        });
    }

    /// Remove missing favorites removes only those still missing: one
    /// whose channel came back before the removal committed stays, in its
    /// place, in memory and in the store.
    #[test]
    fn a_missing_favorite_that_came_back_is_not_removed() {
        run(async |owner| {
            let alpha = playlist(&owner, "Alpha", &["a1", "a2"]).await;
            owner
                .services()
                .call(move |store| {
                    for id in ["a1", "back", "a2"] {
                        store.set_favorite(
                            alpha,
                            &iptv_providers::ContentId::from_stored(id),
                            true,
                        )?;
                    }
                    Ok(())
                })
                .await
                .unwrap();
            show_combined(&owner, &[alpha], &[(alpha, "a1"), (alpha, "a2")]);
            assert!(ensure_loaded(&owner).await);
            let confirmed = vec![key(alpha, "back")];
            owner.organization.favorites().with(|s| {
                s.borrow_mut().missing = confirmed.clone();
            });
            // The update brought the channel back while the question was
            // open: it is in the store's catalog, not yet on screen.
            owner
                .services()
                .call(move |store| {
                    let body = "#EXTM3U\n#EXTINF:-1,a1\nhttps://example.invalid/a1.ts\n\
                                #EXTINF:-1,back\nhttps://example.invalid/back.ts\n\
                                #EXTINF:-1,a2\nhttps://example.invalid/a2.ts\n";
                    let mut parsed = iptv_providers::m3u::parse_m3u(body);
                    for (channel, id) in parsed.channels.items.iter_mut().zip(["a1", "back", "a2"])
                    {
                        channel.id = iptv_providers::ContentId::from_stored(id);
                    }
                    store.replace_catalog(alpha, &parsed.groups, &parsed.channels.items, &[], &[])
                })
                .await
                .unwrap();
            let removal = remove_missing(&owner, confirmed);
            // Removed at once in memory, as confirmed…
            assert_eq!(memory(&owner), [key(alpha, "a1"), key(alpha, "a2")]);
            assert!(removal.await);
            // …and back in its place once the store kept it.
            let expected = [key(alpha, "a1"), key(alpha, "back"), key(alpha, "a2")];
            assert_eq!(saved(&owner).await, expected);
            // Memory reads the list again and has it back in its place.
            for _ in 0..100 {
                if memory(&owner) == expected {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(memory(&owner), expected);
        });
    }

    /// A favorite whose channel is missing from the playlist's last
    /// successful import is counted, and removing it unstars exactly it.
    #[test]
    fn missing_favorites_are_counted_and_removed() {
        run(async |owner| {
            let alpha = playlist(&owner, "Alpha", &["a1"]).await;
            owner
                .services()
                .call(move |store| {
                    for id in ["a1", "generated-gone"] {
                        store.set_favorite(
                            alpha,
                            &iptv_providers::ContentId::from_stored(id),
                            true,
                        )?;
                    }
                    Ok(())
                })
                .await
                .unwrap();
            show_combined(&owner, &[alpha], &[(alpha, "a1")]);
            assert!(ensure_loaded(&owner).await);
            let counted = recount_missing(&owner).await;
            assert!(flush(&owner).await);
            assert_eq!(counted, [key(alpha, "generated-gone")]);
            assert!(remove_missing(&owner, missing(&owner)).await);
            assert!(missing(&owner).is_empty());
            assert_eq!(saved(&owner).await, [key(alpha, "a1")]);
        });
    }
}

/// Membership in the viewer's shared Favorites, across playlists.
pub(crate) fn sports_favorite(owner: &super::Runtime, channel: &iptv_core::live::Identity) -> bool {
    owner.organization.favorites().with(|state| {
        let state = state.borrow();
        let source = SourceId(channel.source);
        !state.leaving.contains(&source)
            && state.uids.get(&source) == Some(&channel.incarnation)
            && state.list.contains(&(source, channel.channel.clone()))
    })
}
