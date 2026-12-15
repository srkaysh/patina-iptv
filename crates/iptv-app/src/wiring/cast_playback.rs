//! Window-local playback decisions over the main window's cast store.
//! A secondary window has local transport even if its parent is casting.

use crate::stores::cast::CastStore;
use iptv_presentation::cast::{LocalPlaybackRestriction, local_playback_restriction};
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

    /// Read both signals even while the active receiver masks a busy change.
    pub(crate) fn restriction(&self) -> Option<LocalPlaybackRestriction> {
        self.live()
            .and_then(|store| local_playback_restriction(store.is_remote(), store.is_busy()))
    }

    pub(crate) fn refuse_local_playback(&self) -> bool {
        if let Some(store) = self.live()
            && untracked(|| self.restriction()).is_some()
        {
            store.notify_local_blocked();
            return true;
        }
        false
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
            if !untracked(|| store.is_some_and(CastStore::is_remote)) && can_replay() {
                return false;
            }
            untracked(|| !store.and_then(pause_override).unwrap_or_else(local_paused))
        });
        (!store.is_some_and(|s| s.set_paused(paused))).then_some(paused)
    }

    pub(crate) fn stop_if_casting(&self) -> bool {
        if let Some(store) = self.live()
            && untracked(|| store.is_remote())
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
