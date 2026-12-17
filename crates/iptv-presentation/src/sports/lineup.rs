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
}

/// The feeds a choice is made among, from each live feed's `asks`: those
/// that can ask "live or from the start?", when any can, else all of them.
pub fn contenders(asks: &[bool]) -> Vec<usize> {
    let any = asks.contains(&true);
    (0..asks.len()).filter(|&at| asks[at] || !any).collect()
}

/// The feed that leads. `ranked` are the [`contenders`] in the hub's order
/// (favorite, plays, number), which the failover also follows: the pinned
/// one; else the first when a mapping rule names any of them; else a team's
/// feed; else the first.
pub fn lead(ranked: &[Feed]) -> Option<usize> {
    let at = |wanted: fn(&Feed) -> bool| ranked.iter().position(wanted);
    if let Some(pinned) = at(|feed| feed.pinned) {
        return Some(pinned);
    }
    if !ranked.iter().any(|feed| feed.mapped)
        && let Some(preferred) = at(|feed| feed.preferred)
    {
        return Some(preferred);
    }
    (!ranked.is_empty()).then_some(0)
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

/// How long past its slot a game can still be on: room for overtime.
pub const OVERTIME_SECONDS: i64 = 3 * 60 * 60;

/// The status to show for a game: the source's, except that one with no
/// report (scheduled or unknown) is live from the start of its slot until
/// [`OVERTIME_SECONDS`] after it (owner decision 28). Labels only: it never
/// stops playback.
pub fn shown_status(status: EventStatus, interval: Option<Interval>, now: i64) -> EventStatus {
    let unreported = matches!(status, EventStatus::Scheduled | EventStatus::Unknown);
    let on = interval.is_some_and(|slot| {
        slot.start() <= now && now < slot.end().saturating_add(OVERTIME_SECONDS)
    });
    if unreported && on {
        EventStatus::Live
    } else {
        status
    }
}

/// Whether a game is being played now, by its [`shown_status`].
pub fn live_now(status: EventStatus, interval: Option<Interval>, now: i64) -> bool {
    shown_status(status, interval, now) == EventStatus::Live
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_core::live::Identity;
    use iptv_core::sports::EventKey;

    fn feed() -> Feed {
        Feed::default()
    }

    #[test]
    fn a_pinned_feed_beats_a_mapped_one_wherever_it_ranks() {
        let mapped = Feed {
            mapped: true,
            ..feed()
        };
        let pinned = Feed {
            pinned: true,
            preferred: true,
            ..feed()
        };
        assert_eq!(lead(&[mapped, pinned]), Some(1));
    }

    #[test]
    fn a_mapping_rule_leaves_the_hubs_order_over_a_teams_feed() {
        let mapped = Feed {
            mapped: true,
            ..feed()
        };
        let preferred = Feed {
            preferred: true,
            ..feed()
        };
        assert_eq!(lead(&[mapped, preferred]), Some(0));
        assert_eq!(lead(&[feed(), preferred]), Some(1));
    }

    #[test]
    fn with_nothing_saved_the_first_ranked_feed_leads() {
        assert_eq!(lead(&[feed(), feed()]), Some(0));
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
    fn a_game_is_live_by_its_status_or_until_overtime_while_unreported() {
        let slot = Interval::new(100, 200);
        for status in [EventStatus::Scheduled, EventStatus::Unknown] {
            assert!(!live_now(status, slot, 99));
            assert!(live_now(status, slot, 100));
            assert!(live_now(status, slot, 200 + OVERTIME_SECONDS - 1));
            assert!(!live_now(status, slot, 200 + OVERTIME_SECONDS));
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
