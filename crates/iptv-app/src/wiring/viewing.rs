//! What viewing a live channel needs from the runtime: the parental target
//! of a channel, the playlist that owns it, and the capacity reservation the
//! executor takes at every open. Moved out of the tune owner: none of it is
//! tune state.

use iptv_core::parental::Target;
use iptv_runtime::model::SourceId;
use nsh_core::prelude::Owner;

/// Resolves the parental target for a live channel index in the active guide.
///
/// The playlist that owns the channel and the channel's key inside it come
/// from the one lookup both modes share (`combined::owner`).
pub(crate) fn live_target(_owner: Owner, channel: usize) -> Option<Target> {
    let (source, id) = reservation_source(channel)?;
    Some(Target::live(source.0, id))
}

/// Resolves the `(SourceId, channel_key)` used for viewing capacity reservation.
pub(crate) fn reservation_source(channel: usize) -> Option<(SourceId, String)> {
    crate::wiring::runtime_owner::schedule()
        .channel_key(channel)
        .and_then(|key| {
            crate::wiring::data::combined::owner(&crate::wiring::runtime_owner::runtime(), &key)
        })
}

/// Reserves viewing capacity for `surface` on `channel`'s owning playlist.
pub(crate) fn try_reserve_viewing(surface: usize, channel: usize, live: bool) -> bool {
    reservation_source(channel).is_none_or(|(source, channel)| {
        if live {
            crate::wiring::runtime_owner::runtime().reserve_live_viewing(surface, source, &channel)
        } else {
            crate::wiring::runtime_owner::runtime().reserve_viewing(surface, source)
        }
    })
}
