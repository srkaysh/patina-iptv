//! Platform Back handler, top-level exit confirmation, and step-back routing.

use iptv_presentation::play_bar::{BackDestination, back_destination};
use nsh_core::prelude::*;

use crate::ViewMode;
use crate::guide::{Pane, lists};
use crate::kit::{mode, overlay::Overlay};
use crate::playback::{browse_playback, external_player, multiview};
use crate::shell::{desktop, exit_confirmation, input, startup_view};

/// How the host leaves the app after the viewer confirmed it, where it
/// asks first ([`confirm_leaving`]).
static LEAVE: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Makes Back at the top level ask before the app leaves: a Yes/No prompt
/// (No focused; Back closes it), and Yes calls `leave`. For a host whose
/// platform asks for that (Samsung's Tizen TVs: an exit confirmation on
/// Return at the app's first screen, `hosts/tizen-nsh`); elsewhere the
/// platform's Back leaves at once. Only the first call counts; make it
/// before the app starts.
pub fn confirm_leaving(leave: fn()) {
    let _ = LEAVE.set(leave);
}

/// Whether Back at the top level asks before leaving ([`confirm_leaving`]).
fn asks_before_leaving() -> bool {
    LEAVE.get().is_some()
}

/// Where Back would leave the app: the prompt instead, where the host asks
/// first ([`confirm_leaving`]); `false` (leave) elsewhere.
pub(crate) fn ask_before_leaving(ui: nsh_core::prelude::Owner) -> bool {
    if !asks_before_leaving() {
        return false;
    }
    crate::root::chooser::open(ui, iptv_presentation::chooser::Kind::Leave);
    true
}

/// Yes in the prompt [`confirm_leaving`] asked for: the host leaves.
pub(crate) fn leave() {
    if let Some(leave) = LEAVE.get() {
        leave();
    }
}

/// Install the platform Back handler while there is an in-app step to take
/// or an exit confirmation to handle. A pending Long Back release takes
/// precedence over both. The default exit is delegated to the platform,
/// so Android handhelds can preview the gesture back to their launcher.
pub(crate) fn bind_back(ui: nsh_core::prelude::Owner) {
    // The desktop platforms send `on_back_press` only from NSH's own root
    // window, never from a declared one, as the main window is: the app
    // binds their Back keys itself (a player window binds its own Escape,
    // `player_windows.rs`; the mouse's back button is `ready_app`'s). In a
    // text field they stay the platform's: Escape there only leaves it.
    if desktop::DESKTOP {
        let macos = crate::host::MACOS.then_some("cmd+[");
        for key in ["escape", "alt+left"].into_iter().chain(macos) {
            let options = KeyOptions {
                when: nsh_core::keymap::When::NotEditing,
                ..Default::default()
            };
            on_key_with(key, options, move |_| {
                if !input::swallow_back(ui) {
                    go_back(ui);
                }
            });
        }
    } else if crate::host::ANDROID {
        // Hardware keyboards and remotes on Android send KEYCODE_ESCAPE without
        // invoking Android's Back callback, and EditText does not blur on Escape.
        // Route Escape through go_back in both editing and non-editing states so
        // it matches Android Back (leaving a text field first, then stepping back).
        let options = KeyOptions {
            when: nsh_core::keymap::When::Always,
            ..Default::default()
        };
        on_key_with("escape", options, move |_| {
            if !input::swallow_back(ui) {
                go_back(ui);
            }
        });
    }
    let back_target = computed(move || {
        let panels = crate::root::panels::shown(ui) != iptv_presentation::panels::Shown::Hidden
            || crate::root::play_bar::shows(ui);
        let menu = crate::root::menu::is_menu_open(ui)
            || crate::root::menu::is_description_open(ui)
            || crate::root::chooser::is_any_open(ui)
            || ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.favorites_editor)
                .is_some_and(|store| store.is_open())
            || crate::root::guide::focus(ui).hint
            || crate::root::channels_list::is_open(ui)
            || crate::root::multiview::picker_is_open(ui);
        (
            crate::root::chrome::mode(ui),
            crate::root::guide::focus_pane(ui),
            panels || menu,
        )
    });
    effect(move || {
        let top = crate::wiring::navigation::top_overlay(ui);
        let rail_root = top.is_none()
            && !desktop::fullscreen()
            && match back_target.get() {
                (ViewMode::Guide, Pane::Rail, false) => true,
                (ViewMode::Overlay, Pane::Rail, false) => {
                    crate::root::player::playing(ui).is_none()
                }
                _ => false,
            };
        let double_back = rail_root
            && exit_confirmation::enabled(ui)
            && lifecycle() == nsh_core::platform::Lifecycle::Active
            && !crate::root::panels::channel_number_active(ui);
        if !double_back {
            crate::root::chrome::apply(
                ui,
                crate::root::chrome::ChromeCommand::SetExitDeadline(None),
            );
        }
        let leaves = match top {
            Some(Overlay::Wizard) => ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.wizard)
                .is_some_and(|store| store.back_leaves()),
            Some(Overlay::StoreStartupFailure) => startup_view::store_failure_back_leaves(ui),
            _ => rail_root,
        } && !crate::root::panels::channel_number_active(ui)
            && !crate::root::chrome::back_guard_armed_reactive(ui);
        if !leaves || asks_before_leaving() || double_back {
            on_back_press(move || {
                input::swallow_back(ui)
                    || if double_back && leaves {
                        exit_confirmation::press(ui)
                    } else {
                        go_back(ui)
                    }
            });
        }
    });
}

/// One step back (the platform's Back, or a key standing in for it);
/// `false` where Back leaves the app. Where the host asks before leaving
/// ([`confirm_leaving`]), every such last step (the guide's rail, the
/// first run's welcome screen, the store failure screen) opens the prompt
/// instead, over every other layer.
pub(crate) fn go_back(ui: nsh_core::prelude::Owner) -> bool {
    // Back acts on the group the guide's focus is on (`lists::settle`).
    crate::guide::lists::settle(ui);
    // A compact window comes back as it was, the video full screen.
    if crate::playback::pip::exit(ui, iptv_presentation::pip_window::Exit::BackToApp) {
        return true;
    }
    external_player::cancel_pending(ui);
    if crate::root::panels::channel_number_active(ui) {
        crate::root::panels::take_channel_number(ui);
        return true;
    }
    crate::root::player::command(ui, crate::root::player::PlayerCommand::CancelPendingZap);
    let player = crate::root::player::player(ui);
    let startup = player.cancel_resume();
    browse_playback::activity(ui);
    untracked(|| {
        let top = crate::wiring::navigation::top_overlay(ui);
        let mode = crate::root::chrome::mode(ui);
        let panels = crate::root::panels::shown(ui) != iptv_presentation::panels::Shown::Hidden
            || crate::root::play_bar::shows(ui);
        let menu = crate::root::menu::is_menu_open(ui)
            || crate::root::menu::is_description_open(ui)
            || crate::root::chooser::is_any_open(ui)
            || ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.favorites_editor)
                .is_some_and(|store| store.is_open());
        // Where the video goes back to; the play bar's label names the same.
        let from = crate::root::play_bar::back_from(ui);
        let to = back_destination(from);
        match (mode, crate::root::guide::focus_pane(ui), panels || menu) {
            _ if top == Some(Overlay::QuitConfirm) => desktop::quit_confirm::back(ui),
            _ if top == Some(Overlay::Leave) => {
                crate::root::chooser::close(ui);
                true
            }
            _ if top == Some(Overlay::KeepPictureMode) => {
                crate::root::rate_match::back_from_prompt(ui);
                true
            }
            _ if top == Some(Overlay::StoreStartupFailure) => startup_view::store_failure_back(ui),
            _ if top == Some(Overlay::Parental) => {
                if let Some(store) = ui.run(crate::stores::window::WindowSet::lookup).parental() {
                    store.close();
                }
                true
            }
            _ if top == Some(Overlay::CastPairing) => {
                crate::root::cast::close_pairing(ui);
                true
            }
            _ if top == Some(Overlay::DeviceSync) => ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.device_sync)
                .is_some_and(|store| store.back()),
            _ if top == Some(Overlay::RestoreReview) => ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.backup)
                .is_some_and(|store| store.back()),
            _ if top == Some(Overlay::AppUpdateNotice) => {
                crate::root::updates::dismiss_notice(ui);
                true
            }
            _ if top == Some(Overlay::AppUpdate) => {
                crate::root::updates::back(ui);
                true
            }
            _ if top == Some(Overlay::Wizard) => ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.wizard)
                .is_some_and(|store| store.back()),
            _ if top == Some(Overlay::Vod) => ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.vod)
                .is_some_and(|store| store.back()),
            _ if top == Some(Overlay::Recordings) => ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.recordings)
                .is_some_and(|store| store.back()),
            _ if top == Some(Overlay::GuideSources) => ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.epg_sources)
                .is_some_and(|store| store.back()),
            _ if top == Some(Overlay::GuideRepair) => ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.guide_repair)
                .is_some_and(|store| store.back()),
            _ if top == Some(Overlay::GuideInspection) => ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.guide_inspect)
                .is_some_and(|store| store.back()),
            _ if top == Some(Overlay::RemoteEditor) => ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.remote_editor)
                .is_some_and(|store| store.back()),
            _ if top == Some(Overlay::Organization) => ui
                .run(crate::stores::window::WindowSet::lookup)
                .organization()
                .is_some_and(|store| store.back()),
            _ if top == Some(Overlay::CustomGroups) => ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.custom_groups)
                .is_some_and(|store| store.back()),
            _ if top == Some(Overlay::Playlists) => ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.playlists)
                .is_some_and(|store| store.back()),
            _ if top == Some(Overlay::Settings) => crate::root::settings_screen::back(ui),
            _ if top == Some(Overlay::GuideAssign) => ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.guide_assign)
                .is_some_and(|store| store.back()),
            _ if top == Some(Overlay::FavoritesEditor) => {
                if let Some(store) = ui
                    .run(crate::stores::window::WindowSet::lookup)
                    .main(|main| main.favorites_editor)
                {
                    store.key(iptv_nav::Action::Back);
                }
                true
            }
            _ if top == Some(Overlay::Chooser) => {
                crate::root::chooser::close(ui);
                true
            }
            _ if matches!(
                top,
                Some(Overlay::Menu | Overlay::PlaylistMenu | Overlay::Description)
            ) =>
            {
                crate::root::menu::back(ui);
                true
            }
            _ if top == Some(Overlay::Sports) => {
                if let Some(store) = crate::root::sports::store(ui)
                    && !(crate::root::sports::watch_notice_allowed(ui)
                        && crate::kit::toast::sports_key(iptv_nav::Action::Back))
                {
                    store.back();
                }
                true
            }
            _ if top == Some(Overlay::Search) => {
                crate::root::search::apply(ui, iptv_presentation::search::SearchAction::Back);
                true
            }
            _ if top == Some(Overlay::ChannelList) => {
                crate::root::channels_list::back(ui);
                true
            }
            _ if top == Some(Overlay::ChannelPicker) => {
                crate::root::multiview::picker_key(ui, iptv_nav::Action::Back);
                true
            }
            // The "Is this…?" card over a game hides; its corner tag stays.
            _ if top.is_none() && input::owner(ui) == input::InputOwner::GameCheck => {
                crate::root::sports_watch::hide(ui);
                true
            }
            // The notice before a frame-rate switch is canceled, or a
            // switch made moments ago reverted: the video stays.
            _ if top.is_none()
                && !menu
                && mode == ViewMode::Fullscreen
                && !input::InputOwner::defers_rate_match(ui)
                && crate::root::rate_match::back(ui) =>
            {
                true
            }
            // The operating system's full screen is restored first; the
            // next Back leaves the video for where it was chosen.
            _ if crate::root::player::surface(ui) == Some(0) && desktop::fullscreen() => {
                desktop::set_fullscreen(false);
                true
            }
            (ViewMode::Fullscreen, _, false) if to == BackDestination::Recordings => {
                crate::root::recordings::open(ui);
                true
            }
            // A movie or an episode: back to its details (#147).
            (ViewMode::Fullscreen, _, false)
                if matches!(to, BackDestination::Movies | BackDestination::Shows)
                    && crate::root::vod::return_from_player(ui) =>
            {
                true
            }
            // A dialog closes, else the active tile goes full screen.
            _ if multiview::is_open(ui) => multiview::back(ui),
            // A tile watched full screen: back to the grid as it was.
            _ if from.tile => multiview::resume(ui),
            (ViewMode::Fullscreen, _, _) if startup && top.is_none() => {
                crate::playback::player_keys::stopped(ui);
                true
            }
            (ViewMode::Fullscreen, _, true) => {
                crate::root::panels::command(ui, crate::root::panels::PanelCommand::Hide);
                crate::root::play_bar::hide(ui);
                true
            }
            (ViewMode::Fullscreen, _, false)
                if to == BackDestination::Sports && crate::root::sports::restore_preview(ui) =>
            {
                true
            }
            (ViewMode::Overlay, _, _) if lists::back_from_game_guide(ui) => true,
            // Hint, past program → now, guide → groups → rail → leave.
            (ViewMode::Overlay, _, _)
                if nsh_core::prelude::untracked(|| crate::root::player::can_return(ui)) =>
            {
                crate::root::chrome::apply(
                    ui,
                    crate::root::chrome::ChromeCommand::ApplyMode(mode::Action::Back),
                );
                true
            }
            (ViewMode::Guide | ViewMode::Overlay, _, _) => lists::back(ui),
            _ => {
                crate::root::chrome::apply(
                    ui,
                    crate::root::chrome::ChromeCommand::ApplyMode(mode::Action::Back),
                );
                true
            }
        }
    }) || ask_before_leaving(ui)
}
