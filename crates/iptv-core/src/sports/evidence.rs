//! Fail-closed decisions for a fixture's local broadcast evidence.

use super::{
    Event, EventKey, LeagueKey, TeamKey, WatchOption, WatchStatus,
    leagues::matchup_for,
    profile::{COMPATIBILITY_TIMING, KickoffTiming},
};

#[cfg(test)]
mod authority_tests;

/// Current access to a candidate channel and airing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Playlist and parental policies permit the channel.
    Eligible,
    /// Hidden, blocked, disabled or dismissed for this exact airing.
    Restricted,
}

/// Authority of the station/edition or explicitly scoped event slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StationTrust {
    /// A unique corroborated binding for the correct feed or slot.
    Verified,
    /// A plausible station without an independently verified binding.
    Uncertain,
    /// Evidence indicates a different station, affiliate or edition.
    Conflicting,
    /// The user explicitly disabled guide mapping.
    NoGuide,
}

/// Airing-to-fixture evidence after directory normalization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AiringIdentity {
    /// Verified, scoped event identity.
    Explicit(EventKey),
    /// Unique participant and league candidate in the scoped schedule.
    Participants {
        /// League independently established for the airing.
        league: LeagueKey,
        /// Two canonical team keys, order-independent.
        teams: [TeamKey; 2],
    },
    /// A network hint, unclear title or incomplete participant evidence.
    Unknown,
    /// More than one possible fixture or contradictory evidence.
    Conflicting,
}

/// Whether the content is suitable to watch as the original fixture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiringKind {
    /// A verified first-run listing.
    FirstRun,
    /// A later or timeshifted showing.
    Replay,
    /// Studio, pregame or postgame coverage.
    Studio,
    /// Blank, channel-name filler or another generic placeholder.
    Placeholder,
    /// No useful program-type evidence.
    Unknown,
}

/// How start, end and time zone were established.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimingTrust {
    /// Trustworthy published time interval in UTC.
    Verified,
    /// Guessed date/zone, default duration or other uncertain time.
    Inferred,
}

/// The independently established facts behind a local watch candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    /// Candidate identity and interval. Its status is computed by classify.
    pub option: WatchOption,
    /// Current station/edition authority.
    pub station: StationTrust,
    /// Current verified or possible identification of the fixture.
    pub identity: AiringIdentity,
    /// Whether a first-run game occupies the interval.
    pub kind: AiringKind,
    /// Time evidence for the specific viewing window.
    pub timing: TimingTrust,
    /// First Unix second at which this proof stops authorizing Watch.
    pub fresh_until: Option<i64>,
    /// Current local access decision.
    pub access: Access,
}

/// Classifies a candidate without treating broadcaster hints, opens or source names as proof.
///
/// The caller supplies station and timing authority from the same coherent publication and
/// marks participant evidence conflicting if several fixtures can occupy that interval.
pub fn classify(event: &Event, evidence: &Evidence, now: i64) -> WatchStatus {
    classify_aligned(event, evidence, now, None)
}

/// Symmetric start allowance of the compatibility timing profile.
pub const FIXTURE_AIRING_TOLERANCE_SECONDS: u64 = COMPATIBILITY_TIMING.tolerance as u64;

/// Whether the compatibility profile accepts a guide start for this kickoff.
pub fn kickoff_aligned(kickoff: i64, listing_start: i64) -> bool {
    COMPATIBILITY_TIMING.aligns(kickoff, listing_start)
}

/// Classifies schedule-backed evidence with a small guide-to-kickoff time allowance.
///
/// Supply a current fixture with independently established, unique participant identity.
/// The option retains the original guide interval for playback and archive checks.
pub fn classify_fixture_airing(event: &Event, evidence: &Evidence, now: i64) -> WatchStatus {
    classify_fixture_airing_with_timing(event, evidence, now, matchup_for(&event.league.0).timing)
}

/// Classifies schedule-backed evidence with the supplied league's timing profile.
pub fn classify_fixture_airing_with_timing(
    event: &Event,
    evidence: &Evidence,
    now: i64,
    timing: KickoffTiming,
) -> WatchStatus {
    classify_aligned(event, evidence, now, Some(timing))
}

fn classify_aligned(
    event: &Event,
    evidence: &Evidence,
    now: i64,
    timing: Option<KickoffTiming>,
) -> WatchStatus {
    let option = &evidence.option;
    if evidence.access == Access::Restricted
        || matches!(
            evidence.station,
            StationTrust::Conflicting | StationTrust::NoGuide
        )
        || event.status.is_called_off()
        || event.key.0.is_empty()
        || event.league.0.is_empty()
        || option.event != event.key
    {
        return WatchStatus::Restricted;
    }

    let identity_matches = match &evidence.identity {
        AiringIdentity::Explicit(key) if key != &event.key => return WatchStatus::Restricted,
        AiringIdentity::Explicit(_) => true,
        AiringIdentity::Participants { league, teams } => match event.participants.as_slice() {
            [first, second] => {
                league == &event.league
                    && !first.key.0.is_empty()
                    && !second.key.0.is_empty()
                    && first.key != second.key
                    && ((first.key == teams[0] && second.key == teams[1])
                        || (first.key == teams[1] && second.key == teams[0]))
            }
            _ => false,
        },
        AiringIdentity::Unknown | AiringIdentity::Conflicting => false,
    };
    let aligned = event.interval.is_some_and(|scheduled| {
        let starts = timing.map_or(scheduled.start() == option.airing.start(), |timing| {
            timing.aligns_airing(
                scheduled.start(),
                option.airing.start(),
                Some(option.airing),
            )
        });
        starts && scheduled.overlaps(option.airing)
    });
    if !identity_matches
        || !aligned
        || evidence.station != StationTrust::Verified
        || evidence.kind != AiringKind::FirstRun
        || evidence.timing != TimingTrust::Verified
        || option.channel.incarnation.is_empty()
        || option.channel.channel.is_empty()
        || option.revision.is_empty()
    {
        return WatchStatus::Possible;
    }

    match evidence.fresh_until {
        Some(until) if now < until => WatchStatus::Confirmed,
        Some(_) => WatchStatus::Stale,
        None => WatchStatus::Possible,
    }
}

#[cfg(test)]
mod tests;
