//! Fake `OrganizationPort` and store tests for [`OrganizationStore`].

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use iptv_core::organization::{BlockKind, Blocks, Edit as CoreEdit, Item, Sort};
use iptv_library::{OrganizationScope as Kind, Playlist, SourceId};
use iptv_nav::Action;
use iptv_presentation::lists::ListId;
use iptv_presentation::organization::{Items, Placement};
use nsh_core::element::{Runtime, create_root};

use crate::stores::organization::{
    OrgSaveError, OrganizationHooks, OrganizationPort, OrganizationStore,
};
use crate::stores::ports::{BoxFuture, KeyboardPort, NoticePort, StoreNotice, TaskPort};

#[derive(Default)]
pub(crate) struct FakeOrganizationState {
    pub(crate) fail_load: Cell<bool>,
    pub(crate) fail_playlists: Cell<bool>,
    pub(crate) fail_sort_write: Cell<bool>,
    pub(crate) fail_save: Cell<bool>,
    pub(crate) fail_edit: Cell<bool>,
    pub(crate) fail_rename: Cell<bool>,
    pub(crate) fail_block: Cell<bool>,
    pub(crate) fail_blocks: Cell<bool>,
    pub(crate) calls: RefCell<Vec<String>>,
    pub(crate) notices: RefCell<Vec<StoreNotice>>,
    pub(crate) open_groups_calls: Cell<usize>,
}

pub(crate) struct FakeOrganizationPort {
    pub(crate) state: Rc<FakeOrganizationState>,
}

fn sample_items() -> Items {
    Items {
        rows: vec![
            Item {
                id: "ch-1".to_owned(),
                name: "Alpha".to_owned(),
                hidden: false,
            },
            Item {
                id: "ch-2".to_owned(),
                name: "Beta".to_owned(),
                hidden: false,
            },
        ],
        sort: Sort::Provider,
        blocks: Blocks::default(),
    }
}

impl OrganizationPort for FakeOrganizationPort {
    fn load_items(
        &self,
        source: SourceId,
        _kind: Kind,
        _favorites: Vec<String>,
        _order: Option<Sort>,
    ) -> BoxFuture<Result<Items, ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("load_items({})", source.0));
        let fail = self.state.fail_load.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(sample_items()) } })
    }

    fn playlists(&self) -> Result<Vec<Playlist>, ()> {
        self.state.calls.borrow_mut().push("playlists".to_owned());
        if self.state.fail_playlists.get() {
            Err(())
        } else {
            Ok(vec![])
        }
    }

    fn playlists_by_hand(&self) -> bool {
        true
    }

    fn check_playlist_sort_write(&self) -> Result<(), OrgSaveError> {
        if self.state.fail_sort_write.get() {
            Err(OrgSaveError::Storage)
        } else {
            Ok(())
        }
    }

    fn set_playlist_sort_manual(&self) -> BoxFuture<Result<(), OrgSaveError>> {
        self.state
            .calls
            .borrow_mut()
            .push("set_playlist_sort_manual".to_owned());
        let fail = self.state.fail_sort_write.get();
        Box::pin(async move {
            if fail {
                Err(OrgSaveError::Storage)
            } else {
                Ok(())
            }
        })
    }

    fn reorder_playlists(&self, ids: Vec<SourceId>) -> BoxFuture<Result<(), OrgSaveError>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("reorder_playlists({})", ids.len()));
        let fail = self.state.fail_save.get();
        Box::pin(async move {
            if fail {
                Err(OrgSaveError::Storage)
            } else {
                Ok(())
            }
        })
    }

    fn save_favorite_order(
        &self,
        _playlist: Option<SourceId>,
        order: Vec<String>,
    ) -> BoxFuture<Result<(), ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("save_favorite_order({})", order.len()));
        let fail = self.state.fail_save.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(()) } })
    }

    fn favorite_provider_order(
        &self,
        _source: SourceId,
        keys: Vec<String>,
    ) -> BoxFuture<Result<Vec<String>, ()>> {
        let fail = self.state.fail_load.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(keys) } })
    }

    fn rebased_favorite_order(&self, draft: &[String]) -> Vec<String> {
        draft.to_vec()
    }

    fn save_organization_order(
        &self,
        source: SourceId,
        _kind: Kind,
        _original: Vec<String>,
        order: Vec<String>,
        _expected_sort: Sort,
        _from_custom: bool,
    ) -> BoxFuture<Result<(), ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("save_order({}, {})", source.0, order.len()));
        let fail = self.state.fail_save.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(()) } })
    }

    fn edit_organization(
        &self,
        source: SourceId,
        _kind: Kind,
        _items: Vec<Item>,
        item: Item,
        _edit: CoreEdit,
        _selected: BTreeSet<String>,
    ) -> BoxFuture<Result<(), ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("edit({}, {})", source.0, item.id));
        let fail = self.state.fail_edit.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(()) } })
    }

    fn set_organization_sort(
        &self,
        source: SourceId,
        _kind: Kind,
        sort: Sort,
    ) -> BoxFuture<Result<(), ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("set_sort({}, {sort:?})", source.0));
        let fail = self.state.fail_save.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(()) } })
    }

    fn rename_organization_item(
        &self,
        source: SourceId,
        _kind: Kind,
        id: String,
        name: String,
        _incarnation: String,
    ) -> BoxFuture<Result<(), ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("rename({}, {id}, {name})", source.0));
        let fail = self.state.fail_rename.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(()) } })
    }

    fn set_guide_block(
        &self,
        source: SourceId,
        _kind: BlockKind,
        id: String,
        blocked: bool,
    ) -> BoxFuture<Result<(), ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("set_block({}, {id}, {blocked})", source.0));
        let fail = self.state.fail_block.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(()) } })
    }

    fn guide_blocks(&self, _source: SourceId) -> BoxFuture<Result<Blocks, ()>> {
        let fail = self.state.fail_blocks.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(Blocks::default()) } })
    }

    fn organization_changed(&self, source: SourceId) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("organization_changed({})", source.0));
    }

    fn notify_save_error(&self, _error: OrgSaveError, _playlist_sort_fallback: bool) {}

    fn drag_editing(&self) -> bool {
        true
    }

    fn is_desktop(&self) -> bool {
        true
    }

    fn channel_name(&self, channel: usize) -> String {
        format!("Channel {channel}")
    }

    fn channel_playlist(&self, _channel: usize) -> Option<String> {
        Some("Synthetic".to_owned())
    }

    fn favorites_ordered_keys(&self) -> Vec<String> {
        vec!["ch-1".to_owned(), "ch-2".to_owned()]
    }
}

struct ReadyTasks;
impl TaskPort for ReadyTasks {
    fn spawn(&self, mut task: BoxFuture<()>) {
        assert!(
            matches!(
                task.as_mut().poll(&mut Context::from_waker(Waker::noop())),
                Poll::Ready(())
            ),
            "fake organization task should complete immediately"
        );
    }
}

struct LogNotices(Rc<FakeOrganizationState>);
impl NoticePort for LogNotices {
    fn notify(&self, notice: StoreNotice) {
        self.0.notices.borrow_mut().push(notice);
    }
}

struct NoKeyboard;
impl KeyboardPort for NoKeyboard {
    fn dismiss_keyboard(&self) {}
}

#[test]
fn organization_open_block_navigate_and_close() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeOrganizationState::default());
    let (owner, store) = create_root(|| {
        let s1 = Rc::clone(&state);
        OrganizationStore::new(
            FakeOrganizationPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            LogNotices(Rc::clone(&state)),
            NoKeyboard,
            OrganizationHooks {
                settings_guarded: Rc::new(|f| f()),
                reorder_favorite: Rc::new(|_, _| {}),
                prepare_playlist_reorder: Rc::new(|| {}),
                prepare_group_reorder: Rc::new(|_| {}),
                prepare_context_reorder: Rc::new(|_, _, _| {
                    (Placement::Panel(ListId::All), HashMap::new())
                }),
                guide_order_keys: Rc::new(|_, _| HashMap::new()),
                reorder_placement: Rc::new(|_, list| Placement::Panel(list)),
                open_groups_on_close: Rc::new(move || {
                    s1.open_groups_calls.set(s1.open_groups_calls.get() + 1)
                }),
                entry_name: Rc::new(|_| "All".to_owned()),
                is_top_overlay: Rc::new(|| true),
            },
        )
    });

    assert!(!store.is_open());
    store.open(SourceId(1), Kind::Channels, Some("ch-1".to_owned()));
    assert!(store.is_open());
    assert!(state.calls.borrow().iter().any(|c| c == "load_items(1)"));
    let meta = store.view_meta();
    assert!(meta.drag_editing && meta.is_desktop && meta.is_top_overlay);

    // Block channel via port::set_guide_block.
    store.set_block(SourceId(1), BlockKind::Channel, "ch-2".to_owned(), true);
    assert!(
        state
            .calls
            .borrow()
            .iter()
            .any(|c| c == "set_block(1, ch-2, true)")
    );

    // Navigate and close via back().
    store.key(Action::MoveDown);
    assert!(store.back());
    assert!(!store.is_open());

    owner.dispose();
}

#[test]
fn organization_load_and_block_failures_report_notices_without_changed() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeOrganizationState::default());
    state.fail_load.set(true);
    state.fail_block.set(true);
    let (owner, store) = create_root(|| {
        OrganizationStore::new(
            FakeOrganizationPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            LogNotices(Rc::clone(&state)),
            NoKeyboard,
            OrganizationHooks {
                settings_guarded: Rc::new(|f| f()),
                reorder_favorite: Rc::new(|_, _| {}),
                prepare_playlist_reorder: Rc::new(|| {}),
                prepare_group_reorder: Rc::new(|_| {}),
                prepare_context_reorder: Rc::new(|_, _, _| {
                    (Placement::Panel(ListId::All), HashMap::new())
                }),
                guide_order_keys: Rc::new(|_, _| HashMap::new()),
                reorder_placement: Rc::new(|_, list| Placement::Panel(list)),
                open_groups_on_close: Rc::new(|| {}),
                entry_name: Rc::new(|_| "All".to_owned()),
                is_top_overlay: Rc::new(|| true),
            },
        )
    });

    // 1. Load failure leaves the screen closed without opening an empty editor.
    store.open(SourceId(1), Kind::Channels, None);
    assert!(state.calls.borrow().iter().any(|c| c == "load_items(1)"));
    assert!(!store.is_open());

    // 2. Block failure skips organization_changed and emits ChangeSaveFailed.
    store.set_block(SourceId(1), BlockKind::Channel, "ch-2".to_owned(), true);
    assert!(
        state
            .calls
            .borrow()
            .iter()
            .any(|c| c == "set_block(1, ch-2, true)")
    );
    assert!(
        !state
            .calls
            .borrow()
            .iter()
            .any(|c| c == "organization_changed(1)")
    );
    assert_eq!(
        *state.notices.borrow(),
        vec![StoreNotice::ChangeSaveFailed],
        "block failure must emit ChangeSaveFailed"
    );

    owner.dispose();
}
