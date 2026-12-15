//! The shell's single application-event entry point.

pub(crate) mod sports_reminders;
use crate::playback::player::TuneGroup;
use iptv_core::guide::Schedule;
use iptv_runtime::{RuntimeEvent, ScheduleCause};
use nsh_core::prelude::batch;
use std::rc::Rc;

/// Applies the event and reports whether it presents an initial screen.
pub(crate) fn apply(ui: nsh_core::prelude::Owner, event: RuntimeEvent) -> bool {
    let presents_screen = matches!(
        event,
        RuntimeEvent::SchedulePresented(_)
            | RuntimeEvent::FirstRun
            | RuntimeEvent::OpenPlaylists
            | RuntimeEvent::StoreStartupFailed { .. }
    );
    match event {
        RuntimeEvent::ResumeChannel {
            channel,
            group,
            name,
        } => {
            if let Some(player) = crate::root::player::try_player(ui)
                && crate::playback::player::resume::may_start(ui, player)
                && player.request_resume()
            {
                crate::root::live_tune::admitted(
                    ui,
                    player,
                    channel,
                    name,
                    move |channel, name| {
                        if !player.resume_pending() {
                            return;
                        }
                        crate::playback::player::play(
                            ui,
                            channel,
                            crate::Playback::Live,
                            TuneGroup::Saved(group.clone()),
                        );
                        if crate::root::player::playing_untracked(ui) == Some(channel) {
                            player.set_startup_channel(name);
                            crate::guide::lists::resumed(ui, channel, group.as_deref());
                            crate::root::chrome::apply(
                                ui,
                                crate::root::chrome::ChromeCommand::ApplyMode(
                                    crate::kit::mode::Action::EnterFullscreen,
                                ),
                            );
                            crate::root::panels::show_playing(ui);
                        }
                    },
                );
            }
        }
        RuntimeEvent::SchedulePresented(steps) => {
            crate::kit::startup::shown(&steps);
            crate::playback::player::resume::adopt(ui);
        }
        RuntimeEvent::CatalogChanged => {
            crate::root::shared::apply(ui, crate::root::shared::SharedCommand::BumpDataVersion);
            crate::wiring::tasks::spawn_in_app(async move {
                let _ = crate::wiring::runtime_owner::runtime()
                    .parental_refresh()
                    .await;
                crate::root::live_tune::enforce(ui);
            });
        }
        RuntimeEvent::EarlyResume {
            source,
            combined,
            done,
        } => crate::wiring::tasks::spawn_in_app(async move {
            let started = crate::playback::player::resume::early(ui, &source, combined).await;
            let _ = done.send(started);
        }),
        RuntimeEvent::Message(message) => crate::kit::toast::notify(&message),
        RuntimeEvent::SettingsSaveFailed(failure) => {
            crate::root::settings_screen::save_failed(failure)
        }
        RuntimeEvent::BackupProgress(phase) => {
            log::debug!("iptv backup: {phase:?}");
            crate::root::shared::apply(ui, crate::root::shared::SharedCommand::BumpSettings);
        }
        RuntimeEvent::FavoritesChanged {
            channels,
            has_vod,
            any_vod,
        } => {
            crate::root::shared::apply(
                ui,
                crate::root::shared::SharedCommand::SetFavorites(channels),
            );
            crate::root::shared::apply(
                ui,
                crate::root::shared::SharedCommand::SetVod { has_vod, any_vod },
            );
            crate::guide::lists::favorites_changed(ui);
            crate::root::shared::apply(ui, crate::root::shared::SharedCommand::BumpListVersion);
        }
        RuntimeEvent::FavoriteOrderChanged => {
            crate::guide::lists::favorites_changed(ui);
            crate::root::shared::apply(ui, crate::root::shared::SharedCommand::BumpListVersion);
        }
        RuntimeEvent::RefreshProgress(source, activity) => {
            let trim_heap = should_trim_heap_after_refresh(activity.as_ref());
            crate::root::shared::apply(
                ui,
                crate::root::shared::SharedCommand::SetLibraryActivity(source, activity),
            );
            if trim_heap {
                crate::host::trim_unused_heap();
            }
        }
        RuntimeEvent::BrowsingAll(all) => {
            crate::root::shared::apply(ui, crate::root::shared::SharedCommand::SetLibraryAll(all))
        }
        RuntimeEvent::ShownSource(source) => crate::root::shared::apply(
            ui,
            crate::root::shared::SharedCommand::SetLibraryShown(source),
        ),
        RuntimeEvent::ScheduleChanged {
            previous,
            current,
            cause,
        } => schedule_changed(ui, previous, current, cause),
        RuntimeEvent::SourceReady(resume) => crate::playback::player::source_ready(ui, resume),
        RuntimeEvent::SourceChanged => crate::playback::player::source_changed(ui),
        RuntimeEvent::AccountStreams(limit) => {
            crate::playback::multiview::set_account_streams(limit);
            crate::root::shared::apply(
                ui,
                crate::root::shared::SharedCommand::SetAccountStreams(limit),
            );
        }
        RuntimeEvent::ForgetSource(source) => crate::playback::player::forget_source(ui, source),
        RuntimeEvent::OpenPlaylists => crate::root::playlists::open(ui),
        RuntimeEvent::ClosePlaylists => crate::root::playlists::close(ui),
        RuntimeEvent::FirstRun => crate::root::wizard::open_first_run(ui),
        RuntimeEvent::StoreStartupRecovered => crate::wiring::tasks::spawn_in_app(async move {
            crate::root::recordings::on_startup_recovered(ui);
            // A failed initial read left recent searches unloaded. Reload
            // before unblocking input so a new search cannot overwrite them.
            crate::root::search::refresh_saved_history(ui).await;
            crate::root::chrome::apply(
                ui,
                crate::root::chrome::ChromeCommand::SetStoreStartupFailure(None),
            );
        }),
        RuntimeEvent::StoreStartupFailed { path, error } => {
            crate::shell::startup_view::store_failed(ui, path, error)
        }
        RuntimeEvent::Notify(message) => crate::kit::toast::notify(crate::kit::i18n::tr(message)),
        RuntimeEvent::GuideChanged => {
            crate::root::shared::apply(ui, crate::root::shared::SharedCommand::BumpGuidePages)
        }
        RuntimeEvent::LibraryChanged => {
            crate::root::shared::apply(ui, crate::root::shared::SharedCommand::BumpLibraryVersion);
            crate::playback::external_player::enforce(ui);
        }
        RuntimeEvent::SettingsChanged => {
            crate::root::shared::apply(ui, crate::root::shared::SharedCommand::BumpSettings)
        }
        RuntimeEvent::SyncUpdated(_) => {}
        RuntimeEvent::SportsReminderDue(alarm) => sports_reminders::due(ui, alarm),
        RuntimeEvent::SportsRemindersUnscheduled(reminders) => {
            sports_reminders::unscheduled(ui, reminders)
        }
        RuntimeEvent::SportsReminderKickoff(kickoff) => sports_reminders::kickoff(ui, *kickoff),
    }
    presents_screen
}

fn schedule_changed(
    ui: nsh_core::prelude::Owner,
    previous: Rc<dyn Schedule>,
    current: Rc<dyn Schedule>,
    cause: ScheduleCause,
) {
    let catalog_changed = matches!(cause, ScheduleCause::Catalog { .. });
    // Effects such as preview autoplay must see the new schedule together
    // with the list and focus built from it.
    batch(|| {
        let kept = crate::guide::lists::keep_in(ui, previous.clone());
        crate::playback::player::stop_archive_after_clock_edit(ui, &*previous, &*current);
        crate::root::menu::invalidate_shifted_context(ui, previous.clone(), current.clone());
        crate::root::recordings::invalidate_context(ui, |channel| {
            previous
                .channel_key(channel)
                .and_then(|key| current.find_channel(&key))
                .is_some_and(|next| {
                    crate::playback::player::guide_offset(&*previous, channel)
                        != crate::playback::player::guide_offset(&*current, next)
                })
        });
        if let ScheduleCause::Catalog { has_vod, any_vod } = cause {
            crate::guide::clock::mark_shown();
            if !crate::root::shared::library_catalog_shown_untracked(ui) {
                crate::root::shared::apply(
                    ui,
                    crate::root::shared::SharedCommand::SetLibraryCatalogShown(true),
                );
            }
            if crate::root::player::playing_untracked(ui)
                .is_some_and(|ch| ch >= current.channel_count())
            {
                crate::playback::player::row_dropped(ui, &*current);
            }
            crate::root::shared::apply(
                ui,
                crate::root::shared::SharedCommand::SetVod { has_vod, any_vod },
            );
        }
        crate::guide::lists::restore(ui, kept, current.clone());
        if catalog_changed {
            crate::root::guide::command(ui, crate::root::guide::GuideCommand::ClampVisibleRows);
            crate::root::menu::catalog_changed(ui);
            crate::root::favorites_editor::close(ui);
            crate::root::shared::apply(ui, crate::root::shared::SharedCommand::BumpDataVersion);
        }
        crate::playback::player::enforce_guide_blocks(ui, &*current);
        if catalog_changed {
            crate::playback::external_player::enforce(ui);
        } else {
            crate::root::shared::apply(ui, crate::root::shared::SharedCommand::BumpDataVersion);
        }
    });
    debug_assert!(Rc::ptr_eq(
        &current,
        &crate::wiring::runtime_owner::schedule()
    ));
}

/// UI context supplied to the runtime's foreground scheduling hint.
pub(crate) fn focused_channel(owner: nsh_core::prelude::Owner) -> Option<usize> {
    crate::guide::lists::focused_channel(owner)
}

/// The headless scenarios' stand-in for an import reporting the shown
/// account's connection limit (`device_wiring.rs`'s test seam).
#[cfg(feature = "test-support")]
pub(crate) fn account_streams_reported(limit: Option<u32>) {
    crate::wiring::runtime_owner::runtime().emit(RuntimeEvent::AccountStreams(limit));
}

/// Trim unused heap pages once an import/refresh reaches a terminal state
/// (`Done` or `Rejected`) or a source's activity is cleared on deletion.
fn should_trim_heap_after_refresh(activity: Option<&iptv_runtime::model::Activity>) -> bool {
    matches!(
        activity,
        Some(iptv_runtime::model::Activity::Done(_) | iptv_runtime::model::Activity::Rejected(_))
            | None
    )
}

#[cfg(test)]
#[path = "../test_support/runtime_events.rs"]
mod tests;
