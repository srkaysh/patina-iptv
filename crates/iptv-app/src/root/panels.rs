//! Root wiring for [`PanelsStore`].

use std::rc::Rc;

use iptv_core::tracks::Kind as Track;
use iptv_nav::{Action, Press, RemoteKey};
use iptv_presentation::panels::{CONTROLS, Control, Panels, Pick, Shown};
use iptv_presentation::playback_health::Phase;
use iptv_presentation::player_info::StreamFormat;
use iptv_presentation::touch_zap::{Direction as SwipeDirection, Outcome as SwipeOutcome};
use iptv_presentation::tracks::summary_in;
use iptv_search::ChannelId;
use iptv_settings::keys;
use nsh_core::prelude::*;
use nsh_core::time::Instant;

use crate::ViewMode;
use crate::shell::ports::panels::LivePanelsPort;
pub(crate) use crate::stores::panels::{
    MainHealthFact, PanelCommand, PanelsHooks, PanelsStore, SwipePreview,
};
use crate::stores::window::WindowSet;

fn store(owner: Owner) -> Option<PanelsStore> {
    owner.run(WindowSet::lookup).panels()
}

/// Creates and binds a window's [`PanelsStore`].
pub(crate) fn build_panels_store(epoch: Instant) -> PanelsStore {
    let owner = Owner::current();
    let store = PanelsStore::new(
        LivePanelsPort::new(epoch),
        PanelsHooks {
            mode: Rc::new(move || crate::root::chrome::mode(owner)),
            keys_shown: Rc::new(move || crate::root::chrome::keys_shown(owner)),
            live_games_hold: Rc::new(move || {
                crate::root::shared::settings_version(owner);
                crate::root::player::kind(owner).live_channel().is_some()
                    && crate::shell::keymap::strip_offered()
                    && crate::shell::keymap::keymap().resolve(
                        crate::shell::input::context(&owner),
                        RemoteKey::Ok,
                        Press::Long,
                    ) == Some(Action::ShowRecent)
            }),
            verified_live_listing: Rc::new(move || {
                crate::root::sports::verified_live_listing(owner)
            }),
            any_overlay_open: Rc::new(move || crate::wiring::navigation::any_overlay_open(owner)),
            unverified_badge: Rc::new(move || crate::root::sports_watch::unverified_badge(owner)),
            seek_keys_choice: Rc::new(move || {
                crate::root::shared::settings_version(owner);
                crate::wiring::settings::choice(iptv_settings::keys::SEEK_KEYS)
            }),
            multiview_open: Rc::new(move || crate::playback::multiview::is_open(owner)),
            multiview_detour: Rc::new(move || crate::playback::multiview::detour(owner)),
            multiview_offer: Rc::new(move || crate::playback::multiview::offer(owner)),
            multiview_available: Rc::new(move || {
                crate::playback::multiview::availability(owner).available()
            }),
            pip_disabled_reason: Rc::new(move || {
                crate::root::pip::disabled_reason(owner, crate::playback::pip::playing(owner))
            }),
            control_enabled: Rc::new(move |control| enabled(owner, control)),
            press_quick: Rc::new(move |action| {
                crate::playback::player_keys::press_quick(owner, action)
            }),
            press_control: Rc::new(move |control| {
                crate::playback::player_keys::press_control(owner, control)
            }),
            playing_channel: Rc::new(move || crate::root::player::playing(owner)),
            pending_channel: Rc::new(move || {
                crate::playback::browse_playback::pending_channel(owner)
            }),
            playback_kind: Rc::new(move || crate::root::player::playback(owner)),
            is_paused: Rc::new(move || crate::root::player::paused(owner)),
            is_favorite: Rc::new(move || {
                crate::root::player::playing(owner)
                    .is_some_and(|ch| crate::root::shared::favorites_contains(owner, ch))
            }),
            playing_kind: Rc::new(move || crate::root::player::kind(owner)),
            replay_controls: Rc::new(move || crate::playback::on_demand::replay_controls(owner)),
            on_demand_title: Rc::new(move || crate::playback::on_demand::title(owner)),
            vod_title: Rc::new(move || crate::playback::on_demand::vod_title(owner)),
            recorded_info: Rc::new(move || {
                crate::root::player::try_player(owner).and_then(|p| {
                    p.recorded.with(|r| {
                        r.as_ref()
                            .map(|(j, _)| (j.request.title.clone(), j.request.channel_name.clone()))
                    })
                })
            }),
            recording_active: Rc::new(move || crate::root::recordings::recording_active(owner)),
            stream_format: Rc::new(move || {
                crate::root::player::try_player(owner).map_or_else(StreamFormat::default, |p| {
                    let main = p.main();
                    let (width, height) = main.size.get().unwrap_or((0, 0));
                    let f = main.format.get();
                    StreamFormat { width, height, ..f }
                })
            }),
            track_summary: Rc::new(move |kind| {
                crate::root::player::try_player(owner).and_then(|p| {
                    p.main()
                        .tracks
                        .with(|t| summary_in(t, kind, crate::kit::i18n::language()))
                })
            }),
            audio_delay_ms: Rc::new(move || crate::root::media::delay_ms(owner)),
            picture_name: Rc::new(move || crate::wiring::navigation::picture_name(owner)),
            sleep_remaining_minutes: Rc::new(move || {
                crate::root::media::sleep_remaining_minutes(owner)
            }),
            display_hz: Rc::new(|| crate::wiring::device::display().map(|d| d.active.hz)),
            seek_elapsed: Rc::new(move || crate::playback::seek::elapsed(owner)),
            seek_target_active: Rc::new(move || crate::root::player::seek_target(owner).is_some()),
            video_rect: Rc::new(move || crate::root::player::layout_rect(owner, 0)),
            play_bar_captures: Rc::new(move || crate::root::play_bar::captures(owner)),
            main_health_status: Rc::new(move || {
                let replay = crate::playback::on_demand::replay_controls(owner);
                let now = crate::root::shared::now_ms(owner);
                crate::root::player::try_player(owner).map_or(MainHealthFact::Hidden, |p| {
                    let startup_channel = p.channel_before_guide();
                    p.main().health.with(|h| match (h.phase(), h.failure()) {
                        (Phase::Idle, _) if replay => MainHealthFact::Over,
                        (_, Some(f)) => MainHealthFact::Failed {
                            kind: f.kind.clone(),
                            detail: f.detail.clone(),
                            attempts: f.attempts,
                            retrying: f.retrying,
                            account_limit: crate::playback::multiview::account_limit(),
                            try_channel: crate::playback::player::sports_retry_channel(owner),
                            startup_channel,
                        },
                        _ => h.indicator(now).map_or(MainHealthFact::Hidden, |reason| {
                            MainHealthFact::Waiting {
                                reason,
                                startup_channel,
                            }
                        }),
                    })
                })
            }),
            retry_playback: Rc::new(move || crate::playback::player::retry(owner)),
            toggle_pause: Rc::new(move || crate::playback::player::toggle_pause(owner)),
            guide_data: Rc::new(move || crate::root::shared::guide_data(owner)),
            focus_now: Rc::new(move || crate::root::guide::focus_now(owner)),
            catalog: Rc::new(crate::wiring::runtime_owner::schedule),
            channel_number: Rc::new(move |ch| crate::guide::lists::shown_number(owner, ch)),
            channel_name: Rc::new(crate::channel_name),
            score_privacy: Rc::new(move || crate::root::sports_watch::score_privacy(owner)),
            takes_swipes: Rc::new(move || touch_zap_takes_swipes(owner)),
            touch_zap_apply: Rc::new(move |outcome, y| touch_zap_apply(owner, outcome, y)),
            game: Rc::new(move || {
                let game = crate::root::sports_watch::on_screen(owner)?;
                let league = crate::root::sports::store(owner)
                    .and_then(|store| store.event(&game.event))
                    .map(|event| event.league);
                Some(crate::stores::panels::PanelGame {
                    fixture: game,
                    league,
                })
            }),
            replay_labels: Rc::new(move || crate::root::sports_watch::replay_labels(owner)),
            replay_kickoff: Rc::new(move || crate::playback::player::sports_replay_kickoff(owner)),
        },
    );
    store.bind_auto_hide();
    store
}

/// Binds the offered-controls sync effect once [`WindowSet`] is provided.
pub(crate) fn bind_offered(owner: Owner) {
    effect(move || {
        let device = crate::wiring::device::current();
        let surface = crate::root::player::surface(owner);
        // Keep tracking the main-window inputs even before its stores are provided.
        let main = surface.is_none_or(|surface| surface == 0);
        let shown: Vec<Control> = CONTROLS
            .into_iter()
            .filter(|&control| match control {
                Control::Record => {
                    main && (crate::wiring::capabilities::record_now().offered()
                        || crate::root::recordings::recording_active(owner))
                }
                Control::Recordings => {
                    main && crate::wiring::capabilities::recordings_library(owner)
                }
                Control::Search => main,
                Control::Multiview => {
                    main && crate::playback::multiview::offer_on(owner, device).shown()
                }
                Control::PictureInPicture => {
                    crate::root::pip::offered_in_strip(owner) == Some(true)
                }
                _ => true,
            })
            .collect();
        if let (Some(_), Some(panels)) = (surface, store(owner)) {
            #[cfg(test)]
            panels.note_offer_run();
            panels.offer_controls(&shown);
        }
    });
}

/// Whether a control can act now; the rest show disabled.
pub(crate) fn enabled(owner: Owner, control: Control) -> bool {
    let choice = |k| {
        crate::root::player::try_player(owner)
            .is_some_and(|p| p.main().tracks.with(|t| t.has_choice(k)))
    };
    match control {
        Control::Multiview => crate::playback::multiview::availability(owner).available(),
        Control::Record => {
            crate::root::player::surface(owner) == Some(0)
                && crate::root::player::playback(owner) == crate::Playback::Live
                && !crate::root::recordings::is_busy_or_starting(owner)
                && (crate::root::recordings::recording_active(owner)
                    || (crate::wiring::capabilities::record_now().offered()
                        && crate::root::player::playing(owner)
                            .is_some_and(|ch| crate::root::recordings::available(owner, ch))))
        }
        Control::Recordings => {
            crate::root::player::surface(owner) == Some(0)
                && crate::wiring::capabilities::recordings_library(owner)
        }
        Control::Search => crate::root::player::surface(owner) == Some(0),
        Control::ChannelList | Control::Favorite | Control::Scaling | Control::SleepTimer => true,
        Control::VideoTracks => choice(Track::Video),
        Control::AudioTracks => choice(Track::Audio),
        Control::Captions => choice(Track::Text),
        Control::AudioOffset => {
            crate::playback::media::AUDIO_DELAY && crate::root::player::playing(owner).is_some()
        }
        Control::PictureInPicture => crate::playback::pip::can_enter(owner),
    }
}

pub(crate) fn shown(owner: Owner) -> Shown {
    store(owner).map_or(Shown::Hidden, PanelsStore::shown)
}

pub(crate) fn shown_untracked(owner: Owner) -> Shown {
    store(owner).map_or(Shown::Hidden, PanelsStore::shown_untracked)
}

pub(crate) fn captures_input(owner: Owner) -> bool {
    store(owner).is_some_and(PanelsStore::captures_input)
}

pub(crate) fn snapshot_untracked(owner: Owner) -> Panels {
    store(owner).map_or_else(Panels::default, PanelsStore::panels_snapshot_untracked)
}

pub(crate) fn command(owner: Owner, cmd: PanelCommand) {
    let Some(s) = store(owner) else { return };
    // A game can finish tuning after the list has retired the last banner.
    if matches!(
        cmd,
        PanelCommand::ShowBanner | PanelCommand::HideAndShowBanner
    ) && crate::root::channels_list::is_open_untracked(owner)
        && untracked(|| crate::root::sports_watch::live_game_playing_or_starting(owner))
    {
        if s.shown_untracked() == Shown::Banner {
            s.command(PanelCommand::Hide);
        }
        return;
    }
    s.command(cmd);
}

pub(crate) fn select(owner: Owner) -> Pick {
    store(owner).map_or(Pick::Nothing, PanelsStore::select)
}

pub(crate) fn touch_zap_live(owner: Owner) -> bool {
    crate::root::chrome::mode(owner) == ViewMode::Fullscreen
        && crate::root::player::playing(owner).is_some()
        && touch_zap_changes_channel(owner)
        && !crate::playback::multiview::is_open(owner)
}

pub(crate) fn touch_zap_changes_channel(owner: Owner) -> bool {
    !crate::playback::on_demand::replay_controls(owner)
}

fn touch_zap_takes_swipes(owner: Owner) -> bool {
    touch_zap_live(owner)
        && !crate::wiring::navigation::any_overlay_open(owner)
        && crate::playback::pip::ui_shown(owner)
        && crate::wiring::settings::flag(keys::SWIPE_TO_ZAP)
}

pub(crate) fn touch_zap_touched(owner: Owner) {
    crate::playback::browse_playback::activity(owner);
    crate::root::chrome::apply(owner, crate::root::chrome::ChromeCommand::UseLastPress);
}

pub(crate) fn touch_zap_zap(owner: Owner, direction: SwipeDirection) {
    if !untracked(|| touch_zap_live(owner)) {
        log::info!("iptv touch zap: {direction:?}: no live channel");
        return;
    }
    let Some(to) = untracked(|| crate::playback::player_keys::zap_target(owner, direction.step()))
    else {
        log::info!("iptv touch zap: {direction:?}: no channel");
        return;
    };
    log::info!("iptv touch zap: {direction:?} to {to}");
    if crate::root::chooser::is_any_open_untracked(owner) {
        crate::wiring::navigation::close_chooser(owner);
    }
    if crate::root::menu::is_description_open_untracked(owner) {
        crate::root::menu::close_description(owner);
    }
    crate::playback::browse_playback::zap_by(owner, to, true);
    if untracked(|| crate::root::play_bar::shows(owner)) {
        crate::root::play_bar::used(owner);
    } else {
        show_playing(owner);
    }
}

pub(crate) fn touch_zap_act(owner: Owner, action: &str) {
    match action {
        "next_channel" | "increment" => touch_zap_zap(owner, SwipeDirection::Next),
        "previous_channel" | "decrement" => touch_zap_zap(owner, SwipeDirection::Previous),
        _ => {}
    }
}

fn touch_zap_apply(owner: Owner, outcome: SwipeOutcome, y: f32) {
    let set_swipe = |preview| {
        if let Some(s) = store(owner) {
            s.set_swipe(preview);
        }
    };
    match outcome {
        SwipeOutcome::None => {}
        SwipeOutcome::Follow {
            direction,
            committing,
            ..
        } => {
            let preview =
                untracked(|| crate::playback::player_keys::zap_target(owner, direction.step()))
                    .map(|channel| SwipePreview {
                        channel,
                        y,
                        committing,
                    });
            set_swipe(preview);
        }
        SwipeOutcome::Commit(direction) => {
            log::info!("iptv swipe: {direction:?}");
            set_swipe(None);
            touch_zap_touched(owner);
            haptic(Haptic::Impact(HapticImpact::Light));
            touch_zap_zap(owner, direction);
        }
        SwipeOutcome::Cancel => {
            log::info!("iptv swipe: cancelled");
            set_swipe(None);
        }
    }
}

pub(crate) fn channel_number_active(owner: Owner) -> bool {
    store(owner).is_some_and(PanelsStore::channel_number_active)
}

pub(crate) fn channel_number_digits(owner: Owner) -> String {
    store(owner).map_or_else(String::new, PanelsStore::channel_number_digits)
}

pub(crate) fn push_digit(
    owner: Owner,
    digit: u8,
    timeout_ms: u64,
    resolve: impl FnOnce(u32) -> Option<ChannelId>,
) {
    if let Some(s) = store(owner) {
        s.push_digit(digit, timeout_ms, resolve);
    }
}

pub(crate) fn backspace_digit(
    owner: Owner,
    timeout_ms: u64,
    resolve: impl FnOnce(u32) -> Option<ChannelId>,
) {
    if let Some(s) = store(owner) {
        s.backspace_digit(timeout_ms, resolve);
    }
}

pub(crate) fn expire_channel_number(owner: Owner) -> Option<ChannelId> {
    store(owner).and_then(PanelsStore::expire_channel_number)
}

pub(crate) fn take_channel_number(owner: Owner) -> Option<ChannelId> {
    store(owner).and_then(PanelsStore::take_channel_number)
}

/// What just started playing over full-screen video: the banner for
/// a live channel, the card with its seek bar for a replay.
pub(crate) fn show_playing(owner: Owner) {
    let live = untracked(|| !crate::playback::on_demand::replay_controls(owner));
    command(
        owner,
        if live {
            PanelCommand::ShowBanner
        } else {
            PanelCommand::ShowInfo { by_key: false }
        },
    );
}

/// How a playback that has just started reached the screen, for
/// [`present_started`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Started {
    /// The viewer asked to watch it: full screen, then what is playing.
    Watch,
    /// It replaced what was playing without leaving the current view (back
    /// to live, a resumed early stream adopted, multiview left): what is
    /// playing shows when the video is full screen.
    InPlace,
    /// Playback changed while watching (a channel switch, or a remembered
    /// game recognized on the channel): what is playing shows over
    /// full-screen video when the viewer wants it on every switch, or after
    /// a touch (`touched`) while the play bar is not up.
    Switch { touched: bool },
}

/// Presents a playback the caller has just started: full screen and the
/// playing banner (or card), as `started` says. Callers start the play
/// first and call this once.
pub(crate) fn present_started(owner: Owner, started: Started) {
    let shows = match started {
        Started::Watch => {
            crate::root::chrome::apply(
                owner,
                crate::root::chrome::ChromeCommand::ApplyMode(
                    crate::kit::mode::Action::EnterFullscreen,
                ),
            );
            true
        }
        Started::InPlace => crate::root::chrome::mode_untracked(owner) == ViewMode::Fullscreen,
        Started::Switch { touched } => {
            crate::root::chrome::mode_untracked(owner) == ViewMode::Fullscreen
                && (crate::wiring::settings::flag(keys::INFO_ON_SWITCH)
                    || (touched && !untracked(|| crate::root::play_bar::shows(owner))))
        }
    };
    if shows {
        show_playing(owner);
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::element::{Root, create_root};

    use super::*;
    use crate::Playback;
    use crate::{test_support::headless::Headless, wiring::runtime_owner};

    #[component]
    fn OfferedControlsHarness() -> impl IntoElement {
        let verified = signal(false);
        view()
            .child(text("Check offered controls").on_press(move || {
                let directory = tempfile::tempdir().unwrap();
                let runtime = Rc::new(runtime_owner::new_runtime(directory.path().to_owned()));
                runtime_owner::with_runtime(runtime, || {
                    let (owner, viewport) = create_root(|| {
                        crate::stores::window::FixtureStores::default().provide();
                        let viewport =
                            crate::kit::viewport::provide(Size::new(px(1280.0), px(800.0)));
                        bind_offered(Owner::current());
                        viewport
                    });
                    let (panels, player) = owner.run(|| {
                        let (player, _) = crate::root::player::build_player_store();
                        let panels = build_panels_store(Instant::now());
                        panels.offer_controls(&[Control::PictureInPicture]);
                        let stores = crate::stores::window::FixtureStores::default()
                            .with(panels)
                            .with(crate::root::pip::build_pip_store(owner, true))
                            .with(player);
                        stores.provide();
                        (panels, player)
                    });
                    viewport.set(Size::new(px(1290.0), px(800.0)));
                    let with_pip = panels.panels_snapshot().controls().collect::<Vec<_>>();
                    assert!(with_pip.contains(&Control::Search));
                    assert!(with_pip.contains(&Control::PictureInPicture));

                    owner.run(|| {
                        crate::stores::window::FixtureStores::default()
                            .with(panels)
                            .with(player)
                            .provide()
                    });
                    viewport.set(Size::new(px(1300.0), px(800.0)));
                    let without_pip = panels.panels_snapshot().controls().collect::<Vec<_>>();
                    assert_eq!(
                        without_pip,
                        with_pip
                            .into_iter()
                            .filter(|&control| control != Control::PictureInPicture)
                            .collect::<Vec<_>>()
                    );
                    owner.dispose();
                });
                verified.set(true);
            }))
            .child(when(
                move || verified.get(),
                || text("Offered controls verified"),
            ))
    }

    #[test]
    fn offered_controls_follow_late_stores_and_omit_only_missing_pip() {
        let mut app = Headless::start(nsh_engine::EngineConfig::new(Root::of::<
            OfferedControlsHarness,
        >()))
        .unwrap();
        app.wait_for("text:Check offered controls").unwrap();
        app.press("text:Check offered controls").unwrap();
        app.wait_for("text:Offered controls verified").unwrap();
    }

    #[test]
    fn idle_main_health_tracks_replay_controls() {
        use crate::stores::fakes::playback_controllers_tests::{sample_job, sample_vod};
        use crate::stores::player::PlayerCommand;
        use nsh_core::element::Runtime;

        let rt = Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let (player, native) = crate::root::player::build_player_store();
            let panels = build_panels_store(Instant::now());
            crate::stores::window::FixtureStores::default()
                .with(player)
                .with(panels)
                .provide();
            let status = panels.hooks().main_health_status;
            let health = computed(move || status());
            assert_eq!(health.get(), MainHealthFact::Hidden);
            player.command(PlayerCommand::SetPlaying(Some(2)));
            assert_eq!(health.get(), MainHealthFact::Hidden);
            player.command(PlayerCommand::SetPlayback(Playback::CatchUp {
                start: 60,
                offset: 15,
                window: None,
            }));
            assert_eq!(health.get(), MainHealthFact::Over);
            player.command(PlayerCommand::SetPlayback(Playback::Live));
            player.command(PlayerCommand::SetPlaying(None));
            assert_eq!(health.get(), MainHealthFact::Hidden);
            native.recorded.set(Some(sample_job("Generated recording")));
            assert_eq!(health.get(), MainHealthFact::Over);
            native.recorded.set(None);
            assert_eq!(health.get(), MainHealthFact::Hidden);
            native.vod.set(Some(sample_vod("Generated movie")));
            assert_eq!(health.get(), MainHealthFact::Over);
            native.vod.set(None);
            assert_eq!(health.get(), MainHealthFact::Hidden);
        });
        owner.dispose();
    }

    #[test]
    fn touch_zap_changes_channel_tracks_and_show_playing_classifies_all_modes() {
        use std::cell::{Cell, RefCell};

        use crate::stores::fakes::playback_controllers_tests::{sample_job, sample_vod};
        use nsh_core::element::Runtime;

        use crate::stores::fakes::panels::{FakePanelsPort, FakePanelsState, hooks};
        use crate::stores::player::PlayerCommand;

        let rt = Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let ui = Owner::current();
            let (player, native) = crate::root::player::build_player_store();
            let panels = PanelsStore::new(
                FakePanelsPort {
                    state: Rc::new(FakePanelsState::default()),
                },
                hooks(),
            );
            crate::stores::window::FixtureStores::default()
                .with(player)
                .with(panels)
                .provide();

            let catchup = Playback::CatchUp {
                start: 60,
                offset: 15,
                window: None,
            };

            // Tracked updates on touch_zap_changes_channel across all modes.
            let observed = Rc::new(RefCell::new(Vec::new()));
            let observed_in_computed = Rc::clone(&observed);
            let can_zap = computed(move || {
                let v = touch_zap_changes_channel(ui);
                observed_in_computed.borrow_mut().push(v);
                v
            });

            // 1. Live with channel.
            player.command(PlayerCommand::SetPlaying(Some(2)));
            player.command(PlayerCommand::SetPlayback(Playback::Live));
            assert!(can_zap.get());
            show_playing(ui);
            assert_eq!(panels.shown_untracked(), Shown::Banner);

            // 2. No channel (Live, not on-demand).
            player.command(PlayerCommand::SetPlaying(None));
            assert!(can_zap.get());
            panels.command(PanelCommand::Hide);
            show_playing(ui);
            assert_eq!(panels.shown_untracked(), Shown::Banner);

            // 3. Catch-up.
            player.command(PlayerCommand::SetPlaying(Some(2)));
            player.command(PlayerCommand::SetPlayback(catchup));
            assert!(!can_zap.get());
            show_playing(ui);
            assert_eq!(panels.shown_untracked(), Shown::Info);

            // Back to Live.
            player.command(PlayerCommand::SetPlayback(Playback::Live));
            assert!(can_zap.get());

            // 4. Recording (on-demand).
            player.command(PlayerCommand::SetPlaying(None));
            native.recorded.set(Some(sample_job("Generated recording")));
            assert!(!can_zap.get());
            panels.command(PanelCommand::Hide);
            show_playing(ui);
            assert_eq!(panels.shown_untracked(), Shown::Info);

            // Back to Live.
            native.recorded.set(None);
            assert!(can_zap.get());

            // 5. VOD (on-demand).
            native.vod.set(Some(sample_vod("Generated movie")));
            assert!(!can_zap.get());
            panels.command(PanelCommand::Hide);
            show_playing(ui);
            assert_eq!(panels.shown_untracked(), Shown::Info);

            // Back to Live.
            native.vod.set(None);
            assert!(can_zap.get());

            assert_eq!(
                *observed.borrow(),
                vec![true, false, true, false, true, false, true],
                "touch_zap_changes_channel must reactively track playback, recorded, and vod"
            );

            // show_playing must not subscribe an outer computed to playback changes.
            let show_runs = Rc::new(Cell::new(0usize));
            let show_runs_in_computed = Rc::clone(&show_runs);
            let show_probe = computed(move || {
                show_runs_in_computed.set(show_runs_in_computed.get() + 1);
                show_playing(ui);
            });
            show_probe.get();
            assert_eq!(show_runs.get(), 1);
            native.recorded.set(Some(sample_job("Generated recording")));
            show_probe.get();
            native.recorded.set(None);
            native.vod.set(Some(sample_vod("Generated movie")));
            show_probe.get();
            native.vod.set(None);
            player.command(PlayerCommand::SetPlayback(catchup));
            show_probe.get();
            player.command(PlayerCommand::SetPlayback(Playback::Live));
            show_probe.get();
            assert_eq!(
                show_runs.get(),
                1,
                "show_playing must read playback untracked"
            );
        });
        owner.dispose();
    }
}
