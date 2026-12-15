//! What selecting a search result asks the presenter to show.

use iptv_core::guide::Airing;
use iptv_epg::UnixTime;

use super::ResultId;
use iptv_search::ProgramHit;

/// What a presenter supports when a search result is selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultPolicy {
    /// Plays live and archived programs, or shows program details.
    Guide,
    /// Plays live programs and shows program details, without archive replay.
    GuideWithoutCatchUp,
    /// Opens the result's channel live (the bridge has no descriptions).
    LiveChannel,
}

/// What choosing a result does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultSelection {
    /// Channels and programs on now: the channel, live.
    Live(usize),
    /// A past program still in the archive: replay from its start.
    CatchUp {
        channel: usize,
        start: UnixTime,
        end: UnixTime,
    },
    /// Upcoming programs (and past ones without replay): their details.
    Details {
        channel: usize,
        start: UnixTime,
    },
    Nothing,
}

/// Selects what a resolved result does. The guide policy uses the matching
/// program hit, which may have disappeared since the result was selected.
pub fn select_result(
    id: &ResultId,
    hit: Option<&ProgramHit>,
    channel: Option<usize>,
    policy: ResultPolicy,
) -> ResultSelection {
    if matches!(id, ResultId::Sports(_)) {
        return ResultSelection::Nothing;
    }
    let Some(channel) = channel else {
        return ResultSelection::Nothing;
    };
    if policy == ResultPolicy::LiveChannel {
        return ResultSelection::Live(channel);
    }
    match (id, hit) {
        (ResultId::Channel(_), _) => ResultSelection::Live(channel),
        (ResultId::Program { .. }, None) | (ResultId::Sports(_), _) => ResultSelection::Nothing,
        (ResultId::Program { .. }, Some(h)) if !id.matches_program(h) => ResultSelection::Nothing,
        (ResultId::Program { start, .. }, Some(h)) => match h.airing {
            Airing::Live => ResultSelection::Live(channel),
            Airing::Ended if h.catchup && policy == ResultPolicy::Guide => {
                ResultSelection::CatchUp {
                    channel,
                    start: *start,
                    end: h.end,
                }
            }
            Airing::Ended | Airing::Upcoming => ResultSelection::Details {
                channel,
                start: *start,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_core::sports::EventKey;
    use iptv_search::{ChannelId, MatchQuality};

    fn channel_id(key: &str) -> ChannelId {
        ChannelId::new(None, key)
    }

    fn hit(airing: Airing, catchup: bool) -> ProgramHit {
        ProgramHit {
            identity: channel_id("synthetic-3"),
            channel: 3,
            start: 1_000,
            end: 2_800,
            title: "Synthetic".into(),
            airing,
            catchup,
            score: MatchQuality::Substring,
        }
    }

    fn program_id() -> ResultId {
        ResultId::Program {
            channel: channel_id("synthetic-3"),
            start: 1_000,
            end: 2_800,
        }
    }

    #[test]
    fn guide_without_catchup_downgrades_ended_archive_to_details_only() {
        let id = program_id();
        let archived = hit(Airing::Ended, true);
        assert_eq!(
            select_result(&id, Some(&archived), Some(3), ResultPolicy::Guide),
            ResultSelection::CatchUp {
                channel: 3,
                start: 1_000,
                end: 2_800,
            }
        );
        assert_eq!(
            select_result(
                &id,
                Some(&archived),
                Some(3),
                ResultPolicy::GuideWithoutCatchUp
            ),
            ResultSelection::Details {
                channel: 3,
                start: 1_000,
            }
        );
        assert_eq!(
            select_result(&id, Some(&archived), Some(3), ResultPolicy::LiveChannel),
            ResultSelection::Live(3)
        );
    }

    #[test]
    fn all_non_catchup_outcomes_match_across_guide_policies() {
        let id = program_id();
        let channel = ResultId::Channel(channel_id("synthetic-3"));
        let sports = ResultId::Sports(EventKey("synthetic-event".into()));
        let live = hit(Airing::Live, false);
        let ended_no_catchup = hit(Airing::Ended, false);
        let upcoming = hit(Airing::Upcoming, false);
        let mut mismatched = hit(Airing::Live, false);
        mismatched.start = 9_999;

        for policy in [ResultPolicy::Guide, ResultPolicy::GuideWithoutCatchUp] {
            assert_eq!(
                select_result(&channel, None, Some(3), policy),
                ResultSelection::Live(3)
            );
            assert_eq!(
                select_result(&id, Some(&live), Some(3), policy),
                ResultSelection::Live(3)
            );
            assert_eq!(
                select_result(&id, Some(&ended_no_catchup), Some(3), policy),
                ResultSelection::Details {
                    channel: 3,
                    start: 1_000,
                }
            );
            assert_eq!(
                select_result(&id, Some(&upcoming), Some(3), policy),
                ResultSelection::Details {
                    channel: 3,
                    start: 1_000,
                }
            );
            assert_eq!(
                select_result(&id, Some(&live), None, policy),
                ResultSelection::Nothing
            );
            assert_eq!(
                select_result(&id, None, Some(3), policy),
                ResultSelection::Nothing
            );
            assert_eq!(
                select_result(&id, Some(&mismatched), Some(3), policy),
                ResultSelection::Nothing
            );
            assert_eq!(
                select_result(&sports, None, Some(3), policy),
                ResultSelection::Nothing
            );
        }

        // LiveChannel opens live for channels and programs when resolved, and ignores Sports/None.
        assert_eq!(
            select_result(&channel, None, Some(3), ResultPolicy::LiveChannel),
            ResultSelection::Live(3)
        );
        assert_eq!(
            select_result(&id, Some(&upcoming), Some(3), ResultPolicy::LiveChannel),
            ResultSelection::Live(3)
        );
        assert_eq!(
            select_result(&id, Some(&live), None, ResultPolicy::LiveChannel),
            ResultSelection::Nothing
        );
        assert_eq!(
            select_result(&sports, None, Some(3), ResultPolicy::LiveChannel),
            ResultSelection::Nothing
        );
    }
}
