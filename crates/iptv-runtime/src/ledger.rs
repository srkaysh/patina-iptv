//! The runtime's hooks into the test-only work ledger
//! (`iptv_import::work_ledger`). With the `work-ledger` feature off, each of
//! these hands back what it was given, so production code is unchanged.

use iptv_import::work_ledger::{self, Token};

use crate::execution::Job;

/// `job` holding `token` until it has run or is dropped unrun.
pub(crate) fn tracked_job(token: Token, job: Job) -> Job {
    if cfg!(feature = "work-ledger") {
        Box::new(work_ledger::track_job(token, job))
    } else {
        job
    }
}

/// `task` holding `token` until it ends or is dropped.
#[cfg(feature = "native")]
pub(crate) fn tracked_task(token: Token, task: crate::execution::Task) -> crate::execution::Task {
    if cfg!(feature = "work-ledger") {
        Box::pin(work_ledger::track_task(token, task))
    } else {
        task
    }
}

/// What the hooks take and give back, through the real native executor.
///
/// The ledger is process-wide, so each test looks only at the tokens its own
/// call started (by line: the first `begin_here` of the call below `line!()`).
#[cfg(all(test, feature = "work-ledger", feature = "native"))]
mod tests {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use crate::execution::{Execution, Lane, Tasks};
    use crate::native::execution::NativeExecution;

    /// How many tokens of `operation`, started on `line` of this file, are
    /// held.
    fn held(operation: &str, line: u32) -> usize {
        let name = format!("{operation}@crates/iptv-runtime/src/ledger.rs:{line}");
        iptv_import::work_ledger::held_names()
            .iter()
            .filter(|(held, _)| *held == name)
            .map(|(_, count)| *count)
            .sum()
    }

    /// Waits for `condition`, which becomes true once a worker has finished
    /// what it was doing. Time only bounds a failed test.
    fn wait_until(what: &str, condition: impl Fn() -> bool) {
        let limit = Instant::now() + Duration::from_secs(20);
        while !condition() {
            assert!(Instant::now() < limit, "{what} never happened");
            std::thread::yield_now();
        }
    }

    #[test]
    fn a_queued_lane_job_holds_a_token_until_it_has_posted_its_result() {
        let lane = NativeExecution.lane("ledger-test").unwrap();
        let (release, gate) = mpsc::channel::<()>();
        let (running, started) = mpsc::channel::<()>();
        let (post, inbox) = mpsc::channel::<&str>();
        let line = line!() + 1;
        assert!(lane.push(Box::new(move || {
            running.send(()).unwrap();
            gate.recv().unwrap();
            post.send("result").unwrap();
        })));
        started.recv().unwrap();
        assert_eq!(held("lane.push", line), 1, "held while the job runs");
        release.send(()).unwrap();
        assert_eq!(inbox.recv().unwrap(), "result");
        wait_until("the lane job's token ends", || held("lane.push", line) == 0);
    }

    #[test]
    fn a_job_queued_behind_another_holds_its_token_while_it_waits() {
        let lane = NativeExecution.lane("ledger-test").unwrap();
        let (release, gate) = mpsc::channel::<()>();
        let (running, started) = mpsc::channel::<()>();
        assert!(lane.push(Box::new(move || {
            running.send(()).unwrap();
            gate.recv().unwrap();
        })));
        started.recv().unwrap();
        let (done, finished) = mpsc::channel::<()>();
        let line = line!() + 1;
        assert!(lane.push(Box::new(move || done.send(()).unwrap())));
        assert_eq!(held("lane.push", line), 1, "waiting behind a job that runs");
        release.send(()).unwrap();
        finished.recv().unwrap();
        wait_until("the token ends", || held("lane.push", line) == 0);
    }

    #[test]
    fn a_spawned_task_holds_a_token_until_it_ends() {
        let tasks = NativeExecution.tasks();
        let (release, gate) = futures_channel::oneshot::channel::<()>();
        let (post, inbox) = mpsc::channel::<&str>();
        let line = line!() + 1;
        tasks.spawn(Box::pin(async move {
            gate.await.unwrap();
            post.send("result").unwrap();
        }));
        assert_eq!(held("tasks.spawn", line), 1, "held while the task waits");
        release.send(()).unwrap();
        assert_eq!(inbox.recv().unwrap(), "result");
        wait_until("the task's token ends", || held("tasks.spawn", line) == 0);
    }

    #[test]
    fn a_blocking_job_holds_a_token_until_it_ends() {
        let tasks = NativeExecution.tasks();
        let (release, gate) = mpsc::channel::<()>();
        let (post, inbox) = mpsc::channel::<&str>();
        let line = line!() + 1;
        tasks.spawn_blocking(Box::new(move || {
            gate.recv().unwrap();
            post.send("result").unwrap();
        }));
        assert_eq!(held("tasks.spawn_blocking", line), 1);
        release.send(()).unwrap();
        assert_eq!(inbox.recv().unwrap(), "result");
        wait_until("the blocking job's token ends", || {
            held("tasks.spawn_blocking", line) == 0
        });
    }

    #[test]
    fn a_delay_holds_a_token_until_it_is_dropped() {
        let tasks = NativeExecution.tasks();
        let line = line!() + 1;
        let delay = tasks.delay(Duration::from_secs(3600));
        assert_eq!(held("tasks.delay", line), 1);
        drop(delay);
        assert_eq!(held("tasks.delay", line), 0);
    }

    #[test]
    fn a_refresh_job_holds_a_token_from_the_queue_until_it_ends() {
        let pool = crate::workers::Pool::standard(&NativeExecution);
        let (release, gate) = mpsc::channel::<()>();
        let (post, inbox) = mpsc::channel::<&str>();
        let line = line!() + 1;
        assert!(pool.submit(
            true,
            Box::new(move || {
                gate.recv().unwrap();
                post.send("result").unwrap();
            })
        ));
        assert_eq!(held("workers.submit", line), 1);
        release.send(()).unwrap();
        assert_eq!(inbox.recv().unwrap(), "result");
        wait_until("the refresh job's token ends", || {
            held("workers.submit", line) == 0
        });
    }

    #[test]
    fn work_the_pool_refuses_holds_no_token() {
        struct NoWorkers;
        impl Execution for NoWorkers {
            fn lane(&self, name: &'static str) -> std::io::Result<Box<dyn Lane>> {
                NativeExecution.lane(name)
            }
            fn worker(&self, _: String, _: crate::execution::Job) -> std::io::Result<()> {
                Err(std::io::Error::other("synthetic: no workers"))
            }
            fn tasks(&self) -> Box<dyn Tasks> {
                NativeExecution.tasks()
            }
        }
        let pool = crate::workers::Pool::standard(&NoWorkers);
        let line = line!() + 1;
        assert!(!pool.submit(true, Box::new(|| ())));
        assert_eq!(held("workers.submit", line), 0);
    }
}
