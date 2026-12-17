//! Durable kickoff preferences and owner-bound foreground notification scheduling.
use super::{SportsOption, SportsSnapshot, roster_team_key};
use crate::inspection::{InspectionControl, InspectionError, InspectionResult};
use crate::{Error, Runtime, RuntimeEvent};
use iptv_core::sports::leagues::{self, ReminderPolicy};
use iptv_core::sports::{
    Event, EventKey, EventStatus, Interval, VenueRole, WatchStatus,
    identity::EventLinks,
    reminders::{Alarm, Delivery, Reminder, ReminderKey},
};
use iptv_import::CancelToken;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::rc::{Rc, Weak};
use std::task::Poll;
use std::time::Duration;

const LOOKUP_RETRY_DELAY: Duration = Duration::from_millis(250);
const MAX_LOOKUP_RETRIES: usize = 2;

#[derive(Default)]
pub(crate) struct State {
    active: RefCell<Option<ActivePlan>>,
    kickoffs: Rc<RefCell<BTreeMap<ReminderKey, ArmedKickoff>>>,
    shown_kickoffs: RefCell<BTreeSet<(i64, EventKey)>>,
}

/// The source and time of a reminder. Guide-only games use the airing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReminderTime {
    /// The official start from a current fixture.
    Kickoff(Interval),
    /// The start of a verified guide listing.
    Airing(Interval),
}

impl ReminderTime {
    /// The interval used to schedule and revalidate the alarm.
    pub fn interval(self) -> Interval {
        match self {
            Self::Kickoff(interval) | Self::Airing(interval) => interval,
        }
    }
}

/// Matchup and time source ready for an advance notification.
pub struct ReminderNotice {
    /// Spoiler-safe matchup facts.
    pub event: Event,
    /// Venue roles aligned with the event participants.
    pub roles: [VenueRole; 2],
    /// The verified time used for delivery.
    pub time: ReminderTime,
}

/// A saved notification's qualified snapshot waiting for the final preference read.
pub struct SavedReminderTap<'a> {
    owner: &'a Runtime,
    key: ReminderKey,
    event: EventKey,
    snapshot: SportsSnapshot,
}

impl SavedReminderTap<'_> {
    /// Confirms that the same reminder still identifies the original event.
    ///
    /// Callers can check their own lifetime before starting this ordered read.
    pub async fn finish(self) -> InspectionResult<Option<(SportsSnapshot, EventKey)>> {
        let current = self
            .owner
            .list_sports_reminders()
            .await
            .map_err(|_| InspectionError::Storage)?;
        Ok(current
            .iter()
            .any(|reminder| reminder.key == self.key && reminder.event == self.event)
            .then_some((self.snapshot, self.event)))
    }
}

/// The verified matchup and airing for a saved kickoff reminder.
pub struct Kickoff {
    /// The preference that owns the notice.
    pub key: ReminderKey,
    /// The fixture facts from the kickoff lookup.
    pub event: Event,
    /// Venue roles for the fixture's displayed teams.
    pub roles: [VenueRole; 2],
    /// Whether the notification marks the official kickoff or the guide airing.
    pub time: ReminderTime,
    /// The current verified channel choice.
    pub choice: SportsOption,
}

struct ActivePlan {
    cancel: CancelToken,
    window: Interval,
    events: Vec<(EventKey, Interval)>,
    unscheduled: BTreeSet<EventKey>,
    redirects: Vec<(EventKey, EventKey)>,
}

struct ArmedKickoff {
    alarm: Alarm,
    cancel: CancelToken,
}

impl State {
    pub(crate) fn retire(&self) {
        self.retire_advance();
        for wake in self.kickoffs.take().into_values() {
            wake.cancel.cancel();
        }
    }

    fn retire_advance(&self) {
        let old = self.active.borrow_mut().take();
        if let Some(old) = old {
            old.cancel.cancel();
        }
    }

    fn retire_failed(&self, failed: &CancelToken) {
        // Replacing or retiring an active plan always cancels its token.
        // Failure of an older preference read cannot retire its successor.
        if !failed.is_canceled() {
            self.retire_advance();
        }
    }

    fn publish(
        &self,
        window: Interval,
        events: &[Event],
        unscheduled: &BTreeSet<EventKey>,
        links: &EventLinks,
    ) -> Option<CancelToken> {
        let mut schedule: Vec<_> = events
            .iter()
            .filter_map(|event| event.interval.map(|interval| (event.key.clone(), interval)))
            .collect();
        schedule.sort_unstable();
        let redirects: Vec<_> = links
            .projection_redirects()
            .map(|(original, canonical)| (original.clone(), canonical.clone()))
            .collect();
        let mut active = self.active.borrow_mut();
        if active.as_ref().is_some_and(|plan| {
            plan.window == window
                && plan.events == schedule
                && plan.unscheduled == *unscheduled
                && plan.redirects == redirects
        }) {
            return None;
        }
        let cancel = CancelToken::new();
        let old = active.replace(ActivePlan {
            cancel: cancel.clone(),
            window,
            events: schedule,
            unscheduled: unscheduled.clone(),
            redirects,
        });
        drop(active);
        if let Some(old) = old {
            old.cancel.cancel();
        }
        Some(cancel)
    }

    fn arm_kickoff(&self, alarm: &Alarm) -> Option<CancelToken> {
        let mut kickoffs = self.kickoffs.borrow_mut();
        if kickoffs
            .get(&alarm.key)
            .is_some_and(|wake| &wake.alarm == alarm)
        {
            return None;
        }
        let cancel = CancelToken::new();
        let previous = kickoffs.insert(
            alarm.key.clone(),
            ArmedKickoff {
                alarm: alarm.clone(),
                cancel: cancel.clone(),
            },
        );
        drop(kickoffs);
        if let Some(previous) = previous {
            previous.cancel.cancel();
        }
        Some(cancel)
    }

    fn retire_kickoff(&self, key: &ReminderKey) {
        let previous = self.kickoffs.borrow_mut().remove(key);
        if let Some(previous) = previous {
            previous.cancel.cancel();
        }
    }

    fn claim_kickoff(&self, alarm: &Alarm, window: Interval, links: &EventLinks) -> bool {
        let event = links.game_of(&alarm.event);
        let mut shown = self.shown_kickoffs.borrow_mut();
        shown.retain(|(kickoff, _)| *kickoff >= window.start());
        if shown.iter().any(|(kickoff, previous)| {
            *kickoff == alarm.kickoff && links.game_of(previous) == event
        }) {
            return false;
        }
        shown.insert((alarm.kickoff, event.clone()))
    }
}

impl Runtime {
    /// Host delivery support for this owner. Durable settings survive a dormant host.
    pub fn sports_reminder_delivery(&self) -> Delivery {
        let services = self.services();
        if self.has_tasks()
            && services.is_current()
            && services.ports().sports_reminder_delivery != Delivery::Unavailable
        {
            // This scheduler belongs to the running owner. An OS alarm
            // adapter can provide its own background handoff in the future.
            Delivery::Foreground
        } else {
            Delivery::Unavailable
        }
    }

    /// Lists the profile's saved reminder preferences, including dormant ones.
    pub fn list_sports_reminders(
        &self,
    ) -> impl Future<Output = Result<Vec<Reminder>, Error>> + use<> {
        let stored = self.services().call(|store| store.sports_reminders());
        async move { Ok(stored.await?) }
    }

    /// Creates or edits one fixture preference. Reconcile the visible schedule after the write.
    pub fn upsert_sports_reminder(
        &self,
        event: EventKey,
        lead_seconds: u32,
        game: Interval,
        now: i64,
    ) -> impl Future<Output = Result<Reminder, Error>> + use<> {
        let services = self.services();
        let mut bytes = [0u8; 16];
        let key = (services.ports().entropy)(&mut bytes)
            .map(|()| ReminderKey(bytes.iter().map(|byte| format!("{byte:02x}")).collect()))
            .map_err(|_| Error::unavailable("could not assign Sports reminder identity"));
        self.sports_state().reminders.retire_advance();
        let pending = key.map(|key| {
            services.call(move |store| {
                store.upsert_sports_reminder(&key, &event, lead_seconds, game, now)
            })
        });
        async move { Ok(pending?.await?) }
    }

    /// Cancels the saved preference and invalidates alarms waiting on the owning timer.
    pub fn cancel_sports_reminder(
        &self,
        key: ReminderKey,
    ) -> impl Future<Output = Result<(), Error>> + use<> {
        self.cancel_sports_reminders(vec![key])
    }

    /// Cancels all saved preferences currently published as the same game.
    pub fn cancel_sports_reminders(
        &self,
        keys: Vec<ReminderKey>,
    ) -> impl Future<Output = Result<(), Error>> + use<> {
        let reminders = &self.sports_state().reminders;
        reminders.retire_advance();
        let kickoffs = Rc::clone(&reminders.kickoffs);
        let cancel: Vec<_> = {
            let armed = kickoffs.borrow();
            keys.iter()
                .filter_map(|key| armed.get(key).map(|wake| wake.cancel.clone()))
                .collect()
        };
        let saved_keys = keys.clone();
        let write = self.services().call(move |store| {
            store.cancel_sports_reminders(&saved_keys)?;
            for cancel in cancel {
                cancel.cancel();
            }
            Ok(())
        });
        async move {
            write.await?;
            let mut armed = kickoffs.borrow_mut();
            for key in keys {
                if let Some(wake) = armed.remove(&key) {
                    wake.cancel.cancel();
                }
            }
            Ok(())
        }
    }

    /// Retires the running foreground timer when the host is backgrounded or closed.
    pub fn quiesce_sports_reminders(&self) {
        self.sports_state().reminders.retire();
    }

    /// Reconciles foreground alarms against an accepted Sports publication.
    /// Only a current event observation can schedule an alarm, and the runtime
    /// privately re-reads its exact window and preference at the wake.
    pub fn schedule_sports_reminders(self: &Rc<Self>, snapshot: &SportsSnapshot, now: i64) {
        if snapshot.guide_read_failed() {
            // A fixture-only update cannot replace the last verified alarm plan.
            return;
        }
        let delivery = self.sports_reminder_delivery();
        let (Some(window), Delivery::Foreground) = (snapshot.window, delivery) else {
            self.sports_state().reminders.retire();
            return;
        };
        let available = snapshot.reminder_event_keys();
        let current: Vec<_> = snapshot
            .events
            .iter()
            .filter(|event| available.contains(&event.key))
            .map(|event| snapshot.reminder_event(event, now).into_owned())
            .filter(|event| event.status.offers_reminder())
            .collect();
        let unscheduled: BTreeSet<_> = snapshot
            .events
            .iter()
            .filter(|event| {
                ReminderPolicy::for_league(&event.league.0).cancel_when_time_unknown
                    && snapshot.fresh_fixture_event_keys().contains(&event.key)
                    && (event.interval.is_none() || event.status.is_called_off())
            })
            .map(|event| event.key.clone())
            .collect();
        let Some(cancel) =
            self.sports_state()
                .reminders
                .publish(window, &current, &unscheduled, &snapshot.links)
        else {
            return;
        };
        // A passive alarm can use the last observed fixture at its persisted
        // kickoff. Only current evidence above may change the stored kickoff.
        let retained: Vec<_> = snapshot
            .events
            .iter()
            .filter(|event| !available.contains(&event.key))
            .filter(|event| snapshot.passive_fixture_time(event).is_some())
            .cloned()
            .collect();
        let links = snapshot.links.clone();
        let owner = Rc::downgrade(self);
        let services = self.services();
        let started = crate::time::Instant::now();
        self.spawn(async move {
            let by_event: BTreeMap<_, _> = current
                .iter()
                .map(|event| (event.key.clone(), event.interval))
                .collect();
            let lookup_links = links.clone();
            let publication = cancel.clone();
            let schedule = services.call(move |store| {
                if publication.is_canceled() {
                    return Ok((Vec::new(), Vec::new()));
                }
                let preferences = store.reconcile_projected_sports_reminders(now, |key| {
                    let visible = lookup_links.game_of(key);
                    let game = by_event.get(visible).copied().flatten()?;
                    let projected = (visible != key
                        && lookup_links.canonical(key) != Some(visible))
                    .then(|| visible.clone());
                    Some((game, projected))
                })?;
                let (canceled, preferences): (Vec<_>, Vec<_>) =
                    preferences.into_iter().partition(|reminder| {
                        unscheduled.contains(lookup_links.game_of(&reminder.event))
                    });
                if !canceled.is_empty() {
                    let keys: Vec<_> = canceled
                        .iter()
                        .map(|reminder| reminder.key.clone())
                        .collect();
                    store.cancel_sports_reminders(&keys)?;
                }
                Ok((preferences, canceled))
            });
            let Ok((preferences, canceled)) = schedule.await else {
                if let Some(active) = owner.upgrade() {
                    active.sports_state().reminders.retire_failed(&cancel);
                }
                return;
            };
            let Some(active) = owner.upgrade() else {
                return;
            };
            if !canceled.is_empty() {
                for reminder in &canceled {
                    active
                        .sports_state()
                        .reminders
                        .retire_kickoff(&reminder.key);
                }
                active.emit(RuntimeEvent::SportsRemindersUnscheduled(canceled));
            }
            if cancel.is_canceled() {
                return;
            }
            let by_event: BTreeMap<_, _> = current
                .iter()
                .chain(&retained)
                .map(|event| (&event.key, event))
                .collect();
            let mut alarms: Vec<_> = preferences
                .iter()
                .filter_map(|reminder| {
                    let key = links.game_of(&reminder.event);
                    let event = *by_event.get(key)?;
                    reminder.alarm(&as_original(event, &reminder.event), now, delivery)
                })
                .collect();
            // A saved game's kickoff stays armed through guide publications
            // and unrelated edits, including while its wake is being checked.
            for alarm in &alarms {
                start_kickoff(&active, alarm, window, now, started);
            }
            drop(active);
            alarms.sort_unstable_by(|a, b| (a.due_at, &a.key).cmp(&(b.due_at, &b.key)));
            run_alarms(owner, cancel, Stage::Advance, alarms, window, now, started).await;
        });
    }

    /// Qualifies a saved notification key against the current Sports snapshot.
    ///
    /// A saved notification can be opened independently of its delivery time.
    /// The final preference read must still confirm the captured original event.
    pub async fn prepare_saved_sports_reminder_tap(
        &self,
        key: ReminderKey,
        window: Interval,
        now: i64,
        control: InspectionControl,
    ) -> InspectionResult<Option<SavedReminderTap<'_>>> {
        let preferences = self
            .list_sports_reminders()
            .await
            .map_err(|_| InspectionError::Storage)?;
        let Some(saved) = preferences.into_iter().find(|item| item.key == key) else {
            return Ok(None);
        };
        let snapshot = self.query_sports(window, now, control).await?;
        let current = snapshot.links.game_of(&saved.event);
        let available = snapshot.reminder_event_keys().contains(current)
            && snapshot
                .events
                .iter()
                .any(|event| &event.key == current && event.status != EventStatus::Canceled);
        Ok(available.then_some(SavedReminderTap {
            owner: self,
            key,
            event: saved.event,
            snapshot,
        }))
    }

    /// Resolves a tapped notification to current event details. A tap never tunes.
    pub fn resolve_sports_reminder_tap(
        &self,
        alarm: Alarm,
        window: Interval,
        now: i64,
        control: InspectionControl,
    ) -> impl Future<Output = InspectionResult<Option<Event>>> + use<> {
        let resolved = self.reminder_snapshot(alarm.key.clone(), window, now, control);
        async move {
            let Some((snapshot, saved)) = resolved.await? else {
                return Ok(None);
            };
            let key = snapshot.links.game_of(&alarm.event);
            let event = snapshot.events.into_iter().find(|event| &event.key == key);
            Ok(event.filter(|event| {
                alarm
                    .tap(&saved, &as_original(event, &alarm.event))
                    .is_some()
            }))
        }
    }

    /// Rereads a claimed reminder's matchup and verified time source for delivery.
    pub fn resolve_sports_reminder_notice(
        &self,
        alarm: Alarm,
        window: Interval,
        now: i64,
        control: InspectionControl,
    ) -> impl Future<Output = InspectionResult<Option<ReminderNotice>>> + use<> {
        // Keep the timer's request envelope across midnight. The date in the
        // display window can change before the next fixture fetch.
        let window = self
            .sports_state()
            .reminders
            .active
            .borrow()
            .as_ref()
            .map_or(window, |plan| plan.window);
        let resolved = self.reminder_snapshot(alarm.key.clone(), window, now, control);
        let services = self.services();
        let delivery = self.sports_reminder_delivery();
        async move {
            let Some((snapshot, saved)) = resolved.await? else {
                return Ok(None);
            };
            let Some((current, time)) = alarm_observation(&snapshot, &alarm, Stage::Advance) else {
                return Ok(None);
            };
            let game = time.interval();
            let event = snapshot.reminder_event(current, now);
            let original = as_original(&event, &alarm.event);
            if game.start() == alarm.kickoff {
                if !alarm.is_due(&saved, &original, now, delivery) {
                    return Ok(None);
                }
            } else {
                if saved.revision != alarm.revision
                    || alarm.tap(&saved, &original).is_none()
                    || now >= game.end()
                    || current.key == alarm.event
                    || snapshot.links.canonical(&alarm.event) == Some(&current.key)
                {
                    return Ok(None);
                }
                let survivor = current.key.clone();
                let allowed = services
                    .call(move |store| {
                        store.sports_reminder_notice_matches_projection(
                            &alarm,
                            &survivor,
                            game.start(),
                        )
                    })
                    .await
                    .map_err(|_| InspectionError::Storage)?;
                if !services.is_current() {
                    return Err(InspectionError::OwnerClosed);
                }
                if !allowed {
                    return Ok(None);
                }
            }
            let roles = snapshot
                .venue_roles(&current.key)
                .try_into()
                .unwrap_or_default();
            Ok(Some(ReminderNotice {
                event: event.into_owned(),
                roles,
                time,
            }))
        }
    }

    fn reminder_snapshot(
        &self,
        key: ReminderKey,
        window: Interval,
        now: i64,
        control: InspectionControl,
    ) -> impl Future<Output = InspectionResult<Option<(SportsSnapshot, Reminder)>>> + use<> {
        let services = self.services();
        let event = self.query_sports(window, now, control);
        async move {
            let snapshot = event.await?;
            let saved = services
                .call(move |store| store.sports_reminder(&key))
                .await;
            if !services.is_current() {
                return Err(InspectionError::OwnerClosed);
            }
            Ok(saved
                .map_err(|_| InspectionError::Storage)?
                .map(|saved| (snapshot, saved)))
        }
    }
}

impl SportsSnapshot {
    /// The current official kickoff, or the guide airing when only that is known.
    pub fn reminder_time(&self, event: &Event) -> Option<ReminderTime> {
        if let Some((interval, _)) = self.reminder_fixtures.get(&event.key) {
            Some(ReminderTime::Kickoff(*interval))
        } else {
            event.interval.map(ReminderTime::Airing)
        }
    }

    fn reminder_event<'a>(&self, event: &'a Event, now: i64) -> Cow<'a, Event> {
        let Some((interval, status)) = self.reminder_fixtures.get(&event.key) else {
            return Cow::Borrowed(event);
        };
        let mut event = event.clone();
        event.interval = Some(*interval);
        event.status = if *status == EventStatus::Live && now < interval.start() {
            EventStatus::Scheduled
        } else {
            *status
        };
        Cow::Owned(event)
    }

    fn passive_fixture_time(&self, event: &Event) -> Option<ReminderTime> {
        let time = ReminderTime::Kickoff(event.interval?);
        let policy = ReminderPolicy::for_league(&event.league.0);
        (policy.advance_notice == leagues::ReminderNotice::PassiveToast
            && self.fixture_event_keys().contains(&event.key))
        .then_some(time)
    }

    /// Events with guide or fixture authority sufficient for a kickoff reminder.
    pub fn reminder_event_keys(&self) -> BTreeSet<&EventKey> {
        let mut keys: BTreeSet<_> = self
            .options
            .iter()
            .filter_map(|choice| {
                (choice.option.status == WatchStatus::Confirmed).then_some(&choice.option.event)
            })
            .collect();
        keys.extend(self.events.iter().filter_map(|event| {
            let game = event.interval?;
            let certified = self.fixture_event_keys().contains(&event.key)
                && self
                    .complete_fixture_windows()
                    .get(&event.league)
                    .is_some_and(|covered| covered.contains(game.start()));
            // A saved participant's league is warmed on the next launch.
            let fresh_for_saved_team = ReminderPolicy::for_league(&event.league.0)
                .allow_fresh_fixture
                && self.fresh_fixture_event_keys().contains(&event.key)
                && event.participants.iter().any(|team| {
                    let key = roster_team_key(&event.league, team);
                    self.follows
                        .teams
                        .contains(key.as_ref().unwrap_or(&team.key))
                });
            (certified || fresh_for_saved_team).then_some(&event.key)
        }));
        keys
    }
}

fn alarm_observation<'a>(
    snapshot: &'a SportsSnapshot,
    alarm: &Alarm,
    stage: Stage,
) -> Option<(&'a Event, ReminderTime)> {
    let key = snapshot.links.game_of(&alarm.event);
    let event = snapshot.events.iter().find(|event| &event.key == key)?;
    if stage == Stage::Advance
        && !snapshot.reminder_fixtures.contains_key(key)
        && let Some(time) = snapshot.passive_fixture_time(event)
        && time.interval().start() == alarm.kickoff
    {
        return Some((event, time));
    }
    snapshot
        .reminder_event_keys()
        .contains(key)
        .then(|| snapshot.reminder_time(event).map(|time| (event, time)))
        .flatten()
}

// Portable alarms verify the original durable key. The current projection
// supplies current event facts without rewriting the preference or receipt.
fn as_original<'a>(event: &'a Event, original: &EventKey) -> Cow<'a, Event> {
    if event.key == *original {
        Cow::Borrowed(event)
    } else {
        let mut event = event.clone();
        event.key = original.clone();
        Cow::Owned(event)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Advance,
    Kickoff,
}

fn start_kickoff(
    active: &Rc<Runtime>,
    alarm: &Alarm,
    window: Interval,
    now: i64,
    started: crate::time::Instant,
) {
    let Some(cancel) = active.sports_state().reminders.arm_kickoff(alarm) else {
        return;
    };
    let owner = Rc::downgrade(active);
    let key = alarm.key.clone();
    let alarm = alarm.clone();
    active.spawn(async move {
        run_alarms(
            owner.clone(),
            cancel.clone(),
            Stage::Kickoff,
            vec![alarm],
            window,
            now,
            started,
        )
        .await;
        if !cancel.is_canceled()
            && let Some(active) = owner.upgrade()
        {
            active.sports_state().reminders.retire_kickoff(&key);
        }
    });
}

async fn run_alarms(
    owner: Weak<Runtime>,
    cancel: CancelToken,
    stage: Stage,
    alarms: Vec<Alarm>,
    window: Interval,
    mut now: i64,
    started: crate::time::Instant,
) {
    let initial = now;
    let elapsed_now = || {
        let elapsed = i64::try_from(
            crate::time::Instant::now()
                .duration_since(started)
                .as_secs(),
        )
        .unwrap_or(i64::MAX);
        initial.saturating_add(elapsed)
    };
    for alarm in alarms {
        let at = match stage {
            Stage::Advance => alarm.due_at,
            Stage::Kickoff => alarm.kickoff,
        };
        let Some(active) = owner.upgrade().filter(|active| {
            !cancel.is_canceled() && active.sports_reminder_delivery() == alarm.delivery
        }) else {
            return;
        };
        now = now.max(elapsed_now());
        let seconds = at.saturating_sub(now).max(0) as u64;
        let delay = (seconds > 0).then(|| active.delay(Duration::from_secs(seconds)));
        drop(active);
        #[cfg(feature = "test-support")]
        if stage == Stage::Advance && delay.is_some() {
            crate::boundary_delay::wait_for_hold("sports_reminder", "armed").await;
        }
        if let Some(delay) = delay
            && !wait(&cancel, delay).await
        {
            return;
        }
        let lookup = retry_lookup(
            async || {
                let Some(active) = owner.upgrade().filter(|_| !cancel.is_canceled()) else {
                    return Err(InspectionError::Canceled);
                };
                let read = active.query_sports(
                    window,
                    at.max(elapsed_now()),
                    InspectionControl {
                        cancel: cancel.clone(),
                        ..InspectionControl::default()
                    },
                );
                drop(active);
                let snapshot = read.await?;
                if alarm_observation(&snapshot, &alarm, stage).is_none()
                    && let Some(error) = snapshot.guide_read_error
                {
                    return Err(error);
                }
                Ok(snapshot)
            },
            async || {
                let Some(active) = owner.upgrade() else {
                    return false;
                };
                let delay = active.delay(LOOKUP_RETRY_DELAY);
                drop(active);
                wait(&cancel, delay).await
            },
        )
        .await;
        now = at.max(elapsed_now());
        let Some(snapshot) = lookup else {
            continue;
        };
        let Some((current, time)) = alarm_observation(&snapshot, &alarm, stage) else {
            continue;
        };
        let Some(active) = owner.upgrade().filter(|_| !cancel.is_canceled()) else {
            return;
        };
        let choice = (now >= alarm.kickoff
            && ReminderPolicy::for_league(&current.league.0).offer_watch_at_kickoff)
            .then(|| {
                snapshot.options.iter().find(|choice| {
                    choice.option.confirms_live(&current.key, now)
                        && active.sports_option_in_current_schedule(choice)
                })
            })
            .flatten()
            .cloned();
        if stage == Stage::Kickoff && choice.is_none() {
            continue;
        }
        let delivery = active.sports_reminder_delivery();
        let services = active.services();
        let pending = alarm.clone();
        let timed = snapshot.reminder_event(current, now);
        let original = as_original(&timed, &alarm.event).into_owned();
        let event = current.key.clone();
        let mut aliases = Vec::new();
        if stage == Stage::Advance {
            let mut consolidated = false;
            for alias in snapshot.links.aliases_of(&event) {
                aliases.push(alias.clone());
                consolidated |= snapshot.links.canonical(alias) != Some(&event);
            }
            if !consolidated {
                aliases.clear();
            }
        }
        let accepting = cancel.clone();
        let claim = services.call(move |store| {
            if accepting.is_canceled() {
                return Ok(false);
            }
            let Some(saved) = store.sports_reminder_at_kickoff(&pending.key, pending.kickoff)?
            else {
                return Ok(false);
            };
            if !pending.is_due(&saved, &original, now, delivery) {
                return Ok(false);
            }
            match stage {
                Stage::Advance => store.claim_projected_sports_alarm(&pending, &event, &aliases),
                Stage::Kickoff => Ok(true),
            }
        });
        drop(active);
        if !matches!(claim.await, Ok(true)) {
            continue;
        }
        if stage == Stage::Advance && cancel.is_canceled() {
            // A replacement plan can find this receipt before the old plan
            // receives its write result. Deliver it if the preference still
            // exists and the owner is still scheduling reminders.
            let key = alarm.key.clone();
            let saved = services
                .call(move |store| store.sports_reminder(&key))
                .await;
            if matches!(saved, Ok(Some(saved)) if saved.revision == alarm.revision && saved.event == alarm.event)
                && let Some(active) = owner.upgrade()
                && active.sports_state().reminders.active.borrow().is_some()
                && services.is_current()
                && active.sports_reminder_delivery() == delivery
            {
                active.emit(RuntimeEvent::SportsReminderDue(alarm));
            }
            continue;
        }
        if !cancel.is_canceled()
            && let Some(active) = owner.upgrade()
            && services.is_current()
            && active.sports_reminder_delivery() == delivery
        {
            if let Some(choice) =
                choice.filter(|choice| active.sports_option_in_current_schedule(choice))
            {
                if active
                    .sports_state()
                    .reminders
                    .claim_kickoff(&alarm, window, &snapshot.links)
                {
                    active.emit(RuntimeEvent::SportsReminderKickoff(Box::new(Kickoff {
                        key: alarm.key.clone(),
                        event: timed.into_owned(),
                        roles: snapshot
                            .venue_roles(&current.key)
                            .try_into()
                            .unwrap_or_default(),
                        time,
                        choice,
                    })));
                }
            } else if stage == Stage::Advance {
                active.emit(RuntimeEvent::SportsReminderDue(alarm));
            }
        }
    }
}

async fn retry_lookup<T>(
    mut lookup: impl AsyncFnMut() -> InspectionResult<T>,
    mut backoff: impl AsyncFnMut() -> bool,
) -> Option<T> {
    for _ in 0..MAX_LOOKUP_RETRIES {
        match lookup().await {
            Ok(value) => return Some(value),
            Err(InspectionError::Busy | InspectionError::Deadline) => {
                if !backoff().await {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
    lookup().await.ok()
}

async fn wait(cancel: &CancelToken, delay: impl Future<Output = ()>) -> bool {
    let mut canceled = pin!(cancel.canceled());
    let mut delay = pin!(delay);
    poll_fn(|cx| {
        if canceled.as_mut().poll(cx).is_ready() {
            Poll::Ready(false)
        } else {
            delay.as_mut().poll(cx).map(|()| true)
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::task::{Context, Waker};

    #[test]
    fn partial_fixture_reminders_require_a_saved_participant() {
        use iptv_core::sports::{LeagueKey, Team, TeamKey};

        let league = LeagueKey("premier-league".into());
        let team = |id: &str, name: &str| Team {
            key: TeamKey::fixture("espn", "soccer", &league.0, id),
            name: name.into(),
            initials: String::new(),
            short_name: None,
        };
        let home = team("991001", "Thornwick United");
        let away = team("991002", "Calderby Rovers");
        let unrelated = team("991003", "Eastmere Athletic");
        let key = EventKey("generated-partial-fixture".into());
        let kickoff = Interval::new(3_600, 10_800).unwrap();
        let mut snapshot = SportsSnapshot {
            events: vec![Event {
                key: key.clone(),
                league: league.clone(),
                participants: vec![home, away.clone()],
                interval: Some(kickoff),
                status: EventStatus::Scheduled,
                scores: None,
            }],
            fixture_events: [key.clone()].into(),
            fresh_fixture_events: [key.clone()].into(),
            fixture_coverage: crate::sports::fixtures::FixtureCoverage::Partial,
            ..Default::default()
        };

        assert!(!snapshot.reminder_event_keys().contains(&key));
        snapshot.follows.leagues.insert(league.clone());
        snapshot.follows.teams.insert(unrelated.key);
        assert!(!snapshot.reminder_event_keys().contains(&key));

        snapshot.follows.teams.insert(away.key.clone());
        assert!(snapshot.reminder_event_keys().contains(&key));
        snapshot.follows.teams.remove(&away.key);
        assert!(!snapshot.reminder_event_keys().contains(&key));

        snapshot.complete_fixture_windows.insert(league, kickoff);
        assert!(snapshot.reminder_event_keys().contains(&key));
    }

    #[test]
    #[cfg(feature = "native")]
    fn the_alarm_plan_drops_finished_or_called_off_games_and_unschedules_called_off_ones() {
        // Characterizes the two status tests in `schedule_sports_reminders`
        // (the plan's events: Canceled, Postponed and Final are dropped; the
        // unscheduled set: Canceled and Postponed) before the status sets move
        // to iptv-core (logic plan wave 2).
        use crate::{Ports, model::DatabaseKey};
        use iptv_core::sports::LeagueKey;

        let league = LeagueKey("premier-league".into());
        let kickoff = Interval::new(3_600, 10_800).unwrap();
        for (status, in_plan, unscheduled) in [
            (EventStatus::Scheduled, true, false),
            (EventStatus::Live, true, false),
            (EventStatus::Unknown, true, false),
            (EventStatus::Final, false, false),
            (EventStatus::Postponed, false, true),
            (EventStatus::Canceled, false, true),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let mut ports = Ports::new(directory.path().into(), |_| {
                Ok(DatabaseKey::from_bytes([0x69; 32]))
            });
            ports.sports_reminder_delivery = Delivery::Foreground;
            let runtime = Rc::new(Runtime::new(ports));
            // The plan is read before any task runs: drop them unrun.
            runtime.bind_tasks(|_task| {}, |_| Box::pin(std::future::ready(())));
            runtime.start_services();
            let key = EventKey("generated-called-off-fixture".into());
            let mut snapshot = SportsSnapshot {
                window: Some(kickoff),
                events: vec![Event {
                    key: key.clone(),
                    league: league.clone(),
                    participants: Vec::new(),
                    interval: Some(kickoff),
                    status,
                    scores: None,
                }],
                fixture_events: [key.clone()].into(),
                fresh_fixture_events: [key.clone()].into(),
                ..Default::default()
            };
            snapshot
                .complete_fixture_windows
                .insert(league.clone(), kickoff);

            runtime.schedule_sports_reminders(&snapshot, 1_000);

            {
                let plan = runtime.sports_state().reminders.active.borrow();
                let plan = plan.as_ref().expect("a published window makes a plan");
                assert_eq!(
                    plan.events.iter().any(|(event, _)| event == &key),
                    in_plan,
                    "{status:?}: in the plan"
                );
                assert_eq!(
                    plan.unscheduled.contains(&key),
                    unscheduled,
                    "{status:?}: unscheduled"
                );
            }
            assert!(runtime.drain_services(), "{status:?}: services drain");
        }
    }

    #[test]
    #[cfg(feature = "native")]
    fn fixture_only_publication_keeps_the_verified_alarm_plan() {
        use crate::{Ports, model::DatabaseKey};

        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(Runtime::new(Ports::new(directory.path().into(), |_| {
            Ok(DatabaseKey::from_bytes([0x68; 32]))
        })));
        let window = Interval::new(0, 20).unwrap();
        let verified = runtime
            .sports_state()
            .reminders
            .publish(window, &[], &BTreeSet::new(), &EventLinks::default())
            .unwrap();
        let degraded = SportsSnapshot {
            window: Some(window),
            guide_read_error: Some(InspectionError::Deadline),
            ..Default::default()
        };

        runtime.schedule_sports_reminders(&degraded, 1);
        assert!(!verified.is_canceled());
    }

    /// A merged game shows its kickoff notice once: the second listing's alarm
    /// at the same kickoff is refused, another kickoff or another game is not.
    /// Pure in-memory state, no clock or task (docs/test-stability.md: none
    /// of the categories apply). Pins `claim_kickoff`, whose game lookup no
    /// other test reached.
    #[test]
    fn a_merged_game_shows_its_kickoff_notice_once() {
        use iptv_core::sports::reminders::ReminderKey;

        let state = State::default();
        let canonical = EventKey("generated-game-canonical".into());
        let alias = EventKey("generated-game-alias".into());
        let other = EventKey("generated-game-other".into());
        let links =
            EventLinks::default().with_projection([(alias.clone(), canonical.clone())].into());
        let window = Interval::new(0, 20_000).unwrap();
        let alarm = |key: &str, event: &EventKey, kickoff: i64| Alarm {
            key: ReminderKey(key.into()),
            event: event.clone(),
            revision: 1,
            kickoff,
            due_at: kickoff - 600,
            delivery: Delivery::Foreground,
        };
        assert!(state.claim_kickoff(&alarm("one", &alias, 1_000), window, &links));
        assert!(
            !state.claim_kickoff(&alarm("two", &canonical, 1_000), window, &links),
            "the other listing of the same game at the same kickoff"
        );
        assert!(
            state.claim_kickoff(&alarm("two", &canonical, 5_000), window, &links),
            "a later kickoff of the game"
        );
        // The same, the other way round: the game's own listing first.
        let state = State::default();
        assert!(state.claim_kickoff(&alarm("one", &canonical, 1_000), window, &links));
        assert!(
            !state.claim_kickoff(&alarm("two", &alias, 1_000), window, &links),
            "the alias listing after the game's own"
        );
        assert!(
            state.claim_kickoff(&alarm("three", &other, 1_000), window, &links),
            "another game at the same kickoff"
        );
    }

    #[test]
    fn a_failed_preference_read_releases_only_the_plan_that_started_it() {
        let state = State::default();
        let links = EventLinks::default();
        let first_window = Interval::new(0, 20).unwrap();
        let second_window = Interval::new(1, 21).unwrap();
        let first = state
            .publish(first_window, &[], &BTreeSet::new(), &links)
            .unwrap();
        let second = state
            .publish(second_window, &[], &BTreeSet::new(), &links)
            .unwrap();

        state.retire_failed(&first);
        assert!(!second.is_canceled());
        assert!(
            state
                .publish(second_window, &[], &BTreeSet::new(), &links)
                .is_none()
        );

        state.retire_failed(&second);
        assert!(second.is_canceled());
        assert!(
            state
                .publish(second_window, &[], &BTreeSet::new(), &links)
                .is_some()
        );
    }

    #[test]
    fn due_lookup_retries_only_transient_errors_while_the_owner_is_current() {
        fn check(
            results: impl IntoIterator<Item = InspectionResult<u8>>,
            current: bool,
            expected: Option<u8>,
            expected_delays: usize,
        ) {
            let mut results = results.into_iter();
            let delays = Cell::new(0);
            let retry = retry_lookup(
                async || results.next().expect("lookup exceeded its retry budget"),
                async || {
                    delays.set(delays.get() + 1);
                    current
                },
            );
            assert_eq!(
                pin!(retry).poll(&mut Context::from_waker(Waker::noop())),
                Poll::Ready(expected)
            );
            assert_eq!(delays.get(), expected_delays);
            assert!(results.next().is_none(), "one lookup was skipped");
        }

        check(
            [
                Err(InspectionError::Busy),
                Err(InspectionError::Deadline),
                Ok(7),
            ],
            true,
            Some(7),
            2,
        );
        check([Err(InspectionError::OwnerClosed)], true, None, 0);
        check([Err(InspectionError::Busy)], false, None, 1);
        check(
            std::array::from_fn::<_, 3, _>(|_| Err(InspectionError::Busy)),
            true,
            None,
            2,
        );
    }
}
