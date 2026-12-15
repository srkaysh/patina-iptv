//! Cross-feature root coordinator for recordings.

use std::rc::Rc;

use iptv_core::guide::Program;
use iptv_presentation::menu::{MenuItem, Origin};
use iptv_runtime::{Runtime, inspection::InspectionControl, sports::SportsOption};
use nsh_core::prelude::*;

use crate::stores::recordings::{RecordingsHooks, RecordingsStore};
use crate::stores::window::WindowSet;

fn store(owner: Owner) -> Option<RecordingsStore> {
    owner.run(WindowSet::lookup).main(|main| main.recordings)
}

pub(crate) fn library_offered(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.library_offered())
}

pub(crate) fn open(owner: Owner) {
    if let Some(s) = store(owner) {
        s.open();
    }
}

pub(crate) fn bind(owner: Owner) {
    if let Some(s) = store(owner) {
        s.bind();
    }
}

pub(crate) fn on_startup_recovered(owner: Owner) {
    if let Some(s) = store(owner) {
        s.on_startup_recovered();
    }
}

pub(crate) fn available(owner: Owner, channel: usize) -> bool {
    store(owner).is_some_and(|s| s.available(channel))
}

pub(crate) fn badge(owner: Owner, channel: usize, program: Program) -> &'static str {
    store(owner).map_or("", |s| s.badge(channel, program))
}

pub(crate) fn current(owner: Owner, target: Option<iptv_core::recording::AiringTarget>) {
    if let Some(s) = store(owner) {
        s.current(target);
    }
}

pub(crate) fn toggle_current(owner: Owner) {
    if let Some(s) = store(owner) {
        s.toggle_current();
    }
}

pub(crate) fn recording_active(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.recording_control().0)
}

pub(crate) fn details_can_record(owner: Owner, origin: Origin, now_minute: i32) -> bool {
    store(owner).is_some_and(|s| s.details_can_record(origin, now_minute))
}

pub(crate) fn record_details(owner: Owner, origin: Origin) {
    if let Some(s) = store(owner) {
        s.record_details(origin);
    }
}

/// Offers recording only for a verified program airing on the current guide.
pub(crate) fn sports_recordable(ui: Owner, choice: &SportsOption) -> bool {
    let owner = crate::wiring::runtime_owner::runtime();
    let at = crate::kit::clock::wall_unix();
    let Some((origin, now)) = sports_origin(&owner, choice, at) else {
        return false;
    };
    details_can_record(ui, origin, now)
}

/// Sends a verified game to the regular recorder and keeps its airing check
/// attached to the existing parental continuation.
pub(crate) fn record_sports(ui: Owner, choice: SportsOption) {
    let fullscreen_session = if crate::root::menu::is_sports_program_details(ui) {
        let Some(session) = crate::playback::player::main_session(ui) else {
            return;
        };
        Some(session)
    } else {
        None
    };
    let owner = crate::wiring::runtime_owner::runtime();
    let now = crate::kit::clock::wall_unix();
    let Some(target) = owner.sports_recording_target(&choice) else {
        crate::kit::toast::notify(crate::kit::i18n::tr("Channel unavailable"));
        return;
    };
    let request = owner.revalidate_sports(choice.clone(), now, InspectionControl::default());
    crate::wiring::tasks::spawn_in_app(async move {
        let Ok(admission) = request.await else {
            if ui.is_live() {
                ui.run(|| crate::kit::toast::notify(crate::kit::i18n::tr("Channel unavailable")));
            }
            return;
        };
        let valid_origin = move || {
            if !ui.is_live() {
                return None;
            }
            // The action closes Program details immediately. The intent
            // belongs to the session that opened them, including during PIN entry.
            let still_here = ui.run(|| match fullscreen_session {
                Some(session) => {
                    crate::root::chrome::mode_untracked(ui) == crate::ViewMode::Fullscreen
                        && crate::root::sports::store(ui).is_some()
                        && crate::playback::player::main_session(ui) == Some(session)
                }
                None => crate::root::sports::visible(ui),
            });
            if !still_here {
                return None;
            }
            let now = crate::kit::clock::wall_unix();
            let (origin, minute) = sports_origin(&owner, &choice, now)?;
            (owner.sports_live_row(&admission, now).ok() == Some(origin.channel)
                && details_can_record(ui, origin, minute))
            .then_some(origin)
        };
        if let Some(origin) = valid_origin()
            && let Some(store) = store(ui)
        {
            ui.run(|| {
                store.record_airing(target, Rc::new(move || valid_origin() == Some(origin)));
            });
        } else {
            // Synchronize a negative assertion only after the approved intent was declined.
            #[cfg(feature = "test-support")]
            if let Some(session) = fullscreen_session
                && ui.is_live()
                && ui.run(|| {
                    crate::root::chrome::mode_untracked(ui) == crate::ViewMode::Fullscreen
                        && crate::root::sports::store(ui).is_some()
                        && crate::playback::player::main_session(ui).is_some_and(|s| s != session)
                })
            {
                iptv_runtime::boundary_delay::wait_for_hold("sports_recording", "session_changed")
                    .await;
            }
        }
    });
}

fn sports_origin(owner: &Runtime, choice: &SportsOption, now: i64) -> Option<(Origin, i32)> {
    let option = &choice.option;
    if !option.confirms_live(&option.event, now) {
        return None;
    }
    let channel = owner.sports_option_current_row(choice)?;
    let schedule = owner.schedule();
    let minute = crate::kit::clock::minute_at(&*schedule, now);
    let program = schedule.program_at(channel, minute);
    // Guide cells round down to the minute. The recording target and
    // Sports admission independently retain the exact airing in seconds.
    let start = iptv_core::guide::unix_of(&*schedule, program.start);
    (start..start + 60)
        .contains(&option.airing.start())
        .then_some((
            Origin {
                channel,
                program_start: program.start,
            },
            minute,
        ))
}

pub(crate) fn record_origin(owner: Owner, origin: Origin) {
    if let Some(s) = store(owner) {
        s.record_origin(origin);
    }
}

pub(crate) fn remember(owner: Owner, origin: Origin) {
    if let Some(s) = store(owner) {
        s.remember(origin);
    }
}

pub(crate) fn channel_menu_action(owner: Owner, origin: Origin) -> Option<MenuItem> {
    store(owner)?.channel_menu_action(origin)
}

pub(crate) fn perform_channel_action(owner: Owner, origin: Origin, item: MenuItem) -> bool {
    store(owner).is_some_and(|s| s.perform_channel_action(origin, item))
}

pub(crate) fn is_busy_or_starting(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.recording_control().1)
}

pub(crate) fn invalidate_context(owner: Owner, shifted: impl Fn(usize) -> bool) {
    if let Some(s) = store(owner) {
        s.invalidate_context(shifted);
    }
}

pub(crate) fn subscribe(owner: Owner) {
    if let Some(s) = store(owner) {
        s.read_screen(|_| ());
    }
}

pub(crate) fn hooks(ui: Owner, player: crate::playback::player::Player) -> RecordingsHooks {
    RecordingsHooks {
        request_parental: Rc::new(move |target, current, done| {
            crate::wiring::navigation::request_if(ui, target, current, done);
        }),
        playing_recorded: Rc::new(move || {
            player.recorded.with(|r| {
                r.as_ref()
                    .map(|(job, _)| (job.id, job.request.title.clone()))
            })
        }),
        playing_live_channel: Rc::new(move || {
            if crate::root::player::surface(ui) != Some(0)
                || crate::root::player::playback(ui) != crate::Playback::Live
            {
                return None;
            }
            crate::root::player::playing(ui)
        }),
        checkpoint_before_playback: Rc::new(move || {
            if !ui.is_live() || crate::root::cast::refuse_local_playback(ui) {
                return false;
            }
            crate::playback::on_demand::flush(
                ui,
                player,
                crate::playback::on_demand::Flush::Checkpoint,
            );
            true
        }),
        play_recording: Rc::new(move |job, source, resume_ms| {
            if ui.is_live() {
                crate::playback::player::play_recording(ui, job, source, resume_ms);
            }
        }),
        stop_playback: Rc::new(move || {
            crate::playback::player_keys::stop_playback(ui);
        }),
        return_to_player: Rc::new(move || {
            crate::root::chrome::apply(
                ui,
                crate::root::chrome::ChromeCommand::ApplyMode(
                    crate::kit::mode::Action::EnterFullscreen,
                ),
            );
            crate::root::play_bar::tapped(ui);
        }),
        now_minute: Rc::new(crate::guide::clock::now_minute),
        close_description: Rc::new(move || {
            crate::root::menu::close_description(ui);
        }),
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod sports_lookup;
