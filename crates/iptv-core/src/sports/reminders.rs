//! Portable kickoff reminders. An alarm or its tap only identifies the fixture.

use super::{Event, EventKey, EventStatus};

/// A durable, non-reused identifier assigned when a reminder is created.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReminderKey(pub String);

/// User preference that survives app and notification service restarts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reminder {
    /// Identity of this particular preference.
    pub key: ReminderKey,
    /// Fixture selected by the user, independent of any current channel.
    pub event: EventKey,
    /// Seconds before kickoff at which to notify.
    pub lead_seconds: u32,
    /// Persisted preference revision, advanced by the owner on edits.
    pub revision: u64,
}

/// Signal delivery supported by the current host and permissions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Delivery {
    /// Keep the preference dormant until notifications can be delivered.
    #[default]
    Unavailable,
    /// Schedule only while the owning app session is running.
    Foreground,
    /// The host can also deliver in the background.
    Background,
}

/// Alarm tied to a specific preference and published kickoff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alarm {
    /// Stable alarm slot, matching the persisted reminder.
    pub key: ReminderKey,
    /// Game to show when the viewer opens the reminder.
    pub event: EventKey,
    /// Revision of the preference when the alarm was scheduled.
    pub revision: u64,
    /// UTC kickoff at the time the alarm was scheduled.
    pub kickoff: i64,
    /// UTC time to notify. A host can deliver immediately if this time passed.
    pub due_at: i64,
    /// Delivery mechanism available at scheduling time.
    pub delivery: Delivery,
}

impl Reminder {
    /// Derives an alarm from a currently expected kickoff and available delivery.
    pub fn alarm(&self, event: &Event, now: i64, delivery: Delivery) -> Option<Alarm> {
        let alarm = self.alarm_for(event, delivery)?;
        (now <= alarm.kickoff && event.status != EventStatus::Live).then_some(alarm)
    }

    fn alarm_for(&self, event: &Event, delivery: Delivery) -> Option<Alarm> {
        if self.event != event.key
            || delivery == Delivery::Unavailable
            || matches!(
                event.status,
                EventStatus::Canceled | EventStatus::Postponed | EventStatus::Final
            )
        {
            return None;
        }
        let kickoff = event.interval?.start();
        Some(Alarm {
            key: self.key.clone(),
            event: self.event.clone(),
            revision: self.revision,
            kickoff,
            due_at: kickoff.checked_sub(i64::from(self.lead_seconds))?,
            delivery,
        })
    }
}

impl Alarm {
    /// Checks that a due alarm still matches the preference, event and delivery mode.
    /// The owner records delivered alarms and excludes duplicates before dispatch.
    pub fn is_due(&self, current: &Reminder, event: &Event, now: i64, delivery: Delivery) -> bool {
        self.due_at <= now
            && event.interval.is_some_and(|interval| now < interval.end())
            && current.alarm_for(event, delivery).as_ref() == Some(self)
    }

    /// Resolves an existing notification tap to the latest details for the same game.
    /// An old kickoff can still find the game after a verified reschedule.
    pub fn tap<'a>(&self, current: &Reminder, event: &'a Event) -> Option<&'a Event> {
        (self.key == current.key
            && self.event == current.event
            && self.event == event.key
            && event.status != EventStatus::Canceled)
            .then_some(event)
    }
}

/// Difference for a notification host to apply idempotently.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AlarmChange {
    /// The stored schedule already matches the desired schedule.
    Unchanged,
    /// Remove this alarm slot.
    Cancel(ReminderKey),
    /// Add or replace the alarm with this slot identity.
    Upsert(Alarm),
    /// Retire one slot and schedule a different one.
    Replace {
        /// Obsolete alarm slot.
        previous: ReminderKey,
        /// Desired alarm under a new slot.
        next: Alarm,
    },
}

impl AlarmChange {
    /// Reconciles a published alarm with the currently desired one.
    pub fn between(previous: Option<&Alarm>, desired: Option<Alarm>) -> Self {
        match (previous, desired) {
            (None, None) => Self::Unchanged,
            (Some(previous), None) => Self::Cancel(previous.key.clone()),
            (Some(previous), Some(next)) if *previous == next => Self::Unchanged,
            (Some(previous), Some(next)) if previous.key != next.key => Self::Replace {
                previous: previous.key.clone(),
                next,
            },
            (_, Some(next)) => Self::Upsert(next),
        }
    }
}

#[cfg(test)]
mod tests;
