//! In-memory [`EpgSourcesPort`] fake and unit tests for [`EpgSourcesStore`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::{Context, Waker};

use iptv_epg::FeedId;
use iptv_library::guides::Edit as GuideEdit;
use iptv_library::{ReusableGuideSource, SourceId, SourceLine};
use iptv_nav::Action;
use nsh_core::element::{Runtime, create_root};

use crate::stores::epg_sources::{
    EpgSourcesHooks, EpgSourcesPort, EpgSourcesStore, GuideStatusFact,
};
use crate::stores::ports::{BoxFuture, KeyboardPort, NoticePort, StoreNotice, TaskPort};

pub(crate) struct FakeEpgSourcesState {
    pub(crate) imports_enabled: Cell<bool>,
    pub(crate) lines: RefCell<Vec<SourceLine>>,
    pub(crate) reusable: RefCell<Vec<ReusableGuideSource>>,
    pub(crate) playlist_name: RefCell<Option<String>>,
    pub(crate) playlist_incarnation: RefCell<Option<String>>,
    pub(crate) needs_parental: Cell<bool>,
    pub(crate) status: Cell<GuideStatusFact>,
    pub(crate) wall_unix: Cell<i64>,
    pub(crate) update_accepted: Cell<bool>,
    pub(crate) update_done_ok: Cell<bool>,
    pub(crate) clear_done_ok: Cell<bool>,
    pub(crate) fail_edit: Cell<bool>,
    pub(crate) edits: RefCell<Vec<GuideEdit>>,
    pub(crate) calls: RefCell<Vec<String>>,
    pub(crate) notices: RefCell<Vec<StoreNotice>>,
    pub(crate) inspected: RefCell<Vec<SourceId>>,
}

impl Default for FakeEpgSourcesState {
    fn default() -> Self {
        Self {
            imports_enabled: Cell::new(true),
            lines: RefCell::new(Vec::new()),
            reusable: RefCell::new(Vec::new()),
            playlist_name: RefCell::new(Some("Main Playlist".to_owned())),
            playlist_incarnation: RefCell::new(Some("inc-1".to_owned())),
            needs_parental: Cell::new(false),
            status: Cell::new(GuideStatusFact::NotDownloaded),
            wall_unix: Cell::new(1_700_000_000),
            update_accepted: Cell::new(true),
            update_done_ok: Cell::new(true),
            clear_done_ok: Cell::new(true),
            fail_edit: Cell::new(false),
            edits: RefCell::new(Vec::new()),
            calls: RefCell::new(Vec::new()),
            notices: RefCell::new(Vec::new()),
            inspected: RefCell::new(Vec::new()),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct FakeEpgSourcesPort {
    pub(crate) state: Rc<FakeEpgSourcesState>,
}

impl EpgSourcesPort for FakeEpgSourcesPort {
    fn imports_enabled(&self) -> bool {
        self.state.imports_enabled.get()
    }
    fn source_lines(&self, _playlist: SourceId) -> Vec<SourceLine> {
        self.state.lines.borrow().clone()
    }
    fn reusable_sources(&self, _playlist: SourceId) -> Vec<ReusableGuideSource> {
        self.state.reusable.borrow().clone()
    }
    fn playlist_name(&self, _playlist: SourceId) -> Option<String> {
        self.state.playlist_name.borrow().clone()
    }
    fn playlist_incarnation(&self, _playlist: SourceId) -> Option<String> {
        self.state.playlist_incarnation.borrow().clone()
    }
    fn refresh_guide_status(&self) {
        self.state
            .calls
            .borrow_mut()
            .push("refresh_guide_status".to_owned());
    }
    fn parental_content_closed(&self) {
        self.state
            .calls
            .borrow_mut()
            .push("parental_content_closed".to_owned());
    }
    fn needs_parental_for_edit(&self) -> bool {
        self.state.needs_parental.get()
    }
    fn edit_guides(
        &self,
        _playlist: SourceId,
        _incarnation: Option<String>,
        edit: GuideEdit,
    ) -> BoxFuture<Result<(), ()>> {
        self.state.edits.borrow_mut().push(edit);
        let fail = self.state.fail_edit.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(()) } })
    }
    fn update_source(&self, playlist: SourceId, on_done: Box<dyn FnOnce(bool)>) -> bool {
        self.state
            .calls
            .borrow_mut()
            .push(format!("update_source({})", playlist.0));
        let ok = self.state.update_accepted.get();
        let done_ok = self.state.update_done_ok.get();
        if ok {
            on_done(done_ok);
        }
        ok
    }
    fn clear_source(
        &self,
        playlist: SourceId,
        _incarnation: Option<String>,
        on_done: Box<dyn FnOnce(bool)>,
    ) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("clear_source({})", playlist.0));
        on_done(self.state.clear_done_ok.get());
    }
    fn guide_status(&self, _playlist: SourceId) -> GuideStatusFact {
        self.state.status.get()
    }
    fn wall_unix(&self) -> i64 {
        self.state.wall_unix.get()
    }
    fn local_offset_minutes(&self, _unix: i64) -> i32 {
        0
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

struct QuietUi(Rc<FakeEpgSourcesState>);
impl NoticePort for QuietUi {
    fn notify(&self, notice: StoreNotice) {
        self.0.notices.borrow_mut().push(notice);
    }
}
impl KeyboardPort for QuietUi {
    fn dismiss_keyboard(&self) {}
}

#[test]
fn epg_sources_open_clear_shift_and_close() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeEpgSourcesState::default());
    let (owner, store) = create_root(|| {
        let s = Rc::clone(&state);
        EpgSourcesStore::new(
            FakeEpgSourcesPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            QuietUi(Rc::clone(&state)),
            QuietUi(Rc::clone(&state)),
            EpgSourcesHooks {
                open_inspect: Rc::new(move |id| s.inspected.borrow_mut().push(id)),
                ..EpgSourcesHooks::default()
            },
        )
    });

    assert!(!store.is_open());
    store.open(SourceId(1));
    assert!(store.is_open());
    let view = store.view().expect("open view");
    assert_eq!(view.playlist, SourceId(1));
    assert_eq!(view.playlist_name.as_deref(), Some("Main Playlist"));
    assert_eq!(store.wall_unix(), 1_700_000_000);
    assert_eq!(store.local_offset_minutes(0), 0);
    assert_eq!(
        store.update_status(),
        Some((GuideStatusFact::NotDownloaded, 1_700_000_000))
    );

    // Confirm clear calls port::clear_source.
    store.confirm_clear(true);
    assert!(state.calls.borrow().iter().any(|c| c == "clear_source(1)"));

    // Key navigation and reload stay live; close cleans up.
    store.key(Action::MoveDown);
    store.reload();
    store.shift(FeedId(1), 1);
    assert!(store.back());
    assert!(!store.is_open());

    owner.dispose();
    assert!(!store.back());
}

#[test]
fn epg_sources_edit_and_clear_failures_report_notices() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeEpgSourcesState::default());
    state.fail_edit.set(true);
    state.clear_done_ok.set(false);
    let (owner, store) = create_root(|| {
        EpgSourcesStore::new(
            FakeEpgSourcesPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            QuietUi(Rc::clone(&state)),
            QuietUi(Rc::clone(&state)),
            EpgSourcesHooks::default(),
        )
    });

    state.lines.borrow_mut().push(SourceLine {
        source: iptv_library::guides::user_source(
            FeedId(1),
            iptv_providers::SecretUrl::new("http://guide.example.test/e.xml"),
            None,
        ),
        result: None,
    });
    store.open(SourceId(1));
    assert!(store.is_open());

    // Failed edit (shift) invokes edit_guides and keeps the screen open.
    store.shift(FeedId(1), 1);
    assert_eq!(
        state.edits.borrow().len(),
        1,
        "failed shift must reach edit_guides"
    );
    assert!(store.is_open());

    // Failed clear_source notifies failure cleanly and keeps the screen open.
    store.confirm_clear(true);
    assert!(state.calls.borrow().iter().any(|c| c == "clear_source(1)"));
    assert_eq!(
        *state.notices.borrow(),
        vec![StoreNotice::GuideDataDeleteFailed],
        "failed clear_source must emit GuideDataDeleteFailed"
    );
    assert!(store.is_open());

    owner.dispose();
}

#[test]
fn epg_sources_drops_edit_and_clear_when_playlist_is_replaced_during_pin() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeEpgSourcesState::default());
    state.needs_parental.set(true);
    type PendingPinGate = (Box<dyn Fn() -> bool>, Box<dyn FnOnce()>);
    let pending_pin: Rc<RefCell<Option<PendingPinGate>>> = Rc::new(RefCell::new(None));
    let pin_slot = Rc::clone(&pending_pin);
    let hooks = EpgSourcesHooks {
        protected_settings_if: Rc::new(move |current, done| {
            *pin_slot.borrow_mut() = Some((current, done));
        }),
        ..Default::default()
    };
    let (owner, store) = create_root(|| {
        EpgSourcesStore::new(
            FakeEpgSourcesPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            QuietUi(Rc::clone(&state)),
            QuietUi(Rc::clone(&state)),
            hooks,
        )
    });

    state.lines.borrow_mut().push(SourceLine {
        source: iptv_library::guides::user_source(
            FeedId(1),
            iptv_providers::SecretUrl::new("http://guide.example.test/e.xml"),
            None,
        ),
        result: None,
    });
    store.open(SourceId(1));

    // Trigger edit behind PIN, then replace SourceId(1) with a new incarnation before PIN settles.
    store.shift(FeedId(1), 1);
    *state.playlist_incarnation.borrow_mut() = Some("inc-2".to_owned());
    let (current, done) = pending_pin.borrow_mut().take().expect("PIN gate queued");
    assert!(
        !current(),
        "PIN guard must reject a replaced playlist reusing the same SourceId"
    );
    // Even if a caller invokes done directly after unlocking, perform_for rechecks incarnation.
    state.needs_parental.set(false);
    done();
    assert!(state.edits.borrow().is_empty());
    assert!(state.notices.borrow().is_empty());
    assert!(!store.is_open());

    // Same guard for Effect::Clear behind PIN.
    state.needs_parental.set(true);
    store.open(SourceId(1));
    store.confirm_clear(true);
    *state.playlist_incarnation.borrow_mut() = Some("inc-3".to_owned());
    let (current, done) = pending_pin
        .borrow_mut()
        .take()
        .expect("clear PIN gate queued");
    assert!(
        !current(),
        "clear PIN guard must reject a replaced playlist reusing the same SourceId"
    );
    state.needs_parental.set(false);
    done();
    assert!(
        !state
            .calls
            .borrow()
            .iter()
            .any(|c| c.starts_with("clear_source")),
        "stale clear must not invoke port::clear_source"
    );
    assert!(state.notices.borrow().is_empty());
    assert!(!store.is_open());

    owner.dispose();
}

#[test]
fn epg_sources_pick_reusable_adds_existing_guide_source() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeEpgSourcesState::default());
    let shared_url = iptv_providers::SecretUrl::new("http://shared.example.test/guide.xml");
    state.reusable.borrow_mut().push(ReusableGuideSource {
        url: shared_url.clone(),
        name: Some("Shared Sports".into()),
        playlists: vec!["Alpha".into()],
    });
    let (owner, store) = create_root(|| {
        EpgSourcesStore::new(
            FakeEpgSourcesPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            QuietUi(Rc::clone(&state)),
            QuietUi(Rc::clone(&state)),
            EpgSourcesHooks::default(),
        )
    });

    store.open(SourceId(2));
    assert_eq!(store.reusable_sources().len(), 1);
    store.pick_reusable(0);
    assert_eq!(
        *state.edits.borrow(),
        vec![GuideEdit::Add {
            url: shared_url,
            name: Some("Shared Sports".into()),
        }]
    );
    owner.dispose();
}

#[test]
fn epg_sources_pick_reusable_respects_parental_pin_and_incarnation() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeEpgSourcesState::default());
    state.needs_parental.set(true);
    let shared_url = iptv_providers::SecretUrl::new("http://shared.example.test/guide.xml");
    state.reusable.borrow_mut().push(ReusableGuideSource {
        url: shared_url,
        name: Some("Shared Sports".into()),
        playlists: vec!["Alpha".into()],
    });
    type PendingPinGate = (Box<dyn Fn() -> bool>, Box<dyn FnOnce()>);
    let pending_pin: Rc<RefCell<Option<PendingPinGate>>> = Rc::new(RefCell::new(None));
    let pin_slot = Rc::clone(&pending_pin);
    let hooks = EpgSourcesHooks {
        protected_settings_if: Rc::new(move |current, done| {
            *pin_slot.borrow_mut() = Some((current, done));
        }),
        ..Default::default()
    };
    let (owner, store) = create_root(|| {
        EpgSourcesStore::new(
            FakeEpgSourcesPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            QuietUi(Rc::clone(&state)),
            QuietUi(Rc::clone(&state)),
            hooks,
        )
    });

    store.open(SourceId(2));
    store.pick_reusable(0);
    assert!(
        state.edits.borrow().is_empty(),
        "reuse edit must wait behind parental PIN"
    );
    *state.playlist_incarnation.borrow_mut() = Some("inc-replaced".to_owned());
    let (current, done) = pending_pin.borrow_mut().take().expect("PIN gate queued");
    assert!(
        !current(),
        "PIN guard must reject a replaced playlist incarnation"
    );
    state.needs_parental.set(false);
    done();
    assert!(state.edits.borrow().is_empty());
    assert!(!store.is_open());
    owner.dispose();
}
