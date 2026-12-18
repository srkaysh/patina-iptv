//! Root wiring for [`PipStore`].

use std::rc::Rc;

use iptv_presentation::capabilities;
use iptv_presentation::pip::{Change, OnLeave};
use iptv_presentation::pip_window::Exit;
use nsh_core::prelude::*;

use crate::stores::pip::{PipHooks, PipStore};
use crate::stores::window::WindowSet;

fn store(owner: Owner) -> Option<PipStore> {
    owner.run(WindowSet::lookup).pip()
}

/// Creates a window's [`PipStore`].
pub(crate) fn build_pip_store(owner: Owner, is_main_window: bool) -> PipStore {
    PipStore::new(
        is_main_window,
        PipHooks {
            now_ms: Rc::new(move || crate::root::shared::now_ms(owner)),
            paused: Rc::new(move || crate::root::player::paused(owner)),
            video_size: Rc::new(move || {
                crate::root::player::try_player(owner).and_then(|p| p.main().size.get())
            }),
            listen_choice: Rc::new(move || crate::wiring::listen::choice(owner)),
            listen_heard: Rc::new(move || crate::wiring::listen::heard_alone(owner)),
            listen_sounding: Rc::new(move || crate::wiring::listen::sounding(owner)),
            listen_select: Rc::new(move || crate::wiring::listen::listen(owner)),
            toggle_paused: Rc::new(move || {
                // A finished movie or recording plays again on Play, as the
                // play bar's does; a channel only flips its pause.
                if crate::playback::on_demand::active(owner) {
                    crate::playback::player::toggle_pause(owner);
                } else {
                    crate::root::player::command(
                        owner,
                        crate::root::player::PlayerCommand::TogglePaused,
                    );
                }
            }),
            zappable: Rc::new(move || !crate::root::player::is_on_demand(owner)),
            zap: Rc::new(move |delta| crate::playback::player_keys::zap(owner, delta)),
            exit_back_to_app: Rc::new(move || {
                crate::playback::pip::exit(owner, Exit::BackToApp);
            }),
            exit_close: Rc::new(move || {
                crate::playback::pip::exit(owner, Exit::Close);
            }),
        },
    )
}

pub(crate) fn in_window(owner: Owner) -> bool {
    store(owner).is_some_and(PipStore::in_window)
}

pub(crate) fn in_window_untracked(owner: Owner) -> bool {
    store(owner).is_some_and(PipStore::in_window_untracked)
}

pub(crate) fn active(owner: Owner) -> bool {
    store(owner).is_some_and(PipStore::active)
}

pub(crate) fn beside_app(owner: Owner, is_ipad: bool) -> bool {
    store(owner).is_some_and(|s| s.beside_app(is_ipad))
}

pub(crate) fn ui_shown(owner: Owner) -> bool {
    store(owner).is_none_or(PipStore::ui_shown)
}

pub(crate) fn supported(owner: Owner) -> bool {
    store(owner).is_some_and(PipStore::supported)
}

pub(crate) fn offered_in_strip(owner: Owner) -> Option<bool> {
    store(owner).map(PipStore::offered_in_strip)
}

pub(crate) fn can_enter(owner: Owner, playing: bool) -> bool {
    store(owner).is_some_and(|s| s.can_enter(playing))
}

pub(crate) fn disabled_reason(owner: Owner, playing: bool) -> Option<capabilities::Reason> {
    store(owner).and_then(|s| s.disabled_reason(playing))
}

pub(crate) fn disabled_reason_untracked(
    owner: Owner,
    playing: bool,
) -> Option<capabilities::Reason> {
    store(owner).and_then(|s| s.disabled_reason_untracked(playing))
}

pub(crate) fn prop(owner: Owner, on_leave: OnLeave, playing: bool) -> (bool, u64, u64) {
    store(owner).map_or((false, 0, 0), |s| s.prop(on_leave, playing))
}

pub(crate) fn system_window(owner: Owner) -> bool {
    store(owner).is_some_and(PipStore::system_window)
}

pub(crate) fn dismiss(owner: Owner) -> bool {
    store(owner).is_some_and(PipStore::dismiss)
}

pub(crate) fn configure_desktop(owner: Owner) {
    if let Some(s) = store(owner) {
        s.configure_desktop();
    }
}

pub(crate) fn configure_unsupported(owner: Owner) {
    if let Some(s) = store(owner) {
        s.configure_unsupported();
    }
}

pub(crate) fn request(owner: Owner, playing: bool) -> bool {
    store(owner).is_some_and(|s| s.request(playing))
}

pub(crate) fn apply_report(
    owner: Owner,
    supported: bool,
    tv: bool,
    active: bool,
) -> Option<(Change, bool)> {
    store(owner).and_then(|s| s.apply_report(supported, tv, active))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pip_strip_distinguishes_an_unreported_window_from_a_missing_store() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (window, ()) = nsh_core::element::create_root(|| {
            let owner = Owner::current();
            let pip = build_pip_store(owner, true);
            crate::stores::window::FixtureStores::default()
                .with(pip)
                .provide();
            assert_eq!(offered_in_strip(owner), Some(true));
            configure_unsupported(owner);
            assert_eq!(offered_in_strip(owner), Some(false));
        });
        window.dispose();
        assert_eq!(offered_in_strip(window), None);
    }
}
