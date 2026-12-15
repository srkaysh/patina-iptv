//! Root coordinator for [`ChromeStore`].

use std::rc::Rc;

use nsh_core::prelude::*;

use crate::kit::facts::{InputFacts, Kit, SettingsFacts, ThemeFacts};
use crate::kit::overlay::Overlay;
use crate::kit::ui_kit;
use crate::shell::{desktop, startup_view};
pub(crate) use crate::stores::chrome::{ChromeCommand, ChromeHooks, ChromeStore};
use crate::stores::window::WindowSet;
use crate::theme::Theme;
#[cfg(feature = "test-support")]
use crate::wiring::performance_probe;
use crate::{Input, Stats, ViewMode};

pub(crate) fn build_chrome_store(owner: Owner, settings: SettingsFacts) -> ChromeStore {
    let hooks = ChromeHooks {
        quit_confirm_choose: Rc::new(move |choice| desktop::quit_confirm::choose(owner, choice)),
        recovery_activate: Rc::new(move |action| startup_view::activate_action(owner, action)),
        recovery_cancel_fresh: Rc::new(move || startup_view::cancel_fresh(owner)),
        recovery_confirm_fresh: Rc::new(move || startup_view::confirm_fresh(owner)),
        recovery_covered: Rc::new(move || {
            Overlay::StoreStartupFailure.accessibility_covered(owner)
        }),
    };
    ChromeStore::new(settings, hooks)
}

fn store(owner: Owner) -> Option<ChromeStore> {
    owner.run(WindowSet::lookup).chrome()
}

pub(crate) fn kit(owner: Owner) -> Kit {
    let theme = crate::root::shared::theme_facts(owner)
        .unwrap_or_else(|| ThemeFacts::new(signal(Theme::default())));
    let input = store(owner)
        .map(|s| s.input_facts())
        .unwrap_or_else(|| InputFacts::new(signal(Input::Keys)));
    Kit::new(theme, input)
}

pub(crate) fn input(owner: Owner) -> Input {
    store(owner).map_or(Input::Keys, |s| s.input())
}

pub(crate) fn input_untracked(owner: Owner) -> Input {
    store(owner).map_or(Input::Keys, |s| s.input_untracked())
}

pub(crate) fn keys_shown(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.keys_shown())
}

pub(crate) fn back_controls(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.back_controls())
}

pub(crate) fn mode(owner: Owner) -> ViewMode {
    store(owner).map_or(ViewMode::Guide, |s| s.mode())
}

pub(crate) fn mode_untracked(owner: Owner) -> ViewMode {
    untracked(|| mode(owner))
}

pub(crate) fn stats(owner: Owner) -> Stats {
    store(owner).map(|s| s.stats()).unwrap_or_default()
}

pub(crate) fn is_alive(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.is_alive())
}

#[cfg(feature = "test-support")]
pub(crate) fn performance_untracked(owner: Owner) -> Option<performance_probe::Probe> {
    store(owner).and_then(|s| s.performance_untracked())
}

#[cfg(feature = "test-support")]
pub(crate) fn record_performance_render(owner: Owner, token: u64) -> bool {
    store(owner).is_some_and(|s| s.record_performance_render(token))
}

pub(crate) fn quit_confirm(owner: Owner) -> Option<desktop::quit_confirm::Choice> {
    store(owner).and_then(|s| s.quit_confirm())
}

pub(crate) fn quit_confirm_untracked(owner: Owner) -> Option<desktop::quit_confirm::Choice> {
    store(owner).and_then(|s| s.quit_confirm_untracked())
}

pub(crate) fn store_startup_failure(owner: Owner) -> Option<startup_view::StoreFailure> {
    store(owner).and_then(|s| s.store_startup_failure())
}

pub(crate) fn store_startup_failure_untracked(owner: Owner) -> Option<startup_view::StoreFailure> {
    store(owner).and_then(|s| s.store_startup_failure_untracked())
}

pub(crate) fn has_store_startup_failure(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.has_store_startup_failure())
}

pub(crate) fn store_failure_scroll(owner: Owner) -> ui_kit::FocusScroll {
    store(owner)
        .map(|s| s.store_failure_scroll())
        .unwrap_or_else(ui_kit::FocusScroll::new)
}

pub(crate) fn back_guard_armed(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.back_guard_armed())
}

pub(crate) fn back_guard_armed_reactive(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.back_guard_armed_reactive())
}

pub(crate) fn expire_back_guard(owner: Owner, now_ms: u64) -> bool {
    store(owner).is_some_and(|s| s.expire_back_guard(now_ms))
}

pub(crate) fn take_back_guard(owner: Owner, now_ms: u64) -> bool {
    store(owner).is_some_and(|s| s.take_back_guard(now_ms))
}

pub(crate) fn exit_deadline(owner: Owner) -> Option<u64> {
    store(owner).and_then(|s| s.exit_deadline())
}

pub(crate) fn exit_deadline_untracked(owner: Owner) -> Option<u64> {
    store(owner).and_then(|s| s.exit_deadline_untracked())
}

pub(crate) fn apply(owner: Owner, cmd: ChromeCommand) {
    if let Some(store) = store(owner) {
        store.apply(cmd);
    }
}

/// A foreground UI surface color: clear in guide/full-screen modes, tinted
/// in overlay mode according to `appearance.ui_transparency`.
pub(crate) fn surface(owner: Owner, rgb_hex: u32) -> Rgba {
    let alpha = match mode(owner) {
        ViewMode::Overlay => {
            crate::theme::overlay_alpha(&crate::wiring::settings_wiring::read(owner))
        }
        ViewMode::Guide | ViewMode::Fullscreen => 0x00,
    };
    crate::tint(rgb_hex, alpha)
}

/// A touch or click on any control: clears the exit deadline, runs window-level
/// touch side effects (cancelling pending external handoff outside PIN entry,
/// clearing pending zap, noting browse activity, and claiming the focused row),
/// and then updates input mode from `last_press`.
pub(crate) fn touched(owner: Owner) {
    apply(owner, ChromeCommand::SetExitDeadline(None));
    let parental = crate::wiring::navigation::top_overlay(owner) == Some(Overlay::Parental);
    if !parental {
        crate::playback::external_player::cancel_pending(owner);
    }
    crate::root::player::command(owner, crate::root::player::PlayerCommand::CancelPendingZap);
    crate::playback::browse_playback::activity(owner);
    // A PIN entered over the guide picks no row of it.
    if !parental {
        crate::root::guide::command(owner, crate::root::guide::GuideCommand::ClaimRow);
    }
    apply(owner, ChromeCommand::ApplyLastPress);
}
