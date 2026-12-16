//! The remote over full-screen video, after the keymap (`iptv_nav`):
//!
//! | Key | Tap | Hold |
//! | --- | --- | --- |
//! | OK on TV | play bar | the recently watched strip (live; else the play bar) |
//! | Menu | control strip (again: hide) | – |
//! | Up / Down | next / previous channel (`remote.player_up_down`: the channel list); on demand: playback controls | repeats |
//! | Left | channel list over the video | channel list beside it |
//! | Right | most recent channel | History |
//! | Info | info card (again, or over the play bar: the program's details) | – |
//! | Back | hide the panels, then the guide | stop playback |
//!
//! Over the card and the strip Left/Right move the focus, OK presses it and
//! Up/Down still zap. In a replay the `catchup.seek_keys` seek instead
//! (held: faster, `seek.rs`), the card showing its seek bar.

use iptv_nav::{
    Action, Context, Press, RemoteKey, on_demand_up_down_key, seek_arrows, seek_key, up_down_key,
};
use iptv_presentation::channel_list::ListMode;
use iptv_presentation::panels::{Control, Pick, QuickAction};
use iptv_presentation::zap::{ZapOrigin, zap_from_list};
use nsh_core::prelude::Owner;

use crate::kit::tune_ticket::{TuneGroup, TuneIntent};
use crate::{Playback, ViewMode};

/// The player's action for `key` after the settings that change it: the
/// seek keys in a replay, and Up/Down's choice.
pub(crate) fn remap(
    ui: &nsh_core::prelude::Owner,
    ctx: Context,
    key: RemoteKey,
    action: Option<Action>,
) -> Option<Action> {
    if !matches!(ctx, Context::Player | Context::Controls) {
        return action;
    }
    let kind = crate::root::player::kind_untracked(*ui);
    let on_demand = kind.is_on_demand();
    let replay = kind.is_replay();
    let action = if replay && ctx == Context::Player {
        seek_key(seek_scheme(), key, action)
    } else {
        action
    };
    if on_demand {
        return on_demand_up_down_key(key, action);
    }
    up_down_key(
        crate::wiring::settings::choice(iptv_settings::keys::PLAYER_UP_DOWN),
        key,
        action,
    )
}

/// Whether `key` seeks now (in a replay, under the panels' Player context):
/// it then has no long press, so holding it repeats the step.
pub(crate) fn seeks(owner: Owner, ctx: Context, key: RemoteKey) -> bool {
    let replay = crate::root::player::kind_untracked(owner).is_replay();
    replay && ctx == Context::Player && seek_arrows(seek_scheme()).contains(&key)
}

fn seek_scheme() -> &'static str {
    crate::wiring::settings::choice(iptv_settings::keys::SEEK_KEYS)
}

/// Seeking in a replay: whether OK plays and pauses (the arrows seek, as
/// in a media player) instead of showing the card.
fn ok_pauses(owner: Owner) -> bool {
    let replay = crate::root::player::kind_untracked(owner).is_replay();
    replay && !seek_arrows(seek_scheme()).is_empty()
}

/// The player's own actions (full screen and its panels); false for any
/// other. `repeat`: the key's auto-repeat.
pub(crate) fn apply(
    ui: nsh_core::prelude::Owner,
    key: RemoteKey,
    press: Press,
    action: Action,
    repeat: bool,
) -> bool {
    let fullscreen = crate::root::chrome::mode(ui) == ViewMode::Fullscreen;
    let buttons = fullscreen && crate::root::panels::captures_input(ui);
    let seek = |step: i32| {
        crate::playback::seek::key(ui, step, repeat);
    };
    match action {
        Action::Record if fullscreen => crate::root::recordings::toggle_current(ui),
        Action::Record => return false,
        Action::MoveLeft if buttons => {
            crate::root::panels::command(ui, crate::root::panels::PanelCommand::MoveFocus(-1))
        }
        Action::MoveRight if buttons => {
            crate::root::panels::command(ui, crate::root::panels::PanelCommand::MoveFocus(1))
        }
        Action::MoveUp | Action::MoveDown if buttons => {}
        Action::Select if buttons => match crate::root::panels::select(ui) {
            Pick::Quick(action) => press_quick(ui, action),
            Pick::Control(control) => press_control(ui, control),
            Pick::Hidden | Pick::Nothing => {}
        },
        // The legacy cards remain available through a custom binding.
        Action::ShowPanels if crate::playback::player::failed(ui) => {
            crate::playback::player::retry(ui)
        }
        Action::ShowPanels if crate::playback::seek::pending(ui) => {
            crate::playback::seek::commit_now(ui)
        }
        Action::ShowPanels if ok_pauses(ui) => {
            crate::playback::player::toggle_pause(ui);
            crate::root::panels::command(
                ui,
                crate::root::panels::PanelCommand::ShowInfo { by_key: false },
            );
        }
        Action::ShowPanels => {
            crate::root::panels::command(ui, crate::root::panels::PanelCommand::ShowCard)
        }
        // The recently watched strip where it is offered
        // (`root::play_bar::key`); elsewhere the play bar, as OK.
        Action::ShowControls | Action::ShowRecent if !fullscreen => return false,
        Action::ShowControls | Action::ShowRecent
            if nsh_core::prelude::idiom() == nsh_core::platform::Idiom::Tv =>
        {
            if key == RemoteKey::Ok && crate::playback::player::failed(ui) {
                crate::playback::player::retry(ui);
            } else if key == RemoteKey::Ok && crate::playback::seek::pending(ui) {
                crate::playback::seek::commit_now(ui);
            } else {
                crate::root::play_bar::remote(ui);
            }
        }
        Action::ShowControls if key == RemoteKey::Menu => {
            crate::root::panels::command(ui, crate::root::panels::PanelCommand::ToggleControls)
        }
        Action::ShowControls | Action::ShowRecent => {
            crate::root::panels::command(ui, crate::root::panels::PanelCommand::ShowControls)
        }
        // Info again over the card or the play bar: `root::play_bar::key`.
        Action::ShowInfo if fullscreen => crate::root::panels::command(
            ui,
            crate::root::panels::PanelCommand::ShowInfo { by_key: true },
        ),
        Action::ShowHistory => crate::wiring::navigation::open_chooser(
            ui,
            crate::wiring::navigation::ChooserKind::History,
        ),
        Action::PlayPause => play_pause(ui, key, press),
        // Catch-up seeking (`seek.rs`); nothing to seek in a live stream.
        Action::SeekBack => seek(-crate::playback::seek::steps().rewind),
        Action::SeekForward => seek(crate::playback::seek::steps().forward),
        Action::TimeBarBack => seek(-crate::playback::seek::steps().timebar),
        Action::TimeBarForward => seek(crate::playback::seek::steps().timebar),
        Action::ChannelUp => zap(ui, 1),
        Action::ChannelDown => zap(ui, -1),
        Action::LastChannel => {
            crate::playback::tune_entry::request_tune(ui, TuneIntent::LastChannel)
        }
        Action::ShowChannels => crate::root::channels_list::open(ui, ListMode::Overlay),
        Action::ShowChannelsPreview => crate::root::channels_list::open(ui, ListMode::Preview),
        Action::Stop => stop_playback(ui),
        Action::GoLive => go_live(ui),
        _ => return false,
    }
    true
}

/// Android media keys and every other host share explicit play/pause semantics.
/// Only the toggle key (and the play-bar button) reverses the current state.
pub(crate) fn play_pause(ui: nsh_core::prelude::Owner, key: RemoteKey, press: Press) {
    // Keep an owner's explicit Play-or-pause remapping a toggle.
    if crate::wiring::navigation::media_toggle_override(
        crate::wiring::navigation::input_context(&ui),
        key,
        press,
    ) {
        crate::playback::player::toggle_pause(ui);
        return;
    }
    match key {
        RemoteKey::Play => crate::playback::player::set_paused(ui, false),
        RemoteKey::Pause => crate::playback::player::set_paused(ui, true),
        _ => crate::playback::player::toggle_pause(ui),
    }
}

/// Long Back (or Stop): nothing plays (multiview's tiles neither); back to
/// the guide.
/// The Go Live key: from catch-up back to the live stream of the playing
/// channel, asked of the tune owner as an ordinary channel tune.
pub(crate) fn go_live(ui: Owner) {
    if let (Some(channel), Playback::CatchUp { .. }) = (
        crate::root::player::playing_untracked(ui),
        crate::root::player::playback_untracked(ui),
    ) {
        crate::playback::tune_entry::tune_channel(ui, channel, Playback::Live, TuneGroup::Continue);
        crate::root::panels::present_started(ui, crate::root::panels::Started::InPlace);
    }
}

pub(crate) fn stop_playback(ui: nsh_core::prelude::Owner) {
    // A player window stops its own player only. The window leaves
    // compact and shows its guide, holding no stream, as whenever its
    // stream ends (`player_windows::player_content`); picking a channel
    // there plays again.
    let Some(surface) = crate::root::player::surface(ui) else {
        return;
    };
    if surface != 0 {
        crate::playback::player::stop_surface(ui, surface);
        return;
    }
    let owner = crate::wiring::runtime_owner::runtime();
    owner.cancel_pending_cast();
    if super::player::cast_playback(ui).stop_if_casting() {
        return;
    }
    crate::playback::external_player::stop(ui);
    crate::playback::interruption::viewer_acted(ui);
    log::info!("iptv player: stopped by the viewer");
    stopped(ui);
}

/// Closing the main window while recordings keep running: the window hides
/// and nothing keeps playing behind it. In order: the PIN prompt retires,
/// the compact picture-in-picture window closes (stopping the player when it
/// was that window), the viewer's Stop runs, and autoplay holds so the guide
/// does not start a stream in the hidden window. `shell/desktop.rs` marks
/// the window hidden and hides it; no `shell/` function orders two of these
/// steps (the check `shell_leaves_playback_to_its_owner`).
///
/// In the compact window the Stop runs twice (`pip::exit` stops, then this
/// does): kept as it was. A cast makes the two differ (the first ends the
/// cast and returns, the second stops the local player), so dropping the
/// second needs its own decision.
pub(crate) fn leave_for_background(ui: nsh_core::prelude::Owner) {
    crate::root::parental::hidden(ui);
    crate::playback::pip::exit(ui, iptv_presentation::pip_window::Exit::Close);
    stop_playback(ui);
    crate::playback::browse_playback::hold(ui);
}

/// A player window's stream ended (Stop, a refused or locked channel, a
/// channel gone from the guide): the window leaves compact, drops what its
/// zap and browse preview were doing, unpauses and returns to its guide with
/// nothing playing, in one batch after the compact exit. The stream is
/// already closed here, so this is not [`stop_to_guide`], whose steps close
/// content; `controls` is the window's own chrome (it may be gone by now).
/// Called from an effect: wrap the call in `untracked`, or the effect
/// subscribes to every store these steps read.
pub(crate) fn window_stream_ended(
    local: nsh_core::prelude::Owner,
    controls: crate::wiring::playback_chrome::PlaybackChrome,
) {
    crate::playback::pip::exit(local, iptv_presentation::pip_window::Exit::BackToApp);
    nsh_core::prelude::batch(|| {
        crate::root::player::command(local, crate::root::player::PlayerCommand::CancelPendingZap);
        crate::root::guide::command(local, crate::root::guide::GuideCommand::ResetBrowsePlayback);
        crate::root::player::command(local, crate::root::player::PlayerCommand::SetPaused(false));
        controls.apply_mode(crate::kit::mode::Action::ReturnToBrowse);
    });
}

/// Nothing plays, as after the viewer's Stop: also when an episode ends
/// away from its player (#187).
pub(crate) fn stopped(ui: nsh_core::prelude::Owner) {
    stop_to_guide(ui, Stop::Local, Multiview::Close, Channel::Keep);
}

pub(crate) fn stopped_for_external(
    ui: nsh_core::prelude::Owner,
    target: &iptv_core::parental::Target,
) {
    stop_to_guide(ui, Stop::Handoff(target), Multiview::Close, Channel::Keep);
}

/// How [`stop_to_guide`] stops the local player.
pub(crate) enum Stop<'a> {
    /// The content closes (the viewer's Stop, a vanished channel).
    Local,
    /// The content moves to another player (parental state transfers).
    Handoff(&'a iptv_core::parental::Target),
}

/// Whether [`stop_to_guide`] closes multiview.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Multiview {
    Close,
    /// The caller already closed it, or found no session to close
    /// (`player::row_dropped` and `follow_playing` check first).
    Handled,
}

/// Whether the main stream forgets its channel after clearing what plays.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Channel {
    /// The main stream keeps its key (`player::stop_surface`'s rule).
    Keep,
    /// The channel left the guide: its key and target go too.
    Forget,
}

/// Nothing plays and the Guide shows: multiview closes, the playing row
/// clears, the player stops, the window returns to browsing. In this
/// order: `stop_current` never closes multiview itself (`7d44c5ae6`).
pub(crate) fn stop_to_guide(
    ui: nsh_core::prelude::Owner,
    stop: Stop<'_>,
    multiview: Multiview,
    channel: Channel,
) {
    if multiview == Multiview::Close {
        crate::playback::multiview::close(ui);
    }
    crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPlaying(None));
    if channel == Channel::Forget {
        let main = crate::root::player::player(ui).main();
        main.key.set(None);
        main.channel_target.set(None);
    }
    match stop {
        Stop::Local => crate::playback::player::stop(ui),
        Stop::Handoff(target) => crate::playback::player::stop_for_handoff(ui, target),
    }
    crate::root::chrome::apply(
        ui,
        crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::ReturnToBrowse),
    );
}

/// Channel up/down: switches playback and keeps the focus on it. Wraps
/// within the list on screen (from the playing channel's row, else the
/// focused one); a channel the list does not have zaps within its group.
pub(crate) fn zap(ui: nsh_core::prelude::Owner, step: isize) {
    let Some(to) = zap_target(ui, step) else {
        return;
    };
    // Hands playback to the viewer once the channel plays (`Ui::play`).
    crate::playback::browse_playback::zap(ui, to);
}

/// The channel [`zap`] by `step` goes to, if any: also what a swipe over
/// the video shows before it is released (`touch_zap.rs`).
pub(crate) fn zap_target(ui: nsh_core::prelude::Owner, step: isize) -> Option<usize> {
    if crate::root::chrome::mode_untracked(ui) == ViewMode::Fullscreen
        && crate::root::player::is_on_demand(ui)
        && crate::wiring::navigation::top_overlay(ui)
            != Some(crate::kit::overlay::Overlay::ChannelList)
    {
        return None;
    }
    let list = crate::root::guide::list_rc(ui);
    let playing = if crate::root::chrome::mode_untracked(ui) != ViewMode::Fullscreen {
        crate::guide::lists::focused_channel(ui)
    } else {
        crate::root::player::pending_zap_untracked(ui)
            .and_then(|t| super::browse_playback::resolve(&t))
            .or(crate::root::player::playing(ui))
    };
    let from = ZapOrigin::from_channel(
        playing,
        |channel| list.row_of(channel),
        || crate::root::guide::focus_channel(ui),
    );
    let catalog = crate::wiring::runtime_owner::schedule();
    zap_from_list(&*catalog, &list, from, step, |channel| {
        catalog.playback_eligibility(channel).is_allowed()
    })
}

/// OK (or a tap) on an action card under the info card.
pub fn press_quick(ui: nsh_core::prelude::Owner, action: QuickAction) {
    crate::root::panels::command(ui, crate::root::panels::PanelCommand::Touch);
    match action {
        QuickAction::Guide => {
            if let Some(ch) = crate::root::player::playing(ui) {
                crate::guide::lists::show_channel(ui, ch);
            }
            crate::root::chrome::apply(
                ui,
                crate::root::chrome::ChromeCommand::ApplyMode(
                    crate::kit::mode::Action::ReturnToBrowse,
                ),
            );
        }
        QuickAction::History => crate::wiring::navigation::open_chooser(
            ui,
            crate::wiring::navigation::ChooserKind::History,
        ),
        QuickAction::Channels => crate::root::channels_list::open(ui, ListMode::Overlay),
        QuickAction::Favorite => press_control(ui, Control::Favorite),
        QuickAction::Multiview => press_control(ui, Control::Multiview),
        QuickAction::Controls => {
            crate::root::panels::command(ui, crate::root::panels::PanelCommand::ShowControls)
        }
    }
}

/// OK (or a tap) on a control-strip button.
pub fn press_control(ui: nsh_core::prelude::Owner, control: Control) {
    crate::root::panels::command(ui, crate::root::panels::PanelCommand::Touch);
    if !crate::root::panels::enabled(ui, control) {
        log::info!("iptv control {control:?} not available");
        // Multiview drawn disabled says why (a TV at the account's limit).
        if control == Control::Multiview
            && let Some(reason) =
                nsh_core::prelude::untracked(|| crate::playback::multiview::availability(ui))
                    .reason()
        {
            crate::kit::toast::notify(crate::wiring::capabilities::reason(reason));
        }
        return;
    }
    match control {
        Control::Recordings => crate::root::recordings::open(ui),
        Control::Record => crate::root::recordings::toggle_current(ui),
        Control::Search => crate::root::search::open(ui),
        Control::Multiview => crate::playback::multiview::open(ui),
        Control::ChannelList => crate::root::channels_list::open(ui, ListMode::Overlay),
        Control::Scaling
        | Control::SleepTimer
        | Control::VideoTracks
        | Control::AudioTracks
        | Control::Captions
        | Control::AudioOffset => {
            if let Some(picker) = crate::playback::picker::Picker::of(ui) {
                picker.open_panel(control);
            }
        }
        Control::PictureInPicture => crate::playback::pip::enter(ui),
        Control::Favorite => {
            if let Some(ch) = crate::root::player::playing(ui) {
                crate::guide::favorites::toggle(ui, ch);
            }
        }
    }
}

#[path = "player_keys/window_end/tests.rs"]
#[cfg(test)]
mod window_end_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[nsh_core::prelude::component]
    fn StopOrderHarness() -> impl nsh_core::prelude::IntoElement {
        use std::{cell::RefCell, rc::Rc};

        use iptv_core::playback::PlaySource;
        use nsh_core::prelude::*;

        use crate::stores::chrome::ChromeCommand;
        use crate::stores::player::PlayerCommand;
        use crate::stores::shared::SharedStore;
        use crate::stores::window::FixtureStores;
        use crate::wiring::runtime_owner::{new_runtime, with_runtime};

        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(new_runtime(directory.path().to_owned()));
        cleanup(move || drop(directory));
        let intent = runtime.cast_intent();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let trace = Rc::clone(&observed);
        let observe_runtime = Rc::clone(&runtime);
        let owner = Owner::current();
        let (player, native) = crate::root::player::build_player_store();
        let shared = SharedStore::new();
        let chrome = crate::root::chrome::build_chrome_store(owner, shared.settings_facts());
        FixtureStores::default()
            .with(player)
            .with(shared)
            .with(chrome)
            .provide();
        player.command(PlayerCommand::SetPlaying(Some(3)));
        native
            .main()
            .source
            .set(Some(PlaySource::new("https://example.test/play.ts")));
        with_runtime(runtime.clone(), || {
            chrome.apply(ChromeCommand::ApplyMode(
                crate::kit::mode::Action::EnterFullscreen,
            ));
        });
        effect(move || {
            trace.borrow_mut().push((
                player.playing(),
                native.main().source.with(Option::is_some),
                chrome.mode(),
                observe_runtime.cast_intent(),
            ));
        });
        let verified = signal(false);
        view()
            .child(
                view()
                    .label("Stop")
                    .w(px(120.))
                    .h(px(40.))
                    .on_press(move || {
                        with_runtime(runtime.clone(), || stop_playback(owner));
                    }),
            )
            .child(
                view()
                    .label("Check stop order")
                    .w(px(180.))
                    .h(px(40.))
                    .on_press(move || {
                        assert_eq!(
                            *observed.borrow(),
                            [
                                (Some(3), true, ViewMode::Fullscreen, intent),
                                (None, true, ViewMode::Fullscreen, intent + 1),
                                (None, false, ViewMode::Fullscreen, intent + 1),
                                (None, false, ViewMode::Guide, intent + 1),
                            ]
                        );
                        verified.set(true);
                    }),
            )
            .child(text(move || {
                if verified.get() {
                    "Stop order verified"
                } else {
                    "Ready"
                }
            }))
    }

    #[nsh_core::prelude::component]
    fn SourceChangedOrderHarness() -> impl nsh_core::prelude::IntoElement {
        use std::{cell::RefCell, rc::Rc};

        use iptv_core::playback::PlaySource;
        use nsh_core::prelude::*;

        use crate::stores::chrome::ChromeCommand;
        use crate::stores::player::PlayerCommand;
        use crate::stores::shared::SharedStore;
        use crate::stores::window::FixtureStores;
        use crate::wiring::runtime_owner::{new_runtime, with_runtime};

        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(new_runtime(directory.path().to_owned()));
        cleanup(move || drop(directory));
        let intent = runtime.cast_intent();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let trace = Rc::clone(&observed);
        let observe_runtime = Rc::clone(&runtime);
        let owner = Owner::current();
        let (player, native) = crate::root::player::build_player_store();
        let shared = SharedStore::new();
        let chrome = crate::root::chrome::build_chrome_store(owner, shared.settings_facts());
        FixtureStores::default()
            .with(player)
            .with(shared)
            .with(chrome)
            .provide();
        player.command(PlayerCommand::SetPlaying(Some(3)));
        native
            .main()
            .source
            .set(Some(PlaySource::new("https://example.test/play.ts")));
        with_runtime(runtime.clone(), || {
            chrome.apply(ChromeCommand::ApplyMode(
                crate::kit::mode::Action::EnterFullscreen,
            ));
        });
        effect(move || {
            trace.borrow_mut().push((
                player.playing(),
                native.main().source.with(Option::is_some),
                chrome.mode(),
                observe_runtime.cast_intent(),
            ));
        });
        let verified = signal(false);
        view()
            .child(
                view()
                    .label("Show another playlist")
                    .w(px(120.))
                    .h(px(40.))
                    .on_press(move || {
                        with_runtime(runtime.clone(), || {
                            crate::playback::player::source_left(
                                owner,
                                crate::playback::player::SourceLeft::Replaced,
                            )
                        });
                    }),
            )
            .child(
                view()
                    .label("Check stop order")
                    .w(px(180.))
                    .h(px(40.))
                    .on_press(move || {
                        assert_eq!(
                            *observed.borrow(),
                            [
                                (Some(3), true, ViewMode::Fullscreen, intent),
                                (None, true, ViewMode::Fullscreen, intent),
                                (None, false, ViewMode::Fullscreen, intent),
                                (None, false, ViewMode::Guide, intent),
                            ]
                        );
                        verified.set(true);
                    }),
            )
            .child(text(move || {
                if verified.get() {
                    "Source change order verified"
                } else {
                    "Ready"
                }
            }))
    }

    /// Characterizes `source_left(Replaced)` (another playlist is shown): the
    /// same clear-playing, stop, return-to-Guide order as Stop, without a
    /// new cast intent.
    #[test]
    fn another_playlist_clears_playing_then_source_then_returns_to_the_guide() {
        let mut app = crate::test_support::headless::Headless::start_controlled(
            nsh_engine::EngineConfig::new(
                nsh_core::element::Root::of::<SourceChangedOrderHarness>(),
            ),
        )
        .unwrap();
        app.wait_for("text:Ready").unwrap();
        app.press("label:Show another playlist").unwrap();
        app.press("label:Check stop order").unwrap();
        app.wait_for("text:Source change order verified").unwrap();
    }

    /// Surface 0 stopped through `stop_surface`, with or without an early
    /// stream; `early` picks which.
    fn stop_surface_order(early: bool) -> impl nsh_core::prelude::IntoElement {
        use std::{cell::RefCell, rc::Rc};

        use iptv_core::playback::PlaySource;
        use nsh_core::prelude::*;

        use crate::stores::chrome::ChromeCommand;
        use crate::stores::player::PlayerCommand;
        use crate::stores::shared::SharedStore;
        use crate::stores::window::FixtureStores;
        use crate::wiring::runtime_owner::{new_runtime, with_runtime};

        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(new_runtime(directory.path().to_owned()));
        cleanup(move || drop(directory));
        let observed = Rc::new(RefCell::new(Vec::new()));
        let trace = Rc::clone(&observed);
        let owner = Owner::current();
        let (player, native) = crate::root::player::build_player_store();
        let shared = SharedStore::new();
        let chrome = crate::root::chrome::build_chrome_store(owner, shared.settings_facts());
        FixtureStores::default()
            .with(player)
            .with(shared)
            .with(chrome)
            .with(crate::root::multiview::build_multiview_store(owner))
            .provide();
        player.command(PlayerCommand::SetPlaying(Some(3)));
        native
            .main()
            .source
            .set(Some(PlaySource::new("https://example.test/play.ts")));
        if early {
            native.begin_early_fixture();
        }
        with_runtime(runtime.clone(), || {
            chrome.apply(ChromeCommand::ApplyMode(
                crate::kit::mode::Action::EnterFullscreen,
            ));
        });
        if early {
            // A grid is open: the startup stop closes it first.
            crate::root::multiview::command(
                owner,
                crate::stores::multiview::MultiviewCommand::Open {
                    channel: 3,
                    limits: iptv_presentation::multiview::Limits {
                        decoders: 4,
                        connections: None,
                    },
                    windows: Vec::new(),
                },
            );
        }
        effect(move || {
            trace.borrow_mut().push((
                player.playing(),
                native.main().source.with(Option::is_some),
                chrome.mode(),
                crate::root::multiview::session(owner),
            ));
        });
        let verified = signal(false);
        view()
            .child(
                view()
                    .label("Stop surface zero")
                    .w(px(120.))
                    .h(px(40.))
                    .on_press(move || {
                        with_runtime(runtime.clone(), || {
                            crate::playback::player::stop_surface(owner, 0)
                        });
                    }),
            )
            .child(
                view()
                    .label("Check stop order")
                    .w(px(180.))
                    .h(px(40.))
                    .on_press(move || {
                        let expected: &[_] = if early {
                            // The early stream is a startup stop: multiview
                            // closes first, then the Guide shows.
                            &[
                                (Some(3), true, ViewMode::Fullscreen, true),
                                (Some(3), true, ViewMode::Fullscreen, false),
                                (None, true, ViewMode::Fullscreen, false),
                                (None, false, ViewMode::Fullscreen, false),
                                (None, false, ViewMode::Guide, false),
                            ]
                        } else {
                            // With neither an early stream nor a startup channel, the stop
                            // leaves the window as it is.
                            &[
                                (Some(3), true, ViewMode::Fullscreen, false),
                                (None, true, ViewMode::Fullscreen, false),
                                (None, false, ViewMode::Fullscreen, false),
                            ]
                        };
                        assert_eq!(*observed.borrow(), expected);
                        verified.set(true);
                    }),
            )
            .child(text(move || {
                if verified.get() {
                    "Surface zero order verified"
                } else {
                    "Ready"
                }
            }))
    }

    #[nsh_core::prelude::component]
    fn EarlyStopOrderHarness() -> impl nsh_core::prelude::IntoElement {
        stop_surface_order(true)
    }

    #[nsh_core::prelude::component]
    fn PlainStopOrderHarness() -> impl nsh_core::prelude::IntoElement {
        stop_surface_order(false)
    }

    /// Characterizes `stop_surface(0)` with an early stream (the retry before
    /// the guide arrived): the whole stop-to-Guide sequence, as the viewer's
    /// Stop. `enforce_guide_blocks` relies on it for a blocked early stream.
    #[test]
    fn stopping_surface_zero_with_an_early_stream_returns_to_the_guide() {
        let mut app = crate::test_support::headless::Headless::start_controlled(
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<EarlyStopOrderHarness>()),
        )
        .unwrap();
        app.wait_for("text:Ready").unwrap();
        app.press("label:Stop surface zero").unwrap();
        app.press("label:Check stop order").unwrap();
        app.wait_for("text:Surface zero order verified").unwrap();
    }

    /// Characterizes the other `stop_surface(0)`: clear playing, stop, and
    /// stay where the window is (owner question F of #1074, as it stands).
    #[test]
    fn stopping_surface_zero_without_an_early_stream_stays_in_the_window() {
        let mut app = crate::test_support::headless::Headless::start_controlled(
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<PlainStopOrderHarness>()),
        )
        .unwrap();
        app.wait_for("text:Ready").unwrap();
        app.press("label:Stop surface zero").unwrap();
        app.press("label:Check stop order").unwrap();
        app.wait_for("text:Surface zero order verified").unwrap();
    }

    #[nsh_core::prelude::component]
    fn GoneOrderHarness() -> impl nsh_core::prelude::IntoElement {
        use std::{cell::RefCell, rc::Rc};

        use iptv_core::playback::PlaySource;
        use nsh_core::prelude::*;

        use crate::stores::chrome::ChromeCommand;
        use crate::stores::player::PlayerCommand;
        use crate::stores::shared::SharedStore;
        use crate::stores::window::FixtureStores;
        use crate::wiring::runtime_owner::{new_runtime, with_runtime};

        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(new_runtime(directory.path().to_owned()));
        cleanup(move || drop(directory));
        let intent = runtime.cast_intent();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let trace = Rc::clone(&observed);
        let observe_runtime = Rc::clone(&runtime);
        let owner = Owner::current();
        let (player, native) = crate::root::player::build_player_store();
        let shared = SharedStore::new();
        let chrome = crate::root::chrome::build_chrome_store(owner, shared.settings_facts());
        FixtureStores::default()
            .with(player)
            .with(shared)
            .with(chrome)
            .provide();
        player.command(PlayerCommand::SetPlaying(Some(3)));
        native.main().key.set(Some("gone".to_owned()));
        native
            .main()
            .channel_target
            .set(Some(iptv_core::live::ChannelTarget {
                key: "gone".to_owned(),
                identity: None,
            }));
        native
            .main()
            .source
            .set(Some(PlaySource::new("https://example.test/play.ts")));
        with_runtime(runtime.clone(), || {
            chrome.apply(ChromeCommand::ApplyMode(
                crate::kit::mode::Action::EnterFullscreen,
            ));
        });
        effect(move || {
            trace.borrow_mut().push((
                player.playing(),
                native.main().key.with(Option::is_some),
                native.main().channel_target.with(Option::is_some),
                native.main().source.with(Option::is_some),
                chrome.mode(),
                observe_runtime.cast_intent(),
            ));
        });
        let verified = signal(false);
        view()
            .child(
                view()
                    .label("Drop the playing row")
                    .w(px(120.))
                    .h(px(40.))
                    .on_press(move || {
                        with_runtime(runtime.clone(), || {
                            // The installed guide is empty: the key is gone.
                            let schedule = crate::wiring::runtime_owner::schedule();
                            crate::playback::player::row_dropped(owner, &*schedule)
                        });
                    }),
            )
            .child(
                view()
                    .label("Check stop order")
                    .w(px(180.))
                    .h(px(40.))
                    .on_press(move || {
                        assert_eq!(
                            *observed.borrow(),
                            [
                                (Some(3), true, true, true, ViewMode::Fullscreen, intent),
                                (None, true, true, true, ViewMode::Fullscreen, intent),
                                (None, false, true, true, ViewMode::Fullscreen, intent),
                                (None, false, false, true, ViewMode::Fullscreen, intent),
                                (None, false, false, false, ViewMode::Fullscreen, intent),
                                (None, false, false, false, ViewMode::Guide, intent),
                            ]
                        );
                        verified.set(true);
                    }),
            )
            .child(text(move || {
                if verified.get() {
                    "Gone order verified"
                } else {
                    "Ready"
                }
            }))
    }

    /// Characterizes `gone` (the playing channel left the guide): clear
    /// playing, then forget the channel key and target, then stop, then the Guide; no
    /// multiview close (its callers handle multiview first).
    #[test]
    fn a_vanished_channel_clears_playing_then_its_key_then_source_then_returns_to_the_guide() {
        let mut app = crate::test_support::headless::Headless::start_controlled(
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<GoneOrderHarness>()),
        )
        .unwrap();
        app.wait_for("text:Ready").unwrap();
        app.press("label:Drop the playing row").unwrap();
        app.press("label:Check stop order").unwrap();
        app.wait_for("text:Gone order verified").unwrap();
    }

    #[test]
    fn stopping_main_clears_playing_then_source_then_returns_to_the_guide() {
        let mut app = crate::test_support::headless::Headless::start(
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<StopOrderHarness>()),
        )
        .unwrap();
        app.wait_for("text:Ready").unwrap();
        app.press("label:Stop").unwrap();
        app.press("label:Check stop order").unwrap();
        app.wait_for("text:Stop order verified").unwrap();
    }

    #[test]
    fn seek_keys_choose_the_time_bar_keys() {
        // The player's Left/Right: the channel list and the most recent channel.
        let (list, recent) = (Some(Action::ShowChannels), Some(Action::LastChannel));
        let (up, down) = (Some(Action::ChannelUp), Some(Action::ChannelDown));
        let back = Some(Action::TimeBarBack);
        let forward = Some(Action::TimeBarForward);
        // Left/Right (default): instead of those; Up/Down still zap.
        assert_eq!(seek_key("left_right", RemoteKey::Left, list), back);
        assert_eq!(seek_key("left_right", RemoteKey::Right, recent), forward);
        assert_eq!(seek_key("left_right", RemoteKey::Up, up), up);
        // Down/Up: instead of zapping; Left/Right keep their meaning.
        assert_eq!(seek_key("down_up", RemoteKey::Down, down), back);
        assert_eq!(seek_key("down_up", RemoteKey::Up, up), forward);
        assert_eq!(seek_key("down_up", RemoteKey::Left, list), list);
        // Page keys zap whatever the choice.
        assert_eq!(seek_key("down_up", RemoteKey::PageUp, up), up);
        // Transport keys only: the arrows keep their meaning.
        for (key, action) in [
            (RemoteKey::Left, list),
            (RemoteKey::Right, recent),
            (RemoteKey::Up, up),
            (RemoteKey::Down, down),
        ] {
            assert_eq!(seek_key("transport", key, action), action);
        }
    }

    #[test]
    fn a_held_seek_arrow_seeks_instead_of_its_long_press() {
        // Long Left (the list beside the video) and Long Right (History)
        // give way to the seek in a replay: the arrows are the seek keys.
        let preview = Some(Action::ShowChannelsPreview);
        let history = Some(Action::ShowHistory);
        assert_eq!(
            seek_key("left_right", RemoteKey::Left, preview),
            Some(Action::TimeBarBack)
        );
        assert_eq!(
            seek_key("left_right", RemoteKey::Right, history),
            Some(Action::TimeBarForward)
        );
        assert_eq!(
            seek_arrows("left_right"),
            [RemoteKey::Left, RemoteKey::Right]
        );
        assert_eq!(seek_arrows("down_up"), [RemoteKey::Down, RemoteKey::Up]);
        assert!(seek_arrows("transport").is_empty());
    }

    #[test]
    fn up_down_switch_channels_or_open_the_channel_list() {
        let (up, down) = (Some(Action::ChannelUp), Some(Action::ChannelDown));
        let list = Some(Action::ShowChannels);
        assert_eq!(up_down_key("switch_channels", RemoteKey::Up, up), up);
        assert_eq!(up_down_key("switch_channels", RemoteKey::Down, down), down);
        assert_eq!(up_down_key("channel_list", RemoteKey::Up, up), list);
        assert_eq!(up_down_key("channel_list", RemoteKey::Down, down), list);
        // Channel+/− and the page keys zap whatever the choice.
        assert_eq!(up_down_key("channel_list", RemoteKey::ChannelUp, up), up);
        assert_eq!(up_down_key("channel_list", RemoteKey::PageDown, down), down);
        // A seek (Down/Up in a replay) stays a seek.
        let seek = Some(Action::TimeBarBack);
        assert_eq!(up_down_key("channel_list", RemoteKey::Down, seek), seek);
    }

    #[test]
    fn on_demand_up_down_open_controls_without_overriding_seeks_or_channel_keys() {
        let (up, down) = (Some(Action::ChannelUp), Some(Action::ChannelDown));
        let controls = Some(Action::ShowControls);
        assert_eq!(on_demand_up_down_key(RemoteKey::Up, up), controls);
        assert_eq!(on_demand_up_down_key(RemoteKey::Down, down), controls);
        // Channel+/− and Page keys are not remapped to controls (zap_target ignores them).
        assert_eq!(on_demand_up_down_key(RemoteKey::ChannelUp, up), up);
        assert_eq!(on_demand_up_down_key(RemoteKey::PageDown, down), down);
        // Down/Up configured as seek keys remain seeks.
        let back = Some(Action::TimeBarBack);
        let forward = Some(Action::TimeBarForward);
        assert_eq!(on_demand_up_down_key(RemoteKey::Down, back), back);
        assert_eq!(on_demand_up_down_key(RemoteKey::Up, forward), forward);
    }

    #[test]
    fn replay_classification_drives_remap_seeks_and_ok_pauses() {
        use std::rc::Rc;

        use crate::stores::fakes::playback_controllers_tests::{sample_job, sample_vod};
        use nsh_core::element::{Runtime, create_root};
        use nsh_core::prelude::*;

        use crate::stores::player::PlayerCommand;
        use crate::stores::window::FixtureStores;
        use crate::wiring::runtime_owner::{new_runtime, with_runtime};

        let rt = Runtime::default();
        let _entered = rt.enter();
        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(new_runtime(directory.path().to_owned()));

        with_runtime(runtime, || {
            let (owner, ()) = create_root(|| {
                let ui = Owner::current();
                let (player, native) = crate::root::player::build_player_store();
                FixtureStores::default().with(player).provide();

                let catchup = Playback::CatchUp {
                    start: 60,
                    offset: 10,
                    window: None,
                };

                let check = |mode, left, right, up, down, replay| {
                    for (key, initial, expected) in [
                        (RemoteKey::Left, Action::ShowChannels, left),
                        (RemoteKey::Right, Action::LastChannel, right),
                        (RemoteKey::Up, Action::ChannelUp, up),
                        (RemoteKey::Down, Action::ChannelDown, down),
                    ] {
                        assert_eq!(
                            remap(&ui, Context::Player, key, Some(initial)),
                            Some(expected),
                            "{mode} {key:?}"
                        );
                    }
                    for key in [RemoteKey::Left, RemoteKey::Right] {
                        assert_eq!(seeks(ui, Context::Player, key), replay, "{mode} {key:?}");
                        assert!(!seeks(ui, Context::Controls, key));
                    }
                    assert_eq!(
                        remap(
                            &ui,
                            Context::Controls,
                            RemoteKey::Left,
                            Some(Action::MoveLeft)
                        ),
                        Some(Action::MoveLeft)
                    );
                    assert_eq!(ok_pauses(ui), replay, "{mode} OK");
                };

                use Action::{
                    ChannelDown, ChannelUp, LastChannel, ShowChannels, ShowControls, TimeBarBack,
                    TimeBarForward,
                };
                player.command(PlayerCommand::SetPlaying(Some(2)));
                player.command(PlayerCommand::SetPlayback(Playback::Live));
                check(
                    "live",
                    ShowChannels,
                    LastChannel,
                    ChannelUp,
                    ChannelDown,
                    false,
                );
                player.command(PlayerCommand::SetPlaying(None));
                check(
                    "no channel",
                    ShowChannels,
                    LastChannel,
                    ChannelUp,
                    ChannelDown,
                    false,
                );

                player.command(PlayerCommand::SetPlaying(Some(2)));
                player.command(PlayerCommand::SetPlayback(catchup));
                check(
                    "catch-up",
                    TimeBarBack,
                    TimeBarForward,
                    ChannelUp,
                    ChannelDown,
                    true,
                );

                player.command(PlayerCommand::SetPlayback(Playback::Live));
                player.command(PlayerCommand::SetPlaying(None));
                native.recorded.set(Some(sample_job("Generated recording")));
                check(
                    "recording",
                    TimeBarBack,
                    TimeBarForward,
                    ShowControls,
                    ShowControls,
                    true,
                );
                native.recorded.set(None);
                native.vod.set(Some(sample_vod("Generated movie")));
                check(
                    "VOD",
                    TimeBarBack,
                    TimeBarForward,
                    ShowControls,
                    ShowControls,
                    true,
                );
            });
            owner.dispose();
        });
    }

    #[test]
    fn replay_classification_in_key_handlers_is_untracked() {
        use std::{cell::Cell, rc::Rc};

        use crate::stores::fakes::playback_controllers_tests::{sample_job, sample_vod};
        use nsh_core::element::{Runtime, create_root};
        use nsh_core::prelude::*;

        use crate::stores::player::PlayerCommand;
        use crate::stores::window::FixtureStores;
        use crate::wiring::runtime_owner::{new_runtime, with_runtime};

        let rt = Runtime::default();
        let _entered = rt.enter();
        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(new_runtime(directory.path().to_owned()));

        with_runtime(runtime, || {
            let (owner, ()) = create_root(|| {
                let ui = Owner::current();
                let (player, native) = crate::root::player::build_player_store();
                FixtureStores::default().with(player).provide();

                let catchup = Playback::CatchUp {
                    start: 60,
                    offset: 10,
                    window: None,
                };

                let runs = Rc::new(Cell::new(0usize));
                let runs_in_computed = Rc::clone(&runs);
                let probe = computed(move || {
                    runs_in_computed.set(runs_in_computed.get() + 1);
                    (
                        remap(
                            &ui,
                            Context::Player,
                            RemoteKey::Left,
                            Some(Action::ShowChannels),
                        ),
                        seeks(ui, Context::Player, RemoteKey::Left),
                        ok_pauses(ui),
                    )
                });
                let _ = probe.get();
                assert_eq!(runs.get(), 1);
                native.recorded.set(Some(sample_job("Generated recording")));
                let _ = probe.get();
                native.recorded.set(None);
                native.vod.set(Some(sample_vod("Generated movie")));
                let _ = probe.get();
                native.vod.set(None);
                player.command(PlayerCommand::SetPlayback(catchup));
                let _ = probe.get();
                player.command(PlayerCommand::SetPlayback(Playback::Live));
                let _ = probe.get();
                assert_eq!(
                    runs.get(),
                    1,
                    "player_keys helpers must read playback untracked"
                );
            });
            owner.dispose();
        });
    }
}
