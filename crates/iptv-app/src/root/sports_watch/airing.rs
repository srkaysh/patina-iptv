//! Which game each surface's publication belongs to.
//!
//! The Sports caller records the game it opened on a surface right after the
//! player opens it, in the same batch. The record is valid only while the
//! surface is still in the session it was made for: a stop or a later
//! session makes it stale, so nothing clears it. The player asks through its
//! reopen hooks and never learns whose choice a source serves.

use iptv_core::{parental::Target, sports::WatchOption};
use iptv_guide::playback::Resolution;
use iptv_presentation::playback::Reopen;
use iptv_runtime::sports::SportsOption;
use nsh_core::prelude::*;

use super::state;
use crate::Playback;
use crate::playback::player::{self, PreparedOpen, SURFACES};

/// The game opened on a surface, and how.
#[derive(Clone)]
pub(super) struct GameRecord {
    session: u64,
    pub(super) choice: SportsOption,
    pub(super) playback: Playback,
    /// A guide session that was attached to the game once it was ready.
    promoted: bool,
}

pub(super) type Records = [Option<GameRecord>; SURFACES];

pub(super) fn records() -> Records {
    std::array::from_fn(|_| None)
}

/// Records the game just opened on `surface`'s `session` (the session the
/// open returned).
pub(crate) fn record_attempt(
    ui: Owner,
    surface: usize,
    session: u64,
    choice: SportsOption,
    playback: Playback,
) {
    if let Some(watch) = state(ui) {
        watch.airing.with(|records| {
            records[surface.min(SURFACES - 1)] = Some(GameRecord {
                session,
                choice,
                playback,
                promoted: false,
            });
        });
    }
}

/// Starts an admitted game on the main surface: the player opens the
/// prepared source, and the record of the game is written in the same batch,
/// so no reader sees the publication without it. It takes the runtime's commit
/// as proof that the start was admitted. Both Sports starts call this
/// (and the orders tests), not their own copy of the sequence.
pub(crate) fn start_game_on_main(
    ui: Owner,
    channel: usize,
    playback: Playback,
    tune: crate::kit::tune_ticket::TuneRequest,
    choice: SportsOption,
    prepared: PreparedOpen,
    _committed: iptv_runtime::parental::Committed,
) {
    batch(|| {
        let opened = crate::root::live_tune::start_main(
            ui,
            channel,
            playback,
            crate::kit::tune_ticket::TuneGroup::Current,
            tune,
            Some(prepared),
        );
        if let Some(session) = opened {
            record_attempt(ui, 0, session, choice, playback);
        }
    });
}

/// Starts an admitted game on a tile; the same order as
/// [`start_game_on_main`].
pub(crate) fn start_game_on_tile(
    ui: Owner,
    surface: usize,
    channel: usize,
    choice: SportsOption,
    prepared: PreparedOpen,
    _committed: iptv_runtime::parental::Committed,
) {
    batch(|| {
        if let Some(session) = player::start_tile_prepared(ui, surface, channel, prepared) {
            record_attempt(ui, surface, session, choice, Playback::Live);
        }
    });
}

/// The record of `surface`, if it is for `session`.
fn record(ui: Owner, surface: usize, session: u64) -> Option<GameRecord> {
    state(ui)?.airing.with(|records| {
        records[surface.min(SURFACES - 1)]
            .clone()
            .filter(|record| record.session == session)
    })
}

/// Whether this surface's current publication came from a Sports selection.
pub(crate) fn has_publication(ui: Owner, surface: usize) -> bool {
    player::surface_session(ui, surface)
        .is_some_and(|session| record(ui, surface, session).is_some())
}

/// The game `surface`'s `session` serves, unless full-screen live viewing
/// has continued past it on the same linear station. Preview and archive
/// recovery remain game-specific.
pub(super) fn attempt(ui: Owner, surface: usize, session: u64) -> Option<GameRecord> {
    let record = record(ui, surface, session)?;
    let ordinary = record.promoted
        && record.playback == Playback::Live
        && record.choice.option.airing.end() <= crate::wiring::schedule_clock::now()
        && player::with_open_identity(ui, surface, session, |open, _| {
            let owner = crate::wiring::runtime_owner::runtime();
            let schedule = owner.schedule();
            let authority = player::target(ui, 0)
                .filter(|(_, playback)| *playback == Playback::Live)
                .and_then(|(channel, _)| player::resolution_authority(&*schedule, channel));
            authority.as_ref() == Some(open)
                && owner.parental_allowed(&Target::live(
                    record.choice.option.channel.source,
                    &record.choice.option.channel.channel,
                ))
        })
        .unwrap_or(false);
    (!ordinary).then_some(record)
}

fn same_event(left: &WatchOption, right: &WatchOption) -> bool {
    left.event == right.event && left.channel == right.channel && left.airing == right.airing
}

pub(crate) fn replay_kickoff(ui: Owner) -> Option<i64> {
    let Playback::CatchUp {
        window: Some(window),
        ..
    } = crate::root::player::playback(ui)
    else {
        return None;
    };
    let session = player::played_native_session(ui)?;
    let record = record(ui, 0, session)?;
    // A seek may change the offset and a refresh may move the guide minute.
    if matches!(record.playback, Playback::CatchUp { window: Some(saved), .. } if saved == window) {
        record.choice.kickoff()
    } else {
        None
    }
}

pub(crate) fn event_playing(ui: Owner, option: &WatchOption) -> Option<Playback> {
    let session = player::ready_session(ui, 0)?;
    let (_, mode) = player::target(ui, 0)?;
    let record = record(ui, 0, session)?;
    (same_event(&record.choice.option, option) && mode == record.playback)
        .then_some(record.playback)
}

pub(crate) fn mark_event(ui: Owner, choice: SportsOption, playback: Playback, promoted: bool) {
    if let Some(session) = player::ready_session(ui, 0)
        && let Some(watch) = state(ui)
    {
        watch.airing.with(|records| {
            records[0] = Some(GameRecord {
                session,
                choice,
                playback,
                promoted,
            });
        });
    }
}

/// An existing guide session can be attached to a newly selected, verified
/// airing when its current effective direct stream is unchanged.
pub(crate) fn can_reuse(
    ui: Owner,
    channel: usize,
    playback: Playback,
    authority: &iptv_guide::playback::ResolutionAuthority,
    option: &WatchOption,
) -> bool {
    if player::target(ui, 0) != Some((channel, playback)) {
        return false;
    }
    let Some(session) = player::ready_session(ui, 0) else {
        return false;
    };
    let owner = crate::wiring::runtime_owner::runtime();
    let schedule = owner.schedule();
    let resolution = if playback == Playback::Live {
        let Some((epg, local)) = iptv_guide::combined::epg_channel(&*schedule, channel) else {
            return false;
        };
        Some(epg.resolve_from(local, None, 0, player::clock(None)))
    } else {
        None
    };
    let Some((same_authority, input)) =
        player::with_open_identity(ui, 0, session, |open, input| {
            (open == authority, input.clone())
        })
    else {
        return false;
    };
    if !same_authority {
        return false;
    }
    match resolution {
        Some(Resolution::Play(mut source)) => {
            owner.apply_user_agent(&mut source.headers);
            source.allow_https_downgrade = owner.allows_https_downgrade();
            source == input
        }
        // An async portal locator can produce a different stream on the
        // next request. Only promote the already verified event/session.
        Some(Resolution::StalkerLink(_)) | None => record(ui, 0, session).is_some_and(|record| {
            record.playback == playback && same_event(&record.choice.option, option)
        }),
        Some(Resolution::Unavailable(_)) => false,
    }
}

/// The channel to offer when the game's own channel failed: another verified
/// listing of the same game.
pub(crate) fn retry_channel(ui: Owner) -> Option<String> {
    let session = player::retriable_failure_session(ui, 0)?;
    let record = attempt(ui, 0, session)?;
    let alternative = (record.playback == Playback::Live)
        .then(|| super::verified_alternative(ui, &record.choice.option))??;
    Some(super::channel_name(ui, &alternative.option))
}

/// Whether Sports holds `surface`'s `session`: a generic reconnect has no
/// authority to replace an expired or changed game.
pub(crate) fn holds(ui: Owner, surface: usize, session: u64) -> bool {
    attempt(ui, surface, session).is_some()
}

/// The reopen of `surface`'s `session`, taken when it serves a game: through
/// fresh airing, access and capacity checks, or, for a failed live game, on
/// another verified channel that has it. `false` leaves it to the generic
/// path.
pub(crate) fn reopen(ui: Owner, surface: usize, session: u64, kind: Reopen) -> bool {
    let Some(record) = attempt(ui, surface, session) else {
        return false;
    };
    if kind == Reopen::Retry
        && surface == 0
        && record.playback == Playback::Live
        && untracked(|| player::retriable_failure_session(ui, surface)).is_some()
        && let Some(other) = super::verified_alternative(ui, &record.choice.option)
    {
        let fullscreen = crate::root::chrome::mode(ui) == crate::ViewMode::Fullscreen;
        super::watch(
            ui,
            other,
            crate::root::sports_tune::SportsPlaybackAction::WatchLive,
            if fullscreen {
                super::From::Player
            } else {
                super::From::Hub { fullscreen: false }
            },
            || {},
        );
        return true;
    }
    crate::root::sports_tune::retry(ui, surface, record.choice, record.playback, kind);
    true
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
