//! In-memory [`BackupPort`] fake and unit tests for [`BackupStore`].

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::{Context, Waker};

use futures_channel::oneshot;
use iptv_nav::Action;
use nsh_core::element::{Runtime, create_root};

use crate::stores::backup::{
    BackupHooks, BackupPort, BackupSession, BackupStore, ExportOutcome, PendingRestoreAction,
    Pickers, RestoreChoice, SelectedBackup, StageOutcome,
};
use crate::stores::ports::{BoxFuture, NoticePort, StoreNotice, TaskPort};

pub(crate) struct FakeBackupState {
    pub(crate) initial_pickers: Cell<Pickers>,
    pub(crate) has_workers: Cell<bool>,
    pub(crate) is_android: Cell<bool>,
    pub(crate) restore_pending: Cell<bool>,
    pending_reads: Cell<usize>,
    pending_reply: RefCell<Option<oneshot::Receiver<PendingRestoreAction>>>,
    pub(crate) allow_session: Cell<bool>,
    pub(crate) flush_ok: Cell<bool>,
    pub(crate) confirm_export: Cell<bool>,
    pub(crate) pending_action: Cell<PendingRestoreAction>,
    pub(crate) selected_name: RefCell<Option<String>>,
    pub(crate) export_outcome: Cell<ExportOutcome>,
    pub(crate) cancel_ok: Cell<bool>,
    pub(crate) stage_outcome: Cell<StageOutcome>,
    pub(crate) calls: RefCell<Vec<String>>,
    pub(crate) notices: RefCell<Vec<StoreNotice>>,
}

impl Default for FakeBackupState {
    fn default() -> Self {
        Self {
            initial_pickers: Cell::new(Pickers::BOTH),
            has_workers: Cell::new(true),
            is_android: Cell::new(false),
            restore_pending: Cell::new(false),
            pending_reads: Cell::new(0),
            pending_reply: RefCell::new(None),
            allow_session: Cell::new(true),
            flush_ok: Cell::new(true),
            confirm_export: Cell::new(true),
            pending_action: Cell::new(PendingRestoreAction::Keep),
            selected_name: RefCell::new(Some("backup.patina".to_owned())),
            export_outcome: Cell::new(ExportOutcome::Saved),
            cancel_ok: Cell::new(true),
            stage_outcome: Cell::new(StageOutcome::Scheduled),
            calls: RefCell::new(Vec::new()),
            notices: RefCell::new(Vec::new()),
        }
    }
}

struct FakeSession(Rc<FakeBackupState>);

impl BackupSession for FakeSession {
    fn save_export(self: Box<Self>) -> BoxFuture<ExportOutcome> {
        self.0.calls.borrow_mut().push("save_export".to_owned());
        let outcome = self.0.export_outcome.get();
        Box::pin(async move { outcome })
    }

    fn cancel_scheduled(self: Box<Self>) -> BoxFuture<bool> {
        self.0
            .calls
            .borrow_mut()
            .push("cancel_scheduled".to_owned());
        let ok = self.0.cancel_ok.get();
        Box::pin(async move { ok })
    }

    fn import_tivimate(self: Box<Self>, _: Box<dyn Any>) -> BoxFuture<bool> {
        self.0.calls.borrow_mut().push("import_tivimate".to_owned());
        Box::pin(async { true })
    }
    fn stage_restore(self: Box<Self>, _payload: Box<dyn Any>) -> BoxFuture<StageOutcome> {
        self.0.calls.borrow_mut().push("stage_restore".to_owned());
        let outcome = self.0.stage_outcome.get();
        Box::pin(async move { outcome })
    }
}

#[derive(Clone, Default)]
pub(crate) struct FakeBackupPort {
    pub(crate) state: Rc<FakeBackupState>,
}

impl BackupPort for FakeBackupPort {
    fn initial_pickers(&self) -> Pickers {
        self.state.initial_pickers.get()
    }
    fn has_workers(&self) -> bool {
        self.state.has_workers.get()
    }
    fn is_android(&self) -> bool {
        self.state.is_android.get()
    }
    fn restore_is_pending(&self) -> bool {
        self.state.pending_reads.update(|reads| reads + 1);
        self.state.restore_pending.get()
    }
    fn probe_pickers(&self) {
        self.state
            .calls
            .borrow_mut()
            .push("probe_pickers".to_owned());
    }
    fn begin_backup(&self) -> Option<Box<dyn BackupSession>> {
        self.state
            .calls
            .borrow_mut()
            .push("begin_backup".to_owned());
        self.state
            .allow_session
            .get()
            .then(|| Box::new(FakeSession(Rc::clone(&self.state))) as Box<dyn BackupSession>)
    }
    fn flush_favorites(&self) -> BoxFuture<bool> {
        self.state
            .calls
            .borrow_mut()
            .push("flush_favorites".to_owned());
        let ok = self.state.flush_ok.get();
        Box::pin(async move { ok })
    }
    fn confirm_export_dialog(&self) -> BoxFuture<bool> {
        self.state
            .calls
            .borrow_mut()
            .push("confirm_export_dialog".to_owned());
        let ok = self.state.confirm_export.get();
        Box::pin(async move { ok })
    }
    fn pending_restore_dialog(&self, can_replace: bool) -> BoxFuture<PendingRestoreAction> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("pending_restore_dialog({can_replace})"));
        if let Some(reply) = self.state.pending_reply.borrow_mut().take() {
            return Box::pin(async move { reply.await.expect("test answers the pending dialog") });
        }
        let act = self.state.pending_action.get();
        Box::pin(async move { act })
    }
    fn select_import(&self) -> BoxFuture<Option<SelectedBackup>> {
        self.state
            .calls
            .borrow_mut()
            .push("select_import".to_owned());
        let selected = self
            .state
            .selected_name
            .borrow()
            .clone()
            .map(|name| SelectedBackup {
                unnamed_tivimate: false,
                name: Some(name),
                payload: Box::new(()),
            });
        Box::pin(async move { selected })
    }
    fn offer_restart(&self) -> BoxFuture<()> {
        self.state
            .calls
            .borrow_mut()
            .push("offer_restart".to_owned());
        Box::pin(async {})
    }
}

struct QueueTasks(Rc<RefCell<Vec<BoxFuture<()>>>>);

impl TaskPort for QueueTasks {
    fn spawn(&self, mut task: BoxFuture<()>) {
        if task
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
        {
            self.0.borrow_mut().push(task);
        }
    }
}

impl QueueTasks {
    fn poll_all(&self) {
        let mut remaining = Vec::new();
        for mut task in self.0.borrow_mut().drain(..) {
            if task
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
            {
                remaining.push(task);
            }
        }
        *self.0.borrow_mut() = remaining;
    }
}

struct LogNotices(Rc<FakeBackupState>);

impl NoticePort for LogNotices {
    fn notify(&self, notice: StoreNotice) {
        self.0.notices.borrow_mut().push(notice);
    }
}

fn with_store(
    test: impl FnOnce(nsh_core::prelude::Owner, BackupStore, Rc<FakeBackupState>, QueueTasks),
) {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeBackupState::default());
    let pending = Rc::new(RefCell::new(Vec::new()));
    let tasks = QueueTasks(Rc::clone(&pending));
    let (owner, store) = create_root(|| {
        BackupStore::new(
            FakeBackupPort {
                state: Rc::clone(&state),
            },
            QueueTasks(Rc::clone(&pending)),
            LogNotices(Rc::clone(&state)),
            BackupHooks::default(),
        )
    });
    test(owner, store, state, tasks);
    owner.dispose();
}

#[test]
fn backup_pickers_and_export_lifecycle() {
    with_store(|_owner, store, state, _tasks| {
        assert_eq!(store.pickers(), Pickers::BOTH);
        assert!(store.picks_files());
        assert!(store.available());
        assert!(store.offered("general.backup"));
        assert!(store.offered("general.restore"));

        state.is_android.set(true);
        store.probe_pickers();
        assert_eq!(
            store.report_pickers(true, false),
            Some((
                Pickers {
                    create: true,
                    open: false
                },
                false
            ))
        );
        assert!(store.offered("general.backup"));
        assert!(!store.offered("general.restore"));

        store.export();
        assert!(state.calls.borrow().iter().any(|c| c == "save_export"));
        assert!(state.notices.borrow().contains(&StoreNotice::BackupSaved));
    });
}

#[test]
fn backup_restore_review_schedule_and_cancel_flows() {
    with_store(|_owner, store, state, tasks| {
        store.request_restore();
        assert!(store.is_open());
        let view = store.view().expect("restore review open");
        assert_eq!(view.filename.as_deref(), Some("backup.patina"));
        assert_eq!(view.focus, RestoreChoice::Cancel);

        // Move focus with keys, then schedule restore.
        store.key(Action::MoveLeft);
        assert_eq!(store.view().unwrap().focus, RestoreChoice::Schedule);
        assert!(store.choose(store.review_id().unwrap(), RestoreChoice::Schedule));
        tasks.poll_all();
        assert!(!store.is_open());
        assert!(state.calls.borrow().iter().any(|c| c == "stage_restore"));
        assert!(state.calls.borrow().iter().any(|c| c == "offer_restart"));

        // Second restore canceled via back() does not stage.
        state.calls.borrow_mut().clear();
        store.request_restore();
        assert!(store.is_open());
        assert!(store.back());
        tasks.poll_all();
        assert!(!store.is_open());
        assert!(!state.calls.borrow().iter().any(|c| c == "stage_restore"));
    });
}

#[test]
fn backup_stale_review_buttons_cannot_answer_a_reopened_file() {
    with_store(|_owner, store, state, tasks| {
        store.request_restore();
        let first = store.review_id().unwrap();
        assert!(store.back());
        tasks.poll_all();

        store.request_restore();
        let second = store.review_id().unwrap();
        assert_ne!(first, second);
        assert!(!store.choose(first, RestoreChoice::Schedule));
        assert!(!store.choose(first, RestoreChoice::Cancel));
        tasks.poll_all();
        assert_eq!(store.review_id(), Some(second));
        assert!(!state.calls.borrow().iter().any(|c| c == "stage_restore"));
        assert!(store.choose(second, RestoreChoice::Schedule));
        assert!(!store.choose(second, RestoreChoice::Schedule));
        tasks.poll_all();
        assert_eq!(
            state
                .calls
                .borrow()
                .iter()
                .filter(|c| *c == "stage_restore")
                .count(),
            1
        );
    });
}

#[test]
fn backup_settings_offers_use_current_pickers_and_read_pending_only_when_needed() {
    with_store(|_owner, store, state, _tasks| {
        state.is_android.set(true);
        for workers in [false, true] {
            state.has_workers.set(workers);
            for create in [false, true] {
                for open in [false, true] {
                    store.report_pickers(create, open);
                    for pending in [false, true] {
                        state.restore_pending.set(pending);
                        state.pending_reads.set(0);
                        assert_eq!(store.offered("general.backup"), workers && create);
                        assert_eq!(state.pending_reads.get(), 0);
                        assert_eq!(
                            store.offered("general.restore"),
                            workers && (open || pending)
                        );
                        assert_eq!(state.pending_reads.get(), usize::from(workers && !open));
                    }
                }
            }
        }
    });
}

#[test]
fn backup_losing_the_open_picker_while_reviewing_pending_restore_blocks_replace() {
    with_store(|_owner, store, state, tasks| {
        state.is_android.set(true);
        state.restore_pending.set(true);
        let (reply, pending) = oneshot::channel();
        *state.pending_reply.borrow_mut() = Some(pending);

        store.request_restore();
        assert_eq!(
            *state.calls.borrow(),
            ["begin_backup", "pending_restore_dialog(true)"]
        );
        assert_eq!(
            store.report_pickers(false, false),
            Some((Pickers::NONE, true))
        );
        assert!(!store.offered("general.backup"));
        assert!(store.offered("general.restore"));

        reply.send(PendingRestoreAction::Replace).unwrap();
        tasks.poll_all();
        assert!(tasks.0.borrow().is_empty(), "the Replace response finished");
        assert!(!store.is_open());
        assert_eq!(
            *state.calls.borrow(),
            ["begin_backup", "pending_restore_dialog(true)"]
        );

        state.pending_action.set(PendingRestoreAction::Keep);
        store.request_restore();
        assert_eq!(
            &state.calls.borrow()[2..],
            [
                "begin_backup",
                "pending_restore_dialog(false)",
                "offer_restart"
            ]
        );
        state.pending_action.set(PendingRestoreAction::Cancel);
        store.request_restore();
        assert_eq!(
            &state.calls.borrow()[5..],
            [
                "begin_backup",
                "pending_restore_dialog(false)",
                "cancel_scheduled"
            ]
        );
    });
}

#[test]
fn backup_without_a_picker_can_cancel_but_cannot_replace_a_pending_restore() {
    with_store(|_owner, store, state, _tasks| {
        state.is_android.set(true);
        state.restore_pending.set(true);
        assert_eq!(
            store.report_pickers(false, false),
            Some((Pickers::NONE, true))
        );
        state.pending_action.set(PendingRestoreAction::Replace);
        store.request_restore();
        assert!(!store.is_open());
        assert!(!state.calls.borrow().iter().any(|c| c == "select_import"));
        state.pending_action.set(PendingRestoreAction::Cancel);
        store.request_restore();
        assert!(state.calls.borrow().iter().any(|c| c == "cancel_scheduled"));
    });
}

#[test]
fn backup_disposed_owner_ignores_commands() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeBackupState::default());
    let pending = Rc::new(RefCell::new(Vec::new()));
    let (owner, store) = create_root(|| {
        BackupStore::new(
            FakeBackupPort {
                state: Rc::clone(&state),
            },
            QueueTasks(Rc::clone(&pending)),
            LogNotices(Rc::clone(&state)),
            BackupHooks::default(),
        )
    });
    store.request_restore();
    let id = store.review_id().unwrap();
    assert!(store.choose(id, RestoreChoice::Schedule));
    state.calls.borrow_mut().clear();
    owner.dispose();
    QueueTasks(pending).poll_all();
    assert!(state.notices.borrow().is_empty());
    assert!(!store.is_open());
    assert!(!store.back());
    assert!(!store.choose(id, RestoreChoice::Schedule));
    store.export();
    assert!(state.calls.borrow().is_empty());
}

#[test]
fn backup_export_and_restore_failure_paths() {
    with_store(|_owner, store, state, tasks| {
        // 1. flush_favorites failure aborts export before save_export.
        state.flush_ok.set(false);
        store.export();
        tasks.poll_all();
        assert!(state.calls.borrow().iter().any(|c| c == "flush_favorites"));
        assert!(!state.calls.borrow().iter().any(|c| c == "save_export"));
        assert!(!state.notices.borrow().is_empty());

        // 2. ExportOutcome::Failed records a failure notice (not BackupSaved).
        state.calls.borrow_mut().clear();
        state.notices.borrow_mut().clear();
        state.flush_ok.set(true);
        state.export_outcome.set(ExportOutcome::Failed);
        store.export();
        tasks.poll_all();
        assert!(state.calls.borrow().iter().any(|c| c == "save_export"));
        assert!(!state.notices.borrow().contains(&StoreNotice::BackupSaved));
        assert!(!state.notices.borrow().is_empty());

        // 3. StageOutcome::Failed during restore emits failure notice and does not offer restart.
        state.calls.borrow_mut().clear();
        state.notices.borrow_mut().clear();
        state.stage_outcome.set(StageOutcome::Failed);
        store.request_restore();
        tasks.poll_all();
        assert!(store.is_open());
        assert!(store.choose(store.review_id().unwrap(), RestoreChoice::Schedule));
        tasks.poll_all();
        assert!(state.calls.borrow().iter().any(|c| c == "stage_restore"));
        assert!(!state.calls.borrow().iter().any(|c| c == "offer_restart"));
        assert!(!state.notices.borrow().is_empty());
    });
}

#[test]
fn tivimate_import_bypasses_replace_and_restart() {
    with_store(|_, store, state, tasks| {
        state.selected_name.replace(Some("generated.TMB".into()));
        store.request_restore();
        tasks.poll_all();
        assert!(!store.is_open());
        assert!(state.calls.borrow().iter().any(|s| s == "import_tivimate"));
        assert!(
            !state
                .calls
                .borrow()
                .iter()
                .any(|s| s == "stage_restore" || s == "offer_restart")
        );
    });
}
