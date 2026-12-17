//! What the player knows of how a source was opened: the identity its
//! transport was resolved with, per stream and session. Whose choice the
//! source serves is not the player's to know.

use iptv_core::playback::PlaySource;
use iptv_guide::playback::ResolutionAuthority;
use iptv_presentation::playback_health::Phase;
use nsh_core::prelude::*;

/// The effective provider descriptor used before the relay rewrites a source.
/// Keep it in the playback layer, where it can be compared without exposing it
/// in Sports data.
pub(super) struct OpenIdentity {
    authority: ResolutionAuthority,
    input: PlaySource,
}

impl OpenIdentity {
    pub(super) fn new(authority: ResolutionAuthority, input: PlaySource) -> Self {
        Self { authority, input }
    }
}

/// The identity a stream's current session opened with, if it is main's.
#[derive(Default)]
pub(super) struct OpenedSource {
    session: u64,
    identity: Option<OpenIdentity>,
}

impl OpenedSource {
    pub(super) fn start(&mut self, session: u64) {
        *self = Self {
            session,
            ..Self::default()
        };
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn published(&mut self, session: u64, identity: Option<OpenIdentity>) {
        if self.session != session {
            self.start(session);
        }
        self.identity = identity;
    }
}

/// Reads the authority and the input `surface`'s `session` opened with;
/// `None` when that session has no open identity.
pub(crate) fn with_open_identity<R>(
    ui: Owner,
    surface: usize,
    session: u64,
    read: impl FnOnce(&ResolutionAuthority, &PlaySource) -> R,
) -> Option<R> {
    let player = crate::root::player::try_player(ui)?;
    player.stream(surface).opened.with(|state| {
        let open = state
            .identity
            .as_ref()
            .filter(|_| state.session == session)?;
        Some(read(&open.authority, &open.input))
    })
}

/// The session `surface` plays once it is playing and its source is
/// published natively.
pub(crate) fn ready_session(ui: Owner, surface: usize) -> Option<u64> {
    let stream = crate::root::player::try_player(ui)?.stream(surface);
    let session = stream
        .health
        .with_untracked(|health| (*health.phase() == Phase::Playing).then(|| health.session()))?;
    stream.accepts_native(None).then_some(session)
}

/// The session the main surface has played, once its source is published
/// natively (tracked).
pub(crate) fn played_native_session(ui: Owner) -> Option<u64> {
    let stream = crate::root::player::try_player(ui)?.main();
    if !stream.native_published() {
        return None;
    }
    stream
        .health
        .with(|health| health.played().then(|| health.session()))
}

/// The session of `surface`'s failure card when "Try again" can act on it (an
/// HTTPS downgrade has its own card; a retry in flight is not failed yet).
/// Tracked.
pub(crate) fn retriable_failure_session(ui: Owner, surface: usize) -> Option<u64> {
    let stream = crate::root::player::try_player(ui)?.stream(surface);
    stream.health.with(|health| {
        let failure = health.failure()?;
        (failure.kind != iptv_core::playback::ErrorKind::HttpsDowngrade && !failure.retrying)
            .then(|| health.session())
    })
}
