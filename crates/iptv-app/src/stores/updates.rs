//! Feature store for application update discovery, release notes, launch
//! notice, and native package installer prompts.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::time::Duration;

use futures_channel::oneshot;
use iptv_nav::Action;
use nsh_core::prelude::*;

use crate::host::updates::{
    Channel, CheckError, Frequency, Metadata, Prompt, PromptAction, ReleaseCheck, ReleaseStatus,
    Snapshot, Trigger, UpdatePrompts,
};
use crate::kit::i18n::{tr, trf};
use crate::kit::ui_kit;
use crate::stores::ports::{BoxFuture, NoticePort, StoreNotice, TaskPort};

/// Active native installer prompt awaiting a user choice.
pub(crate) struct PendingPrompt {
    pub(crate) prompt: Prompt,
    reply: RefCell<Option<oneshot::Sender<Option<&'static str>>>>,
}

impl PendingPrompt {
    pub(crate) fn respond(&self, answer: Option<&'static str>) {
        if let Some(send) = self.reply.take() {
            let _ = send.send(answer);
        }
    }
}

struct MountedPrompt {
    owner: Owner,
    prompt: Signal<Option<Rc<PendingPrompt>>>,
}

impl Drop for MountedPrompt {
    fn drop(&mut self) {
        if update_owner_live(self.owner) {
            self.prompt.try_set(None);
        }
    }
}

pub(crate) fn update_owner_live(owner: Owner) -> bool {
    // Engine shutdown can drop an accepted task with no graph entered.
    try_global::<()>().is_some() && owner.is_live()
}

/// Typed panel and notice facts rendered by `screens/settings_view/updates.rs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PanelFact {
    pub(crate) status: String,
    pub(crate) details: String,
    pub(crate) notes: String,
    pub(crate) focus: usize,
    pub(crate) download_blocked: bool,
    pub(crate) show_primary: bool,
    pub(crate) primary_label: &'static str,
    pub(crate) show_manual_download: bool,
    pub(crate) show_skip: bool,
    pub(crate) can_cancel: bool,
    pub(crate) show_cancel_download: bool,
}

/// Narrow runtime and host port for [`UpdatesStore`].
pub(crate) trait UpdatesPort {
    fn available(&self) -> bool;
    fn supported(&self) -> bool;
    fn scheduled_enabled(&self) -> bool;
    fn releases_url(&self) -> &'static str;
    fn metadata(&self) -> Metadata;
    fn snapshot(&self) -> Snapshot;
    fn manual_check_pending(&self) -> bool;
    fn queue_manual_check(&self);
    fn progress(&self) -> Option<(u64, u64)>;
    fn pending_url(&self) -> Option<String>;
    fn frequency(&self) -> Frequency;
    fn channel(&self) -> Channel;
    fn invalidate_cache(&self);
    fn automatic_install_supported(&self, metadata: Metadata) -> bool;
    fn verified_instructions_supported(&self) -> bool;
    fn can_cancel_install(&self) -> bool;
    fn try_cancel_current(&self) -> bool;
    fn cancel_download(&self);
    fn skip(&self, version: &str);
    fn acknowledge(&self);
    fn copy_clipboard(&self, text: String);
    fn restore(&self) -> BoxFuture<Result<(), String>>;
    fn persist(&self) -> BoxFuture<Result<(), String>>;
    fn begin_check(
        &self,
        trigger: Trigger,
        frequency: Frequency,
        metadata: Metadata,
    ) -> Option<BoxFuture<()>>;
    fn open_download_url(&self, url: String, prompts: Rc<dyn UpdatePrompts>) -> BoxFuture<()>;
    fn run_install(
        &self,
        metadata: Metadata,
        check: ReleaseCheck,
        prompts: Rc<dyn UpdatePrompts>,
    ) -> BoxFuture<()>;
}

/// Cross-feature hooks needed by [`UpdatesStore`].
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct UpdatesHooks {
    pub(crate) top_overlay_is_app_update: Rc<dyn Fn() -> bool>,
    pub(crate) no_other_overlay_open: Rc<dyn Fn() -> bool>,
    pub(crate) back_controls: Rc<dyn Fn() -> bool>,
    pub(crate) settings_guarded: Rc<dyn Fn(Box<dyn FnOnce()>)>,
    pub(crate) close_after_shutdown: Rc<dyn Fn()>,
    pub(crate) flush_bookmarks: Rc<dyn Fn()>,
    pub(crate) format_timestamp: Rc<dyn Fn(i64) -> String>,
}

struct UpdatesDeps {
    port: Rc<dyn UpdatesPort>,
    tasks: Rc<dyn TaskPort>,
    notices: Rc<dyn NoticePort>,
    hooks: UpdatesHooks,
}

/// Per-window store for application updates, launch notice, and installer prompts.
#[derive(Clone, Copy)]
pub(crate) struct UpdatesStore {
    owner: Owner,
    dialog_open: Signal<bool>,
    revision: Signal<u64>,
    ready: Signal<bool>,
    install_busy: Signal<bool>,
    stage: Signal<Option<&'static str>>,
    feedback: Signal<Option<&'static str>>,
    cancel_requested: Signal<bool>,
    pending_dismissed: Signal<bool>,
    focus: Signal<usize>,
    notes_scroll: ui_kit::FocusScroll,
    prompt: Signal<Option<Rc<PendingPrompt>>>,
    prompt_focus: Signal<usize>,
    prompt_scroll: ui_kit::FocusScroll,
    last_channel: Stored<Cell<Channel>>,
    channel_dirty: Stored<Cell<bool>>,
    deps: Stored<UpdatesDeps>,
}

struct StorePrompts(UpdatesStore);

impl UpdatePrompts for StorePrompts {
    fn notify(&self, key: &'static str) {
        if !self.0.owner.is_live() {
            return;
        }
        if self.is_open() {
            self.0.feedback.set(Some(key));
            announce_for_accessibility(tr(key));
        } else {
            self.0.notices().notify(StoreNotice::UpdateHostMessage(key));
        }
    }

    fn stage(&self, key: &'static str) {
        if self.0.owner.is_live() {
            self.0.stage.set(Some(key));
        }
    }

    fn translate(&self, key: &'static str) -> &'static str {
        tr(key)
    }

    fn format(&self, key: &'static str, values: &[(&'static str, String)]) -> String {
        let args: Vec<_> = values
            .iter()
            .map(|(name, value)| (*name, value.as_str().into()))
            .collect();
        trf(key, &args)
    }

    fn is_open(&self) -> bool {
        self.0.owner.is_live() && self.0.dialog_open.get()
    }

    fn is_live(&self) -> bool {
        self.0.owner.is_live()
    }

    fn cancelled(&self) -> bool {
        self.0.cancel_requested.get_untracked()
    }

    fn wait_cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + '_>> {
        let store = self.0;
        Box::pin(async move {
            loop {
                if !store.owner.is_live() || store.cancel_requested.get_untracked() {
                    return;
                }
                let (send, reply) = oneshot::channel();
                let _timer = store.owner.run(move || {
                    set_timeout(Duration::from_millis(100), move || {
                        let _ = send.send(());
                    })
                });
                if reply.await.is_err() {
                    return;
                }
            }
        })
    }

    fn ask(&self, prompt: Prompt) -> Pin<Box<dyn Future<Output = Option<&'static str>> + '_>> {
        let store = self.0;
        Box::pin(async move {
            if !store.owner.is_live() || store.prompt.with_untracked(Option::is_some) {
                return None;
            }
            let (send, reply) = oneshot::channel();
            let _mounted = MountedPrompt {
                owner: store.owner,
                prompt: store.prompt,
            };
            batch(move || {
                store.prompt_focus.set(0);
                store.prompt_scroll.reset();
                store.prompt.set(Some(Rc::new(PendingPrompt {
                    prompt,
                    reply: RefCell::new(Some(send)),
                })));
            });
            reply.await.ok().flatten()
        })
    }

    fn open_url<'a>(&'a self, url: &'a str) -> Pin<Box<dyn Future<Output = ()> + 'a>> {
        let port = self.0.port();
        let prompts: Rc<dyn UpdatePrompts> = Rc::new(StorePrompts(self.0));
        let url = url.to_owned();
        Box::pin(async move { port.open_download_url(url, prompts).await })
    }

    fn close_after_shutdown(&self) {
        (self.0.hooks().close_after_shutdown)();
    }

    fn flush_bookmarks(&self) {
        (self.0.hooks().flush_bookmarks)();
    }
}

struct InstallOperation {
    owner: Owner,
    busy: Signal<bool>,
    panel_open: Signal<bool>,
    focus: Signal<usize>,
    pending_dismissed: Signal<bool>,
    revision: Signal<u64>,
}

impl Drop for InstallOperation {
    fn drop(&mut self) {
        if update_owner_live(self.owner) {
            self.busy.set(false);
            if !self.panel_open.get_untracked() {
                self.focus.set(0);
            }
            self.pending_dismissed.set(false);
            self.revision
                .update(|revision| *revision = revision.wrapping_add(1));
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum NoticeAction {
    Accept,
    Dismiss,
}

fn notice_navigation(focus: Signal<usize>, action: Action) -> Option<NoticeAction> {
    match action {
        Action::MoveLeft | Action::MoveUp => focus.set(0),
        Action::MoveRight | Action::MoveDown => focus.set(1),
        Action::Select if focus.get_untracked() == 0 => return Some(NoticeAction::Accept),
        Action::Select | Action::Back | Action::ShowMenu => return Some(NoticeAction::Dismiss),
        _ => {}
    }
    None
}

fn error_message(error: &CheckError) -> &'static str {
    match error {
        CheckError::RateLimited => tr("GitHub is busy. Try checking again later."),
        CheckError::Network | CheckError::Timeout => {
            tr("Could not connect to GitHub. Check your connection and try again.")
        }
        CheckError::Unverified => tr("The update could not be verified. Try again."),
        _ => tr("Update check failed. Try again."),
    }
}

fn status_for(
    state: &Snapshot,
    initialized: bool,
    install_busy: bool,
    progress: Option<(u64, u64)>,
    pending: bool,
    installing: bool,
) -> String {
    if install_busy {
        if let Some((received, total)) = progress {
            let percent = (u128::from(received) * 100 / u128::from(total.max(1)))
                .min(100)
                .to_string();
            return trf(
                "Downloading update: {percent}%",
                &[("percent", percent.as_str().into())],
            );
        }
        if installing {
            return tr("Installing update…").to_owned();
        }
        return tr("Checking…").to_owned();
    }
    if state.checking || !initialized {
        return tr("Checking…").to_owned();
    }
    if let Some(error) = &state.error {
        return error_message(error).to_owned();
    }
    if pending {
        return tr("Update ready to install.").to_owned();
    }
    state.cached.as_ref().map_or_else(
        || tr("Check for updates").to_owned(),
        |check| match check.status {
            ReleaseStatus::Current => tr("Patina is up to date.").to_owned(),
            ReleaseStatus::Ahead => {
                if check.installed_version.contains('-') && !check.release.is_prerelease() {
                    tr("This beta build is ahead of the latest stable release.").to_owned()
                } else {
                    tr("This build is newer than the latest public release.").to_owned()
                }
            }
            ReleaseStatus::UpdateAvailable => {
                if check.release.is_prerelease() {
                    tr("Beta update available").to_owned()
                } else {
                    tr("Update available").to_owned()
                }
            }
            ReleaseStatus::NoCompatiblePackage => tr(
                "A newer version is available, but there is no compatible package for this installation.",
            )
            .to_owned(),
        },
    )
}

fn panel_controls(
    newer: bool,
    manual_download: bool,
    install_busy: bool,
    checking: bool,
    cancelable: bool,
    releases_fallback: bool,
) -> Vec<usize> {
    let blocked = install_busy || checking;
    let mut controls = Vec::new();
    if !blocked {
        controls.push(0);
    }
    if !blocked {
        if newer || releases_fallback {
            controls.push(1);
        }
        if manual_download {
            controls.push(5);
        }
    }
    if newer && (!install_busy || cancelable) {
        controls.push(2);
    }
    controls.push(3);
    if install_busy && cancelable {
        controls.push(4);
    }
    controls
}

impl UpdatesStore {
    pub(crate) fn new(
        port: impl UpdatesPort + 'static,
        tasks: impl TaskPort + 'static,
        notices: impl NoticePort + 'static,
        hooks: UpdatesHooks,
    ) -> Self {
        let initial_channel = port.channel();
        Self {
            owner: Owner::current(),
            dialog_open: signal(false),
            revision: signal(0),
            ready: signal(false),
            install_busy: signal(false),
            stage: signal(None),
            feedback: signal(None),
            cancel_requested: signal(false),
            pending_dismissed: signal(false),
            focus: signal(0),
            notes_scroll: ui_kit::FocusScroll::new(),
            prompt: signal_with(None, nsh_core::element::SignalEquals::Never),
            prompt_focus: signal(0),
            prompt_scroll: ui_kit::FocusScroll::new(),
            last_channel: stored(Cell::new(initial_channel)),
            channel_dirty: stored(Cell::new(false)),
            deps: stored(UpdatesDeps {
                port: Rc::new(port),
                tasks: Rc::new(tasks),
                notices: Rc::new(notices),
                hooks,
            }),
        }
    }

    pub(crate) fn on_settings_changed(&self) {
        let port = self.port();
        let current = port.channel();
        let changed = self
            .last_channel
            .with(|slot| slot.replace(current) != current);
        if changed {
            let ready = self.ready.get_untracked();
            if !ready {
                self.channel_dirty.with(|dirty| dirty.set(true));
            }
            port.invalidate_cache();
            self.feedback.set(None);
            if ready {
                self.persist();
                if port.manual_check_pending() {
                    self.check(Trigger::Manual);
                }
            } else {
                self.changed();
            }
        }
    }

    fn port(&self) -> Rc<dyn UpdatesPort> {
        self.deps.with(|d| Rc::clone(&d.port))
    }

    fn tasks(&self) -> Rc<dyn TaskPort> {
        self.deps.with(|d| Rc::clone(&d.tasks))
    }

    fn notices(&self) -> Rc<dyn NoticePort> {
        self.deps.with(|d| Rc::clone(&d.notices))
    }

    fn hooks(&self) -> UpdatesHooks {
        self.deps.with(|d| d.hooks.clone())
    }

    fn changed(&self) {
        self.revision
            .update(|revision| *revision = revision.wrapping_add(1));
    }

    fn snapshot(&self) -> Snapshot {
        self.revision.get();
        self.port().snapshot()
    }

    fn initialized(&self) -> bool {
        self.ready.get() && self.port().metadata().ready()
    }

    fn checking(&self) -> bool {
        !self.initialized() || self.snapshot().checking
    }

    fn download_blocked(&self) -> bool {
        self.install_busy.get() || self.checking()
    }

    fn releases_fallback(&self) -> bool {
        let state = self.snapshot();
        state.cached.is_none() && state.error.is_some()
    }

    fn newer(&self) -> bool {
        self.snapshot().cached.is_some_and(|check| {
            matches!(
                check.status,
                ReleaseStatus::UpdateAvailable | ReleaseStatus::NoCompatiblePackage
            )
        })
    }

    fn manual_download_visible(&self) -> bool {
        let port = self.port();
        self.newer()
            && (port.automatic_install_supported(port.metadata())
                || port.verified_instructions_supported())
            && self
                .snapshot()
                .cached
                .is_some_and(|check| check.release.download.is_some())
    }

    fn pending_ready(&self) -> bool {
        let Some(asset) = self.port().pending_url() else {
            return false;
        };
        self.snapshot()
            .cached
            .and_then(|check| check.release.download)
            .is_some_and(|download| download.url == asset)
    }

    fn cancellation_allowed(&self) -> bool {
        self.revision.get();
        !self.install_busy.get() || self.port().can_cancel_install()
    }

    fn current_controls(&self) -> Vec<usize> {
        panel_controls(
            self.newer(),
            self.manual_download_visible(),
            self.install_busy.get_untracked(),
            self.checking(),
            self.cancellation_allowed(),
            self.releases_fallback(),
        )
    }

    pub(crate) fn available(&self) -> bool {
        self.port().available()
    }

    pub(crate) fn is_open(&self) -> bool {
        self.dialog_open.get()
    }

    pub(crate) fn prompt_open(&self) -> bool {
        self.port().available() && self.prompt.with(Option::is_some)
    }

    pub(crate) fn overlay_open(&self) -> bool {
        self.is_open() || self.prompt_open()
    }

    pub(crate) fn notice_open(&self) -> bool {
        if !self.port().available() {
            return false;
        }
        let state = self.snapshot();
        if self.dialog_open.get()
            || state.checking
            || self.install_busy.get()
            || (state.notice.is_none() && (!self.pending_ready() || self.pending_dismissed.get()))
        {
            return false;
        }
        (self.hooks().no_other_overlay_open)()
    }

    pub(crate) fn notice_pending_ready(&self) -> bool {
        self.pending_ready()
    }

    pub(crate) fn focus(&self) -> usize {
        self.focus.get()
    }

    pub(crate) fn notes_scroll(&self) -> ui_kit::FocusScroll {
        self.notes_scroll
    }

    pub(crate) fn active_prompt(&self) -> Option<Rc<PendingPrompt>> {
        self.prompt.get()
    }

    pub(crate) fn prompt_focus(&self) -> usize {
        self.prompt_focus.get()
    }

    pub(crate) fn prompt_scroll(&self) -> ui_kit::FocusScroll {
        self.prompt_scroll
    }

    pub(crate) fn sync_panel_focus(&self) {
        let focus = self.focus.get();
        let busy = self.install_busy.get();
        let checking = self.checking();
        let cancelable = self.cancellation_allowed();
        let controls = panel_controls(
            self.newer(),
            self.manual_download_visible(),
            busy,
            checking,
            cancelable,
            self.releases_fallback(),
        );
        if !controls.contains(&focus) {
            self.focus.set(if busy && cancelable {
                4
            } else if busy || checking {
                3
            } else {
                0
            });
        }
    }

    pub(crate) fn clamp_prompt_focus(&self, show_dismiss: bool, dismiss_at: usize) {
        if !show_dismiss && self.prompt_focus.get() >= dismiss_at {
            self.prompt_focus.set(dismiss_at.saturating_sub(1));
        }
    }

    pub(crate) fn panel_fact(&self) -> PanelFact {
        let port = self.port();
        let state = self.snapshot();
        let busy = self.install_busy.get();
        let progress = port.progress();
        let installing = busy && !port.can_cancel_install();
        let pending = self.pending_ready();
        let status = if busy
            && !installing
            && progress.is_none()
            && let Some(stage) = self.stage.get()
        {
            tr(stage).to_owned()
        } else if !busy
            && !state.checking
            && let Some(feedback) = self.feedback.get()
        {
            tr(feedback).to_owned()
        } else {
            status_for(
                &state,
                self.initialized(),
                busy,
                progress,
                pending,
                installing,
            )
        };
        let installed = trf(
            "Installed version: {version}",
            &[("version", env!("CARGO_PKG_VERSION").into())],
        );
        let format_ts = self.hooks().format_timestamp;
        let checked = state
            .last_success
            .map(|time| {
                let time = format_ts(time);
                trf(
                    "Last successful check: {time}",
                    &[("time", time.as_str().into())],
                )
            })
            .unwrap_or_default();
        let details = match &state.cached {
            None => {
                if checked.is_empty() {
                    installed
                } else {
                    format!("{installed}\n{checked}")
                }
            }
            Some(check) => {
                let latest = trf(
                    "Latest version: {version}",
                    &[("version", check.release.version.as_str().into())],
                );
                let date = check.release.published_at.as_deref().unwrap_or("");
                let dates = [date, &checked]
                    .into_iter()
                    .filter(|value| !value.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                format!("{installed} · {latest}\n{dates}")
            }
        };
        let notes = state.cached.as_ref().map_or_else(String::new, |check| {
            if check.release.notes.trim().is_empty() {
                tr("No release notes were provided.").to_owned()
            } else {
                check.release.notes.clone()
            }
        });
        let primary_label = if pending {
            tr("Install update")
        } else if state
            .cached
            .as_ref()
            .is_none_or(|check| check.release.download.is_none())
        {
            tr("Release notes and downloads")
        } else if port.automatic_install_supported(port.metadata()) {
            tr("Download and update")
        } else if port.verified_instructions_supported() {
            tr("Installation instructions")
        } else {
            tr("Download package")
        };
        let newer = self.newer();
        let can_cancel = self.cancellation_allowed();
        PanelFact {
            status,
            details,
            notes,
            focus: self.focus.get(),
            download_blocked: self.download_blocked(),
            show_primary: newer || self.releases_fallback(),
            primary_label,
            show_manual_download: self.manual_download_visible(),
            show_skip: newer,
            can_cancel,
            show_cancel_download: busy && can_cancel,
        }
    }

    pub(crate) fn bind(&self) {
        let port = self.port();
        if !port.available() || !port.supported() {
            return;
        }
        let store = *self;
        let started = Cell::new(false);
        let was_foreground = Cell::new(false);
        effect(move || {
            let foreground = lifecycle() != nsh_core::platform::Lifecycle::Background;
            if !store.ready.get() || !store.port().metadata().ready() {
                return;
            }
            let resumed = !was_foreground.replace(foreground) && foreground;
            if resumed {
                let first = !started.replace(true);
                let trigger = if store.port().manual_check_pending() {
                    Trigger::Manual
                } else if !first {
                    Trigger::Automatic
                } else {
                    Trigger::Startup
                };
                if trigger == Trigger::Manual || store.port().scheduled_enabled() {
                    store.check(trigger);
                }
            } else if foreground && store.port().manual_check_pending() {
                store.check(Trigger::Manual);
            }
        });
        effect(move || {
            if store.dialog_open.get()
                && lifecycle() != nsh_core::platform::Lifecycle::Background
                && (store.hooks().top_overlay_is_app_update)()
                && store.snapshot().notice.is_some()
            {
                store.acknowledge();
            }
        });
        let restore_port = self.port();
        self.tasks().spawn(Box::pin(async move {
            if let Err(error) = restore_port.restore().await {
                log::warn!("iptv update schedule restore failed: {error}");
            }
            if store.owner.is_live() {
                if store.channel_dirty.with(|dirty| dirty.replace(false)) {
                    restore_port.invalidate_cache();
                    store.persist();
                }
                store.ready.set(true);
                store.timer();
            }
        }));
    }

    fn timer(&self) {
        let store = *self;
        self.owner.run(move || {
            let _timer = set_timeout(Duration::from_secs(60), move || {
                if !store.owner.is_live() {
                    return;
                }
                if store.port().scheduled_enabled()
                    && lifecycle() != nsh_core::platform::Lifecycle::Background
                {
                    store.check(Trigger::Automatic);
                }
                store.timer();
            });
        });
    }

    pub(crate) fn open(&self) {
        let port = self.port();
        if !port.available() || !port.supported() {
            return;
        }
        self.focus.set(0);
        self.notes_scroll.reset();
        self.dialog_open.set(true);
        port.queue_manual_check();
        if self.ready.get_untracked() {
            self.check(Trigger::Manual);
        }
    }

    pub(crate) fn close(&self) {
        if !self.port().available() {
            self.dialog_open.set(false);
            return;
        }
        let store = *self;
        batch(move || {
            store.focus.set(0);
            store.dialog_open.set(false);
        });
    }

    pub(crate) fn back(&self) {
        if !self.port().available() {
            return;
        }
        if let Some(prompt) = self.prompt.get_untracked() {
            prompt.respond(None);
        } else {
            self.close();
        }
    }

    pub(crate) fn dismiss_notice(&self) {
        if !self.port().available() {
            return;
        }
        self.pending_dismissed.set(true);
        self.acknowledge();
    }

    // A background check or a channel change can replace the offered package
    // while settings access is pending. A ready installer is a different choice
    // from starting a download, even for the same release.
    fn notice_target(&self) -> Option<(Channel, ReleaseCheck, bool)> {
        let snapshot = self.snapshot();
        let cached = snapshot.cached?;
        let ready = self.pending_ready();
        if self.dialog_open.get_untracked()
            || !self.port().available()
            || self.download_blocked()
            || (snapshot.notice.as_ref() != Some(&cached)
                && (!ready || self.pending_dismissed.get_untracked()))
        {
            return None;
        }
        Some((self.port().channel(), cached, ready))
    }

    pub(crate) fn accept_notice(&self) {
        let Some(target) = self.notice_target() else {
            return;
        };
        let store = *self;
        (self.hooks().settings_guarded)(Box::new(move || {
            if !store.owner.is_live() || store.notice_target() != Some(target) {
                return;
            }
            let port = store.port();
            let use_panel = port.automatic_install_supported(port.metadata())
                || port.verified_instructions_supported();
            if store.accept_notice_unlocked(use_panel) {
                store.download();
            }
        }));
    }

    fn accept_notice_unlocked(&self, use_panel: bool) -> bool {
        if self.download_blocked() {
            return false;
        }
        self.pending_dismissed.set(true);
        self.acknowledge();
        if use_panel {
            self.focus.set(0);
            self.notes_scroll.reset();
            self.dialog_open.set(true);
        }
        true
    }

    pub(crate) fn activate_panel(&self, index: usize) {
        if !self.current_controls().contains(&index) {
            return;
        }
        match index {
            0 => self.check(Trigger::Manual),
            1 => self.download(),
            2 if self.newer() => self.skip(),
            3 => self.close(),
            4 if self.install_busy.get_untracked() => {
                if self.cancel_download() {
                    StorePrompts(*self).notify(iptv_core::message::key("Update cancelled"));
                }
            }
            5 if self.manual_download_visible() => self.manual_download(),
            _ => {}
        }
    }

    pub(crate) fn activate_prompt(&self, prompt: &PendingPrompt, at: usize) {
        if !self.owner.is_live()
            || !self.prompt.with_untracked(|current| {
                current
                    .as_deref()
                    .is_some_and(|active| std::ptr::eq(active, prompt))
            })
            || prompt.reply.borrow().is_none()
        {
            return;
        }
        match prompt.prompt.actions.get(at) {
            Some(PromptAction::Answer { id, .. }) => prompt.respond(Some(id)),
            Some(PromptAction::CopyCommand(command)) => {
                self.port().copy_clipboard(command.clone());
                self.notices()
                    .notify(StoreNotice::UpdateCopiedInstallCommand);
            }
            None => prompt.respond(None),
        }
    }

    pub(crate) fn key(&self, action: Action) {
        if !self.port().available() {
            return;
        }
        if let Some(prompt) = self.prompt.get_untracked() {
            let show_dismiss = prompt.prompt.dismiss != "Close" || (self.hooks().back_controls)();
            let count = prompt.prompt.actions.len() + usize::from(show_dismiss);
            let at = self
                .prompt_focus
                .get_untracked()
                .min(count.saturating_sub(1));
            match action {
                Action::MoveLeft => self.prompt_focus.set(at.saturating_sub(1)),
                Action::MoveRight => self.prompt_focus.set((at + 1).min(count.saturating_sub(1))),
                Action::MoveUp => self.prompt_scroll.scroll_by(-160.0),
                Action::MoveDown => self.prompt_scroll.scroll_by(160.0),
                Action::Select if count > 0 => self.activate_prompt(&prompt, at),
                Action::Back | Action::ShowMenu => prompt.respond(None),
                _ => {}
            }
            return;
        }
        let at = self.focus.get_untracked();
        let controls = self.current_controls();
        let position = controls.iter().position(|index| *index == at).unwrap_or(0);
        match action {
            Action::MoveLeft => self.focus.set(controls[position.saturating_sub(1)]),
            Action::MoveRight => self
                .focus
                .set(controls[(position + 1).min(controls.len() - 1)]),
            Action::MoveUp => self.notes_scroll.scroll_by(-160.0),
            Action::MoveDown => self.notes_scroll.scroll_by(160.0),
            Action::Select => self.activate_panel(at),
            _ => {}
        }
    }

    pub(crate) fn notice_key(&self, action: Action) {
        if !self.port().available() {
            return;
        }
        match notice_navigation(self.focus, action) {
            Some(NoticeAction::Accept) => self.accept_notice(),
            Some(NoticeAction::Dismiss) => self.dismiss_notice(),
            None => {}
        }
    }

    fn check(&self, trigger: Trigger) {
        let port = self.port();
        if self.install_busy.get_untracked()
            || !self.ready.get_untracked()
            || !port.metadata().ready()
        {
            return;
        }
        let frequency = port.frequency();
        let Some(check) = port.begin_check(trigger, frequency, port.metadata()) else {
            return;
        };
        self.feedback.set(None);
        self.changed();
        let store = *self;
        let notices = self.notices();
        self.tasks().spawn(Box::pin(async move {
            check.await;
            let live = store.owner.is_live();
            if live {
                if !store.dialog_open.get_untracked() {
                    store.focus.set(0);
                }
                store.changed();
            }
            if let Err(error) = port.persist().await {
                log::warn!("iptv update schedule save failed: {error}");
                if live && store.owner.is_live() && trigger == Trigger::Manual {
                    notices.notify(StoreNotice::UpdatePreferencesSaveFailed);
                }
            }
        }));
    }

    fn persist(&self) {
        self.changed();
        let store = *self;
        let port = self.port();
        let notices = self.notices();
        self.tasks().spawn(Box::pin(async move {
            if let Err(error) = port.persist().await {
                log::warn!("iptv update preferences save failed: {error}");
                if store.owner.is_live() {
                    notices.notify(StoreNotice::UpdatePreferencesSaveFailed);
                }
            }
        }));
    }

    fn skip(&self) {
        if !self.cancel_download() {
            return;
        }
        if let Some(check) = self.snapshot().cached {
            self.port().skip(&check.release.version);
            self.persist();
        }
        self.close();
    }

    fn acknowledge(&self) {
        self.port().acknowledge();
        self.persist();
    }

    fn cancel_download(&self) -> bool {
        let port = self.port();
        if !port.try_cancel_current() {
            self.changed();
            return false;
        }
        self.cancel_requested.set(true);
        port.cancel_download();
        self.changed();
        true
    }

    fn manual_download(&self) {
        if self.download_blocked() {
            return;
        }
        if let Some(download) = self
            .snapshot()
            .cached
            .and_then(|check| check.release.download)
        {
            let port = self.port();
            let prompts: Rc<dyn UpdatePrompts> = Rc::new(StorePrompts(*self));
            self.tasks().spawn(Box::pin(async move {
                port.open_download_url(download.url, prompts).await
            }));
        }
    }

    fn progress_timer(&self) {
        let store = *self;
        self.owner.run(move || {
            let _timer = set_timeout(Duration::from_millis(200), move || {
                if store.owner.is_live() && store.install_busy.get_untracked() {
                    store.changed();
                    store.progress_timer();
                }
            });
        });
    }

    fn download(&self) {
        if self.download_blocked() {
            return;
        }
        let port = self.port();
        let Some(check) = self.snapshot().cached else {
            if self.releases_fallback() {
                let prompts: Rc<dyn UpdatePrompts> = Rc::new(StorePrompts(*self));
                let url = port.releases_url().to_owned();
                self.tasks().spawn(Box::pin(async move {
                    port.open_download_url(url, prompts).await
                }));
            }
            return;
        };
        if !self.newer() {
            return;
        }
        self.stage.set(None);
        self.feedback.set(None);
        self.install_busy.set(true);
        self.cancel_requested.set(false);
        let operation = InstallOperation {
            owner: self.owner,
            busy: self.install_busy,
            panel_open: self.dialog_open,
            focus: self.focus,
            pending_dismissed: self.pending_dismissed,
            revision: self.revision,
        };
        self.progress_timer();
        let metadata = port.metadata();
        let prompts: Rc<dyn UpdatePrompts> = Rc::new(StorePrompts(*self));
        self.tasks().spawn(Box::pin(async move {
            let _operation = operation;
            port.run_install(metadata, check, prompts).await;
        }));
    }
}

#[cfg(test)]
mod tests;
