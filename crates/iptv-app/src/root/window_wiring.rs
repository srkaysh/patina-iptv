//! Where a window's tune meets Sports.
//!
//! `root::live_tune` is the lower layer and names nothing in `sports_*`
//! (owner decision 20). The window composes the two here: it registers the
//! [`TuneListener`] the tune calls, supplies the two answers the player asks
//! of Sports' opener, and builds the one step Last Channel takes first.

use std::rc::Rc;

use nsh_core::prelude::Owner;

use crate::kit::tune_ticket::TuneIntent;
use crate::root::live_tune::TuneListener;
use crate::stores::player::PlayerListener;

/// Provides Sports' slots for the window and registers what Sports does when
/// the window's tune reports. Every window runs it in `bind_window`, and the
/// fixtures that mount a tune run it too.
pub(crate) fn bind_sports(owner: Owner) {
    crate::root::sports_tune::provide(owner);
    TuneListener {
        drop_work: Rc::new(move |slot, ticket| {
            crate::root::sports_tune::drop_work(owner, slot, ticket);
        }),
        outcome: Rc::new(move |outcome| crate::root::sports_watch::on_outcome(owner, outcome)),
        wake_deferred_tile_prompts: Rc::new(move || {
            crate::root::sports_tune::wake_deferred_tile_prompts(owner);
        }),
        selection_bound: Rc::new(move |id| crate::root::sports_watch::bind_replay(owner, id)),
        selection_continued: Rc::new(move |previous, next| {
            crate::root::sports_watch::rebind_replay(owner, previous, next);
        }),
    }
    .register();
}

/// The window's player listener: the tune's own closures, the request to
/// start with Last Channel asking Sports first, and the opener questions
/// Sports answers.
pub(crate) fn player_listener(owner: Owner) -> PlayerListener {
    PlayerListener {
        start: Rc::new(move |intent| {
            match intent {
                TuneIntent::LastChannel => last_channel(owner),
                other => crate::root::live_tune::enter(owner, other),
            };
        }),
        reopen: Rc::new(move |surface, session, kind| {
            crate::root::sports_watch::reopen(owner, surface, session, kind)
        }),
        opener_holds: Rc::new(move |surface, session| {
            crate::root::sports_watch::holds(owner, surface, session)
        }),
        ..crate::root::live_tune::player_listener(owner)
    }
}

/// Last Channel: a game the previous channel played comes back as a game,
/// through the game's own path; otherwise the tune starts the channel. Sports
/// asks as the caller's step, where the guide's block has already let the
/// start through.
pub(crate) fn last_channel(owner: Owner) -> bool {
    crate::root::live_tune::enter_after(owner, TuneIntent::LastChannel, || {
        !crate::root::live_tune::previous_key(owner)
            .is_some_and(|key| crate::root::sports_watch::previous(owner, &key))
    })
}
