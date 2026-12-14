//! Actions consumed by the visible modal or overlay.
use super::Action;
use crate::shell::overlays::Overlay;

pub(super) fn apply(ui: nsh_core::prelude::Owner, action: Action, fullscreen: bool) -> bool {
    let top = crate::wiring::navigation::top_overlay(ui);
    match top {
        Some(Overlay::QuitConfirm) => crate::shell::desktop::quit_confirm::key(ui, action),
        Some(Overlay::StoreStartupFailure) => {
            crate::shell::startup_view::store_failure_key(ui, action)
        }
        Some(Overlay::KeepPictureMode) => crate::root::rate_match::key(ui, action),
        Some(Overlay::Sports) => {
            if let Some(store) = crate::root::sports::store(ui)
                && !(crate::root::sports::watch_notice_allowed(ui)
                    && crate::kit::toast::sports_key(action))
            {
                store.key(action);
            }
        }
        Some(Overlay::Vod) => {
            if let Some(store) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.vod)
            {
                store.key(action);
            }
        }
        Some(Overlay::Parental) => {
            if let Some(store) = ui.run(crate::stores::window::WindowSet::lookup).parental() {
                store.key(action);
            }
        }
        Some(Overlay::CastPairing) => crate::root::cast::pairing_key(ui, action),
        Some(Overlay::DeviceSync) => {
            if let Some(store) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.device_sync)
            {
                store.key(action);
            }
        }
        Some(Overlay::RestoreReview) => {
            if let Some(store) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.backup)
            {
                store.key(action);
            }
        }
        Some(Overlay::Recordings) => {
            if let Some(store) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.recordings)
            {
                store.key(action);
            }
        }
        Some(Overlay::Wizard) => {
            if let Some(store) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.wizard)
            {
                store.key(action);
            }
        }
        Some(Overlay::GuideRepair) => {
            if let Some(store) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.guide_repair)
            {
                store.key(action);
            }
        }
        Some(Overlay::GuideInspection) => {
            if let Some(store) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.guide_inspect)
            {
                store.key(action);
            }
        }
        Some(Overlay::GuideSources) => {
            if let Some(store) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.epg_sources)
            {
                store.key(action);
            }
        }
        Some(Overlay::RemoteEditor) => {
            if let Some(store) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.remote_editor)
            {
                store.key(action);
            }
        }
        Some(Overlay::Organization) => {
            if let Some(store) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .organization()
            {
                store.key(action);
            }
        }
        Some(Overlay::CustomGroups) => {
            if let Some(store) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.custom_groups)
            {
                store.key(action);
            }
        }
        Some(Overlay::Playlists) => {
            if let Some(store) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.playlists)
            {
                store.key(action);
            }
        }
        Some(Overlay::AppUpdateNotice) => crate::root::updates::notice_key(ui, action),
        Some(Overlay::AppUpdate) => crate::root::updates::key(ui, action),
        Some(Overlay::Settings) => {
            crate::root::settings_screen::key(ui, action);
        }
        Some(Overlay::GuideAssign) => {
            if let Some(store) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.guide_assign)
            {
                store.key(action);
            }
        }
        Some(Overlay::FavoritesEditor) => {
            if let Some(store) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.favorites_editor)
            {
                store.key(action);
            }
        }
        Some(Overlay::ChannelPicker) => crate::root::multiview::picker_key(ui, action),
        Some(Overlay::ChannelList) => crate::root::channels_list::key(ui, action),
        Some(Overlay::Search) => crate::root::search::key(ui, action),
        Some(Overlay::Chooser | Overlay::Leave) => chooser(ui, action, top == Some(Overlay::Leave)),
        Some(Overlay::Description) => description(ui, action),
        Some(Overlay::Menu | Overlay::PlaylistMenu) => menu(ui, action),
        None => {
            return fullscreen && crate::root::settings_screen::key(ui, action);
        }
    }
    true
}

fn chooser(ui: nsh_core::prelude::Owner, action: Action, leave: bool) {
    let Some(store) = ui.run(crate::stores::window::WindowSet::lookup).chooser() else {
        return;
    };
    match action {
        Action::MoveUp => store.move_focus(-1),
        Action::MoveDown => store.move_focus(1),
        Action::MoveLeft if leave => store.focus_leave(false),
        Action::MoveRight if leave => store.focus_leave(true),
        Action::Select => store.pick_focused(),
        Action::Back | Action::ShowMenu => store.close(),
        _ => {}
    }
}

fn description(ui: nsh_core::prelude::Owner, action: Action) {
    crate::root::menu::key_description(ui, action);
}

fn menu(ui: nsh_core::prelude::Owner, action: Action) {
    crate::root::menu::key_menu(ui, action);
}
