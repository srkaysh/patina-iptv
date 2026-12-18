//! Root wiring for [`PlayerWindowsStore`].

use iptv_presentation::heard::{Heard, Player};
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

/// Whether `player`'s sound is on (reactive): the sound owner's answer, the
/// only one.
pub(crate) fn is_on(owner: Owner, player: Player) -> bool {
    store(owner).is_some_and(|s| s.heard().is_on(player))
}

/// Whether `player` is the only one with its sound on (reactive).
pub(crate) fn heard_alone(owner: Owner, player: Player) -> bool {
    store(owner).is_some_and(|s| s.heard().alone(player))
}

/// Whether a window has its sound on (reactive).
pub(crate) fn window_on(owner: Owner) -> bool {
    store(owner).is_some_and(|s| {
        s.heard()
            .on()
            .iter()
            .any(|p| matches!(p, Player::Window(_)))
    })
}

/// The sound owner's state, for a step to read.
pub(crate) fn heard_untracked(owner: Owner) -> Heard<Player> {
    store(owner).map_or_else(|| Heard::new(Player::Main), |s| untracked(|| s.heard()))
}

/// Takes over the sound owner's state a step changed.
pub(crate) fn set_heard(owner: Owner, heard: Heard<Player>) {
    if let Some(s) = store(owner) {
        s.set_heard(heard);
    }
}

/// Whether the window `id` plays (a stopped one has no sound).
pub(crate) fn window_plays(owner: Owner, id: SessionId) -> bool {
    sessions_untracked(owner)
        .iter()
        .any(|s| s.id == id && s.playing)
}

/// The player on `surface` (reactive), as the sound owner keys it: a
/// window's session, a multiview tile, or the main player on surface 0.
pub(crate) fn player_on(owner: Owner, surface: usize) -> Option<Player> {
    if let Some(session) = on_surface(owner, surface) {
        return Some(Player::Window(session.id));
    }
    if let Some(id) = crate::root::multiview::tile_id_on(owner, surface) {
        return Some(Player::Tile(id));
    }
    (surface == 0).then_some(Player::Main)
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
        // A window closed or stopped hands its sound back to the player
        // heard before it that is still there: a multiview tile, else the
        // tile on surface 0 (or the main player without a session).
        if let WindowCommand::Close(id) | WindowCommand::Stop(id) = cmd {
            let fallback = crate::root::multiview::fallback_tile_untracked(owner)
                .map_or(Player::Main, Player::Tile);
            s.window_gone(id, fallback, &|p| match p {
                Player::Tile(id) => crate::root::multiview::has_tile_untracked(owner, id),
                Player::Main => !crate::root::multiview::session(owner),
                Player::Window(id) => window_plays(owner, id),
            });
        }
        s.command(cmd);
    }
}
