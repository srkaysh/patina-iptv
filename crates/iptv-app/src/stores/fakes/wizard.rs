//! Fake `WizardPort` and store tests for [`WizardStore`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use iptv_nav::Action;
use iptv_presentation::wizard::{
    FailureKind, Field, ImportCounts, ImportFailure, ImportId, PlaylistDraft, PlaylistKind, Target,
    WizardEvent,
};
use nsh_core::element::{Runtime, create_root};

use super::NoTasks;
use crate::stores::ports::{BoxFuture, ClipboardPort, KeyboardPort, NoticePort, StoreNotice};
use crate::stores::wizard::{
    ChosenPlaylistFile, PickedPlaylistFile, WizardHooks, WizardImportUpdate, WizardPort,
    WizardScreen, WizardStore,
};

type WizardUpdateCb = Box<dyn Fn(ImportId, WizardImportUpdate)>;

pub(crate) struct FakeWizardState {
    pub(crate) imports_available: Cell<bool>,
    pub(crate) picked_file: RefCell<Option<PickedPlaylistFile>>,
    pub(crate) fail_file_pick: Cell<bool>,
    pub(crate) fail_import: Cell<Option<ImportFailure>>,
    pub(crate) calls: RefCell<Vec<String>>,
    pub(crate) notices: RefCell<Vec<StoreNotice>>,
    pub(crate) next_import: Cell<u64>,
    pub(crate) restore_requested: Cell<usize>,
    pub(crate) playlist_added: Cell<usize>,
    pub(crate) update_cb: RefCell<Option<WizardUpdateCb>>,
}

impl Default for FakeWizardState {
    fn default() -> Self {
        Self {
            imports_available: Cell::new(true),
            picked_file: RefCell::new(None),
            fail_file_pick: Cell::new(false),
            fail_import: Cell::new(None),
            calls: RefCell::new(Vec::new()),
            notices: RefCell::new(Vec::new()),
            next_import: Cell::new(0),
            restore_requested: Cell::new(0),
            playlist_added: Cell::new(0),
            update_cb: RefCell::new(None),
        }
    }
}

pub(crate) struct FakeWizardPort {
    pub(crate) state: Rc<FakeWizardState>,
}

impl WizardPort for FakeWizardPort {
    fn imports_available(&self) -> bool {
        self.state.imports_available.get()
    }

    fn dev_playlist_url(&self) -> Option<&'static str> {
        None
    }

    fn parental_settings_blocked(&self) -> bool {
        false
    }

    fn parental_content_closed(&self) {
        self.state
            .calls
            .borrow_mut()
            .push("parental_content_closed".to_owned());
    }

    fn fallback_playlist_name(&self) -> String {
        "My Playlist".to_owned()
    }

    fn choose_playlist_file(&self) -> BoxFuture<Option<ChosenPlaylistFile>> {
        self.state
            .calls
            .borrow_mut()
            .push("choose_playlist_file".to_owned());
        let picked = if self.state.fail_file_pick.get() {
            None
        } else {
            self.state.picked_file.borrow().clone()
        };
        Box::pin(async move {
            picked.map(|file| ChosenPlaylistFile {
                name: "synthetic.m3u".to_owned(),
                saved: Box::pin(async move { Some(file) }),
            })
        })
    }

    fn start_import(
        &self,
        _draft: PlaylistDraft,
        fallback_name: &str,
        on_admitted: Box<dyn FnOnce(ImportId)>,
        on_update: Box<dyn Fn(ImportId, WizardImportUpdate)>,
    ) -> ImportId {
        let id = ImportId(self.state.next_import.get() + 1);
        self.state.next_import.set(id.0);
        self.state
            .calls
            .borrow_mut()
            .push(format!("start_import({fallback_name})"));
        on_admitted(id);
        if let Some(failure) = self.state.fail_import.get() {
            on_update(id, WizardImportUpdate::Failed(failure));
        }
        *self.state.update_cb.borrow_mut() = Some(on_update);
        id
    }

    fn cancel_import(&self, id: ImportId, wait_for_commit: bool) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("cancel_import({}, {wait_for_commit})", id.0));
    }
}

struct LogNotices(Rc<FakeWizardState>);
impl NoticePort for LogNotices {
    fn notify(&self, notice: StoreNotice) {
        self.0.notices.borrow_mut().push(notice);
    }
}

struct NoKeyboard;
impl KeyboardPort for NoKeyboard {
    fn dismiss_keyboard(&self) {}
}

struct NoClipboard;
impl ClipboardPort for NoClipboard {
    fn read_text(&self) -> BoxFuture<String> {
        Box::pin(async { String::new() })
    }
}

#[test]
fn wizard_open_choose_kind_edit_submit_succeed_and_close() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeWizardState::default());
    let (owner, store) = create_root(|| {
        let s1 = Rc::clone(&state);
        let s2 = Rc::clone(&state);
        WizardStore::new(
            FakeWizardPort {
                state: Rc::clone(&state),
            },
            NoTasks,
            LogNotices(Rc::clone(&state)),
            NoKeyboard,
            NoClipboard,
            WizardHooks {
                request_settings_access: Rc::new(|f| f()),
                restore_availability: Rc::new(|| (true, true)),
                request_restore: Rc::new(move || {
                    s1.restore_requested.set(s1.restore_requested.get() + 1)
                }),
                request_sync: Rc::new(|| {}),
                sports_available: Rc::new(|| false),
                explore_sports: Rc::new(|| {}),
                on_playlist_added: Rc::new(move |_| {
                    s2.playlist_added.set(s2.playlist_added.get() + 1)
                }),
                ask_before_leaving: Rc::new(|| false),
            },
        )
    });

    assert!(!store.is_open());
    store.open_first_run();
    assert!(store.is_open());
    assert_eq!(store.screen(), Some(WizardScreen::Empty));
    assert!(store.can_restore());

    // Advancing from Empty enters the M3U URL form.
    store.send(WizardEvent::Tap(Target::AddPlaylist));
    assert_eq!(
        store.screen(),
        Some(WizardScreen::Form(PlaylistKind::M3uUrl))
    );
    assert_eq!(store.kind(), Some(PlaylistKind::M3uUrl));

    // Edit PlaylistUrl field, commit, and submit.
    store.send(WizardEvent::Tap(Target::Field(Field::PlaylistUrl)));
    assert!(store.is_editing());
    assert_eq!(store.editing_field(), Some(Field::PlaylistUrl));
    store.set_editing_text("http://127.0.0.1:8089/sample.m3u");
    assert_eq!(store.editing_text(), "http://127.0.0.1:8089/sample.m3u");
    store.commit_editing();
    assert!(!store.is_editing());

    store.send(WizardEvent::Tap(Target::Submit));
    assert_eq!(store.screen(), Some(WizardScreen::Processing));
    assert!(
        state
            .calls
            .borrow()
            .iter()
            .any(|c| c.starts_with("start_import("))
    );

    // Deliver Succeeded update from fake port.
    let counts = ImportCounts {
        channels: 10,
        groups: 2,
        movies: 0,
        series: 0,
    };
    if let Some(cb) = state.update_cb.borrow().as_ref() {
        cb(ImportId(1), WizardImportUpdate::Succeeded(counts));
    }
    assert_eq!(store.screen(), Some(WizardScreen::Succeeded));
    assert_eq!(store.succeeded_counts(), Some(counts));

    // Finish closes wizard and invokes on_playlist_added hook.
    store.key(Action::Select);
    assert!(!store.is_open());
    assert_eq!(state.playlist_added.get(), 1);

    owner.dispose();
}

#[test]
fn wizard_import_failure_shows_failed_screen_without_playlist_added() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeWizardState::default());
    let failure = ImportFailure::new(FailureKind::Unsupported);
    state.fail_import.set(Some(failure));
    let (owner, store) = create_root(|| {
        let s = Rc::clone(&state);
        WizardStore::new(
            FakeWizardPort {
                state: Rc::clone(&state),
            },
            NoTasks,
            LogNotices(Rc::clone(&state)),
            NoKeyboard,
            NoClipboard,
            WizardHooks {
                request_settings_access: Rc::new(|f| f()),
                restore_availability: Rc::new(|| (false, false)),
                request_restore: Rc::new(|| {}),
                request_sync: Rc::new(|| {}),
                sports_available: Rc::new(|| false),
                explore_sports: Rc::new(|| {}),
                on_playlist_added: Rc::new(move |_| {
                    s.playlist_added.set(s.playlist_added.get() + 1)
                }),
                ask_before_leaving: Rc::new(|| false),
            },
        )
    });

    store.open_add();
    store.send(WizardEvent::Tap(Target::Field(Field::PlaylistUrl)));
    store.set_editing_text("http://127.0.0.1:8089/bad.m3u");
    store.commit_editing();
    store.send(WizardEvent::Tap(Target::Submit));

    assert_eq!(store.screen(), Some(WizardScreen::Failed));
    assert_eq!(store.failed_state(), Some((PlaylistKind::M3uUrl, failure)));
    assert_eq!(state.playlist_added.get(), 0);

    owner.dispose();
}
