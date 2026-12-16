//! Window-local playback decisions over the main window's cast store.
//! A secondary window has local transport even if its parent is casting.

use crate::stores::cast::CastStore;
use iptv_presentation::cast::LocalPlaybackRestriction;
use nsh_core::prelude::{Owner, untracked};

/// The play bar and transport toggle must agree during interruption.
/// Without a cast override the local player owns the pause state.
pub(crate) fn pause_override(store: &CastStore) -> Option<bool> {
    if store.interrupted() {
        Some(true)
    } else {
        store.paused_intent()
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct CastPlayback(Option<(Owner, CastStore)>);

impl CastPlayback {
    /// Whether this handle reaches a cast store at all.
    #[cfg(test)]
    pub(crate) fn is_bound(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn new(owner: Owner, store: CastStore) -> Self {
        Self(Some((owner, store)))
    }

    // A handoff can outlive its window. Never read a retired store's memos.
    fn live(&self) -> Option<&CastStore> {
        self.0
            .as_ref()
            .filter(|(owner, _)| owner.is_live())
            .map(|(_, store)| store)
    }

    /// Delegate restriction inputs and presentation policy to `CastStore`.
    pub(crate) fn restriction(&self) -> Option<LocalPlaybackRestriction> {
        self.live()
            .and_then(|store| store.local_playback_restriction(false))
    }

    pub(crate) fn refuse_local_playback(&self) -> bool {
        self.live()
            .and_then(|store| store.local_playback_restriction(true))
            .is_some()
    }

    /// A pending request blocks admission but leaves the grid offer visible.
    pub(crate) fn blocks_multiview_offer(&self) -> bool {
        self.live().is_some_and(CastStore::is_remote)
    }

    /// Dispatch Play, Pause, or a toggle. Return the local pause target only
    /// when the receiver and any pending transfer declined the command.
    pub(crate) fn route_pause(
        &self,
        requested: Option<bool>,
        local_paused: impl FnOnce() -> bool,
        can_replay: impl FnOnce() -> bool,
    ) -> Option<bool> {
        let store = self.live();
        let paused = requested.unwrap_or_else(|| {
            if !store
                .is_some_and(|s| s.transport_owner() == Some(LocalPlaybackRestriction::Casting))
                && can_replay()
            {
                return false;
            }
            untracked(|| !store.and_then(pause_override).unwrap_or_else(local_paused))
        });
        (!store.is_some_and(|s| s.set_paused(paused))).then_some(paused)
    }

    pub(crate) fn stop_if_casting(&self) -> bool {
        if let Some(store) = self.live()
            && store.transport_owner() == Some(LocalPlaybackRestriction::Casting)
        {
            store.stop();
            return true;
        }
        false
    }

    pub(crate) fn clear_interruption(&self) {
        if let Some(store) = self.live() {
            store.clear_interruption();
        }
    }
}
