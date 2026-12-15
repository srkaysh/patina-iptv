//! In-memory settings port for store tests and page fixtures.

use iptv_core::sports::mappings::{Binding, Entry, Priority, Subject, Target as MappingTarget};
use std::{rc::Rc, sync::Arc};

use crate::host::vpn::{ImportResult, VpnCommand, VpnReply, VpnSummary};

use iptv_core::vpn::VpnState;
use iptv_library::{Playlist, SourceId};
use iptv_presentation::settings::screen::Offer;
use iptv_runtime::model::{GuideStatus, SaveError};
use iptv_settings::{Settings, Target, Value, keys};
use nsh_core::prelude::Signal;

use crate::stores::{
    ports::BoxFuture,
    settings_screen::{SettingsHooks, SettingsPort},
};

#[derive(Clone, Copy)]
pub(crate) struct FakeSettingsPort {
    values: Signal<Arc<Settings>>,
    pub(crate) vpn: Signal<VpnState>,
    mappings: Signal<Vec<Binding>>,
    pub(crate) advanced: bool,
    pub(crate) history_clear_saved: bool,
    #[cfg(test)]
    pub(crate) watch_order_refreshes: Signal<usize>,
}

impl FakeSettingsPort {
    pub(crate) fn new(values: Signal<Arc<Settings>>) -> Self {
        Self {
            values,
            vpn: nsh_core::prelude::signal(VpnState::default()),
            mappings: nsh_core::prelude::signal(Vec::new()),
            advanced: false,
            history_clear_saved: true,
            #[cfg(test)]
            watch_order_refreshes: nsh_core::prelude::signal(0),
        }
    }
}

impl SettingsPort for FakeSettingsPort {
    fn vpn_state(&self) -> VpnState {
        self.vpn.get()
    }

    fn vpn_command(&self, cmd: VpnCommand) -> BoxFuture<VpnReply> {
        match cmd {
            VpnCommand::InspectSummary => {
                Box::pin(async { VpnReply::Summary(VpnSummary::default()) })
            }
            VpnCommand::SetEnabled(enabled) => {
                let state = if enabled {
                    VpnState::Connecting
                } else {
                    VpnState::Off
                };
                self.vpn.set(state);
                Box::pin(async move { VpnReply::State(state) })
            }
            VpnCommand::ImportText(_)
            | VpnCommand::ImportRaw(_)
            | VpnCommand::PasteClipboard
            | VpnCommand::ScanQr
            | VpnCommand::ImportFile => {
                Box::pin(async { VpnReply::Import(ImportResult::Canceled) })
            }
            VpnCommand::SavePending { .. }
            | VpnCommand::SelectServer(_)
            | VpnCommand::UpdateServers
            | VpnCommand::SetDns(_)
            | VpnCommand::RemoveProfile => Box::pin(async { VpnReply::Ok(true) }),
            VpnCommand::Retry => Box::pin(async { VpnReply::Done }),
            VpnCommand::StartPhoneHandoff => Box::pin(async { VpnReply::Handoff(None) }),
        }
    }

    fn mapping_catalog(&self) -> BoxFuture<Option<Vec<Entry>>> {
        use iptv_core::sports::{LeagueKey, mappings::Item};
        let rules = self.mappings.get_untracked();
        Box::pin(async move {
            let mut entries = vec![
                Entry {
                    subject: Subject {
                        source: 1,
                        incarnation: "fixture".into(),
                        item: Item::Group("arena".into()),
                    },
                    name: "Arena Basketball".into(),
                    source_name: "Demo".into(),
                    detected: Some(MappingTarget::League(LeagueKey("nba".into()))),
                    rules: vec![],
                },
                Entry {
                    subject: Subject {
                        source: 1,
                        incarnation: "fixture".into(),
                        item: Item::Channel("city".into()),
                    },
                    name: "City TV".into(),
                    source_name: "Demo".into(),
                    detected: None,
                    rules: vec![],
                },
            ];
            for rule in rules {
                if let Some(entry) = entries.iter_mut().find(|e| e.subject == rule.subject) {
                    entry.rules.push(rule);
                }
            }
            Some(entries)
        })
    }
    fn set_mapping(
        &self,
        subject: Subject,
        target: MappingTarget,
        priority: Option<Priority>,
    ) -> BoxFuture<bool> {
        let rules = self.mappings;
        Box::pin(async move {
            rules.update(|rules| {
                rules.retain(|r| r.subject != subject || r.target != target);
                if let Some(priority) = priority {
                    rules.push(Binding {
                        subject,
                        target,
                        priority,
                    });
                }
            });
            true
        })
    }
    fn settings(&self) -> Arc<Settings> {
        self.values.get()
    }

    fn set_setting(&self, key: &str, value: Value) -> Result<(), SaveError> {
        let mut settings = self.values.get_untracked();
        Arc::make_mut(&mut settings)
            .set(key, value)
            .map_err(SaveError::Invalid)?;
        self.values.set(settings);
        Ok(())
    }

    fn platform_offer(&self, key: &str) -> Offer {
        match key {
            "catchup.forward_step" | "catchup.rewind_step" | "playback.desktop_afr"
                if self.advanced =>
            {
                Offer::Advanced
            }
            "general.resume_last_channel"
            | "general.restore"
            | "general.vpn"
            | "vpn.server"
            | "vpn.update_servers"
            | "vpn.dns"
            | "vpn.setup_phone"
            | "vpn.scan_qr"
            | "vpn.paste"
            | "vpn.enter_link"
            | "vpn.import_file"
            | "vpn.device_transfer"
            | "vpn.remove"
            | "appearance.font_size"
            | "history.clear"
            | "player.play_bar_display"
            | "player.play_bar_search"
            | "player.play_bar_record"
            | "player.play_bar_multiview"
            | "sports.mappings"
            | "sports.enabled"
            | "guide.espn_fixtures" => Offer::Active,
            _ => Offer::Hidden,
        }
    }

    fn playlists(&self) -> Vec<Playlist> {
        Vec::new()
    }

    fn toggle_playlist_enabled(&self, _id: SourceId) -> BoxFuture<Result<(), bool>> {
        Box::pin(async { Err(false) })
    }

    fn parental_settings_guard(&self, guard: iptv_runtime::parental::SettingsGuard<'_>) -> bool {
        guard.requires_pin(
            iptv_runtime::parental::SettingsPinScope::from_settings(&self.settings()),
            false,
            true,
        )
    }

    fn parental_content_closed(&self) {}

    fn restore_is_pending(&self) -> bool {
        false
    }

    fn guide_status(&self) -> GuideStatus {
        GuideStatus::NoSource
    }

    fn shown_source(&self) -> Option<SourceId> {
        None
    }

    fn shown_sources(&self) -> Vec<SourceId> {
        self.shown_source().into_iter().collect()
    }

    fn shown_sources_summary(&self) -> Option<(usize, usize, usize)> {
        None
    }

    fn clear_watch_history(&self) -> BoxFuture<bool> {
        Box::pin(std::future::ready(self.history_clear_saved))
    }

    fn refresh_watch_order(&self) {
        #[cfg(test)]
        self.watch_order_refreshes
            .update(|refreshes| *refreshes += 1);
    }

    fn update_guide_now(&self, _on_done: Box<dyn FnOnce()>) -> bool {
        false
    }

    fn clear_guide_data(&self, _on_done: Box<dyn FnOnce(bool)>) -> bool {
        false
    }

    fn switch_all_playlists(&self) {}

    fn refresh_all_playlists(&self) {}

    fn open_url(&self, _url: &'static str) -> BoxFuture<bool> {
        Box::pin(async { false })
    }

    fn run_diagnostics(&self, _create_picker: bool, _pacing: Vec<String>) {}

    fn system_never_matches_frame_rate(&self) -> bool {
        false
    }

    fn is_linux(&self) -> bool {
        crate::host::LINUX
    }

    fn text_factor(&self) -> f32 {
        self.values.with(|settings| {
            crate::wiring::settings::font_choice_factor(
                settings.choice(keys::FONT_SIZE, &Target::Global),
            ) * nsh_core::prelude::font_scale()
        })
    }

    fn notify_raw(&self, message: &str) {
        crate::kit::toast::notify(message);
    }
}

pub(crate) fn hooks() -> SettingsHooks {
    SettingsHooks {
        mappings_changed: Rc::new(|| {}),
        request_parental_settings_if: Rc::new(|current, run| {
            if current() {
                run();
            }
        }),
        protected_settings_if: Rc::new(|current, run| {
            if current() {
                run();
            }
        }),
        change_pin: Rc::new(|_| {}),
        backup_command: Rc::new(|_| {}),
        share_library: Rc::new(|| {}),
        import_library: Rc::new(|| {}),
        backup_create_picker: Rc::new(|| false),
        open_updates: Rc::new(|| {}),
        open_remote_editor: Rc::new(|| {}),
        clear_search_history: Rc::new(|| {}),
        show_airplay_setup: Rc::new(|| {}),
        airplay_ports: Rc::new(|| (0, 0)),
        playlist_action: Rc::new(|_| {}),
        playlist_summary: Rc::new(|_| String::new()),
        playlists_task_hint: Rc::new(|| None),
        reset_watch_history: Rc::new(|| {}),
        pacing_so_far: Rc::new(Vec::new),
        format_timestamp: Rc::new(|_| String::new()),
    }
}
