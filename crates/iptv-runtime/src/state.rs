//! Owned application state; all types here are independent of the shell.
use iptv_guide::EpgSchedule;
use iptv_import::CancelToken;
use iptv_library::{GuideSnapshot, Playlist, SourceId, SourceLine};
use iptv_store_sqlite::StoredSource;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::{Rc, Weak},
};

#[derive(Clone, Copy)]
pub(crate) enum GuideSourceRead {
    Waiting,
    Reading(u64),
}

impl GuideSourceRead {
    pub(crate) fn includes(self, revision: u64) -> bool {
        match self {
            Self::Waiting => true,
            Self::Reading(read) => read >= revision,
        }
    }
}

pub struct ImportWork {
    pub(crate) finished: Cell<bool>,
    pub(crate) catalog_done: Cell<bool>,
    /// The combined guide generation still expecting this stored catalog.
    pub(crate) stored_catalog_generation: Cell<Option<u64>>,
    /// Configuration admission for a standalone guide update.
    pub(crate) guide_source_read: Cell<Option<GuideSourceRead>>,
    pub cancel: CancelToken,
    /// Stops the guide phase alone, at once, also while the playlist is
    /// still being fetched (which goes on): the worker then downloads and
    /// stores no guide, whenever it gets there.
    pub guide: CancelToken,
    /// Newer work for the source replaced this (another import, an update
    /// asked for): that work sets the next guide check, or keeps the owed
    /// one when it fails. Not set by a guide action, which revokes the
    /// handoff and leaves the source without such work.
    pub superseded: Cell<bool>,
    /// Tasks waiting for [`Self::finish`].
    pub(crate) waiting: RefCell<Vec<futures_channel::oneshot::Sender<()>>>,
}
impl ImportWork {
    pub fn finished(&self) -> bool {
        self.finished.get()
    }
    pub fn finish(&self) {
        self.finished.set(true);
        for waiting in self.waiting.take() {
            let _ = waiting.send(());
        }
    }
    /// Resolves when the work has finished (at once if it has).
    pub fn until_finished(&self) -> impl std::future::Future<Output = ()> + 'static {
        let wait = (!self.finished.get()).then(|| {
            let (sender, receiver) = futures_channel::oneshot::channel();
            self.waiting.borrow_mut().push(sender);
            receiver
        });
        async move {
            if let Some(wait) = wait {
                let _ = wait.await;
            }
        }
    }
    pub fn playlist_done(&self) {
        self.catalog_done.set(true);
    }
    pub fn cancel_guide(&self) {
        self.guide.cancel();
        if self.catalog_done.get() {
            self.cancel.cancel();
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct LibrarySnapshot {
    pub playlists: Vec<Playlist>,
    pub details: BTreeMap<SourceId, StoredSource>,
    pub imports: BTreeMap<SourceId, iptv_store_sqlite::ImportStatus>,
    pub active: Option<SourceId>,
}

/// The current single-source schedule can enter the combined catalog without
/// dropping a portal session, account format, connection limit or loaded guide.
#[derive(Clone)]
pub struct SingleSchedule {
    pub source: SourceId,
    pub schedule: Rc<EpgSchedule>,
    pub limit: Option<u32>,
    pub pending: Option<Rc<ImportWork>>,
    pub revision: Option<Weak<ImportWork>>,
}

#[derive(Default)]
pub struct StatusSnapshot {
    pub library: Option<LibrarySnapshot>,
    pub combined: bool,
    pub enabled: Vec<SourceId>,
    pub guides: BTreeMap<SourceId, CachedGuide>,
    pub lines: BTreeMap<SourceId, Vec<SourceLine>>,
}

pub(crate) struct CachedGuide {
    pub(crate) summary: GuideSnapshot,
    pub(crate) has_feeds: bool,
}

/// Organization read atomically for one committed library version.
pub struct OrganizationSnapshot {
    pub organization: iptv_guide::Organization,
    pub lists: Vec<(String, String, Vec<String>)>,
}

pub(crate) struct RefreshSource {
    pub(crate) id: SourceId,
    pub(crate) incarnation: String,
    pub(crate) last_attempt_at: Option<i64>,
    pub(crate) policy: iptv_library::SourcePolicy,
}

#[derive(Clone, Copy)]
pub struct Matching<'a> {
    pub channels: &'a [iptv_providers::model::Channel],
    pub overrides: &'a iptv_epg::Overrides,
}

impl Matching<'_> {
    pub fn fingerprint(&self) -> u64 {
        iptv_import::matching_fingerprint(self.channels, self.overrides)
    }
}
