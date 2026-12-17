//! Root NSH application component, persistent video layer, and top-level UI
//! layer stack.

use std::rc::Rc;
use std::time::Duration;

use nsh_core::prelude::*;

use crate::guide::{fav_editor, favorites, grid, guide_clock, header, lists, panels, rail};
use crate::host;
use crate::kit::facts::TouchHook;
use crate::kit::i18n::{self, tr, trf};
use crate::kit::playlists_words::PlaylistActivity;
use crate::kit::{fonts, keyboard, overlay::Overlay, startup, toast};
use crate::library_ui::{
    backup, custom_groups, epg_sources_view, guide_assign_view, guide_inspect_view,
    guide_repair_view, organization_view, playlists_view, wizard_view,
};
use crate::playback::{
    browse_playback, interruption, multiview, multiview_picker, multiview_view, pip, pip_window,
    play_bar, player, player_panels, player_windows, touch_zap, video,
};
use crate::screens::{
    cast_pairing, channels_view, parental_view, recordings_view, search_view, settings_view,
    vod_view,
};
use crate::shell::back::{bind_back, go_back};
use crate::shell::ports::{
    LiveClipboardPort, LiveKeyboardPort, LiveNoticePort, LiveTaskPort,
    backup::LiveBackupPort,
    custom_groups::LiveCustomGroupsPort,
    epg_sources::LiveEpgSourcesPort,
    guide_assign::LiveGuideAssignPort,
    guide_inspect::LiveGuideInspectPort,
    guide_repair::LiveGuideRepairPort,
    organization::LiveOrganizationPort,
    parental::LiveParentalPort,
    playlists::{LivePlaylistsPort, map_activity},
    vod::LiveVodPort,
    wizard::LiveWizardPort,
};
use crate::shell::{
    chooser, desktop, exit_confirmation, input, menu_view, remote_editor, startup_recovery_view,
    startup_view,
};
use crate::stores::backup::{BackupHooks, BackupStore};
use crate::stores::custom_groups::{CustomGroupsHooks, CustomGroupsStore};
use crate::stores::device_sync::{DeviceSyncStore, LiveDeviceSyncPort, SyncPhase};
use crate::stores::epg_sources::{EpgSourcesHooks, EpgSourcesStore};
use crate::stores::guide_assign::GuideAssignStore;
use crate::stores::guide_inspect::{GuideInspectHooks, GuideInspectStore};
use crate::stores::guide_repair::{GuideRepairHooks, GuideRepairStore};
use crate::stores::organization::OrganizationStore;
use crate::stores::parental::{ParentalHooks, ParentalStore};
use crate::stores::playlists::{LibrarySync, PlaylistsHooks, PlaylistsOrgRequest, PlaylistsStore};
use crate::stores::vod::{VodHooks, VodStore};
use crate::stores::window::WindowSet;
use crate::stores::wizard::{WizardHooks, WizardStore};
use crate::wiring::runtime_owner::{self, runtime};
use crate::wiring::{data, device_wiring, runtime_wiring, settings, settings_wiring};
#[cfg(feature = "test-support")]
use crate::wiring::{guide_window_walkthrough, performance_probe};
use crate::{IOS, Input, ViewMode};

#[component]
pub fn App() -> impl IntoElement {
    if desktop::DESKTOP {
        nsh_core::element::desktop::set_quit_mode(nsh_core::desktop::QuitMode::LastWindowClosed);
    }
    host::diagnostics::install();
    startup::mark("rust root");
    host::log_library_base();
    fonts::register();
    let directory = match host::initialize() {
        Ok(directory) => directory,
        Err(error) => {
            log::error!("iptv storage initialization failed: {error}");
            return nsh_core::element::desktop::window()
                .id("main")
                .content(move || {
                    view()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .child(text(i18n::tr("Private app storage is unavailable")))
                        .child(text(i18n::tr(
                            "Check your home directory and file permissions, then reopen Patina.",
                        )))
                })
                .into_element();
        }
    };
    let owner = Rc::new(runtime_owner::new_runtime(directory.clone()));
    let host_owner = owner.host_handle();
    runtime_owner::install_root(owner);
    if let Err(error) = runtime().lock_storage() {
        let message = error.message();
        return nsh_core::element::desktop::window()
            .id("main")
            .content(move || {
                view()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(text(i18n::tr(message)))
            })
            .into_element();
    }
    // The host stop callback can flush this root as soon as it owns storage.
    cleanup(host::register_host_stop(host_owner));
    host::diagnostics::seed_roots(&directory);
    if !runtime().restore_is_pending() {
        host::diagnostics::set_panic_dir(&directory);
    }
    // Restore validation can decrypt/migrate SQLite and copied documents. It
    // must finish off the UI thread before settings or the live store open.
    let outcome = signal(None::<Result<(), &'static str>>);
    let (tx, rx) = futures_channel::oneshot::channel();
    let started = host::background("iptv-bootstrap", {
        let activate = runtime().restore_activation();
        move || {
            let result = match activate() {
                Ok(()) => Ok(()),
                Err(error) => {
                    log::warn!("iptv backup: {}", error.error);
                    if error.fatal {
                        Err(error.error.message())
                    } else {
                        Ok(())
                    }
                }
            };
            let _ = tx.send(result);
        }
    });
    if started.is_err() {
        outcome.set(Some(Err(i18n::key(
            "The startup task could not be started",
        ))));
    } else {
        // Detach under this root owner; disposing the root cancels the reply
        // task, while recovery itself safely completes on its worker.
        drop(spawn(async move {
            let stopped = Err(i18n::key("The startup task stopped"));
            outcome.set(Some(rx.await.unwrap_or(stopped)));
        }));
    }
    // Keep the splash over the persistent player until the initial screen is ready.
    let startup_pending = signal(true);
    let _splash_timer = set_timeout(Duration::from_secs(5), move || {
        startup_pending.set(false);
    });
    let splash = move || startup_pending.get() && !matches!(outcome.get(), Some(Err(_)));
    effect(move || {
        if !splash() {
            startup::mark("splash hidden");
        }
    });
    let main_ui = signal(None::<nsh_core::prelude::Owner>);
    let main_window = nsh_core::element::desktop::window()
        .id("main")
        .content(move || {
            let input = stored(None);
            let root = view().flex_1().test_id("remote-input-root");
            let root = if host::ANDROID {
                root.font_family(fonts::SANS)
            } else {
                root
            };
            input::window(root, input)
                .child(
                    view()
                        .flex_1()
                        .accessibility_elements_hidden(splash)
                        .child(dynamic(move || {
                            let result = outcome.get();
                            // Only the one-shot outcome controls this branch. Reads while building
                            // ReadyApp must not subscribe the branch and recreate its video surface.
                            untracked(move || match result {
                                None => view()
                                    .flex_1()
                                    .items_center()
                                    .justify_center()
                                    .child(text(i18n::tr("Loading…")))
                                    .into_element(),
                                Some(Err(message)) => view()
                                    .flex_1()
                                    .items_center()
                                    .justify_center()
                                    .child(text(i18n::tr("Saved data could not be recovered")))
                                    .child(text(i18n::tr(message)))
                                    .child(text(i18n::tr("Close Patina and try opening it again.")))
                                    .into_element(),
                                Some(Ok(())) => {
                                    ready_app(input, main_ui, startup_pending).into_element()
                                }
                            })
                        })),
                )
                .child(when(splash, startup_view::splash))
        });
    if desktop::DESKTOP {
        // Desktop secondary player windows are sibling top-level scenes under
        // the hidden app host so hiding the main window never hides them (#2307).
        view()
            .flex_1()
            .child(main_window)
            .child(when(
                move || main_ui.get().is_some(),
                move || {
                    let ui = main_ui.get_untracked().expect("main UI owner");
                    player_windows::windows(ui, go_back, install_secondary_window_stores)
                },
            ))
            .into_element()
    } else {
        main_window.into_element()
    }
}

#[derive(Debug, PartialEq)]
enum FirstLibraryStep {
    Wait,
    Guide,
    Playlists,
}

fn first_library_step(channels: bool, activity: &[PlaylistActivity]) -> FirstLibraryStep {
    if channels {
        FirstLibraryStep::Guide
    } else if activity.is_empty()
        || activity.iter().any(|status| {
            matches!(
                status,
                PlaylistActivity::Running(_) | PlaylistActivity::Checking(_)
            )
        })
    {
        FirstLibraryStep::Wait
    } else if activity
        .iter()
        .any(|status| *status != PlaylistActivity::Succeeded)
    {
        // The shown playlist may have failed while another succeeded.
        FirstLibraryStep::Playlists
    } else {
        FirstLibraryStep::Guide
    }
}

/// Constructed once after recovery; all player surfaces belong to this owner.
fn ready_app(
    input: Stored<Option<input::InputScope>>,
    main_ui: Signal<Option<nsh_core::prelude::Owner>>,
    startup_pending: Signal<bool>,
) -> impl IntoElement {
    let diagnostics = host::diagnostics::activate_storage(&data::data_dir());
    settings::load();
    startup::mark("settings loaded");
    // Establish host-report signals before eager feature bindings subscribe.
    let device_bridge = device_wiring::bridge();
    let shared = crate::root::shared::build_shared_store();
    let ui = nsh_core::prelude::Owner::current();
    main_ui.set(Some(ui));
    cleanup(move || {
        main_ui.try_set(None);
    });
    let chrome = crate::root::chrome::build_chrome_store(ui, shared.settings_facts());
    let tune_store = crate::stores::tune::TuneStore::new(0);
    let (player_store, main_player) = crate::root::player::build_player_store_with(
        crate::root::window_wiring::player_listener(ui),
    );
    let guide_store = crate::root::guide::build_guide_store(ui);
    let external_player_store = crate::root::external_player::build_external_player_store();
    let rt = runtime();
    let guide_assign = GuideAssignStore::new(
        LiveGuideAssignPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveNoticePort,
        LiveKeyboardPort,
    );
    let parental = ParentalStore::new(
        LiveParentalPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveNoticePort,
        LiveKeyboardPort,
        ParentalHooks {
            on_abort: Some(std::rc::Rc::new(move || {
                crate::playback::external_player::cancel_pending(ui);
            })),
            on_policy_changed: Some(std::rc::Rc::new(move || {
                crate::root::live_tune::enforce(ui);
            })),
            on_settings_changed: Some(std::rc::Rc::new(move || {
                settings_wiring::refresh(ui);
            })),
        },
    );
    let vod = VodStore::new(
        LiveVodPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        VodHooks {
            request_parental: std::rc::Rc::new(move |target, current, done| {
                parental.request_if(target, current, done);
            }),
            block_parental: std::rc::Rc::new(move |target, blocked| {
                parental.block(target, blocked);
            }),
            enforce_parental: std::rc::Rc::new(move || {
                crate::root::live_tune::enforce(ui);
            }),
            vod_playing_none: std::rc::Rc::new(move || {
                main_player.vod.with_untracked(Option::is_none)
            }),
            vod_playing_item_is: std::rc::Rc::new(move |key| {
                main_player.vod.with_untracked(|p| {
                    p.as_ref()
                        .is_some_and(|(p, _)| p.parent.as_ref().unwrap_or(&p.key) == key)
                })
            }),
            vod_playing_key_is: std::rc::Rc::new(move |key| {
                main_player
                    .vod
                    .with_untracked(|p| p.as_ref().is_some_and(|(p, _)| &p.key == key))
            }),
            vod_playing_ended_is: std::rc::Rc::new(move |key| {
                main_player
                    .vod
                    .with_untracked(|p| p.as_ref().is_some_and(|(p, _)| p.ended && &p.key == key))
            }),
            where_watched: std::rc::Rc::new(move |series| {
                crate::root::vod::where_watched(ui, series)
            }),
            play_vod: std::rc::Rc::new(move |playing, source, full_screen| {
                if ui.is_live() {
                    crate::playback::on_demand::flush(
                        ui,
                        main_player,
                        crate::playback::on_demand::Flush::Checkpoint,
                    );
                    player::play_vod(ui, playing, source, full_screen);
                }
            }),
            stop_playback: std::rc::Rc::new(move || {
                crate::playback::player_keys::stopped(ui);
            }),
            sports_offered: std::rc::Rc::new(move || crate::root::sports::offered(ui)),
            open_sports: std::rc::Rc::new(move || crate::root::sports::open(ui)),
            open_recordings: std::rc::Rc::new(move || {
                crate::root::recordings::open(ui);
            }),
            open_add_playlist: std::rc::Rc::new(move || {
                crate::root::wizard::open_add(ui);
            }),
            open_playlist_on_demand: std::rc::Rc::new(move |source| {
                if let Some(store) = ui.run(WindowSet::lookup).main(|main| main.playlists) {
                    store.open_on_demand(source);
                }
            }),
            source_vods: std::rc::Rc::new(move |kind| {
                crate::root::vod::source_vods(ui, shared, kind)
            }),
            navigation_offered: std::rc::Rc::new(move || {
                crate::root::shared::library_version(ui);
                (
                    !lists::live_only(),
                    crate::wiring::capabilities::recordings_library(ui),
                )
            }),
        },
    );
    let recordings = crate::stores::recordings::RecordingsStore::new(
        crate::shell::ports::recordings::LiveRecordingsPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveNoticePort,
        crate::root::recordings::hooks(ui, main_player),
    );
    let surfaces = crate::stores::surfaces::SurfacesStore::new();
    let search = crate::stores::search::SearchStore::new(
        player_store.surface(),
        crate::stores::search::SearchRegistry::new(),
        crate::shell::ports::search::LiveSearchPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveNoticePort,
        LiveKeyboardPort,
        surfaces,
        crate::root::search::hooks(ui),
    );
    let cast = crate::stores::cast::CastStore::new(
        player_store.surface() == 0,
        crate::shell::ports::cast::LiveCastPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveNoticePort,
        LiveKeyboardPort,
        crate::root::cast::hooks(ui, player_store.facts()),
    );
    let updates = crate::stores::updates::UpdatesStore::new(
        crate::shell::ports::updates::LiveUpdatesPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveNoticePort,
        crate::root::updates::hooks(ui),
    );
    #[derive(Clone, PartialEq)]
    enum FirstLibrary {
        Device(String),
        Backup,
    }
    let first_library = signal(None::<FirstLibrary>);
    let backup = BackupStore::new(
        LiveBackupPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveNoticePort,
        BackupHooks {
            on_imported: Rc::new(move || {
                if let Some(wizard) = ui.run(WindowSet::lookup).main(|main| main.wizard)
                    && wizard.is_open_untracked()
                {
                    first_library.set(Some(FirstLibrary::Backup));
                }
            }),
            request_settings_access: std::rc::Rc::new(move |done| {
                parental.request(iptv_core::parental::Target::settings(), done);
            }),
            on_settings_changed: std::rc::Rc::new(move || {
                settings_wiring::refresh(ui);
            }),
        },
    );
    let organization = OrganizationStore::new(
        LiveOrganizationPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveNoticePort,
        LiveKeyboardPort,
        crate::root::organization::hooks(ui),
    );
    effect(move || {
        shared.library_version();
        shared.settings_version();
        untracked(|| organization.reload());
    });
    let custom_groups = CustomGroupsStore::new(
        LiveCustomGroupsPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveKeyboardPort,
        CustomGroupsHooks {
            protected_settings_if: std::rc::Rc::new(move |current, done| {
                parental.protected_settings_if(current, done);
            }),
            open_reorder: std::rc::Rc::new(move |source, group| {
                organization.open_mode(
                    source,
                    iptv_library::OrganizationScope::CustomChannels(group),
                    None,
                    iptv_presentation::organization::Mode::Reorder,
                );
            }),
        },
    );
    let guide_inspect = GuideInspectStore::new(
        LiveGuideInspectPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveKeyboardPort,
        GuideInspectHooks {
            add_repair: std::rc::Rc::new(move |channel, target, window| {
                if let Some(repair) = ui.run(WindowSet::lookup).main(|main| main.guide_repair) {
                    repair.add(channel, target, window);
                }
            }),
            reopen_repair: std::rc::Rc::new(move || {
                if let Some(repair) = ui.run(WindowSet::lookup).main(|main| main.guide_repair) {
                    repair.reopen();
                }
            }),
            open_repair_history: std::rc::Rc::new(move |source, window| {
                if let Some(repair) = ui.run(WindowSet::lookup).main(|main| main.guide_repair) {
                    repair.history(source, window);
                }
            }),
        },
    );
    let guide_repair = GuideRepairStore::new(
        LiveGuideRepairPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveNoticePort,
        GuideRepairHooks {
            protected_settings_if: std::rc::Rc::new(move |current, done| {
                parental.protected_settings_if(current, done);
            }),
            dismiss_inspection_input: std::rc::Rc::new(move || {
                guide_inspect.dismiss_typing();
            }),
            inspection_cancel_token: std::rc::Rc::new(move || guide_inspect.cancel_token()),
        },
    );
    effect(move || {
        let count = guide_repair.pending_repairs();
        untracked(|| guide_inspect.set_pending_repairs(count));
    });
    let epg_sources = EpgSourcesStore::new(
        LiveEpgSourcesPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveNoticePort,
        LiveKeyboardPort,
        EpgSourcesHooks {
            retire_parental_gate: std::rc::Rc::new(move || parental.retire_gate()),
            protected_settings_if: std::rc::Rc::new(move |current, done| {
                parental.protected_settings_if(current, done);
            }),
            settings_is_open: std::rc::Rc::new(move || crate::root::settings_screen::is_open(ui)),
            open_inspect: std::rc::Rc::new(move |playlist| {
                guide_inspect.open(playlist);
            }),
        },
    );
    let wizard = WizardStore::new(
        LiveWizardPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveNoticePort,
        LiveKeyboardPort,
        LiveClipboardPort,
        WizardHooks {
            request_settings_access: std::rc::Rc::new(move |done| {
                parental.request(iptv_core::parental::Target::settings(), done);
            }),
            restore_availability: std::rc::Rc::new(move || {
                (backup.picks_files(), backup.offered("general.restore"))
            }),
            request_restore: std::rc::Rc::new(move || {
                backup.request_restore();
            }),
            sports_available: std::rc::Rc::new(move || {
                crate::root::sports::fixture_explore_offered(ui)
            }),
            explore_sports: std::rc::Rc::new(move || crate::root::sports::explore(ui)),
            request_sync: std::rc::Rc::new(move || {
                if let Some(store) = ui.run(WindowSet::lookup).main(|main| main.device_sync) {
                    store.open_import();
                }
            }),
            on_playlist_added: std::rc::Rc::new(move |browse| {
                if let Some(playlists) = ui.run(WindowSet::lookup).main(|main| main.playlists) {
                    playlists.close();
                }
                crate::root::settings_screen::close(ui);
                if let Some(kind) = browse
                    && let Some(vod) = ui.run(WindowSet::lookup).main(|main| main.vod)
                {
                    vod.open(kind);
                }
            }),
            ask_before_leaving: std::rc::Rc::new(move || {
                crate::wiring::navigation::ask_before_leaving(ui)
            }),
        },
    );
    let playlists = PlaylistsStore::new(
        LivePlaylistsPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveKeyboardPort,
        PlaylistsHooks {
            request_settings_access: std::rc::Rc::new(move |done| {
                parental.request(iptv_core::parental::Target::settings(), done);
            }),
            settings_guarded: std::rc::Rc::new(move |done| {
                crate::wiring::navigation::settings_guarded(ui, done);
            }),
            picks_files: std::rc::Rc::new(move || backup.picks_files()),
            wizard_is_open: std::rc::Rc::new(move || wizard.is_open()),
            open_add_wizard: std::rc::Rc::new(move || wizard.open_add()),
            open_custom_groups: std::rc::Rc::new(move |id| custom_groups.open(id)),
            open_epg_sources: std::rc::Rc::new(move |id| epg_sources.open(id)),
            open_organization: std::rc::Rc::new(move |req| match req {
                PlaylistsOrgRequest::ReorderPlaylists(id) => {
                    organization.open_playlist_reorder(Some(id));
                }
                PlaylistsOrgRequest::ReorderGroups(id) => {
                    let list =
                        iptv_presentation::lists::ListId::Group(format!("playlist:{}", id.0));
                    organization.open_group_reorder(id, None, list);
                }
                PlaylistsOrgRequest::SortGroups(id) => {
                    let list =
                        iptv_presentation::lists::ListId::Group(format!("playlist:{}", id.0));
                    organization.open_sort(id, iptv_library::OrganizationScope::Groups, Some(list));
                }
                PlaylistsOrgRequest::Organize { id, groups } => {
                    organization.open(
                        id,
                        if groups {
                            iptv_library::OrganizationScope::Groups
                        } else {
                            iptv_library::OrganizationScope::Channels
                        },
                        None,
                    );
                }
            }),
            open_playlist_order: std::rc::Rc::new(move |id| {
                crate::wiring::navigation::open_playlist_order(ui, id);
            }),
            return_to_browse: std::rc::Rc::new(move || {
                if crate::root::chrome::mode_untracked(ui) == ViewMode::Fullscreen {
                    crate::root::chrome::apply(
                        ui,
                        crate::root::chrome::ChromeCommand::ApplyMode(
                            crate::kit::mode::Action::ReturnToBrowse,
                        ),
                    );
                }
            }),
        },
    );
    effect(move || {
        shared.library_version();
        shared.settings_version();
        untracked(|| playlists.reload());
    });
    effect(move || {
        let shown = shared.library_shown();
        let all = shared.library_all();
        let activity = shared
            .library_activity()
            .into_iter()
            .map(|(id, act)| (id, map_activity(&act)))
            .collect();
        untracked(|| {
            playlists.sync_library(LibrarySync {
                shown,
                all,
                activity,
            })
        });
    });
    effect(move || {
        shared.library_version();
        untracked(|| custom_groups.reload());
    });
    effect(move || {
        shared.library_version();
        shared.settings_version();
        shared.data_version();
        untracked(|| epg_sources.reload());
    });
    let favorites_editor =
        crate::root::favorites_editor::build_favorites_editor_store(ui, Rc::clone(&rt));
    let media = crate::root::media::build_media_store(ui, player_store.surface(), shared.epoch());
    let multiview = crate::root::multiview::build_multiview_store(ui);
    let panels = crate::root::panels::build_panels_store(shared.epoch());
    let pip = crate::root::pip::build_pip_store(ui, true);
    let play_bar = crate::root::play_bar::build_play_bar_store(ui, shared.epoch());
    let player_windows = crate::root::player_windows::build_player_windows_store();
    let rate_match = crate::root::rate_match::build_rate_match_store(ui, shared.epoch());
    let channels_list = crate::root::channels_list::build_channels_list_store(ui, chrome);
    let chooser = crate::root::chooser::build_chooser_store(ui, Rc::clone(&rt));
    let picker = crate::playback::picker::Picker::new(
        main_player.main(),
        player_store.facts(),
        media,
        chooser,
        shared,
        Rc::new(crate::shell::ports::picker::LivePickerPort(Rc::clone(&rt))),
    );
    let remote_editor = crate::root::remote_editor::build_remote_editor_store(Rc::clone(&rt));
    let settings_store = crate::root::settings_screen::build_settings_store(
        ui,
        Rc::clone(&rt),
        playlists,
        main_player,
    );
    let menu =
        crate::root::menu::build_menu_store(ui, Rc::clone(&rt), player_store.surface(), surfaces);
    effect(move || {
        shared.settings_version();
        untracked(|| {
            remote_editor.on_settings_changed();
            updates.on_settings_changed();
        });
    });
    let remote_keys = computed(crate::shell::input::keys_now);
    effect(move || {
        remote_keys.with(|_| ());
        untracked(|| {
            if remote_editor.is_open() {
                remote_editor.close();
            }
        });
    });
    #[cfg(feature = "test-support")]
    rt.set_sync_network_for_test(
        std::env::var("IPTV_TEST_SYNC_NETWORK")
            .ok()
            .map(|tag| iptv_sync::nearby::NearbyNetwork::loopback(&tag)),
    );
    let device_sync = DeviceSyncStore::new(Rc::new(LiveDeviceSyncPort::new(Rc::clone(&rt))));
    rt.on_sync_status(Rc::new(move |status| {
        if let SyncPhase::Imported {
            device_name,
            counts,
        } = &status.phase
            && counts.playlists > 0
            && wizard.is_open_untracked()
        {
            first_library.set(Some(FirstLibrary::Device(device_name.clone())));
            device_sync.wait_for_channels();
        }
        device_sync.on_runtime_status(status);
    }));
    // A first run is over with its first channels: go and watch. Without any,
    // the playlists say what went wrong.
    let catalog = Rc::clone(&rt);
    effect(move || {
        let Some(origin) = first_library.get() else {
            return;
        };
        shared.data_version();
        let shown = shared.library_shown().is_some() || shared.library_all();
        let channels = shown && catalog.schedule().channel_count() > 0;
        let activity: Vec<_> = shared
            .library_activity()
            .values()
            .map(map_activity)
            .collect();
        let step = first_library_step(channels, &activity);
        if matches!(origin, FirstLibrary::Backup) && !wizard.is_open() {
            first_library.set(None);
            return;
        }
        if step == FirstLibraryStep::Wait
            && (matches!(origin, FirstLibrary::Backup) || device_sync.is_open())
        {
            return;
        }
        untracked(|| {
            first_library.set(None);
            if matches!(origin, FirstLibrary::Device(_)) {
                device_sync.close();
            }
            wizard.close_after_external_import();
            if step == FirstLibraryStep::Playlists {
                playlists.open();
            }
            if let FirstLibrary::Device(device) = origin {
                toast::notify(&trf(
                    "Library imported from {device}",
                    &[("device", (&device).into())],
                ));
            }
        });
    });
    let stores = Rc::new(crate::stores::window::MainStores {
        backup,
        cast,
        channels_list,
        chooser,
        chrome,
        custom_groups,
        device_sync,
        epg_sources,
        external_player: external_player_store,
        favorites_editor,
        guide: guide_store,
        guide_assign,
        guide_inspect,
        guide_repair,
        media,
        menu,
        multiview,
        organization,
        panels,
        parental,
        picker,
        pip,
        play_bar,
        player: player_store,
        player_windows,
        playlists,
        rate_match,
        recordings,
        remote_editor,
        search,
        settings: settings_store,
        shared,
        surfaces,
        tune: tune_store,
        updates,
        vod,
        wizard,
    });
    WindowSet::Main(Rc::clone(&stores)).provide(ui);
    bind_window(ui, menu, search);
    crate::root::sports::install(ui, Rc::clone(&rt));
    // Sports is for a wide window on every device that can turn (owner,
    // 2026-12-16): ask the host for landscape while the hub is on screen.
    effect(move || crate::wiring::device::request_landscape(crate::root::sports::visible(ui)));
    effect(move || wizard.refresh_sports_availability());
    let controls = crate::wiring::playback_chrome::PlaybackChrome::new(chrome);
    let touch = TouchHook::new(move || crate::root::chrome::touched(ui));
    let playback_diagnostics = settings_wiring::bind(ui);
    browse_playback::bind(ui);
    let desktop_refresh = crate::root::rate_match::bind(ui, rate_match);
    crate::root::multiview::bind_picker(ui);
    interruption::bind(ui);
    desktop::bind(ui);
    desktop::menus(ui);
    // Leaving full screen closes the panels and any fullscreen-only search.
    effect(move || {
        if !controls.fullscreen_controls() {
            log::info!("iptv panels hidden: left full screen");
            crate::root::panels::command(ui, crate::root::panels::PanelCommand::Hide);
            search.on_left_fullscreen();
        } else if startup_pending.get_untracked() && main_player.startup_channel().is_some() {
            startup_pending.set(false);
        }
    });
    // A cast firewall prompt still waiting to continue has nothing to send once playback ends.
    effect(move || {
        let facts = crate::root::player::facts(ui);
        if facts.is_some_and(|facts| facts.has_active_playback()) {
            cast.clear_interruption();
        }
        if facts.and_then(|facts| facts.playing_channel()).is_none() {
            cast.pairing_action(crate::stores::cast::PairingAction::PlayingEnded);
        }
    });
    favorites::reset();
    input.replace(Some(input::bind(ui)));
    #[cfg(feature = "test-support")]
    performance_probe::bind(ui);
    runtime_wiring::start(ui, diagnostics, startup_pending, settings_store);
    guide_clock::start(ui);
    updates.bind();
    player::bind(ui);
    player::watch_time::bind(ui);
    data::pages::bind(ui);
    crate::root::play_bar::bind(ui);
    lists::bind(ui);
    multiview::bind(ui);
    pip::bind(ui);
    pip_window::bind_main(pip);
    player_windows::bind(ui);
    bind_back(ui);
    #[cfg(feature = "test-support")]
    guide_window_walkthrough::bind(ui);

    view()
        .flex_1()
        .test_id("main-ui")
        .bg(move || {
            if crate::root::player::backdrop_clear(ui) {
                rgba(0)
            } else {
                shared
                    .theme_facts()
                    .with(|theme| rgb(theme.background.window))
            }
        })
        // A moving mouse over full-screen video shows the player panels.
        .on_mouse_move(move |e: &MouseEvent| pointer_moved(ui, e))
        // The mouse's back button goes back as Escape does (`bind_back`).
        .on_mouse_up(move |e: &MouseEvent| {
            if desktop::DESKTOP
                && e.button == Some(nsh_core::MouseButton::Back)
                && !input::swallow_back(ui)
            {
                go_back(ui);
            }
        })
        .on_mouse_enter(move |e: &MouseEvent| {
            if let Some(surface) = crate::root::player::surface(ui) {
                desktop::pointer_entered(surface, e.page_position.x.0, e.page_position.y.0);
            }
        })
        // Which pointer presses the controls: touch or pointer mode.
        .on_touch(move |e: &nsh_core::TouchEvent| {
            // What a press here says shows here (not in a player window).
            if e.phase == nsh_core::TouchPhase::Start {
                toast::set_active(0);
            }
            controls.pointer_down(e)
        })
        // Layers, bottom to top: opaque backdrop, video (multiview's other
        // surfaces while their tiles play), UI, full-screen tap catcher.
        // The picture-in-picture window shows only the video (`pip.rs`).
        .child(host::backup_documents::layer(move |create, open| {
            if let Some((found, restore)) = backup.report_pickers(create, open) {
                if let Some(wizard) = ui.run(WindowSet::lookup).main(|main| main.wizard) {
                    wizard.set_pickers(found.open, restore);
                }
                if let Some(playlists) = ui.run(WindowSet::lookup).main(|main| main.playlists) {
                    playlists.set_files(found.open);
                }
                crate::wiring::navigation::set_restore_available(
                    ui,
                    crate::host::HAS_WORKERS && found.open,
                );
            }
        }))
        .child(keyboard::bridge())
        .child(device_bridge)
        .child(panels::backdrop(
            guide_store,
            crate::kit::facts::Kit::new(shared.theme_facts(), chrome.input_facts()),
        ))
        .child(video::layer(
            player_store,
            0,
            playback_diagnostics,
            desktop_refresh,
        ))
        .children((1..player::SURFACES).map(move |s| {
            when(
                move || multiview::mounted(ui, s) || player_windows::mounted(ui, s),
                move || video::layer(player_store, s, playback_diagnostics, desktop_refresh),
            )
        }))
        .child(ui_layers(ui, stores, touch))
        // The iPad's picture in picture: the video plays in the system's
        // window only; the app shows where it went.
        .child(when(
            move || pip::beside_app(ui),
            move || {
                pip_placeholder(crate::kit::facts::Kit::new(
                    shared.theme_facts(),
                    chrome.input_facts(),
                ))
            },
        ))
        // A desktop's picture in picture: this window made compact, its
        // controls over the video (the UI above is hidden meanwhile).
        .child(when(
            move || pip::in_window(ui),
            move || {
                view()
                    .test_id("main-pip")
                    .absolute()
                    .inset_0()
                    .child(pip_window::chrome(pip, touch))
            },
        ))
}

#[cfg(test)]
pub(crate) use window_test::{
    dispose_main_windows_for_window_test, install_main_for_window_test,
    install_secondary_for_window_test,
};

fn install_secondary_window_stores(
    local: nsh_core::prelude::Owner,
    parent: nsh_core::prelude::Owner,
    surface: usize,
) -> Rc<crate::stores::window::SecondaryStores> {
    WindowSet::begin_secondary(local);
    // The main window answers this window's replay protection.
    crate::root::sports::follow_main_window(local, parent);
    crate::root::sports::share_with(parent, local);
    let rt = runtime();
    let local_shared = crate::root::shared::share_from(parent);
    let local_chrome =
        crate::root::chrome::build_chrome_store(local, local_shared.settings_facts());
    let local_tune = crate::stores::tune::TuneStore::new(surface);
    let (local_player, local_native_player) =
        crate::root::player::build_secondary_player_store_with(
            parent,
            surface,
            crate::root::window_wiring::player_listener(local),
        );
    let local_guide = crate::root::guide::build_secondary_guide_store(parent, local);
    let mut local_parental = ParentalStore::new(
        LiveParentalPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveNoticePort,
        LiveKeyboardPort,
        ParentalHooks {
            on_abort: Some(std::rc::Rc::new(move || {
                crate::playback::external_player::cancel_pending(local);
            })),
            on_policy_changed: Some(std::rc::Rc::new(move || {
                crate::root::live_tune::enforce(parent);
            })),
            on_settings_changed: Some(std::rc::Rc::new(move || {
                settings_wiring::refresh(parent);
            })),
        },
    );
    if let Some(main_parental) = parent.run(WindowSet::lookup).parental() {
        local_parental = local_parental.with_fallback(main_parental);
    }
    let local_organization = OrganizationStore::new(
        LiveOrganizationPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveNoticePort,
        LiveKeyboardPort,
        crate::root::organization::hooks(local),
    );
    effect(move || {
        local_shared.library_version();
        local_shared.settings_version();
        untracked(|| local_organization.reload());
    });
    let search_registry = parent
        .run(WindowSet::lookup)
        .search()
        .map(|s| s.registry())
        .unwrap_or_default();
    let local_surfaces = crate::stores::surfaces::SurfacesStore::new();
    let local_search = crate::stores::search::SearchStore::new(
        local_player.surface(),
        search_registry,
        crate::shell::ports::search::LiveSearchPort::new(Rc::clone(&rt)),
        LiveTaskPort,
        LiveNoticePort,
        LiveKeyboardPort,
        local_surfaces,
        crate::root::search::hooks(local),
    );
    let local_media =
        crate::root::media::build_media_store(local, local_player.surface(), local_shared.epoch());
    let local_panels = crate::root::panels::build_panels_store(local_shared.epoch());
    let local_pip = crate::root::pip::build_pip_store(local, false);
    let local_play_bar = crate::root::play_bar::build_play_bar_store(local, local_shared.epoch());
    let local_player_windows = parent
        .run(WindowSet::lookup)
        .player_windows()
        .unwrap_or_else(crate::root::player_windows::build_player_windows_store);
    let local_channels_list =
        crate::root::channels_list::build_channels_list_store(local, local_chrome);
    let local_chooser = crate::root::chooser::build_chooser_store(local, Rc::clone(&rt));
    let picker = crate::playback::picker::Picker::new(
        local_native_player.main(),
        local_player.facts(),
        local_media,
        local_chooser,
        local_shared,
        Rc::new(crate::shell::ports::picker::LivePickerPort(Rc::clone(&rt))),
    );
    let local_menu =
        crate::root::menu::build_menu_store(local, rt, local_player.surface(), local_surfaces);
    let stores = Rc::new(crate::stores::window::SecondaryStores {
        channels_list: local_channels_list,
        chooser: local_chooser,
        chrome: local_chrome,
        guide: local_guide,
        media: local_media,
        menu: local_menu,
        organization: local_organization,
        panels: local_panels,
        parental: local_parental,
        picker,
        pip: local_pip,
        play_bar: local_play_bar,
        player: local_player,
        player_windows: local_player_windows,
        search: local_search,
        shared: local_shared,
        tune: local_tune,
    });
    #[cfg(test)]
    window_test::before_publish(local);
    WindowSet::Secondary(Rc::clone(&stores)).provide(local);
    bind_window(local, local_menu, local_search);
    effect(move || {
        if !local_chrome.fullscreen_controls() {
            local_search.on_left_fullscreen();
        }
    });
    stores
}

/// The binds every window runs, in one order, right after its store set is
/// provided: they resolve the window's stores and features through it.
/// Leaving full screen stays with each installer: the main window also
/// hides its panels and ends the startup wait in that step.
fn bind_window(
    owner: nsh_core::prelude::Owner,
    menu: crate::stores::menu::MenuStore,
    search: crate::stores::search::SearchStore,
) {
    crate::root::menu::bind(owner, menu);
    crate::root::window_wiring::bind_sports(owner);
    crate::root::panels::bind_offered(owner);
    effect(move || {
        let _ = crate::root::shared::data_version(owner);
        search.on_data_changed();
    });
}

/// What covers the video while the iPad's picture-in-picture window plays
/// it: the window's background and a line saying so.
fn pip_placeholder(kit: crate::kit::facts::Kit) -> View {
    let size = crate::kit::scale::Scale::new();
    view()
        .test_id("pip-placeholder")
        .absolute()
        .inset_0()
        .items_center()
        .justify_center()
        .bg(move || rgb(kit.with_theme(|t| t.background.window)))
        .child(
            text(tr("Picture in picture is already open"))
                .text_size(move || size.text_px(fonts::TITLE))
                .text_color(crate::tint(0xFF_FFFF, crate::theme::TEXT_SECONDARY_ALPHA)),
        )
}

/// Everything over the video: the guide, the full-screen tap catcher,
/// the player panels and every screen and popup. None of it shows in the
/// picture-in-picture window.
pub(crate) fn guide_chrome_pointer_events() -> PointerEvents {
    if crate::root::organization::guide_order_open(Owner::current()) {
        PointerEvents::None
    } else {
        PointerEvents::Auto
    }
}

fn ui_layers(
    ui: nsh_core::prelude::Owner,
    stores: Rc<crate::stores::window::MainStores>,
    touch: TouchHook,
) -> View {
    let crate::stores::window::MainStores {
        backup,
        cast,
        channels_list,
        chooser,
        chrome,
        custom_groups,
        device_sync,
        epg_sources,
        favorites_editor,
        guide_assign,
        guide_inspect,
        guide_repair,
        menu,
        multiview,
        organization,
        panels,
        parental,
        play_bar,
        playlists,
        rate_match,
        recordings,
        remote_editor,
        search,
        settings,
        updates,
        vod,
        wizard,
        ..
    } = *stores;
    let kit = crate::root::chrome::kit(ui);
    let size = crate::kit::scale::Scale::new();
    let bar_bottom = move |pad: f32| {
        if crate::root::play_bar::shows(ui) {
            crate::root::play_bar::height(ui) + pad
        } else {
            40.0
        }
    };
    let shown = move || pip::ui_shown(ui);
    let gesture = touch_zap::Gesture::new();
    view()
        .test_id("app-ui")
        .on_touch(move |event: &nsh_core::TouchEvent| gesture.observe(panels, event))
        .absolute()
        .inset_0()
        .accessibility_elements_hidden(move || !shown())
        .opacity(move || if shown() { 1.0_f32 } else { 0.0 })
        .pointer_events(move || {
            if shown() {
                PointerEvents::BoxNone
            } else {
                PointerEvents::None
            }
        })
        .child(guide_layer(ui))
        .child(dynamic(move || {
            crate::root::sports::store(ui).map(|store| {
                when(
                    move || crate::root::sports::visible(ui),
                    move || {
                        crate::screens::sports_view::layer(
                            store,
                            kit,
                            touch,
                            crate::screens::sports_view::Preview {
                                layout: crate::root::guide::guide_header_now,
                                playing: move || crate::root::player::can_return(ui),
                                label: move || {
                                    crate::root::player::playing(ui)
                                        .map(crate::channel_name)
                                        .unwrap_or_default()
                                },
                                fixture: None,
                            },
                            move || Overlay::Sports.accessibility_covered(ui),
                        )
                    },
                )
            })
        }))
        .child(
            // Made again when live video turns into a replay or back: only
            // live video has the channel actions (`touch_zap.rs`).
            when(
                move || crate::root::panels::touch_zap_changes_channel(ui),
                move || video_catcher(ui, panels, true, gesture),
            )
            .otherwise(move || video_catcher(ui, panels, false, gesture)),
        )
        .child(
            view()
                .absolute()
                .inset_0()
                .pointer_events(PointerEvents::BoxNone)
                .accessibility_elements_hidden(move || input::InputOwner::game_check(ui))
                .child(touch_zap::layer(panels, kit))
                .child(player_panels::status(
                    panels,
                    kit,
                    touch,
                    move || cast.interrupted() && !cast.is_busy(),
                    move || bar_bottom(8.0),
                ))
                .child(player_panels::layer(panels, kit, touch)),
        )
        .child(crate::playback::game_check::layer(ui, kit, touch))
        .child(multiview_view::layer(multiview, kit, touch))
        .child(channels_view::layer(channels_list, kit, touch))
        .child(multiview_picker::layer(multiview, kit, touch, move || {
            Overlay::ChannelPicker.accessibility_covered(ui)
        }))
        .child(search_view::layer(search, kit, touch, move || {
            Overlay::Search.accessibility_covered(ui)
        }))
        .child(menu_view::layer(
            menu,
            kit,
            touch,
            move || Overlay::Menu.accessibility_hidden(ui),
            move || Overlay::Description.accessibility_covered(ui),
            move || Overlay::Description.accessibility_hidden(ui),
            move || bar_bottom(8.0),
        ))
        .child(chooser::layer(
            chooser,
            kit,
            touch,
            false,
            move || bar_bottom(16.0),
            move || Overlay::Chooser.accessibility_hidden(ui),
            move || crate::root::cast::airplay_picker(ui, touch),
        ))
        // Over the popups it opens (choosers, program details), so its
        // buttons stay usable and toggle them.
        .child(play_bar::layer(play_bar, kit, touch, move || go_back(ui)))
        .child(fav_editor::layer(favorites_editor, kit, touch, move || {
            Overlay::FavoritesEditor.accessibility_hidden(ui)
        }))
        .child(settings_view::layer(settings, kit, touch, move || {
            crate::kit::overlay::Overlay::Settings.accessibility_covered(ui)
        }))
        .child(menu_view::playlist_layer(
            menu,
            kit,
            touch,
            move || Overlay::PlaylistMenu.accessibility_hidden(ui),
            move || Overlay::PlaylistMenu.accessibility_covered(ui),
            move || Overlay::Description.accessibility_hidden(ui),
            move || bar_bottom(8.0),
        ))
        .child(vod_view::layer(vod, kit, touch, move || {
            Overlay::Vod.accessibility_covered(ui)
        }))
        .child(recordings_view::layer(recordings, kit, touch, move || {
            Overlay::Recordings.accessibility_covered(ui)
        }))
        .child(guide_assign_view::layer(
            guide_assign,
            kit,
            touch,
            move || Overlay::GuideAssign.accessibility_covered(ui),
        ))
        // The playlists screen opens over settings, a guide sources screen
        // over both.
        .child(playlists_view::layer(playlists, kit, touch, move || {
            Overlay::Playlists.accessibility_covered(ui)
        }))
        .child(remote_editor::layer(remote_editor, kit, touch, move || {
            Overlay::RemoteEditor.accessibility_covered(ui)
        }))
        .child(custom_groups::layer(custom_groups, kit, touch, move || {
            Overlay::CustomGroups.accessibility_covered(ui)
        }))
        .child(organization_view::layer(
            organization,
            crate::root::chrome::kit(ui),
            touch,
            move || Overlay::Organization.accessibility_covered(ui),
            move || crate::root::organization::inline_layout(ui),
        ))
        .child(epg_sources_view::layer(
            epg_sources,
            crate::root::chrome::kit(ui),
            touch,
            move || Overlay::GuideSources.accessibility_covered(ui),
        ))
        .child(guide_inspect_view::layer(
            guide_inspect,
            kit,
            touch,
            move || Overlay::GuideInspection.accessibility_covered(ui),
        ))
        .child(guide_repair_view::layer(
            guide_repair,
            kit,
            touch,
            move || Overlay::GuideRepair.accessibility_covered(ui),
        ))
        .child(wizard_view::layer(
            wizard,
            kit,
            touch,
            move || Overlay::Wizard.accessibility_covered(ui),
            move || crate::root::sports::exploring(ui),
        ))
        .child(backup::layer(backup, kit, touch, move || {
            Overlay::RestoreReview.accessibility_covered(ui)
        }))
        .child(crate::library_ui::device_sync::layer(
            device_sync,
            kit,
            touch,
            move || Overlay::DeviceSync.accessibility_covered(ui),
        ))
        .child(crate::screens::updates_view::layer(
            updates,
            kit,
            touch,
            move || Overlay::AppUpdate.accessibility_covered(ui),
        ))
        .child(cast_pairing::layer(cast, kit, touch, move || {
            Overlay::CastPairing.accessibility_hidden(ui)
        }))
        .child(parental_view::layer(parental, kit, touch))
        .child(startup_recovery_view::store_failure_layer(
            chrome, kit, touch,
        ))
        .child(desktop::quit_confirm_view::layer(chrome, kit, touch))
        // Frame-rate matching's notice and its trial prompt, under the
        // question before leaving (`Overlay::ALL`'s order).
        .child(crate::playback::rate_match::layer(rate_match, kit, touch))
        // The question before leaving, over every screen it can be asked
        // from (the first run's welcome screen too); mounted only while it
        // is asked.
        .child(nsh_core::prelude::when(
            move || chooser.is_open(true),
            move || {
                chooser::layer(
                    chooser,
                    kit,
                    touch,
                    true,
                    move || bar_bottom(16.0),
                    move || Overlay::Leave.accessibility_hidden(ui),
                    view,
                )
            },
        ))
        .child(
            view()
                .absolute()
                .inset_0()
                .pointer_events(PointerEvents::BoxNone)
                .accessibility_elements_hidden(move || input::InputOwner::game_check(ui))
                .child(toast::layer(
                    move || {
                        if updates.overlay_open()
                            || updates.notice_open()
                            || input::InputOwner::game_check(ui)
                        {
                            toast::Placement::Top
                        } else if crate::kit::scale::tv() && menu.sports_panel().is_some() {
                            toast::Placement::BottomBeside(menu_view::panel_width(size))
                        } else if crate::root::play_bar::shows(ui) {
                            toast::Placement::BottomAbove(crate::root::play_bar::height(ui))
                        } else {
                            toast::Placement::Bottom
                        }
                    },
                    move |sports_watch| {
                        use crate::kit::overlay::Overlay;
                        let top = crate::wiring::navigation::top_overlay(ui);
                        !input::InputOwner::game_check(ui)
                            && (top.is_none()
                                || (sports_watch
                                    && top == Some(Overlay::Sports)
                                    && crate::root::sports::watch_notice_allowed(ui)))
                    },
                )),
        )
        .child(exit_confirmation::layer(chrome))
}

/// The guide: header with the preview, rail, groups and channel rows. It
/// is clear where the video shows through (the preview) and hidden in full
/// screen. Every window's guide is this, over its own player.
pub(crate) fn guide_layer(ui: nsh_core::prelude::Owner) -> View {
    let stores = WindowSet::of(ui).expect("window stores provided before guide_layer");
    let (guide_store, shared, chrome) = match stores {
        WindowSet::Main(stores) => (stores.guide, stores.shared, stores.chrome),
        WindowSet::Secondary(stores) => (stores.guide, stores.shared, stores.chrome),
    };
    let kit = crate::kit::facts::Kit::new(shared.theme_facts(), chrome.input_facts());
    let touch = TouchHook::new(move || crate::root::chrome::touched(ui));
    let rows = element_ref();
    let groups = element_ref();
    // The focused channel's row and the selected group stay in view.
    let channel = computed(move || crate::root::guide::focus_channel(ui));
    let group = computed(move || crate::root::guide::focus(ui).group);
    let shown = computed(move || lists::columns_shown(ui));
    // Keys scroll only when the focus comes within EDGE rows of the
    // viewport's edge (touch scrolls on its own).
    const EDGE: usize = 2;
    effect(move || {
        let ch = channel.get();
        if !crate::root::chrome::keys_shown(ui) {
            return;
        }
        let Some((first, last)) = crate::root::guide::visible_rows_untracked(ui) else {
            return;
        };
        if ch < first + EDGE {
            rows.scroll_to_index(
                ch.saturating_sub(EDGE) as u32,
                percentage(0.0),
                px(0.0),
                false,
            );
        } else if ch + EDGE > last {
            let len = crate::root::guide::list_rc_untracked(ui).len();
            let target = (ch + EDGE).min(len.saturating_sub(1));
            rows.scroll_to_index(target as u32, percentage(1.0), px(0.0), false);
        }
    });
    // The groups column shows the selected group when it opens or moves.
    effect(move || {
        if shown.get()
            && let Some(position) = lists::visible_entries(ui).position(group.get())
        {
            groups.scroll_to_index(position as u32, percentage(0.5), px(0.0), false);
        }
    });
    let hidden = move || {
        crate::root::chrome::mode(ui) == ViewMode::Fullscreen || crate::root::sports::visible(ui)
    };
    view()
        .test_id("guide-ui")
        .flex_1()
        .accessibility_elements_hidden(move || {
            hidden()
                || (crate::wiring::navigation::any_overlay_open(ui)
                    && !crate::root::organization::guide_order_accessible(ui))
        })
        .opacity(move || if hidden() { 0.0_f32 } else { 1.0 })
        .pointer_events(move || {
            if hidden()
                || (crate::root::organization::is_open(ui)
                    && !(crate::root::organization::guide_order_accessible(ui)
                        && crate::drag_editing()))
            {
                PointerEvents::None
            } else {
                PointerEvents::Auto
            }
        })
        .child(header::header(guide_store, kit, touch))
        .child(
            view()
                .flex_1()
                .flex_row()
                .child(rail::column(guide_store, kit, touch))
                .child(
                    when(
                        move || crate::root::organization::group_column_order_open(ui),
                        move || view().w(move || px(panels::groups_width(guide_store))),
                    )
                    .otherwise(move || panels::group_column(guide_store, kit, touch, groups)),
                )
                .child(grid::guide(guide_store, kit, touch, rows)),
        )
}

/// Full screen: a tap toggles the play bar (the panels where there is no
/// pointer); over live video a vertical swipe and the accessibility
/// actions change channel (`touch_zap.rs`). It lies above the video, which
/// it never wraps.
fn video_catcher(
    ui: nsh_core::prelude::Owner,
    panels: crate::stores::panels::PanelsStore,
    live: bool,
    gesture: touch_zap::Gesture,
) -> View {
    let fullscreen = move || crate::root::chrome::mode(ui) == ViewMode::Fullscreen;
    let swiped = gesture.swiped;
    let catcher = view()
        .test_id("video")
        .accessibility_elements_hidden(move || {
            !fullscreen() || input::InputOwner::covers_video(ui, |_| true) || multiview::is_open(ui)
        })
        .absolute()
        .inset_0()
        .pointer_events(move || {
            if fullscreen() {
                PointerEvents::Auto
            } else {
                PointerEvents::None
            }
        })
        .label(move || tr("Video"))
        .on_press(move |e: &PressEvent| {
            // The finger swiped (`touch_zap.rs`): its lift is no tap. Only
            // a pointer's press is the swipe's (a keyboard's or a screen
            // reader's has no clicks), and only the first one after it.
            if e.clicks != 0 && swiped.with(std::mem::take) {
                return;
            }
            crate::root::chrome::touched(ui);
            toggle_panels(ui);
            // A double click on the desktop: window full screen (the
            // first click's panels go again).
            if e.clicks == 2 && desktop::DESKTOP {
                desktop::toggle_fullscreen();
            }
        });
    if !live {
        return catcher;
    }
    touch_zap::watch(catcher, panels, gesture)
        .accessibility_actions(touch_zap::actions())
        .on_accessibility_action(move |action: &str| crate::root::panels::touch_zap_act(ui, action))
}

/// A tap on full-screen video: the play bar on a device with a pointer,
/// else the card and its buttons; beside multiview's tiles, its pointer
/// chrome (the tiles take their own taps).
pub(crate) fn toggle_panels(ui: nsh_core::prelude::Owner) {
    // A screen of its own covers the video: a tap that fell through its
    // background is not one on the picture.
    if untracked(|| input::InputOwner::covers_video(ui, Overlay::covers_video)) {
        return;
    }
    // An iPad's tap on the video beside the channel list closes it.
    if IOS && untracked(|| crate::root::channels_list::is_open(ui)) {
        crate::root::channels_list::close(ui);
        return;
    }
    if untracked(|| multiview::is_open(ui)) {
        // Beside the tiles: the menu closes first.
        if multiview::dismiss(ui) {
            return;
        }
        if play_bar::pointer_available() {
            crate::root::play_bar::tapped(ui);
        }
        return;
    }
    if play_bar::pointer_available() {
        crate::root::play_bar::tapped(ui);
        return;
    }
    if crate::root::panels::shown(ui) == iptv_presentation::panels::Shown::Hidden {
        crate::root::panels::command(ui, crate::root::panels::PanelCommand::ShowCard);
    } else {
        log::info!("iptv panels hidden by a tap");
        crate::root::panels::command(ui, crate::root::panels::PanelCommand::Hide);
    }
}

/// The mouse moved: over full-screen video with nothing open above the
/// panels, it shows the play bar (multiview's pointer chrome over its
/// grid) and keeps it while it moves.
pub(crate) fn pointer_moved(ui: nsh_core::prelude::Owner, e: &MouseEvent) {
    let Some(surface) = crate::root::player::surface(ui) else {
        return;
    };
    let open = untracked(|| {
        crate::wiring::navigation::overlay_open(ui, Overlay::keeps_pointer_from_play_bar)
    });
    let (x, y) = (e.page_position.x.0, e.page_position.y.0);
    // Anywhere else (the guide, lists, Recordings), a mouse that really
    // moved after keys switches to Pointer, so the ⋯ controls show: no
    // focus moves and no playback is scheduled or canceled.
    if desktop::pointer_traveled(surface, x, y) {
        crate::root::chrome::apply(ui, crate::root::chrome::ChromeCommand::PointerInput);
    }
    // The compact window's own controls follow the pointer there
    // (`pip_window.rs`); the play bar stays as it was under them.
    if crate::root::chrome::mode_untracked(ui) != ViewMode::Fullscreen
        || open
        || untracked(|| pip::in_window(ui))
        || !desktop::pointer_moved(x, y, crate::root::shared::now_ms(ui))
    {
        return;
    }
    if crate::root::chrome::input_untracked(ui) != Input::Pointer {
        crate::root::chrome::apply(
            ui,
            crate::root::chrome::ChromeCommand::SetLastPress(Input::Pointer),
        );
        crate::root::chrome::touched(ui);
    }
    crate::root::play_bar::pointer_moved(ui);
}

#[cfg(test)]
mod window_test {
    use super::*;

    #[test]
    fn first_library_waits_for_refresh_and_exposes_failures_without_channels() {
        use PlaylistActivity::{Failed, Running, Succeeded};
        use iptv_presentation::wizard::{FailureKind, ImportFailure};
        let failed = Failed(ImportFailure::new(FailureKind::Network));
        assert_eq!(first_library_step(false, &[]), FirstLibraryStep::Wait);
        assert_eq!(
            first_library_step(false, &[failed, Running(None)]),
            FirstLibraryStep::Wait
        );
        assert_eq!(
            first_library_step(false, &[failed, Succeeded]),
            FirstLibraryStep::Playlists
        );
        assert_eq!(
            first_library_step(true, &[failed, Running(None)]),
            FirstLibraryStep::Guide
        );
    }

    #[derive(Clone)]
    struct SecondaryConstructionProbe(Rc<dyn Fn(Owner)>);

    thread_local! {
        /// The main windows this thread's test installed, so the test's
        /// one-main-window lock can dispose them however the test ends.
        static MAIN_WINDOWS: std::cell::RefCell<Vec<Owner>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    pub(crate) fn install_main_for_window_test() {
        MAIN_WINDOWS.with(|windows| windows.borrow_mut().push(Owner::current()));
        let _ = ready_app(stored(None), signal(None), signal(false));
    }

    /// Disposes the main windows this thread installed and has not disposed
    /// (a failed test leaves them): each holds the process-wide diagnostics
    /// storage for its data directory until its owner is disposed.
    pub(crate) fn dispose_main_windows_for_window_test() {
        for window in MAIN_WINDOWS
            .with(|windows| windows.take())
            .into_iter()
            .rev()
        {
            if window.is_live() {
                window.dispose();
            }
        }
    }

    pub(crate) fn install_secondary_for_window_test(
        local: Owner,
        parent: Owner,
        surface: usize,
        probe: impl Fn(Owner) + 'static,
    ) {
        local.run(|| provide_context(SecondaryConstructionProbe(Rc::new(probe))));
        install_secondary_window_stores(local, parent, surface);
    }

    pub(super) fn before_publish(local: Owner) {
        if let Some(SecondaryConstructionProbe(probe)) =
            local.run(use_context::<SecondaryConstructionProbe>)
        {
            probe(local);
        }
    }
}
