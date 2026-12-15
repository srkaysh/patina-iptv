//! Window-local playback decisions over the main window's cast store.
//! A secondary window has local transport even if its parent is casting.

use crate::stores::cast::CastStore;
use iptv_presentation::cast::{LocalPlaybackRestriction, local_playback_restriction};
use nsh_core::prelude::{Owner, untracked};

#[derive(Clone, Copy, Default)]
pub(crate) struct CastPlayback(Option<(Owner, CastStore)>);

impl CastPlayback {
    pub(crate) fn new(owner: Owner, store: CastStore) -> Self {
        Self(Some((owner, store)))
    }

    // A handoff can outlive its window. Never read a retired store's memos.
    fn live(self) -> Option<CastStore> {
        self.0
            .filter(|(owner, _)| owner.is_live())
            .map(|(_, store)| store)
    }

    /// Read both signals even while the active receiver masks a busy change.
    pub(crate) fn restriction(self) -> Option<LocalPlaybackRestriction> {
        self.live()
            .and_then(|store| local_playback_restriction(store.is_remote(), store.is_busy()))
    }

    pub(crate) fn refuse_local_playback(self) -> bool {
        if let Some(store) = self.live()
            && untracked(|| self.restriction()).is_some()
        {
            store.notify_local_blocked();
            return true;
        }
        false
    }

    /// A pending request blocks admission but leaves the grid offer visible.
    pub(crate) fn blocks_multiview_offer(self) -> bool {
        self.live().is_some_and(|store| store.is_remote())
    }

    pub(crate) fn toggle_target(self, local_paused: bool, replay: impl FnOnce() -> bool) -> bool {
        untracked(|| {
            let store = self.live();
            if !store.is_some_and(|s| s.is_remote()) && replay() {
                return false;
            }
            !store.is_some_and(|s| s.interrupted())
                && !store
                    .and_then(|s| s.paused_intent())
                    .unwrap_or(local_paused)
        })
    }

    pub(crate) fn set_paused(self, paused: bool) -> bool {
        self.live().is_some_and(|store| store.set_paused(paused))
    }

    pub(crate) fn stop_if_casting(self) -> bool {
        if let Some(store) = self.live()
            && untracked(|| store.is_remote())
        {
            store.stop();
            return true;
        }
        false
    }

    pub(crate) fn clear_interruption(self) {
        if let Some(store) = self.live() {
            store.clear_interruption();
        }
    }
}
