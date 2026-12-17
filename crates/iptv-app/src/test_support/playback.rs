//! Observations of playback requests and completed app-side continuations.

use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

static MAIN_TUNE_REQUESTS: AtomicU64 = AtomicU64::new(0);
static DEFERRED_TILE_PROMPTS: AtomicU64 = AtomicU64::new(0);
static SPORTS_REJECTIONS: AtomicU64 = AtomicU64::new(0);
static SPORTS_HUB_RELOADED: AtomicU64 = AtomicU64::new(0);
static SPORTS_HUB_LANDED: AtomicU64 = AtomicU64::new(0);

/// Number of live tune requests dispatched to the main surface.
pub fn main_tune_requests() -> u64 {
    MAIN_TUNE_REQUESTS.load(Ordering::Acquire)
}

/// Number of protected tile PIN prompts deferred while the main gate was busy.
pub fn deferred_tile_prompts() -> u64 {
    DEFERRED_TILE_PROMPTS.load(Ordering::Acquire)
}

/// Number of Sports requests that were refused or cancelled: the moment Sports
/// has decided "no", which a refusal made without a word leaves nowhere else to see.
pub fn sports_rejections() -> u64 {
    SPORTS_REJECTIONS.load(Ordering::Acquire)
}

/// The rebuild number the latest reload of the Sports hub asked for.
pub fn sports_hub_reloaded() -> u64 {
    SPORTS_HUB_RELOADED.load(Ordering::Acquire)
}

/// The rebuild number the latest published hub snapshot answered. It reaches
/// [`sports_hub_reloaded`] once the hub has taken the rebuild of its last reload.
pub fn sports_hub_landed() -> u64 {
    SPORTS_HUB_LANDED.load(Ordering::Acquire)
}

pub(crate) fn record_sports_hub_reload(request: u64) {
    SPORTS_HUB_RELOADED.store(request, Ordering::Release);
}

pub(crate) fn record_sports_hub_landed(request: u64) {
    SPORTS_HUB_LANDED.fetch_max(request, Ordering::Release);
}

pub(crate) fn record_sports_rejection() {
    SPORTS_REJECTIONS.fetch_add(1, Ordering::Release);
}

pub(crate) fn record_deferred_tile_prompt() {
    DEFERRED_TILE_PROMPTS.fetch_add(1, Ordering::Release);
}

pub(crate) fn record_tune_request(surface: usize) {
    if surface == 0 {
        MAIN_TUNE_REQUESTS.fetch_add(1, Ordering::Release);
    }
}

/// App-side work that follows one of the asynchronous playback boundaries.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlaybackContinuation {
    /// Checking the authorization result and opening or stopping playback.
    LiveAuthorization,
    /// Handling the prepared source on the live stream path.
    LivePreparation,
    /// Handling the prepared source on the independent stream path.
    IndependentPreparation,
}

type Observer = (usize, PlaybackContinuation, Weak<AtomicBool>);
static OBSERVERS: Mutex<Vec<Observer>> = Mutex::new(Vec::new());

/// Observe the next matching continuation as it is scheduled. The flag is
/// set only after the continuation runs to completion on the app thread.
pub fn watch_playback_continuation(surface: usize, kind: PlaybackContinuation) -> Arc<AtomicBool> {
    let complete = Arc::new(AtomicBool::new(false));
    let mut observers = OBSERVERS.lock().unwrap();
    observers.retain(|(_, _, flag)| flag.strong_count() > 0);
    observers.push((surface, kind, Arc::downgrade(&complete)));
    complete
}

pub(crate) fn acknowledge(
    surface: usize,
    kind: PlaybackContinuation,
    continuation: impl Future<Output = ()>,
) -> impl Future<Output = ()> {
    let complete = {
        let mut observers = OBSERVERS.lock().unwrap();
        observers.retain(|(_, _, flag)| flag.strong_count() > 0);
        observers
            .iter()
            .position(|(s, k, _)| *s == surface && *k == kind)
            .map(|index| observers.remove(index).2)
    };
    async move {
        continuation.await;
        if let Some(flag) = complete.and_then(|flag| flag.upgrade()) {
            flag.store(true, Ordering::Release);
        }
    }
}
