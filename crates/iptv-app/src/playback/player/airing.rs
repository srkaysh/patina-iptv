//! Binds an admitted Sports selection to the player publication that used it.

use iptv_core::{parental::Target, playback::PlaySource, sports::WatchOption};
use iptv_guide::playback::{Resolution, ResolutionAuthority};
use iptv_presentation::playback_health::Phase;
use iptv_runtime::sports::SportsOption;
use nsh_core::prelude::*;

use super::{Stream, clock, target};
use crate::Playback;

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

#[derive(Clone)]
pub(super) struct SportsAttempt {
    pub(super) choice: SportsOption,
    pub(super) playback: Playback,
    promoted: bool,
}

impl SportsAttempt {
    pub(super) fn new(choice: SportsOption, playback: Playback) -> Self {
        Self {
            choice,
            playback,
            promoted: false,
        }
    }
}

#[derive(Default)]
pub(super) struct AiringPlayback {
    session: u64,
    identity: Option<OpenIdentity>,
    event: Option<SportsAttempt>,
}

impl AiringPlayback {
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

    pub(super) fn set_event(&mut self, attempt: SportsAttempt) {
        self.event = Some(attempt);
    }
}

/// The Sports caller's record of the game it just opened on `surface`'s
/// `session` (the session the open returned). A surface that has moved on to
/// another session since keeps none.
pub(crate) fn record_sports_attempt(
    ui: Owner,
    surface: usize,
    session: u64,
    choice: SportsOption,
    playback: Playback,
) {
    if let Some(player) = crate::root::player::try_player(ui) {
        player.stream(surface).airing.with(|state| {
            if state.session == session {
                state.set_event(SportsAttempt::new(choice, playback));
            }
        });
    }
}

/// Whether this surface's current publication came from a Sports selection.
pub(crate) fn has_sports_publication(ui: Owner, surface: usize) -> bool {
    crate::root::player::try_player(ui).is_some_and(|player| {
        let stream = player.stream(surface);
        let session = stream.health.with(|health| health.session());
        stream
            .airing
            .with(|state| state.session == session && state.event.is_some())
    })
}

pub(super) fn attempt(ui: Owner, stream: Stream, session: u64) -> Option<SportsAttempt> {
    stream.airing.with(|state| {
        let event = state.event.as_ref().filter(|_| state.session == session)?;
        // Full-screen live viewing may continue past a game on the same
        // linear station. Preview and archive recovery remain game-specific.
        let ordinary = event.promoted
            && event.playback == Playback::Live
            && event.choice.option.airing.end() <= crate::wiring::schedule_clock::now()
            && state.identity.as_ref().is_some_and(|open| {
                let owner = crate::wiring::runtime_owner::runtime();
                let schedule = owner.schedule();
                let authority = target(ui, 0)
                    .filter(|(_, playback)| *playback == Playback::Live)
                    .and_then(|(channel, _)| super::resolution_authority(&*schedule, channel));
                authority.as_ref() == Some(&open.authority)
                    && owner.parental_allowed(&Target::live(
                        event.choice.option.channel.source,
                        &event.choice.option.channel.channel,
                    ))
            });
        (!ordinary).then(|| event.clone())
    })
}

fn ready_session(stream: Stream) -> Option<u64> {
    let session = stream
        .health
        .with_untracked(|health| (*health.phase() == Phase::Playing).then(|| health.session()))?;
    stream.accepts_native(None).then_some(session)
}

fn same_event(left: &WatchOption, right: &WatchOption) -> bool {
    left.event == right.event && left.channel == right.channel && left.airing == right.airing
}

pub(crate) fn sports_replay_kickoff(ui: Owner) -> Option<i64> {
    let Playback::CatchUp {
        window: Some(window),
        ..
    } = crate::root::player::playback(ui)
    else {
        return None;
    };
    let stream = crate::root::player::try_player(ui)?.main();
    if !stream.native_published() {
        return None;
    }
    let session = stream
        .health
        .with(|health| health.played().then(|| health.session()))?;
    stream.airing.with(|state| {
        let event = state.event.as_ref().filter(|_| state.session == session)?;
        // A seek may change the offset and a refresh may move the guide minute.
        if matches!(event.playback, Playback::CatchUp { window: Some(saved), .. } if saved == window) {
            event.choice.kickoff()
        } else {
            None
        }
    })
}

pub(crate) fn sports_event_playing(ui: Owner, option: &WatchOption) -> Option<Playback> {
    let stream = crate::root::player::try_player(ui)?.main();
    let session = ready_session(stream)?;
    let (_, mode) = target(ui, 0)?;
    stream.airing.with(|state| {
        let event = state.event.as_ref()?;
        (state.session == session
            && same_event(&event.choice.option, option)
            && mode == event.playback)
            .then_some(event.playback)
    })
}

pub(crate) fn mark_sports_event(
    ui: Owner,
    choice: SportsOption,
    playback: Playback,
    promoted: bool,
) {
    if let Some(player) = crate::root::player::try_player(ui) {
        let stream = player.main();
        if let Some(session) = ready_session(stream) {
            stream.airing.with(|state| {
                if state.session == session {
                    let mut attempt = SportsAttempt::new(choice, playback);
                    attempt.promoted = promoted;
                    state.set_event(attempt);
                }
            });
        }
    }
}

/// An existing guide session can be attached to a newly selected, verified
/// airing when its current effective direct stream is unchanged.
pub(crate) fn can_reuse_sports(
    ui: Owner,
    channel: usize,
    playback: Playback,
    authority: &ResolutionAuthority,
    option: &WatchOption,
) -> bool {
    if target(ui, 0) != Some((channel, playback)) {
        return false;
    }
    let Some(player) = crate::root::player::try_player(ui) else {
        return false;
    };
    let stream = player.main();
    let Some(session) = ready_session(stream) else {
        return false;
    };
    let owner = crate::wiring::runtime_owner::runtime();
    let schedule = owner.schedule();
    let resolution = if playback == Playback::Live {
        let Some((epg, local)) = iptv_guide::combined::epg_channel(&*schedule, channel) else {
            return false;
        };
        Some(epg.resolve_from(local, None, 0, clock(None)))
    } else {
        None
    };
    stream.airing.with(|state| {
        let Some(open) = state.identity.as_ref().filter(|_| state.session == session) else {
            return false;
        };
        if open.authority != *authority {
            return false;
        }
        match resolution {
            Some(Resolution::Play(mut source)) => {
                owner.apply_user_agent(&mut source.headers);
                source.allow_https_downgrade = owner.allows_https_downgrade();
                source == open.input
            }
            // An async portal locator can produce a different stream on the
            // next request. Only promote the already verified event/session.
            Some(Resolution::StalkerLink(_)) | None => state.event.as_ref().is_some_and(|event| {
                event.playback == playback && same_event(&event.choice.option, option)
            }),
            Some(Resolution::Unavailable(_)) => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::same_event;
    use iptv_core::{
        live::Identity,
        sports::{EventKey, Interval, WatchOption, WatchStatus},
    };

    fn option() -> WatchOption {
        WatchOption {
            event: EventKey("generated-game".into()),
            channel: Identity {
                source: 1,
                incarnation: "generated-source".into(),
                channel: "generated-channel".into(),
            },
            airing: Interval::new(0, 100).unwrap(),
            revision: "first".into(),
            name: "Generated Sports".into(),
            status: WatchStatus::Confirmed,
        }
    }

    #[test]
    fn promotion_matches_the_exact_airing_and_incarnation() {
        let playing = option();
        let mut refreshed = option();
        refreshed.revision = "refreshed".into();
        assert!(same_event(&playing, &refreshed));
        refreshed.airing = Interval::new(100, 200).unwrap();
        assert!(!same_event(&playing, &refreshed));
        refreshed.airing = playing.airing;
        refreshed.channel.incarnation = "replacement".into();
        assert!(!same_event(&playing, &refreshed));
        refreshed.channel = playing.channel.clone();
        refreshed.event = EventKey("another-generated-game".into());
        assert!(!same_event(&playing, &refreshed));
    }
}
