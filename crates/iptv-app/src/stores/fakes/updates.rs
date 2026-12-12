//! In-memory [`UpdatesPort`] and unit tests for [`UpdatesStore`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::{Context, Waker};

use iptv_core::capabilities::{FormFactor, Platform};
use iptv_nav::Action;
use iptv_runtime::app_updates::github::{DownloadLink, ReleaseInfo};
use nsh_core::element::Root;
use nsh_core::prelude::*;

use crate::host::updates::{
    Channel, CheckError, Frequency, Metadata, Prompt, PromptAction, ReleaseCheck, ReleaseStatus,
    Snapshot, Trigger, UpdatePrompts,
};
use crate::stores::{
    ports::{BoxFuture, NoticePort, StoreNotice, TaskPort},
    updates::{UpdatesHooks, UpdatesPort, UpdatesStore},
};

/// Shared mutable state behind [`FakeUpdatesPort`] so tests can inspect
/// calls and swap snapshots between store operations.
pub(crate) struct FakeUpdatesState {
    pub(crate) available: Cell<bool>,
    pub(crate) supported: Cell<bool>,
    pub(crate) scheduled_enabled: Cell<bool>,
    pub(crate) metadata: Cell<Metadata>,
    pub(crate) snapshot: RefCell<Snapshot>,
    pub(crate) manual_check_pending: Cell<bool>,
    pub(crate) progress: Cell<Option<(u64, u64)>>,
    pub(crate) pending_url: RefCell<Option<String>>,
    pub(crate) frequency: Cell<Frequency>,
    pub(crate) channel: Cell<Channel>,
    pub(crate) cache_invalidated: Cell<usize>,
    pub(crate) automatic_install: Cell<bool>,
    pub(crate) verified_instructions: Cell<bool>,
    pub(crate) can_cancel_install: Cell<bool>,
    pub(crate) checks_started: RefCell<Vec<Trigger>>,
    pub(crate) skipped_versions: RefCell<Vec<String>>,
    pub(crate) acknowledged: Cell<usize>,
    pub(crate) copied: RefCell<Vec<String>>,
    pub(crate) opened_urls: RefCell<Vec<String>>,
    pub(crate) installs_started: RefCell<Vec<String>>,
    pub(crate) canceled_downloads: Cell<usize>,
    pub(crate) canceled_installs: Cell<usize>,
    pub(crate) persisted: Cell<usize>,
    pub(crate) check_result: RefCell<Option<Snapshot>>,
    pub(crate) install_prompt: RefCell<Option<Prompt>>,
    pub(crate) install_prompt_answer: RefCell<Option<Option<&'static str>>>,
}

impl Default for FakeUpdatesState {
    fn default() -> Self {
        Self {
            available: Cell::new(true),
            supported: Cell::new(true),
            scheduled_enabled: Cell::new(true),
            metadata: Cell::new(Metadata {
                platform: Platform::Linux,
                form_factor: FormFactor::Desktop,
                direct_apk: None,
                android_build: None,
            }),
            snapshot: RefCell::new(Snapshot::default()),
            manual_check_pending: Cell::new(false),
            progress: Cell::new(None),
            pending_url: RefCell::new(None),
            frequency: Cell::new(Frequency::Daily),
            channel: Cell::new(Channel::Stable),
            cache_invalidated: Cell::new(0),
            automatic_install: Cell::new(true),
            verified_instructions: Cell::new(false),
            can_cancel_install: Cell::new(true),
            checks_started: RefCell::new(Vec::new()),
            skipped_versions: RefCell::new(Vec::new()),
            acknowledged: Cell::new(0),
            copied: RefCell::new(Vec::new()),
            opened_urls: RefCell::new(Vec::new()),
            installs_started: RefCell::new(Vec::new()),
            canceled_downloads: Cell::new(0),
            canceled_installs: Cell::new(0),
            persisted: Cell::new(0),
            check_result: RefCell::new(None),
            install_prompt: RefCell::new(None),
            install_prompt_answer: RefCell::new(None),
        }
    }
}

/// An in-memory [`UpdatesPort`] with no network, filesystem, or native installer I/O.
#[derive(Clone, Default)]
pub(crate) struct FakeUpdatesPort {
    pub(crate) state: Rc<FakeUpdatesState>,
}

impl UpdatesPort for FakeUpdatesPort {
    fn available(&self) -> bool {
        self.state.available.get()
    }

    fn supported(&self) -> bool {
        self.state.supported.get()
    }

    fn scheduled_enabled(&self) -> bool {
        self.state.scheduled_enabled.get()
    }

    fn releases_url(&self) -> &'static str {
        "https://example.invalid/releases"
    }

    fn metadata(&self) -> Metadata {
        self.state.metadata.get()
    }

    fn snapshot(&self) -> Snapshot {
        self.state.snapshot.borrow().clone()
    }

    fn manual_check_pending(&self) -> bool {
        self.state.manual_check_pending.get()
    }

    fn queue_manual_check(&self) {
        self.state.manual_check_pending.set(true);
    }

    fn progress(&self) -> Option<(u64, u64)> {
        self.state.progress.get()
    }

    fn pending_url(&self) -> Option<String> {
        self.state.pending_url.borrow().clone()
    }

    fn frequency(&self) -> Frequency {
        self.state.frequency.get()
    }

    fn channel(&self) -> Channel {
        self.state.channel.get()
    }

    fn invalidate_cache(&self) {
        self.state
            .cache_invalidated
            .set(self.state.cache_invalidated.get() + 1);
        let mut snap = self.state.snapshot.borrow_mut();
        snap.cached = None;
        snap.error = None;
        snap.notice = None;
    }

    fn automatic_install_supported(&self, _metadata: Metadata) -> bool {
        self.state.automatic_install.get()
    }

    fn verified_instructions_supported(&self) -> bool {
        self.state.verified_instructions.get()
    }

    fn can_cancel_install(&self) -> bool {
        self.state.can_cancel_install.get()
    }

    fn try_cancel_current(&self) -> bool {
        if self.state.can_cancel_install.get() {
            self.state
                .canceled_installs
                .set(self.state.canceled_installs.get() + 1);
            true
        } else {
            false
        }
    }

    fn cancel_download(&self) {
        self.state
            .canceled_downloads
            .set(self.state.canceled_downloads.get() + 1);
    }

    fn skip(&self, version: &str) {
        self.state
            .skipped_versions
            .borrow_mut()
            .push(version.to_owned());
        self.state.snapshot.borrow_mut().skipped_version = Some(version.to_owned());
        self.state.snapshot.borrow_mut().notice = None;
    }

    fn acknowledge(&self) {
        self.state
            .acknowledged
            .set(self.state.acknowledged.get() + 1);
        self.state.snapshot.borrow_mut().notice = None;
    }

    fn copy_clipboard(&self, text: String) {
        self.state.copied.borrow_mut().push(text);
    }

    fn restore(&self) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn persist(&self) -> BoxFuture<Result<(), String>> {
        let state = Rc::clone(&self.state);
        Box::pin(async move {
            state.persisted.set(state.persisted.get() + 1);
            Ok(())
        })
    }

    fn begin_check(
        &self,
        trigger: Trigger,
        _frequency: Frequency,
        _metadata: Metadata,
    ) -> Option<BoxFuture<()>> {
        self.state.checks_started.borrow_mut().push(trigger);
        self.state.manual_check_pending.set(false);
        let state = Rc::clone(&self.state);
        Some(Box::pin(async move {
            if let Some(next) = state.check_result.borrow_mut().take() {
                *state.snapshot.borrow_mut() = next;
            }
        }))
    }

    fn open_download_url(&self, url: String, _prompts: Rc<dyn UpdatePrompts>) -> BoxFuture<()> {
        let state = Rc::clone(&self.state);
        Box::pin(async move {
            state.opened_urls.borrow_mut().push(url);
        })
    }

    fn run_install(
        &self,
        _metadata: Metadata,
        check: ReleaseCheck,
        prompts: Rc<dyn UpdatePrompts>,
    ) -> BoxFuture<()> {
        let state = Rc::clone(&self.state);
        Box::pin(async move {
            state
                .installs_started
                .borrow_mut()
                .push(check.release.version.clone());
            let prompt = state.install_prompt.borrow_mut().take();
            if let Some(prompt) = prompt {
                let answer = prompts.ask(prompt).await;
                *state.install_prompt_answer.borrow_mut() = Some(answer);
            }
        })
    }
}

/// Default hooks for [`UpdatesStore`] unit tests.
pub(crate) fn hooks() -> UpdatesHooks {
    UpdatesHooks {
        top_overlay_is_app_update: Rc::new(|| true),
        no_other_overlay_open: Rc::new(|| true),
        back_controls: Rc::new(|| true),
        settings_guarded: Rc::new(|f| f()),
        close_after_shutdown: Rc::new(|| {}),
        flush_bookmarks: Rc::new(|| {}),
        format_timestamp: Rc::new(|ts| format!("ts:{ts}")),
    }
}

#[derive(Clone, Default)]
struct FakeTasks {
    pending: Rc<RefCell<Vec<BoxFuture<()>>>>,
}

impl FakeTasks {
    fn poll_all(&self) {
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut remaining = Vec::new();
        for mut task in self.pending.borrow_mut().drain(..) {
            if task.as_mut().poll(&mut cx).is_pending() {
                remaining.push(task);
            }
        }
        self.pending.borrow_mut().extend(remaining);
    }
}

impl TaskPort for FakeTasks {
    fn spawn(&self, mut task: BoxFuture<()>) {
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        if task.as_mut().poll(&mut cx).is_pending() {
            self.pending.borrow_mut().push(task);
        }
    }
}

#[derive(Clone, Default)]
struct RecordingNotices {
    entries: Rc<RefCell<Vec<StoreNotice>>>,
}

impl NoticePort for RecordingNotices {
    fn notify(&self, notice: StoreNotice) {
        self.entries.borrow_mut().push(notice);
    }
}

fn available_release(version: &str) -> ReleaseCheck {
    ReleaseCheck {
        installed_version: "0.2.1".to_owned(),
        release: ReleaseInfo {
            version: version.to_owned(),
            notes: "Bug fixes and improvements.".to_owned(),
            published_at: Some("2026-12-01T00:00:00Z".to_owned()),
            url: format!("https://example.invalid/releases/v{version}"),
            download: Some(DownloadLink {
                name: format!("patina-{version}.AppImage"),
                url: format!("https://example.invalid/releases/patina-{version}.AppImage"),
                size: 10_000_000,
            }),
        },
        status: ReleaseStatus::UpdateAvailable,
    }
}

#[derive(Clone, PartialEq, Props)]
struct UpdatesFixtureProps {
    case: String,
}

#[component]
fn UpdatesFixture(props: UpdatesFixtureProps) -> impl IntoElement {
    match props.case.as_str() {
        "panel_fact" => check_panel_fact_tracks_release_states_and_errors(),
        "notice" => check_notice_respects_other_overlays_and_accept_opens_dialog(),
        "install_prompt" => check_install_prompt_and_skip_flow_through_fake_port(),
        "channel_change" => check_channel_change_and_beta_labels(),
        other => panic!("unknown updates test case {other}"),
    }
    view().child(text("Updates store checks finished"))
}

fn run_updates_fixture(case: &'static str) {
    let root = Root::new::<UpdatesFixture>(move || UpdatesFixtureProps {
        case: case.to_owned(),
    });
    let mut app =
        crate::test_support::headless::Headless::start(nsh_engine::EngineConfig::new(root))
            .unwrap();
    app.wait_for("text:Updates store checks finished").unwrap();
}

#[test]
fn updates_store_panel_fact_tracks_release_states_and_errors() {
    run_updates_fixture("panel_fact");
}

fn check_panel_fact_tracks_release_states_and_errors() {
    let port = FakeUpdatesPort::default();
    let tasks = FakeTasks::default();
    let notices = RecordingNotices::default();
    let store = UpdatesStore::new(port.clone(), tasks, notices, hooks());

    assert!(store.available());
    let idle = store.panel_fact();
    assert!(!idle.show_primary);
    assert!(!idle.show_skip);

    // Update available with automatic install support.
    port.state.snapshot.borrow_mut().cached = Some(available_release("0.3.0"));
    let update = store.panel_fact();
    assert!(update.show_primary);
    assert!(update.show_skip);
    assert!(update.notes.contains("Bug fixes"));

    // Network error when no cached release is present.
    {
        let mut snap = port.state.snapshot.borrow_mut();
        snap.cached = None;
        snap.error = Some(CheckError::Network);
    }
    let err = store.panel_fact();
    assert!(err.show_primary);
    assert!(!err.show_skip);
}

#[test]
fn updates_store_notice_respects_other_overlays_and_accept_opens_dialog() {
    run_updates_fixture("notice");
}

fn check_notice_respects_other_overlays_and_accept_opens_dialog() {
    let port = FakeUpdatesPort::default();
    let other_overlay = Rc::new(Cell::new(true));
    let mut h = hooks();
    let other_flag = Rc::clone(&other_overlay);
    h.no_other_overlay_open = Rc::new(move || !other_flag.get());

    let pending = Rc::new(RefCell::new(None));
    let gate = Rc::clone(&pending);
    h.settings_guarded = Rc::new(move |then| *gate.borrow_mut() = Some(then));
    let offer = |version: &str| {
        let mut snapshot = port.state.snapshot.borrow_mut();
        snapshot.notice = Some(available_release(version));
        snapshot.cached = snapshot.notice.clone();
    };
    offer("0.3.0");
    let store = UpdatesStore::new(
        port.clone(),
        FakeTasks::default(),
        RecordingNotices::default(),
        h,
    );
    store.bind();

    // Blocked while another overlay is open.
    assert!(!store.notice_open());

    // Visible once no other overlay is open.
    other_overlay.set(false);
    assert!(store.notice_open());

    // A new check replaced the package while the PIN prompt was open.
    store.accept_notice();
    offer("0.4.0");
    pending.borrow_mut().take().unwrap()();
    assert_eq!(port.state.acknowledged.get(), 0);
    assert!(port.state.installs_started.borrow().is_empty());
    assert!(!store.is_open());
    assert!(store.notice_open());

    store.accept_notice();
    pending.borrow_mut().take().unwrap()();
    assert_eq!(port.state.installs_started.borrow().as_slice(), &["0.4.0"]);
    assert!(store.is_open());
    assert_eq!(port.state.acknowledged.get(), 1);
    assert!(!store.notice_open());

    store.close();
    assert!(!store.is_open());
}

#[test]
fn updates_store_channel_change_invalidates_cache_and_formats_beta_states() {
    run_updates_fixture("channel_change");
}

fn check_channel_change_and_beta_labels() {
    let port = FakeUpdatesPort::default();
    let tasks = FakeTasks::default();
    let notices = RecordingNotices::default();
    port.state.snapshot.borrow_mut().cached = Some(available_release("0.4.0-beta.1"));
    let store = UpdatesStore::new(port.clone(), tasks, notices, hooks());
    store.bind();

    // Beta update gets a distinct status label.
    assert_eq!(store.panel_fact().status, "Beta update available");

    // Installed beta ahead of stable gets a distinct status label.
    port.state.snapshot.borrow_mut().cached = Some(ReleaseCheck {
        installed_version: "0.4.0-beta.1".into(),
        status: ReleaseStatus::Ahead,
        release: ReleaseInfo {
            version: "0.3.0".into(),
            notes: "Stable notes".into(),
            published_at: None,
            url: "https://github.com/teng-lin/patina-iptv/releases/tag/v0.3.0".into(),
            download: None,
        },
    });
    assert_eq!(
        store.panel_fact().status,
        "This beta build is ahead of the latest stable release."
    );

    // Unrelated settings change does not invalidate the cache.
    store.on_settings_changed();
    assert_eq!(port.state.cache_invalidated.get(), 0);
    assert!(port.state.snapshot.borrow().cached.is_some());

    // Changing the update channel invalidates cached results immediately.
    port.state.channel.set(Channel::Beta);
    store.on_settings_changed();
    assert_eq!(port.state.cache_invalidated.get(), 1);
    assert!(port.state.snapshot.borrow().cached.is_none());
}

#[test]
fn updates_store_install_prompt_and_skip_flow_through_fake_port() {
    run_updates_fixture("install_prompt");
}

fn check_install_prompt_and_skip_flow_through_fake_port() {
    let port = FakeUpdatesPort::default();
    let tasks = FakeTasks::default();
    let notices = RecordingNotices::default();
    port.state.snapshot.borrow_mut().cached = Some(available_release("0.4.0"));
    *port.state.install_prompt.borrow_mut() = Some(Prompt {
        title: "Install update",
        description: "Ready to install 0.4.0".to_owned(),
        actions: vec![
            PromptAction::from(("install", "Install")),
            PromptAction::CopyCommand("generated install".into()),
        ],
        dismiss: "Cancel",
    });

    let store = UpdatesStore::new(port.clone(), tasks.clone(), notices, hooks());
    store.bind();
    store.open();
    assert!(store.is_open());
    assert_eq!(
        port.state.checks_started.borrow().as_slice(),
        &[Trigger::Manual]
    );

    // Index 0 triggers another manual check; index 1 starts the install handoff.
    store.activate_panel(0);
    assert_eq!(
        port.state.checks_started.borrow().as_slice(),
        &[Trigger::Manual, Trigger::Manual]
    );

    store.activate_panel(1);
    assert_eq!(port.state.installs_started.borrow().as_slice(), &["0.4.0"]);
    let active = store
        .active_prompt()
        .expect("install should mount pending prompt");
    assert!(store.prompt_open());

    // Responding to the prompt resumes and completes the install task.
    store.activate_prompt(&active, 1);
    store.activate_prompt(&active, 0);
    store.activate_prompt(&active, 1);
    tasks.poll_all();
    store.activate_prompt(&active, 1);
    assert_eq!(
        port.state.copied.borrow().as_slice(),
        &["generated install"]
    );
    assert_eq!(
        *port.state.install_prompt_answer.borrow(),
        Some(Some("install"))
    );
    assert!(!store.prompt_open());

    // Index 2 skips the available version.
    store.activate_panel(2);
    assert_eq!(port.state.skipped_versions.borrow().as_slice(), &["0.4.0"]);

    // Back closes the dialog.
    store.key(Action::Back);
    assert!(!store.is_open());
}
