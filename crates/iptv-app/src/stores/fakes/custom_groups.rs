//! In-memory [`CustomGroupsPort`] fake and unit tests for [`CustomGroupsStore`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::{Context, Waker};

use iptv_core::membership::Member;
use iptv_library::{ChannelScope, CustomGroup, CustomGroupId, SourceId};
use iptv_nav::Action;
use iptv_providers::ContentId;
use nsh_core::element::{Runtime, create_root};

use crate::stores::custom_groups::{
    ControlFact, CustomGroupsHooks, CustomGroupsPort, CustomGroupsStatus, CustomGroupsStore,
};
use crate::stores::ports::{BoxFuture, KeyboardPort, TaskPort};

#[derive(Default)]
pub(crate) struct FakeCustomGroupsState {
    pub(crate) groups: RefCell<Vec<CustomGroup>>,
    pub(crate) members: RefCell<Vec<Member>>,
    pub(crate) fail_load: Cell<bool>,
    pub(crate) fail_save: Cell<bool>,
    pub(crate) fail_remove: Cell<bool>,
    pub(crate) fail_transfer: Cell<bool>,
    pub(crate) fail_delete: Cell<bool>,
    pub(crate) calls: RefCell<Vec<String>>,
    pub(crate) notified: RefCell<Vec<SourceId>>,
    pub(crate) reordered: RefCell<Vec<(SourceId, CustomGroupId)>>,
}

#[derive(Clone, Default)]
pub(crate) struct FakeCustomGroupsPort {
    pub(crate) state: Rc<FakeCustomGroupsState>,
}

impl CustomGroupsPort for FakeCustomGroupsPort {
    fn custom_groups(&self, source: SourceId) -> BoxFuture<Result<Vec<CustomGroup>, ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("custom_groups({})", source.0));
        if self.state.fail_load.get() {
            return Box::pin(async { Err(()) });
        }
        let groups = self.state.groups.borrow().clone();
        Box::pin(async move { Ok(groups) })
    }
    fn members(
        &self,
        source: SourceId,
        _scope: ChannelScope,
    ) -> BoxFuture<Result<Vec<Member>, ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("members({})", source.0));
        if self.state.fail_load.get() {
            return Box::pin(async { Err(()) });
        }
        let members = self.state.members.borrow().clone();
        Box::pin(async move { Ok(members) })
    }
    fn group_members(
        &self,
        source: SourceId,
        _scope: ChannelScope,
    ) -> BoxFuture<Result<(Vec<CustomGroup>, Vec<Member>), ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("group_members({})", source.0));
        if self.state.fail_load.get() {
            return Box::pin(async { Err(()) });
        }
        let groups = self.state.groups.borrow().clone();
        let members = self.state.members.borrow().clone();
        Box::pin(async move { Ok((groups, members)) })
    }
    fn save_custom_group(
        &self,
        source: SourceId,
        rename: Option<CustomGroupId>,
        name: String,
    ) -> BoxFuture<Result<(), ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("save({}, {rename:?}, {name})", source.0));
        let ok = !self.state.fail_save.get();
        Box::pin(async move { if ok { Ok(()) } else { Err(()) } })
    }
    fn remove_custom_members(
        &self,
        group: CustomGroupId,
        ids: Vec<ContentId>,
    ) -> BoxFuture<Result<(), ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("remove({}, {})", group.0, ids.len()));
        let fail = self.state.fail_remove.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(()) } })
    }
    fn transfer_custom_members(
        &self,
        source: SourceId,
        _from: Option<CustomGroupId>,
        to: CustomGroupId,
        ids: Vec<ContentId>,
        moving: bool,
    ) -> BoxFuture<Result<usize, ()>> {
        let count = ids.len();
        self.state.calls.borrow_mut().push(format!(
            "transfer({}, to={}, count={count}, moving={moving})",
            source.0, to.0
        ));
        let fail = self.state.fail_transfer.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(count) } })
    }
    fn delete_custom_group(&self, group: CustomGroupId) -> BoxFuture<Result<(), ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("delete({})", group.0));
        let fail = self.state.fail_delete.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(()) } })
    }
    fn notify_organization_changed(&self, source: SourceId) {
        self.state.notified.borrow_mut().push(source);
    }
    fn needs_parental_for_source(&self, _source: SourceId) -> bool {
        false
    }
    fn needs_parental_for_group(&self, _source: SourceId, _group: CustomGroupId) -> bool {
        false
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

struct NoKeyboard;
impl KeyboardPort for NoKeyboard {
    fn dismiss_keyboard(&self) {}
}

fn sample_group(id: i64, name: &str) -> CustomGroup {
    CustomGroup {
        id: CustomGroupId(id),
        source_id: SourceId(1),
        name: name.to_owned(),
        channel_count: 2,
    }
}

#[test]
fn custom_groups_open_create_save_and_close() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeCustomGroupsState::default());
    state
        .groups
        .borrow_mut()
        .push(sample_group(10, "Favorites+"));
    let (owner, store) = create_root(|| {
        let s = Rc::clone(&state);
        CustomGroupsStore::new(
            FakeCustomGroupsPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            NoKeyboard,
            CustomGroupsHooks {
                protected_settings_if: Rc::new(|current, done| {
                    if current() {
                        done();
                    }
                }),
                open_reorder: Rc::new(move |src, g| s.reordered.borrow_mut().push((src, g))),
            },
        )
    });

    assert!(!store.is_open());
    store.open(SourceId(1));
    assert!(store.is_open());
    let view = store.view().expect("open view");
    assert!(view.controls_len >= 2);
    assert_eq!(store.control_at(0), Some(ControlFact::NewGroup));

    // Activate NewGroup -> empty commit produces EnterGroupName status.
    store.act(0);
    store.commit_text();
    assert_eq!(
        store.view().unwrap().status,
        CustomGroupsStatus::EnterGroupName
    );

    // Valid name saves and notifies organization changed.
    store.set_text("Kids");
    store.commit_text();
    assert!(
        state
            .calls
            .borrow()
            .iter()
            .any(|c| c == "save(1, None, Kids)")
    );
    assert_eq!(*state.notified.borrow(), vec![SourceId(1)]);

    // Navigate with key() and close with back().
    store.key(Action::MoveDown);
    assert!(store.focused_control().is_some());
    store.close();
    assert!(!store.is_open());

    owner.dispose();
    assert!(!store.back());
}

#[test]
fn custom_groups_load_and_save_failures_surface_error_state() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeCustomGroupsState::default());
    state.fail_load.set(true);
    let (owner, store) = create_root(|| {
        CustomGroupsStore::new(
            FakeCustomGroupsPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            NoKeyboard,
            CustomGroupsHooks {
                protected_settings_if: Rc::new(|current, done| {
                    if current() {
                        done();
                    }
                }),
                open_reorder: Rc::new(|_, _| {}),
            },
        )
    });

    // 1. Load failure leaves the screen closed without panicking.
    store.open(SourceId(1));
    assert!(!store.is_open());
    assert!(state.calls.borrow().iter().any(|c| c == "custom_groups(1)"));

    // 2. Save failure keeps notified empty (no notify_organization_changed).
    state.fail_load.set(false);
    state.fail_save.set(true);
    store.open(SourceId(1));
    store.act(0);
    store.set_text("Kids");
    store.commit_text();
    assert!(
        state
            .calls
            .borrow()
            .iter()
            .any(|c| c == "save(1, None, Kids)")
    );
    assert!(state.notified.borrow().is_empty());
    assert_ne!(store.view().unwrap().status, CustomGroupsStatus::None);

    owner.dispose();
}
