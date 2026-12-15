//! Cross-feature root coordinator for Cast, AirPlay, and receiver pairing.

use std::rc::Rc;

use iptv_core::cast::Command;
use iptv_nav::Action;
use iptv_presentation::cast::LocalPlaybackRestriction;
use nsh_core::prelude::*;

use crate::stores::cast::{CastChooserAction, CastHooks, CastStore, PairingAction};
use crate::stores::window::WindowSet;
use crate::wiring::navigation::ChooserKind;

pub(crate) fn store(owner: Owner) -> Option<CastStore> {
    owner.run(WindowSet::lookup).main(|main| main.cast)
}

pub(crate) fn airplay_ports() -> (u16, u16) {
    crate::shell::ports::cast::airplay_ports()
}

pub(crate) fn is_remote(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.is_remote())
}

pub(crate) fn is_busy(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.is_busy())
}

pub(crate) fn paused_intent(owner: Owner) -> Option<bool> {
    store(owner).and_then(|s| s.paused_intent())
}

pub(crate) fn picker_open(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.picker_open())
}

pub(crate) fn pairing_open(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.prompt().is_some())
}

pub(crate) fn available(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.available())
}

pub(crate) fn airplay_beside_cast(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.airplay_beside_cast())
}

pub(crate) fn airplay_in_use(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.airplay_in_use())
}

pub(crate) fn airplay_offered(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.airplay_offered())
}

pub(crate) fn supports(owner: Owner, command: Command) -> bool {
    store(owner).is_none_or(|s| s.supports(command))
}

pub(crate) fn destination_selected(owner: Owner, value: &str) -> bool {
    store(owner).is_some_and(|s| s.destination_selected(value))
}

fn restriction(store: CastStore) -> Option<LocalPlaybackRestriction> {
    // Subscribe to both flags even when the active receiver masks a busy change.
    iptv_presentation::cast::local_playback_restriction(store.is_remote(), store.is_busy())
}

/// Silent query for views and callers that supply their own response.
pub(crate) fn local_playback_restriction(owner: Owner) -> Option<LocalPlaybackRestriction> {
    store(owner).and_then(restriction)
}

/// Reject a blocked action with the standard notice, without subscribing to the store.
pub(crate) fn refuse_local_playback(owner: Owner) -> bool {
    let Some(store) = store(owner) else {
        return false;
    };
    if untracked(|| restriction(store)).is_none() {
        return false;
    }
    store.notify_local_blocked();
    true
}

pub(crate) fn paused(owner: Owner) -> bool {
    store(owner).is_some_and(|cast| cast.interrupted())
        || paused_intent(owner).unwrap_or_else(|| crate::root::player::paused(owner))
}

pub(crate) fn paused_now(owner: Owner) -> bool {
    untracked(|| paused(owner))
}

pub(crate) fn open(owner: Owner) {
    if let Some(s) = store(owner) {
        s.open();
    }
}

pub(crate) fn select_airplay(owner: Owner) {
    if let Some(s) = store(owner) {
        s.select_airplay();
    }
}

pub(crate) fn bump_airplay_menu(owner: Owner) {
    if let Some(s) = store(owner) {
        s.bump_airplay_menu();
    }
}

pub(crate) fn change(owner: Owner, channel: usize) -> bool {
    store(owner).is_some_and(|s| s.change(channel))
}

pub(crate) fn set_paused(owner: Owner, paused: bool) -> bool {
    store(owner).is_some_and(|s| s.set_paused(paused))
}

pub(crate) fn stop(owner: Owner) {
    if let Some(s) = store(owner) {
        s.stop();
    }
}

pub(crate) fn clear_interruption(owner: Owner) {
    if let Some(s) = store(owner) {
        s.clear_interruption();
    }
}

pub(crate) fn volume(owner: Owner, command: Command) -> bool {
    store(owner).is_some_and(|s| s.volume(command))
}

pub(crate) fn pairing_key(owner: Owner, action: Action) {
    if let Some(s) = store(owner) {
        s.pairing_action(PairingAction::Key(action));
    }
}

pub(crate) fn close_pairing(owner: Owner) {
    if let Some(s) = store(owner) {
        s.pairing_action(PairingAction::Close);
    }
}

pub(crate) fn show_airplay_setup(owner: Owner) {
    if let Some(s) = store(owner) {
        s.pairing_action(PairingAction::ShowAirPlaySetup);
    }
}

pub(crate) fn airplay_overlay(owner: Owner, size: f32) -> View {
    match store(owner) {
        Some(s) => crate::screens::airplay::overlay(s, size),
        None => view(),
    }
}

pub(crate) fn airplay_picker(
    ui: nsh_core::prelude::Owner,
    touch: crate::kit::facts::TouchHook,
) -> View {
    let Some(s) = store(ui) else {
        return view();
    };
    let is_main_non_pip =
        crate::root::player::surface(ui) == Some(0) && !crate::root::pip::in_window(ui);
    crate::screens::airplay::picker(
        s,
        is_main_non_pip,
        move || crate::root::play_bar::shows(ui),
        touch,
    )
}

pub(crate) fn hooks(
    ui: nsh_core::prelude::Owner,
    playback: crate::root::player::PlaybackFacts,
) -> CastHooks {
    CastHooks {
        can_cast_playback: Rc::new(move |interrupted| {
            !crate::root::multiview::is_open(ui)
                && !crate::root::pip::in_window(ui)
                && (interrupted || playback.can_cast_live(|| false, || false))
        }),
        playing_channel: Rc::new(move || {
            crate::root::player::facts(ui).and_then(|f| f.playing_channel())
        }),
        main_channel_key: Rc::new(move || {
            crate::root::player::facts(ui).and_then(|f| f.main_stream_key())
        }),
        main_channel_target: Rc::new(move || {
            crate::root::player::facts(ui).and_then(|f| f.main_channel_target())
        }),
        is_paused: Rc::new(move || crate::root::player::facts(ui).is_some_and(|f| f.is_paused())),
        handoff_stop_local: Rc::new(move |target| {
            crate::root::live_tune::cast_stop_local(ui, target);
        }),
        handoff_remote_key: Rc::new(move |key| {
            crate::root::player::command(
                ui,
                crate::root::player::PlayerCommand::SetCastRemoteKey(key),
            );
        }),
        handoff_remote_channel: Rc::new(move |channel| {
            crate::root::player::command(
                ui,
                crate::root::player::PlayerCommand::SetPlaying(channel),
            );
        }),
        handoff_set_paused: Rc::new(move |paused, local_player| {
            crate::root::live_tune::cast_set_paused(ui, paused, local_player);
        }),
        handoff_clear_playing: Rc::new(move || {
            crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPlaying(None));
        }),
        handoff_return: Rc::new(move |channel, restore_paused| {
            crate::root::live_tune::cast_return(ui, channel, restore_paused);
        }),
        cancel_external_handoff: Rc::new(move || {
            crate::playback::external_player::cancel_pending(ui);
        }),
        live_target: Rc::new(move |channel| crate::root::live_tune::live_target(ui, channel)),
        is_cast_chooser_open: Rc::new(move || {
            crate::root::chooser::open_kind_untracked(ui) == Some(ChooserKind::Cast)
        }),
        chooser: Rc::new(move |action| match action {
            CastChooserAction::ShowReceivers(receivers, discovery) => {
                crate::root::chooser::show_receivers(ui, receivers, discovery);
            }
            CastChooserAction::OpenAirPlay => {
                crate::root::chooser::open(ui, ChooserKind::AirPlay);
            }
            CastChooserAction::CloseIfCastOrAirPlay => {
                crate::root::chooser::close_if_cast_or_airplay(ui);
            }
            CastChooserAction::Close => crate::root::chooser::close(ui),
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use iptv_presentation::multiview::Limits;
    use nsh_core::element::{Runtime, create_root};

    use super::*;
    use crate::stores::multiview::MultiviewCommand;

    #[test]
    fn cast_eligibility_tracks_pip_only_when_multiview_is_closed() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let ui = Owner::current();
            let (player, _) = crate::root::player::build_player_store();
            player.command(crate::root::player::PlayerCommand::SetPlaying(Some(0)));
            let multiview = crate::root::multiview::build_multiview_store(ui);
            multiview.command(MultiviewCommand::Open {
                channel: 0,
                limits: Limits {
                    decoders: 4,
                    connections: None,
                },
                windows: Vec::new(),
            });
            let pip = crate::root::pip::build_pip_store(ui, true);
            pip.configure_desktop();
            crate::stores::window::FixtureStores::default()
                .with(player)
                .with(multiview)
                .with(pip)
                .provide();

            let checks = Rc::new(Cell::new(0));
            let observed_checks = Rc::clone(&checks);
            let can_cast = hooks(ui, player.facts()).can_cast_playback;
            let eligible = computed(move || {
                observed_checks.set(observed_checks.get() + 1);
                can_cast(false)
            });

            assert!(!eligible.get(), "the open grid blocks casting");
            let blocked_checks = checks.get();
            assert!(pip.apply_report(true, false, true).is_some());
            assert!(!eligible.get());
            assert_eq!(
                checks.get(),
                blocked_checks,
                "PiP changes must not invalidate eligibility while the grid is open"
            );

            multiview.command(MultiviewCommand::Clear);
            assert!(!eligible.get(), "the PiP window now blocks casting");
            assert!(
                checks.get() > blocked_checks,
                "closing the grid invalidates eligibility"
            );
            assert!(pip.apply_report(true, false, false).is_some());
            assert!(eligible.get(), "leaving PiP restores cast eligibility");
        });
        owner.dispose();
    }
}
