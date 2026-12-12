//! Actions for the guide after playback and overlays have had their turn.
use nsh_core::prelude::Owner;

use super::{Action, Move, Pane, RemoteKey, ViewMode};

pub(super) fn apply(ui: Owner, key: RemoteKey, action: Action) {
    let mv = |m: Move| crate::guide::lists::navigate(ui, m);
    match action {
        Action::Record => record(ui),
        Action::ShowMenu if crate::root::guide::focus_pane(ui) == Pane::Groups => {
            let entry = crate::root::guide::focus_untracked(ui).group;
            let combined =
                crate::wiring::data::combined::active(&crate::wiring::runtime_owner::runtime());
            if ((key == RemoteKey::Menu && !combined && entry == iptv_presentation::lists::ALL)
                || (!crate::root::menu::open_group_options(ui, entry)
                    && crate::root::shared::library_shown_untracked(ui).is_none()
                    && !combined))
                && let Some(store) = ui
                    .run(crate::stores::window::WindowSet::lookup)
                    .main(|main| main.wizard)
            {
                store.open_add();
            }
        }
        Action::ShowMenu if crate::root::guide::focus_pane(ui) == Pane::Rail => {}
        Action::ShowMenu
            if crate::root::chrome::mode(ui) != ViewMode::Fullscreen
                && crate::root::guide::focus_pane(ui) == Pane::Guide =>
        {
            crate::root::menu::open_timeline_context(ui);
        }
        Action::ShowMenu => crate::root::menu::open(ui),
        Action::MoveUp => mv(Move::Up),
        Action::MoveDown => mv(Move::Down),
        Action::MoveLeft => mv(Move::Left),
        Action::MoveRight => mv(Move::Right),
        Action::Select => {
            if !matches!(
                crate::root::guide::focus_pane(ui),
                Pane::Guide | Pane::Groups
            ) || !(crate::guide::missing_favorites::open_from_empty(ui)
                || crate::root::menu::open_empty_group_settings(ui))
            {
                crate::guide::lists::ok(ui);
            }
        }
        Action::ShowGuide => crate::root::chrome::apply(
            ui,
            crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::ShowGuide),
        ),
        Action::ShowGroups => crate::guide::lists::open_groups(ui),
        Action::OpenSearch => crate::root::search::open(ui),
        a @ (Action::JumpToNow
        | Action::HourBack
        | Action::HourForward
        | Action::DayBack
        | Action::DayForward
        | Action::ToggleGroups) => {
            if let Some(store) = ui.run(crate::stores::window::WindowSet::lookup).guide() {
                crate::guide::grid::keys::apply(store, a);
            }
        }
        Action::ReturnToPlayer if crate::root::player::can_return(ui) => {
            crate::root::chrome::apply(
                ui,
                crate::root::chrome::ChromeCommand::ApplyMode(
                    crate::kit::mode::Action::ReturnToPlayer,
                ),
            );
        }
        Action::ToggleFavorite => {
            if let Some(channel) = if crate::root::chrome::mode(ui) == ViewMode::Fullscreen {
                crate::root::player::playing(ui)
            } else {
                crate::guide::lists::focused_channel(ui)
            } {
                crate::guide::favorites::toggle(ui, channel);
            }
        }
        Action::PageUp => page(ui, -1),
        Action::PageDown => page(ui, 1),
        other => log::info!("iptv action {other:?} not implemented yet"),
    }
}

/// Page up/down: moves the focus by the rows on screen.
fn page(ui: Owner, dir: isize) {
    let rows = crate::root::guide::visible_rows(ui).map_or(8, |(a, b)| (b - a).max(1));
    crate::root::guide::command(
        ui,
        crate::root::guide::GuideCommand::Page {
            delta: dir * rows as isize,
        },
    );
}

/// Capture the focused airing before handing off to Recordings. All later
/// checks use the source incarnation, channel key and original UTC window.
fn record(ui: Owner) {
    let Some(channel) = crate::guide::lists::focused_channel(ui) else {
        crate::root::recordings::current(ui, None);
        return;
    };
    let minute = crate::root::guide::focus_untracked(ui).cursor;
    let schedule = crate::wiring::runtime_owner::runtime().schedule();
    let target = iptv_guide::combined::epg_channel(&*schedule, channel).and_then(|(epg, local)| {
        let local_minute = epg.minute(iptv_core::guide::unix_of(&*schedule, minute));
        epg.recording_target(local, local_minute, crate::kit::i18n::tr("No information"))
    });
    let Some(target) = target else {
        crate::kit::toast::notify(crate::kit::i18n::tr("Choose an available channel"));
        return;
    };
    #[cfg(feature = "test-support")]
    if let Some(release) = crate::test_support::record_delivery::capture(&target.original.channel) {
        nsh_core::prelude::spawn(async move {
            if release.await.is_ok() && ui.is_live() {
                crate::root::recordings::current(ui, Some(target));
            }
        });
        return;
    }
    crate::root::recordings::current(ui, Some(target));
}
