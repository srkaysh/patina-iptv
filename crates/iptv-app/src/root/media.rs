//! Root wiring for [`MediaStore`].

use std::rc::Rc;

use nsh_core::prelude::*;

use crate::shell::ports::media::LiveMediaPort;
use crate::stores::media::{MediaHooks, MediaStore};
use crate::stores::window::WindowSet;

fn store(owner: Owner) -> Option<MediaStore> {
    owner.run(WindowSet::lookup).media()
}

/// Creates a window's [`MediaStore`] bound to its surface and audio-ownership hooks.
pub(crate) fn build_media_store(
    ui: nsh_core::prelude::Owner,
    surface: usize,
    epoch: nsh_core::time::Instant,
) -> MediaStore {
    let is_main = surface == 0;
    let hooks = MediaHooks {
        cast_volume: Rc::new(move |cmd| crate::root::cast::volume(ui, cmd)),
        // The main player is silenced while the sound owner has its
        // sound off (another player has it).
        silenced: Rc::new(move || is_main && !crate::playback::multiview::audible(ui, 0)),
        // Unmuting the main player or changing its volume turns its sound
        // on, the others' unchanged.
        main_sound_on: Rc::new(move || {
            if is_main
                && let Some(player) = untracked(|| crate::root::player_windows::player_on(ui, 0))
            {
                crate::root::player_windows::command(
                    ui,
                    crate::root::player_windows::WindowCommand::SetSound(player, true),
                );
            }
        }),
        stop_playback: Rc::new(move || {
            crate::playback::player_keys::stop_playback(ui);
        }),
    };
    MediaStore::new(LiveMediaPort::new(epoch), hooks)
}

pub(crate) fn volume_level(owner: Owner) -> u8 {
    store(owner).map_or(
        iptv_presentation::sound::Volume::default().level,
        MediaStore::volume_level,
    )
}

pub(crate) fn is_local_muted(owner: Owner) -> bool {
    store(owner).is_some_and(MediaStore::is_local_muted)
}

pub(crate) fn is_muted(owner: Owner) -> bool {
    store(owner).is_some_and(MediaStore::is_muted)
}

pub(crate) fn audible_volume(owner: Owner) -> u8 {
    store(owner).map_or(0, MediaStore::audible_volume)
}

pub(crate) fn delay_ms(owner: Owner) -> i32 {
    store(owner).map_or(0, MediaStore::delay_ms)
}

#[cfg(test)]
pub(crate) fn delay_ms_untracked(owner: Owner) -> i32 {
    store(owner).map_or(0, MediaStore::delay_ms_untracked)
}

#[cfg(test)]
pub(crate) fn set_delay_ms(owner: Owner, ms: i32) {
    if let Some(s) = store(owner) {
        s.set_delay_ms(ms);
    }
}

pub(crate) fn set_local_muted(owner: Owner, muted: bool) {
    if let Some(s) = store(owner) {
        s.set_local_muted(muted);
    }
}

pub(crate) fn unmute_if_muted(owner: Owner) {
    if let Some(s) = store(owner) {
        s.unmute_if_muted();
    }
}

pub(crate) fn step_volume(owner: Owner, up: bool) {
    if let Some(s) = store(owner) {
        s.step_volume(up);
    }
}

/// Mute: the main player's own sound on/off. During a multiview session it
/// acts on the focused tile's sound instead, as that tile's speaker does,
/// never on a hidden Mute.
pub(crate) fn toggle_mute(owner: Owner) {
    if let Some(focused) = crate::root::multiview::state_untracked(owner).map(|m| m.active_index())
    {
        crate::playback::multiview::toggle_sound(owner, focused);
        return;
    }
    if let Some(s) = store(owner) {
        s.toggle_mute();
    }
}

pub(crate) fn set_volume(owner: Owner, level: i32) {
    if let Some(s) = store(owner) {
        s.set_volume(level);
    }
}

pub(crate) fn sleep_remaining_minutes(owner: Owner) -> Option<u64> {
    store(owner).and_then(MediaStore::sleep_remaining_minutes)
}

#[cfg(test)]
pub(crate) fn set_sleep(owner: Owner, minutes: Option<u32>) {
    if let Some(s) = store(owner) {
        s.set_sleep(minutes);
    }
}
