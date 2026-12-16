//! Root wiring and multi-store workflows for [`PlayBarStore`].

use std::rc::Rc;

use iptv_nav::{Action, RemoteKey};
use iptv_presentation::capabilities::{MultiviewOffer, RecordNow};
use iptv_presentation::channel_list::ListMode;
use iptv_presentation::menu::Origin;
use iptv_presentation::panels::QuickAction;
use iptv_presentation::play_bar::Control;
use iptv_presentation::play_bar::layout::{
    self as order, Arrangement as Layout, Input, Visibility,
};
use nsh_core::element::desktop::WindowRef;
use nsh_core::platform::Idiom;
use nsh_core::prelude::*;
use nsh_core::time::Instant;

use crate::kit::i18n::tr;
use crate::playback::picker::{self, MoreHooks};
use crate::playback::play_bar::{
    available, bar_margin, control_label, control_label_tr, desktop_controls, estimated_height,
    measures, panel_padding, pointer_available,
};
use crate::shell::input::InputOwner;
use crate::shell::ports::play_bar::LivePlayBarPort;
pub(crate) use crate::stores::play_bar::{
    BackDestination, PlayBarCommand, PlayBarHooks, PlayBarStore, StripPick,
};
use crate::stores::window::WindowSet;
use crate::{Playback, ViewMode};

const DESKTOP: bool = crate::host::DESKTOP;

fn store(owner: Owner) -> Option<PlayBarStore> {
    owner.run(WindowSet::lookup).play_bar()
}

/// Creates a window's [`PlayBarStore`].
pub(crate) fn build_play_bar_store(owner: Owner, epoch: Instant) -> PlayBarStore {
    let coord = PlayBarCoord(owner);
    owner.run(|| {
        PlayBarStore::new(
            LivePlayBarPort::new(epoch),
            PlayBarHooks {
                shows: Rc::new(move || shows(owner)),
                back_controls: Rc::new(move || crate::root::chrome::back_controls(owner)),
                keys_shown: Rc::new(move || crate::root::chrome::keys_shown(owner)),
                layer_accessibility_hidden: Rc::new(move || {
                    InputOwner::covers_video(owner, |overlay| {
                        !matches!(
                            overlay,
                            crate::kit::overlay::Overlay::Chooser
                                | crate::kit::overlay::Overlay::Description
                        )
                    })
                }),
                back_destination: Rc::new(move || {
                    if crate::playback::multiview::detour(owner) {
                        BackDestination::Multiview
                    } else if crate::root::player::kind(owner)
                        == crate::stores::player::PlayingKind::Recording
                    {
                        BackDestination::Recordings
                    } else if let Some(kind) = crate::root::vod::returns_to(owner) {
                        if kind == iptv_core::vod::Kind::Movie {
                            BackDestination::Movies
                        } else {
                            BackDestination::Shows
                        }
                    } else {
                        BackDestination::Guide
                    }
                }),
                hide_panels: Rc::new(move || {
                    crate::root::panels::command(owner, crate::root::panels::PanelCommand::Hide)
                }),
                layout: Rc::new(move || coord.layout()),
                show_timeline: Rc::new(move || coord.show_timeline()),
                control_shown: Rc::new(move |c| coord.shown_control(c)),
                control_enabled: Rc::new(move |c| coord.enabled(c)),
                control_label: Rc::new(move |c| label(owner, c)),
                activate: Rc::new(move |c, w| activate(owner, c, w)),
                touch_zap_touched: Rc::new(move || crate::root::panels::touch_zap_touched(owner)),
                apple_airplay_picker: Rc::new(|| {
                    crate::wiring::runtime_owner::runtime()
                        .native_cast_view()
                        .is_some()
                }),
                airplay_overlay: Rc::new(move |size| {
                    crate::root::cast::airplay_overlay(owner, size)
                }),
                cast_is_busy: Rc::new(move || crate::root::cast::is_busy(owner)),
                cast_paused_intent: Rc::new(move || {
                    crate::root::cast::paused_intent(owner).is_some()
                }),
                cast_paused: Rc::new(move || crate::root::cast::paused(owner)),
                cast_picker_open: Rc::new(move || crate::root::cast::picker_open(owner)),
                cast_airplay_beside_cast: Rc::new(move || {
                    crate::root::cast::airplay_beside_cast(owner)
                }),
                cast_airplay_in_use: Rc::new(move || crate::root::cast::airplay_in_use(owner)),
                cast_is_remote: Rc::new(move || crate::root::cast::is_remote(owner)),
                chooser_is_more: Rc::new(move || {
                    crate::playback::picker::is_for(
                        Control::More,
                        crate::root::chooser::open_kind(owner),
                    )
                }),
                chooser_is_cast: Rc::new(move || {
                    crate::root::chooser::open_kind(owner)
                        == Some(crate::wiring::navigation::ChooserKind::Cast)
                }),
                recording_active: Rc::new(move || crate::root::recordings::recording_active(owner)),
                multiview_disabled_reason: Rc::new(
                    move || match crate::playback::multiview::offer(owner) {
                        MultiviewOffer::Disabled(why) => Some(why),
                        _ => None,
                    },
                ),
                is_muted: Rc::new(move || crate::root::media::is_muted(owner)),
                volume_level: Rc::new(move || crate::root::media::volume_level(owner)),
                audible_volume: Rc::new(move || crate::root::media::audible_volume(owner)),
                set_volume: Rc::new(move |at| crate::root::media::set_volume(owner, at)),
                is_favorite: Rc::new(move || {
                    crate::root::player::playing(owner)
                        .is_some_and(|ch| crate::root::shared::favorites_contains(owner, ch))
                }),
                play_again: Rc::new(move || coord.play_again()),
                playing_kind: Rc::new(move || crate::root::player::kind(owner)),
                replay_controls: Rc::new(move || {
                    crate::playback::on_demand::replay_controls(owner)
                }),
                on_demand_seekable: Rc::new(move || crate::playback::on_demand::seekable(owner)),
                on_demand_title: Rc::new(move || crate::playback::on_demand::title(owner)),
                playing_channel: Rc::new(move || crate::root::player::playing(owner)),
                pending_channel: Rc::new(move || {
                    crate::playback::browse_playback::pending_channel(owner)
                }),
                playback_kind: Rc::new(move || crate::root::player::playback(owner)),
                is_paused: Rc::new(move || crate::root::player::paused(owner)),
                video_size: Rc::new(move || {
                    crate::root::player::try_player(owner)
                        .and_then(|p| p.main().size.get().filter(|&(w, h)| w > 0 && h > 0))
                }),
                stream_fps: Rc::new(move || {
                    crate::root::player::try_player(owner)
                        .map_or(0.0, |p| p.main().format.with(|f| f.fps))
                }),
                seek_elapsed: Rc::new(move || crate::playback::seek::elapsed(owner)),
                seek_span: Rc::new(move || crate::playback::seek::span(owner)),
                seek_to: Rc::new(move |target, done| {
                    crate::playback::seek::to(owner, target, done)
                }),
                seek_timeline: Rc::new(move |forward| coord.seek_timeline(forward)),
                guide_data: Rc::new(move || crate::root::shared::guide_data(owner)),
                focus_now: Rc::new(move || crate::root::guide::focus_now(owner)),
                catalog: Rc::new(crate::wiring::runtime_owner::schedule),
                channel_number: Rc::new(move |ch| crate::guide::lists::shown_number(owner, ch)),
                tile_number: Rc::new(move |ch| crate::guide::lists::number(owner, ch)),
                channel_name: Rc::new(move |ch| {
                    crate::root::shared::data_version(owner);
                    crate::channel_name(ch)
                }),
                score_privacy: Rc::new(move || crate::root::sports_watch::score_privacy(owner)),
                // The shared list version moves as any window plays a
                // channel or history is cleared (favorites republished).
                recent_channels: Rc::new(move || {
                    crate::root::shared::list_version(owner);
                    crate::guide::favorites::recent_channels()
                }),
                // A channel plays live, as from the recently watched
                // list; TV Guide opens the guide over the video, as the
                // Guide key; Clear empties the list it shows, no more.
                live_games: Rc::new(move || crate::root::sports_watch::live_games(owner)),
                game: Rc::new(move || crate::root::sports_watch::on_screen(owner)),
                replay_labels: Rc::new(move || crate::root::sports_watch::replay_labels(owner)),
                strip_picked: Rc::new(move |pick| match pick {
                    StripPick::Hub => {
                        log::info!("iptv recent strip: sports hub");
                        crate::root::sports_watch::open_hub(owner);
                    }
                    StripPick::Game(event) => {
                        log::info!("iptv recent strip: game");
                        crate::root::sports_watch::pick(owner, &event);
                    }
                    StripPick::Channel(channel) => {
                        log::info!("iptv recent strip: channel");
                        crate::root::live_tune::play_recent(owner, channel);
                    }
                    StripPick::Guide => {
                        log::info!("iptv recent strip: guide");
                        crate::root::chrome::apply(
                            owner,
                            crate::root::chrome::ChromeCommand::ApplyMode(
                                crate::kit::mode::Action::ShowGuide,
                            ),
                        );
                    }
                    StripPick::Clear => {
                        log::info!("iptv recent strip: clear");
                        crate::guide::favorites::clear_recent(owner);
                    }
                }),
            },
        )
    })
}

/// Whether the recently watched strip is open over the video (tracked).
pub(crate) fn strip_open(owner: Owner) -> bool {
    store(owner).is_some_and(PlayBarStore::strip_open)
}

pub(crate) fn shown(owner: Owner) -> bool {
    store(owner).is_some_and(PlayBarStore::shown)
}

pub(crate) fn holding_untracked(owner: Owner) -> bool {
    store(owner).is_some_and(PlayBarStore::holding_untracked)
}

pub(crate) fn hide(owner: Owner) {
    if let Some(s) = store(owner) {
        s.hide();
    }
}

#[derive(Clone, Copy)]
struct PlayBarCoord(Owner);

impl PlayBarCoord {
    fn command(self, cmd: PlayBarCommand) {
        if let Some(s) = store(self.0) {
            s.command(cmd);
        }
    }

    /// The panels over the video now.
    fn panels(self) -> iptv_presentation::panels::Panels {
        crate::root::panels::snapshot_untracked(self.0)
    }

    fn show(self, cmd: PlayBarCommand) {
        if untracked(|| crate::root::sports_watch::asking(self.0)) {
            return;
        }
        if self.panels().shown != iptv_presentation::panels::Shown::Hidden {
            crate::root::panels::command(self.0, crate::root::panels::PanelCommand::Hide);
        }
        self.command(cmd);
    }

    fn show_timeline(self) -> bool {
        crate::playback::on_demand::replay_controls(self.0)
    }

    fn focused(self, control: Control) -> bool {
        idiom() == Idiom::Tv
            && crate::root::chrome::keys_shown(self.0)
            && store(self.0).and_then(PlayBarStore::focus) == Some(control)
    }

    fn play_again(self) -> bool {
        crate::root::player::try_player(self.0).is_some_and(|player| {
            crate::playback::on_demand::active(self.0)
                && player.main().finished.get()
                && player.main().native_published()
        })
    }

    fn explains(self, control: Control) -> bool {
        control == Control::Multiview
            && !self.enabled(control)
            && matches!(
                crate::playback::multiview::offer(self.0),
                MultiviewOffer::Disabled(_)
            )
    }

    fn visibility(self) -> Visibility {
        // Every window reads the same app-wide preferences, including
        // when More refreshes its rows in a secondary player window.
        self.0
            .run(WindowSet::lookup)
            .shared()
            .map_or_else(Visibility::default, |shared| shared.play_bar_visibility())
    }

    fn offered(self, control: Control) -> bool {
        self.enabled(control) || self.explains(control)
    }

    fn shown_control(self, control: Control) -> bool {
        self.visibility().shows(control) && self.offered(control)
    }

    fn enabled(self, control: Control) -> bool {
        use iptv_core::cast::Command;
        let ui = self.0;
        match control {
            Control::PreviousChannel | Control::NextChannel => {
                pointer_available() && crate::root::panels::touch_zap_live(ui)
            }
            Control::Rewind | Control::Forward | Control::Timeline => {
                matches!(crate::root::player::playback(ui), Playback::CatchUp { .. })
                    || crate::playback::on_demand::seekable(ui)
            }
            Control::Record => {
                crate::root::panels::enabled(ui, iptv_presentation::panels::Control::Record)
            }
            Control::Favorite | Control::Details => crate::root::player::playing(ui).is_some(),
            // Only while a game plays: Sports is opt-in already.
            Control::LiveGames => crate::root::sports_watch::playing(ui),
            Control::Tracks => {
                !crate::root::cast::is_remote(ui)
                    && crate::root::player::try_player(ui)
                        .is_some_and(|p| p.main().source.with(Option::is_some))
            }
            Control::Multiview => {
                !crate::root::cast::is_remote(ui)
                    && crate::playback::multiview::availability(ui).available()
            }
            Control::Cast => {
                crate::root::cast::available(ui)
                    && crate::wiring::runtime_owner::runtime().network_cast_available()
            }
            Control::AirPlay => crate::root::cast::airplay_offered(ui),
            Control::Pip => crate::playback::pip::can_enter(ui),
            Control::NewWindow => {
                DESKTOP
                    && idiom() == Idiom::Desktop
                    && crate::playback::player_windows::can_open_window(ui)
            }
            Control::PlayPause => crate::root::cast::supports(
                ui,
                if crate::root::cast::paused(ui) {
                    Command::Play
                } else {
                    Command::Pause
                },
            ),
            Control::Mute => crate::root::cast::supports(ui, Command::ToggleMute),
            Control::Volume => {
                desktop_controls() && crate::root::cast::supports(ui, Command::Volume(0))
            }
            Control::Fullscreen => desktop_controls(),
            Control::Listen => {
                crate::wiring::listen::choice(ui) && !crate::wiring::listen::heard(ui)
            }
            _ => true,
        }
    }

    fn layout(self) -> Layout {
        let width = store(self.0)
            .and_then(PlayBarStore::size)
            .map_or_else(|| crate::kit::viewport::size().width.0, |s| s.width.0);
        self.layout_for_width(width)
    }

    fn layout_for_width(self, width: f32) -> Layout {
        use Control::*;
        let available = width - 2.0 * (bar_margin() + panel_padding());
        let visibility = self.visibility();
        let offered: Vec<_> = order::GROUPS
            .iter()
            .flat_map(|group| group.iter().copied())
            .filter(|&c| visibility.shows(c))
            .filter(|c| match c {
                Pip => crate::playback::pip::supported(self.0) && self.enabled(Pip),
                More => false,
                _ => self.offered(*c),
            })
            .collect();
        let input = match idiom() {
            Idiom::Tv => Input::Dpad,
            Idiom::Desktop => Input::Pointer,
            _ => Input::Touch,
        };
        let priority = order::ranking(
            input,
            crate::wiring::capabilities::record_now() == RecordNow::Secondary,
            crate::root::cast::is_remote(self.0),
        );
        use iptv_core::capabilities::FormFactor;
        let tablet = crate::wiring::device::reported_android_form()
            .map_or(idiom() == Idiom::Pad, |form| form == FormFactor::Tablet);
        let labelled = measures(true);
        if (crate::kit::scale::tv() || tablet)
            && labelled.row(&[PlayPause, LiveGames, More]) <= available
        {
            let row = order::arrange(&offered, &priority, labelled, available);
            if row.label_live_games {
                return row;
            }
        }
        order::arrange(&offered, &priority, measures(false), available)
    }

    fn seek_timeline(self, forward: bool) {
        if self.enabled(Control::Timeline) {
            let step = crate::playback::seek::steps().timebar;
            crate::playback::seek::step(self.0, if forward { step } else { -step });
            self.command(PlayBarCommand::Used);
        }
    }

    fn program(self) -> Option<(usize, iptv_core::guide::Program)> {
        crate::root::shared::guide_data(self.0);
        let schedule = crate::wiring::runtime_owner::schedule();
        if crate::root::player::playback(self.0) == Playback::Live
            && let Some(channel) = crate::playback::browse_playback::pending_channel(self.0)
        {
            return Some((
                channel,
                schedule.program_at(channel, crate::root::guide::focus_now(self.0)),
            ));
        }
        let channel = crate::root::player::playing(self.0).unwrap_or(0);
        let minute = match crate::root::player::playback(self.0) {
            Playback::Live => crate::root::guide::focus_now(self.0),
            Playback::CatchUp {
                window: Some(window),
                ..
            } => {
                let minute = crate::kit::clock::minute_of(&*schedule, window.start);
                let (epg, local) = iptv_guide::combined::epg_channel(&*schedule, channel)?;
                // Details accepts a guide cell. Never open the following listing.
                let at = iptv_core::guide::unix_of(&*schedule, minute).checked_add(59)?;
                if epg.archive_at(local, at) != Some(window) {
                    return None;
                }
                minute
            }
            Playback::CatchUp { start, .. } => start,
        };
        Some((channel, schedule.program_at(channel, minute)))
    }

    fn details(self) {
        // A game's details are its panel: where else it shows, the score,
        // and the channel's options to take back a Yes.
        if let Some(event) = untracked(|| crate::root::sports_watch::details_event(self.0))
            && crate::root::sports::open_game_panel(self.0, &event)
        {
            hide(self.0);
            return;
        }
        // If a replay's Sports panel is unavailable, ordinary programme
        // details could expose an unmasked provider title or channel.
        let program = untracked(|| {
            if crate::root::sports_watch::replay_protects_scores(self.0) {
                return None;
            }
            self.program()
        });
        let Some((channel, p)) = program else {
            crate::kit::toast::notify(crate::kit::i18n::tr("No information"));
            return;
        };
        crate::root::menu::open_description(
            self.0,
            Origin {
                channel,
                program_start: p.start,
            },
        );
    }
}

pub(crate) fn shows(owner: Owner) -> bool {
    crate::root::chrome::mode(owner) == ViewMode::Fullscreen
        && (idiom() == Idiom::Tv || !crate::root::chrome::keys_shown(owner))
        && shown(owner)
        && !crate::playback::multiview::is_open(owner)
        && available()
        && !crate::root::sports_watch::asking(owner)
        && (crate::kit::viewport::size().height.0 - safe_area().top.0 - safe_area().bottom.0
            >= 400.0
            || !(crate::root::chooser::is_any_open(owner)
                || crate::root::menu::is_description_open(owner)))
}

pub(crate) fn bind(owner: Owner) {
    let coord = PlayBarCoord(owner);
    if let Some(bar) = store(owner) {
        bar.bind_strip();
    }
    effect(move || {
        let away = crate::root::chrome::mode(owner) != ViewMode::Fullscreen
            || (idiom() != Idiom::Tv && crate::root::chrome::keys_shown(owner));
        if away && store(owner).is_some_and(PlayBarStore::shown_untracked) {
            hide(owner);
        }
    });
    effect(move || {
        let reader = crate::wiring::device::assistive();
        untracked(|| coord.command(PlayBarCommand::ScreenReader(reader)));
    });
    effect(move || {
        let idle = iptv_presentation::play_bar::HIDE_AFTER_MS
            .max(crate::wiring::device::recommended().controls_ms);
        untracked(|| coord.command(PlayBarCommand::SetIdleMs(idle)));
    });
    let popup = computed(move || {
        crate::root::chooser::is_any_open(owner)
            || crate::root::menu::is_description_open(owner)
            || crate::root::cast::picker_open(owner)
            || (crate::root::chrome::mode(owner) == ViewMode::Fullscreen
                && crate::root::cast::store(owner).is_some_and(|cast| cast.interrupted()))
    });
    effect(move || {
        let open = popup.get();
        untracked(|| coord.command(PlayBarCommand::Hold(open)));
    });
}

pub(crate) fn height(owner: Owner) -> f32 {
    if let Some(size) = store(owner).and_then(PlayBarStore::size) {
        return size.height.0;
    }
    estimated_height(PlayBarCoord(owner).show_timeline())
}

pub(crate) fn pointer_moved(owner: Owner) {
    if !pointer_available() {
        return;
    }
    PlayBarCoord(owner).show(PlayBarCommand::PointerMoved);
}

pub(crate) fn tapped(owner: Owner) {
    PlayBarCoord(owner).show(PlayBarCommand::Tapped);
}

pub(crate) fn remote(owner: Owner) {
    PlayBarCoord(owner).show(PlayBarCommand::Remote);
}

pub(crate) fn keep_until(owner: Owner, at: u64) {
    PlayBarCoord(owner).command(PlayBarCommand::KeepUntil(at));
}

pub(crate) fn release_hold(owner: Owner) {
    PlayBarCoord(owner).command(PlayBarCommand::ReleaseHold);
}

pub(crate) fn used(owner: Owner) {
    PlayBarCoord(owner).command(PlayBarCommand::Used);
}

pub(crate) fn hover(owner: Owner, over: bool) {
    PlayBarCoord(owner).command(PlayBarCommand::Hover(over));
}

pub(crate) fn captures(owner: Owner) -> bool {
    idiom() == Idiom::Tv && shows(owner)
}

pub(crate) fn overflow(owner: Owner, width: f32) -> Vec<Control> {
    PlayBarCoord(owner).layout_for_width(width).more
}

pub(crate) fn label(owner: Owner, c: Control) -> &'static str {
    match c {
        Control::Record if crate::root::recordings::recording_active(owner) => tr("Stop recording"),
        Control::Multiview if crate::playback::multiview::detour(owner) => tr("Back to multiview"),
        Control::PlayPause if PlayBarCoord(owner).play_again() => tr("Play again"),
        _ => control_label_tr(c),
    }
}

fn open_more(owner: Owner, controls: Vec<Control>, target_window: Option<WindowRef>) {
    let Some(chooser) = owner.run(WindowSet::lookup).chooser() else {
        return;
    };
    picker::open_more(
        chooser,
        controls,
        target_window,
        MoreHooks {
            overflow: Rc::new(move |width| overflow(owner, width)),
            label: Rc::new(move |control| label(owner, control)),
            activate: Rc::new(move |control, window| activate(owner, control, window)),
        },
    );
}

#[cfg(test)]
pub(crate) use more_tests::open_more_for_test;

pub(crate) fn open_live_games(owner: Owner) {
    log::info!("iptv recent strip: open from Live games");
    PlayBarCoord(owner).show(PlayBarCommand::OpenStrip);
}

pub(crate) fn activate(owner: Owner, control: Control, target_window: Option<WindowRef>) {
    let coord = PlayBarCoord(owner);
    coord.command(PlayBarCommand::Used);
    if !coord.visibility().shows(control) {
        return;
    }
    if !coord.enabled(control) {
        if coord.explains(control)
            && let Some(reason) =
                untracked(|| crate::playback::multiview::availability(owner)).reason()
        {
            crate::kit::toast::notify(crate::wiring::capabilities::reason(reason));
        }
        return;
    }
    log::info!("iptv play bar: {}", control_label(control));
    use crate::wiring::navigation::close_chooser;
    if matches!(
        control,
        Control::More
            | Control::Tracks
            | Control::Details
            | Control::Picture
            | Control::Channels
            | Control::Pip
            | Control::Multiview
            | Control::Guide
            | Control::LiveGames
            | Control::Search
            | Control::Volume
    ) {
        if crate::root::menu::is_description_open_untracked(owner) {
            crate::wiring::navigation::close_menu(owner);
            if control == Control::Details {
                return;
            }
        }
        if let Some(kind) = crate::root::chooser::open_kind_untracked(owner) {
            close_chooser(owner);
            if matches!(control, Control::More | Control::Picture | Control::Tracks)
                && crate::playback::picker::is_for(control, Some(kind))
            {
                return;
            }
        }
    }
    match control {
        Control::Mute => crate::root::media::toggle_mute(owner),
        Control::More => open_more(
            owner,
            coord
                .layout()
                .more
                .into_iter()
                .filter(|c| coord.shown_control(*c))
                .collect(),
            target_window,
        ),
        Control::Listen => crate::wiring::listen::listen(owner),
        Control::PreviousChannel => crate::root::panels::touch_zap_zap(
            owner,
            iptv_presentation::touch_zap::Direction::Previous,
        ),
        Control::NextChannel => {
            crate::root::panels::touch_zap_zap(owner, iptv_presentation::touch_zap::Direction::Next)
        }
        Control::Rewind | Control::Forward => {
            let steps = crate::playback::seek::steps();
            crate::playback::seek::step(
                owner,
                if control == Control::Forward {
                    steps.forward
                } else {
                    -steps.rewind
                },
            );
        }
        Control::PlayPause => crate::playback::player::toggle_pause(owner),
        Control::Record => crate::root::recordings::toggle_current(owner),
        Control::Favorite => {
            if let Some(ch) = crate::root::player::playing_untracked(owner) {
                crate::guide::favorites::toggle(owner, ch);
            }
        }
        Control::Tracks | Control::Volume | Control::Picture => {
            if let Some(picker) = WindowSet::picker(owner) {
                picker.open(control);
            }
        }
        Control::Details => coord.details(),
        Control::Channels => {
            crate::root::channels_list::open(owner, ListMode::Overlay);
            hide(owner);
        }
        Control::Multiview => {
            hide(owner);
            crate::playback::multiview::open(owner);
        }
        Control::Cast => crate::root::cast::open(owner),
        Control::AirPlay => {
            if crate::wiring::runtime_owner::runtime()
                .native_cast_view()
                .is_none()
            {
                crate::root::cast::select_airplay(owner);
            } else {
                crate::root::cast::bump_airplay_menu(owner);
            }
        }
        Control::Pip => {
            hide(owner);
            crate::playback::pip::enter(owner);
        }
        Control::NewWindow => crate::playback::player_windows::open_window(owner),
        Control::Guide => crate::playback::player_keys::press_quick(owner, QuickAction::Guide),
        // The strip, with its live games first, in the bar's place.
        Control::LiveGames => open_live_games(owner),
        Control::Search => crate::root::search::open(owner),
        Control::Fullscreen => {
            let Some(window) = target_window else {
                return;
            };
            let full = window
                .state()
                .is_some_and(|s| s.mode == nsh_core::desktop::WindowMode::FullScreen);
            window.set_mode(if full {
                nsh_core::desktop::WindowMode::Normal
            } else {
                nsh_core::desktop::WindowMode::FullScreen
            });
        }
        Control::Timeline => {
            if crate::playback::seek::pending(owner) {
                crate::playback::seek::commit_now(owner);
            }
            coord.command(PlayBarCommand::FocusControl(Control::PlayPause));
        }
    }
    coord.command(PlayBarCommand::Used);
}

/// A remote key over the video. `bar_shown`: the bar showed when the key
/// came, before input turned to keys (on a desktop that hides a bar the
/// pointer revealed).
pub(crate) fn key(
    owner: Owner,
    key: RemoteKey,
    action: Action,
    repeat: bool,
    bar_shown: bool,
) -> bool {
    let coord = PlayBarCoord(owner);
    // The program's details, as the bar's Program details button opens
    // and closes them (#770): a key bound to them, or Info again over what
    // Info showed first (the info card alone) or over the bar, not the
    // strip in its place. Over video only: the keymap offers them in the
    // player's contexts.
    let strip = store(owner).is_some_and(PlayBarStore::strip_open_untracked);
    let info_again = action == Action::ShowInfo
        && !repeat
        && ((bar_shown && !strip) || coord.panels().info_by_key());
    if (action == Action::ShowDetails || info_again)
        && untracked(|| coord.enabled(Control::Details))
    {
        activate(owner, Control::Details, None);
        return true;
    }
    // Info over the strip: the info card takes its place, as Info's first
    // press over the video. The strip goes first, so Left, Right and OK no
    // longer act on it under the card (`player_keys` shows the card).
    if action == Action::ShowInfo && strip {
        hide(owner);
        return false;
    }
    // A TV's Long OK over live video: the recently watched strip in the
    // bar's place. Over the info card, a replay or video on demand it
    // falls through to the play bar (`player_keys`), as Hold OK was.
    // (Off a TV the keymap never resolves it.)
    if action == Action::ShowRecent
        && nsh_core::prelude::idiom() == nsh_core::platform::Idiom::Tv
        && !matches!(
            coord.panels().shown,
            iptv_presentation::panels::Shown::Info | iptv_presentation::panels::Shown::Card
        )
        && store(owner).is_some_and(PlayBarStore::strip_offered_untracked)
    {
        log::info!("iptv recent strip: open");
        coord.show(PlayBarCommand::OpenStrip);
        return true;
    }
    if !captures(owner) {
        return false;
    }
    let direction = match key {
        RemoteKey::Left => Some(Action::MoveLeft),
        RemoteKey::Right => Some(Action::MoveRight),
        RemoteKey::Up => Some(Action::MoveUp),
        RemoteKey::Down => Some(Action::MoveDown),
        _ => None,
    };
    let action = direction.unwrap_or(action);
    if repeat
        && matches!(
            action,
            Action::Select | Action::ShowPanels | Action::ShowControls
        )
    {
        coord.command(PlayBarCommand::Used);
        return true;
    }
    match action {
        Action::MoveLeft | Action::MoveRight if strip => {
            coord.command(PlayBarCommand::MoveStrip(if action == Action::MoveRight {
                1
            } else {
                -1
            }));
        }
        Action::MoveUp | Action::MoveDown if strip => coord.command(PlayBarCommand::Used),
        Action::Select | Action::ShowPanels if strip => {
            coord.command(PlayBarCommand::PickStrip(None));
        }
        Action::MoveLeft | Action::MoveRight => {
            let forward = action == Action::MoveRight;
            if coord.focused(Control::Timeline) && coord.enabled(Control::Timeline) {
                coord.seek_timeline(forward);
            } else {
                let enabled = coord
                    .layout()
                    .row
                    .into_iter()
                    .filter(|c| coord.shown_control(*c))
                    .collect::<Vec<_>>();
                coord.command(PlayBarCommand::MoveFocus {
                    delta: if forward { 1 } else { -1 },
                    enabled,
                });
            }
        }
        Action::MoveDown => {
            if coord.enabled(Control::Timeline) {
                coord.command(PlayBarCommand::FocusControl(Control::Timeline));
            } else {
                coord.command(PlayBarCommand::Used);
            }
        }
        Action::MoveUp => {
            coord.command(PlayBarCommand::FocusControl(Control::PlayPause));
        }
        Action::Select | Action::ShowPanels => {
            if let Some(control) = store(owner).and_then(PlayBarStore::focus_untracked) {
                activate(owner, control, None);
            }
        }
        Action::ShowControls if key == RemoteKey::Menu => hide(owner),
        Action::ShowControls => remote(owner),
        _ => return false,
    }
    true
}

#[cfg(test)]
mod more_tests {
    use super::*;

    pub(crate) fn open_more_for_test(owner: Owner, controls: Vec<Control>) {
        open_more(owner, controls, None);
    }
}

#[cfg(test)]
mod classification_tests {
    use std::cell::RefCell;

    use crate::stores::fakes::playback_controllers_tests::{sample_job, sample_vod};
    use nsh_core::element::{Runtime, create_root};

    use super::*;
    use crate::stores::player::PlayerCommand;

    #[test]
    fn show_timeline_tracks_replay_style_separately_from_native_seekability() {
        let rt = Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let ui = Owner::current();
            let (player, native) = crate::root::player::build_player_store();
            crate::stores::window::FixtureStores::default()
                .with(player)
                .provide();
            let coord = PlayBarCoord(ui);
            let catchup = Playback::CatchUp {
                start: 60,
                offset: 10,
                window: None,
            };

            let observed = Rc::new(RefCell::new(Vec::new()));
            let observed_in_computed = Rc::clone(&observed);
            let timeline_visible = computed(move || {
                let v = coord.show_timeline();
                observed_in_computed.borrow_mut().push(v);
                v
            });

            // 1. Live with channel: timeline hidden and seek controls disabled.
            player.command(PlayerCommand::SetPlaying(Some(1)));
            player.command(PlayerCommand::SetPlayback(Playback::Live));
            assert!(!timeline_visible.get());
            assert!(!coord.enabled(Control::Timeline));
            assert!(!coord.enabled(Control::Rewind));
            assert!(!coord.enabled(Control::Forward));

            // 2. No channel: timeline hidden and seek controls disabled.
            player.command(PlayerCommand::SetPlaying(None));
            assert!(!timeline_visible.get());
            assert!(!coord.enabled(Control::Timeline));

            // 3. Catch-up: timeline visible and seek controls enabled even without native publish.
            player.command(PlayerCommand::SetPlaying(Some(1)));
            player.command(PlayerCommand::SetPlayback(catchup));
            assert!(timeline_visible.get());
            assert!(coord.enabled(Control::Timeline));
            assert!(coord.enabled(Control::Rewind));
            assert!(coord.enabled(Control::Forward));

            // Back to Live.
            player.command(PlayerCommand::SetPlayback(Playback::Live));
            assert!(!timeline_visible.get());

            // 4. Recording before native seekability is published:
            // timeline MUST be visible, while seek controls stay disabled.
            player.command(PlayerCommand::SetPlaying(None));
            native.recorded.set(Some(sample_job("Generated recording")));
            assert!(
                timeline_visible.get(),
                "recording must show timeline even before native seekability is known"
            );
            assert!(
                !coord.enabled(Control::Timeline),
                "unseekable recording must keep timeline control disabled"
            );
            assert!(!coord.enabled(Control::Rewind));
            assert!(!coord.enabled(Control::Forward));

            // Even if timeline.seekable is true before native publication completes,
            // show_timeline stays true while native seekability keeps controls disabled.
            let stream = native.main();
            stream.timeline.update(|t| {
                let _ = t.observe(0, 5_000, Some(60_000), true);
            });
            assert!(timeline_visible.get());
            assert!(!coord.enabled(Control::Timeline));
            assert!(!coord.enabled(Control::Rewind));
            assert!(!coord.enabled(Control::Forward));

            // Clear recording back to Live.
            native.recorded.set(None);
            assert!(!timeline_visible.get());

            // 5. VOD before native publish: visible, disabled.
            native.vod.set(Some(sample_vod("Generated movie")));
            assert!(timeline_visible.get());
            assert!(!coord.enabled(Control::Timeline));

            // Clear VOD back to Live.
            native.vod.set(None);
            assert!(!timeline_visible.get());

            assert_eq!(
                *observed.borrow(),
                vec![false, true, false, true, false, true, false],
                "show_timeline must reactively track playback, recorded, and vod"
            );
        });
        owner.dispose();
    }
}
