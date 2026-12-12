//! In-memory [`PlaylistsPort`] fake and unit tests for [`PlaylistsStore`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::{Context, Waker};

use iptv_library::{Playlist, SourceId};
use iptv_nav::Action;
use iptv_presentation::library::playlists::{Act, Item, Layer, PolicyEdit};
use iptv_providers::model::{Source, SourceKind};
use nsh_core::element::{Runtime, create_root};

use crate::stores::playlists::{
    LibrarySync, PlaylistSaveError, PlaylistsHooks, PlaylistsPort, PlaylistsStore,
};
use crate::stores::ports::{BoxFuture, KeyboardPort, TaskPort};

pub(crate) struct FakePlaylistsState {
    pub(crate) playlists: RefCell<Vec<Playlist>>,
    pub(crate) now_unix: Cell<i64>,
    pub(crate) files_available: Cell<bool>,
    pub(crate) on_demand: Cell<bool>,
    pub(crate) fail_update_policy: Cell<bool>,
    pub(crate) fail_rename: Cell<bool>,
    pub(crate) fail_delete: Cell<bool>,
    pub(crate) calls: RefCell<Vec<String>>,
    pub(crate) add_opened: Cell<usize>,
    pub(crate) returned_to_browse: Cell<usize>,
}

impl Default for FakePlaylistsState {
    fn default() -> Self {
        Self {
            playlists: RefCell::new(Vec::new()),
            now_unix: Cell::new(1_700_000_000),
            files_available: Cell::new(true),
            on_demand: Cell::new(true),
            fail_update_policy: Cell::new(false),
            fail_rename: Cell::new(false),
            fail_delete: Cell::new(false),
            calls: RefCell::new(Vec::new()),
            add_opened: Cell::new(0),
            returned_to_browse: Cell::new(0),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct FakePlaylistsPort {
    pub(crate) state: Rc<FakePlaylistsState>,
}

impl PlaylistsPort for FakePlaylistsPort {
    fn load(&self) -> Vec<Playlist> {
        self.state.playlists.borrow().clone()
    }
    fn now_unix(&self) -> i64 {
        self.state.now_unix.get()
    }
    fn local_offset_minutes(&self, _unix: i64) -> i32 {
        0
    }
    fn playlist_files_available(&self) -> bool {
        self.state.files_available.get()
    }
    fn parental_settings_blocked(&self) -> bool {
        false
    }
    fn on_demand_enabled(&self, _id: SourceId) -> bool {
        self.state.on_demand.get()
    }
    fn playlist_sort_label(&self) -> String {
        "Manual".to_owned()
    }
    fn next_playlist_after_deletion(&self, _id: SourceId) -> Option<String> {
        None
    }
    fn switch_all(&self) {
        self.state.calls.borrow_mut().push("switch_all".to_owned());
    }
    fn switch_to(&self, id: SourceId) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("switch_to({})", id.0));
    }
    fn refresh(&self, id: SourceId) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("refresh({})", id.0));
    }
    fn refresh_all(&self) {
        self.state.calls.borrow_mut().push("refresh_all".to_owned());
    }
    fn choose_file(&self, id: SourceId) -> BoxFuture<()> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("choose_file({})", id.0));
        Box::pin(async {})
    }
    fn update_policy(
        &self,
        id: SourceId,
        edit: PolicyEdit,
    ) -> BoxFuture<Result<(), PlaylistSaveError>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("update_policy({}, {edit:?})", id.0));
        let fail = self.state.fail_update_policy.get();
        Box::pin(async move {
            if fail {
                Err(PlaylistSaveError::Other)
            } else {
                Ok(())
            }
        })
    }
    fn toggle_on_demand(&self, id: SourceId) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("toggle_on_demand({})", id.0));
    }
    fn rename(&self, id: SourceId, name: String) -> BoxFuture<Result<(), PlaylistSaveError>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("rename({}, {name})", id.0));
        let fail = self.state.fail_rename.get();
        Box::pin(async move {
            if fail {
                Err(PlaylistSaveError::Other)
            } else {
                Ok(())
            }
        })
    }
    fn delete(&self, id: SourceId) -> BoxFuture<Result<(), PlaylistSaveError>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("delete({})", id.0));
        let fail = self.state.fail_delete.get();
        Box::pin(async move {
            if fail {
                Err(PlaylistSaveError::Other)
            } else {
                Ok(())
            }
        })
    }
    fn source_details(&self, _id: SourceId) -> Option<Source> {
        None
    }
    fn try_details(&self, id: SourceId, _source: Source) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("try_details({})", id.0));
    }
    fn set_user_agent(&self, id: SourceId, agent: Option<String>) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("set_user_agent({}, {agent:?})", id.0));
    }
    fn group_order_label(&self, _id: SourceId) -> String {
        "Default".to_owned()
    }
    fn notify_save_error(&self, error: PlaylistSaveError, _changes_library: bool) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("notify_save_error({error:?})"));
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

fn sample_playlist(id: i64, name: &str) -> Playlist {
    Playlist {
        incarnation: "generated".into(),
        policy: Default::default(),
        id: SourceId(id),
        name: name.to_owned(),
        kind: SourceKind::M3u,
        channels: 10,
        has_movies: false,
        has_series: false,
        movies_failed: None,
        series_failed: None,
        updated_at: None,
        failed: None,
        guides: Vec::new(),
        guide_failed: false,
        user_agent: None,
        from_file: false,
        linked: false,
    }
}

#[test]
fn playlists_open_actions_rename_delete_and_close() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakePlaylistsState::default());
    state
        .playlists
        .borrow_mut()
        .push(sample_playlist(1, "Alpha"));
    state
        .playlists
        .borrow_mut()
        .push(sample_playlist(2, "Beta"));
    let (owner, store) = create_root(|| {
        let s1 = Rc::clone(&state);
        let s2 = Rc::clone(&state);
        PlaylistsStore::new(
            FakePlaylistsPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            NoKeyboard,
            PlaylistsHooks {
                request_settings_access: Rc::new(|done| done()),
                settings_guarded: Rc::new(|done| done()),
                picks_files: Rc::new(|| true),
                wizard_is_open: Rc::new(|| false),
                open_add_wizard: Rc::new(move || s1.add_opened.set(s1.add_opened.get() + 1)),
                open_custom_groups: Rc::new(|_| {}),
                open_epg_sources: Rc::new(|_| {}),
                open_organization: Rc::new(|_| {}),
                open_playlist_order: Rc::new(|_| {}),
                return_to_browse: Rc::new(move || {
                    s2.returned_to_browse.set(s2.returned_to_browse.get() + 1)
                }),
            },
        )
    });

    assert!(!store.is_open());
    store.sync_library(LibrarySync {
        shown: Some(SourceId(1)),
        all: false,
        activity: Default::default(),
    });
    store.open();
    assert!(store.is_open());
    assert_eq!(store.layer(), Layer::List);
    assert_eq!(store.now_unix(), 1_700_000_000);
    assert!(store.playlist_files_available());
    assert!(store.on_demand_enabled(SourceId(1)));
    assert_eq!(store.playlist_sort_label(), "Manual");
    assert_eq!(store.group_order_label(SourceId(1)), "Default");

    // Tap Add opens wizard hook; Act::Refresh refreshes playlist 1.
    store.tap(Item::Add);
    assert_eq!(state.add_opened.get(), 1);
    store.act(SourceId(1), Act::Refresh);
    assert!(state.calls.borrow().iter().any(|c| c == "refresh(1)"));

    // Act::Delete opens confirmation sheet, then confirm(true) calls port::delete(2).
    store.act(SourceId(2), Act::Delete);
    store.confirm(SourceId(2), true);
    assert!(state.calls.borrow().iter().any(|c| c == "delete(2)"));

    // Key navigation and close.
    store.key(Action::MoveDown);
    store.close();
    assert!(!store.is_open());

    owner.dispose();
}

#[test]
fn playlists_delete_failure_reports_save_error() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakePlaylistsState::default());
    state.fail_delete.set(true);
    state
        .playlists
        .borrow_mut()
        .push(sample_playlist(1, "Alpha"));
    state
        .playlists
        .borrow_mut()
        .push(sample_playlist(2, "Beta"));
    let (owner, store) = create_root(|| {
        PlaylistsStore::new(
            FakePlaylistsPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            NoKeyboard,
            PlaylistsHooks {
                request_settings_access: Rc::new(|done| done()),
                settings_guarded: Rc::new(|done| done()),
                picks_files: Rc::new(|| true),
                wizard_is_open: Rc::new(|| false),
                open_add_wizard: Rc::new(|| {}),
                open_custom_groups: Rc::new(|_| {}),
                open_epg_sources: Rc::new(|_| {}),
                open_organization: Rc::new(|_| {}),
                open_playlist_order: Rc::new(|_| {}),
                return_to_browse: Rc::new(|| {}),
            },
        )
    });

    store.open();
    store.act(SourceId(2), Act::Delete);
    store.confirm(SourceId(2), true);
    assert!(state.calls.borrow().iter().any(|c| c == "delete(2)"));
    assert!(
        state
            .calls
            .borrow()
            .iter()
            .any(|c| c == "notify_save_error(Other)")
    );

    owner.dispose();
}
