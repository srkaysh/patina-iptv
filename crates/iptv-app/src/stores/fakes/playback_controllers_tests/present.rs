//! Pins for `root::panels::present_started`: what the viewer sees right
//! after a playback starts (mode, and banner or card), per way it started.

use iptv_presentation::panels::Shown;
use iptv_settings::Value;
use iptv_settings::keys::INFO_ON_SWITCH;

use super::{FixtureStores, with_fixture};
use crate::root::panels::{Started, present_started};
use crate::root::{self, chrome::ChromeCommand, player::PlayerCommand};
use crate::{Playback, ViewMode};

fn playing(fx: &FixtureStores, playback: Playback) {
    root::player::command(fx.owner, PlayerCommand::SetPlayback(playback));
    root::player::command(fx.owner, PlayerCommand::SetPlaying(Some(0)));
}

fn full_screen(fx: &FixtureStores) {
    root::chrome::apply(
        fx.owner,
        ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
    );
    assert_eq!(root::chrome::mode_untracked(fx.owner), ViewMode::Fullscreen);
}

fn info_on_switch(fx: &FixtureStores, on: bool) {
    fx.runtime
        .set_setting(INFO_ON_SWITCH.as_str(), Value::Bool(on))
        .expect("info on switch saved");
    assert_eq!(fx.runtime.setting_flag(INFO_ON_SWITCH), on);
}

const REPLAY: Playback = Playback::CatchUp {
    start: 1_000,
    offset: 0,
    window: None,
};

#[test]
fn watch_enters_full_screen_and_shows_the_live_banner() {
    with_fixture(|fx| {
        let ui = fx.owner;
        playing(&fx, Playback::Live);
        assert_ne!(root::chrome::mode_untracked(ui), ViewMode::Fullscreen);
        assert_eq!(root::panels::shown(ui), Shown::Hidden);

        present_started(ui, Started::Watch);

        assert_eq!(root::chrome::mode_untracked(ui), ViewMode::Fullscreen);
        assert_eq!(root::panels::shown(ui), Shown::Banner);
    });
}

#[test]
fn watch_shows_a_replays_card_instead_of_the_banner() {
    with_fixture(|fx| {
        let ui = fx.owner;
        playing(&fx, REPLAY);

        present_started(ui, Started::Watch);

        assert_eq!(root::chrome::mode_untracked(ui), ViewMode::Fullscreen);
        assert_eq!(root::panels::shown(ui), Shown::Info);
    });
}

#[test]
fn in_place_shows_the_banner_only_over_full_screen_video() {
    with_fixture(|fx| {
        let ui = fx.owner;
        playing(&fx, Playback::Live);
        let before = root::chrome::mode_untracked(ui);
        assert_ne!(before, ViewMode::Fullscreen);

        present_started(ui, Started::InPlace);
        assert_eq!(root::chrome::mode_untracked(ui), before, "no full screen");
        assert_eq!(root::panels::shown(ui), Shown::Hidden);

        full_screen(&fx);
        present_started(ui, Started::InPlace);
        assert_eq!(root::panels::shown(ui), Shown::Banner);
    });
}

#[test]
fn switch_follows_info_on_switch_or_a_touch_without_the_play_bar() {
    with_fixture(|fx| {
        let ui = fx.owner;
        playing(&fx, Playback::Live);

        // Outside full screen nothing shows, even with the setting on.
        info_on_switch(&fx, true);
        let before = root::chrome::mode_untracked(ui);
        present_started(ui, Started::Switch { touched: true });
        assert_eq!(root::chrome::mode_untracked(ui), before, "no full screen");
        assert_eq!(root::panels::shown(ui), Shown::Hidden);

        full_screen(&fx);
        info_on_switch(&fx, false);
        present_started(ui, Started::Switch { touched: false });
        assert_eq!(root::panels::shown(ui), Shown::Hidden, "setting off");

        assert!(!root::play_bar::shows(ui));
        present_started(ui, Started::Switch { touched: true });
        assert_eq!(root::panels::shown(ui), Shown::Banner, "touched");

        root::panels::command(ui, root::panels::PanelCommand::Hide);
        info_on_switch(&fx, true);
        present_started(ui, Started::Switch { touched: false });
        assert_eq!(root::panels::shown(ui), Shown::Banner, "setting on");
    });
}
