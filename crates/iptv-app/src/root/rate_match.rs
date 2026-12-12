//! Root wiring for [`RateMatchStore`].

use iptv_player_mpv::{Connection, DisplayHdr, MatchPreference, ModeState};
use iptv_presentation::rate_match::{
    Ack, Answer, Display, Hdr, Mode, NOTICE_MS, Pacing, Preference, Scene, Source, TRIAL_MS,
};
use iptv_presentation::settings::screen::Offer;
use iptv_settings::{Target, keys};
use nsh_core::platform::Lifecycle;
use nsh_core::prelude::*;
use nsh_core::time::Instant;

use crate::kit::overlay::Overlay;
use crate::shell::ports::rate_match::LiveRateMatchPort;
use crate::stores::rate_match::RateMatchStore;
use crate::stores::window::WindowSet;
use crate::{Playback, ViewMode};

fn store(owner: Owner) -> Option<RateMatchStore> {
    owner.run(WindowSet::lookup).main(|main| main.rate_match)
}

fn enabled(owner: Owner) -> bool {
    let on = crate::wiring::settings_wiring::read(owner).bool(keys::AFR, &Target::Global);
    on && crate::wiring::settings_offer::offer(crate::wiring::device::current(), keys::AFR.as_str())
        != Offer::Hidden
}

fn display(display: &iptv_player_mpv::Display) -> Display {
    let mode = |m: &iptv_player_mpv::DisplayMode| Mode {
        id: m.id,
        width: m.width,
        height: m.height,
        hz: m.hz,
        hdr: m.hdr.as_ref().map(|types| {
            types
                .iter()
                .map(|t| match t {
                    DisplayHdr::DolbyVision => Hdr::DolbyVision,
                    DisplayHdr::Hdr10 => Hdr::Hdr10,
                    DisplayHdr::Hlg => Hdr::Hlg,
                    DisplayHdr::Hdr10Plus => Hdr::Hdr10Plus,
                })
                .collect()
        }),
    };
    Display {
        identity: display.identity.clone(),
        connection: match display.connection {
            Connection::Direct => iptv_presentation::rate_match::Connection::Direct,
            Connection::Indirect => iptv_presentation::rate_match::Connection::Indirect,
            Connection::Unknown => iptv_presentation::rate_match::Connection::Unknown,
        },
        active: mode(&display.active),
        modes: display.modes.iter().map(mode).collect(),
        preference: match display.preference {
            MatchPreference::Never => Preference::Never,
            MatchPreference::Seamless => Preference::Seamless,
            MatchPreference::Always => Preference::Always,
            MatchPreference::Unknown => Preference::Unknown,
            MatchPreference::Unsupported => Preference::Unsupported,
        },
    }
}

fn source(owner: Owner) -> Option<Source> {
    let player = crate::root::player::try_player(owner)?;
    let stream = player.main();
    if stream.source.with(Option::is_none) {
        return None;
    }
    let live = stream.live.get()
        && crate::root::player::playback(owner) == Playback::Live
        && player.recorded.with(Option::is_none)
        && player.vod.with(Option::is_none);
    let token = stream.token.get();
    Some(Source {
        token,
        channel: stream.key.get().unwrap_or_else(|| format!("#{token}")),
        live,
        height: stream
            .size
            .get()
            .map(|(_, height)| height)
            .filter(|h| *h > 0),
    })
}

fn stretched(at_least: u64) -> u64 {
    let recommended = crate::wiring::device::recommended();
    at_least
        .max(recommended.controls_ms)
        .max(recommended.text_ms)
}

/// Creates the main window's [`RateMatchStore`].
pub(crate) fn build_rate_match_store(owner: Owner, epoch: Instant) -> RateMatchStore {
    owner.run(|| RateMatchStore::new(LiveRateMatchPort::new(crate::wiring::data::data_dir, epoch)))
}

/// Binds reactive display, source, scene, and mode-report feeds to [`RateMatchStore`].
pub(crate) fn bind(ui: nsh_core::prelude::Owner, store: RateMatchStore) {
    effect(move || {
        store.set_timeouts(stretched(TRIAL_MS), stretched(NOTICE_MS));
    });
    effect(move || {
        let on = enabled(ui);
        untracked(|| store.set_enabled(on));
    });
    effect(move || {
        let facts = crate::wiring::device::display().map(|d| display(&d));
        untracked(|| store.set_display(facts));
    });
    effect(move || {
        let source = source(ui);
        untracked(|| store.set_source(source));
    });
    effect(move || {
        let mode = crate::root::chrome::mode(ui);
        let top = crate::wiring::navigation::top_overlay(ui);
        let panels = matches!(
            crate::root::panels::shown(ui),
            iptv_presentation::panels::Shown::Card | iptv_presentation::panels::Shown::Controls
        );
        let scene = Scene {
            full_screen: mode != ViewMode::Guide && !crate::playback::pip::fills_app(ui),
            multiview: crate::playback::multiview::session(ui),
            focused_overlay: mode == ViewMode::Overlay
                || top.is_some_and(|o| o != Overlay::KeepPictureMode)
                || panels
                || crate::root::play_bar::shows(ui)
                || crate::root::chrome::exit_deadline(ui).is_some(),
            foreground: lifecycle() != Lifecycle::Background,
        };
        untracked(|| store.set_scene(scene));
    });
    effect(move || {
        let Some(report) = crate::wiring::device::mode_report() else {
            return;
        };
        let ack = match report.state {
            ModeState::Applied => Ack::Applied,
            ModeState::Pending => Ack::Pending,
            ModeState::Rejected => Ack::Rejected,
        };
        untracked(|| store.acknowledged(report.request, ack, report.active));
    });
}

pub(crate) fn pacing(owner: Owner, window: &iptv_player_mpv::Pacing) {
    let Some(s) = store(owner) else {
        return;
    };
    let pacing = Pacing {
        token: window.token,
        measured: window.measured,
        hdr: match window.hdr {
            iptv_player_mpv::Hdr::Sdr => Hdr::Sdr,
            iptv_player_mpv::Hdr::Hdr10 => Hdr::Hdr10,
            iptv_player_mpv::Hdr::Hlg => Hdr::Hlg,
            iptv_player_mpv::Hdr::DolbyVision => Hdr::DolbyVision,
            iptv_player_mpv::Hdr::Unknown => Hdr::Unknown,
        },
        speed: window.speed,
        clean: window.clean,
        rendered: window.rendered,
        presented: window.presented,
        uneven_share: window.uneven_share,
    };
    s.pacing(pacing);
}

pub(crate) fn back(owner: Owner) -> bool {
    store(owner).is_some_and(RateMatchStore::back)
}

pub(crate) fn prompt_open(owner: Owner) -> bool {
    store(owner).is_some_and(RateMatchStore::prompt_open)
}

pub(crate) fn key(owner: Owner, action: iptv_nav::Action) {
    if let Some(s) = store(owner) {
        s.key(action);
    }
}

pub(crate) fn back_from_prompt(owner: Owner) {
    if let Some(s) = store(owner) {
        s.answer_current(Answer::Revert);
    }
}
