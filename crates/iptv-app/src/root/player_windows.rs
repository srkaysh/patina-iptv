//! Root wiring for [`PlayerWindowsStore`].

use iptv_presentation::playback_windows::{Session, SessionId};
use nsh_core::prelude::*;

use crate::stores::player_windows::PlayerWindowsStore;
pub(crate) use crate::stores::player_windows::WindowCommand;
use crate::stores::window::WindowSet;

fn store(owner: Owner) -> Option<PlayerWindowsStore> {
    owner.run(WindowSet::lookup).player_windows()
}

/// Creates the shared [`PlayerWindowsStore`] for a main window and its secondary windows.
pub(crate) fn build_player_windows_store() -> PlayerWindowsStore {
    PlayerWindowsStore::new()
}

pub(crate) fn subscribe(owner: Owner) {
    if let Some(s) = store(owner) {
        s.subscribe();
    }
}

pub(crate) fn any_open(owner: Owner) -> bool {
    store(owner).is_some_and(PlayerWindowsStore::any_open)
}

pub(crate) fn session_count(owner: Owner) -> usize {
    store(owner).map_or(0, PlayerWindowsStore::session_count)
}

pub(crate) fn sessions(owner: Owner) -> Vec<Session<String>> {
    store(owner).map_or_else(Vec::new, PlayerWindowsStore::sessions)
}

pub(crate) fn sessions_untracked(owner: Owner) -> Vec<Session<String>> {
    store(owner).map_or_else(Vec::new, PlayerWindowsStore::sessions_untracked)
}

pub(crate) fn on_surface(owner: Owner, surface: usize) -> Option<Session<String>> {
    store(owner).and_then(|s| s.on_surface(surface))
}

pub(crate) fn on_surface_untracked(owner: Owner, surface: usize) -> Option<Session<String>> {
    store(owner).and_then(|s| s.on_surface_untracked(surface))
}

pub(crate) fn audible(owner: Owner) -> Option<SessionId> {
    store(owner).and_then(PlayerWindowsStore::audible)
}

pub(crate) fn audible_untracked(owner: Owner) -> Option<SessionId> {
    store(owner).and_then(PlayerWindowsStore::audible_untracked)
}

pub(crate) fn is_audible(owner: Owner, id: SessionId) -> bool {
    store(owner).is_some_and(|s| s.is_audible(id))
}

pub(crate) fn is_surface_sounding(owner: Owner, surface: usize) -> bool {
    store(owner).is_some_and(|s| s.is_surface_sounding(surface))
}

pub(crate) fn is_playing_channel(owner: Owner, key: &str) -> bool {
    store(owner).is_some_and(|s| s.is_playing_channel(key))
}

pub(crate) fn is_playing_channel_untracked(owner: Owner, key: &str) -> bool {
    store(owner).is_some_and(|s| s.is_playing_channel_untracked(key))
}

pub(crate) fn admit_auxiliary(owner: Owner, key: String, start: impl FnOnce(usize) -> bool) {
    if let Some(s) = store(owner) {
        s.admit_auxiliary(key, start);
    }
}

pub(crate) fn awaiting_pin(owner: Owner, id: SessionId) -> bool {
    store(owner).is_some_and(|s| s.awaiting_pin(id))
}

pub(crate) fn take_rollback(owner: Owner, id: SessionId) -> bool {
    store(owner).is_some_and(|s| s.take_rollback(id))
}

pub(crate) fn command(owner: Owner, cmd: WindowCommand) {
    if let Some(s) = store(owner) {
        s.command(cmd);
    }
}
