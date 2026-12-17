//! What a Sports channel row does, as a table: plain facts in, one answer out.
//!
//! The panel asks what a row offers ([`plays`], [`offer`]), OK on the row asks
//! where the press goes ([`press`]), and both read "before kickoff" from here.
//! [`trusted`] is whether the channel counts as showing the game at all; which
//! of its two proofs a surface *names* is not decided here.
//! Nothing here reads a store, a window or a clock.

use iptv_core::sports::{EventStatus, WatchStatus};

/// Whether a game can still be played: it was not called off and is not over.
pub fn still_to_be_played(status: EventStatus) -> bool {
    !matches!(
        status,
        EventStatus::Canceled | EventStatus::Final | EventStatus::Postponed
    )
}

/// Whether a game is still before kickoff: it has a start that has not
/// passed, and it is [`still_to_be_played`].
pub fn before_kickoff(status: EventStatus, kickoff: Option<i64>, now: i64) -> bool {
    still_to_be_played(status) && start_ahead(kickoff, now)
}

fn start_ahead(kickoff: Option<i64>, now: i64) -> bool {
    kickoff.is_some_and(|start| start >= now)
}

/// One channel that lists a game.
#[derive(Clone, Copy, Debug)]
pub struct Listing {
    /// How the guide's proof stands.
    pub status: WatchStatus,
    /// The channel is in the guide being shown.
    pub in_schedule: bool,
    /// The proof confirms this game at this instant.
    pub confirms_now: bool,
    /// The channel's airing contains this instant.
    pub on_air: bool,
}

/// Whether the row plays: a verified channel while it confirms the game or
/// before its kickoff, a possible one while its airing is on.
/// `before_kickoff` is read only when the answer depends on it.
pub fn plays(listing: Listing, before_kickoff: impl FnOnce() -> bool) -> bool {
    listing.in_schedule
        && match listing.status {
            WatchStatus::Confirmed => listing.confirms_now || before_kickoff(),
            WatchStatus::Possible => listing.on_air,
            WatchStatus::Stale | WatchStatus::Restricted => false,
        }
}

/// What a channel row offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// Play the channel.
    Watch,
    /// Show the playlist that carries the channel.
    Switch,
    /// Nothing but what the row says.
    Info,
}

/// The row's offer, from whether it [`plays`].
pub fn offer(plays: bool, in_schedule: bool, confirms_now: bool) -> Offer {
    if plays {
        Offer::Watch
    } else if !in_schedule && confirms_now {
        Offer::Switch
    } else {
        Offer::Info
    }
}

/// Where OK on a playing row goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// The channel now, as any channel plays: its game has not kicked off.
    BeforeKickoff,
    /// The channel now, as any channel plays: the game is not on it.
    ChannelOnly,
    /// The game, through Sports' admission.
    Game,
    /// The channel that may be showing the game, to be asked about.
    Possible,
}

/// OK on a row. `live` is watching now rather than from kickoff; `event` and
/// `kickoff` are the fixture's, not the channel's listing.
pub fn press(
    live: bool,
    status: WatchStatus,
    confirms_now: bool,
    event: EventStatus,
    kickoff: Option<i64>,
    now: i64,
) -> Press {
    if live && status == WatchStatus::Confirmed {
        if before_kickoff(event, kickoff, now) {
            return Press::BeforeKickoff;
        }
        // A called-off game is never before kickoff; while its listed start
        // is ahead there is still no game on the channel.
        if start_ahead(kickoff, now) || !confirms_now {
            return Press::ChannelOnly;
        }
    }
    if status == WatchStatus::Confirmed || !live {
        Press::Game
    } else {
        Press::Possible
    }
}

/// Whether the channel counts as showing the game: the guide proves it, or the
/// viewer said so. `confirmed` is asked only without the proof.
pub fn trusted(status: WatchStatus, confirmed: impl FnOnce() -> bool) -> bool {
    status == WatchStatus::Confirmed || confirmed()
}

#[cfg(test)]
mod tests;
