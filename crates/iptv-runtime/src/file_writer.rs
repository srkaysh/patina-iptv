//! The app's small files (settings, each playlist's last channel) are
//! written by one background worker of the execution port, never on the UI
//! thread: a zap or a settings change only queues the new content. A host
//! that keeps the files itself (a browser, [`crate::file_host`]) is handed
//! each write instead, and answers reads; a host with neither has no file
//! writer: writes answer that nothing was published.
//!
//! - **Latest wins.** A file with a write still queued takes the newer
//!   content in its place; the older one is never written. Every caller
//!   waiting on either hears the result of the write that happened.
//! - **Atomic and private.** Content goes to a temporary sibling
//!   (owner-only on Unix), is synced, renamed over the file, and the
//!   directory is synced, so a crash leaves the old file or the new one.
//! - **Read your writes.** [`read`] answers queued content before the disk.
//! - **Flushed on the way out.** The app's teardown, its move to the
//!   background and the Android activity's `onStop` wait (bounded) for
//!   queued writes ([`flush`]).
//!
//! Logs name neither paths nor content.

use crate::time::Instant;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use futures_channel::oneshot;
use iptv_import::work_ledger::{self, Token};

/// Why a write did not complete as asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteError {
    /// Nothing was published; the previous file is still in place.
    Storage(io::ErrorKind),
    /// Published, but the directory could not be synced: the new file is
    /// what a restart reads unless the device loses power first.
    Durability(io::ErrorKind),
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Storage(kind) => write!(f, "could not write ({kind})"),
            Self::Durability(kind) => write!(f, "written, but not synced ({kind})"),
        }
    }
}

/// The answer to a queued write, and the work-ledger token that stays held
/// until whoever awaits the write has received it.
type Reply = oneshot::Sender<(Result<(), WriteError>, Token)>;

/// What to leave at a path: bytes, or no file.
type Content = Option<Vec<u8>>;

/// A native file shared by independent writers can serialize publication on
/// the worker. Keep the ordinary queued bytes available for read-your-writes.
pub(crate) type Publication = Box<dyn FnOnce(&Path, &[u8]) -> Result<(), WriteError> + Send>;

struct Entry {
    publication: Option<Publication>,
    content: Content,
    /// Each waiter with its token: the token travels with the answer, so
    /// it is held from the queue until the awaiting future has the result,
    /// not until the write's I/O returns.
    waiters: Vec<(Reply, Token)>,
}

#[derive(Default)]
struct Queue {
    closed: bool,
    entries: HashMap<PathBuf, Entry>,
    order: VecDeque<PathBuf>,
    /// The write in progress, still answered by [`read`].
    writing: Option<(PathBuf, Content)>,
}

struct Writer {
    queue: Mutex<Queue>,
    /// Work was queued.
    ready: Condvar,
    /// The queue ran empty.
    idle: Condvar,
    #[cfg(feature = "test-support")]
    pause: Mutex<Option<Arc<crate::testing::GateState>>>,
}

pub(crate) struct Files {
    closed: std::sync::atomic::AtomicBool,
    writer: OnceLock<Arc<Writer>>,
    execution: Arc<dyn crate::execution::Execution>,
    /// Keeps the files in place of the writer and the disk.
    host: Option<Arc<dyn crate::file_host::FileHost>>,
}
impl Files {
    pub(crate) fn new(
        execution: Arc<dyn crate::execution::Execution>,
        host: Option<Arc<dyn crate::file_host::FileHost>>,
    ) -> Self {
        Self {
            closed: Default::default(),
            writer: OnceLock::new(),
            execution,
            host,
        }
    }

    /// Writes can be saved: by the host that keeps the files, or by the
    /// file writer, which needs a worker.
    pub(crate) fn can_write(&self) -> bool {
        self.host.is_some() || self.execution.has_workers()
    }

    fn writer(&self) -> Arc<Writer> {
        let writer = self
            .writer
            .get_or_init(|| {
                let writer = Arc::new(Writer {
                    queue: Mutex::default(),
                    ready: Condvar::new(),
                    idle: Condvar::new(),
                    #[cfg(feature = "test-support")]
                    pause: Mutex::default(),
                });
                let work = writer.clone();
                if let Err(error) = self
                    .execution
                    .worker("iptv-files".into(), Box::new(move || run(&work)))
                {
                    // Every write answers that nothing was published.
                    log::error!("iptv files: cannot start the file writer: {error}");
                    lock(&writer).closed = true;
                }
                writer
            })
            .clone();
        if self.closed.load(std::sync::atomic::Ordering::Acquire) {
            lock(&writer).closed = true;
            writer.ready.notify_all();
        }
        writer
    }
    pub(crate) fn close(&self) {
        self.closed
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(writer) = self.writer.get() {
            lock(writer).closed = true;
            writer.ready.notify_all();
        }
    }
}
impl Drop for Files {
    fn drop(&mut self) {
        self.close();
    }
}
fn lock(writer: &Writer) -> MutexGuard<'_, Queue> {
    // Only this module's bookkeeping runs under the lock (no IO), so a
    // panic elsewhere cannot leave it half-updated.
    writer.queue.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Files {
    #[cfg(feature = "test-support")]
    pub(crate) fn hold_write(&self) -> crate::TestGate {
        let gate = crate::TestGate::new();
        *self.writer().pause.lock().unwrap() = Some(gate.0.clone());
        gate
    }
    /// Queues `bytes` for `path`; the future answers when they (or newer
    /// content for the same path) are on disk. Dropping it does not cancel
    /// the write.
    #[cfg_attr(feature = "work-ledger", track_caller)]
    pub(crate) fn write(
        &self,
        path: PathBuf,
        bytes: Vec<u8>,
    ) -> impl Future<Output = Result<(), WriteError>> + 'static {
        self.submit(path, Some(bytes), None)
    }

    #[cfg_attr(feature = "work-ledger", track_caller)]
    pub(crate) fn write_with(
        &self,
        path: PathBuf,
        bytes: Vec<u8>,
        publication: Option<Publication>,
    ) -> impl Future<Output = Result<(), WriteError>> + 'static {
        self.submit(path, Some(bytes), publication)
    }

    /// Queues the removal of `path` behind any write queued for it.
    #[cfg_attr(feature = "work-ledger", track_caller)]
    pub(crate) fn remove(
        &self,
        path: PathBuf,
    ) -> impl Future<Output = Result<(), WriteError>> + 'static {
        self.submit(path, None, None)
    }

    #[cfg_attr(feature = "work-ledger", track_caller)]
    fn submit(
        &self,
        path: PathBuf,
        content: Content,
        publication: Option<Publication>,
    ) -> impl Future<Output = Result<(), WriteError>> + 'static {
        // Held from the call until the awaiting future has the answer.
        let held = work_ledger::begin_here("file_writer.write");
        enum Answer {
            /// The host's answer, with the token: a host stores the write
            /// later too, and the work is in flight until it answers.
            Host(crate::file_host::Stored, Token),
            Writer(oneshot::Receiver<(Result<(), WriteError>, Token)>),
            Closed,
        }
        let answer = if let Some(host) = &self.host {
            if self.closed.load(std::sync::atomic::Ordering::Acquire) {
                Answer::Closed
            } else {
                Answer::Host(host.write(&path, content), held)
            }
        } else {
            Answer::Writer(self.queue(path, content, publication, held))
        };
        async move {
            match answer {
                // Delivered (or dropped unanswered): the token drops with
                // this arm.
                Answer::Host(stored, _held) => match stored.await {
                    true => Ok(()),
                    false => Err(WriteError::Storage(io::ErrorKind::Other)),
                },
                Answer::Writer(answer) => match answer.await {
                    // Delivered: the token drops with the answer's envelope.
                    Ok((result, _delivered)) => result,
                    Err(_) => Err(WriteError::Storage(io::ErrorKind::Interrupted)),
                },
                Answer::Closed => Err(WriteError::Storage(io::ErrorKind::Interrupted)),
            }
        }
    }

    /// Queues `content` for `path` on the file writer.
    fn queue(
        &self,
        path: PathBuf,
        content: Content,
        publication: Option<Publication>,
        held: Token,
    ) -> oneshot::Receiver<(Result<(), WriteError>, Token)> {
        let (reply, answer) = oneshot::channel();
        let writer = self.writer();
        {
            let mut queue = lock(&writer);
            if queue.closed {
                let _ = reply.send((Err(WriteError::Storage(io::ErrorKind::Interrupted)), held));
            } else if let Some(entry) = queue.entries.get_mut(&path) {
                entry.content = content;
                entry.publication = publication;
                entry.waiters.push((reply, held));
            } else {
                queue.order.push_back(path.clone());
                queue.entries.insert(
                    path,
                    Entry {
                        publication,
                        content,
                        waiters: vec![(reply, held)],
                    },
                );
            }
        }
        writer.ready.notify_one();
        answer
    }

    /// The content `path` will have: queued content first, else the file.
    /// `None` for no file (or one that cannot be read).
    pub(crate) fn read(&self, path: &Path) -> Option<Vec<u8>> {
        self.read_limited(path, u64::MAX)
    }

    pub(crate) fn read_limited(&self, path: &Path, limit: u64) -> Option<Vec<u8>> {
        use std::io::Read;
        if let Some(host) = &self.host {
            return host.read(path).filter(|bytes| bytes.len() as u64 <= limit);
        }
        // Nothing was ever queued: no writer thread is started for a read.
        let queued = self.writer.get().and_then(|writer| {
            let queue = lock(writer);
            queue
                .entries
                .get(path)
                .map(|entry| entry.content.clone())
                .or_else(|| {
                    queue
                        .writing
                        .as_ref()
                        .filter(|(writing, _)| writing == path)
                        .map(|(_, content)| content.clone())
                })
        });
        match queued {
            Some(content) => content.filter(|bytes| bytes.len() as u64 <= limit),
            None => {
                if limit == u64::MAX {
                    return std::fs::read(path).ok();
                }
                let mut bytes = Vec::new();
                std::fs::File::open(path)
                    .ok()?
                    .take(limit.saturating_add(1))
                    .read_to_end(&mut bytes)
                    .ok()?;
                (bytes.len() as u64 <= limit).then_some(bytes)
            }
        }
    }

    /// Waits, at most `limit`, until every write queued so far is done.
    /// With a host that keeps the files there is nothing to wait for: it
    /// was handed every write, in order, and one thread cannot wait for
    /// its answers.
    pub(crate) fn flush(&self, limit: Duration) -> bool {
        let Some(writer) = self.writer.get() else {
            return true;
        };
        let deadline = Instant::now() + limit;
        let mut queue = lock(writer);
        while !queue.order.is_empty() || queue.writing.is_some() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            queue = writer
                .idle
                .wait_timeout(queue, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }
}

fn run(writer: &Writer) {
    loop {
        let (path, content, publication, waiters) = {
            let mut queue = lock(writer);
            loop {
                if let Some(path) = queue.order.pop_front()
                    && let Some(entry) = queue.entries.remove(&path)
                {
                    queue.writing = Some((path.clone(), entry.content.clone()));
                    break (path, entry.content, entry.publication, entry.waiters);
                }
                writer.idle.notify_all();
                if queue.closed {
                    return;
                }
                queue = writer
                    .ready
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        #[cfg(feature = "test-support")]
        {
            let pause = writer.pause.lock().unwrap().take();
            if let Some(pause) = pause {
                // Parked on a hold, the write holds no token.
                let _running: Vec<_> = waiters.iter().map(|(_, token)| token.running()).collect();
                pause.pause();
            }
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            match (&content, publication) {
                (Some(bytes), Some(commit)) => commit(&path, bytes),
                (Some(bytes), None) => publish(&path, bytes, sync_directory),
                (None, _) => unlink(&path),
            }
        }))
        .unwrap_or(Err(WriteError::Storage(io::ErrorKind::Other)));
        if let Err(error) = result {
            log::warn!("iptv files: a small file {error}");
        }
        lock(writer).writing = None;
        // Each token travels with its answer and is released when the
        // awaiting future has it (or at once if that future is gone).
        for (waiter, token) in waiters {
            let _ = waiter.send((result, token));
        }
    }
}

pub(crate) fn sync_directory(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Writes `bytes` to `path` through a synced temporary sibling, then syncs
/// the directory with `sync_directory`.
pub(crate) fn publish(
    path: &Path,
    bytes: &[u8],
    sync_directory: impl FnOnce(&Path) -> io::Result<()>,
) -> Result<(), WriteError> {
    let publish = || -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = temporary(path);
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    };
    publish().map_err(|e| WriteError::Storage(e.kind()))?;
    // The rename has published the new file. Failure here means uncertain
    // crash durability, not that the previous content remains on disk.
    if let Some(dir) = path.parent() {
        sync_directory(dir).map_err(|e| WriteError::Durability(e.kind()))?;
    }
    Ok(())
}

fn unlink(path: &Path) -> Result<(), WriteError> {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(WriteError::Storage(e.kind())),
    }
    if let Some(dir) = path.parent() {
        sync_directory(dir).map_err(|e| WriteError::Durability(e.kind()))?;
    }
    Ok(())
}

/// `settings.json` → `settings.json.tmp`.
pub(crate) fn temporary(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn the_latest_content_wins_and_reads_see_it_before_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(Arc::new(crate::native::execution::NativeExecution), None);
        let path = dir.path().join("nested").join("last_channel-1");
        let first = files.write(path.clone(), b"synthetic:1".to_vec());
        let second = files.write(path.clone(), b"synthetic:2".to_vec());
        assert_eq!(files.read(&path).as_deref(), Some(&b"synthetic:2"[..]));
        assert_eq!(block_on(first), Ok(()));
        assert_eq!(block_on(second), Ok(()));
        assert!(files.flush(Duration::from_secs(5)));
        assert_eq!(std::fs::read(&path).unwrap(), b"synthetic:2");
        assert!(!temporary(&path).exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let removed = files.remove(path.clone());
        assert_eq!(files.read(&path), None, "a queued removal reads as no file");
        assert_eq!(block_on(removed), Ok(()));
        assert!(!path.exists());
        assert_eq!(block_on(files.remove(path.clone())), Ok(()), "already gone");
    }

    /// How many tokens of writes started on `line` of this file are held.
    /// Other tests here write too, so only their own line is counted.
    #[cfg(feature = "work-ledger")]
    fn held_writes(line: u32) -> usize {
        let name = format!("file_writer.write@crates/iptv-runtime/src/file_writer.rs:{line}");
        work_ledger::held_names()
            .iter()
            .filter(|(held, _)| *held == name)
            .map(|(_, count)| *count)
            .sum()
    }

    #[cfg(feature = "work-ledger")]
    #[test]
    fn a_write_holds_its_token_until_the_answer_is_delivered_not_until_the_disk_is_done() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(Arc::new(crate::native::execution::NativeExecution), None);
        let path = dir.path().join("delivered");
        let line = line!() + 1;
        let answer = files.write(path.clone(), b"synthetic".to_vec());
        assert_eq!(held_writes(line), 1, "queued");
        // Every write queued so far is on disk and answered, but nobody has
        // received the answer: the work is not delivered.
        assert!(files.flush(Duration::from_secs(20)));
        assert_eq!(std::fs::read(&path).unwrap(), b"synthetic");
        assert_eq!(
            held_writes(line),
            1,
            "I/O is done, the answer is not delivered"
        );
        assert_eq!(block_on(answer), Ok(()));
        assert_eq!(held_writes(line), 0, "delivered");
    }

    #[cfg(feature = "work-ledger")]
    #[test]
    fn a_write_whose_future_is_dropped_still_ends_its_token_when_the_disk_is_done() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(Arc::new(crate::native::execution::NativeExecution), None);
        let line = line!() + 1;
        drop(files.write(dir.path().join("dropped"), b"x".to_vec()));
        assert!(files.flush(Duration::from_secs(20)));
        // The writer is idle once `writing` is cleared, just before it hands
        // each waiter its answer and token: the token ends right after.
        wait_until("the dropped write's token ends", || held_writes(line) == 0);
    }

    /// Waits for `condition`, which the writer makes true once it finished
    /// what it was doing. Time only bounds a failed test.
    #[cfg(feature = "work-ledger")]
    fn wait_until(what: &str, condition: impl Fn() -> bool) {
        let limit = std::time::Instant::now() + Duration::from_secs(20);
        while !condition() {
            assert!(std::time::Instant::now() < limit, "{what} never happened");
            std::thread::yield_now();
        }
    }

    #[cfg(feature = "work-ledger")]
    #[test]
    fn a_host_write_holds_its_token_until_the_host_answers() {
        struct Pending(Mutex<Option<futures_channel::oneshot::Receiver<bool>>>);
        impl crate::file_host::FileHost for Pending {
            fn read(&self, _: &Path) -> Option<Vec<u8>> {
                None
            }
            fn write(&self, _: &Path, _: Option<Vec<u8>>) -> crate::file_host::Stored {
                let answer = self.0.lock().unwrap().take().unwrap();
                Box::pin(async move { answer.await.unwrap_or(false) })
            }
        }
        let (store, stored) = futures_channel::oneshot::channel();
        let host = Arc::new(Pending(Mutex::new(Some(stored))));
        let files = Files::new(
            Arc::new(crate::native::execution::NativeExecution),
            Some(host),
        );
        let line = line!() + 1;
        let answer = files.write(PathBuf::from("synthetic/settings.json"), b"{}".to_vec());
        assert_eq!(held_writes(line), 1, "the host has not stored it");
        store.send(true).unwrap();
        assert_eq!(block_on(answer), Ok(()));
        assert_eq!(held_writes(line), 0, "delivered");

        let (store, stored) = futures_channel::oneshot::channel();
        let host = Arc::new(Pending(Mutex::new(Some(stored))));
        let files = Files::new(
            Arc::new(crate::native::execution::NativeExecution),
            Some(host),
        );
        let line = line!() + 1;
        drop(files.write(PathBuf::from("synthetic/dropped.json"), b"{}".to_vec()));
        assert_eq!(held_writes(line), 0, "nobody awaits the answer");
        drop(store);
    }

    #[cfg(all(feature = "work-ledger", feature = "test-support"))]
    #[test]
    fn a_write_parked_on_the_writer_hold_holds_no_token() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(Arc::new(crate::native::execution::NativeExecution), None);
        let hold = files.hold_write();
        let line = line!() + 1;
        let answer = files.write(dir.path().join("held"), b"x".to_vec());
        assert!(hold.wait_entered(Duration::from_secs(20)));
        assert_eq!(held_writes(line), 0, "tests read the screen during a hold");
        hold.release();
        assert_eq!(block_on(answer), Ok(()));
        assert_eq!(held_writes(line), 0);
    }

    #[test]
    fn a_failed_write_keeps_the_previous_file() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(Arc::new(crate::native::execution::NativeExecution), None);
        let path = dir.path().join("settings.json");
        assert_eq!(block_on(files.write(path.clone(), b"{}".to_vec())), Ok(()));
        // A directory where the temporary file goes: nothing is published.
        std::fs::create_dir(temporary(&path)).unwrap();
        let failed = block_on(files.write(path.clone(), b"{\"next\":1}".to_vec()));
        assert!(matches!(failed, Err(WriteError::Storage(_))), "{failed:?}");
        assert_eq!(std::fs::read(&path).unwrap(), b"{}");
        assert_eq!(files.read(&path).as_deref(), Some(&b"{}"[..]));
    }

    #[test]
    fn a_directory_sync_failure_still_publishes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let result = publish(&path, b"{}", |_| {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "synthetic directory sync failure",
            ))
        });
        assert_eq!(
            result,
            Err(WriteError::Durability(io::ErrorKind::Unsupported))
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"{}");
    }

    #[test]
    fn many_queued_writes_flush_in_order_per_file() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(Arc::new(crate::native::execution::NativeExecution), None);
        for round in 0..50 {
            for file in 0..4 {
                drop(files.write(
                    dir.path().join(format!("file-{file}")),
                    format!("{round}").into_bytes(),
                ));
            }
        }
        assert!(files.flush(Duration::from_secs(10)));
        for file in 0..4 {
            assert_eq!(
                std::fs::read_to_string(dir.path().join(format!("file-{file}"))).unwrap(),
                "49"
            );
        }
    }
}
