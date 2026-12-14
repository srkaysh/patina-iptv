//! Accountless sharing of playlists, favorites and watch history between two
//! Patina devices: one shares its library, the other imports it.
//!
//! The data model, the merge into the importing library and the code codec
//! compile for `wasm32-unknown-unknown`. The `native` feature adds the Iroh
//! QUIC transport and finding devices on the local network.

mod merge;
mod model;
#[cfg(all(feature = "native", not(target_family = "wasm")))]
pub mod nearby;
mod protocol;
pub mod qr;
mod ticket;
#[cfg(all(feature = "native", not(target_family = "wasm")))]
pub mod transport;

use std::fmt;

pub use merge::merge_states;
pub use model::{
    SYNC_SCHEMA_VERSION, SyncCounts, SyncMergeSummary, SyncScope, SyncState, SyncedChannelOverlay,
    SyncedCustomGroup, SyncedFavorite, SyncedGuideSource, SyncedLock, SyncedParental, SyncedSource,
    SyncedVodProgress, SyncedWatchHistory, SyncedWatchTime,
};
pub use protocol::{
    AuthProof, DeviceSetup, GuideChoices, MAX_CONTROL_FRAME_BYTES, MAX_FRAME_BYTES, Refusal,
    SYNC_ALPN, WIRE_VERSION, WireMessage, decode_body, encode_frame,
};
pub use ticket::{
    MAX_DEVICE_NAME_CHARS, MAX_DIRECT_ADDRS, MAX_TICKET_LEN, SyncTicket, TICKET_PREFIX, TOKEN_LEN,
    TicketPurpose, sanitize_device_name,
};

/// Why sharing or importing did not finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncError {
    /// The text or QR symbol is not a usable code.
    InvalidTicket(&'static str),
    /// The other device or its code is from another protocol version.
    Incompatible,
    /// The code is for the other direction: both devices share, or both import.
    WrongDirection,
    /// The typed number is not the one the other device shows.
    WrongNumber,
    /// The number was tried too often; the session ended.
    NumberSpent,
    Protocol(&'static str),
    /// The receiver acknowledged the transfer but could not finish saving it.
    RemoteSaveFailed,
    /// The sharing device did not hand over its library.
    Refused(Refusal),
    Transport(String),
    Timeout,
    Canceled,
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTicket(msg) | Self::Protocol(msg) => f.write_str(msg),
            Self::Incompatible => f.write_str("the other device runs another version"),
            Self::NumberSpent => f.write_str("the number was tried too often"),
            Self::WrongNumber => f.write_str("the number is not the other device's"),
            Self::WrongDirection => f.write_str("the code is for the other direction"),
            Self::Refused(reason) => write!(f, "the other device refused: {reason:?}"),
            Self::RemoteSaveFailed => f.write_str("the other device could not finish saving"),
            Self::Transport(msg) => f.write_str(msg),
            Self::Timeout => f.write_str("timed out waiting for the other device"),
            Self::Canceled => f.write_str("canceled"),
        }
    }
}

impl std::error::Error for SyncError {}
