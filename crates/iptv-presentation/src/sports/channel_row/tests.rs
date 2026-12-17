use super::*;
use EventStatus::{Canceled, Final, Live, Postponed, Scheduled, Unknown};
use WatchStatus::{Confirmed, Possible, Restricted, Stale};

const NOW: i64 = 1_000;

#[test]
fn before_kickoff_needs_a_start_ahead_and_a_game_still_to_be_played() {
    for event in [Scheduled, Live, Unknown] {
        assert!(before_kickoff(event, Some(NOW + 1), NOW), "{event:?}");
        assert!(before_kickoff(event, Some(NOW), NOW), "{event:?}");
        assert!(!before_kickoff(event, Some(NOW - 1), NOW), "{event:?}");
        assert!(!before_kickoff(event, None, NOW), "{event:?}");
    }
    for event in [Canceled, Final, Postponed] {
        assert!(!before_kickoff(event, Some(NOW + 1), NOW), "{event:?}");
    }
}

fn listing(status: WatchStatus) -> Listing {
    Listing {
        status,
        in_schedule: true,
        confirms_now: false,
        on_air: false,
    }
}

#[test]
fn a_verified_row_plays_before_kickoff_or_while_it_confirms_the_game() {
    assert!(plays(listing(Confirmed), || true));
    assert!(!plays(listing(Confirmed), || false));
    let confirming = Listing {
        confirms_now: true,
        ..listing(Confirmed)
    };
    // Kickoff is not read for a channel that already confirms the game.
    assert!(plays(confirming, || unreachable!()));
}

#[test]
fn a_possible_row_plays_only_while_on_air_and_others_never() {
    assert!(!plays(listing(Possible), || unreachable!()));
    for status in [Possible, Stale, Restricted] {
        let on = Listing {
            on_air: true,
            ..listing(status)
        };
        assert_eq!(plays(on, || unreachable!()), status == Possible);
    }
    let elsewhere = Listing {
        in_schedule: false,
        confirms_now: true,
        ..listing(Confirmed)
    };
    assert!(!plays(elsewhere, || unreachable!()));
}

#[test]
fn a_row_offers_to_switch_only_off_the_guide_to_a_confirming_channel() {
    assert_eq!(offer(true, true, false), Offer::Watch);
    assert_eq!(offer(false, false, true), Offer::Switch);
    assert_eq!(offer(false, false, false), Offer::Info);
    assert_eq!(offer(false, true, true), Offer::Info);
}

#[test]
fn ok_tunes_the_channel_until_the_game_is_on_it() {
    let ok = |live, status, confirms, event, kickoff| {
        press(live, status, confirms, event, Some(kickoff), NOW)
    };
    assert_eq!(
        ok(true, Confirmed, true, Scheduled, NOW),
        Press::BeforeKickoff
    );
    assert_eq!(
        ok(true, Confirmed, false, Scheduled, NOW - 1),
        Press::ChannelOnly
    );
    assert_eq!(ok(true, Confirmed, true, Scheduled, NOW - 1), Press::Game);
    assert_eq!(ok(true, Confirmed, true, Canceled, NOW - 1), Press::Game);
    // A called-off game whose listed start has not come.
    for event in [Canceled, Final, Postponed] {
        assert_eq!(
            ok(true, Confirmed, true, event, NOW + 1),
            Press::BeforeKickoff
        );
    }
    // From kickoff, and for a channel without proof, the start is not asked.
    assert_eq!(ok(false, Confirmed, false, Scheduled, NOW + 1), Press::Game);
    assert_eq!(ok(false, Possible, false, Scheduled, NOW + 1), Press::Game);
    assert_eq!(
        ok(true, Possible, false, Scheduled, NOW + 1),
        Press::Possible
    );
    assert_eq!(
        press(true, Confirmed, true, Unknown, None, NOW),
        Press::Game
    );
}

#[test]
fn a_viewers_answer_is_asked_only_without_proof() {
    assert!(trusted(Confirmed, || unreachable!()));
    assert!(trusted(Possible, || true));
    assert!(!trusted(Possible, || false));
}
