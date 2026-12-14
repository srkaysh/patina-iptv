//! Per-owner import, refresh, and guide-work state.

use crate::{ImportWork, Slot, SourceId, StatusSnapshot, guide_checks, model};
use iptv_import::CancelToken;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    rc::{Rc, Weak},
};

type GuideUpdates = Vec<(SourceId, Rc<ImportWork>)>;

/// Orders guide downloads against source edits on the store writer.
#[derive(Default)]
pub(crate) struct GuideSourceWrites {
    issued: u64,
    pub(crate) committed: u64,
    pub(crate) handled_by_update: u64,
    pub(crate) status_revision: u64,
    /// Other guide operations supersede deferred viewer requests.
    pub(crate) update_epoch: u64,
    pending: usize,
    waiters: Vec<futures_channel::oneshot::Sender<()>>,
}

impl GuideSourceWrites {
    pub(crate) fn revision(&self) -> u64 {
        if self.pending == 0 {
            self.committed
        } else {
            self.issued
        }
    }

    pub(crate) fn status_is_current(&self) -> bool {
        self.pending == 0 && self.status_revision >= self.committed
    }

    pub(crate) fn begin(&mut self) -> u64 {
        self.issued += 1;
        self.pending += 1;
        self.issued
    }

    pub(crate) fn finish(&mut self) {
        self.pending -= 1;
        if self.pending == 0 {
            for waiter in self.waiters.drain(..) {
                let _ = waiter.send(());
            }
        }
    }

    pub(crate) fn wait(&mut self) -> Option<futures_channel::oneshot::Receiver<()>> {
        (self.pending != 0).then(|| {
            let (sender, receiver) = futures_channel::oneshot::channel();
            self.waiters.push(sender);
            receiver
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum SwitchIntent {
    #[default]
    None,
    Single,
    Combined,
    Startup,
}

pub(crate) struct State {
    pub(super) activity: RefCell<BTreeMap<SourceId, model::Activity>>,
    pub(super) generation: Slot<Cell<u64>>,
    pub(super) generation_owner: Cell<Option<SourceId>>,
    pub(super) switch_ticket: Cell<u64>,
    pub(super) switch_committed: Cell<u64>,
    pub(super) switch_intent: Cell<SwitchIntent>,
    pub(super) imports: Slot<RefCell<HashMap<SourceId, (u64, CancelToken)>>>,
    pub(super) attempts: Slot<RefCell<HashMap<SourceId, i64>>>,
    pub(super) tickets: Slot<Cell<u64>>,
    pub(super) completions: Slot<RefCell<HashMap<SourceId, Weak<ImportWork>>>>,
    pub(super) resume: Slot<Cell<bool>>,
    pub(super) rebuild: Slot<Cell<u64>>,
    pub(super) epoch: Slot<Cell<i64>>,
    pub(super) updating: Slot<RefCell<GuideUpdates>>,
    pub(crate) guide_source_writes: RefCell<BTreeMap<SourceId, GuideSourceWrites>>,
    pub(super) edits: Slot<RefCell<BTreeMap<SourceId, u64>>>,
    pub(super) status: Slot<RefCell<StatusSnapshot>>,
    pub(super) status_revision: Cell<u64>,
    pub(super) wizard_import:
        Slot<RefCell<Option<(iptv_core::add_playlist::ImportId, CancelToken)>>>,
    pub(super) wizard_tickets: Cell<u64>,
    pub(super) startup_generation: Cell<u64>,
    pub(super) guide_checks: RefCell<guide_checks::GuideChecks>,
}

impl State {
    pub(super) fn new(guide_checks: guide_checks::GuideChecks) -> Self {
        Self {
            activity: RefCell::default(),
            generation: Slot::default(),
            generation_owner: Cell::new(None),
            switch_ticket: Cell::new(0),
            switch_committed: Cell::new(0),
            switch_intent: Cell::new(SwitchIntent::None),
            imports: Slot::default(),
            attempts: Slot::default(),
            tickets: Slot::default(),
            completions: Slot::default(),
            resume: Slot::default(),
            rebuild: Slot::default(),
            epoch: Slot::default(),
            updating: Slot::default(),
            guide_source_writes: RefCell::default(),
            edits: Slot::default(),
            status: Slot::default(),
            status_revision: Cell::new(0),
            wizard_import: Slot::default(),
            wizard_tickets: Cell::new(0),
            startup_generation: Cell::new(0),
            guide_checks: RefCell::new(guide_checks),
        }
    }
}
