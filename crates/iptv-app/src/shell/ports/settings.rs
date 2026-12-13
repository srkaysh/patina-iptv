//! Live shell port for `SettingsStore`.

mod vpn;

use iptv_core::sports::mappings::{Entry, Priority, Subject, Target as MappingTarget};
use std::rc::Rc;
use std::sync::Arc;

use iptv_core::vpn::VpnState;
use iptv_presentation::settings as presentation_settings;
use iptv_runtime::Runtime;
use iptv_runtime::data::{self as rt_data, Playlist};
use iptv_runtime::model::{GuideStatus, SaveError, SourceId};
use iptv_settings::{Settings, Target, Value, keys};
use nsh_core::prelude::{font_scale, open_url};
use presentation_settings::screen::Offer;

use crate::stores::ports::BoxFuture;
use crate::stores::settings_screen::SettingsPort;

/// Live implementation of [`SettingsPort`] backed by an explicit [`Runtime`].
pub(crate) struct LiveSettingsPort {
    runtime: Rc<Runtime>,
}

impl LiveSettingsPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self { runtime }
    }
}

impl SettingsPort for LiveSettingsPort {
    fn manage_vpn_profile(&self) -> BoxFuture<()> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move { vpn::manage(&runtime).await })
    }

    fn vpn_state(&self) -> VpnState {
        self.runtime
            .network()
            .vpn()
            .map_or_else(VpnState::default, |vpn| vpn.state())
    }

    fn set_vpn_enabled(&self, enabled: bool) -> BoxFuture<VpnState> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            // Provider URLs already handed to another device cannot be
            // rerouted locally. Retire pending handoffs before switching.
            if enabled && runtime.active_cast_ticket().is_some() {
                crate::kit::toast::notify(crate::kit::i18n::tr(
                    "Stop casting before turning on the VPN.",
                ));
                return runtime
                    .network()
                    .vpn()
                    .map_or_else(VpnState::default, |vpn| vpn.state());
            }
            crate::host::vpn::set_enabled(&runtime, enabled).await
        })
    }

    fn mapping_catalog(&self) -> BoxFuture<Option<Vec<Entry>>> {
        let runtime = self.runtime.clone();
        Box::pin(async move { runtime.sports_mapping_catalog().await.ok() })
    }
    fn set_mapping(
        &self,
        subject: Subject,
        target: MappingTarget,
        priority: Option<Priority>,
    ) -> BoxFuture<bool> {
        let runtime = self.runtime.clone();
        Box::pin(async move {
            runtime
                .set_sports_mapping(subject, target, priority)
                .await
                .unwrap_or(false)
        })
    }
    fn settings(&self) -> Arc<Settings> {
        self.runtime.settings()
    }

    fn set_setting(&self, key: &str, value: Value) -> Result<(), SaveError> {
        self.runtime.set_setting(key, value)
    }

    fn offer(&self, key: &str) -> Offer {
        let offer = crate::wiring::settings_offer::offer_now(key);
        if key == "general.vpn"
            && offer == Offer::Active
            && matches!(
                self.vpn_state(),
                VpnState::Unavailable | VpnState::MissingProfile
            )
        {
            Offer::ReadOnly
        } else {
            offer
        }
    }

    fn playlists(&self) -> Vec<Playlist> {
        rt_data::playlist_visibility_rows(&self.runtime)
    }

    fn toggle_playlist_enabled(&self, id: SourceId) -> BoxFuture<Result<(), bool>> {
        let saved = rt_data::toggle_playlist_visibility(&self.runtime, id);
        Box::pin(async move {
            saved
                .await
                .map(|_| ())
                .map_err(|error| error == rt_data::PlaylistVisibilityError::SettingsLocked)
        })
    }

    fn parental_has_pin(&self) -> bool {
        self.runtime.parental_has_pin()
    }

    fn parental_settings_allowed(&self) -> bool {
        self.runtime.parental_settings_allowed()
    }

    fn parental_content_closed(&self) {
        self.runtime.parental_content_closed();
    }

    fn restore_is_pending(&self) -> bool {
        self.runtime.restore_is_pending()
    }

    fn guide_status(&self) -> GuideStatus {
        self.runtime.guide_status()
    }

    fn shown_source(&self) -> Option<SourceId> {
        self.runtime.shown_source()
    }

    fn shown_sources_summary(&self) -> Option<(usize, usize, usize)> {
        let sources = self.runtime.shown_sources();
        if sources.is_empty() {
            return None;
        }
        let lines: Vec<_> = sources
            .into_iter()
            .flat_map(|source| self.runtime.source_lines(source))
            .collect();
        let on = lines.iter().filter(|l| l.source.enabled).count();
        let failed = lines
            .iter()
            .filter(|l| l.source.enabled && l.result.as_ref().is_some_and(|r| r.error.is_some()))
            .count();
        Some((lines.len(), on, failed))
    }

    fn clear_watch_history(&self) -> BoxFuture<bool> {
        Box::pin(self.runtime.clear_watch_history())
    }

    fn refresh_watch_order(&self) {
        self.runtime.refresh_watch_order();
    }

    fn update_guide_now(&self, on_done: Box<dyn FnOnce()>) -> bool {
        rt_data::update_guide_now(&self.runtime, on_done)
    }

    fn clear_guide_data(&self, on_done: Box<dyn FnOnce(bool)>) -> bool {
        rt_data::clear_guide(&self.runtime, on_done)
    }

    fn switch_all_playlists(&self) {
        rt_data::switch_all(&self.runtime);
    }

    fn refresh_all_playlists(&self) {
        rt_data::refresh_all(&self.runtime);
    }

    fn open_url(&self, url: &'static str) -> BoxFuture<bool> {
        Box::pin(open_url(url))
    }

    fn run_diagnostics(&self, create_picker: bool, pacing: Vec<String>) {
        crate::wiring::diagnostics::run(&self.runtime, create_picker, pacing);
    }

    fn system_never_matches_frame_rate(&self) -> bool {
        crate::wiring::device::display()
            .is_some_and(|d| d.preference == iptv_player_mpv::MatchPreference::Never)
    }

    fn is_linux(&self) -> bool {
        crate::host::LINUX
    }

    fn text_factor(&self) -> f32 {
        let factor = match self
            .runtime
            .settings()
            .choice(keys::FONT_SIZE, &Target::Global)
        {
            "small" => 0.9,
            "large" => 1.15,
            "extra_large" => 1.3,
            _ => 1.0,
        };
        factor * font_scale()
    }

    fn notify_raw(&self, message: &str) {
        crate::kit::toast::notify(message);
    }
}
