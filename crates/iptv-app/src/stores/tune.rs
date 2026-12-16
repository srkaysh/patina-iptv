//! Per-window store for the live-tune state machine.
//!
//! It holds the window's [`TuneState`] and answers the pure questions about
//! it: which choice is current, what the main surface waits on, what is
//! parked. Carrying out the effects a step returns is the tune interpreter's
//! job (`root::live_tune`); it looks this store up when it runs. The store
//! holds no handle to the player or any other store, so it can be built
//! before them.

use iptv_presentation::{
    playback::{
        Decision, LiveHistoryTiming, Reopen, Selection,
        tune::{Effect, Event, TuneState, Work},
    },
    playback_health::Phase,
};
use nsh_core::prelude::{Stored, stored};

use crate::kit::tune_ticket::TuneId;

/// The live-history entry a choice captured when it was admitted: the
/// channel, the group the list showed, and whether the group is kept.
/// A Sports choice records one only when its native source plays.
pub(crate) struct LiveHistory {
    pub(crate) key: String,
    pub(crate) group: Option<String>,
    pub(crate) keep_group: bool,
}

/// One step of the main surface's choice (the [`Selection`]): what the tune
/// asks of it, or what the player reported about the session it is bound to.
pub(crate) enum SelectionStep<'a> {
    /// A new choice waits; it supersedes the one before it.
    Request(TuneId),
    /// A replacement is coming; the starting choice ends.
    Supersede,
    Cancel(TuneId),
    /// The surface left live play; the choice and its binding end.
    Stop,
    /// An already playing session of `session` serves the waiting `id`.
    Reuse {
        id: TuneId,
        session: u64,
    },
    /// The admitted `id` opens `session`.
    Bind {
        id: TuneId,
        session: u64,
        timing: LiveHistoryTiming,
        history: Option<LiveHistory>,
    },
    /// An explicit reopening moved the choice from one session to the next.
    Rebind {
        previous: u64,
        next: u64,
        kind: Reopen,
    },
    /// The accepted health phase of `session`.
    Observe {
        session: u64,
        phase: &'a Phase,
    },
}

/// What the main surface's choice answers about itself, read together.
pub(crate) struct SelectionFacts {
    /// The choice that waits on admission.
    pub(crate) waiting: Option<TuneId>,
    /// The choice whose session has opened and not yet played.
    pub(crate) starting: Option<TuneId>,
    /// The session a replacement abandoned before it ever played.
    pub(crate) abandoned: Option<u64>,
    /// The channel a start would earn in the history once it plays.
    pub(crate) provisional: Option<String>,
}

impl SelectionFacts {
    pub(crate) fn abandoned(&self, session: u64) -> bool {
        self.abandoned == Some(session)
    }
}

/// One window's tune state, shared by every surface of that window.
#[derive(Clone, Copy)]
pub(crate) struct TuneStore {
    state: Stored<TuneState>,
    /// The main surface's choice, beside the machine: the two are not one
    /// state.
    selection: Stored<Selection<TuneId, LiveHistory>>,
    surface: usize,
}

impl TuneStore {
    /// The main window's store is for surface 0; a player window's is for
    /// its own surface.
    pub(crate) fn new(surface: usize) -> Self {
        Self {
            state: stored(TuneState::new(surface == 0)),
            selection: stored(Selection::default()),
            surface,
        }
    }

    pub(crate) fn surface(self) -> usize {
        self.surface
    }

    /// Steps the state with `event`; `None` once the window is gone.
    pub(crate) fn step(self, event: Event) -> Option<Vec<Effect>> {
        self.state.try_with(|state| state.step(event))
    }

    /// Steps the main surface's choice; nothing happens once the window is
    /// gone. The caller applies the decision after this borrow is released.
    pub(crate) fn select(self, step: SelectionStep<'_>) -> Decision<TuneId, LiveHistory> {
        self.selection
            .try_with(|selection| match step {
                SelectionStep::Request(id) => ended(selection.request(id)),
                SelectionStep::Supersede => ended(selection.supersede()),
                SelectionStep::Cancel(id) => ended(selection.cancel(id)),
                SelectionStep::Stop => ended(selection.stop()),
                SelectionStep::Reuse { id, session } => selection.reuse(id, session),
                SelectionStep::Bind {
                    id,
                    session,
                    timing,
                    history,
                } => selection.bind(id, session, timing, history),
                SelectionStep::Rebind {
                    previous,
                    next,
                    kind,
                } => {
                    selection.rebind(previous, next, kind);
                    ended(None)
                }
                SelectionStep::Observe { session, phase } => selection.observe(session, phase),
            })
            .unwrap_or_else(|| ended(None))
    }

    /// What the main surface's choice answers about itself.
    pub(crate) fn selection(self) -> SelectionFacts {
        self.selection
            .try_with(|selection| SelectionFacts {
                waiting: selection.waiting(),
                starting: selection.starting(),
                abandoned: selection.superseded(),
                provisional: selection.provisional().map(|pending| pending.key.clone()),
            })
            .unwrap_or(SelectionFacts {
                waiting: None,
                starting: None,
                abandoned: None,
                provisional: None,
            })
    }

    /// The work held in `slot`.
    pub(crate) fn pending_at(self, slot: usize) -> Option<Work> {
        self.state
            .try_with(|state| state.pending_at(slot))
            .flatten()
    }

    /// The main surface's work, while it is still the viewer's choice.
    pub(crate) fn main_request(self) -> Option<Work> {
        self.state.try_with(|state| state.main_request()).flatten()
    }

    /// The session a parked resume waits to restore.
    pub(crate) fn parked(self) -> Option<u64> {
        self.state.try_with(|state| state.parked()).flatten()
    }

    /// The current generation.
    pub(crate) fn ticket(self) -> Option<u64> {
        self.state.try_with(|state| state.ticket())
    }

    pub(crate) fn continues(self, ticket: u64) -> bool {
        self.state.try_with(|state| state.continues(ticket)) == Some(true)
    }

    pub(crate) fn is_current(self, ticket: u64) -> bool {
        self.state.try_with(|state| state.is_current(ticket)) == Some(true)
    }

    pub(crate) fn auxiliary_current(self, ticket: u64) -> bool {
        self.state.try_with(|state| state.auxiliary_current(ticket)) == Some(true)
    }

    /// Whether the main surface waits on work that holds a stage or a parked
    /// resume for `main_session`, the session on screen now. A retry of that
    /// surface must not open over it.
    pub(crate) fn staged_on_main(self, main_session: Option<u64>) -> bool {
        self.main_request().is_some_and(|work| {
            self.parked()
                .is_some_and(|session| main_session == Some(session))
                || work.stage.is_some()
        })
    }
}

fn ended(
    outcome: Option<iptv_presentation::playback::Outcome<TuneId>>,
) -> Decision<TuneId, LiveHistory> {
    Decision {
        outcome,
        history: None,
    }
}
