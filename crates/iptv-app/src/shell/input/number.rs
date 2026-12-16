//! Numeric keys select current displayed numbers, retaining identity until commit.
use crate::kit::tune_ticket::{TuneGroup, TuneIntent};
use iptv_nav::Action;
use nsh_core::prelude::*;
use std::time::Duration;

fn entry_interrupted(ui: Owner) -> bool {
    crate::wiring::navigation::top_overlay(ui).is_some() || crate::playback::multiview::is_open(ui)
}

pub(super) fn bind(ui: nsh_core::prelude::Owner) {
    effect(move || {
        // A modal may open and close before the digit timer fires. Cancel on
        // opening so its keys can never resume an abandoned channel number.
        if entry_interrupted(ui) {
            crate::root::panels::take_channel_number(ui);
        }
    });
}

fn timeout() -> u64 {
    crate::wiring::settings::get()
        .duration_ms(
            iptv_settings::keys::DIGIT_TIMEOUT,
            &iptv_settings::Target::Global,
        )
        .max(0) as u64
}
fn resolve(owner: Owner, number: u32) -> Option<iptv_search::ChannelId> {
    let schedule = crate::wiring::runtime_owner::schedule();
    let list = crate::root::guide::list_rc_untracked(owner);
    let mut matching = (0..list.len())
        .filter_map(|row| list.channel(row))
        .filter(|&channel| {
            !schedule.channel_hidden(channel)
                && crate::guide::lists::number(owner, channel) == number
        });
    let channel = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    crate::wiring::runtime_owner::runtime().search_channel_identity(&*schedule, channel)
}
fn commit(ui: nsh_core::prelude::Owner, identity: Option<iptv_search::ChannelId>) {
    let Some(identity) = identity else {
        return;
    };
    let schedule = crate::wiring::runtime_owner::schedule();
    let Some(channel) =
        crate::wiring::runtime_owner::runtime().resolve_search_channel(&identity, &*schedule)
    else {
        return;
    };
    if schedule.channel_hidden(channel)
        || crate::root::guide::list_rc_untracked(ui)
            .row_of(channel)
            .is_none()
    {
        return;
    }
    let started = crate::root::live_tune::enter_after(
        ui,
        TuneIntent::Channel {
            channel,
            playback: crate::Playback::Live,
            group: TuneGroup::Current,
        },
        || {
            crate::guide::lists::show_channel(ui, channel);
            true
        },
    );
    if started {
        crate::root::panels::present_started(ui, crate::root::panels::Started::Watch);
    }
}
fn arm(ui: nsh_core::prelude::Owner) {
    let Some(surface) = crate::root::player::surface(ui) else {
        return;
    };
    let digits = crate::root::panels::channel_number_digits(ui);
    if !digits.is_empty() {
        crate::kit::toast::notify_on(surface, &digits);
    }
    let _task = set_timeout(Duration::from_millis(timeout()), move || {
        if entry_interrupted(ui) {
            crate::root::panels::take_channel_number(ui);
            return;
        }
        let target = crate::root::panels::expire_channel_number(ui);
        commit(ui, target);
    });
}
pub(super) fn apply(ui: nsh_core::prelude::Owner, action: Action) -> bool {
    // Every window takes channel numbers for its own player; the typed
    // digits show in its own notice line (`arm`).
    match action {
        Action::Digit(digit) => {
            crate::root::panels::push_digit(ui, digit, timeout(), |number| resolve(ui, number));
            arm(ui);
            true
        }
        Action::Select if crate::root::panels::channel_number_active(ui) => {
            let target = crate::root::panels::take_channel_number(ui);
            commit(ui, target);
            true
        }
        _ => {
            crate::root::panels::take_channel_number(ui);
            false
        }
    }
}
pub(super) fn backspace(ui: nsh_core::prelude::Owner) -> bool {
    if !crate::root::panels::channel_number_active(ui) {
        return false;
    }
    crate::root::panels::backspace_digit(ui, timeout(), |number| resolve(ui, number));
    arm(ui);
    true
}
