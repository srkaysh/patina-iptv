//! Bounded refresh execution. Work for the visible source precedes background work.
//!
//! The workers come from the owner's execution port. A host without workers
//! (a cooperative browser executor) gets a pool that refuses work, which
//! imports report as busy.
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};

use iptv_import::work_ledger;

pub(crate) type Work = Box<dyn FnOnce() + Send>;
const PARALLEL: usize = 2;
const WAITING: usize = 32;

#[derive(Default)]
struct State {
    visible: VecDeque<Work>,
    background: VecDeque<Work>,
    active: usize,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    ready: Condvar,
    finished: Condvar,
}

pub(crate) struct Pool {
    shared: Arc<Shared>,
    /// Workers that started; with none, work is refused.
    workers: usize,
    capacity: usize,
}
impl Pool {
    fn new(execution: &dyn crate::execution::Execution, parallel: usize, capacity: usize) -> Self {
        let shared = Arc::new(Shared::default());
        let mut workers = 0;
        for index in 0..parallel {
            let shared = shared.clone();
            match execution.worker(
                format!("iptv-refresh-{index}"),
                Box::new(move || work(&shared)),
            ) {
                Ok(()) => workers += 1,
                Err(error) => log::error!("iptv refresh: cannot start a worker: {error}"),
            }
        }
        Self {
            shared,
            workers,
            capacity,
        }
    }
    /// The production pool: two refreshes at once, a bounded queue behind.
    pub(crate) fn standard(execution: &dyn crate::execution::Execution) -> Self {
        Self::new(execution, PARALLEL, WAITING)
    }
    #[cfg_attr(feature = "work-ledger", track_caller)]
    pub(crate) fn submit(&self, visible: bool, work: Work) -> bool {
        // Held from the queue until the work has run, or until it is
        // dropped unrun (a full queue or a closed pool).
        let work = crate::ledger::tracked_job(work_ledger::begin_here("workers.submit"), work);
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.workers == 0
            || state.closed
            || state.visible.len() + state.background.len() >= self.capacity
        {
            drop(state);
            return false;
        }
        if visible {
            state.visible.push_back(work);
        } else {
            state.background.push_back(work);
        }
        self.shared.ready.notify_one();
        true
    }
}
impl Pool {
    pub(crate) fn close(&self) {
        let (dropped_visible, dropped_background) = {
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.closed = true;
            let visible = std::mem::take(&mut state.visible);
            let background = std::mem::take(&mut state.background);
            self.shared.ready.notify_all();
            (visible, background)
        };
        drop((dropped_visible, dropped_background));
    }

    pub(crate) fn is_drained(&self) -> bool {
        let state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.closed && state.active == 0
    }

    /// Stops accepting or starting queued work and waits up to `limit` for
    /// active workers to finish and release any open staging connections.
    pub(crate) fn close_and_drain(&self, limit: std::time::Duration) -> bool {
        let start = crate::time::Instant::now();
        self.close();
        let remaining = limit.saturating_sub(start.elapsed());
        let state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (state, _) = self
            .shared
            .finished
            .wait_timeout_while(state, remaining, |state| state.active != 0)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.active == 0
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        self.close();
    }
}

struct ActiveJob<'a>(&'a Shared);

impl Drop for ActiveJob<'_> {
    fn drop(&mut self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.active = state.active.saturating_sub(1);
        if state.active == 0 {
            self.0.finished.notify_all();
        }
    }
}

/// One worker: runs queued work, the visible source's first, until the
/// pool closes.
fn work(shared: &Shared) {
    loop {
        let work = {
            let mut state = shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            loop {
                if state.closed {
                    return;
                }
                if let Some(work) = state
                    .visible
                    .pop_front()
                    .or_else(|| state.background.pop_front())
                {
                    state.active += 1;
                    break work;
                }
                state = shared
                    .ready
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        };
        let _active = ActiveJob(shared);
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err() {
            log::error!("iptv refresh: task panicked; worker remains available");
        }
    }
}

/// Synthetic conditions of one owner's workers, for the headless tests: a
/// queue that refuses work, and an import held just before it reports.
#[cfg(feature = "test-support")]
#[derive(Default)]
pub(crate) struct Hooks {
    refusals: std::sync::atomic::AtomicUsize,
    reports: Mutex<(bool, usize)>,
    pub(crate) wizard_reports_delivered: std::sync::atomic::AtomicUsize,
    released: Condvar,
    publication: Mutex<Option<Arc<crate::testing::GateState>>>,
    source_preparation: Mutex<Option<Arc<crate::testing::GateState>>>,
    drained: Mutex<Option<Arc<crate::testing::GateState>>>,
    admission_closed: Mutex<Option<Arc<crate::testing::GateState>>>,
    drain_limit: Mutex<Option<std::time::Duration>>,
    ui_callbacks: Arc<std::sync::atomic::AtomicU64>,
}
#[cfg(feature = "test-support")]
impl Hooks {
    pub(crate) fn hold_source_preparation(&self) -> crate::TestGate {
        let gate = crate::TestGate::new();
        *self.source_preparation.lock().unwrap() = Some(gate.0.clone());
        gate
    }
    #[cfg(feature = "native")]
    pub(crate) fn take_source_preparation(&self) -> Option<Arc<crate::testing::GateState>> {
        self.source_preparation.lock().unwrap().take()
    }
    pub(crate) fn observe_admission_close(&self) -> crate::TestGate {
        let gate = crate::TestGate::new();
        *self.admission_closed.lock().unwrap() = Some(gate.0.clone());
        gate
    }
    pub(crate) fn admission_closed(&self) {
        if let Some(gate) = self.admission_closed.lock().unwrap().take() {
            gate.acknowledge();
        }
    }
    #[cfg(test)]
    pub(crate) fn set_drain_limit(&self, limit: Option<std::time::Duration>) {
        *self.drain_limit.lock().unwrap() = limit;
    }
    pub(crate) fn drain_limit(&self) -> Option<std::time::Duration> {
        *self.drain_limit.lock().unwrap()
    }
    pub(crate) fn observe_drain(&self) -> crate::TestGate {
        let gate = crate::TestGate::new();
        *self.drained.lock().unwrap() = Some(gate.0.clone());
        gate
    }
    pub(crate) fn drained(&self) {
        if let Some(gate) = self.drained.lock().unwrap().take() {
            gate.acknowledge();
        }
    }
    pub(crate) fn hold_publication(&self) -> crate::TestGate {
        let gate = crate::TestGate::new();
        *self.publication.lock().unwrap() = Some(gate.0.clone());
        gate
    }
    pub(crate) fn before_publication(&self) {
        let pause = self.publication.lock().unwrap().take();
        if let Some(pause) = pause {
            pause.pause();
        }
    }
    pub(crate) fn refuse(&self) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        self.refusals
            .try_update(SeqCst, SeqCst, |left| left.checked_sub(1))
            .is_ok()
    }
    fn reports(&self) -> std::sync::MutexGuard<'_, (bool, usize)> {
        self.reports
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub(crate) fn refuse_work(&self, count: usize) {
        self.refusals
            .store(count, std::sync::atomic::Ordering::SeqCst);
    }
    pub(crate) fn hold_reports(&self, held: bool) {
        if held {
            self.reports().0 = true;
        } else {
            self.release();
        }
    }
    pub(crate) fn reports_waiting(&self) -> usize {
        self.reports().1
    }
    pub(crate) fn before_report(&self) {
        let mut reports = self.reports();
        reports.1 += 1;
        while reports.0 {
            reports = self
                .released
                .wait(reports)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        reports.1 -= 1;
    }
    pub(crate) fn release(&self) {
        self.reports().0 = false;
        self.released.notify_all();
    }
    pub(crate) fn record_ui_callback(&self) {
        self.ui_callbacks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    pub(crate) fn ui_callback_counter(&self) -> Arc<std::sync::atomic::AtomicU64> {
        Arc::clone(&self.ui_callbacks)
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn pool(parallel: usize, capacity: usize) -> Pool {
        Pool::new(
            &crate::native::execution::NativeExecution,
            parallel,
            capacity,
        )
    }

    #[test]
    fn a_host_without_workers_refuses_refresh_work() {
        struct Idle;
        impl crate::execution::CooperativeHost for Idle {
            fn spawn(&self, _: crate::execution::Task) {}
            fn delay(&self, _: Duration) -> crate::execution::Task {
                Box::pin(std::future::pending())
            }
            fn now(&self) -> Duration {
                Duration::ZERO
            }
        }
        let execution = crate::execution::Cooperative::new(Arc::new(Idle));
        let pool = Pool::standard(&execution);
        assert!(!pool.submit(true, Box::new(|| panic!("no worker runs refused work"))));
    }

    #[test]
    fn a_panicking_source_does_not_remove_a_worker() {
        let pool = pool(1, 2);
        let (tx, rx) = mpsc::channel();
        assert!(pool.submit(false, Box::new(|| panic!("synthetic refresh failure"))));
        assert!(pool.submit(
            false,
            Box::new(move || {
                tx.send(()).unwrap();
            })
        ));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn visible_source_runs_before_queued_background_and_queue_is_bounded() {
        let pool = pool(1, 2);
        let (started, running) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        assert!(pool.submit(
            false,
            Box::new(move || {
                started.send(()).unwrap();
                blocked.recv().unwrap();
            })
        ));
        running.recv_timeout(Duration::from_secs(5)).unwrap();
        let (order, received) = mpsc::channel();
        let background = order.clone();
        assert!(pool.submit(
            false,
            Box::new(move || background.send("background").unwrap())
        ));
        assert!(pool.submit(true, Box::new(move || order.send("visible").unwrap())));
        assert!(!pool.submit(true, Box::new(|| panic!("rejected work must not run"))));
        release.send(()).unwrap();
        assert_eq!(
            received.recv_timeout(Duration::from_secs(5)).unwrap(),
            "visible"
        );
        assert_eq!(
            received.recv_timeout(Duration::from_secs(5)).unwrap(),
            "background"
        );
    }

    #[test]
    fn many_sources_share_two_workers() {
        let pool = pool(2, 32);
        let (started, received) = mpsc::channel();
        for source in 0..20 {
            let started = started.clone();
            assert!(pool.submit(
                false,
                Box::new(move || {
                    // The receiver owns the release. Even unwinding drops every
                    // sender, including any still queued in the start channel.
                    let (release, held) = mpsc::channel::<()>();
                    if started.send((source, release)).is_ok() {
                        let _ = held.recv();
                    }
                })
            ));
        }
        drop(started);
        let first = received.recv_timeout(Duration::from_secs(5)).unwrap();
        let second = received.recv_timeout(Duration::from_secs(5)).unwrap();
        // Both workers have taken their jobs and cannot return before release.
        let active = pool.shared.state.lock().unwrap().active;
        let snapshot = (pool.workers, active);
        drop((first, second));
        for _ in 2..20 {
            drop(received.recv_timeout(Duration::from_secs(5)).unwrap());
        }
        assert_eq!(snapshot, (2, 2));
    }

    #[test]
    fn close_and_drain_drops_queued_work_and_waits_for_active_worker() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let pool = pool(1, 4);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let queued_ran = Arc::new(AtomicBool::new(false));
        let queued_ran_worker = Arc::clone(&queued_ran);

        assert!(pool.submit(
            true,
            Box::new(move || {
                started_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            })
        ));
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(pool.submit(
            false,
            Box::new(move || {
                queued_ran_worker.store(true, Ordering::SeqCst);
            })
        ));

        assert!(!pool.close_and_drain(Duration::ZERO));
        assert!(!pool.submit(true, Box::new(|| panic!("closed pool must refuse work"))));
        release_tx.send(()).unwrap();
        assert!(pool.close_and_drain(Duration::from_secs(5)));
        assert!(!queued_ran.load(Ordering::SeqCst));
    }

    #[test]
    fn close_and_drain_completes_after_a_panicking_worker() {
        let pool = pool(1, 2);
        let (tx, rx) = mpsc::channel();
        assert!(pool.submit(false, Box::new(|| panic!("synthetic refresh panic"))));
        assert!(pool.submit(
            false,
            Box::new(move || {
                tx.send(()).unwrap();
            })
        ));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(pool.close_and_drain(Duration::from_secs(5)));
    }

    #[test]
    fn close_drops_queued_work_outside_pool_state_lock() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let pool = Arc::new(pool(1, 4));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let dropped = Arc::new(AtomicBool::new(false));

        assert!(pool.submit(
            true,
            Box::new(move || {
                started_tx.send(()).unwrap();
                let _ = release_rx.recv();
            })
        ));
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        struct ReentrantDrop {
            pool: Arc<Pool>,
            dropped: Arc<AtomicBool>,
        }
        impl Drop for ReentrantDrop {
            fn drop(&mut self) {
                // Re-entering Pool methods from a queued closure's Drop must
                // not deadlock against shared.state.
                assert!(!self.pool.is_drained());
                assert!(!self.pool.submit(true, Box::new(|| {})));
                self.dropped.store(true, Ordering::SeqCst);
            }
        }
        let guard = ReentrantDrop {
            pool: Arc::clone(&pool),
            dropped: Arc::clone(&dropped),
        };
        assert!(pool.submit(
            false,
            Box::new(move || {
                let _guard = guard;
            })
        ));

        assert!(!pool.close_and_drain(Duration::ZERO));
        assert!(dropped.load(Ordering::SeqCst));
        let _ = release_tx.send(());
        assert!(pool.close_and_drain(Duration::from_secs(5)));
    }
}
