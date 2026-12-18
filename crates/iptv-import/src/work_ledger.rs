//! A test-only ledger of the off-engine work that is in flight.
//!
//! The scenario harness cannot see work outside the UI engine: database
//! jobs, the import pool, the file-writer queue, `NetClient` requests,
//! background threads and Tokio tasks. Each of those takes a [`Token`] when
//! the work is QUEUED or SPAWNED, and gives it back when the result has been
//! delivered to its consumer (the spawned job or future ended, which includes
//! posting its result) or when the work is dropped. A panic or a drop
//! releases the token too, because the token is an RAII guard. A token is
//! not tied to a single I/O call: the gaps between calls (parsing during an
//! import) would otherwise read as idle.
//!
//! The ledger is report-only. Nothing waits on it and nothing fails because
//! of it; `iptv-test-headless` reads [`held`] at every scenario action and
//! logs the names.
//!
//! **Compiled out.** Without the `work-ledger` feature every function here
//! is empty and a [`Token`] is a zero-sized value, so production code that
//! takes tokens pays nothing and behaves exactly as before. Only the test
//! harness enables the feature (through `iptv-test-headless/boundary-audit`).
//!
//! **Names.** A token carries a stable name made of an operation and a site
//! (`tasks.spawn@crates/iptv-app/src/stores/guide_repair.rs:245`). A name
//! never holds data such as a URL, a path or text.
//!
//! **Holds take no token.** A job parked on `hold_next`, `hold_writer` or a
//! `TestGate` is held on purpose, because tests read the screen during a
//! hold. A gate calls [`hold`] while it waits: that suspends the tokens of
//! the job (or task poll) the gate is parked in, and gives them back when
//! the gate opens. Work queued behind a parked job keeps its token.
//!
//! **Opt-outs.** A long-lived producer (the playback relay, recording
//! capture, share and receive sessions, the VPN handoff loop, the AirPlay
//! poll, the casting relay, guide downloads) would hold its token for the
//! life of the app. It wraps its start in [`long_lived`], which names it and
//! withholds the tokens that start would take. Where practical it takes a
//! token per message it posts instead ([`begin`]).

use std::future::Future;
use std::panic::Location;
use std::pin::Pin;
use std::task::{Context, Poll};

/// What a token is called: an operation and, where it is known, the site
/// that started the work. Static, so it can never carry data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Name {
    /// An operation with one site, such as `file_writer.write`.
    Op(&'static str),
    /// An operation and the caller that started it.
    Site(&'static str, &'static Location<'static>),
}

impl std::fmt::Display for Name {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Op(op) => out.write_str(op),
            Self::Site(op, at) => write!(out, "{op}@{}:{}", at.file(), at.line()),
        }
    }
}

/// The work a started token stands for. Dropping it ends the work in the
/// ledger, whether it was delivered or dropped.
#[must_use = "a token that is dropped at once holds nothing"]
pub struct Token {
    _held: imp::Held,
}

impl Token {
    /// The result reached its consumer: the same as dropping the token, and
    /// clearer at the site that does it.
    pub fn delivered(self) {}

    /// Marks this token's work as running on this thread until the guard is
    /// dropped, so a gate that parks the thread ([`hold`]) can suspend it.
    pub fn running(&self) -> Running {
        Running {
            _entered: imp::enter(&self._held),
        }
    }
}

/// See [`Token::running`].
pub struct Running {
    _entered: imp::Entered,
}

/// Parks the work running on this thread outside the ledger until dropped:
/// a gate holds one while it waits. Holds nothing when no tokened work is
/// running on this thread.
pub fn hold() -> Hold {
    Hold {
        _suspended: imp::hold(),
    }
}

/// See [`hold`].
#[must_use = "the hold ends when it is dropped"]
pub struct Hold {
    _suspended: imp::Suspended,
}

/// Takes a token for work queued or spawned now, named `name`. With the
/// feature off, or inside [`long_lived`], it holds nothing.
pub fn begin(name: Name) -> Token {
    Token {
        _held: imp::begin(name),
    }
}

/// [`begin`] for the operation `op`, at the caller's site.
#[track_caller]
pub fn begin_here(op: &'static str) -> Token {
    begin(Name::Site(op, Location::caller()))
}

/// Runs `start`, which starts long-lived work named `name`, without taking
/// tokens: such work would hold one for the life of the app. The opt-out is
/// counted by name, so the report can show what was left out. It covers the
/// tokens `start` takes on this thread, not work that `start` spawns.
pub fn long_lived<R>(name: &'static str, start: impl FnOnce() -> R) -> R {
    let _opted_out = long_lived_scope(name);
    start()
}

/// [`long_lived`] for a start that is not worth a closure: the opt-out lasts
/// until the guard is dropped, and covers the tokens taken on this thread
/// meanwhile.
pub fn long_lived_scope(name: &'static str) -> LongLived {
    LongLived {
        _opted_out: imp::long_lived(name),
    }
}

/// See [`long_lived_scope`].
#[must_use = "the opt-out ends when the guard is dropped"]
pub struct LongLived {
    _opted_out: imp::OptedOut,
}

/// A job that holds `token` until it has run or is dropped unrun.
pub fn track_job<R>(token: Token, job: impl FnOnce() -> R) -> impl FnOnce() -> R {
    move || {
        let _running = token.running();
        job()
    }
}

/// A task that holds `token` until it ends or is dropped, and marks the
/// token running during each poll.
pub fn track_task<T: Future + Unpin>(
    token: Token,
    task: T,
) -> impl Future<Output = T::Output> + Unpin {
    Tracked { token, task }
}

struct Tracked<T> {
    token: Token,
    task: T,
}

impl<T: Future + Unpin> Future for Tracked<T> {
    type Output = T::Output;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<T::Output> {
        let this = self.get_mut();
        let _running = this.token.running();
        Pin::new(&mut this.task).poll(context)
    }
}

/// How many tokens are held now.
pub fn held() -> usize {
    imp::held()
}

/// The names of the tokens held now, each with how many are held, in name
/// order.
pub fn held_names() -> Vec<(String, usize)> {
    imp::held_names()
}

/// How often each long-lived producer opted out since the process began, in
/// name order.
pub fn opted_out() -> Vec<(&'static str, usize)> {
    imp::opted_out()
}

#[cfg(feature = "work-ledger")]
mod imp {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use super::Name;

    /// Every count below is read and written under this lock.
    static NAMES: Mutex<BTreeMap<Name, usize>> = Mutex::new(BTreeMap::new());
    static HELD: AtomicUsize = AtomicUsize::new(0);
    static OPT_OUTS: Mutex<BTreeMap<&'static str, usize>> = Mutex::new(BTreeMap::new());

    thread_local! {
        static OPTED_OUT: Cell<usize> = const { Cell::new(0) };
        /// The tokens of the work running on this thread, innermost last.
        static RUNNING: RefCell<Vec<Arc<Entry>>> = const { RefCell::new(Vec::new()) };
    }

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        // Only counting runs under the lock, so a panic cannot leave it
        // half-updated.
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    struct Entry {
        name: Name,
        /// How many holds have this token suspended (under the `NAMES` lock).
        suspended: AtomicUsize,
        /// The token ended; a hold that ends later must not count it again.
        ended: std::sync::atomic::AtomicBool,
    }

    impl Entry {
        fn counted(&self) -> bool {
            self.suspended.load(Ordering::Acquire) == 0
        }
    }

    fn add(names: &mut BTreeMap<Name, usize>, name: Name) {
        *names.entry(name).or_default() += 1;
        HELD.fetch_add(1, Ordering::AcqRel);
    }

    fn remove(names: &mut BTreeMap<Name, usize>, name: Name) {
        if let Some(count) = names.get_mut(&name) {
            *count -= 1;
            if *count == 0 {
                names.remove(&name);
            }
            HELD.fetch_sub(1, Ordering::AcqRel);
        }
    }

    pub(super) struct Held(Option<Arc<Entry>>);

    impl Drop for Held {
        fn drop(&mut self) {
            let Some(entry) = self.0.take() else { return };
            let mut names = lock(&NAMES);
            entry.ended.store(true, Ordering::Release);
            if entry.counted() {
                remove(&mut names, entry.name);
            }
        }
    }

    pub(super) fn begin(name: Name) -> Held {
        if OPTED_OUT.with(Cell::get) > 0 {
            return Held(None);
        }
        add(&mut lock(&NAMES), name);
        Held(Some(Arc::new(Entry {
            name,
            suspended: AtomicUsize::new(0),
            ended: std::sync::atomic::AtomicBool::new(false),
        })))
    }

    pub(super) struct Entered(bool);

    pub(super) fn enter(held: &Held) -> Entered {
        match &held.0 {
            Some(entry) => {
                RUNNING.with(|running| running.borrow_mut().push(entry.clone()));
                Entered(true)
            }
            None => Entered(false),
        }
    }

    impl Drop for Entered {
        fn drop(&mut self) {
            if self.0 {
                RUNNING.with(|running| running.borrow_mut().pop());
            }
        }
    }

    pub(super) struct Suspended(Vec<Arc<Entry>>);

    pub(super) fn hold() -> Suspended {
        let parked: Vec<_> = RUNNING.with(|running| running.borrow().clone());
        let mut names = lock(&NAMES);
        for entry in &parked {
            if entry.suspended.fetch_add(1, Ordering::AcqRel) == 0 {
                remove(&mut names, entry.name);
            }
        }
        Suspended(parked)
    }

    impl Drop for Suspended {
        fn drop(&mut self) {
            let mut names = lock(&NAMES);
            for entry in &self.0 {
                if entry.suspended.fetch_sub(1, Ordering::AcqRel) == 1
                    && !entry.ended.load(Ordering::Acquire)
                {
                    add(&mut names, entry.name);
                }
            }
        }
    }

    pub(super) struct OptedOut;

    impl Drop for OptedOut {
        fn drop(&mut self) {
            OPTED_OUT.with(|depth| depth.set(depth.get() - 1));
        }
    }

    pub(super) fn long_lived(name: &'static str) -> OptedOut {
        *lock(&OPT_OUTS).entry(name).or_default() += 1;
        OPTED_OUT.with(|depth| depth.set(depth.get() + 1));
        OptedOut
    }

    pub(super) fn held() -> usize {
        HELD.load(Ordering::Acquire)
    }

    pub(super) fn held_names() -> Vec<(String, usize)> {
        lock(&NAMES)
            .iter()
            .map(|(name, count)| (name.to_string(), *count))
            .collect()
    }

    pub(super) fn opted_out() -> Vec<(&'static str, usize)> {
        lock(&OPT_OUTS).iter().map(|(n, c)| (*n, *c)).collect()
    }
}

#[cfg(not(feature = "work-ledger"))]
mod imp {
    use super::Name;

    pub(super) struct Held;
    pub(super) struct Entered;
    pub(super) struct Suspended;

    pub(super) fn begin(_: Name) -> Held {
        Held
    }

    pub(super) fn enter(_: &Held) -> Entered {
        Entered
    }

    pub(super) fn hold() -> Suspended {
        Suspended
    }

    pub(super) struct OptedOut;

    pub(super) fn long_lived(_: &'static str) -> OptedOut {
        OptedOut
    }

    pub(super) fn held() -> usize {
        0
    }

    pub(super) fn held_names() -> Vec<(String, usize)> {
        Vec::new()
    }

    pub(super) fn opted_out() -> Vec<(&'static str, usize)> {
        Vec::new()
    }
}

#[cfg(all(test, feature = "work-ledger"))]
mod tests {
    use super::*;

    // The ledger is process-wide and tests share the process, so each test
    // looks only at the names it made itself.
    fn count(name: &'static str) -> usize {
        held_names()
            .iter()
            .filter(|(held, _)| held == name)
            .map(|(_, count)| *count)
            .sum()
    }

    #[test]
    fn a_token_is_held_from_the_start_until_the_result_is_delivered() {
        let token = begin(Name::Op("test.held_until_delivery"));
        assert_eq!(count("test.held_until_delivery"), 1);
        assert!(held() >= 1);
        // The work's I/O having returned is not delivery.
        let result = 42;
        assert_eq!(count("test.held_until_delivery"), 1, "{result}");
        token.delivered();
        assert_eq!(count("test.held_until_delivery"), 0);
    }

    #[test]
    fn a_job_holds_its_token_until_it_has_posted_its_result() {
        let (post, inbox) = std::sync::mpsc::channel();
        let job = track_job(begin(Name::Op("test.job_posts")), move || {
            // While the job runs, and after its I/O, the token is held.
            assert_eq!(count("test.job_posts"), 1);
            post.send(7).unwrap();
            assert_eq!(count("test.job_posts"), 1);
        });
        assert_eq!(count("test.job_posts"), 1, "queued, not yet run");
        job();
        assert_eq!(inbox.recv().unwrap(), 7);
        assert_eq!(count("test.job_posts"), 0);
    }

    #[test]
    fn a_dropped_token_is_released() {
        let token = begin(Name::Op("test.dropped"));
        assert_eq!(count("test.dropped"), 1);
        drop(token);
        assert_eq!(count("test.dropped"), 0);
    }

    #[test]
    fn a_job_dropped_unrun_releases_its_token() {
        let job = track_job(begin(Name::Op("test.unrun")), || ());
        assert_eq!(count("test.unrun"), 1);
        drop(job);
        assert_eq!(count("test.unrun"), 0);
    }

    #[test]
    fn a_panic_releases_the_token() {
        let job = track_job(begin(Name::Op("test.panics")), || {
            panic!("synthetic job failure")
        });
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
        assert!(ended.is_err());
        assert_eq!(count("test.panics"), 0);
    }

    #[test]
    fn two_tokens_of_one_name_are_counted_apart() {
        let first = begin(Name::Op("test.twice"));
        let second = begin(Name::Op("test.twice"));
        assert_eq!(count("test.twice"), 2);
        drop(first);
        assert_eq!(count("test.twice"), 1);
        drop(second);
        assert_eq!(count("test.twice"), 0);
    }

    #[test]
    fn an_opt_out_holds_nothing_and_is_counted_by_name() {
        let token = long_lived("test.opt_out", || begin(Name::Op("test.opted_out_work")));
        assert_eq!(count("test.opted_out_work"), 0);
        assert!(
            opted_out()
                .iter()
                .any(|(name, n)| *name == "test.opt_out" && *n >= 1)
        );
        drop(token);
        // After the opt-out, the same site takes tokens again.
        let after = begin(Name::Op("test.opted_out_work"));
        assert_eq!(count("test.opted_out_work"), 1);
        drop(after);
    }

    #[test]
    fn an_opt_out_ends_when_its_start_panics() {
        let ended = std::panic::catch_unwind(|| {
            long_lived("test.opt_out_panics", || panic!("synthetic start failure"))
        });
        assert!(ended.is_err());
        let token = begin(Name::Op("test.after_opt_out_panic"));
        assert_eq!(count("test.after_opt_out_panic"), 1);
        drop(token);
    }

    #[test]
    fn a_hold_suspends_the_running_work_and_gives_it_back() {
        let token = begin(Name::Op("test.parked"));
        let running = token.running();
        {
            let _hold = hold();
            assert_eq!(count("test.parked"), 0, "a parked job holds no token");
        }
        assert_eq!(count("test.parked"), 1);
        drop(running);
        drop(token);
        assert_eq!(count("test.parked"), 0);
    }

    #[test]
    fn a_token_dropped_during_a_hold_is_not_released_twice() {
        let token = begin(Name::Op("test.dropped_in_hold"));
        let running = token.running();
        let hold = hold();
        assert_eq!(count("test.dropped_in_hold"), 0);
        drop(running);
        drop(token);
        drop(hold);
        assert_eq!(count("test.dropped_in_hold"), 0);
        assert!(
            held_names()
                .iter()
                .all(|(name, _)| name != "test.dropped_in_hold")
        );
    }

    #[test]
    fn a_hold_outside_any_work_holds_nothing_in_the_ledger() {
        let before = count("test.unrelated");
        let unrelated = begin(Name::Op("test.unrelated"));
        // The token is not running on this thread, so a gate here is not
        // parking it.
        let _hold = hold();
        assert_eq!(count("test.unrelated"), before + 1);
        drop(unrelated);
    }

    #[test]
    fn a_task_holds_its_token_through_every_poll_until_it_ends() {
        use std::future::Future;
        let mut gate = Some(());
        let task = std::future::poll_fn(move |context| {
            if gate.take().is_some() {
                context.waker().wake_by_ref();
                std::task::Poll::Pending
            } else {
                std::task::Poll::Ready(())
            }
        });
        let mut task = Box::pin(track_task(begin(Name::Op("test.task")), Box::pin(task)));
        let waker = std::task::Waker::noop();
        let mut context = Context::from_waker(waker);
        assert!(task.as_mut().poll(&mut context).is_pending());
        assert_eq!(count("test.task"), 1);
        assert!(task.as_mut().poll(&mut context).is_ready());
        // Ended: the token goes with the task.
        drop(task);
        assert_eq!(count("test.task"), 0);
    }

    #[test]
    fn a_task_dropped_unfinished_releases_its_token() {
        let task = track_task(
            begin(Name::Op("test.task_dropped")),
            Box::pin(std::future::pending::<()>()),
        );
        assert_eq!(count("test.task_dropped"), 1);
        drop(task);
        assert_eq!(count("test.task_dropped"), 0);
    }

    #[test]
    fn a_site_name_shows_the_operation_and_where_it_started_but_no_data() {
        let token = begin_here("test.site");
        let name = held_names()
            .into_iter()
            .map(|(name, _)| name)
            .find(|name| name.starts_with("test.site@"))
            .expect("the site's token is held");
        assert!(name.contains("work_ledger.rs:"), "{name}");
        drop(token);
    }
}

#[cfg(all(test, not(feature = "work-ledger")))]
mod inert_tests {
    use super::*;

    #[test]
    fn without_the_feature_nothing_is_ever_held() {
        let token = begin_here("test.inert");
        let _running = token.running();
        let _hold = hold();
        assert_eq!(held(), 0);
        assert!(held_names().is_empty());
        long_lived("test.inert_opt_out", || ());
        assert!(opted_out().is_empty());
    }

    #[test]
    fn a_token_without_the_feature_takes_no_space() {
        assert_eq!(std::mem::size_of::<Token>(), 0);
    }
}
