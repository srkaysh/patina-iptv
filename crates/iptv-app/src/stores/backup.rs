//! Backup export, restore scheduling, picker availability, and restore-review
//! confirmation store.
//!
//! Owns the private reactive `Pickers` and `RestoreReview` signals, talks to
//! the runtime and native document/dialog host through [`BackupPort`], and
//! coordinates cross-owner steps through [`BackupHooks`].

use std::any::Any;
use std::cell::Cell;
use std::rc::Rc;

use futures_channel::oneshot;
use iptv_core::capabilities::Platform;
use iptv_nav::Action;
use nsh_core::prelude::*;

use crate::stores::ports::{BoxFuture, NoticePort, StoreNotice, TaskPort};

/// The document pickers a device has: one that creates a file (export)
/// and one that opens one (import). Each backup action is offered only
/// where its picker is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pickers {
    pub create: bool,
    pub open: bool,
}

impl Pickers {
    pub const NONE: Pickers = Pickers {
        create: false,
        open: false,
    };
    pub const BOTH: Pickers = Pickers {
        create: true,
        open: true,
    };

    /// What `platform` has before (or without) asking the device.
    pub const fn of(platform: Platform) -> Pickers {
        match platform {
            // NSH's save and open dialogs.
            Platform::Linux | Platform::Macos | Platform::Windows => Pickers::BOTH,
            // The iPad's document transport is unfinished: no backup rows
            // until it works.
            Platform::Ipad => Pickers::NONE,
            // Android's host says which pickers resolve (`tv.backup`'s
            // `pickers` event); none until it answers.
            Platform::Android | Platform::Unknown => Pickers::NONE,
        }
    }
}

/// Settings can review a pending restore even when it cannot open a new file.
pub(crate) fn settings_offer(
    key: &str,
    pickers: Pickers,
    restore_is_pending: impl FnOnce() -> bool,
) -> bool {
    match key {
        "general.backup" => pickers.create,
        _ => pickers.open || restore_is_pending(),
    }
}

#[cfg(feature = "test-support")]
static PICKERS_FOR_TEST: std::sync::Mutex<Option<Pickers>> = std::sync::Mutex::new(None);

/// The pickers apps started from now on have, whatever their platform
/// (headless tests: a device without one, or the iPad's).
#[cfg(feature = "test-support")]
pub fn set_pickers_for_test(pickers: Pickers) {
    *PICKERS_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(pickers);
}

#[cfg(feature = "test-support")]
pub(crate) fn test_pickers_override() -> Option<Pickers> {
    *PICKERS_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Choice focused on the restore-review confirmation page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RestoreChoice {
    Schedule,
    Cancel,
}

/// Choice returned by the pending-restore native dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingRestoreAction {
    Keep,
    Cancel,
    Replace,
}

/// Outcome of saving an exported backup archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExportOutcome {
    Saved,
    Canceled,
    Failed,
}

/// Outcome of staging a chosen restore archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StageOutcome {
    Scheduled,
    Rejected,
    Failed,
}

/// File chosen by the host's document picker for import.
/// Holds the host's opaque RAII handle so any temporary copy stays alive until
/// staging finishes or is canceled.
pub(crate) struct SelectedBackup {
    pub(crate) unnamed_tivimate: bool,
    pub(crate) name: Option<String>,
    pub(crate) payload: Box<dyn Any>,
}

/// Exclusive runtime backup operation guard held across async steps.
pub(crate) trait BackupSession {
    fn save_export(self: Box<Self>) -> BoxFuture<ExportOutcome>;
    fn cancel_scheduled(self: Box<Self>) -> BoxFuture<bool>;
    fn import_tivimate(self: Box<Self>, payload: Box<dyn Any>) -> BoxFuture<bool>;
    fn stage_restore(self: Box<Self>, payload: Box<dyn Any>) -> BoxFuture<StageOutcome>;
}

/// Narrow runtime + document/dialog host port for backups.
pub(crate) trait BackupPort {
    fn initial_pickers(&self) -> Pickers;
    fn has_workers(&self) -> bool;
    fn is_android(&self) -> bool;
    fn restore_is_pending(&self) -> bool;
    fn probe_pickers(&self);
    fn begin_backup(&self) -> Option<Box<dyn BackupSession>>;
    fn flush_favorites(&self) -> BoxFuture<bool>;
    fn confirm_export_dialog(&self) -> BoxFuture<bool>;
    fn pending_restore_dialog(&self, can_replace: bool) -> BoxFuture<PendingRestoreAction>;
    fn select_import(&self) -> BoxFuture<Option<SelectedBackup>>;
    fn offer_restart(&self) -> BoxFuture<()>;
}

/// Cross-owner callbacks wired by the composition root.
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct BackupHooks {
    pub(crate) request_settings_access: Rc<dyn Fn(Box<dyn FnOnce()>)>,
    pub(crate) on_imported: Rc<dyn Fn()>,
    pub(crate) on_settings_changed: Rc<dyn Fn()>,
}

impl Default for BackupHooks {
    fn default() -> Self {
        Self {
            request_settings_access: Rc::new(|done| done()),
            on_imported: Rc::new(|| {}),
            on_settings_changed: Rc::new(|| {}),
        }
    }
}

/// Read-only projection for the restore-review confirmation page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RestoreReviewView {
    pub(crate) filename: Option<String>,
    pub(crate) focus: RestoreChoice,
    pub(crate) reveal: bool,
    pub(crate) scroll_seq: u64,
    pub(crate) scroll_dir: i8,
}

#[derive(Clone)]
struct ReviewState {
    id: u64,
    filename: Option<String>,
    focus: RestoreChoice,
    reveal: bool,
    scroll_seq: u64,
    scroll_dir: i8,
    response: Rc<Cell<Option<oneshot::Sender<RestoreChoice>>>>,
}

struct Deps {
    port: Rc<dyn BackupPort>,
    tasks: Rc<dyn TaskPort>,
    notices: Rc<dyn NoticePort>,
    hooks: BackupHooks,
}

/// Per-window backup and restore-review feature store.
#[derive(Clone, Copy)]
pub(crate) struct BackupStore {
    owner: Owner,
    pickers: Signal<Pickers>,
    review: Signal<Option<ReviewState>>,
    next_review: Signal<u64>,
    deps: Stored<Rc<Deps>>,
}

impl BackupStore {
    pub(crate) fn new(
        port: impl BackupPort + 'static,
        tasks: impl TaskPort + 'static,
        notices: impl NoticePort + 'static,
        hooks: BackupHooks,
    ) -> Self {
        let initial = port.initial_pickers();
        Self {
            owner: Owner::current(),
            pickers: signal(initial),
            next_review: signal(0),
            review: nsh_core::element::signal_with(None, nsh_core::element::SignalEquals::Never),
            deps: stored(Rc::new(Deps {
                port: Rc::new(port),
                tasks: Rc::new(tasks),
                notices: Rc::new(notices),
                hooks,
            })),
        }
    }

    pub(crate) fn is_open(self) -> bool {
        self.owner.is_live() && self.review.with(Option::is_some)
    }

    pub(crate) fn pickers(self) -> Pickers {
        if !self.owner.is_live() {
            return Pickers::NONE;
        }
        self.pickers.get()
    }

    pub(crate) fn picks_files(self) -> bool {
        #[cfg(feature = "test-support")]
        if let Some(pickers) = test_pickers_override() {
            return pickers.open;
        }
        if !self.owner.is_live() {
            return false;
        }
        !self.deps().port.is_android() || self.pickers.get().open
    }

    pub(crate) fn offered(self, key: &str) -> bool {
        if !self.owner.is_live() {
            return false;
        }
        let port = &self.deps().port;
        if !port.has_workers() {
            return false;
        }
        settings_offer(key, self.pickers.get(), || port.restore_is_pending())
    }

    pub(crate) fn available(self) -> bool {
        self.offered("general.restore")
    }

    pub(crate) fn probe_pickers(self) {
        if !self.owner.is_live() {
            return;
        }
        self.deps().port.probe_pickers();
    }

    pub(crate) fn report_pickers(self, create: bool, open: bool) -> Option<(Pickers, bool)> {
        if !self.owner.is_live() {
            return None;
        }
        let deps = self.deps();
        if !deps.port.is_android() {
            return None;
        }
        let found = Pickers { create, open };
        if self.pickers.get_untracked() != found {
            self.pickers.set(found);
            return Some((found, self.available()));
        }
        None
    }

    pub(crate) fn export(self) {
        if !self.owner.is_live() {
            return;
        }
        let deps = self.deps();
        let port = Rc::clone(&deps.port);
        let notices = Rc::clone(&deps.notices);
        deps.tasks.spawn(Box::pin(async move {
            if !self.owner.is_live() {
                return;
            }
            let Some(session) = port.begin_backup() else {
                return;
            };
            if !port.confirm_export_dialog().await || !self.owner.is_live() {
                return;
            }
            let flushed = port.flush_favorites().await;
            if !self.owner.is_live() {
                return;
            }
            if !flushed {
                notices.notify(StoreNotice::RecentChannelChangesSaveFailed);
                return;
            }
            notices.notify(StoreNotice::BackupWriting);
            let result = session.save_export().await;
            if !self.owner.is_live() {
                return;
            }
            match result {
                ExportOutcome::Saved => notices.notify(StoreNotice::BackupSaved),
                ExportOutcome::Canceled => notices.notify(StoreNotice::BackupCanceled),
                ExportOutcome::Failed => {}
            }
        }));
    }

    pub(crate) fn request_restore(self) {
        if !self.owner.is_live() || !self.available() {
            return;
        }
        let deps = self.deps();
        (deps.hooks.request_settings_access)(Box::new(move || self.run_restore()));
    }

    pub(crate) fn review_id(self) -> Option<u64> {
        if !self.owner.is_live() {
            return None;
        }
        self.review.with(|review| review.as_ref().map(|r| r.id))
    }

    pub(crate) fn back(self) -> bool {
        untracked(|| self.review_id()).is_some_and(|id| self.choose(id, RestoreChoice::Cancel))
    }

    /// The same filename can be picked twice. Only the controls rendered for
    /// this review may consume its one-shot reply.
    pub(crate) fn choose(self, id: u64, choice: RestoreChoice) -> bool {
        if !self.owner.is_live() {
            return false;
        }
        let response = self.review.with_untracked(|review| {
            review
                .as_ref()
                .filter(|review| review.id == id)
                .and_then(|review| review.response.take())
        });
        if let Some(response) = response {
            self.review.set(None);
            let _ = response.send(choice);
            true
        } else {
            false
        }
    }

    pub(crate) fn key(self, action: Action) {
        if !self.owner.is_live() {
            return;
        }
        let Some((id, current_focus)) = self
            .review
            .with_untracked(|review| review.as_ref().map(|r| (r.id, r.focus)))
        else {
            return;
        };
        let choice = match action {
            Action::MoveUp if current_focus == RestoreChoice::Schedule => {
                self.scroll(-1);
                return;
            }
            Action::MoveDown if current_focus == RestoreChoice::Cancel => {
                self.scroll(1);
                return;
            }
            Action::MoveLeft | Action::MoveUp => RestoreChoice::Schedule,
            Action::MoveRight | Action::MoveDown => RestoreChoice::Cancel,
            Action::Select => {
                self.choose(id, current_focus);
                return;
            }
            Action::Back => {
                self.back();
                return;
            }
            _ => return,
        };
        self.review.update(|review| {
            if let Some(review) = review {
                review.focus = choice;
                review.reveal = true;
            }
        });
    }

    pub(crate) fn view(self) -> Option<RestoreReviewView> {
        if !self.owner.is_live() {
            return None;
        }
        self.review.with(|review| {
            let r = review.as_ref()?;
            Some(RestoreReviewView {
                filename: r.filename.clone(),
                focus: r.focus,
                reveal: r.reveal,
                scroll_seq: r.scroll_seq,
                scroll_dir: r.scroll_dir,
            })
        })
    }

    fn deps(self) -> Rc<Deps> {
        self.deps.with(|d| Rc::clone(d))
    }

    fn scroll(self, direction: i8) {
        self.review.update(|review| {
            if let Some(review) = review {
                review.reveal = false;
                review.scroll_seq += 1;
                review.scroll_dir = direction;
            }
        });
    }

    fn run_restore(self) {
        if !self.owner.is_live() {
            return;
        }
        let deps = self.deps();
        let port = Rc::clone(&deps.port);
        let notices = Rc::clone(&deps.notices);
        let on_settings_changed = Rc::clone(&deps.hooks.on_settings_changed);
        deps.tasks.spawn(Box::pin(async move {
            if !self.owner.is_live() {
                return;
            }
            let Some(session) = port.begin_backup() else {
                return;
            };
            if port.restore_is_pending() {
                let can_replace = self.pickers.get_untracked().open;
                let action = port.pending_restore_dialog(can_replace).await;
                if !self.owner.is_live() {
                    return;
                }
                match action {
                    PendingRestoreAction::Cancel => {
                        let ok = session.cancel_scheduled().await;
                        if !self.owner.is_live() {
                            return;
                        }
                        on_settings_changed();
                        if ok {
                            notices.notify(StoreNotice::BackupRestoreCanceled);
                        }
                        return;
                    }
                    PendingRestoreAction::Replace if !can_replace => return,
                    PendingRestoreAction::Replace => {}
                    PendingRestoreAction::Keep => {
                        port.offer_restart().await;
                        return;
                    }
                }
            }
            if !self.pickers.get_untracked().open {
                return;
            }
            let Some(mut file) = port.select_import().await else {
                return;
            };
            if !self.owner.is_live() {
                return;
            }
            if file.unnamed_tivimate
                || file
                    .name
                    .as_deref()
                    .and_then(|name| name.rsplit_once('.'))
                    .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("tmb"))
            {
                notices.notify(StoreNotice::BackupChecking);
                if session.import_tivimate(file.payload).await && self.owner.is_live() {
                    (self.deps().hooks.on_imported)();
                }
                return;
            }
            if !self.confirm_review(file.name.take()).await || !self.owner.is_live() {
                return;
            }
            notices.notify(StoreNotice::BackupChecking);
            let outcome = session.stage_restore(file.payload).await;
            if !self.owner.is_live() {
                return;
            }
            on_settings_changed();
            if outcome == StageOutcome::Scheduled {
                notices.notify(StoreNotice::BackupRestoreScheduled);
                port.offer_restart().await;
            }
        }));
    }

    async fn confirm_review(self, filename: Option<String>) -> bool {
        if !self.owner.is_live() {
            return false;
        }
        let (response, answer) = oneshot::channel();
        let id = self.next_review.get_untracked().wrapping_add(1);
        self.next_review.set(id);
        self.review.set(Some(ReviewState {
            id,
            filename,
            focus: RestoreChoice::Cancel,
            reveal: false,
            scroll_seq: 0,
            scroll_dir: 0,
            response: Rc::new(Cell::new(Some(response))),
        }));
        answer
            .await
            .is_ok_and(|choice| choice == RestoreChoice::Schedule)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::task::{Context, Waker};

    #[derive(Default)]
    struct FakeState {
        pickers: Pickers,
        android: bool,
        pending: bool,
        notices: Vec<StoreNotice>,
        exported: usize,
        staged: Vec<PathBuf>,
        restarted: usize,
        settings_refreshed: usize,
    }

    struct FakeSession(Rc<RefCell<FakeState>>);

    impl BackupSession for FakeSession {
        fn save_export(self: Box<Self>) -> BoxFuture<ExportOutcome> {
            self.0.borrow_mut().exported += 1;
            Box::pin(async { ExportOutcome::Saved })
        }
        fn cancel_scheduled(self: Box<Self>) -> BoxFuture<bool> {
            self.0.borrow_mut().pending = false;
            Box::pin(async { true })
        }
        fn import_tivimate(self: Box<Self>, _: Box<dyn Any>) -> BoxFuture<bool> {
            panic!("expected a Patina archive")
        }
        fn stage_restore(self: Box<Self>, payload: Box<dyn Any>) -> BoxFuture<StageOutcome> {
            let path = *payload.downcast::<PathBuf>().expect("fake path payload");
            self.0.borrow_mut().staged.push(path);
            Box::pin(async { StageOutcome::Scheduled })
        }
    }

    struct FakePort(Rc<RefCell<FakeState>>);

    impl BackupPort for FakePort {
        fn initial_pickers(&self) -> Pickers {
            self.0.borrow().pickers
        }
        fn has_workers(&self) -> bool {
            true
        }
        fn is_android(&self) -> bool {
            self.0.borrow().android
        }
        fn restore_is_pending(&self) -> bool {
            self.0.borrow().pending
        }
        fn probe_pickers(&self) {}
        fn begin_backup(&self) -> Option<Box<dyn BackupSession>> {
            Some(Box::new(FakeSession(Rc::clone(&self.0))))
        }
        fn flush_favorites(&self) -> BoxFuture<bool> {
            Box::pin(async { true })
        }
        fn confirm_export_dialog(&self) -> BoxFuture<bool> {
            Box::pin(async { true })
        }
        fn pending_restore_dialog(&self, _can_replace: bool) -> BoxFuture<PendingRestoreAction> {
            Box::pin(async { PendingRestoreAction::Cancel })
        }
        fn select_import(&self) -> BoxFuture<Option<SelectedBackup>> {
            Box::pin(async {
                Some(SelectedBackup {
                    unnamed_tivimate: false,
                    name: Some("synth.patina".into()),
                    payload: Box::new(PathBuf::from("/tmp/synth.patina")),
                })
            })
        }
        fn offer_restart(&self) -> BoxFuture<()> {
            self.0.borrow_mut().restarted += 1;
            Box::pin(async {})
        }
    }

    struct FakeNotices(Rc<RefCell<FakeState>>);
    impl NoticePort for FakeNotices {
        fn notify(&self, notice: StoreNotice) {
            self.0.borrow_mut().notices.push(notice);
        }
    }

    struct QueueTasks(Rc<RefCell<Vec<BoxFuture<()>>>>);
    impl TaskPort for QueueTasks {
        fn spawn(&self, task: BoxFuture<()>) {
            self.0.borrow_mut().push(task);
        }
    }

    fn poll_all(queue: &Rc<RefCell<Vec<BoxFuture<()>>>>) {
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut tasks = std::mem::take(&mut *queue.borrow_mut());
        tasks.retain_mut(|fut| fut.as_mut().poll(&mut cx).is_pending());
        queue.borrow_mut().extend(tasks);
    }

    #[test]
    fn export_and_restore_review_flow_updates_state_and_emits_notices() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = Rc::new(RefCell::new(FakeState {
            pickers: Pickers::BOTH,
            ..Default::default()
        }));
        let queue = Rc::new(RefCell::new(Vec::new()));
        let s_ref = Rc::clone(&state);
        let hooks = BackupHooks {
            on_settings_changed: Rc::new(move || s_ref.borrow_mut().settings_refreshed += 1),
            ..Default::default()
        };
        let (root, ()) = nsh_core::element::create_root(|| {
            let store = BackupStore::new(
                FakePort(Rc::clone(&state)),
                QueueTasks(Rc::clone(&queue)),
                FakeNotices(Rc::clone(&state)),
                hooks,
            );
            assert!(store.offered("general.backup"));
            assert!(store.available());

            store.export();
            poll_all(&queue);
            assert_eq!(state.borrow().exported, 1);
            assert_eq!(
                state.borrow().notices,
                vec![StoreNotice::BackupWriting, StoreNotice::BackupSaved]
            );

            // Restore opens the review page, waits for Schedule, then stages and offers restart.
            store.request_restore();
            poll_all(&queue);
            assert!(store.is_open());
            let view = store.view().unwrap();
            assert_eq!(view.filename.as_deref(), Some("synth.patina"));
            assert_eq!(view.focus, RestoreChoice::Cancel);

            store.key(Action::MoveLeft);
            assert_eq!(store.view().unwrap().focus, RestoreChoice::Schedule);
            store.key(Action::Select);
            assert!(!store.is_open());

            poll_all(&queue);
            assert_eq!(
                state.borrow().staged,
                vec![PathBuf::from("/tmp/synth.patina")]
            );
            assert_eq!(state.borrow().restarted, 1);
            assert_eq!(state.borrow().settings_refreshed, 1);
        });
        root.dispose();
    }
}
