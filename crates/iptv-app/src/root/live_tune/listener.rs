//! What the tune says to the window's upper layers, and hears nothing back.
//!
//! The tune sits below Sports: it names no `sports_*` item. Instead the window
//! registers one [`TuneListener`] where it composes the two
//! (`root::window_wiring::bind_sports`), and the tune calls it. Every method
//! returns nothing, so the tune never waits for an answer from above. A window
//! that registered no listener (a fixture, mostly) drops each call.

use std::rc::Rc;

use iptv_presentation::playback::Outcome;
use nsh_core::prelude::{Owner, provide_context, use_context};

use crate::kit::tune_ticket::TuneId;

/// The window's answers to what the tune reports, registered once per window.
#[derive(Clone)]
pub(crate) struct TuneListener {
    /// The tune state drops the pending work of `slot` held under `ticket`.
    pub(crate) drop_work: Rc<dyn Fn(usize, u64)>,
    /// The main choice reached its outcome.
    pub(crate) outcome: Rc<dyn Fn(Outcome<TuneId>)>,
    /// Whatever waited for an outcome may wake: the tile prompts deferred
    /// behind it.
    pub(crate) wake_deferred_tile_prompts: Rc<dyn Fn()>,
    /// An archive choice bound to the main session.
    pub(crate) selection_bound: Rc<dyn Fn(TuneId)>,
    /// A reopening moved the choice from the session `previous` to `next`.
    pub(crate) selection_continued: Rc<dyn Fn(u64, u64)>,
}

impl TuneListener {
    /// Registers this listener for the window `Owner::current()` belongs to.
    pub(crate) fn register(self) {
        provide_context(self);
    }

    fn of(ui: Owner) -> Option<Self> {
        ui.run(use_context::<Self>)
    }
}

pub(super) fn drop_work(ui: Owner, slot: usize, ticket: u64) {
    if let Some(listener) = TuneListener::of(ui) {
        (listener.drop_work)(slot, ticket);
    }
}

pub(super) fn outcome(ui: Owner, outcome: Outcome<TuneId>) {
    if let Some(listener) = TuneListener::of(ui) {
        (listener.outcome)(outcome);
    }
}

pub(super) fn wake_deferred_tile_prompts(ui: Owner) {
    if let Some(listener) = TuneListener::of(ui) {
        (listener.wake_deferred_tile_prompts)();
    }
}

pub(super) fn selection_bound(ui: Owner, id: TuneId) {
    if let Some(listener) = TuneListener::of(ui) {
        (listener.selection_bound)(id);
    }
}

pub(super) fn selection_continued(ui: Owner, previous: u64, next: u64) {
    if let Some(listener) = TuneListener::of(ui) {
        (listener.selection_continued)(previous, next);
    }
}
