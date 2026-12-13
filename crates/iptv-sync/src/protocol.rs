//! Length-prefixed wire protocol exchanged over one Iroh QUIC stream.
//!
//! The library only travels one way, from the device that shares to the one
//! that imports:
//!
//! ```text
//! importer → Hello { auth }
//!            with a code's token: admitted at once
//!            from the nearby list: sharer → Challenge, importer → Reveal,
//!            both show the same number, the sharer's user approves
//! sharer   → Library, or Refused
//! importer → Received { saved }
//! ```
//!
//! When the importer shows the code instead, the sharer dials:
//!
//! ```text
//! sharer   → Hello { auth: the code's token }
//! importer → Ready, or Refused
//! sharer   → Library
//! importer → Received { saved }
//! ```
//!
//! When the sharer picked it from the nearby list instead, the number on the
//! importer's screen takes the token's place. SPAKE2 proves that both know it
//! without giving either side, or anyone between them, more than one guess:
//!
//! ```text
//! sharer   → Hello { auth: Number }
//! importer → Paired { its own message and proof }, or Refused
//! sharer   → Proof
//! importer → Ready, or Refused
//! ```

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::SyncError;
use crate::model::{SyncScope, SyncState};
use crate::ticket::TOKEN_LEN;

/// Iroh ALPN protocol identifier.
pub const SYNC_ALPN: &[u8] = b"patina/sync/2";

/// Wire protocol version.
pub const WIRE_VERSION: u32 = 2;

/// Upper bound for every frame but the library (16 KiB), so a device that is
/// not admitted yet cannot force a large allocation.
pub const MAX_CONTROL_FRAME_BYTES: usize = 16 * 1024;

/// Hard upper bound for the library frame (16 MiB).
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// How the device that connects asks to be let in.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthProof {
    /// The secret of the [`crate::SyncTicket`] it scanned or pasted.
    Token([u8; TOKEN_LEN]),
    /// It picked the sharing device from the nearby list: the sharer's user
    /// decides. `commitment` is the hash of the nonce it reveals later, so
    /// neither side can steer the number both screens show.
    Ask { commitment: [u8; 32] },
    /// The sharer's user typed the number the importing device shows: the
    /// SPAKE2 message made from it.
    Number { message: Vec<u8> },
}

impl Drop for AuthProof {
    fn drop(&mut self) {
        if let Self::Token(token) = self {
            token.zeroize();
        }
    }
}

/// Why a device turned the other one away.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// The code is wrong, used up or expired.
    Unauthorized,
    /// The sharer's user said no, or did not answer in time.
    Declined,
    /// It is already serving another device.
    Busy,
    /// It speaks another protocol version.
    Incompatible,
}

/// Portable guide choices. Network, device and security settings stay local.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideChoices {
    pub favorites: bool,
    pub recent: bool,
    pub all_channels: bool,
}

/// Only sent in response to a receiving device's code. Never part of a
/// library snapshot or an advertised share. Deliberately has no Debug.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceSetup {
    pub guide: Option<GuideChoices>,
    pub profile: Option<String>,
}

impl Drop for DeviceSetup {
    fn drop(&mut self) {
        self.profile.zeroize();
    }
}

/// Messages exchanged on a single bidirectional QUIC stream.
#[derive(Clone, Serialize, Deserialize)]
pub enum WireMessage {
    Hello {
        version: u32,
        device_name: String,
        auth: AuthProof,
    },
    Challenge {
        nonce: [u8; 32],
    },
    Reveal {
        nonce: [u8; 32],
    },
    /// The importer's SPAKE2 message and its proof that it knows the number.
    Paired {
        message: Vec<u8>,
        proof: [u8; 32],
    },
    /// The sharer's proof that it knows the number.
    Proof([u8; 32]),
    /// Old receivers must reject a setup instead of acknowledging a partial import.
    Setup {
        device_name: String,
        scope: SyncScope,
        state: SyncState,
        setup: DeviceSetup,
    },
    Library {
        device_name: String,
        scope: SyncScope,
        state: SyncState,
    },
    /// The importing device knows the sharer by its code and takes the library.
    Ready {
        device_name: String,
    },
    Refused(Refusal),
    /// Whether the importing device stored the library.
    Received {
        saved: bool,
    },
}

/// Encodes a [`WireMessage`] with a 4-byte big-endian length prefix.
pub fn encode_frame(msg: &WireMessage) -> Result<Zeroizing<Vec<u8>>, SyncError> {
    let payload = Zeroizing::new(
        serde_json::to_vec(msg)
            .map_err(|_| SyncError::Protocol("could not serialize sync message"))?,
    );
    if payload.len() > MAX_FRAME_BYTES {
        return Err(SyncError::Protocol("sync payload exceeds size limit"));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| SyncError::Protocol("sync payload exceeds size limit"))?;
    let mut frame = Zeroizing::new(Vec::with_capacity(4 + payload.len()));
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(payload.as_slice());
    Ok(frame)
}

/// Decodes a JSON payload body into a [`WireMessage`].
pub fn decode_body(body: &[u8]) -> Result<WireMessage, SyncError> {
    if body.len() > MAX_FRAME_BYTES {
        return Err(SyncError::Protocol(
            "incoming sync message exceeds size limit",
        ));
    }
    serde_json::from_slice(body)
        .map_err(|_| SyncError::Protocol("incoming sync message is malformed"))
}
