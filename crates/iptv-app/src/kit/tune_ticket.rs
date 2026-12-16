//! The tickets a live tune carries: which tune (`TuneId`), what it asks for
//! (`TuneKind`, `TuneRequest`) and where its last-watched group comes from
//! (`TuneGroup`). The player keys its selection by `TuneId` and takes a
//! `TuneRequest` to start a channel; the tune owner issues them.
//!
//! They live in `kit/` because everything that names them must be able to
//! import them: the player (`playback/`), the tune owner (`root/`) and, with
//! the tune state store, the stores (`stores/`, which cannot import
//! `playback/` or `root/`). They depend only on `iptv_presentation` and the
//! NSH `Owner`, so `kit/`'s own layering rule (no feature tree, no shell)
//! holds.

use std::num::NonZeroU64;

use iptv_presentation::playback::{LiveHistoryTiming, Reopen};
use nsh_core::prelude::Owner;

use crate::Playback;

/// Stable across admission, PIN and capacity waits. Tickets from a different
/// window (including a replacement on the same surface) never match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TuneId {
    pub(crate) owner: Owner,
    /// A new auxiliary tile uses the window's auxiliary admission clock
    /// (`None`). An existing tile reopens against its own surface and session.
    pub(crate) surface: Option<usize>,
    pub(crate) origin: NonZeroU64,
}

impl TuneId {
    pub(crate) fn is_main(self) -> bool {
        self.surface == Some(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TuneKind {
    Select(LiveHistoryTiming),
    Reopen(Reopen),
}

/// Live history policy belongs to the viewer's choice, independent of how
/// the channel is admitted. Archive playback never writes live history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TuneRequest {
    pub(crate) id: TuneId,
    pub(crate) kind: TuneKind,
}

/// Where a live tune gets its last-watched guide group.
#[derive(Clone)]
pub(crate) enum TuneGroup {
    /// Use the guide list the viewer tuned from.
    Current,
    /// Follow a zap to the channel's group if it leaves the current list.
    Zap,
    /// Keep the stored group when resuming the same channel after a handoff.
    Continue,
    /// Use the startup record, including its absence of a group.
    Saved(Option<String>),
}

/// What a playback path asks of the tune owner.
#[derive(Clone)]
pub(crate) enum TuneIntent {
    /// Tune a channel, live or from the archive.
    Channel {
        channel: usize,
        playback: Playback,
        group: TuneGroup,
    },
    /// Return to the channel before this one.
    LastChannel,
    /// From catch-up back to the live stream of the playing channel.
    GoLive,
}
