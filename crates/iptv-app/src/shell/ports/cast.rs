//! Live runtime and host port for [`CastStore`].

use std::rc::Rc;

use iptv_core::capabilities::FormFactor;
use iptv_core::cast::{Command, Controls, Error, Receiver, Target};
use iptv_core::playback::PlaySource;
use iptv_guide::playback::{PlaybackContext, Resolution, ResolutionAuthority};
use iptv_runtime::Runtime;
use iptv_runtime::cast::{
    Destination, ExternalPlaybackAuthorization, PairingPrompt, Prepared, Source, SourceFormat,
};
use iptv_runtime::model::{ResolveFailure, StreamPurpose};
use nsh_core::prelude::set_clipboard_text;

use crate::stores::cast::{CastChannelPlan, CastPort, FirewallKind};
use crate::stores::ports::BoxFuture;

/// The relay and timing ports the sender listens on, as the dialog and footer name them.
pub(crate) fn airplay_ports() -> (u16, u16) {
    (
        configured_port("PATINA_CAST_RELAY_PORT", 49152),
        configured_port("PATINA_AIRPLAY_TIMING_PORT", 49153),
    )
}

fn configured_port(env_var: &str, default: u16) -> u16 {
    std::env::var(env_var)
        .ok()
        .and_then(|value| value.parse::<std::num::NonZeroU16>().ok())
        .map_or(default, std::num::NonZeroU16::get)
}

pub(crate) struct LiveCastPort {
    runtime: Rc<Runtime>,
}

impl LiveCastPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self { runtime }
    }
}

impl CastPort for LiveCastPort {
    fn cast_available(&self) -> bool {
        self.runtime.cast_available()
    }

    fn network_cast_available(&self) -> bool {
        self.runtime.network_cast_available()
    }

    fn native_cast_available(&self) -> bool {
        self.runtime.native_cast_available()
    }

    fn native_cast_view(&self) -> Option<u64> {
        self.runtime.native_cast_view()
    }

    fn cast_target(&self) -> Option<(Target, String)> {
        self.runtime.cast_target()
    }

    fn cast_channel_target(&self) -> Option<iptv_core::live::ChannelTarget> {
        self.runtime.cast_channel_target()
    }

    fn cast_controls(&self) -> Option<Controls> {
        self.runtime.cast_controls()
    }

    fn active_cast_ticket(&self) -> Option<u64> {
        self.runtime.active_cast_ticket()
    }

    fn cast_intent(&self) -> u64 {
        self.runtime.cast_intent()
    }

    fn next_cast_intent(&self) -> u64 {
        self.runtime.next_cast_intent()
    }

    fn cast_intent_current(&self, ticket: u64) -> bool {
        self.runtime.cast_intent_current(ticket)
    }

    fn cancel_stream_resolution(&self, purpose: StreamPurpose) {
        self.runtime.cancel_stream_resolution(purpose);
    }

    fn cancel_pending_native_cast(&self) {
        self.runtime.cancel_pending_native_cast();
    }

    fn airplay_firewall_notice(&self) -> bool {
        crate::host::airplay_firewall_notice()
    }

    fn airplay_firewall_acknowledged(&self) -> bool {
        self.runtime.airplay_firewall_acknowledged()
    }

    fn acknowledge_airplay_firewall(&self) {
        self.runtime.acknowledge_airplay_firewall();
    }

    fn airplay_casting_enabled(&self) -> bool {
        self.runtime.settings().bool(
            iptv_settings::keys::AIRPLAY_CASTING,
            &iptv_settings::Target::Global,
        )
    }

    fn is_linux(&self) -> bool {
        crate::host::LINUX
    }

    fn is_linux_or_windows(&self) -> bool {
        crate::host::LINUX || crate::host::WINDOWS
    }

    fn is_tv(&self) -> bool {
        crate::wiring::device::host().form_factor == FormFactor::Tv
    }

    fn local_ipv4_subnet(&self) -> Option<String> {
        crate::host::local_ipv4_subnet()
    }

    fn detect_linux_firewall(&self) -> FirewallKind {
        match crate::host::detect_linux_firewall() {
            crate::host::LinuxFirewall::Ufw => FirewallKind::Ufw,
            crate::host::LinuxFirewall::Firewalld => FirewallKind::Firewalld,
            crate::host::LinuxFirewall::Unknown => FirewallKind::Unknown,
        }
    }

    fn airplay_ports(&self) -> (u16, u16) {
        airplay_ports()
    }

    fn copy_clipboard(&self, text: String) {
        drop(set_clipboard_text(text));
    }

    fn plan_channel(&self, channel: usize) -> Option<CastChannelPlan> {
        let guide = self.runtime.schedule();
        let key = guide.channel_key(channel)?;
        let (epg, local) = iptv_guide::combined::epg_channel(&*guide, channel)?;
        let authority = Runtime::playback_authority(&*guide, channel)?;
        let wall = crate::host::since_epoch().map_or(0, |d| d.as_secs() as i64);
        let resolution = epg.resolve(local, None, iptv_runtime::time::playback_clock(wall, None));
        let context = Runtime::playback_context(&*guide, channel);
        Some(CastChannelPlan {
            key,
            resolution,
            context,
            authority,
        })
    }

    fn capture_channel(&self, channel: usize) -> Option<iptv_core::live::ChannelTarget> {
        iptv_guide::combined::capture_live(&*self.runtime.schedule(), channel)
    }

    fn resolve_channel(&self, target: &iptv_core::live::ChannelTarget) -> Option<usize> {
        iptv_guide::combined::resolve_live(&*self.runtime.schedule(), target)
    }

    fn cast_receivers_progressively(
        &self,
        mut progress: Box<dyn FnMut(Vec<Receiver>)>,
    ) -> BoxFuture<Result<Vec<Receiver>, Error>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.cast_receivers_progressively(&mut progress).await })
    }

    fn authorize_cast_playback(
        &self,
        authority: ResolutionAuthority,
    ) -> BoxFuture<Option<ExternalPlaybackAuthorization>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.authorize_cast_playback(authority).await.ok().flatten() })
    }

    fn resolve_stream(
        &self,
        purpose: StreamPurpose,
        resolution: Resolution,
        context: Option<Rc<PlaybackContext>>,
    ) -> BoxFuture<Result<PlaySource, ResolveFailure>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.resolve_stream(purpose, resolution, context).await })
    }

    fn apply_user_agent(&self, headers: &mut Vec<(String, String)>) {
        self.runtime.apply_user_agent(headers);
    }

    fn viewing_cast_format(
        &self,
        source: &PlaySource,
        authority: &ResolutionAuthority,
    ) -> SourceFormat {
        self.runtime.viewing_cast_format(source, authority)
    }

    fn prepare_cast(
        &self,
        ticket: u64,
        receiver: Receiver,
        source: Source,
        authority: ResolutionAuthority,
        grant: ExternalPlaybackAuthorization,
        pairing: PairingPrompt,
    ) -> BoxFuture<Result<Box<dyn Prepared>, Error>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            rt.prepare_cast(ticket, receiver, source, &authority, grant, pairing)
                .await
        })
    }

    fn prepare_native_cast(
        &self,
        source: PlaySource,
    ) -> BoxFuture<Result<Box<dyn Prepared>, Error>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.prepare_native_cast(source).await })
    }

    fn replace_native_cast(&self) -> BoxFuture<Result<(), Error>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.replace_native_cast().await })
    }

    fn replace_network_cast(&self) -> BoxFuture<iptv_runtime::cast::CastObservation<()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.replace_network_cast().await })
    }

    fn cast_command(&self, command: Command) -> BoxFuture<iptv_runtime::cast::CastObservation<()>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.cast_command(command).await })
    }

    fn reserve_cast_viewing(&self, source: iptv_library::SourceId) -> Option<Box<dyn Send>> {
        self.runtime.reserve_cast_viewing(source)
    }

    fn load_cast(
        &self,
        ticket: u64,
        prepared: Box<dyn Prepared>,
        grant: ExternalPlaybackAuthorization,
    ) -> BoxFuture<Result<Box<dyn Prepared>, Error>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.load_cast(ticket, prepared, grant).await })
    }

    fn retire_viewing_inputs(&self, surface: usize) -> BoxFuture<()> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.retire_viewing_inputs(surface).await })
    }

    fn admit_cast(
        &self,
        ticket: u64,
        prepared: Box<dyn Prepared>,
        destination: Destination,
        claim: Box<dyn Send>,
        grant: ExternalPlaybackAuthorization,
    ) -> BoxFuture<Result<bool, Error>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move {
            rt.admit_cast(ticket, prepared, destination, claim, grant)
                .await
        })
    }

    fn flush_native_cast(&self) -> BoxFuture<()> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.flush_native_cast().await })
    }

    fn poll_cast(&self, ticket: u64) -> BoxFuture<iptv_runtime::cast::CastObservation> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.poll_cast(ticket).await })
    }

    fn forget_cast_pairing(&self, receiver: Receiver) -> BoxFuture<Result<(), Error>> {
        let rt = Rc::clone(&self.runtime);
        Box::pin(async move { rt.forget_cast_pairing(receiver).await })
    }

    fn cast_last_peer_ip(&self) -> Option<String> {
        self.runtime.cast_last_peer_ip()
    }

    fn parental_end_transfer(&self, target: &iptv_core::parental::Target) {
        self.runtime.parental_end_transfer(target);
    }
}
