//! Wires application startup, runtime events, explicit shutdown and foreground lifecycle.

use std::{cell::Cell, rc::Rc, time::Duration};

use nsh_core::element::create_root;
use nsh_core::prelude::*;

use crate::host::diagnostics::StorageGuard;
use crate::stores::settings_screen::SettingsStore;
use crate::wiring::runtime_owner::{runtime, schedule, with_runtime};
use crate::wiring::tasks;

/// Coordinates explicit, idempotent shutdown in a fixed order:
/// 1. Close the plain-Rust ingress gate and detach runtime callbacks.
/// 2. Cancel UI tasks by disposing the task owner while the graph is entered.
/// 3. Drain accepted durable writes without needing the reactive graph.
struct ShutdownState {
    open: Cell<bool>,
    drained: Cell<bool>,
    runtime: Rc<iptv_runtime::Runtime>,
    diagnostics: Cell<Option<StorageGuard>>,
    tasks_owner: Cell<Option<Owner>>,
    ui_owner: Cell<Option<Owner>>,
}

impl ShutdownState {
    fn new(
        runtime: Rc<iptv_runtime::Runtime>,
        diagnostics: StorageGuard,
        tasks_owner: Owner,
        ui_owner: Owner,
    ) -> Rc<Self> {
        Rc::new(Self {
            open: Cell::new(true),
            drained: Cell::new(false),
            runtime,
            diagnostics: Cell::new(Some(diagnostics)),
            tasks_owner: Cell::new(Some(tasks_owner)),
            ui_owner: Cell::new(Some(ui_owner)),
        })
    }

    fn is_open(&self) -> bool {
        self.open.get()
    }

    fn close_ingress(&self) {
        if self.open.replace(false) {
            self.runtime.unbind();
            self.runtime.unbind_browser();
            self.runtime.unbind_recordings();
            tasks::clear_owner();
        }
    }

    fn shutdown(&self, graph_entered: bool) {
        self.close_ingress();
        if graph_entered {
            if let Some(owner) = self.tasks_owner.take()
                && owner.is_live()
            {
                owner.dispose();
            }
            if let Some(owner) = self.ui_owner.take()
                && owner.is_live()
            {
                owner.dispose();
            }
        }
        if !self.drained.replace(true) {
            with_runtime(self.runtime.clone(), || {
                if !runtime().flush_files(Duration::from_secs(5)) {
                    log::error!("iptv persistence: queued file writes did not finish at shutdown");
                }
                if !crate::guide::favorites::flush_on_shutdown() {
                    log::error!(
                        "iptv persistence: queued favorite changes could not be saved at shutdown"
                    );
                }
                if !runtime().drain_services() {
                    log::error!("iptv persistence: store did not drain at shutdown");
                }
            });
            drop(self.diagnostics.take());
        }
    }
}

// The store is built before the app task owner exists. Attach the observer
// during startup, after binding that owner, so shutdown also cancels it.
fn watch_vpn(ui: Owner, store: SettingsStore) {
    if let Some(mut status) = crate::host::vpn::changes() {
        tasks::spawn_in_app(async move {
            use crate::kit::i18n::tr;
            use iptv_core::vpn::VpnState;
            let mut previous = VpnState::Unavailable;
            while ui.is_live() {
                let current = *status.borrow_and_update();
                if current != previous {
                    store.on_external_changed();
                    match current {
                        VpnState::Blocked => {
                            crate::kit::toast::notify(tr("VPN disconnected. Traffic blocked."))
                        }
                        VpnState::Connected if previous == VpnState::Blocked => {
                            crate::kit::toast::notify(tr("VPN connected"))
                        }
                        _ => {}
                    }
                    previous = current;
                }
                if status.changed().await.is_err() {
                    break;
                }
            }
        });
    }
}

/// Startup: browse enabled playlists together when there is more than one,
/// otherwise refresh the active source or open the wizard.
pub(crate) fn start(
    ui: Owner,
    diagnostics: StorageGuard,
    startup_pending: Signal<bool>,
    settings: SettingsStore,
) {
    // Dedicated root owner for detached UI tasks so explicit shutdown can close
    // the ingress gate before cancelling tasks (e.g. a pending backup's `Busy`).
    let (tasks_owner, ()) = create_root(|| {});
    tasks::bind_owner(tasks_owner);
    watch_vpn(ui, settings);
    let shutdown = ShutdownState::new(runtime(), diagnostics, tasks_owner, ui);

    runtime().bind_tasks(tasks::spawn_in_app, |duration| Box::pin(timer(duration)));
    {
        let gate = Rc::clone(&shutdown);
        runtime().bind(move |event| {
            if !gate.is_open() {
                return;
            }
            if crate::wiring::runtime_events::apply(ui, event) && startup_pending.get_untracked() {
                startup_pending.set(false);
            }
        });
    }
    runtime().start_services();
    runtime().bind_sports_preference();
    crate::root::recordings::bind(ui);

    // On engine exit, run explicit shutdown while the reactive graph is still
    // entered so tasks are cancelled after closing the ingress gate.
    {
        let on_quit = Rc::clone(&shutdown);
        nsh_core::element::desktop::on_app_quit(move || {
            on_quit.shutdown(true);
            async {}
        });
    }
    // NSH drops cleanup callbacks without invoking them when the entire Rust
    // runtime exits. Keep a Drop guard inside the cleanup closure so root
    // disposal runs shutdown with the graph entered, and fallback drop still
    // closes the plain-Rust gate and drains accepted writes without the graph.
    struct Drain(Rc<ShutdownState>);
    impl Drop for Drain {
        fn drop(&mut self) {
            self.0.shutdown(false);
        }
    }
    let drain = Drain(Rc::clone(&shutdown));
    nsh_core::prelude::cleanup(move || {
        drain.0.shutdown(true);
        drop(drain);
    });
    // In the background the system may end the process without a teardown:
    // a zap or a settings change made just before must already be on disk.
    // Usually nothing is queued and this returns at once. The Android host
    // also waits for them in `onStop` (`TvActivity.flushPendingWrites`).
    let was_background = std::cell::Cell::new(false);
    effect(move || {
        let background = lifecycle() == nsh_core::platform::Lifecycle::Background;
        let target = crate::host::EXTERNAL_PLAYER
            .then(|| crate::playback::external_player::handoff_target(ui))
            .flatten()
            .or_else(|| runtime().cast_parental_target());
        runtime().set_foreground_for_external(!background, target.as_ref());
        if was_background.replace(background) && !background && crate::host::ANDROID {
            crate::playback::external_player::returned(ui);
        }
        if background && !runtime().flush_files(Duration::from_secs(2)) {
            log::warn!("iptv persistence: queued file writes did not finish in the background");
        }
        if background {
            crate::host::diagnostics::flush();
        }
    });
    crate::wiring::runtime_events::sports_reminders::bind(ui);
    crate::wiring::data::stored::bind(ui);
    crate::root::search::load_saved_history(ui);
    let owner = runtime();
    {
        let gate = Rc::clone(&shutdown);
        owner.bind_browser(move || {
            if !gate.is_open() {
                return iptv_runtime::BrowserState::default();
            }
            iptv_runtime::BrowserState {
                focused_key: crate::wiring::runtime_events::focused_channel(ui)
                    .and_then(|channel| schedule().channel_key(channel)),
                playing: crate::root::player::playing_untracked(ui).is_some(),
            }
        });
    }
    tasks::spawn_in_app(async move {
        let owner = runtime();
        let _ = owner.parental_refresh().await;
        iptv_runtime::data::start(&owner);
        crate::root::live_tune::bind(ui);
    });
}
