//! Which channel of a live game plays or is named first, and which channels
//! are still worth trying. Every picker asks here: OK in the hub, the Live
//! games strip and the failover after a feed fails (owner decision 2).

use iptv_core::sports::{EventStatus, Interval, WatchOption, WatchStatus};

/// One verified live feed of a game, as the choice of a feed sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Feed {
    /// The viewer saved it as a team's channel.
    pub pinned: bool,
    /// A saved Sports mapping rule names it for the league or a team.
    pub mapped: bool,
    /// It is a team's feed, saved or detected from the broadcaster.
    pub preferred: bool,
    /// It can also play from kickoff.
    pub start_over: bool,
    /// OK on it asks: watch live, or from the start?
    pub asks: bool,
    /// Its place in the order the listings came in.
    pub listed: Option<usize>,
}

/// The feeds a choice is made among, from each live feed's `asks`: those
/// that can ask "live or from the start?", when any can, else all of them.
pub fn contenders(asks: &[bool]) -> Vec<usize> {
    let any = asks.contains(&true);
    (0..asks.len()).filter(|&at| asks[at] || !any).collect()
}

/// The feed that leads. `ranked` are the [`contenders`] in the panel's order:
/// the pinned one; else the panel's first when a mapping rule names any of
/// them; else a team's feed; else the first listed, or, when one can play
/// from kickoff, the first ranked that asks.
pub fn lead(ranked: &[Feed]) -> Option<usize> {
    let at = |wanted: fn(&Feed) -> bool| ranked.iter().position(wanted);
    if let Some(pinned) = at(|feed| feed.pinned) {
        return Some(pinned);
    }
    if ranked.iter().any(|feed| feed.mapped) {
        return Some(0);
    }
    if let Some(preferred) = at(|feed| feed.preferred) {
        return Some(preferred);
    }
    if ranked.iter().any(|feed| feed.start_over) {
        return (0..ranked.len()).min_by_key(|&at| !ranked[at].asks);
    }
    ranked
        .iter()
        .enumerate()
        .filter_map(|(at, feed)| Some((feed.listed?, at)))
        .min()
        .map(|(_, at)| at)
}

/// When a channel nobody verified is to be tried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Try {
    /// While its airing is on.
    Now,
    /// From kickoff, out of its archive.
    Replay,
    /// Either way.
    Either,
}

/// Whether a channel that may be showing the game can be tried: it is in the
/// guide, only `Possible`, and on air or replayable as `want` asks.
pub fn candidate(
    option: &WatchOption,
    in_schedule: bool,
    start_over: bool,
    now: i64,
    want: Try,
) -> bool {
    let on_air = || option.airing.contains(now);
    in_schedule
        && option.status == WatchStatus::Possible
        && match want {
            Try::Now => on_air(),
            Try::Replay => start_over,
            Try::Either => start_over || on_air(),
        }
}

/// Whether the Live games strip lists a game: live by its status, or by its
/// scheduled time while the source has not said it finished, moved or was
/// called off.
pub fn live_now(status: EventStatus, interval: Option<Interval>, now: i64) -> bool {
    status == EventStatus::Live
        || (matches!(status, EventStatus::Scheduled | EventStatus::Unknown)
            && interval.is_some_and(|interval| interval.contains(now)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_core::live::Identity;
    use iptv_core::sports::EventKey;

    fn feed(listed: usize) -> Feed {
        Feed {
            listed: Some(listed),
            ..Feed::default()
        }
    }

    #[test]
    fn a_pinned_feed_beats_a_mapped_one_wherever_it_ranks() {
        let mapped = Feed {
            mapped: true,
            ..feed(0)
        };
        let pinned = Feed {
            pinned: true,
            preferred: true,
            ..feed(1)
        };
        assert_eq!(lead(&[mapped, pinned]), Some(1));
    }

    #[test]
    fn a_mapping_rule_leaves_the_panels_order_over_a_teams_feed() {
        let mapped = Feed {
            mapped: true,
            ..feed(1)
        };
        let preferred = Feed {
            preferred: true,
            ..feed(0)
        };
        assert_eq!(lead(&[mapped, preferred]), Some(0));
        assert_eq!(lead(&[feed(0), preferred]), Some(1));
    }

    #[test]
    fn with_nothing_saved_the_first_listed_feed_leads_unless_one_replays() {
        assert_eq!(lead(&[feed(1), feed(0)]), Some(1));
        let replays = Feed {
            start_over: true,
            ..feed(1)
        };
        assert_eq!(lead(&[replays, feed(0)]), Some(0));
        let asks = Feed {
            asks: true,
            ..replays
        };
        assert_eq!(lead(&[feed(0), asks]), Some(1));
        assert_eq!(lead(&[]), None);
    }

    #[test]
    fn only_feeds_that_ask_contend_when_any_does() {
        assert_eq!(contenders(&[false, true, false, true]), [1, 3]);
        assert_eq!(contenders(&[false, false]), [0, 1]);
    }

    #[test]
    fn a_channel_nobody_verified_is_tried_on_air_or_from_its_archive() {
        let option = |status| WatchOption {
            event: EventKey("generated".into()),
            airing: Interval::new(100, 200).unwrap(),
            channel: Identity {
                source: 1,
                incarnation: "generated".into(),
                channel: "generated".into(),
            },
            name: "Generated".into(),
            status,
            revision: String::new(),
        };
        let possible = option(WatchStatus::Possible);
        let tried = |in_schedule, start_over, now, want| {
            candidate(&possible, in_schedule, start_over, now, want)
        };
        assert!(tried(true, false, 150, Try::Now));
        assert!(!tried(true, true, 250, Try::Now));
        assert!(!tried(true, false, 150, Try::Replay));
        assert!(tried(true, true, 250, Try::Replay));
        assert!(tried(true, true, 250, Try::Either));
        assert!(tried(true, false, 150, Try::Either));
        assert!(!tried(true, false, 250, Try::Either));
        assert!(!tried(false, true, 150, Try::Either));
        let verified = option(WatchStatus::Confirmed);
        assert!(!candidate(&verified, true, true, 150, Try::Either));
    }

    #[test]
    fn a_game_is_live_by_its_status_or_by_its_slot_while_unreported() {
        let slot = Interval::new(100, 200);
        for status in [EventStatus::Scheduled, EventStatus::Unknown] {
            assert!(live_now(status, slot, 150));
            assert!(!live_now(status, slot, 250));
            assert!(!live_now(status, None, 150));
        }
        assert!(live_now(EventStatus::Live, None, 250));
        for status in [
            EventStatus::Final,
            EventStatus::Postponed,
            EventStatus::Canceled,
        ] {
            assert!(!live_now(status, slot, 150));
        }
    }
}
