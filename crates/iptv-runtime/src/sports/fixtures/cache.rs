//! Owner-local fixture cache, cancellation and one fetch per scope.
#[cfg(feature = "native")]
mod disk;
use super::{
    FixtureBatch, FixtureConsent, FixtureCoverage, FixtureError, FixtureProvider, FixtureRecord,
    FixtureScope, FixtureSnapshot, FixtureWindow, MAX_RECORDS, relevant,
};
use crate::store_service::Services;
use crate::time::Instant;
use futures_channel::oneshot;
use iptv_core::sports::{EventStatus, FixtureRef, Interval};
use iptv_import::CancelToken;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

const MAX_CACHED_WINDOWS: usize = super::MAX_LEAGUES * 2;
const MAX_IN_FLIGHT: usize = 2;
const MAX_WAITERS: usize = 16;
const SCHEDULE_TTL: i64 = 15 * 60;
const LIVE_TTL: i64 = 60;
// The visible Sports cycle reads the guide, refreshes fixtures, then reads again.
// Keep the last observation usable for that handoff without delaying the next poll
// or displaying an old live score.
pub(super) const LIVE_PROOF_GRACE: i64 =
    (DEADLINE.as_secs() + 2 * crate::model::QUERY_DEADLINE.as_secs()) as i64;
const RETENTION: i64 = 14 * 86_400;
pub(super) const DEADLINE: Duration = Duration::from_secs(8);
pub(super) const MAX_RETRY_AFTER: Duration = Duration::from_secs(15 * 60);

type Outcome = Result<FixtureSnapshot, FixtureError>;

#[derive(Clone, Default)]
pub(crate) struct Cache(Rc<RefCell<State>>);

#[derive(Default)]
struct State {
    provider: Option<Arc<dyn FixtureProvider>>,
    /// Activity controls network work independently of the provider's opt-in.
    visible: bool,
    consent: bool,
    denied: bool,
    next: u64,
    blocked_until: i64,
    failures: u8,
    cache: BTreeMap<FixtureWindow, Entry>,
    #[cfg(feature = "native")]
    disk: disk::State,
    current: BTreeMap<FixtureWindow, Flight>,
}

struct Entry {
    records: BTreeMap<FixtureRef, CachedRecord>,
    coverage: FixtureCoverage,
    fetched_at: i64,
    degraded: bool,
    live_grace: bool,
}

#[derive(Clone)]
#[cfg_attr(feature = "native", derive(serde::Serialize, serde::Deserialize))]
struct CachedRecord {
    record: FixtureRecord,
    observed_at: i64,
}

struct Flight {
    ticket: u64,
    cancel: CancelToken,
    waiters: Vec<oneshot::Sender<Outcome>>,
}

struct Lease {
    cache: Rc<RefCell<State>>,
    window: FixtureWindow,
    ticket: u64,
    cancel: CancelToken,
}

enum Load {
    Done(Outcome),
    Joined(oneshot::Receiver<Outcome>),
    New {
        provider: Arc<dyn FixtureProvider>,
        lease: Lease,
    },
}

impl Cache {
    pub(in crate::sports) fn windows(&self, interval: Interval) -> Vec<FixtureWindow> {
        let state = self.0.borrow();
        let Some(provider) = state.provider.as_ref() else {
            return Vec::new();
        };
        let mut seen = BTreeSet::new();
        provider
            .leagues()
            .into_iter()
            .filter(|league| seen.insert(league.clone()) && provider.supports(league))
            .filter_map(|league| FixtureWindow::new(league, interval))
            .collect()
    }

    pub(super) fn request_windows(
        &self,
        interval: Interval,
        scope: FixtureScope<'_>,
    ) -> Vec<FixtureWindow> {
        if !self.enabled() {
            return Vec::new();
        }
        let mut windows: Vec<_> = self
            .windows(interval)
            .into_iter()
            .filter_map(|window| Some((scope.priority(window.league())?, window)))
            .collect();
        windows.sort_by_key(|(priority, _)| *priority);
        windows
            .into_iter()
            .take(super::MAX_LEAGUES)
            .map(|(_, window)| window)
            .collect()
    }

    #[cfg(feature = "native")]
    pub(super) fn install(&self, provider: Arc<dyn FixtureProvider>) {
        let mut state = self.0.borrow_mut();
        if state.provider.is_none() {
            state.provider = Some(provider);
            state.disk.enabled = true;
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn replace(&self, provider: Option<Arc<dyn FixtureProvider>>) {
        let flights = {
            let mut state = self.0.borrow_mut();
            state.cache.clear();
            #[cfg(feature = "native")]
            {
                state.disk = disk::State::default();
            }
            state.blocked_until = 0;
            state.failures = 0;
            state.visible = false;
            state.consent = false;
            state.denied = false;
            state.provider = provider;
            std::mem::take(&mut state.current)
        };
        cancel_all(flights);
    }

    pub(super) fn supported(&self) -> bool {
        self.0.borrow().provider.is_some()
    }

    pub(super) fn enabled(&self) -> bool {
        let state = self.0.borrow();
        state.consent && !state.denied && state.provider.is_some()
    }

    pub(super) fn consent(&self, consent: FixtureConsent, _services: &Services) {
        let (flights, provider) = {
            let mut state = self.0.borrow_mut();
            state.consent = consent == FixtureConsent::OptedIn && state.provider.is_some();
            if state.consent {
                return;
            }
            #[cfg(feature = "native")]
            if state.disk.enabled {
                state.disk.revoke(_services);
            }
            state.cache.clear();
            state.blocked_until = 0;
            state.failures = 0;
            (std::mem::take(&mut state.current), state.provider.clone())
        };
        cancel_all(flights);
        if let Some(provider) = provider {
            provider.clear_observations();
        }
    }

    pub(crate) fn visible(&self, visible: bool) {
        let flights = {
            let mut state = self.0.borrow_mut();
            state.visible = visible;
            if visible {
                return;
            }
            for entry in state.cache.values_mut() {
                entry.live_grace = false;
            }
            std::mem::take(&mut state.current)
        };
        cancel_all(flights);
    }

    pub(super) fn preserve_handoff(&self, windows: &[FixtureWindow], now: i64) {
        let mut state = self.0.borrow_mut();
        if !state.visible {
            return;
        }
        for window in windows {
            if let Some(entry) = state.cache.get_mut(window).filter(|entry| entry.fresh(now)) {
                entry.live_grace = true;
            }
        }
    }

    pub(in crate::sports) fn get(&self, window: &FixtureWindow, now: i64) -> FixtureSnapshot {
        self.0.borrow().snapshot(window, now)
    }

    pub(in crate::sports) fn visit_omitted(
        &self,
        window: &FixtureWindow,
        mut visit: impl FnMut(&FixtureRef),
    ) {
        let state = self.0.borrow();
        if let Some(entry) = state
            .cache
            .get(window)
            .filter(|entry| entry.coverage == FixtureCoverage::Partial)
        {
            for (identity, cached) in &entry.records {
                if cached.observed_at != entry.fetched_at {
                    visit(identity);
                }
            }
        }
    }

    pub(in crate::sports) fn visit_fresh(
        &self,
        window: &FixtureWindow,
        now: i64,
        mut visit: impl FnMut(&FixtureRecord),
    ) {
        let state = self.0.borrow();
        if !state.consent
            || state.denied
            || state
                .provider
                .as_ref()
                .is_none_or(|provider| !provider.supports(window.league()))
        {
            return;
        }
        let Some(entry) = state.cache.get(window).filter(|entry| entry.matchable(now)) else {
            return;
        };
        for cached in entry.records.values() {
            let expires = match cached.record.event.status {
                // A newer partial response may retain an omitted live fixture for
                // display. Its old observation must not gain additional authority.
                EventStatus::Live if entry.live_grace && cached.observed_at == entry.fetched_at => {
                    live_proof_until(cached.observed_at)
                }
                EventStatus::Live => cached.observed_at.saturating_add(LIVE_TTL),
                _ => cached.observed_at.saturating_add(SCHEDULE_TTL),
            };
            if (cached.observed_at..expires).contains(&now) {
                visit(&cached.record);
            }
        }
    }

    fn admit(&self, window: FixtureWindow, now: i64) -> Load {
        let mut state = self.0.borrow_mut();
        let Some(provider) = state.provider.clone() else {
            return Load::Done(Err(FixtureError::Unsupported));
        };
        if !state.consent || state.denied || !provider.supports(window.league()) {
            return Load::Done(Err(FixtureError::Unsupported));
        }
        if !state.visible {
            return Load::Done(Err(FixtureError::Canceled));
        }
        if let Some(flight) = state.current.get_mut(&window) {
            flight.waiters.retain(|waiter| !waiter.is_canceled());
            if flight.waiters.len() == MAX_WAITERS {
                return Load::Done(Err(FixtureError::Busy));
            }
            let (tx, rx) = oneshot::channel();
            flight.waiters.push(tx);
            return Load::Joined(rx);
        }
        if state
            .cache
            .get(&window)
            .is_some_and(|entry| entry.fresh(now))
        {
            return Load::Done(Ok(state.snapshot(&window, now)));
        }
        if now < state.blocked_until {
            let seconds = state.blocked_until.saturating_sub(now) as u64;
            return Load::Done(Err(FixtureError::RateLimited(Duration::from_secs(seconds))));
        }
        if state.current.len() == MAX_IN_FLIGHT {
            return Load::Done(Err(FixtureError::Busy));
        }
        state.next = state.next.wrapping_add(1);
        let ticket = state.next;
        let cancel = CancelToken::new();
        state.current.insert(
            window.clone(),
            Flight {
                ticket,
                cancel: cancel.clone(),
                waiters: Vec::new(),
            },
        );
        Load::New {
            provider,
            lease: Lease {
                cache: self.0.clone(),
                window,
                ticket,
                cancel,
            },
        }
    }

    pub(super) fn refresh(
        &self,
        window: FixtureWindow,
        now: i64,
        services: Services,
    ) -> impl Future<Output = Outcome> + use<> {
        let load = self.admit(window, now);
        async move {
            if !services.is_current() {
                return Err(FixtureError::Canceled);
            }
            match load {
                Load::Done(result) => result,
                Load::Joined(result) => result.await.unwrap_or(Err(FixtureError::Canceled)),
                Load::New { provider, lease } => {
                    let until = Instant::now() + provider.request_deadline();
                    let window = lease.window.clone();
                    let cancel = lease.cancel.clone();
                    let worker = services.clone();
                    // The network port needs the owner's reactor. Only the
                    // result returns to the UI-local cache and lease.
                    let result = services
                        .spawn(async move {
                            if !worker.is_current() || cancel.is_canceled() {
                                return Err(FixtureError::Canceled);
                            }
                            let request = provider.fixtures(window, cancel.clone());
                            guarded(&worker, &cancel, until, request).await
                        })
                        .await
                        .unwrap_or(Err(FixtureError::Transport));
                    let outcome = lease.finish(&services, result, now);
                    #[cfg(feature = "native")]
                    if outcome.is_ok() {
                        lease.save(&services).await;
                    }
                    outcome
                }
            }
        }
    }
}

impl State {
    fn snapshot(&self, window: &FixtureWindow, now: i64) -> FixtureSnapshot {
        if self
            .provider
            .as_ref()
            .is_none_or(|provider| !provider.supports(window.league()))
            || !self.consent
        {
            return FixtureSnapshot::default();
        }
        let Some(entry) = self.cache.get(window) else {
            return FixtureSnapshot {
                coverage: if self.denied {
                    FixtureCoverage::Unsupported
                } else {
                    FixtureCoverage::Unknown
                },
                ..Default::default()
            };
        };
        let age = now.saturating_sub(entry.fetched_at);
        let delayed = entry.degraded || !(0..entry.refresh_after()).contains(&age);
        FixtureSnapshot {
            records: if age >= RETENTION {
                Vec::new()
            } else {
                entry
                    .records
                    .values()
                    .filter(|cached| now.saturating_sub(cached.observed_at) < RETENTION)
                    .map(|cached| {
                        let mut record = cached.record.clone();
                        let old_score =
                            !(0..LIVE_TTL).contains(&now.saturating_sub(cached.observed_at));
                        if (delayed || old_score) && record.event.status == EventStatus::Live {
                            record.event.scores = None;
                        }
                        record
                    })
                    .collect()
            },
            coverage: if delayed {
                FixtureCoverage::Stale
            } else {
                entry.coverage
            },
            covered_interval: (!delayed && entry.coverage == FixtureCoverage::Complete)
                .then_some(window.interval()),
            observed_at: Some(entry.fetched_at),
        }
    }

    fn publish(&mut self, window: &FixtureWindow, batch: FixtureBatch, now: i64) -> Outcome {
        if batch.records.len() > MAX_RECORDS {
            return Err(FixtureError::LimitExceeded);
        }
        if !matches!(
            batch.coverage,
            FixtureCoverage::Partial | FixtureCoverage::Complete
        ) {
            return Err(FixtureError::InvalidResponse);
        }
        let existing = self.cache.get(window);
        let mut records = BTreeMap::new();
        for mut record in batch
            .records
            .into_iter()
            .filter(|record| relevant(record, window))
        {
            let key = record.identity.clone();
            record.completed_at = self.completion_time(&record, now);
            if records
                .insert(
                    key,
                    CachedRecord {
                        record,
                        observed_at: now,
                    },
                )
                .is_some()
            {
                return Err(FixtureError::InvalidResponse);
            }
        }
        if batch.coverage == FixtureCoverage::Partial
            && let Some(existing) = existing
        {
            let mut retained: Vec<_> = existing
                .records
                .iter()
                .filter(|(key, record)| {
                    now.saturating_sub(record.observed_at) < RETENTION
                        && !records.contains_key(*key)
                })
                .collect();
            retained.sort_unstable_by_key(|(key, record)| {
                (std::cmp::Reverse(record.observed_at), *key)
            });
            let spare = MAX_RECORDS - records.len();
            records.extend(
                retained
                    .into_iter()
                    .take(spare)
                    .map(|(key, record)| (key.clone(), record.clone())),
            );
        }
        self.insert(
            window.clone(),
            Entry {
                records,
                coverage: batch.coverage,
                fetched_at: now,
                degraded: false,
                live_grace: self.visible,
            },
        );
        self.failures = 0;
        Ok(self.snapshot(window, now))
    }

    fn completion_time(&self, record: &FixtureRecord, now: i64) -> Option<i64> {
        let game = record
            .event
            .interval
            .filter(|_| record.event.status == EventStatus::Final)?;
        let valid = |end: &i64| (game.start() < *end) && (*end <= now);
        if let Some(end) = record.completed_at.filter(valid) {
            return Some(end);
        }
        // The same fixture can be refreshed in a new local-day window.
        let previous = self
            .cache
            .values()
            .filter_map(|entry| entry.records.get(&record.identity))
            .filter(|cached| (game.start()..=now).contains(&cached.observed_at))
            .filter(|cached| {
                cached
                    .record
                    .event
                    .interval
                    .is_some_and(|old| old.start() == game.start())
            })
            .max_by_key(|cached| (cached.observed_at, cached.record.completed_at))?;
        // Seeing a known live fixture go final provides a useful observation.
        // A historical result seen for the first time keeps its nominal end.
        previous.record.completed_at.filter(valid).or_else(|| {
            (previous.record.event.status == EventStatus::Live && valid(&now)).then_some(now)
        })
    }

    fn insert(&mut self, window: FixtureWindow, entry: Entry) {
        if !self.cache.contains_key(&window)
            && self.cache.len() == MAX_CACHED_WINDOWS
            && let Some(key) = self
                .cache
                .iter()
                .min_by_key(|(_, value)| value.fetched_at)
                .map(|(key, _)| key.clone())
        {
            self.cache.remove(&key);
        }
        self.cache.insert(window, entry);
    }
}

impl Entry {
    fn fresh(&self, now: i64) -> bool {
        !self.degraded && (0..self.refresh_after()).contains(&now.saturating_sub(self.fetched_at))
    }

    fn refresh_after(&self) -> i64 {
        if self
            .records
            .values()
            .any(|cached| cached.record.event.status == EventStatus::Live)
        {
            LIVE_TTL
        } else {
            SCHEDULE_TTL
        }
    }

    fn matchable(&self, now: i64) -> bool {
        let refresh_after = self.refresh_after();
        let expires = if self.live_grace && refresh_after == LIVE_TTL {
            live_proof_until(self.fetched_at)
        } else {
            self.fetched_at.saturating_add(refresh_after)
        };
        !self.degraded && (self.fetched_at..expires).contains(&now)
    }
}

fn live_proof_until(observed_at: i64) -> i64 {
    // A mid-minute observation may still be within the polling TTL at the next
    // minute tick. Allow the first tick at or after expiry to finish its refresh.
    let refresh_due = observed_at.saturating_add(LIVE_TTL);
    let to_next_tick = (LIVE_TTL - refresh_due.rem_euclid(LIVE_TTL)) % LIVE_TTL;
    refresh_due
        .saturating_add(to_next_tick)
        .saturating_add(LIVE_PROOF_GRACE)
}

impl Lease {
    fn take(&self, state: &mut State) -> Option<Flight> {
        state
            .current
            .get(&self.window)
            .filter(|flight| flight.ticket == self.ticket)?;
        state.current.remove(&self.window)
    }

    fn finish(
        &self,
        services: &Services,
        loaded: Result<FixtureBatch, FixtureError>,
        now: i64,
    ) -> Outcome {
        let mut state = self.cache.borrow_mut();
        let Some(flight) = self.take(&mut state) else {
            return Err(FixtureError::Canceled);
        };
        let result = if services.is_current() && !state.denied && !self.cancel.is_canceled() {
            loaded
                .map_err(|error| match error {
                    FixtureError::RateLimited(delay) => {
                        FixtureError::RateLimited(delay.min(MAX_RETRY_AFTER))
                    }
                    error => error,
                })
                .and_then(|batch| state.publish(&self.window, batch, now))
        } else {
            Err(FixtureError::Canceled)
        };
        let mut denied_flights = BTreeMap::new();
        if let Err(error) = &result
            && *error != FixtureError::Canceled
        {
            if *error == FixtureError::Unsupported {
                state.denied = true;
                denied_flights = std::mem::take(&mut state.current);
                for entry in state.cache.values_mut() {
                    entry.degraded = true;
                }
            } else if let Some(entry) = state.cache.get_mut(&self.window) {
                entry.degraded = true;
            }
            state.failures = state.failures.saturating_add(1);
            let backoff = i64::from(1u32 << state.failures.min(8));
            let wait = match error {
                FixtureError::RateLimited(delay) => (delay.as_secs() as i64).max(backoff),
                _ => backoff,
            };
            state.blocked_until = state.blocked_until.max(now.saturating_add(wait));
        }
        drop(state);
        cancel_all(denied_flights);
        for subscriber in flight.waiters {
            let _ = subscriber.send(result.clone());
        }
        result
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.cache.borrow_mut();
        if let Some(flight) = self.take(&mut state) {
            flight.cancel.cancel();
            drop(state);
            for subscriber in flight.waiters {
                let _ = subscriber.send(Err(FixtureError::Canceled));
            }
        }
    }
}

fn cancel_all(flights: BTreeMap<FixtureWindow, Flight>) {
    for (_, flight) in flights {
        flight.cancel.cancel();
        for subscriber in flight.waiters {
            let _ = subscriber.send(Err(FixtureError::Canceled));
        }
    }
}

async fn guarded(
    services: &Services,
    cancel: &CancelToken,
    until: Instant,
    request: impl Future<Output = Result<FixtureBatch, FixtureError>>,
) -> Result<FixtureBatch, FixtureError> {
    let mut request = pin!(request);
    let mut canceled = pin!(cancel.canceled());
    let mut closed = pin!(services.closed());
    let work = poll_fn(|cx| {
        if canceled.as_mut().poll(cx).is_ready() || closed.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(FixtureError::Canceled));
        }
        request.as_mut().poll(cx)
    });
    services
        .timeout_at(until, work)
        .await
        .unwrap_or(Err(FixtureError::Transport))
}
