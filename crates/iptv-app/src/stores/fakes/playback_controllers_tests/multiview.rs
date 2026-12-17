//! Baseline pins for `playback/multiview.rs`, `playback/multiview/lifecycle.rs`,
//! and `playback/multiview/pointer.rs`.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use iptv_core::capabilities::{Host, Platform};
use iptv_nav::Action;
use iptv_presentation::capabilities::{Availability, Device, MultiviewOffer};
use iptv_presentation::channel_list::ListMode;
use iptv_presentation::layout::Class;
use iptv_presentation::panels::Shown;
use nsh_core::prelude::*;

use super::{FixtureStores, record_effect, run_headless_timer, with_fixture};
use crate::Playback;
use crate::playback::multiview;
use crate::root::{self, chrome::ChromeCommand, panels::PanelCommand, player::PlayerCommand};

fn prime_playing_fullscreen(fx: &FixtureStores, channel: usize) {
    let ui = fx.owner;
    root::chrome::apply(
        ui,
        ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
    );
    root::player::command(ui, PlayerCommand::SetPlayback(Playback::Live));
    root::player::command(ui, PlayerCommand::SetPlaying(Some(channel)));
}

#[test]
fn multiview_open_writes_in_separate_ordered_updates() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        root::player::command(ui, PlayerCommand::SetPaused(true));
        root::channels_list::open(ui, ListMode::Overlay);
        root::panels::command(ui, PanelCommand::ShowBanner);
        assert_ne!(root::panels::shown(ui), Shown::Hidden);

        let trace = record_effect(ui, move || {
            (
                root::player::paused(ui),
                root::panels::shown(ui) != Shown::Hidden,
                root::channels_list::is_open(ui),
                multiview::session(ui),
                root::multiview::picker_is_open(ui),
            )
        });
        trace.borrow_mut().clear();

        // Expected 5 separate unbatched updates in order:
        // 1. SetPaused(false)
        // 2. PanelCommand::Hide
        // 3. channels_list::close
        // 4. MultiviewCommand::Open
        // 5. apply_step(Add) -> picker opens
        multiview::open(ui);

        let samples = trace.borrow();
        let deduped: Vec<_> = {
            let mut v = Vec::new();
            for s in samples.iter().copied() {
                if v.last() != Some(&s) {
                    v.push(s);
                }
            }
            v
        };
        assert_eq!(
            deduped,
            vec![
                (false, true, true, false, false),
                (false, false, true, false, false),
                (false, false, false, false, false),
                (false, false, false, true, false),
                (false, false, false, true, true),
            ]
        );
        // Assert all 5 signal writes occurred as separate effect notifications.
        assert!(
            samples.len() >= 5,
            "expected 5 separate updates, got {samples:?}"
        );
        assert!(multiview::is_open(ui));
        assert!(multiview::picking(ui));
        assert_eq!(multiview::pick_from(ui), Some(0));
        fx.dispose();
    });
}

#[test]
fn multiview_resume_writes_panels_pause_and_multiview_in_order() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        multiview::open(ui);
        assert!(multiview::picked(ui, 1));
        // Focus tile 0, open its dialog, and choose FullScreen to enter detour.
        multiview::key(ui, Action::MoveLeft);
        multiview::key(ui, Action::Select);
        let fs_idx = root::multiview::state_untracked(ui)
            .and_then(|m| match m.dialog() {
                Some(iptv_presentation::multiview::Dialog::Options { items, .. }) => items
                    .iter()
                    .position(|item| *item == iptv_presentation::multiview::TileAction::FullScreen),
                _ => None,
            })
            .expect("FullScreen item in tile menu");
        multiview::choose(ui, fs_idx);
        assert!(multiview::detour(ui));

        // Set panels shown and paused=true before resume:
        root::panels::show_playing(ui);
        root::player::command(ui, PlayerCommand::SetPaused(true));

        let trace = record_effect(ui, move || {
            (
                root::panels::shown(ui) != Shown::Hidden,
                root::player::paused(ui),
                multiview::detour(ui),
                multiview::paused(ui, 0),
            )
        });
        trace.borrow_mut().clear();

        // Expected order in multiview::resume:
        // 1. PanelCommand::Hide
        // 2. PlayerCommand::SetPaused(false)
        // 3. MultiviewCommand::Resume { paused: true } -> detour ends, tile 0 keeps pause
        assert!(multiview::resume(ui));

        assert_eq!(
            *trace.borrow(),
            vec![
                (false, true, true, false),
                (false, false, true, false),
                (false, false, false, true),
            ]
        );
        fx.dispose();
    });
}

#[test]
fn multiview_picked_adds_second_tile_and_close_clears_session() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        // A deferred window PIN cannot claim a channel another window
        // has tuned, or a surface reserved for a newly opened grid.
        let destination = || crate::playback::player_windows::new_window_key(ui, 1);
        if crate::host::PLAYER_POPUPS {
            use crate::root::player_windows::WindowCommand;
            let key = destination().expect("free desktop window");
            fx.player_windows
                .command(WindowCommand::OpenIdle(key.clone()));
            let id = fx.player_windows.on_surface_untracked(1).unwrap().id;
            assert!(destination().is_some());
            fx.player_windows.command(WindowCommand::Retarget(id, key));
            assert!(destination().is_none());
            fx.player_windows.command(WindowCommand::Close(id));
            assert!(destination().is_some());
        }
        multiview::open(ui);
        assert!(destination().is_none());
        assert!(multiview::picking(ui));

        // Picking channel 1 mounts surface 1 and closes picking.
        assert!(multiview::picked(ui, 1));
        assert!(!multiview::picking(ui));
        assert!(multiview::mounted(ui, 1));
        assert!(!multiview::mounted(ui, 0));
        assert!(multiview::audible(ui, 0));
        assert!(!multiview::audible(ui, 1));

        // Picking when not picking returns false.
        assert!(!multiview::picked(ui, 2));

        // Close stops non-zero surfaces and clears the session.
        multiview::close(ui);
        assert!(!multiview::session(ui));
        assert!(!multiview::mounted(ui, 1));
        assert!(multiview::audible(ui, 0));

        // Second close is a no-op.
        multiview::close(ui);
        assert!(!multiview::session(ui));
        fx.dispose();
    });
}

/// Back's label puts a recording or a title before a watched tile. The two
/// never meet: a start on demand ends the session, the detour with it.
#[test]
fn a_recording_started_from_a_watched_tile_ends_multiview() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        multiview::open(ui);
        assert!(multiview::picked(ui, 1));
        multiview::key(ui, Action::MoveLeft);
        multiview::key(ui, Action::Select);
        let full_screen = root::multiview::state_untracked(ui)
            .and_then(|m| match m.dialog() {
                Some(iptv_presentation::multiview::Dialog::Options { items, .. }) => items
                    .iter()
                    .position(|item| *item == iptv_presentation::multiview::TileAction::FullScreen),
                _ => None,
            })
            .expect("FullScreen item in tile menu");
        multiview::choose(ui, full_screen);
        assert!(multiview::detour(ui));

        let (job, source) = super::on_demand::sample_job("Generated recording");
        crate::playback::player::play_recording(ui, job, source, 0);

        assert!(!multiview::detour(ui));
        assert!(!multiview::session(ui));
        fx.dispose();
    });
}

#[test]
fn a_title_started_from_a_watched_tile_ends_multiview() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        multiview::open(ui);
        assert!(multiview::picked(ui, 1));
        multiview::key(ui, Action::MoveLeft);
        multiview::key(ui, Action::Select);
        let full_screen = root::multiview::state_untracked(ui)
            .and_then(|m| match m.dialog() {
                Some(iptv_presentation::multiview::Dialog::Options { items, .. }) => items
                    .iter()
                    .position(|item| *item == iptv_presentation::multiview::TileAction::FullScreen),
                _ => None,
            })
            .expect("FullScreen item in tile menu");
        multiview::choose(ui, full_screen);
        assert!(multiview::detour(ui));

        let (movie, source) = super::on_demand::sample_vod("Generated movie");
        crate::playback::player::play_vod(ui, movie, source, true);

        assert!(!multiview::detour(ui));
        assert!(!multiview::session(ui));
        fx.dispose();
    });
}

#[test]
fn multiview_availability_and_offer_track_reactive_signals() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);

        let mut tv_host = Host::of(Platform::Android);
        tv_host.form_factor = iptv_core::capabilities::FormFactor::Tv;
        let tv = Device {
            host: tv_host,
            window: Class::Expanded,
        };
        let offer_trace = record_effect(ui, move || multiview::offer_on(ui, tv));
        assert_eq!(*offer_trace.borrow(), vec![MultiviewOffer::Tiles(2)]);

        // Changing shared::account_streams to 1 disables TV multiview offer reactively.
        root::shared::apply(
            ui,
            crate::stores::shared::SharedCommand::SetAccountStreams(Some(1)),
        );
        assert_eq!(offer_trace.borrow().len(), 2);
        assert_eq!(
            offer_trace.borrow()[1],
            MultiviewOffer::Disabled(iptv_presentation::capabilities::Reason::ConnectionLimit)
        );

        // Restoring account_streams to 4 re-enables it reactively.
        root::shared::apply(
            ui,
            crate::stores::shared::SharedCommand::SetAccountStreams(Some(4)),
        );
        assert_eq!(offer_trace.borrow().len(), 3);
        assert_eq!(offer_trace.borrow()[2], MultiviewOffer::Tiles(2));

        // availability() reacts to playing channel becoming None.
        let avail_trace = record_effect(ui, move || multiview::availability(ui));
        assert_eq!(*avail_trace.borrow(), vec![Availability::Available]);
        root::player::command(ui, PlayerCommand::SetPlaying(None));
        assert_eq!(avail_trace.borrow().len(), 2);
        assert!(matches!(
            avail_trace.borrow()[1],
            Availability::Unavailable(_)
        ));

        assert_eq!(multiview::tiles(ui), 4);

        // Failure cards read the runtime limit, including a cleared report.
        for limit in [Some(3), None] {
            crate::wiring::runtime_events::account_streams_reported(limit);
            assert_eq!(multiview::account_limit(), limit);
        }

        fx.dispose();
    });
}

#[test]
fn multiview_pointer_actions_and_chrome_shows_subscriptions() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        multiview::open(ui);
        assert!(multiview::picked(ui, 1));

        // chrome_shows tracks mode, keys_shown, play_bar::shown, multiview::state.
        let chrome_trace = record_effect(ui, move || multiview::chrome_shows(ui));
        assert_eq!(*chrome_trace.borrow(), vec![false]);

        // tap(0) marks touched (keys_shown=false) and shows play_bar pointer chrome.
        multiview::tap(ui, 0);
        assert!(multiview::chrome_shows(ui));
        assert!(chrome_trace.borrow().last().copied().unwrap());

        // listen(1) moves audio to surface 1.
        multiview::listen(ui, 1);
        assert!(!multiview::audible(ui, 0));
        assert!(multiview::audible(ui, 1));

        // toggle_enlarge(0) and long_press(0) toggle enlargement without ending session.
        multiview::toggle_enlarge(ui, 0);
        assert!(multiview::is_open(ui));
        multiview::long_press(ui, 0);
        assert!(multiview::is_open(ui));

        // Open dialog via key(Select), then dismiss() returns true and closes dialog.
        assert!(!multiview::dismiss(ui));
        multiview::key(ui, Action::Select);
        assert!(!multiview::chrome_shows(ui));
        assert!(multiview::dismiss(ui));
        assert!(!multiview::dismiss(ui));

        // add() opens picker, list_closed() cancels pick.
        multiview::add(ui);
        assert!(multiview::picking(ui));
        multiview::list_closed(ui);
        assert!(!multiview::picking(ui));

        // remove(1) removes the second tile.
        multiview::remove(ui, 1);
        assert!(!multiview::mounted(ui, 1));

        // exit() leaves multiview to surface 0.
        multiview::exit(ui);
        assert!(!multiview::session(ui));

        fx.dispose();
    });
}

#[test]
fn multiview_lifecycle_bind_leaves_on_guide_mode_and_follow_remaps() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        ui.run(move || multiview::bind(ui));

        multiview::open(ui);
        assert!(multiview::picked(ui, 1));
        assert!(multiview::is_open(ui));

        // Set stream keys so follow() retains both tiles by content identity.
        let key0 = fx.runtime.schedule().channel_key(0);
        let key1 = fx.runtime.schedule().channel_key(1);
        fx.player.stream(0).key.set(key0);
        fx.player.stream(1).key.set(key1);

        // follow() returns true when session active (false when no session).
        assert!(multiview::follow(ui));
        assert!(multiview::is_open(ui));

        // Select tile 0 (surface 0) and pause it so leaving Fullscreen copies tile 0's
        // pause to player.paused BEFORE multiview clears.
        multiview::tap(ui, 0);
        assert_eq!(
            root::multiview::state_untracked(ui)
                .unwrap()
                .active()
                .surface,
            0
        );
        root::multiview::command(
            ui,
            crate::root::multiview::MultiviewCommand::SetTilePaused {
                index: 0,
                paused: true,
            },
        );
        let leave_trace = record_effect(ui, move || {
            (root::player::paused(ui), multiview::session(ui))
        });
        leave_trace.borrow_mut().clear();

        root::chrome::apply(
            ui,
            ChromeCommand::ApplyMode(crate::kit::mode::Action::ReturnToBrowse),
        );
        assert!(!multiview::session(ui));
        assert!(root::player::paused(ui));
        // Inside bind()'s effect, both writes flush together to downstream effects.
        assert_eq!(*leave_trace.borrow(), vec![(true, false)]);
        assert!(!multiview::follow(ui));

        // Direct leave via exit() (outside an effect) writes SetPaused(true)
        // BEFORE MultiviewCommand::Clear in two separate updates.
        root::player::command(ui, PlayerCommand::SetPaused(false));
        root::chrome::apply(
            ui,
            ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
        );
        multiview::open(ui);
        multiview::list_closed(ui);
        root::multiview::command(
            ui,
            crate::root::multiview::MultiviewCommand::SetTilePaused {
                index: 0,
                paused: true,
            },
        );
        leave_trace.borrow_mut().clear();
        multiview::exit(ui);
        assert_eq!(
            *leave_trace.borrow(),
            vec![(false, true), (true, true), (true, false)]
        );

        fx.dispose();
    });
}

/// A Replace pick on a tile whose channel leaves the guide, with the channel
/// list open to pick (the picker's own screen closed, the pick kept): `follow`
/// ends the session, and the list must not outlive it, not even until the
/// return to browse closes it. `Multiview::remove` resets that pick, so
/// `follow` has to read `picking` before it drops tiles.
#[test]
fn multiview_follow_closes_the_channel_list_picking_for_a_removed_tile() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        multiview::open(ui);
        assert!(multiview::picked(ui, 1));
        multiview::key(ui, Action::ShowMenu);
        let replace = root::multiview::state_untracked(ui)
            .and_then(|m| match m.dialog() {
                Some(iptv_presentation::multiview::Dialog::Options { items, .. }) => items
                    .iter()
                    .position(|a| *a == iptv_presentation::multiview::TileAction::Replace),
                _ => None,
            })
            .expect("the tile's menu offers Replace");
        multiview::choose(ui, replace);
        assert!(multiview::picking(ui), "Replace starts a pick");
        root::multiview::picker_command(ui, root::multiview::PickerCommand::CloseOnly);
        root::channels_list::open(ui, ListMode::Overlay);
        assert!(
            root::channels_list::is_open(ui) && multiview::picking(ui),
            "the list is open to pick"
        );

        let trace = record_effect(ui, move || {
            (root::channels_list::is_open(ui), multiview::session(ui))
        });
        trace.borrow_mut().clear();

        // Neither tile's channel is in the guide any more.
        fx.player.stream(0).key.set(Some("missing tile 0".into()));
        fx.player.stream(1).key.set(Some("missing tile 1".into()));
        assert!(multiview::follow(ui));

        assert!(!multiview::session(ui), "the session ended");
        assert!(!root::channels_list::is_open(ui));
        assert!(
            !trace.borrow().contains(&(true, false)),
            "the channel list picking for the removed tile outlived the session: {:?}",
            trace.borrow()
        );
        fx.dispose();
    });
}

/// A Replace pick whose tile's channel leaves the guide while another tile's
/// stays: the session goes on with that tile, and the picker must not stay
/// open for a pick that no longer exists (`Multiview::remove` clears it, and
/// a choice in the picker would then be dropped).
#[test]
fn multiview_follow_closes_the_picker_for_a_replace_whose_tile_went_while_a_tile_stays() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        multiview::open(ui);
        assert!(multiview::picked(ui, 1));
        multiview::key(ui, Action::ShowMenu);
        let replace = root::multiview::state_untracked(ui)
            .and_then(|m| match m.dialog() {
                Some(iptv_presentation::multiview::Dialog::Options { items, .. }) => items
                    .iter()
                    .position(|a| *a == iptv_presentation::multiview::TileAction::Replace),
                _ => None,
            })
            .expect("the tile's menu offers Replace");
        multiview::choose(ui, replace);
        assert!(multiview::picking(ui), "Replace starts a pick");
        root::multiview::picker_command(ui, root::multiview::PickerCommand::CloseOnly);
        root::channels_list::open(ui, ListMode::Overlay);
        assert!(
            root::channels_list::is_open(ui) && multiview::picking(ui),
            "the list is open to pick"
        );
        let target = root::multiview::state_untracked(ui)
            .and_then(|m| match m.pick() {
                Some(iptv_presentation::multiview::Pick::Replace(tile)) => Some(tile),
                _ => None,
            })
            .expect("the pick replaces a tile");

        // The target tile's channel left the guide; the other tile's stays.
        let key0 = fx.runtime.schedule().channel_key(0);
        let key1 = fx.runtime.schedule().channel_key(1);
        let surfaces = root::multiview::tile_surfaces_untracked(ui);
        let (target_surface, kept_surface) = (surfaces[target], surfaces[1 - target]);
        let key_of = |surface: usize| {
            if surface == 0 {
                key0.clone()
            } else {
                key1.clone()
            }
        };
        fx.player
            .stream(target_surface)
            .key
            .set(Some("missing target tile".into()));
        fx.player.stream(kept_surface).key.set(key_of(kept_surface));
        assert!(multiview::follow(ui));

        assert!(multiview::session(ui), "the kept tile keeps the session");
        assert_eq!(root::multiview::tile_surfaces_untracked(ui), [kept_surface]);
        assert!(!multiview::picking(ui), "the pick went with its tile");
        assert!(
            !root::channels_list::is_open(ui),
            "the list stayed open to pick for a tile that is gone"
        );
        fx.dispose();
    });
}

/// An Add pick stays valid whichever tile goes, so the picker stays open for
/// it when a tile's channel leaves the guide and another stays.
#[test]
fn multiview_follow_keeps_the_picker_for_an_add_when_a_tile_goes() {
    with_fixture(|fx| {
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        multiview::open(ui);
        assert!(multiview::picked(ui, 1));
        multiview::add(ui);
        assert!(multiview::picking(ui), "Add starts a pick");
        assert!(root::multiview::picker_is_open(ui));

        let key0 = fx.runtime.schedule().channel_key(0);
        fx.player.stream(0).key.set(key0);
        fx.player
            .stream(1)
            .key
            .set(Some("missing second tile".into()));
        assert!(multiview::follow(ui));

        assert!(multiview::session(ui));
        assert_eq!(root::multiview::tile_surfaces_untracked(ui), [0]);
        assert!(multiview::picking(ui), "the Add pick is still pending");
        assert!(
            root::multiview::picker_is_open(ui),
            "the picker stays open for an Add"
        );
        fx.dispose();
    });
}

#[test]
fn multiview_hint_timer_dismisses_hint_and_ignores_disposed_window() {
    // 1. Live window: hint dismisses after HINT_MS (5000 ms).
    let hint_before = Arc::new(AtomicBool::new(false));
    let hint_after = Arc::new(AtomicBool::new(true));
    let hb = Arc::clone(&hint_before);
    let ha = Arc::clone(&hint_after);
    run_headless_timer(Duration::from_millis(5_100), move |rt| {
        let fx = FixtureStores::new(rt);
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        ui.run(move || multiview::bind(ui));
        multiview::open(ui);
        multiview::list_closed(ui);
        // Ensure keys_shown is true so hint timer arms.
        root::chrome::apply(ui, ChromeCommand::SetInput(crate::Input::Keys));
        let before = root::multiview::state_untracked(ui).is_some_and(|m| m.hint());
        hb.store(before, Ordering::SeqCst);
        let ha_obs = Arc::clone(&ha);
        ui.run(move || {
            effect(move || {
                let h = root::multiview::state(ui).is_some_and(|m| m.hint());
                ha_obs.store(h, Ordering::SeqCst);
            });
        });
        Box::new(move || {
            assert!(hint_before.load(Ordering::SeqCst));
            assert!(!hint_after.load(Ordering::SeqCst));
        })
    });

    // 2. Disposed window before HINT_MS fires: timer callback is a clean no-op.
    run_headless_timer(Duration::from_millis(5_100), move |rt| {
        let fx = FixtureStores::new(rt);
        let ui = fx.owner;
        prime_playing_fullscreen(&fx, 0);
        ui.run(move || multiview::bind(ui));
        multiview::open(ui);
        multiview::list_closed(ui);
        root::chrome::apply(ui, ChromeCommand::SetInput(crate::Input::Keys));
        fx.dispose();
        Box::new(|| {})
    });
}
