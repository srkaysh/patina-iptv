//! Root wiring for [`SettingsStore`].

use std::rc::Rc;

use iptv_runtime::Runtime;
use iptv_runtime::model::SaveFailure;
use nsh_core::prelude::Owner;

use crate::shell::ports::settings::LiveSettingsPort;
use crate::shell::ports::{LiveKeyboardPort, LiveNoticePort, LiveTaskPort};
use crate::stores::settings_screen::{
    BackupCommand, PlaylistControl, SettingsHooks, SettingsPlaylistAction, SettingsStore,
};
use crate::stores::window::WindowSet;

fn store(owner: Owner) -> Option<SettingsStore> {
    owner.run(WindowSet::lookup).main(|main| main.settings)
}

/// Creates the main-window [`SettingsStore`] with its live port and hooks.
pub(crate) fn build_settings_store(
    ui: nsh_core::prelude::Owner,
    rt: Rc<Runtime>,
    playlists: crate::stores::playlists::PlaylistsStore,
    player: crate::playback::player::Player,
) -> SettingsStore {
    let hooks = SettingsHooks {
        mappings_changed: Rc::new(move || crate::root::sports::mappings_changed(ui)),
        request_parental_settings: Rc::new(move |done| {
            crate::wiring::navigation::request(ui, iptv_core::parental::Target::settings(), done);
        }),
        protected_settings: Rc::new(move |done| {
            crate::root::parental::protected_settings(ui, done);
        }),
        settings_guarded: Rc::new(move |done| {
            crate::wiring::navigation::settings_guarded(ui, done);
        }),
        change_pin: Rc::new(move |still_open| {
            if let Some(parental) = ui.run(WindowSet::lookup).parental() {
                parental.change_pin(
                    still_open,
                    Box::new(move || crate::wiring::settings_wiring::refresh(ui)),
                );
            }
        }),
        backup_command: Rc::new(move |cmd| match cmd {
            BackupCommand::ProbePickers => crate::root::backup::probe_pickers(ui),
            BackupCommand::Export => crate::root::backup::export(ui),
            BackupCommand::RequestRestore => crate::root::backup::request_restore(ui),
        }),
        share_library: Rc::new(move || {
            if let Some(store) = ui.run(WindowSet::lookup).main(|main| main.device_sync) {
                store.open_share();
            }
        }),
        import_library: Rc::new(move || {
            if let Some(store) = ui.run(WindowSet::lookup).main(|main| main.device_sync) {
                store.open_import();
            }
        }),
        backup_create_picker: Rc::new(move || crate::root::backup::pickers().create),
        open_updates: Rc::new(move || crate::root::updates::open(ui)),
        open_remote_editor: Rc::new(move || crate::root::remote_editor::open(ui)),
        clear_search_history: Rc::new(move || crate::root::search::clear_history(ui)),
        show_airplay_setup: Rc::new(move || crate::root::cast::show_airplay_setup(ui)),
        airplay_ports: Rc::new(crate::root::cast::airplay_ports),
        playlist_action: Rc::new(move |action| match action {
            SettingsPlaylistAction::Manage => {
                crate::wiring::navigation::manage_playlists(ui);
            }
            SettingsPlaylistAction::Add => crate::wiring::navigation::add_playlist(ui),
            SettingsPlaylistAction::Reorder => crate::wiring::navigation::reorder_playlists(ui),
            SettingsPlaylistAction::Options(id) => {
                crate::wiring::navigation::open_playlist_options(ui, id);
            }
            SettingsPlaylistAction::Delete(id) => {
                crate::root::playlists::open_only(
                    ui,
                    id,
                    iptv_presentation::library::playlists::Only::Delete,
                );
            }
            SettingsPlaylistAction::GuideSources(source) => {
                crate::wiring::navigation::guide_sources(ui, source);
            }
        }),
        playlist_summary: Rc::new(move |p| crate::root::playlists::summary(ui, p).0),
        playlists_task_hint: Rc::new(move || {
            playlists
                .task_open()
                .then(|| crate::root::playlists::hint(ui))
        }),
        reset_watch_history: Rc::new(move || player.reset_watch_history()),
        pacing_so_far: Rc::new(move || crate::playback::pacing::so_far(&player)),
        format_timestamp: Rc::new(|unix| {
            crate::guide::clock::label(unix, crate::guide::clock::wall_unix())
        }),
    };
    let store = SettingsStore::new(
        LiveSettingsPort::new(rt),
        LiveTaskPort,
        LiveNoticePort,
        LiveKeyboardPort,
        hooks,
    );
    if let Some(mut status) = crate::host::vpn::changes() {
        crate::wiring::tasks::spawn_in_app(async move {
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
    nsh_core::prelude::effect(move || {
        crate::root::shared::settings_version(ui);
        crate::root::shared::data_version(ui);
        crate::root::pip::supported(ui);
        nsh_core::prelude::untracked(|| store.on_external_changed());
    });
    nsh_core::prelude::effect(move || {
        crate::root::shared::library_version(ui);
        let _later = nsh_core::prelude::set_timeout(std::time::Duration::ZERO, move || {
            store.playlists_changed();
        });
    });
    store
}

pub(crate) fn is_open(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.is_open())
}

pub(crate) fn open(owner: Owner) {
    if let Some(s) = store(owner) {
        s.open();
    }
}

pub(crate) fn open_sports(owner: Owner) {
    if let Some(s) = store(owner) {
        s.open();
        if let Some(page) = s.shown_pages().iter().position(|&page| page == "sports") {
            s.tap_page(page);
        }
    }
}

pub(crate) fn close(owner: Owner) {
    if let Some(s) = store(owner) {
        s.close();
    }
}

pub(crate) fn back(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.back())
}

pub(crate) fn key(owner: Owner, action: iptv_nav::Action) {
    if let Some(s) = store(owner) {
        s.key(action);
    }
}

pub(crate) fn focused_playlist(owner: Owner) -> Option<(i64, PlaylistControl)> {
    store(owner).and_then(|s| s.focused_playlist())
}

/// Reports a settings save failure from runtime events.
pub(crate) fn save_failed(failure: SaveFailure) {
    crate::kit::toast::notify(crate::kit::settings_words::save_failure(failure));
}
