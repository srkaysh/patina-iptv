use super::*;
use crate::sports::{Interval, LeagueKey};

const KICKOFF: i64 = 1_800_003_600;

fn event(status: EventStatus) -> Event {
    Event {
        key: EventKey("generated-game".into()),
        league: LeagueKey("generated-league".into()),
        participants: Vec::new(),
        interval: Interval::new(KICKOFF, KICKOFF + 7_200),
        status,
        scores: None,
    }
}

fn reminder() -> Reminder {
    Reminder {
        key: ReminderKey("generated-reminder".into()),
        event: EventKey("generated-game".into()),
        lead_seconds: 600,
        revision: 1,
    }
}

#[test]
fn an_alarm_exists_for_every_status_but_called_off_or_final() {
    // Characterizes the status set in `alarm_for` before it moves to
    // `EventStatus` (logic plan wave 2).
    for (status, armed) in [
        (EventStatus::Scheduled, true),
        (EventStatus::Unknown, true),
        (EventStatus::Live, true),
        (EventStatus::Final, false),
        (EventStatus::Postponed, false),
        (EventStatus::Canceled, false),
    ] {
        assert_eq!(
            reminder()
                .alarm_for(&event(status), Delivery::Foreground)
                .is_some(),
            armed,
            "{status:?}"
        );
    }
    // No delivery, no alarm, whatever the status.
    assert!(
        reminder()
            .alarm_for(&event(EventStatus::Scheduled), Delivery::Unavailable)
            .is_none()
    );
}

#[test]
fn a_notification_tap_still_finds_a_postponed_game_but_not_a_canceled_one() {
    // The tap's own status test is Canceled only: it differs from the alarm's
    // set on purpose (a postponed game still has details to open).
    let alarm = reminder()
        .alarm_for(&event(EventStatus::Scheduled), Delivery::Foreground)
        .expect("a scheduled game arms");
    for (status, found) in [
        (EventStatus::Scheduled, true),
        (EventStatus::Postponed, true),
        (EventStatus::Final, true),
        (EventStatus::Canceled, false),
    ] {
        let game = event(status);
        assert_eq!(alarm.tap(&reminder(), &game).is_some(), found, "{status:?}");
    }
}
