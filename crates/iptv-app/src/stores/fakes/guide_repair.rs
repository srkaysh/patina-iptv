//! In-memory [`GuideRepairPort`] fake and unit tests for [`GuideRepairStore`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::{Context, Waker};

use iptv_import::CancelToken;
use iptv_library::{SourceId, guide_repair as model, inspection::*};
use iptv_nav::Action;
use nsh_core::element::{Runtime, create_root};

use crate::stores::guide_repair::{GuideRepairHooks, GuideRepairPort, GuideRepairStore};
use crate::stores::ports::{BoxFuture, NoticePort, StoreNotice, TaskPort};

pub(crate) struct FakeGuideRepairState {
    pub(crate) now_unix: Cell<i64>,
    pub(crate) pin_required: Cell<bool>,
    pub(crate) fail_recent: Cell<bool>,
    pub(crate) fail_cancel: Cell<bool>,
    pub(crate) calls: RefCell<Vec<String>>,
    pub(crate) notices: RefCell<Vec<StoreNotice>>,
    pub(crate) recent: RefCell<Vec<model::Commit>>,
}

impl Default for FakeGuideRepairState {
    fn default() -> Self {
        Self {
            now_unix: Cell::new(1_700_000_000),
            pin_required: Cell::new(false),
            fail_recent: Cell::new(false),
            fail_cancel: Cell::new(false),
            calls: RefCell::new(Vec::new()),
            notices: RefCell::new(Vec::new()),
            recent: RefCell::new(Vec::new()),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct FakeGuideRepairPort {
    pub(crate) state: Rc<FakeGuideRepairState>,
}

impl GuideRepairPort for FakeGuideRepairPort {
    fn now_unix(&self) -> i64 {
        self.state.now_unix.get()
    }
    fn local_offset_minutes(&self, _unix: i64) -> i32 {
        0
    }
    fn settings_pin_required(&self) -> bool {
        self.state.pin_required.get()
    }
    fn inspect_channel(
        &self,
        _channel: ChannelRef,
        _cancel: CancelToken,
    ) -> BoxFuture<InspectionResult<ChannelInfo>> {
        self.state
            .calls
            .borrow_mut()
            .push("inspect_channel".to_owned());
        Box::pin(async { Err(InspectionError::Storage) })
    }
    fn recent_repairs(
        &self,
        source: SourceId,
        limit: u32,
        _cancel: CancelToken,
    ) -> BoxFuture<model::Result<Vec<model::Commit>>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("recent_repairs({}, {limit})", source.0));
        if self.state.fail_recent.get() {
            return Box::pin(async { Err(model::Error::InvalidRequest) });
        }
        let commits = self.state.recent.borrow().clone();
        Box::pin(async move { Ok(commits) })
    }
    fn release_plan(&self, id: &str, _digest: [u8; 32]) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("release_plan({id})"));
    }
    fn preview_repair(
        &self,
        _request: model::Request,
        _cancel: CancelToken,
    ) -> BoxFuture<model::Result<model::Preview>> {
        self.state
            .calls
            .borrow_mut()
            .push("preview_repair".to_owned());
        Box::pin(async { Err(model::Error::InvalidRequest) })
    }
    fn apply_repair(
        &self,
        id: String,
        _digest: [u8; 32],
        _cancel: CancelToken,
    ) -> BoxFuture<model::Result<model::Outcome>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("apply_repair({id})"));
        Box::pin(async { Err(model::Error::InvalidRequest) })
    }
    fn operation_status(&self, id: String) -> BoxFuture<model::Result<model::Operation>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("operation_status({id})"));
        Box::pin(async { Err(model::Error::InvalidRequest) })
    }
    fn verify_repair(
        &self,
        id: String,
        _window: TimeWindow,
        _cancel: CancelToken,
    ) -> BoxFuture<model::Result<model::Verification>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("verify_repair({id})"));
        Box::pin(async { Err(model::Error::InvalidRequest) })
    }
    fn undo_repair(
        &self,
        id: String,
        _cancel: CancelToken,
    ) -> BoxFuture<model::Result<model::Outcome>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("undo_repair({id})"));
        Box::pin(async { Err(model::Error::InvalidRequest) })
    }
    fn plan_page(
        &self,
        id: &str,
        _digest: [u8; 32],
        _mapping: usize,
        _indirect: usize,
        _limit: usize,
    ) -> model::Result<model::Preview> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("plan_page({id})"));
        Err(model::Error::InvalidRequest)
    }
    fn cancel_operation(&self, id: &str) -> model::Result<()> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("cancel_operation({id})"));
        if self.state.fail_cancel.get() {
            return Err(model::Error::InvalidRequest);
        }
        Ok(())
    }
}

struct ReadyTasks;
impl TaskPort for ReadyTasks {
    fn spawn(&self, mut task: BoxFuture<()>) {
        assert!(
            task.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_ready()
        );
    }
}

struct LogNotices(Rc<FakeGuideRepairState>);
impl NoticePort for LogNotices {
    fn notify(&self, notice: StoreNotice) {
        self.0.notices.borrow_mut().push(notice);
    }
}

#[test]
fn guide_repair_history_open_navigate_and_close() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeGuideRepairState::default());
    let (owner, store) = create_root(|| {
        GuideRepairStore::new(
            FakeGuideRepairPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            LogNotices(Rc::clone(&state)),
            GuideRepairHooks {
                protected_settings_if: Rc::new(|current, done| {
                    if current() {
                        done();
                    }
                }),
                dismiss_inspection_input: Rc::new(|| {}),
                inspection_cancel_token: Rc::new(|| Some(CancelToken::new())),
            },
        )
    });

    assert!(!store.is_open());
    assert_eq!(store.pending_repairs(), 0);
    assert_eq!(store.now_unix(), 1_700_000_000);
    assert_eq!(store.local_offset_minutes(0), 0);

    let window = TimeWindow {
        from: 1_700_000_000,
        to: 1_700_086_400,
    };
    store.history(SourceId(1), window);
    assert!(store.is_open());
    assert!(
        state
            .calls
            .borrow()
            .iter()
            .any(|c| c.starts_with("recent_repairs(1,"))
    );

    store.key(Action::MoveDown);
    assert!(store.read_screen(|_| true).is_some());
    assert!(store.back());
    assert!(!store.is_open());

    owner.dispose();
}

#[test]
fn guide_repair_recent_repairs_failure_keeps_screen_open() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeGuideRepairState::default());
    state.fail_recent.set(true);
    let (owner, store) = create_root(|| {
        GuideRepairStore::new(
            FakeGuideRepairPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            LogNotices(Rc::clone(&state)),
            GuideRepairHooks {
                protected_settings_if: Rc::new(|current, f| {
                    if current() {
                        f();
                    }
                }),
                dismiss_inspection_input: Rc::new(|| {}),
                inspection_cancel_token: Rc::new(|| None),
            },
        )
    });

    let window = TimeWindow {
        from: 1_700_000_000,
        to: 1_700_086_400,
    };
    store.history(SourceId(1), window);
    assert!(store.is_open());
    assert!(
        state
            .calls
            .borrow()
            .iter()
            .any(|c| c.starts_with("recent_repairs(1,"))
    );
    assert_eq!(
        store.read_screen(|s| s.error.is_some() && !s.busy),
        Some(true),
        "recent_repairs failure must surface an error and clear busy"
    );
    assert!(store.back());
    assert!(!store.is_open());

    owner.dispose();
}
