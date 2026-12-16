//! Per-window store for the live-tune state machine.
//!
//! It holds the window's [`TuneState`] and answers the pure questions about
//! it: which choice is current, what the main surface waits on, what is
//! parked. Carrying out the effects a step returns is the tune interpreter's
//! job (`root::live_tune`); it looks this store up when it runs. The store
//! holds no handle to the player or any other store, so it can be built
//! before them.

use iptv_presentation::playback::tune::{Effect, Event, TuneState, Work};
use nsh_core::prelude::{Stored, stored};

/// One window's tune state, shared by every surface of that window.
#[derive(Clone, Copy)]
pub(crate) struct TuneStore {
    state: Stored<TuneState>,
    surface: usize,
}

impl TuneStore {
    /// The main window's store is for surface 0; a player window's is for
    /// its own surface.
    pub(crate) fn new(surface: usize) -> Self {
        Self {
            state: stored(TuneState::new(surface == 0)),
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
