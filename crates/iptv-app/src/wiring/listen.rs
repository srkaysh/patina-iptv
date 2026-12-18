//! Which players are heard (#135, #1199): each player has its own sound on
//! or off, chosen with a visible Listen to this (heard alone) or Sound on /
//! Sound off, and never moved by focus. The state is the one owner's
//! (`iptv_presentation::heard`, held by the player windows' store); this
//! says what a player shows and acts on its Listen to this.
//!
//! While several players play at once ([`choice`]) each shows whether it
//! is heard: multiview's tiles a speaker or a muted badge
//! (`multiview_view.rs`), a player window its title ("· muted") and its
//! play bar, a compact picture-in-picture window (whose title is fixed) a
//! badge in its corner (`desktop/pip_window.rs`). Every one not heard
//! offers Listen to this: a tile's menu and its pointer button, a
//! window's play bar or compact controls, the main player's play bar.

use nsh_core::prelude::*;

/// Several players play at once: which one is heard shows, and the ones
/// not heard offer Listen to this. A detour (one tile full screen) shows
/// one player only.
pub fn choice(owner: Owner) -> bool {
    crate::root::multiview::state(owner)
        .is_some_and(|m| m.detour().is_none() && m.tiles().len() > 1)
        || crate::root::player_windows::any_open(owner)
}

/// Whether `ui`'s own player (the main one, or a window's) is the heard
/// one, its own Mute aside.
pub fn heard(ui: nsh_core::prelude::Owner) -> bool {
    crate::root::player::surface(ui)
        .is_some_and(|surface| crate::playback::multiview::audible(ui, surface))
}

/// Whether `ui`'s own player is the only one with its sound on: it then
/// offers no Listen to this (any other player heard, or its own sound off,
/// and it does).
pub fn heard_alone(ui: nsh_core::prelude::Owner) -> bool {
    crate::root::player::surface(ui)
        .and_then(|surface| crate::root::player_windows::player_on(ui, surface))
        .is_some_and(|player| crate::root::player_windows::heard_alone(ui, player))
}

/// Whether `ui`'s own player sounds: heard and not muted by its Mute.
pub fn sounding(ui: nsh_core::prelude::Owner) -> bool {
    let Some(surface) = crate::root::player::surface(ui) else {
        return false;
    };
    let main = matches!(
        crate::root::player_windows::player_on(ui, surface),
        Some(iptv_presentation::heard::Player::Main)
    );
    heard(ui) && !(main && crate::root::media::is_local_muted(ui))
}

/// Listen to this on `ui`'s own player (a window's, or the main one): its
/// sound plays, every other player's is muted.
pub fn listen(ui: nsh_core::prelude::Owner) {
    let Some(surface) = crate::root::player::surface(ui) else {
        return;
    };
    log::info!("iptv sound: listening to surface {surface}");
    crate::root::chrome::touched(ui);
    let Some(player) = untracked(|| crate::root::player_windows::player_on(ui, surface)) else {
        return;
    };
    batch(|| {
        crate::root::player_windows::command(
            ui,
            crate::root::player_windows::WindowCommand::ListenOnly(player),
        );
        if surface == 0 {
            crate::root::media::unmute_if_muted(ui);
        }
    });
}
