//! Starting a multiview tile or a new player window: the tune decides (guide
//! block, PIN, capacity, the grid's rollback) and the player only opens a tile
//! that was admitted.

use iptv_runtime::parental::VerifiedGrant;
use nsh_core::prelude::Owner;

use super::{PlayAdmission, admit_and_reserve_for_play, tune_with_grant};
use crate::Playback;
use crate::kit::tune_ticket::TuneGroup;

/// Where the channel is to play.
pub(crate) enum Destination {
    /// A multiview tile; surface 0 is the main player's, an ordinary tune.
    Tile(usize),
    /// A player window of its own for this channel key. It takes a surface,
    /// and closes again when nothing starts on it.
    NewWindow(String),
}

/// Starts `channel` on `destination`, or leaves it as it was. The PIN prompt
/// calls this again with the grant.
pub(crate) fn tune_surface(
    ui: Owner,
    destination: Destination,
    channel: usize,
    grant: Option<VerifiedGrant>,
) {
    match destination {
        Destination::Tile(surface) => {
            start(ui, surface, channel, grant);
        }
        Destination::NewWindow(key) => {
            crate::root::player_windows::admit_auxiliary(ui, key, |surface| {
                start(ui, surface, channel, grant)
            });
        }
    }
}

/// Whether `channel` started on `surface`.
fn start(ui: Owner, surface: usize, channel: usize, grant: Option<VerifiedGrant>) -> bool {
    if crate::root::player::try_player(ui).is_none() {
        return false;
    }
    if surface == 0 {
        tune_with_grant(ui, channel, Playback::Live, grant, TuneGroup::Current, true);
        return crate::root::player::playing_untracked(ui) == Some(channel);
    }
    if crate::playback::player::allow_guide_channel(channel) && admit(ui, surface, channel, grant) {
        return crate::playback::player::open_tile(ui, surface, channel);
    }
    // The grid already shows the refused channel on this surface.
    let previous = crate::playback::player::surface_channel(ui, surface);
    crate::root::multiview::command(
        ui,
        crate::root::multiview::MultiviewCommand::RollbackSurface { surface, previous },
    );
    false
}

/// An auxiliary tile has no main selection or live history to commit. It
/// never waits for capacity, and its PIN prompt rejects at once, so there is
/// no pending answer.
fn admit(ui: Owner, surface: usize, channel: usize, grant: Option<VerifiedGrant>) -> bool {
    matches!(
        admit_and_reserve_for_play(ui, surface, channel, Playback::Live, grant, None, false),
        PlayAdmission::Admitted
    )
}
