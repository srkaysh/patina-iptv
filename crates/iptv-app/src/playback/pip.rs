//! Picture in picture: what plays (a channel, a movie, an episode or a
//! recording) in a small window over other apps, video only. The state is
//! `iptv_presentation::pip`.
//!
//! **Android phones and tablets**: a system window. It opens from the
//! control strip's button, or by itself when the viewer leaves the app
//! (Home) while something plays full screen (not the guide's preview) and
//! `player.pip_on_leave` allows it. The window's buttons play/pause and,
//! for a channel only, change channel; a finished movie or recording shows
//! Play, which starts it again. A tap on it brings the app back full
//! screen; closing it stops playback (the host stops its players when the
//! activity stops, as for Home without it). The host's side is surface
//! 0's `tv.player` (`video.rs`):
//! - prop `pip` `{auto, enter, window, channels, dismiss}`: `auto`, whether
//!   leaving the app opens the window now; a new `enter` (a count) opens it
//!   now; `channels`, whether it has the channel buttons; a new `dismiss`
//!   (a count) closes it: an episode ended without autoplay, and the series
//!   details that opened are behind it;
//! - event `pip` `{supported, tv, active}`: once mounted, and whenever the
//!   window opens or closes;
//! - event `pipAction` `{action: play|pause|next|previous}`: its buttons.
//!
//! In Android's window only the video shows (`lib.rs` hides every other
//! layer, [`ui_shown`]).
//!
//! **The iPad**: the system's window too, from the same button only (leaving
//! the app opens nothing: the window would need the video playing inline in
//! its own layer). Surface 0's player reports it as Android's does, when
//! AVKit says the device supports it (`mpv/ios_pip.rs`): the same prop and
//! events, its window's button playing and pausing. The app stays on
//! screen behind the window: its own layers hide as in Android's window,
//! and a note that the window plays the video covers it there
//! ([`beside_app`]), so the video shows only in the window, until the
//! window closes or its button brings the video back full screen.
//!
//! **Android TV** has none, on every build: no control, no setting, no
//! entry on Home (its host reports it unsupported and refuses to enter,
//! `PipHost.kt`). Nor do the browser TVs, which have no window: where the
//! host has none the control strip and the play bar leave the control out
//! rather than show it disabled.
//!
//! **The desktops** (Linux, macOS, Windows), from the same buttons (leaving
//! the app opens nothing there): the window the viewer is in becomes the
//! compact picture-in-picture window (`pip_window.rs`,
//! `iptv_presentation::pip_window`), the main one and every player window
//! alike. Only its video shows, filling it, with the compact controls over
//! it: the same player and stream, nothing left behind. It has the channel
//! buttons only while a channel plays. Back (its ⇱, a
//! double click on it, Escape or Back in it) brings the window back where
//! and as it was, the video full screen; its ✕, or the system closing it,
//! stops its playback: the main window comes back on its guide, a player
//! window closes (never surface zero). Multiview, nothing playing any
//! more, or the series details opening, end it too.
//!
//! As the window opens, the panels, the play bar, the channel list and
//! any chooser or menu close, and multiview leaves to its active tile,
//! which plays on in the window (its other tiles stop).

use iptv_player_mpv::PipAction;
use iptv_presentation::pip::{Change, OnLeave};
use iptv_presentation::pip_window::Exit;
use iptv_settings::keys::PIP_ON_LEAVE;
use nsh_core::prelude::*;

use crate::ViewMode;

/// A local channel, movie, episode or recording plays full screen: what
/// the window would show.
pub(crate) fn playing(ui: nsh_core::prelude::Owner) -> bool {
    playing_locally(ui, super::player::cast_playback(ui))
}

fn playing_locally(ui: Owner, cast: crate::wiring::cast_playback::CastPlayback) -> bool {
    crate::root::chrome::mode(ui) == ViewMode::Fullscreen
        && crate::root::player::has_active_playback(ui)
        && cast.restriction().is_none()
}

/// Whether the player shows in the desktops' window of its own now
/// (reading subscribes).
pub fn in_window(owner: Owner) -> bool {
    crate::root::pip::in_window(owner)
}

/// Whether the window is the picture-in-picture window now (Android's,
/// or a desktop's compact one): it then shows only the video, filling it.
pub fn fills_app(owner: Owner) -> bool {
    crate::root::pip::active(owner)
}

/// Whether the iPad's window is open beside the app (reading subscribes):
/// the app stays on screen, so it covers its own video with a note that
/// the window plays it, as Apple's apps do, until the window closes or its
/// button brings the video back here.
pub fn beside_app(owner: Owner) -> bool {
    crate::root::pip::beside_app(owner, crate::host::IPAD)
}

/// Whether the app's layers over the video show: not in Android's window,
/// nor in a desktop's compact one.
pub fn ui_shown(owner: Owner) -> bool {
    crate::root::pip::ui_shown(owner)
}

/// Whether this device has the window at all (reading subscribes): the
/// play bar shows its button only then, and the control strip once the
/// host reported (`player_panels::offered`).
pub fn supported(owner: Owner) -> bool {
    crate::root::pip::supported(owner)
}

/// Whether the control strip's button can open the window now.
pub fn can_enter(ui: nsh_core::prelude::Owner) -> bool {
    crate::root::pip::can_enter(ui, playing(ui))
}

/// A finished movie or recording is in the system's window: its button
/// follows the `paused` prop, which then says paused, so it shows Play and
/// one press starts the item again (reading subscribes).
pub(crate) fn finished_in_system_window(ui: Owner) -> bool {
    crate::root::pip::system_window(ui)
        && crate::playback::on_demand::active(ui)
        && crate::root::player::try_player(ui).is_some_and(|p| p.main().finished.get())
}

/// The movies and shows screen is open. Opening over the window (the ended
/// episode's series details), it is the app asking to be seen.
fn vod_open(ui: Owner) -> bool {
    crate::wiring::navigation::overlay_open(ui, |o| o == crate::kit::overlay::Overlay::Vod)
}

/// Android's and the iPad's window show only the video, so the series
/// details opening behind it ask the host to close it.
fn watch_system_window(ui: Owner) {
    let was = std::cell::Cell::new(false);
    effect(move || {
        let open = vod_open(ui);
        if !was.replace(open) && open && untracked(|| crate::root::pip::dismiss(ui)) {
            log::info!("iptv pip: asked the host to close the window");
        }
    });
}

/// The desktops: their window can (Android's host reports its own), and
/// closes when nothing plays any more, multiview opens or the series
/// details open over it. The system's window (Android's, the iPad's) is
/// asked to close when the series details open behind it.
pub fn bind(ui: nsh_core::prelude::Owner) {
    bind_for(ui, crate::host::DESKTOP);
}

/// [`bind`] as a `desktop` host's or not.
pub(crate) fn bind_for(ui: Owner, desktop: bool) {
    watch_system_window(ui);
    if !desktop {
        // Android and the iPad report through their persistent player. Other
        // hosts have no native PiP implementation to acknowledge
        // availability later.
        if !crate::host::ANDROID && !crate::host::IPAD {
            crate::root::pip::configure_unsupported(ui);
        }
        return;
    }
    crate::root::pip::configure_desktop(ui);
    // On the change only: the window may open from multiview, which then
    // leaves to its tile.
    let was = std::cell::Cell::new(false);
    effect(move || {
        let gone = !crate::root::player::has_active_playback(ui)
            || crate::playback::multiview::is_open(ui)
            || vod_open(ui);
        let became = !was.replace(gone) && gone;
        if became && crate::root::pip::in_window_untracked(ui) {
            log::info!("iptv pip: nothing for the window to show");
            untracked(|| report(ui, false));
        }
    });
}

/// The control strip's button: asks the host to open the window (on the
/// desktops, opens the app's own).
pub fn enter(ui: nsh_core::prelude::Owner) {
    let cast = super::player::cast_playback(ui);
    if untracked(|| cast.restriction()).is_some() {
        crate::kit::toast::notify(crate::kit::i18n::tr(
            "Stop casting to open picture in picture.",
        ));
        return;
    }
    let playing = untracked(|| playing_locally(ui, cast));
    let asked = crate::root::pip::request(ui, playing);
    if crate::host::IPAD {
        // The device console shows standard output, not the log.
        println!("iptv pip: the button asked for the window (accepted {asked})");
    }
    if !asked {
        if let Some(reason) = crate::root::pip::disabled_reason_untracked(ui, playing) {
            crate::kit::toast::notify(crate::wiring::capabilities::reason(reason));
        }
        return;
    }
    log::info!("iptv pip: asked to enter");
    if crate::host::DESKTOP {
        report(ui, true);
    }
}

/// A desktop's compact window ends: back as it was (the video full screen)
/// or closed (its playback stops; the main window comes back on its
/// guide). False when the window is not compact.
pub fn exit(ui: nsh_core::prelude::Owner, how: Exit) -> bool {
    let Some(surface) = crate::root::player::surface(ui) else {
        return false;
    };
    if !crate::root::pip::in_window_untracked(ui) {
        return false;
    }
    log::info!("iptv pip: {how:?}");
    if surface != 0 {
        // Auxiliary PiP is a presentation of its own player window. It
        // never returns to, focuses or stops the main player's surface.
        // Its close closes that window as it is: nothing is restored on a
        // window going away.
        if how == Exit::Close
            && let Some(id) = crate::playback::player_windows::session_on(ui, surface)
        {
            crate::playback::player_windows::close(ui, id);
        } else {
            report(ui, false);
        }
        return true;
    }
    report(ui, false);
    match how {
        Exit::BackToApp => {
            crate::root::chrome::apply(
                ui,
                crate::root::chrome::ChromeCommand::ApplyMode(
                    crate::kit::mode::Action::PipBackToApp,
                ),
            );
            crate::wiring::navigation::focus_main();
        }
        Exit::Close => crate::playback::player_keys::stop_playback(ui),
    }
    true
}

/// The desktop window opened or closed.
fn report(ui: nsh_core::prelude::Owner, active: bool) {
    on_state(ui, true, false, active);
}

/// Surface `surface`'s `pip` prop: `{auto, enter, window, channels, dismiss}` for surface 0,
/// null for the others. `window` is always false now: a desktop's compact
/// window is the player's own, so no other view draws it.
pub fn prop(ui: nsh_core::prelude::Owner, surface: usize) -> Option<iptv_player_mpv::PipProps> {
    if surface != 0 {
        return None;
    }
    crate::root::shared::settings_version(ui);
    let on_leave = OnLeave::from_key(crate::wiring::settings::choice(PIP_ON_LEAVE));
    let playing = playing(ui);
    let (auto, enter, dismiss) = crate::root::pip::prop(ui, on_leave, playing);
    Some(iptv_player_mpv::PipProps {
        auto,
        enter,
        window: false,
        channels: !crate::root::player::is_on_demand(ui),
        dismiss,
    })
}

thread_local! {
    /// The host's last report of support for a picture-in-picture window.
    static PIP_SUPPORTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn set_supported(supported: bool) {
    PIP_SUPPORTED.set(supported);
}

/// Picture in picture on leaving is offered on an Android handheld whose
/// host says it can open the window.
pub(crate) fn offers_on_leave(host: iptv_core::capabilities::Host) -> bool {
    host.automatic_pip() && PIP_SUPPORTED.get()
}

/// The host's `pip` event.
pub fn on_state(ui: nsh_core::prelude::Owner, supported: bool, tv: bool, active: bool) {
    let Some(change) = batch(|| {
        let (change, next_supported) = crate::root::pip::apply_report(ui, supported, tv, active)?;
        set_supported(next_supported);
        Some(change)
    }) else {
        return;
    };
    match change {
        Change::Entered => entered(ui),
        Change::Left => log::info!("iptv pip: left"),
        Change::None => log::info!("iptv pip: supported {supported}, tv {tv}"),
    }
}

/// The window opened: one stream, the full-screen player's.
fn entered(ui: nsh_core::prelude::Owner) {
    log::info!("iptv pip: entered");
    crate::root::panels::command(ui, crate::root::panels::PanelCommand::Hide);
    crate::root::play_bar::hide(ui);
    crate::wiring::navigation::close_chooser(ui);
    crate::wiring::navigation::close_menu(ui);
    if crate::root::channels_list::is_open_untracked(ui) {
        crate::root::channels_list::close(ui);
    }
    // The grid leaves to its active tile; a tile watched full screen ends
    // the session (its hidden tiles stop).
    if untracked(|| crate::playback::multiview::is_open(ui)) {
        crate::playback::multiview::exit(ui);
    } else {
        crate::playback::multiview::close(ui);
    }
}

/// The host's `pipAction` event: one of the window's buttons.
pub fn on_action(ui: nsh_core::prelude::Owner, action: PipAction) {
    log::info!("iptv pip: {}", action.wire());
    // Each accepted action hands playback to the viewer
    // (`interruption.rs`): `toggle_pause` and `Ui::play` say so themselves.
    match action {
        PipAction::Play => crate::playback::player::set_paused(ui, false),
        PipAction::Pause => crate::playback::player::set_paused(ui, true),
        PipAction::Next => crate::playback::player_keys::zap(ui, 1),
        PipAction::Previous => crate::playback::player_keys::zap(ui, -1),
    }
}
