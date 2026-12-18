//! Feature store for Cast, AirPlay, and receiver pairing/firewall prompts.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use iptv_core::cast::{Command, Controls, Error, NetworkProtocol, Receiver, RemoteState, Target};
use iptv_core::live::ChannelTarget;
use iptv_core::playback::PlaySource;
use iptv_guide::playback::{PlaybackContext, Resolution, ResolutionAuthority};
use iptv_nav::Action;
use iptv_presentation::cast::{
    CastButton, DestinationLook, Discovery, Effect, FirewallHelp, LocalPlaybackRestriction, Prompt,
    State,
};
use iptv_runtime::cast::{
    CastObservation, Destination, ExternalPlaybackAuthorization, PairingPrompt, PairingRequest,
    Prepared, Source, pairing_prompt,
};
use iptv_runtime::model::{ResolveFailure, StreamPurpose};
use nsh_core::prelude::*;

#[cfg(feature = "test-support")]
use crate::cast_handoff_trace::{
    CastHandoffWrite, observe_cast_publications, record_handoff_write, set_cast_busy,
    set_cast_discovering,
};
use crate::stores::ports::{BoxFuture, KeyboardPort, NoticePort, StoreNotice, TaskPort};

/// Linux firewall backend reported by the host port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FirewallKind {
    Ufw,
    Firewalld,
    Unknown,
}

/// Prepared channel metadata needed to start casting a live channel.
pub(crate) struct CastChannelPlan {
    pub(crate) key: String,
    pub(crate) resolution: Resolution,
    pub(crate) context: Option<Rc<PlaybackContext>>,
    pub(crate) authority: ResolutionAuthority,
}

/// Chooser mutations requested by [`CastStore`].
pub(crate) enum CastChooserAction {
    ShowReceivers(Vec<Receiver>, Discovery),
    OpenAirPlay,
    CloseIfCastOrAirPlay,
    Close,
}

/// Local actions offered by the destination chooser.
pub(crate) enum LocalAction {
    PlayHere,
    Cancel,
}

/// Native AirPlay host events delivered from `screens/airplay.rs`.
pub(crate) enum AirPlayEvent {
    RoutesDetected(bool),
    RoutesOpen,
    RoutesClosed,
    RouteSelected,
    LocalSelected,
    OverlayDisposed,
}

/// User actions from `screens/cast_pairing.rs` and modal key dispatch.
pub(crate) enum PairingAction {
    Key(Action),
    SetPin(String),
    Submit,
    Close,
    Forget,
    CopyFirewall,
    FinishFirewall,
    ShowAirPlaySetup,
    PlayingEnded,
}

/// Narrow runtime and host port for [`CastStore`].
pub(crate) trait CastPort {
    fn cast_available(&self) -> bool;
    fn network_cast_available(&self) -> bool;
    fn native_cast_available(&self) -> bool;
    fn native_cast_view(&self) -> Option<u64>;
    fn cast_target(&self) -> Option<(Target, String)>;
    fn cast_channel_target(&self) -> Option<ChannelTarget>;
    fn cast_controls(&self) -> Option<Controls>;
    fn active_cast_ticket(&self) -> Option<u64>;
    fn cast_intent(&self) -> u64;
    fn next_cast_intent(&self) -> u64;
    fn cast_intent_current(&self, ticket: u64) -> bool;
    fn cancel_stream_resolution(&self, purpose: StreamPurpose);
    fn cancel_pending_native_cast(&self);
    /// Drops a pending cast request: `next_cast_intent`, then the Cast
    /// `cancel_stream_resolution`, then `cancel_pending_native_cast`.
    fn cancel_pending_cast(&self) -> u64;
    fn airplay_firewall_notice(&self) -> bool;
    fn airplay_firewall_acknowledged(&self) -> bool;
    fn acknowledge_airplay_firewall(&self);
    fn airplay_casting_enabled(&self) -> bool;
    fn is_linux(&self) -> bool;
    fn is_linux_or_windows(&self) -> bool;
    fn is_tv(&self) -> bool;
    fn local_ipv4_subnet(&self) -> Option<String>;
    fn detect_linux_firewall(&self) -> FirewallKind;
    fn airplay_ports(&self) -> (u16, u16);
    fn copy_clipboard(&self, text: String);
    fn plan_channel(&self, channel: usize) -> Option<CastChannelPlan>;
    fn resolve_channel(&self, target: &ChannelTarget) -> Option<usize>;
    fn cast_receivers_progressively(
        &self,
        progress: Box<dyn FnMut(Vec<Receiver>)>,
    ) -> BoxFuture<Result<Vec<Receiver>, Error>>;
    fn authorize_cast_playback(
        &self,
        authority: ResolutionAuthority,
    ) -> BoxFuture<Option<ExternalPlaybackAuthorization>>;
    fn resolve_stream(
        &self,
        purpose: StreamPurpose,
        resolution: Resolution,
        context: Option<Rc<PlaybackContext>>,
    ) -> BoxFuture<Result<PlaySource, ResolveFailure>>;
    fn apply_user_agent(&self, headers: &mut Vec<(String, String)>);
    fn viewing_cast_format(
        &self,
        source: &PlaySource,
        authority: &ResolutionAuthority,
    ) -> iptv_runtime::cast::SourceFormat;
    fn prepare_cast(
        &self,
        ticket: u64,
        receiver: Receiver,
        source: Source,
        authority: ResolutionAuthority,
        grant: ExternalPlaybackAuthorization,
        pairing: PairingPrompt,
    ) -> BoxFuture<Result<Box<dyn Prepared>, Error>>;
    fn prepare_native_cast(
        &self,
        source: PlaySource,
    ) -> BoxFuture<Result<Box<dyn Prepared>, Error>>;
    fn replace_native_cast(&self) -> BoxFuture<Result<(), Error>>;
    fn replace_network_cast(&self) -> BoxFuture<CastObservation<()>>;
    fn cast_command(&self, command: Command) -> BoxFuture<CastObservation<()>>;
    fn reserve_cast_viewing(&self, source: iptv_library::SourceId) -> Option<Box<dyn Send>>;
    fn load_cast(
        &self,
        ticket: u64,
        prepared: Box<dyn Prepared>,
        grant: ExternalPlaybackAuthorization,
    ) -> BoxFuture<Result<Box<dyn Prepared>, Error>>;
    fn retire_viewing_inputs(&self, surface: usize) -> BoxFuture<()>;
    fn admit_cast(
        &self,
        ticket: u64,
        prepared: Box<dyn Prepared>,
        destination: Destination,
        claim: Box<dyn Send>,
        grant: ExternalPlaybackAuthorization,
    ) -> BoxFuture<Result<bool, Error>>;
    fn flush_native_cast(&self) -> BoxFuture<()>;
    fn poll_cast(&self, ticket: u64) -> BoxFuture<iptv_runtime::cast::CastObservation>;
    fn forget_cast_pairing(&self, receiver: Receiver) -> BoxFuture<Result<(), Error>>;
    fn cast_last_peer_ip(&self) -> Option<String>;
    fn parental_end_transfer(&self, target: &iptv_core::parental::Target);
}

/// Cross-feature hooks needed by [`CastStore`].
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct CastHooks {
    pub(crate) can_cast_playback: Rc<dyn Fn(bool) -> bool>,
    pub(crate) playing_channel: Rc<dyn Fn() -> Option<usize>>,
    pub(crate) main_channel_key: Rc<dyn Fn() -> Option<String>>,
    pub(crate) main_channel_target: Rc<dyn Fn() -> Option<ChannelTarget>>,
    pub(crate) is_paused: Rc<dyn Fn() -> bool>,
    pub(crate) handoff_stop_local: Rc<dyn Fn(&iptv_core::parental::Target)>,
    pub(crate) handoff_remote_key: Rc<dyn Fn(String)>,
    pub(crate) handoff_remote_channel: Rc<dyn Fn(Option<usize>)>,
    pub(crate) handoff_set_paused: Rc<dyn Fn(bool, bool)>,
    pub(crate) handoff_clear_playing: Rc<dyn Fn()>,
    pub(crate) handoff_return: Rc<dyn Fn(usize, Option<bool>)>,
    pub(crate) cancel_external_handoff: Rc<dyn Fn()>,
    pub(crate) live_target: Rc<dyn Fn(usize) -> Option<iptv_core::parental::Target>>,
    /// Whether the chooser shows Cast's receivers (tracked).
    pub(crate) is_cast_chooser_open: Rc<dyn Fn() -> bool>,
    pub(crate) chooser: Rc<dyn Fn(CastChooserAction)>,
}

struct CastDeps {
    is_main_window: bool,
    port: Rc<dyn CastPort>,
    tasks: Rc<dyn TaskPort>,
    notices: Rc<dyn NoticePort>,
    keyboard: Rc<dyn KeyboardPort>,
    hooks: CastHooks,
}

#[derive(Clone, PartialEq, Eq)]
struct Interrupted {
    channel: ChannelTarget,
    receiver: Target,
    content: iptv_core::parental::Target,
}

/// Only the main window owns network discovery. A new picker request can
/// supersede a scan before its worker has stopped writing native routes.
#[derive(Clone, Copy, Default)]
struct Scans {
    // None without a network port. Otherwise the effective AirPlay switch.
    mode: Option<bool>,
    ticket: u64,
    // A worker can still own the transport after the picker invalidates it.
    running: bool,
}

/// Per-window store for Cast, AirPlay, and receiver pairing prompts.
#[derive(Clone, Copy)]
pub(crate) struct CastStore {
    /// The window root this store was built on. A handle that outlives a
    /// caller's child owner must be tied to this one.
    pub(crate) owner: Owner,
    state: Signal<State>,
    busy: Memo<bool>,
    paused_intent: Memo<Option<bool>>,
    controls: Memo<Controls>,
    picker_open: Memo<bool>,
    discovering: Memo<bool>,
    remote: Memo<bool>,
    admitted_ticket: Stored<Option<u64>>,
    interrupted: Signal<Option<Interrupted>>,
    stopping: Stored<bool>,
    pending_control: Stored<Option<(u64, Command)>>,
    pending_local_target: Stored<Option<ChannelTarget>>,
    shown_receivers: Stored<(Discovery, Vec<Receiver>)>,
    prompt: Memo<Option<Prompt>>,
    pairing: Stored<Option<PairingRequest>>,
    airplay_routes: Signal<bool>,
    airplay_menu: Signal<u64>,
    scans: Stored<Scans>,
    cached_receivers: Stored<Vec<Receiver>>,
    evicted_receivers: Stored<HashSet<String>>,
    pending_airplay_choice: Stored<Option<(u64, Option<String>)>>,
    deps: Stored<CastDeps>,
}

const SUBNET_PLACEHOLDER: &str = "LAN_SUBNET";

pub(crate) fn firewall_source(help: &FirewallHelp) -> &str {
    help.peer_ip
        .as_deref()
        .or(help.subnet.as_deref())
        .unwrap_or(SUBNET_PLACEHOLDER)
}

pub(crate) fn firewall_commands_for(help: &FirewallHelp, firewall: FirewallKind) -> String {
    let source = firewall_source(help);
    let family = if source.contains(':') { "ipv6" } else { "ipv4" };
    let mut lines = Vec::new();
    for (port, proto) in [(help.tcp_port, "tcp"), (help.udp_port, "udp")] {
        let Some(port) = port else { continue };
        match firewall {
            FirewallKind::Ufw => lines.push(format!(
                "sudo ufw allow from {source} to any port {port} proto {proto}"
            )),
            // Permanent, like ufw, so the rule survives a reload or reboot.
            FirewallKind::Firewalld => lines.push(format!(
                "sudo firewall-cmd --permanent --add-rich-rule='rule family=\"{family}\" source address=\"{source}\" port port=\"{port}\" protocol=\"{proto}\" accept'"
            )),
            FirewallKind::Unknown => {}
        }
    }
    if matches!(firewall, FirewallKind::Firewalld) && !lines.is_empty() {
        lines.push("sudo firewall-cmd --reload".to_owned());
    }
    lines.join("\n")
}

/// Receivers found so far, followed by earlier ones that have not answered yet.
fn merge_found(mut found: Vec<Receiver>, previous: &[Receiver]) -> Vec<Receiver> {
    let missing: Vec<Receiver> = previous
        .iter()
        .filter(|receiver| !found.iter().any(|seen| seen.id == receiver.id))
        .cloned()
        .collect();
    found.extend(missing);
    found
}

// Trace the state-changing handoff lookups, rather than every render-time recovery check.
fn handoff_channel(port: &dyn CastPort, target: &ChannelTarget) -> Option<usize> {
    #[cfg(feature = "test-support")]
    record_handoff_write(CastHandoffWrite::LookupChannel);
    port.resolve_channel(target)
}

impl CastStore {
    pub(crate) fn new(
        is_main_window: bool,
        port: impl CastPort + 'static,
        tasks: impl TaskPort + 'static,
        notices: impl NoticePort + 'static,
        keyboard: impl KeyboardPort + 'static,
        hooks: CastHooks,
    ) -> Self {
        let state = signal(State::default());
        let busy = computed(move || state.with(|state| state.busy));
        let discovering = computed(move || state.with(|state| state.discovering));
        #[cfg(feature = "test-support")]
        if is_main_window {
            effect(move || {
                set_cast_busy(busy.get());
            });
            effect(move || {
                set_cast_discovering(discovering.get());
            });
            observe_cast_publications(state);
        }
        Self {
            owner: Owner::current(),
            state,
            busy,
            paused_intent: computed(move || state.with(|state| state.paused_intent)),
            controls: computed(move || state.with(|state| state.controls)),
            picker_open: computed(move || state.with(|state| state.picker_open)),
            discovering,
            remote: computed(move || state.with(|state| state.remote)),
            admitted_ticket: stored(None),
            interrupted: signal(None),
            stopping: stored(false),
            pending_control: stored(None),
            pending_local_target: stored(None),
            shown_receivers: stored((Discovery::Idle, Vec::new())),
            prompt: computed(move || state.with(State::prompt)),
            pairing: stored(None),
            airplay_routes: signal(false),
            airplay_menu: signal(0),
            scans: stored(Scans::default()),
            cached_receivers: stored(Vec::new()),
            evicted_receivers: stored(HashSet::new()),
            pending_airplay_choice: stored(None),
            deps: stored(CastDeps {
                is_main_window,
                port: Rc::new(port),
                tasks: Rc::new(tasks),
                notices: Rc::new(notices),
                keyboard: Rc::new(keyboard),
                hooks,
            }),
        }
    }

    fn port(&self) -> Rc<dyn CastPort> {
        self.deps.with(|d| Rc::clone(&d.port))
    }

    fn tasks(&self) -> Rc<dyn TaskPort> {
        self.deps.with(|d| Rc::clone(&d.tasks))
    }

    fn notices(&self) -> Rc<dyn NoticePort> {
        self.deps.with(|d| Rc::clone(&d.notices))
    }

    fn keyboard(&self) -> Rc<dyn KeyboardPort> {
        self.deps.with(|d| Rc::clone(&d.keyboard))
    }

    fn hooks(&self) -> CastHooks {
        self.deps.with(|d| d.hooks.clone())
    }

    fn is_main_window(&self) -> bool {
        self.deps.with(|d| d.is_main_window)
    }

    pub(crate) fn is_remote(&self) -> bool {
        self.remote.get()
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.busy.get()
    }

    pub(crate) fn paused_intent(&self) -> Option<bool> {
        self.paused_intent.get()
    }

    pub(crate) fn picker_open(&self) -> bool {
        self.picker_open.get()
    }

    pub(crate) fn prompt(&self) -> Option<Prompt> {
        self.prompt.get()
    }

    pub(crate) fn firewall_help(&self) -> Option<(FirewallHelp, FirewallKind)> {
        self.state
            .with(|state| state.firewall_help().cloned())
            .map(|help| (help, self.port().detect_linux_firewall()))
    }

    pub(crate) fn airplay_menu_serial(&self) -> u64 {
        self.airplay_menu.get()
    }

    pub(crate) fn native_cast_view(&self) -> Option<u64> {
        self.port().native_cast_view()
    }

    fn airplay_beside_cast(&self) -> bool {
        let port = self.port();
        port.native_cast_available() && port.network_cast_available()
    }

    fn airplay_in_use(&self) -> bool {
        self.remote.get()
            && self
                .port()
                .cast_target()
                .is_some_and(|(target, _)| target == Target::AirPlay)
    }

    /// How the play bar's Cast or AirPlay button looks. Beside AirPlay
    /// (macOS), Cast's chooser open from its button keeps the focused look,
    /// and Cast is lit for its network receivers only. A lone Cast button
    /// is never marked.
    pub(crate) fn destination(&self, button: CastButton) -> DestinationLook {
        match button {
            CastButton::AirPlay => DestinationLook {
                open: self.picker_open(),
                active: self.airplay_in_use(),
            },
            CastButton::Cast if self.airplay_beside_cast() => DestinationLook {
                open: (self.hooks().is_cast_chooser_open)(),
                active: self.is_remote() && !self.airplay_in_use(),
            },
            CastButton::Cast => DestinationLook::default(),
        }
    }

    /// Whether Cast answers the transport keys now (untracked): Play/Pause
    /// while a receiver plays (`Casting`), Stop also while a handoff is
    /// still pending (`Busy`).
    pub(crate) fn transport_owner(&self) -> Option<LocalPlaybackRestriction> {
        untracked(|| self.restriction_now())
    }

    pub(crate) fn available(&self) -> bool {
        let port = self.port();
        port.cast_available()
            && !port.is_tv()
            && self.is_main_window()
            && (self.remote.get() || (self.hooks().can_cast_playback)(self.interrupted()))
    }

    fn interrupted_channel(&self) -> Option<usize> {
        let interrupted = self.interrupted.get()?;
        let hooks = self.hooks();
        if (hooks.main_channel_key)().as_deref() != Some(interrupted.channel.key.as_str()) {
            return None;
        }
        let channel = self.port().resolve_channel(&interrupted.channel)?;
        ((hooks.live_target)(channel).as_ref() == Some(&interrupted.content)).then_some(channel)
    }

    fn castable_channel(&self) -> Option<usize> {
        let port = self.port();
        if let Some(target) = port.cast_channel_target() {
            return port.resolve_channel(&target);
        }
        let hooks = self.hooks();
        if let Some(playing) = (hooks.playing_channel)() {
            return match (hooks.main_channel_target)() {
                Some(target) => port.resolve_channel(&target),
                None => Some(playing),
            };
        }
        self.interrupted_channel()
    }

    pub(crate) fn interrupted(&self) -> bool {
        self.interrupted_channel().is_some()
    }

    pub(crate) fn clear_interruption(&self) {
        if self.interrupted.get_untracked().is_some() {
            self.interrupted.set(None);
        }
    }

    pub(crate) fn airplay_offered(&self) -> bool {
        let port = self.port();
        port.native_cast_available()
            && self.available()
            && (!port.network_cast_available()
                || port.native_cast_view().is_none()
                || self.airplay_routes.get()
                || self.picker_open.get()
                || self.airplay_in_use())
    }

    /// Read both signals even while the active receiver masks a busy change.
    fn restriction_now(&self) -> Option<LocalPlaybackRestriction> {
        iptv_presentation::cast::local_playback_restriction(self.remote.get(), self.busy.get())
    }

    /// Query local-playback restriction (reactive when `notify` is false) or
    /// refuse untracked with the standard notice when `notify` is true.
    pub(crate) fn local_playback_restriction(
        &self,
        notify: bool,
    ) -> Option<LocalPlaybackRestriction> {
        if notify {
            let restriction = untracked(|| self.restriction_now());
            if restriction.is_some() {
                self.notices().notify(StoreNotice::CastLocalBlocked);
            }
            restriction
        } else {
            self.restriction_now()
        }
    }

    pub(crate) fn supports(&self, command: Command) -> bool {
        !self.remote.get() || self.controls.with(|controls| controls.supports(command))
    }

    pub(crate) fn destination_selected(&self, value: &str) -> bool {
        if let Some(connecting) = self.state.with(|state| state.connecting.clone()) {
            return value == connecting;
        }
        match self.port().cast_target() {
            None => value == "local" && !self.interrupted(),
            Some((Target::Network(receiver), _)) => value == receiver.id,
            Some((Target::AirPlay, _)) => false,
        }
    }

    fn hold_paused(&self, paused: bool) -> bool {
        if !self.busy.get_untracked() {
            return false;
        }
        self.state
            .update(|state| state.paused_intent = Some(paused));
        self.remote.get_untracked()
    }

    pub(crate) fn bump_airplay_menu(&self) {
        self.airplay_menu.update(|n| *n += 1);
    }

    // Only Linux and Windows use the AirPlay preference for network
    // discovery. Other platforms have a fixed protocol set.
    fn scan_mode(&self) -> Option<bool> {
        let port = self.port();
        port.network_cast_available()
            .then(|| port.is_linux_or_windows() && port.airplay_casting_enabled())
    }

    pub(crate) fn open(&self) {
        if !self.is_main_window() {
            return;
        }
        let mode = self.scan_mode();
        let scans = self.scans.get();
        if scans.mode == mode && self.discovering.get_untracked() {
            if !untracked(|| (self.hooks().is_cast_chooser_open)()) {
                self.publish_receivers(self.shown_receivers.get().1, Discovery::Looking);
            }
            return;
        }

        // Changing the native client discards its routes. Even a failed
        // replacement means the previous completed list is no longer usable.
        if scans.mode != mode {
            self.cached_receivers.replace(Vec::new());
        }
        let discover = mode.is_some();
        self.scans.with(|s| {
            s.mode = mode;
            s.ticket += 1;
            s.running = s.running || discover;
        });
        self.state.update(|state| state.discovering = discover);
        self.publish_receivers(
            self.cached_receivers.get(),
            if discover {
                Discovery::Looking
            } else {
                Discovery::Idle
            },
        );
        if discover {
            self.evicted_receivers.replace(HashSet::new());
            if !scans.running {
                self.tasks().spawn(Box::pin(self.run_scans()));
            }
        }
    }

    fn showing_receivers(&self) -> bool {
        untracked(|| (self.hooks().is_cast_chooser_open)()) && untracked(|| self.available())
    }

    // Await the actual scan even after invalidation. Dropping the runtime
    // join would detach the worker, which could overwrite the next routes.
    async fn run_scans(self) {
        while self.owner.is_live() {
            let scans = self.scans.get();
            if scans.mode.is_none() || !untracked(|| (self.hooks().is_cast_chooser_open)()) {
                break;
            }
            if scans.mode != self.scan_mode() {
                self.open();
                continue;
            }
            if !untracked(|| self.available()) {
                self.publish_receivers(Vec::new(), Discovery::Idle);
                break;
            }
            let result = self
                .port()
                .cast_receivers_progressively(Box::new(move |found| {
                    if self.owner.is_live()
                        && self.discovering.get_untracked()
                        && self.scans.get().ticket == scans.ticket
                        && self.scan_mode() == scans.mode
                        && self.showing_receivers()
                    {
                        self.publish_receivers(
                            self.cached_receivers
                                .with(|cached| merge_found(found, cached)),
                            Discovery::Looking,
                        );
                    }
                }))
                .await;
            if !self.owner.is_live() {
                return;
            }
            if self.scans.get().ticket != scans.ticket {
                // A reopen requested a different mode. Only the latest
                // request can start, and only while its picker remains open.
                continue;
            }
            if self.scan_mode() != scans.mode {
                if self.showing_receivers() {
                    self.open();
                    continue;
                }
                self.cached_receivers.replace(Vec::new());
                break;
            }
            match result {
                Ok(mut receivers) => {
                    self.evicted_receivers.with(|evicted| {
                        receivers.retain(|receiver| !evicted.contains(&receiver.id));
                    });
                    self.cached_receivers.replace(receivers.clone());
                    if self.showing_receivers() {
                        self.publish_receivers(receivers, Discovery::Complete);
                    }
                }
                Err(error) if self.showing_receivers() => {
                    let discovery = if error == Error::Cancelled {
                        Discovery::Idle
                    } else {
                        Discovery::Failed
                    };
                    self.publish_receivers(self.shown_receivers.get().1, discovery);
                }
                Err(_) => {}
            }
            break;
        }
        if self.owner.is_live() {
            self.scans.with(|s| s.running = false);
            self.state.update(|state| state.discovering = false);
        }
    }

    fn evict_receiver(&self, receiver: &Receiver) {
        self.cached_receivers
            .with(|cached| cached.retain(|entry| entry.id != receiver.id));
        let evicted = self.evicted_receivers.with(|evicted| {
            let mut evicted = evicted.clone();
            evicted.insert(receiver.id.clone());
            evicted
        });
        self.evicted_receivers.replace(evicted);
    }

    fn publish_receivers(&self, mut receivers: Vec<Receiver>, discovery: Discovery) {
        self.evicted_receivers.with(|evicted| {
            receivers.retain(|receiver| !evicted.contains(&receiver.id));
        });
        if let Some(Interrupted {
            receiver: Target::Network(lost),
            ..
        }) = self.interrupted.get_untracked()
            && let Some(index) = receivers
                .iter()
                .position(|r| r.id == lost.id && r.protocol == lost.protocol)
        {
            let receiver = receivers.remove(index);
            receivers.insert(0, receiver);
        }
        self.shown_receivers.replace((discovery, receivers.clone()));
        (self.hooks().chooser)(CastChooserAction::ShowReceivers(receivers, discovery));
    }

    pub(crate) fn local_action(&self, action: LocalAction) {
        if matches!(action, LocalAction::Cancel) && untracked(|| self.interrupted()) {
            self.port().cancel_pending_cast();
        } else {
            self.play_here();
        }
    }

    fn play_here(&self) {
        if self.busy.get_untracked() {
            let port = self.port();
            port.cancel_stream_resolution(StreamPurpose::Cast);
            let target = port
                .cast_channel_target()
                .or_else(|| self.interrupted.get_untracked().map(|i| i.channel))
                .or_else(|| untracked(|| (self.hooks().main_channel_target)()));
            let ticket = if self.remote.get_untracked() {
                port.cast_intent()
            } else {
                let ticket = port.next_cast_intent();
                port.cancel_pending_native_cast();
                ticket
            };
            self.pending_local_target.replace(target);
            self.state.update(|state| {
                state.local_pending = Some(ticket);
                state.connecting = None;
            });
        } else if self.remote.get_untracked() {
            self.control(Command::Stop, true);
        } else if let Some(channel) = untracked(|| self.interrupted_channel()) {
            (self.hooks().handoff_return)(channel, None);
        }
    }

    pub(crate) fn select(&self, receiver: Receiver) {
        let port = self.port();
        if port.cast_target().is_some_and(
            |(target, _)| matches!(target, Target::Network(current) if current.id == receiver.id),
        ) {
            return;
        }
        if receiver.protocol == NetworkProtocol::AirPlay
            && port.airplay_firewall_notice()
            && !self.busy.get_untracked()
            && !port.airplay_firewall_acknowledged()
            && untracked(|| self.castable_channel()).is_some()
        {
            self.show_airplay_setup(Some(receiver));
            return;
        }
        if let Some(channel) = untracked(|| self.castable_channel()) {
            self.start(channel, Target::Network(receiver));
        }
    }

    pub(crate) fn select_airplay(&self) {
        let port = self.port();
        if port.native_cast_available()
            && !self.busy.get_untracked()
            && !port
                .cast_target()
                .is_some_and(|(target, _)| target == Target::AirPlay)
            && let Some(channel) = untracked(|| self.castable_channel())
        {
            self.start(channel, Target::AirPlay);
        }
    }

    pub(crate) fn change(&self, channel: usize) -> bool {
        if let Some((receiver, _)) = self.port().cast_target() {
            self.start(channel, receiver);
            true
        } else {
            false
        }
    }

    pub(crate) fn set_paused(&self, paused: bool) -> bool {
        if untracked(|| self.interrupted()) {
            if !paused && !self.busy.get_untracked() {
                self.play_here();
            }
            return true;
        }
        if self.hold_paused(paused) {
            return true;
        }
        if !self.remote.get_untracked() {
            return false;
        }
        let command = if paused {
            Command::Pause
        } else {
            Command::Play
        };
        if untracked(|| (self.hooks().is_paused)()) != paused
            && untracked(|| self.supports(command))
        {
            self.control(command, false);
        }
        true
    }

    pub(crate) fn stop(&self) {
        self.clear_interruption();
        self.port().cancel_stream_resolution(StreamPurpose::Cast);
        self.control(Command::Stop, false);
    }

    pub(crate) fn volume(&self, command: Command) -> bool {
        if !self.remote.get_untracked() {
            return false;
        }
        if untracked(|| self.supports(command)) {
            let store = *self;
            let port = self.port();
            let notices = self.notices();
            self.tasks().spawn(Box::pin(async move {
                if let Err(error) = port.cast_command(command).await.result
                    && store.owner.is_live()
                {
                    notices.notify(StoreNotice::CastError(error));
                }
            }));
        }
        true
    }

    pub(crate) fn airplay_event(&self, event: AirPlayEvent) -> Option<bool> {
        if matches!(event, AirPlayEvent::OverlayDisposed) {
            if self.owner.is_live() && untracked(|| self.picker_open.try_get()).unwrap_or(false) {
                self.state.update(|state| state.picker_open = false);
            }
            return None;
        }
        if !self.owner.is_live() {
            return None;
        }
        let port = self.port();
        let hooks = self.hooks();
        match event {
            AirPlayEvent::RoutesDetected(detected) => {
                if self.airplay_routes.get_untracked() != detected {
                    self.airplay_routes.set(detected);
                }
                None
            }
            AirPlayEvent::RoutesOpen => {
                self.pending_airplay_choice.replace(Some((
                    port.cast_intent(),
                    untracked(|| (hooks.main_channel_key)()),
                )));
                self.state.update(|state| state.picker_open = true);
                None
            }
            AirPlayEvent::RoutesClosed => {
                self.state.update(|state| state.picker_open = false);
                if !self.busy.get_untracked() {
                    (hooks.chooser)(CastChooserAction::Close);
                }
                None
            }
            AirPlayEvent::RouteSelected => {
                let valid =
                    self.pending_airplay_choice
                        .replace(None)
                        .is_some_and(|(ticket, channel)| {
                            port.cast_intent_current(ticket)
                                && channel.is_some()
                                && channel == untracked(|| (hooks.main_channel_key)())
                                && untracked(|| self.available())
                        });
                let started = if valid && !self.busy.get_untracked() {
                    self.select_airplay();
                    self.busy.get_untracked()
                } else {
                    false
                };
                Some(started)
            }
            AirPlayEvent::LocalSelected => {
                let opened = self.pending_airplay_choice.replace(None);
                if !untracked(|| self.interrupted())
                    || opened.is_some_and(|(ticket, key)| {
                        port.cast_intent_current(ticket)
                            && key == untracked(|| (hooks.main_channel_key)())
                    })
                {
                    self.play_here();
                }
                None
            }
            AirPlayEvent::OverlayDisposed => None,
        }
    }

    pub(crate) fn pairing_action(&self, action: PairingAction) {
        match action {
            PairingAction::Key(key) => self.handle_pairing_key(key),
            PairingAction::SetPin(text) => {
                self.state.update(|state| state.set_pin(&text));
            }
            PairingAction::Submit => self.submit_pin(),
            PairingAction::Close => self.close_pairing(),
            PairingAction::Forget => self.forget_pairing(),
            PairingAction::CopyFirewall => self.copy_firewall_commands(),
            PairingAction::FinishFirewall => {
                if let Some(receiver) = self.finish_firewall_help() {
                    self.select(receiver);
                }
            }
            PairingAction::ShowAirPlaySetup => self.show_airplay_setup(None),
            PairingAction::PlayingEnded => {
                let continues = self.state.with_untracked(|state| {
                    state.firewall_help().is_some_and(|h| h.then.is_some())
                });
                if continues {
                    self.close_pairing();
                }
            }
        }
    }

    fn handle_pairing_key(&self, action: Action) {
        if let Some(Prompt::Forget { selected, .. }) = self.prompt.get_untracked() {
            match action {
                Action::MoveLeft | Action::MoveRight => self
                    .state
                    .update(|state| state.select_forget(action == Action::MoveRight)),
                Action::Select if selected => self.forget_pairing(),
                Action::Select | Action::Back | Action::ShowMenu => self.close_pairing(),
                _ => {}
            }
            return;
        }
        if let Some(Prompt::Firewall { copy_selected }) = self.prompt.get_untracked() {
            match action {
                Action::MoveLeft | Action::MoveRight => self
                    .state
                    .update(|state| state.select_firewall_copy(action == Action::MoveLeft)),
                Action::Select if copy_selected => self.copy_firewall_commands(),
                Action::Select => {
                    if let Some(receiver) = self.finish_firewall_help() {
                        self.select(receiver);
                    }
                }
                Action::Back | Action::ShowMenu => self.close_pairing(),
                _ => {}
            }
            return;
        }
        match action {
            Action::Back | Action::ShowMenu => self.close_pairing(),
            Action::Select => self.submit_pin(),
            _ => {}
        }
    }

    fn start_pairing_prompt(&self, ticket: u64) -> PairingPrompt {
        let (prompt, request) = pairing_prompt();
        let store = *self;
        let port = self.port();
        self.tasks().spawn(Box::pin(async move {
            if let Ok(request) = request.await
                && store.owner.is_live()
                && port.cast_intent_current(ticket)
                && store.busy.try_get() == Some(true)
            {
                store.pairing.replace(Some(request));
                store.state.update(|state| state.open_pin(ticket));
            }
        }));
        prompt
    }

    fn offer_forget(&self, ticket: u64, receiver: Receiver, reason: Error) {
        self.pairing.replace(None);
        self.state
            .update(|state| state.offer_forget(ticket, receiver, reason));
    }

    fn show_airplay_setup(&self, then: Option<Receiver>) {
        let port = self.port();
        let (tcp_port, udp_port) = port.airplay_ports();
        let subnet = port.local_ipv4_subnet();
        let firewall = port.detect_linux_firewall();
        self.pairing.replace(None);
        let mut help = FirewallHelp {
            peer_ip: None,
            tcp_port: Some(tcp_port),
            udp_port: Some(udp_port),
            subnet,
            copy_selected: true,
            then,
        };
        help.copy_selected = !firewall_commands_for(&help, firewall).is_empty();
        self.state.update(|state| state.open_firewall_help(help));
    }

    fn show_firewall_blocked(&self, peer_ip: String, tcp_port: Option<u16>, udp_port: Option<u16>) {
        self.pairing.replace(None);
        self.state.update(|state| {
            state.open_firewall_help(FirewallHelp {
                peer_ip: Some(peer_ip),
                tcp_port,
                udp_port,
                subnet: None,
                copy_selected: true,
                then: None,
            });
        });
    }

    fn copy_firewall_commands(&self) {
        let port = self.port();
        let firewall = port.detect_linux_firewall();
        let commands = self.state.with_untracked(|state| {
            state
                .firewall_help()
                .map(|help| firewall_commands_for(help, firewall))
        });
        if let Some(commands) = commands
            && !commands.is_empty()
        {
            port.copy_clipboard(commands);
            self.notices()
                .notify(StoreNotice::CastCopiedFirewallCommand);
        }
    }

    fn finish_firewall_help(&self) -> Option<Receiver> {
        let help = self
            .state
            .with_untracked(|state| state.firewall_help().cloned());
        self.close_pairing();
        let help = help?;
        if help.peer_ip.is_none() {
            self.port().acknowledge_airplay_firewall();
        }
        help.then
    }

    fn close_pairing_for(&self, ticket: u64) {
        if untracked(|| self.prompt.try_get()).is_some()
            && self.state.with_untracked(State::pairing_ticket) == Some(ticket)
        {
            self.close_pairing();
        }
    }

    fn close_pairing(&self) {
        self.pairing.replace(None);
        self.state.update(State::close_pairing);
        self.keyboard().dismiss_keyboard();
    }

    fn submit_pin(&self) {
        if self.prompt.get_untracked() != Some(Prompt::Pin) {
            return;
        }
        let mut effect = None;
        self.state.update(|state| effect = state.submit_pin());
        let Some(Effect::SubmitPin { ticket, pin }) = effect else {
            self.notices().notify(StoreNotice::CastEnterFourDigits);
            return;
        };
        if let Some(request) = self.pairing.replace(None) {
            self.close_pairing();
            if self.port().cast_intent_current(ticket) {
                let _ = request.submit(pin);
            }
        }
    }

    fn forget_pairing(&self) {
        if self.busy.get_untracked() {
            return;
        }
        let Some((ticket, receiver)) = self.state.with_untracked(State::forget_receiver) else {
            return;
        };
        self.close_pairing();
        let port = self.port();
        if !port.cast_intent_current(ticket) {
            return;
        }
        self.state.update(|state| state.busy = true);
        let store = *self;
        let notices = self.notices();
        self.tasks().spawn(Box::pin(async move {
            let result = port.forget_cast_pairing(receiver).await;
            if store.owner.is_live() && store.busy.try_get().is_some() {
                store.state.update(|state| state.busy = false);
                if result.is_err() {
                    notices.notify(StoreNotice::CastForgetPairingFailed);
                }
                store.finish_pending_stop();
            }
        }));
    }

    fn pending_stop_current(&self) -> bool {
        let port = self.port();
        self.state
            .with_untracked(|state| state.stop_pending)
            .is_some_and(|ticket| port.cast_intent_current(ticket))
    }

    fn pending_local_current(&self) -> bool {
        let port = self.port();
        self.state
            .with_untracked(|state| state.local_pending)
            .is_some_and(|ticket| port.cast_intent_current(ticket))
    }

    fn cancel_replacement(&self) {
        let port = self.port();
        let stop_requested = self.pending_stop_current();
        let ticket = port.cancel_pending_cast();
        self.pending_local_target.replace(None);
        self.state.update(|state| {
            state.stop_pending = stop_requested.then_some(ticket);
            state.local_pending = None;
            state.paused_intent = None;
        });
        self.clear_interruption();
    }

    /// Gives back the per-use unlock a start activated for `target` when the
    /// start did not reach the receiver, unless the channel still plays here
    /// under it.
    fn release_unlock(&self, target: &iptv_core::parental::Target) {
        let hooks = self.hooks();
        let plays_here = untracked(|| (hooks.playing_channel)())
            .is_some_and(|channel| (hooks.live_target)(channel).as_ref() == Some(target));
        if !plays_here {
            self.port().parental_end_transfer(target);
        }
    }

    fn start(&self, channel: usize, receiver: Target) {
        if self.busy.get_untracked() {
            return;
        }
        let port = self.port();
        let hooks = self.hooks();
        let notices = self.notices();
        let airplay = receiver == Target::AirPlay;
        let Some(plan) = port.plan_channel(channel) else {
            if let Some(target) = (hooks.live_target)(channel) {
                self.release_unlock(&target);
            }
            return;
        };
        let Some(target) = (hooks.live_target)(channel) else {
            return;
        };
        (hooks.cancel_external_handoff)();
        let plan_target = plan.authority.channel_target(plan.key.clone());
        let previous = port
            .cast_channel_target()
            .or_else(|| untracked(|| (hooks.main_channel_target)()));
        let old_paused = untracked(|| (hooks.is_paused)());
        let recovering = untracked(|| self.interrupted_channel()) == Some(channel);
        let ticket = port.next_cast_intent();
        let port_check = Rc::clone(&port);
        let current = move || port_check.cast_intent_current(ticket);
        self.state.update(|state| {
            state.busy = true;
            state.provider_stop_unconfirmed = false;
            state.connecting = match &receiver {
                Target::Network(network) => Some(network.id.clone()),
                Target::AirPlay => None,
            };
        });
        if let Target::Network(network) = &receiver {
            notices.notify(StoreNotice::CastConnecting(network.name.clone()));
        }
        if airplay && port.native_cast_view().is_none() {
            (hooks.chooser)(CastChooserAction::OpenAirPlay);
        }
        let store = *self;
        self.tasks().spawn(Box::pin(async move {
            let mut retired = false;
            let mut transferred = false;
            let mut evict_unavailable = false;
            let result = async {
                let check = || async {
                    if !store.owner.is_live() {
                        return Err(Error::Cancelled);
                    }
                    let grant = port.authorize_cast_playback(plan.authority.clone()).await;
                    if !store.owner.is_live() || (!current() && !store.pending_stop_current()) {
                        return Err(Error::Cancelled);
                    }
                    let grant = grant.ok_or(Error::Denied)?;
                    if !current() || !grant.is_current() {
                        return Err(Error::Denied);
                    }
                    Ok(grant)
                };
                check().await?;
                if !current() || store.pending_stop_current() || store.pending_local_current() {
                    return Err(Error::Cancelled);
                }
                let mut source = port
                    .resolve_stream(StreamPurpose::Cast, plan.resolution, plan.context)
                    .await
                    .map_err(|failure| match failure {
                        ResolveFailure::Cancelled => Error::Cancelled,
                        ResolveFailure::Unavailable => Error::Unsupported,
                        ResolveFailure::Network
                        | ResolveFailure::TimedOut
                        | ResolveFailure::Portal(_) => Error::Unavailable,
                    })?;
                // A network receiver is checked again just below with only
                // a header edit between, so the first check would repeat it.
                if !matches!(receiver, Target::Network(_)) {
                    check().await?;
                }
                port.apply_user_agent(&mut source.headers);
                let prepared = if let Target::Network(network) = &receiver {
                    let grant = check().await?;
                    let pairing = store.start_pairing_prompt(ticket);
                    let prepared = port
                        .prepare_cast(
                            ticket,
                            network.clone(),
                            Source {
                                media: source.clone(),
                                format: port.viewing_cast_format(&source, &plan.authority),
                            },
                            plan.authority.clone(),
                            grant,
                            pairing,
                        )
                        .await;
                    if store.owner.is_live() {
                        store.close_pairing_for(ticket);
                    }
                    let prepared = prepared.inspect_err(|error| {
                        evict_unavailable = *error == Error::Unavailable;
                    })?;
                    Some(prepared)
                } else {
                    None
                };
                if let Some((current_target, _)) = port.cast_target() {
                    // Replacing the cast in progress stops it, which is
                    // seen by the viewer: check first. With nothing to
                    // replace, the check before the load follows at once.
                    if prepared.is_some() {
                        check().await?;
                    }
                    store.stopping.replace(true);
                    let observed = if airplay && current_target == Target::AirPlay {
                        CastObservation {
                            result: port.replace_native_cast().await,
                            viewer_stopped: false,
                        }
                    } else if matches!(
                        (&current_target, &receiver),
                        (Target::Network(old), Target::Network(new)) if old.id == new.id
                    ) {
                        port.replace_network_cast().await
                    } else {
                        port.cast_command(Command::Stop).await
                    };
                    if store.owner.is_live() {
                        store.stopping.replace(false);
                        if observed.viewer_stopped {
                            store.cancel_replacement();
                        }
                        if observed.result == Err(Error::ProviderStopUnconfirmed)
                            || (observed.viewer_stopped
                                && port.cast_target().is_none()
                                && store.remote.get_untracked())
                        {
                            store.state.update(|state| state.remote = false);
                            (hooks.handoff_clear_playing)();
                        }
                    }
                    match observed.result {
                        Err(Error::StopUnconfirmed) => {
                            notices.notify(StoreNotice::CastError(Error::StopUnconfirmed));
                        }
                        Err(Error::ProviderStopUnconfirmed) => {
                            return Err(Error::ProviderStopUnconfirmed);
                        }
                        result if !observed.viewer_stopped => result?,
                        _ => {}
                    }
                    if observed.viewer_stopped {
                        return Err(Error::Cancelled);
                    }
                    retired = true;
                    if store.owner.is_live() {
                        store.state.update(|state| state.remote = false);
                    }
                }
                let prepared = match prepared {
                    Some(prepared) => prepared,
                    None => port.prepare_native_cast(source).await?,
                };
                let grant = check().await?;
                let claim = port
                    .reserve_cast_viewing(iptv_library::SourceId(plan.authority.source()))
                    .ok_or(Error::Busy)?;
                if store.owner.is_live() {
                    (hooks.handoff_set_paused)(true, false);
                    #[cfg(feature = "test-support")]
                    record_handoff_write(CastHandoffWrite::PauseForLoad);
                }
                let prepared = port.load_cast(ticket, prepared, grant).await?;
                check().await?;
                if store.owner.is_live() {
                    (hooks.handoff_stop_local)(&target);
                    #[cfg(feature = "test-support")]
                    record_handoff_write(CastHandoffWrite::StopLocal);
                }
                transferred = true;
                retired = true;
                port.retire_viewing_inputs(0).await;
                let grant = check().await?;
                let paused = port
                    .admit_cast(
                        ticket,
                        prepared,
                        Destination {
                            receiver: receiver.clone(),
                            key: plan.key.clone(),
                            authority: plan.authority.clone(),
                        },
                        claim,
                        grant,
                    )
                    .await
                    .inspect_err(|error| {
                        evict_unavailable = *error == Error::Unavailable;
                    })?;
                if !current() {
                    if port.cast_command(Command::Stop).await.result.is_err()
                        && store.owner.is_live()
                    {
                        store.monitor(ticket, None);
                    }
                    transferred = false;
                    return Err(Error::Denied);
                }
                if store.owner.is_live() {
                    (hooks.handoff_remote_key)(plan.key.clone());
                    (hooks.handoff_remote_channel)(handoff_channel(port.as_ref(), &plan_target));
                    store.state.update(|state| {
                        state.controls = port.cast_controls().unwrap_or(Controls::NONE);
                    });
                    #[cfg(feature = "test-support")]
                    record_handoff_write(CastHandoffWrite::RemoteControls);
                    store.admitted_ticket.replace(Some(ticket));
                    store.clear_interruption();
                    store.state.update(|state| state.remote = true);
                    #[cfg(feature = "test-support")]
                    record_handoff_write(CastHandoffWrite::RemoteActive);
                    (hooks.handoff_set_paused)(paused, false);
                    store.monitor(
                        ticket,
                        Some(Interrupted {
                            channel: plan_target.clone(),
                            receiver: receiver.clone(),
                            content: target.clone(),
                        }),
                    );
                }
                Ok(())
            }
            .await;
            if airplay && result.is_err() {
                port.flush_native_cast().await;
            }
            if !store.owner.is_live() {
                if transferred && result.is_err() {
                    port.parental_end_transfer(&target);
                }
                return;
            }
            store.state.update(|state| {
                state.busy = false;
                state.connecting = None;
            });
            if let Err(e) = result {
                if evict_unavailable && let Target::Network(ref unavailable) = receiver {
                    store.evict_receiver(unavailable);
                }
                let returning_local = store.pending_local_current();
                if matches!(e, Error::PairingIdentityChanged | Error::PairingInvalid)
                    && current()
                    && let Target::Network(receiver) = receiver
                {
                    store.offer_forget(ticket, receiver, e);
                } else if !returning_local || e == Error::ProviderStopUnconfirmed {
                    notices.notify(StoreNotice::CastError(e));
                    if port.is_linux()
                        && current()
                        && let Some(peer_ip) = port.cast_last_peer_ip()
                    {
                        match e {
                            Error::NoRequest { relay_port } => {
                                store.show_firewall_blocked(peer_ip, Some(relay_port), None);
                            }
                            Error::AirPlayTiming { port: timing_port } => {
                                store.show_firewall_blocked(peer_ip, None, Some(timing_port));
                            }
                            _ => {}
                        }
                    }
                }

                if retired && (store.pending_stop_current() || e == Error::ProviderStopUnconfirmed)
                {
                    (hooks.handoff_clear_playing)();
                } else if current() || returning_local {
                    (hooks.handoff_set_paused)(old_paused, false);
                    #[cfg(feature = "test-support")]
                    record_handoff_write(CastHandoffWrite::RestorePauseAfterFailure(old_paused));
                    if retired && !recovering && !untracked(|| store.interrupted()) {
                        let resolved = previous
                            .as_ref()
                            .and_then(|target| handoff_channel(port.as_ref(), target));
                        (hooks.handoff_clear_playing)();
                        if returning_local {
                            store.pending_local_target.replace(None);
                            store.state.update(|state| state.local_pending = None);
                        }
                        if let Some(ch) = resolved {
                            (hooks.handoff_return)(ch, Some(old_paused));
                            #[cfg(feature = "test-support")]
                            record_handoff_write(CastHandoffWrite::ReturnAfterFailure(ch));
                            if transferred
                                && untracked(|| (hooks.playing_channel)()) == Some(ch)
                                && (hooks.live_target)(ch).as_ref() == Some(&target)
                            {
                                transferred = false;
                            }
                        }
                    }
                }
                if e == Error::ProviderStopUnconfirmed {
                    store.clear_interruption();
                    store
                        .state
                        .update(|state| state.provider_stop_unconfirmed = true);
                }
                if transferred {
                    port.parental_end_transfer(&target);
                } else if current() {
                    // The start failed before the receiver had it: a per-use
                    // unlock its admission activated (a PIN entered for it)
                    // goes with it, so the next try asks again.
                    store.release_unlock(&target);
                }
            }
            (hooks.chooser)(CastChooserAction::CloseIfCastOrAirPlay);
            store.finish_pending_stop();
        }));
    }

    fn monitor(&self, ticket: u64, interrupted: Option<Interrupted>) {
        let store = *self;
        let port = self.port();
        let tasks = self.tasks();
        let notices = self.notices();
        let hooks = self.hooks();
        let _timer = set_timeout(Duration::from_secs(3), move || {
            if !store.owner.is_live() || port.active_cast_ticket() != Some(ticket) {
                return;
            }
            tasks.spawn(Box::pin(async move {
                let observed = port.poll_cast(ticket).await;
                match observed.result {
                    ended @ (Ok(RemoteState::Ended)
                    | Err(Error::StopUnconfirmed | Error::ProviderStopUnconfirmed))
                        if store.owner.is_live()
                            && port.cast_target().is_none()
                            && store.admitted_ticket.with(|active| *active == Some(ticket))
                            && store.remote.get_untracked() =>
                    {
                        let unconfirmed = ended == Err(Error::ProviderStopUnconfirmed);
                        let release_command = !store.pending_stop_current()
                            && (!store.pending_local_current() || observed.viewer_stopped)
                            && store.pending_control.with(|pending| {
                                pending.is_some_and(|(owner, cmd)| {
                                    owner == ticket && cmd != Command::Stop
                                })
                            });
                        batch(|| {
                            if release_command {
                                store.pending_control.replace(None);
                            }
                            if observed.viewer_stopped || unconfirmed {
                                store.cancel_replacement();
                            }
                            if !unconfirmed
                                && !observed.viewer_stopped
                                && !store.stopping.with(|stopping| *stopping)
                                && !store.pending_stop_current()
                            {
                                store.record_interruption(interrupted);
                            }
                            store.state.update(|state| {
                                state.remote = false;
                                state.provider_stop_unconfirmed = unconfirmed;
                                if release_command {
                                    state.busy = false;
                                    state.paused_intent = None;
                                }
                            });
                            (hooks.handoff_clear_playing)();
                            if observed.viewer_stopped {
                                (hooks.chooser)(CastChooserAction::CloseIfCastOrAirPlay);
                            }
                        });
                        if let Err(error) = ended {
                            notices.notify(StoreNotice::CastError(error));
                        }
                    }
                    Ok(state) => {
                        if store.owner.is_live() && port.active_cast_ticket() == Some(ticket) {
                            if let Some(controls) = port.cast_controls() {
                                store.state.update(|state| state.controls = controls);
                            }
                            if matches!(state, RemoteState::Playing | RemoteState::Paused) {
                                (hooks.handoff_set_paused)(state == RemoteState::Paused, false);
                            }
                            store.monitor(ticket, interrupted);
                        }
                    }
                    Err(_)
                        if store.owner.is_live() && port.active_cast_ticket() == Some(ticket) =>
                    {
                        store.monitor(ticket, interrupted);
                    }
                    Err(_) => {}
                }
            }));
        });
    }

    fn record_interruption(&self, interrupted: Option<Interrupted>) {
        self.pending_airplay_choice.replace(None);
        if let Some(Interrupted {
            receiver: Target::Network(lost),
            ..
        }) = &interrupted
        {
            self.evict_receiver(lost);
        }
        self.interrupted.set(interrupted);
        if untracked(|| (self.hooks().is_cast_chooser_open)()) {
            let (discovery, receivers) = self.shown_receivers.get();
            self.publish_receivers(receivers, discovery);
        }
    }

    fn control(&self, command: Command, resume_local: bool) {
        let paused = match command {
            Command::Pause => Some(true),
            Command::Play => Some(false),
            _ => None,
        };
        let port = self.port();
        if self.busy.get_untracked() {
            if command == Command::Stop && !resume_local {
                port.cancel_stream_resolution(StreamPurpose::Cast);
                self.state
                    .update(|state| state.stop_pending = Some(port.cast_intent()));
            }
            return;
        }
        let Some(return_target) = port.cast_channel_target() else {
            return;
        };
        let Some(ticket) = port.active_cast_ticket() else {
            return;
        };
        self.pending_control.replace(Some((ticket, command)));
        self.stopping.replace(command == Command::Stop);
        self.state.update(|state| {
            state.busy = true;
            if paused.is_some() {
                state.paused_intent = paused;
            }
        });
        let store = *self;
        let notices = self.notices();
        let hooks = self.hooks();
        self.tasks().spawn(Box::pin(async move {
            let observed = port.cast_command(command).await;
            let result = observed.result;
            if !store.owner.is_live() {
                return;
            }
            if !store
                .pending_control
                .with(|pending| *pending == Some((ticket, command)))
            {
                #[cfg(feature = "test-support")]
                record_handoff_write(CastHandoffWrite::DiscardedControlReply);
                return;
            }
            store.pending_control.replace(None);
            store.stopping.replace(false);
            store.state.update(|state| {
                state.busy = false;
                if observed.viewer_stopped {
                    state.local_pending = None;
                }
                if paused.is_some() && state.paused_intent == paused {
                    state.paused_intent = None;
                }
            });
            if observed.viewer_stopped {
                store.pending_local_target.replace(None);
            }
            match result {
                Ok(()) | Err(Error::StopUnconfirmed | Error::ProviderStopUnconfirmed)
                    if command == Command::Stop =>
                {
                    if store.remote.get_untracked()
                        && let Err(error) = result
                    {
                        notices.notify(StoreNotice::CastError(error));
                    }
                    store.state.update(|state| {
                        state.remote = false;
                        state.provider_stop_unconfirmed |=
                            result == Err(Error::ProviderStopUnconfirmed);
                    });
                    store.clear_interruption();
                    (hooks.handoff_clear_playing)();
                    if resume_local
                        && !observed.viewer_stopped
                        && result != Err(Error::ProviderStopUnconfirmed)
                        && !store.pending_stop_current()
                        && let Some(ch) = handoff_channel(port.as_ref(), &return_target)
                    {
                        (hooks.handoff_return)(ch, None);
                        #[cfg(feature = "test-support")]
                        record_handoff_write(CastHandoffWrite::ReturnAfterControl(ch));
                    }
                }
                _ if command != Command::Stop && !store.remote.get_untracked() => {}
                Ok(()) => (hooks.handoff_set_paused)(command == Command::Pause, false),
                Err(e) => notices.notify(StoreNotice::CastError(e)),
            }
            store.finish_pending_stop();
        }));
    }

    fn finish_pending_stop(&self) {
        let stop_requested = self.pending_stop_current();
        self.state.update(|state| state.stop_pending = None);
        let local_target = self.pending_local_target.replace(None);
        let local = self.pending_local_current()
            && !self
                .state
                .with_untracked(|state| state.provider_stop_unconfirmed);
        self.state.update(|state| state.local_pending = None);
        let port = self.port();
        let hooks = self.hooks();
        if self.remote.get_untracked() {
            if stop_requested {
                self.stop();
            } else if local {
                (hooks.chooser)(CastChooserAction::Close);
                self.control(Command::Stop, true);
            }
        } else if local
            && !stop_requested
            && untracked(|| (hooks.playing_channel)()).is_none()
            && let Some(target) = local_target.as_ref()
            && let Some(channel) = handoff_channel(port.as_ref(), target)
        {
            (hooks.chooser)(CastChooserAction::CloseIfCastOrAirPlay);
            (hooks.handoff_return)(channel, None);
            #[cfg(feature = "test-support")]
            record_handoff_write(CastHandoffWrite::QueuedReturn(channel));
        }
        if !self.busy.get_untracked()
            && let Some(paused) = self.state.with_untracked(|state| state.paused_intent)
        {
            self.state.update(|state| state.paused_intent = None);
            if untracked(|| (hooks.playing_channel)()).is_some() {
                (hooks.handoff_set_paused)(paused, true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firewall_commands_format_subnet_and_exact_peer_rules() {
        let setup = FirewallHelp {
            peer_ip: None,
            tcp_port: Some(49152),
            udp_port: Some(49153),
            subnet: Some("192.0.2.0/24".into()),
            copy_selected: true,
            then: None,
        };
        assert_eq!(
            firewall_commands_for(&setup, FirewallKind::Ufw),
            "sudo ufw allow from 192.0.2.0/24 to any port 49152 proto tcp\n\
             sudo ufw allow from 192.0.2.0/24 to any port 49153 proto udp"
        );
        assert_eq!(
            firewall_commands_for(&setup, FirewallKind::Firewalld),
            "sudo firewall-cmd --permanent --add-rich-rule='rule family=\"ipv4\" source address=\"192.0.2.0/24\" port port=\"49152\" protocol=\"tcp\" accept'\n\
             sudo firewall-cmd --permanent --add-rich-rule='rule family=\"ipv4\" source address=\"192.0.2.0/24\" port port=\"49153\" protocol=\"udp\" accept'\n\
             sudo firewall-cmd --reload"
        );
        assert_eq!(firewall_commands_for(&setup, FirewallKind::Unknown), "");

        let undetected = FirewallHelp {
            subnet: None,
            ..setup.clone()
        };
        assert!(firewall_commands_for(&undetected, FirewallKind::Ufw).contains("from LAN_SUBNET "));

        let blocked = FirewallHelp {
            peer_ip: Some("192.0.2.10".into()),
            tcp_port: None,
            udp_port: Some(49153),
            subnet: None,
            copy_selected: true,
            then: None,
        };
        assert_eq!(
            firewall_commands_for(&blocked, FirewallKind::Ufw),
            "sudo ufw allow from 192.0.2.10 to any port 49153 proto udp"
        );
    }

    #[component]
    fn CastProjections() -> impl IntoElement {
        use crate::stores::fakes::cast::{FakeCastPort, hooks};
        use crate::stores::ports::{BoxFuture, KeyboardPort, NoticePort, StoreNotice, TaskPort};

        #[derive(Clone, Default)]
        struct PendingTasks;
        impl TaskPort for PendingTasks {
            fn spawn(&self, _task: BoxFuture<()>) {}
        }
        #[derive(Clone, Default)]
        struct QuietUi;
        impl NoticePort for QuietUi {
            fn notify(&self, _notice: StoreNotice) {}
        }
        impl KeyboardPort for QuietUi {
            fn dismiss_keyboard(&self) {}
        }

        let port = FakeCastPort::default();
        let store = CastStore::new(true, port, PendingTasks, QuietUi, QuietUi, hooks());
        let remote_updates = signal(0);
        effect(move || {
            store.is_remote();
            store.controls.get();
            untracked(|| remote_updates.update(|updates| *updates += 1));
        });
        view()
            .child(text(move || {
                format!("Remote updates {}", remote_updates.get())
            }))
            .child(text(move || {
                format!("Discovery {}", store.discovering.get())
            }))
            .child(
                view()
                    .label("Start discovery")
                    .h(px(40.0))
                    .on_press(move || store.open()),
            )
            .child(
                view()
                    .label("Connect remotely")
                    .h(px(40.0))
                    .on_press(move || store.state.update(|s| s.remote = true)),
            )
    }

    #[test]
    fn receiver_discovery_does_not_notify_remote_controls() {
        let mut app = crate::test_support::headless::Headless::start(
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<CastProjections>()),
        )
        .unwrap();
        app.wait_for("text:Remote updates 1").unwrap();
        app.press("label:Start discovery").unwrap();
        app.wait_for("text:Discovery true").unwrap();
        assert!(app.screen().matches("text:Remote updates 1").unwrap());
        app.press("label:Connect remotely").unwrap();
        app.wait_for("text:Remote updates 2").unwrap();
    }

    #[test]
    fn pip_eligibility_and_auto_prop_are_disabled_while_casting_or_busy() {
        use crate::Playback;
        use crate::playback::pip;
        use crate::root::{self, chrome::ChromeCommand, player::PlayerCommand};
        use crate::stores::fakes::playback_controllers_tests::{record_effect, with_fixture};

        with_fixture(|fx| {
            let ui = fx.owner;
            root::chrome::apply(
                ui,
                ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
            );
            root::player::command(ui, PlayerCommand::SetPlayback(Playback::Live));
            root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
            ui.run(move || pip::bind(ui));
            assert!(pip::playing(ui));
            assert!(pip::can_enter(ui));
            assert!(pip::prop(ui, 0).unwrap().auto);

            let trace = record_effect(ui, move || {
                (
                    pip::playing(ui),
                    pip::can_enter(ui),
                    pip::prop(ui, 0).unwrap().auto,
                )
            });
            assert_eq!(*trace.borrow().last().unwrap(), (true, true, true));

            fx.cast.state.update(|state| state.remote = true);
            assert_eq!(
                *trace.borrow().last().unwrap(),
                (false, false, false),
                "active remote cast must disable pip::playing, can_enter, and auto prop"
            );

            fx.cast.state.update(|state| state.remote = false);
            assert_eq!(*trace.borrow().last().unwrap(), (true, true, true));

            fx.cast.state.update(|state| state.busy = true);
            assert_eq!(
                *trace.borrow().last().unwrap(),
                (false, false, false),
                "busy cast handoff must disable pip::playing, can_enter, and auto prop"
            );
            fx.cast.state.update(|state| state.busy = false);
            assert_eq!(*trace.borrow().last().unwrap(), (true, true, true));

            fx.dispose();
        });
    }

    #[test]
    fn external_player_open_respects_active_or_busy_cast() {
        use iptv_presentation::lists::{ChannelList, Entry};

        use crate::playback::external_player;
        use crate::root;
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::guide::GuideCommand;
        use crate::stores::shared::SharedCommand;

        run_seeded_async(
            SeedOptions {
                external_player_group: true,
            },
            |env| {
                Box::pin(async move {
                    let log = crate::stores::fakes::cast::RecordingUi::default();
                    let fx = FixtureStores::with_cast_notices(Rc::clone(&env.runtime), log.clone());
                    let ui = fx.owner;
                    root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                    let group_entry = Entry::Group(0).index();
                    fx.guide.command(GuideCommand::RestoreCatalog {
                        list: Rc::new(ChannelList::new(group_entry, vec![0, 1])),
                        focus: Default::default(),
                        default_row: false,
                        opening: iptv_presentation::lists::Opening::Settled,
                    });
                    struct HandlerGuard;
                    impl Drop for HandlerGuard {
                        fn drop(&mut self) {
                            crate::host::set_external_player_handler(None);
                        }
                    }
                    crate::host::set_external_player_handler(Some(true));
                    let _guard = HandlerGuard;

                    let program = iptv_core::guide::Program { start: 0, end: 60 };

                    for (remote, busy) in [(true, false), (false, true), (true, true)] {
                        fx.cast.state.update(|state| {
                            state.remote = remote;
                            state.busy = busy;
                        });
                        let before = root::external_player::request_untracked(ui);
                        assert!(
                            !external_player::maybe_open(ui, 0, None),
                            "live selection must fall back silently"
                        );
                        assert!(log.notices.borrow().is_empty());
                        assert_eq!(root::external_player::request_untracked(ui), before);
                        if crate::host::EXTERNAL_PLAYER {
                            assert!(external_player::maybe_open(ui, 0, Some(program)));
                            assert_eq!(log.notices.take(), vec![StoreNotice::CastLocalBlocked]);
                        }
                        assert_eq!(
                            root::external_player::request_untracked(ui),
                            before,
                            "blocked archive selection must not start an external handoff"
                        );
                    }
                    fx.dispose();
                })
            },
        );
    }

    #[test]
    fn cast_return_after_stop_follows_row_move_and_rejects_replaced_playlist() {
        use std::cell::RefCell;

        use iptv_core::live::Identity as LiveIdentity;
        use nsh_core::element::{Runtime, create_root};

        use crate::stores::fakes::cast::{
            DeferredTasks, FakeCastPort, RecordingUi, hooks, sample_receiver,
        };

        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (_root, ()) = create_root(|| {
            let original = ChannelTarget {
                key: "ch-1".to_owned(),
                identity: Some(LiveIdentity {
                    source: 7,
                    incarnation: "inc-original".to_owned(),
                    channel: "ch-1".to_owned(),
                }),
            };
            let replacement = ChannelTarget {
                key: "ch-1".to_owned(),
                identity: Some(LiveIdentity {
                    source: 7,
                    incarnation: "inc-replacement".to_owned(),
                    channel: "ch-1".to_owned(),
                }),
            };

            let tasks = DeferredTasks::default();
            let port = FakeCastPort::default();
            *port.state.cast_target.borrow_mut() = Some((
                Target::Network(sample_receiver("tv-1", "TV")),
                "ch-1".to_owned(),
            ));
            *port.state.cast_channel_target.borrow_mut() = Some(original.clone());
            port.state.active_ticket.set(Some(1));
            *port.state.resolved_channels.borrow_mut() = vec![(original.clone(), 0)];
            let (finish_stop, stop_rx) = futures_channel::oneshot::channel();
            *port.state.pending_command.borrow_mut() = Some(stop_rx);

            let returned = Rc::new(RefCell::new(Vec::<usize>::new()));
            let mut h = hooks();
            let returned_move = Rc::clone(&returned);
            h.handoff_return = Rc::new(move |ch, _| returned_move.borrow_mut().push(ch));
            let ui = RecordingUi::default();
            let store = CastStore::new(true, port.clone(), tasks.clone(), ui.clone(), ui, h);
            store.state.update(|state| state.remote = true);

            store.local_action(LocalAction::PlayHere);
            tasks.poll();
            assert_eq!(*port.state.commands.borrow(), vec![Command::Stop]);
            assert!(store.is_busy(), "Stop is still in flight");
            assert!(returned.borrow().is_empty(), "Stop is still in flight");

            *port.state.resolved_channels.borrow_mut() = vec![(original.clone(), 3)];
            finish_stop.send(Ok(())).unwrap();
            tasks.poll();
            assert_eq!(*returned.borrow(), vec![3]);

            let tasks = DeferredTasks::default();
            let port = FakeCastPort::default();
            *port.state.cast_target.borrow_mut() = Some((
                Target::Network(sample_receiver("tv-1", "TV")),
                "ch-1".to_owned(),
            ));
            *port.state.cast_channel_target.borrow_mut() = Some(original.clone());
            port.state.active_ticket.set(Some(2));
            *port.state.resolved_channels.borrow_mut() = vec![(original, 0)];
            let (finish_stop, stop_rx) = futures_channel::oneshot::channel();
            *port.state.pending_command.borrow_mut() = Some(stop_rx);

            let playing = Rc::new(std::cell::Cell::new(Some(0usize)));
            let returned = Rc::new(RefCell::new(Vec::<usize>::new()));
            let mut h = hooks();
            let playing_read = Rc::clone(&playing);
            h.playing_channel = Rc::new(move || playing_read.get());
            let playing_clear = Rc::clone(&playing);
            h.handoff_clear_playing = Rc::new(move || playing_clear.set(None));
            let returned_replace = Rc::clone(&returned);
            h.handoff_return = Rc::new(move |ch, _| returned_replace.borrow_mut().push(ch));
            let ui = RecordingUi::default();
            let store = CastStore::new(true, port.clone(), tasks.clone(), ui.clone(), ui, h);
            store.state.update(|state| state.remote = true);

            store.local_action(LocalAction::PlayHere);
            tasks.poll();
            assert_eq!(*port.state.commands.borrow(), vec![Command::Stop]);
            assert!(store.is_busy(), "Stop is still in flight");
            assert!(returned.borrow().is_empty(), "Stop is still in flight");

            *port.state.resolved_channels.borrow_mut() = vec![(replacement, 0)];
            finish_stop.send(Ok(())).unwrap();
            tasks.poll();
            assert!(!store.is_remote(), "remote must clear after Stop finishes");
            assert!(!store.is_busy(), "busy must clear after Stop finishes");
            assert_eq!(
                playing.get(),
                None,
                "stale playing must clear when replaced playlist rejects return"
            );
            assert!(
                returned.borrow().is_empty(),
                "replaced playlist under the same key must not resume"
            );
        });
    }

    #[test]
    fn cast_failed_replacement_clears_playing_and_suppresses_queued_play_here_when_old_identity_is_gone()
     {
        use std::cell::{Cell, RefCell};

        use iptv_core::live::Identity as LiveIdentity;

        use crate::stores::fakes::cast::{
            DeferredTasks, FakeCastPort, RecordingUi, hooks, sample_receiver,
        };
        use crate::stores::fakes::playback_controllers_tests::seeded::{
            SeedOptions, run_seeded_async,
        };

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let schedule = env.runtime.schedule();
                let authority = iptv_runtime::Runtime::playback_authority(&*schedule, 0)
                    .expect("seeded authority");
                let grant = env
                    .runtime
                    .authorize_cast_playback(authority.clone())
                    .await
                    .expect("authorization check")
                    .expect("seeded grant");
                let (epg, local) =
                    iptv_guide::combined::epg_channel(&*schedule, 0).expect("seeded epg channel");
                let key = schedule.channel_key(0).expect("channel key");
                let original = authority.channel_target(key.clone());
                let replacement = ChannelTarget {
                    key: key.clone(),
                    identity: Some(LiveIdentity {
                        source: authority.source(),
                        incarnation: "inc-replacement".to_owned(),
                        channel: authority.channel().id.as_str().to_owned(),
                    }),
                };
                let play_source = epg
                    .resolve(
                        local,
                        None,
                        iptv_runtime::time::playback_clock(1_800_000_000, None),
                    )
                    .ready()
                    .expect("ready play source");

                for queue_play_here in [false, true] {
                    let resolution = epg.resolve(
                        local,
                        None,
                        iptv_runtime::time::playback_clock(1_800_000_000, None),
                    );
                    let tasks = DeferredTasks::default();
                    let port = FakeCastPort::default();
                    port.state.native_cast_available.set(true);
                    *port.state.cast_target.borrow_mut() =
                        Some((Target::Network(sample_receiver("tv-1", "TV")), key.clone()));
                    *port.state.cast_channel_target.borrow_mut() = Some(original.clone());
                    *port.state.resolved_channels.borrow_mut() = vec![(original.clone(), 0)];
                    *port.state.plan_channel.borrow_mut() = Some(CastChannelPlan {
                        key: key.clone(),
                        resolution,
                        context: None,
                        authority: authority.clone(),
                    });
                    *port.state.authorize_grant.borrow_mut() = Some(grant.clone());
                    *port.state.resolve_source.borrow_mut() = Some(play_source.clone());
                    let (finish_prep, prep_rx) = futures_channel::oneshot::channel();
                    *port.state.pending_prepare_native.borrow_mut() = Some(prep_rx);

                    let playing = Rc::new(Cell::new(Some(0usize)));
                    let returned = Rc::new(RefCell::new(Vec::<usize>::new()));
                    let mut h = hooks();
                    let playing_read = Rc::clone(&playing);
                    h.playing_channel = Rc::new(move || playing_read.get());
                    let playing_clear = Rc::clone(&playing);
                    h.handoff_clear_playing = Rc::new(move || playing_clear.set(None));
                    let returned_push = Rc::clone(&returned);
                    h.handoff_return = Rc::new(move |ch, _| returned_push.borrow_mut().push(ch));
                    let target = iptv_core::parental::Target::live(
                        authority.source(),
                        authority.channel().id.as_str(),
                    );
                    h.live_target = Rc::new(move |_| Some(target.clone()));

                    let ui = RecordingUi::default();
                    let store =
                        CastStore::new(true, port.clone(), tasks.clone(), ui.clone(), ui, h);
                    store.state.update(|state| state.remote = true);

                    store.select_airplay();
                    tasks.poll();
                    assert!(store.is_busy());
                    assert!(!store.is_remote());

                    *port.state.cast_target.borrow_mut() = None;
                    *port.state.cast_channel_target.borrow_mut() = None;
                    *port.state.resolved_channels.borrow_mut() = vec![(replacement.clone(), 0)];

                    if queue_play_here {
                        store.local_action(LocalAction::PlayHere);
                    }

                    assert!(finish_prep.send(Err(Error::Unavailable)).is_ok());
                    tasks.poll();

                    assert!(
                        !store.is_remote(),
                        "remote must stay false (queue_play_here={queue_play_here})"
                    );
                    assert!(
                        !store.is_busy(),
                        "busy must clear (queue_play_here={queue_play_here})"
                    );
                    assert_eq!(
                        playing.get(),
                        None,
                        "stale playing must be cleared so PiP stays disabled (queue_play_here={queue_play_here})"
                    );
                    assert!(
                        returned.borrow().is_empty(),
                        "replaced playlist must not resume (queue_play_here={queue_play_here})"
                    );
                }
            })
        });
    }

    #[test]
    fn cast_rollback_and_queued_play_here_use_committed_target_before_follow_playing() {
        use std::cell::RefCell;

        use iptv_core::live::Identity as LiveIdentity;

        use crate::stores::fakes::cast::{
            DeferredTasks, FakeCastPort, RecordingUi, fake_prepared, hooks,
        };
        use crate::stores::fakes::playback_controllers_tests::seeded::{
            SeedOptions, run_seeded_async,
        };

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let schedule = env.runtime.schedule();
                let authority = iptv_runtime::Runtime::playback_authority(&*schedule, 0)
                    .expect("seeded authority");
                let grant = env
                    .runtime
                    .authorize_cast_playback(authority.clone())
                    .await
                    .expect("authorization check")
                    .expect("seeded grant");
                let (epg, local) =
                    iptv_guide::combined::epg_channel(&*schedule, 0).expect("seeded epg channel");
                let key = schedule.channel_key(0).expect("channel key");
                let original = authority.channel_target(key.clone());
                let other_at_old_row = ChannelTarget {
                    key: "other-ch".to_owned(),
                    identity: Some(LiveIdentity {
                        source: authority.source(),
                        incarnation: authority.incarnation().to_owned(),
                        channel: "other-ch".to_owned(),
                    }),
                };
                let play_source = epg
                    .resolve(
                        local,
                        None,
                        iptv_runtime::time::playback_clock(1_800_000_000, None),
                    )
                    .ready()
                    .expect("ready play source");

                for queue_play_here in [false, true] {
                    let resolution = epg.resolve(
                        local,
                        None,
                        iptv_runtime::time::playback_clock(1_800_000_000, None),
                    );
                    let tasks = DeferredTasks::default();
                    let port = FakeCastPort::default();
                    port.state.native_cast_available.set(true);
                    port.state.allow_reserve_and_load.set(true);
                    // Guide has reordered: another channel now sits at row 0 while the
                    // committed original channel moved to row 2, before follow_playing
                    // updates `playing_channel` from Some(0) to Some(2).
                    *port.state.resolved_channels.borrow_mut() =
                        vec![(other_at_old_row.clone(), 0), (original.clone(), 2)];
                    *port.state.plan_channel.borrow_mut() = Some(CastChannelPlan {
                        key: key.clone(),
                        resolution,
                        context: None,
                        authority: authority.clone(),
                    });
                    *port.state.authorize_grant.borrow_mut() = Some(grant.clone());
                    *port.state.resolve_source.borrow_mut() = Some(play_source.clone());
                    let (finish_prep, prep_rx) = futures_channel::oneshot::channel();
                    *port.state.pending_prepare_native.borrow_mut() = Some(prep_rx);
                    let (finish_admit, admit_rx) = futures_channel::oneshot::channel();
                    *port.state.pending_admit.borrow_mut() = Some(admit_rx);

                    let returned = Rc::new(RefCell::new(Vec::<usize>::new()));
                    let mut h = hooks();
                    h.playing_channel = Rc::new(|| Some(0));
                    let original_target = original.clone();
                    h.main_channel_target = Rc::new(move || Some(original_target.clone()));
                    let returned_push = Rc::clone(&returned);
                    h.handoff_return = Rc::new(move |ch, _| returned_push.borrow_mut().push(ch));
                    let target = iptv_core::parental::Target::live(
                        authority.source(),
                        authority.channel().id.as_str(),
                    );
                    h.live_target = Rc::new(move |_| Some(target.clone()));

                    let ui = RecordingUi::default();
                    let store =
                        CastStore::new(true, port.clone(), tasks.clone(), ui.clone(), ui, h);

                    store.select_airplay();
                    tasks.poll();
                    assert!(store.is_busy());
                    assert_eq!(
                        *port.state.planned_channels.borrow(),
                        vec![2],
                        "select_airplay must resolve committed target to row 2 before calling plan_channel (queue_play_here={queue_play_here})"
                    );

                    assert!(finish_prep.send(Ok(fake_prepared())).is_ok());
                    tasks.poll();
                    assert!(store.is_busy(), "admit_cast should now be in flight");

                    if queue_play_here {
                        store.local_action(LocalAction::PlayHere);
                    }

                    assert!(finish_admit.send(Err(Error::Unavailable)).is_ok());
                    tasks.poll();

                    assert!(
                        !store.is_busy(),
                        "busy must clear (queue_play_here={queue_play_here})"
                    );
                    assert_eq!(
                        *returned.borrow(),
                        vec![2],
                        "must return to the committed channel's new row, not stale row 0 (queue_play_here={queue_play_here})"
                    );
                }

                // Stale identity (replaced playlist before follow_playing) must be rejected
                // before planning a cast on the wrong channel.
                let replacement = ChannelTarget {
                    key: key.clone(),
                    identity: Some(LiveIdentity {
                        source: authority.source(),
                        incarnation: "inc-replacement".to_owned(),
                        channel: authority.channel().id.as_str().to_owned(),
                    }),
                };
                let tasks = DeferredTasks::default();
                let port = FakeCastPort::default();
                port.state.native_cast_available.set(true);
                *port.state.resolved_channels.borrow_mut() = vec![(replacement, 0)];
                *port.state.plan_channel.borrow_mut() = Some(CastChannelPlan {
                    key,
                    resolution: epg.resolve(
                        local,
                        None,
                        iptv_runtime::time::playback_clock(1_800_000_000, None),
                    ),
                    context: None,
                    authority,
                });
                let mut h = hooks();
                h.playing_channel = Rc::new(|| Some(0));
                h.main_channel_target = Rc::new(move || Some(original.clone()));
                let ui = RecordingUi::default();
                let store = CastStore::new(true, port.clone(), tasks, ui.clone(), ui, h);

                store.select_airplay();
                assert!(!store.is_busy(), "stale identity must not start a cast");
                assert!(
                    port.state.planned_channels.borrow().is_empty(),
                    "stale identity must be rejected before calling plan_channel"
                );
            })
        });
    }

    #[test]
    fn cast_select_with_real_root_hooks_cancels_pending_external_handoff() {
        use crate::playback::external_player;
        use crate::root::{self, player::PlayerCommand};
        use crate::stores::fakes::cast::{
            DeferredTasks, FakeCastPort, RecordingUi, sample_receiver,
        };
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::shared::SharedCommand;

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));

                let schedule = env.runtime.schedule();
                let authority = iptv_runtime::Runtime::playback_authority(&*schedule, 0)
                    .expect("seeded authority");
                let (epg, local) =
                    iptv_guide::combined::epg_channel(&*schedule, 0).expect("seeded epg channel");
                let key = schedule.channel_key(0).expect("channel key");
                let resolution = epg.resolve(
                    local,
                    None,
                    iptv_runtime::time::playback_clock(1_800_000_000, None),
                );
                let target = iptv_core::parental::Target::live(
                    authority.source(),
                    authority.channel().id.as_str(),
                );

                let initial_ticket = root::external_player::request_untracked(ui);
                root::external_player::mark_pending(ui, initial_ticket, target);
                assert!(external_player::pending_target(ui).is_some());

                let port = FakeCastPort::default();
                *port.state.plan_channel.borrow_mut() = Some(CastChannelPlan {
                    key,
                    resolution,
                    context: None,
                    authority,
                });
                let tasks = DeferredTasks::default();
                let rec = RecordingUi::default();
                let real_hooks =
                    root::cast::hooks(ui, root::player::facts(ui).expect("player facts"));
                let store =
                    ui.run(|| CastStore::new(true, port, tasks, rec.clone(), rec, real_hooks));

                store.select(sample_receiver("tv-1", "TV"));

                assert_eq!(
                    fx.external_player.request(),
                    initial_ticket + 1,
                    "CastStore::select must supersede pending external handoff via real root::cast::hooks"
                );
                assert_eq!(external_player::pending_target(ui), None);

                fx.dispose();
            })
        });
    }

    #[test]
    fn adopted_early_resume_preserves_target_for_late_cast_refusal() {
        use std::cell::RefCell;

        use crate::playback::player::resume;
        use crate::root;
        use crate::stores::fakes::cast::{DeferredTasks, FakeCastPort, RecordingUi, fake_prepared};
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::shared::SharedCommand;

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                env.runtime
                    .save_last_channel(Some(env.source_id), &env.beta_key);
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));

                assert!(
                    resume::early(
                        ui,
                        &env.stored,
                        env.runtime.load_last_watched(Some(env.source_id))
                    )
                    .await,
                    "expected startup resume::early to start seeded Beta channel"
                );
                assert!(
                    resume::adopt(ui),
                    "expected resume::adopt to bind early stream to catalog row"
                );

                let beta_row = root::player::playing_untracked(ui)
                    .expect("adopted startup stream must set playing row");
                let schedule = env.runtime.schedule();
                let authority = iptv_runtime::Runtime::playback_authority(&*schedule, beta_row)
                    .expect("seeded beta authority");
                let key = schedule.channel_key(beta_row).expect("beta channel key");
                let expected_target = authority.channel_target(key.clone());
                assert_eq!(
                    root::player::facts(ui).and_then(|f| f.main_channel_target()),
                    Some(expected_target.clone()),
                    "adopt_early must populate main.channel_target"
                );

                let grant = env
                    .runtime
                    .authorize_cast_playback(authority.clone())
                    .await
                    .expect("authorization check")
                    .expect("seeded grant");
                let (epg, local) = iptv_guide::combined::epg_channel(&*schedule, beta_row)
                    .expect("seeded beta epg channel");
                let resolution = epg.resolve(
                    local,
                    None,
                    iptv_runtime::time::playback_clock(1_800_000_000, None),
                );
                let play_source = epg
                    .resolve(
                        local,
                        None,
                        iptv_runtime::time::playback_clock(1_800_000_000, None),
                    )
                    .ready()
                    .expect("ready beta play source");

                let tasks = DeferredTasks::default();
                let port = FakeCastPort::default();
                port.state.native_cast_available.set(true);
                port.state.allow_reserve_and_load.set(true);
                *port.state.resolved_channels.borrow_mut() = vec![(expected_target, beta_row)];
                *port.state.plan_channel.borrow_mut() = Some(CastChannelPlan {
                    key,
                    resolution,
                    context: None,
                    authority,
                });
                *port.state.authorize_grant.borrow_mut() = Some(grant);
                *port.state.resolve_source.borrow_mut() = Some(play_source);
                let (finish_prep, prep_rx) = futures_channel::oneshot::channel();
                *port.state.pending_prepare_native.borrow_mut() = Some(prep_rx);
                let (finish_admit, admit_rx) = futures_channel::oneshot::channel();
                *port.state.pending_admit.borrow_mut() = Some(admit_rx);

                let returned = Rc::new(RefCell::new(Vec::<usize>::new()));
                let mut h = root::cast::hooks(ui, root::player::facts(ui).expect("player facts"));
                let returned_push = Rc::clone(&returned);
                h.handoff_return = Rc::new(move |ch, _| returned_push.borrow_mut().push(ch));
                h.handoff_stop_local = Rc::new(|_| {});

                let rec = RecordingUi::default();
                let store = ui
                    .run(|| CastStore::new(true, port.clone(), tasks.clone(), rec.clone(), rec, h));

                store.select_airplay();
                tasks.poll();
                assert!(store.is_busy());
                assert_eq!(*port.state.planned_channels.borrow(), vec![beta_row]);

                assert!(finish_prep.send(Ok(fake_prepared())).is_ok());
                tasks.poll();
                assert!(store.is_busy());

                assert!(finish_admit.send(Err(Error::Unavailable)).is_ok());
                tasks.poll();

                assert!(!store.is_busy());
                assert_eq!(
                    *returned.borrow(),
                    vec![beta_row],
                    "late cast refusal after adopt_early must return to the adopted startup channel"
                );

                fx.dispose();
            })
        });
    }
}

#[cfg(test)]
mod eligibility_tests {
    //! A connection, active receiver, and pending return have different UI effects.
    //! Drive each transition with the fake transport's completions.

    use super::*;
    use crate::playback::multiview;
    use crate::root::cast;
    use crate::stores::fakes::cast::{
        DeferredTasks, FakeCastPort, RecordingUi, fake_prepared, hooks, sample_receiver,
    };
    use crate::stores::fakes::playback_controllers_tests::{
        record_effect,
        seeded::{SeedOptions, run_seeded_async},
    };
    use crate::stores::window::FixtureStores;
    use iptv_presentation::capabilities::{Availability, Reason};
    use iptv_presentation::cast::LocalPlaybackRestriction::{Busy, Casting};
    use nsh_core::element::{Runtime, create_root};

    impl CastStore {
        pub(crate) fn set_busy_for_test(&self, busy: bool) {
            self.state.update(|state| state.busy = busy);
        }
    }

    const CAST_OFFER_BLOCKED: Availability = Availability::Unavailable(Reason::Casting);

    #[test]
    fn eligibility_tracks_both_flags_and_refusal_posts_once_without_subscribing() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let ui = Owner::current();
            let log = RecordingUi::default();
            let store = CastStore::new(
                true,
                FakeCastPort::default(),
                DeferredTasks::default(),
                log.clone(),
                log.clone(),
                hooks(),
            );
            let player = crate::playback::player::Player::new();
            provide_context(player);
            FixtureStores::default().with(store).provide();
            let evaluations = Rc::new(std::cell::Cell::new(0usize));
            let count = Rc::clone(&evaluations);
            let query = computed(move || {
                count.set(count.get() + 1);
                cast::local_playback_restriction(ui)
            });
            let action = computed(move || cast::refuse_local_playback(ui));
            assert_eq!(query.get(), None);
            assert!(!action.get());
            for (remote, busy, expected) in [
                (true, false, Some(Casting)),
                (true, true, Some(Casting)),
                (false, true, Some(Busy)),
                (false, false, None),
            ] {
                let before = evaluations.get();
                store.state.update(|state| {
                    state.remote = remote;
                    state.busy = busy;
                });
                // Even a busy change masked by active casting must update the subscription.
                assert_eq!(query.get(), expected);
                assert!(evaluations.get() > before);
                assert!(!action.get());
                assert_eq!(untracked(|| cast::local_playback_restriction(ui)), expected);
            }
            assert!(log.notices.borrow().is_empty());
            assert!(!cast::refuse_local_playback(ui));
            assert!(log.notices.borrow().is_empty());
            store.state.update(|s| s.busy = true);
            assert!(cast::refuse_local_playback(ui));
            assert_eq!(*log.notices.borrow(), vec![StoreNotice::CastLocalBlocked]);
        });
        owner.dispose();
    }

    #[test]
    fn cast_refusal_preserves_the_incumbent_recording_resume() {
        use iptv_core::recording::{Job, JobId, Request, Status};

        crate::stores::fakes::playback_controllers_tests::with_fixture(|fx| {
            let incumbent = Job {
                id: JobId(1),
                source_current: true,
                series_start: None,
                request: Request {
                    source: 1,
                    channel: "generated-channel".into(),
                    channel_name: "Generated channel".into(),
                    title: "Generated recording".into(),
                    start: 100,
                    end: 200,
                },
                status: Status::Completed,
                bytes: 1024,
                message: String::new(),
            };
            let mut incoming = incumbent.clone();
            incoming.id = JobId(2);
            fx.player.recorded.set(Some((
                incumbent,
                PlaySource::new("https://example.test/incumbent.ts"),
            )));
            let main = fx.player.main();
            main.resume_ms.set(Some(12_000));
            let play = crate::root::recordings::hooks(fx.owner, fx.player).play_recording;

            for (busy, remote, restriction) in [(true, false, Busy), (false, true, Casting)] {
                fx.cast.state.update(|state| {
                    state.busy = busy;
                    state.remote = remote;
                });
                assert_eq!(
                    cast::local_playback_restriction(fx.owner),
                    Some(restriction)
                );
                play(
                    incoming.clone(),
                    PlaySource::new("https://example.test/incoming.ts"),
                    30_000,
                );
                assert_eq!(
                    fx.player
                        .recorded
                        .with_untracked(|current| current.as_ref().map(|(job, _)| job.id)),
                    Some(JobId(1))
                );
                assert_eq!(main.resume_ms.get_untracked(), Some(12_000));
            }
            fx.dispose();
        });
    }

    #[test]
    fn multiview_offer_distinguishes_remote_from_busy() {
        crate::stores::fakes::playback_controllers_tests::with_fixture(|fx| {
            for (remote, busy) in [(false, false), (false, true), (true, false), (true, true)] {
                fx.cast.state.update(|state| {
                    state.remote = remote;
                    state.busy = busy;
                });
                assert_eq!(
                    multiview::availability(fx.owner) == CAST_OFFER_BLOCKED,
                    remote
                );
            }
            fx.dispose();
        });
    }

    struct Session {
        ui: Owner,
        store: CastStore,
        port: FakeCastPort,
        tasks: DeferredTasks,
        log: RecordingUi,
        key: String,
    }

    impl Session {
        fn connect(&self, admitted: Result<bool, Error>) {
            let (finish_prep, prep_rx) = futures_channel::oneshot::channel();
            *self.port.state.pending_prepare_native.borrow_mut() = Some(prep_rx);
            let (finish_admit, admit_rx) = futures_channel::oneshot::channel();
            *self.port.state.pending_admit.borrow_mut() = Some(admit_rx);
            self.store.select_airplay();
            self.tasks.poll();
            assert_eq!(
                (cast::is_remote(self.ui), cast::is_busy(self.ui)),
                (false, true)
            );
            assert_ne!(multiview::availability(self.ui), CAST_OFFER_BLOCKED);
            assert_eq!(
                untracked(|| cast::local_playback_restriction(self.ui)),
                Some(Busy)
            );
            assert!(finish_prep.send(Ok(fake_prepared())).is_ok());
            self.tasks.poll();
            assert!(finish_admit.send(admitted).is_ok());
            self.tasks.poll();
        }
    }

    fn with_session(test: impl FnOnce(Session, &dyn Fn()) + Send + 'static) {
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let schedule = env.runtime.schedule();
                let authority = iptv_runtime::Runtime::playback_authority(&*schedule, 0)
                    .expect("seeded authority");
                let grant = env
                    .runtime
                    .authorize_cast_playback(authority.clone())
                    .await
                    .unwrap()
                    .expect("seeded grant");
                let (epg, local) = iptv_guide::combined::epg_channel(&*schedule, 0).unwrap();
                let key = schedule.channel_key(0).unwrap();
                let target = authority.channel_target(key.clone());
                let port = FakeCastPort::default();
                port.state.native_cast_available.set(true);
                port.state.allow_reserve_and_load.set(true);
                *port.state.cast_channel_target.borrow_mut() = Some(target.clone());
                *port.state.resolved_channels.borrow_mut() = vec![(target, 0)];
                let reset_plan = || {
                    let resolve = || {
                        epg.resolve(
                            local,
                            None,
                            iptv_runtime::time::playback_clock(1_800_000_000, None),
                        )
                    };
                    *port.state.plan_channel.borrow_mut() = Some(CastChannelPlan {
                        key: key.clone(),
                        resolution: resolve(),
                        context: None,
                        authority: authority.clone(),
                    });
                    *port.state.authorize_grant.borrow_mut() = Some(grant.clone());
                    *port.state.resolve_source.borrow_mut() = Some(resolve().ready().unwrap());
                };
                reset_plan();
                let tasks = DeferredTasks::default();
                let log = RecordingUi::default();
                let (ui, store) = create_root(|| {
                    let mut h = hooks();
                    let live = iptv_core::parental::Target::live(
                        authority.source(),
                        authority.channel().id.as_str(),
                    );
                    h.live_target = Rc::new(move |_| Some(live.clone()));
                    let store = CastStore::new(
                        true,
                        port.clone(),
                        tasks.clone(),
                        log.clone(),
                        log.clone(),
                        h,
                    );
                    let player = crate::playback::player::Player::new();
                    provide_context(player);
                    FixtureStores::default().with(store).provide();
                    store
                });
                test(
                    Session {
                        ui,
                        store,
                        port: port.clone(),
                        tasks,
                        log,
                        key: key.clone(),
                    },
                    &reset_plan,
                );
            })
        });
    }

    #[test]
    fn multiview_tracks_cast_admission_and_return_to_local() {
        with_session(|session, _| {
            let ui = session.ui;
            // Observe only availability so direct flag reads cannot mask a lost subscription.
            let trace = record_effect(ui, move || {
                multiview::availability(ui) == CAST_OFFER_BLOCKED
            });
            assert_eq!(trace.borrow().last(), Some(&false));
            session.connect(Ok(false));
            assert_eq!((cast::is_remote(ui), cast::is_busy(ui)), (true, false));
            assert_eq!(trace.borrow().last(), Some(&true));
            *session.port.state.cast_target.borrow_mut() =
                Some((Target::Network(sample_receiver("tv-1", "TV")), session.key));
            session.port.state.active_ticket.set(Some(1));
            let (finish_stop, stop_rx) = futures_channel::oneshot::channel();
            *session.port.state.pending_command.borrow_mut() = Some(stop_rx);
            session.store.local_action(LocalAction::PlayHere);
            session.tasks.poll();
            assert_eq!((cast::is_remote(ui), cast::is_busy(ui)), (true, true));
            assert_eq!(trace.borrow().last(), Some(&true));
            finish_stop.send(Ok(())).unwrap();
            session.tasks.poll();
            assert_eq!((cast::is_remote(ui), cast::is_busy(ui)), (false, false));
            assert_eq!(trace.borrow().last(), Some(&false));
            assert!(
                !session
                    .log
                    .notices
                    .borrow()
                    .contains(&StoreNotice::CastLocalBlocked)
            );
            ui.dispose();
        });
    }

    #[test]
    fn cancelled_connection_allows_retry_and_disposal_clears_restriction() {
        with_session(|session, reset_plan| {
            let ui = session.ui;
            session.connect(Err(Error::Cancelled));
            assert_eq!((cast::is_remote(ui), cast::is_busy(ui)), (false, false));
            assert_eq!(untracked(|| cast::local_playback_restriction(ui)), None);
            assert!(
                !session
                    .log
                    .notices
                    .borrow()
                    .contains(&StoreNotice::CastLocalBlocked)
            );
            reset_plan();
            session.connect(Ok(false));
            assert_eq!((cast::is_remote(ui), cast::is_busy(ui)), (true, false));
            assert_eq!(multiview::availability(ui), CAST_OFFER_BLOCKED);
            let notices = session.log.notices.borrow().len();
            ui.dispose();
            assert!(!cast::is_remote(ui));
            assert!(!cast::is_busy(ui));
            assert_eq!(untracked(|| cast::local_playback_restriction(ui)), None);
            assert_ne!(multiview::availability(ui), CAST_OFFER_BLOCKED);
            assert_eq!(session.log.notices.borrow().len(), notices);
        });
    }
}

#[cfg(test)]
mod decision_tests {
    //! The two questions the rest of the app asks Cast: how the play bar's
    //! Cast and AirPlay buttons look, and whether a transport key goes to
    //! Cast. Each state is set on the store and its fake port, with no window.

    use std::cell::Cell;

    use super::*;
    use crate::stores::fakes::cast::{
        DeferredTasks, FakeCastPort, RecordingUi, hooks, sample_receiver,
    };
    use nsh_core::element::{Runtime, create_root};

    /// What a button shows: its picker open, and its destination playing.
    #[derive(Debug, PartialEq, Eq)]
    struct Look {
        open: bool,
        active: bool,
    }

    const IDLE: Look = Look {
        open: false,
        active: false,
    };

    struct Setup {
        beside: bool,
        remote: bool,
        airplay: bool,
        picker_open: bool,
        chooser_open: bool,
    }

    const PLAIN: Setup = Setup {
        beside: false,
        remote: false,
        airplay: false,
        picker_open: false,
        chooser_open: false,
    };

    fn looks(setup: Setup) -> (Look, Look) {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (_root, looks) = create_root(|| {
            let port = FakeCastPort::default();
            port.state.native_cast_available.set(setup.beside);
            port.state.network_cast_available.set(setup.beside);
            if setup.remote {
                *port.state.cast_target.borrow_mut() = Some((
                    if setup.airplay {
                        Target::AirPlay
                    } else {
                        Target::Network(sample_receiver("tv-1", "TV"))
                    },
                    "ch-1".to_owned(),
                ));
            }
            let chooser = Rc::new(Cell::new(setup.chooser_open));
            let mut h = hooks();
            h.is_cast_chooser_open = Rc::new(move || chooser.get());
            let ui = RecordingUi::default();
            let store = CastStore::new(true, port, DeferredTasks::default(), ui.clone(), ui, h);
            store.state.update(|state| {
                state.remote = setup.remote;
                state.picker_open = setup.picker_open;
            });
            (button(store, Button::Cast), button(store, Button::AirPlay))
        });
        looks
    }

    #[derive(Clone, Copy)]
    enum Button {
        Cast,
        AirPlay,
    }

    /// Cast's answer for a play bar button.
    fn button(store: CastStore, button: Button) -> Look {
        let look = store.destination(match button {
            Button::Cast => CastButton::Cast,
            Button::AirPlay => CastButton::AirPlay,
        });
        Look {
            open: look.open,
            active: look.active,
        }
    }

    #[test]
    fn idle_lights_neither_button() {
        assert_eq!(looks(PLAIN), (IDLE, IDLE));
        assert_eq!(
            looks(Setup {
                beside: true,
                ..PLAIN
            }),
            (IDLE, IDLE)
        );
    }

    #[test]
    fn casting_lights_cast_only_beside_airplay() {
        let remote = Setup {
            remote: true,
            ..PLAIN
        };
        assert_eq!(
            looks(remote),
            (IDLE, IDLE),
            "a lone Cast button is never lit"
        );
        assert_eq!(
            looks(Setup {
                beside: true,
                remote: true,
                ..PLAIN
            }),
            (
                Look {
                    open: false,
                    active: true
                },
                IDLE
            )
        );
    }

    #[test]
    fn airplay_in_use_lights_airplay_not_cast() {
        let lit = Look {
            open: false,
            active: true,
        };
        assert_eq!(
            looks(Setup {
                remote: true,
                airplay: true,
                ..PLAIN
            }),
            (IDLE, lit)
        );
        assert_eq!(
            looks(Setup {
                beside: true,
                remote: true,
                airplay: true,
                ..PLAIN
            }),
            (
                IDLE,
                Look {
                    open: false,
                    active: true
                }
            )
        );
    }

    #[test]
    fn airplay_picker_open_marks_airplay() {
        let open = Look {
            open: true,
            active: false,
        };
        assert_eq!(
            looks(Setup {
                picker_open: true,
                ..PLAIN
            }),
            (IDLE, open)
        );
        assert_eq!(
            looks(Setup {
                beside: true,
                picker_open: true,
                ..PLAIN
            }),
            (
                IDLE,
                Look {
                    open: true,
                    active: false
                }
            )
        );
    }

    #[test]
    fn cast_chooser_open_marks_cast_only_beside_airplay() {
        assert_eq!(
            looks(Setup {
                chooser_open: true,
                ..PLAIN
            }),
            (IDLE, IDLE)
        );
        assert_eq!(
            looks(Setup {
                beside: true,
                chooser_open: true,
                ..PLAIN
            }),
            (
                Look {
                    open: true,
                    active: false
                },
                IDLE
            )
        );
    }

    /// Which transport keys go to Cast: (Play/Pause, Stop).
    fn keys(remote: bool, busy: bool) -> (bool, bool) {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (_root, keys) = create_root(|| {
            let ui = RecordingUi::default();
            let store = CastStore::new(
                true,
                FakeCastPort::default(),
                DeferredTasks::default(),
                ui.clone(),
                ui,
                hooks(),
            );
            store.state.update(|state| {
                state.remote = remote;
                state.busy = busy;
            });
            transport(store)
        });
        keys
    }

    /// Cast's answer for the transport keys.
    fn transport(store: CastStore) -> (bool, bool) {
        let owner = store.transport_owner();
        (
            owner == Some(LocalPlaybackRestriction::Casting),
            owner.is_some(),
        )
    }

    #[test]
    fn transport_keys_go_to_cast_while_casting_or_handing_off() {
        assert_eq!(keys(false, false), (false, false), "idle");
        assert_eq!(keys(true, false), (true, true), "casting");
        assert_eq!(keys(false, true), (false, true), "handoff only: Stop alone");
        assert_eq!(keys(true, true), (true, true), "casting and busy");
    }
}

#[cfg(test)]
mod pending_intent_tests {
    //! The three steps that retire a pending cast request (a new intent
    //! ticket, the stream resolution, the native cast in flight) run
    //! together where the store drops the request. Each caller path is
    //! pinned by the effects on the port, with no window.

    use super::*;
    use crate::stores::fakes::cast::{DeferredTasks, FakeCastPort, RecordingUi, hooks};
    use nsh_core::element::{Runtime, create_root};

    /// The store over its port, and the port's state before any call.
    fn fixture<T>(run: impl FnOnce(CastStore, &FakeCastPort) -> T) -> T {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (_root, out) = create_root(|| {
            let port = FakeCastPort::default();
            let ui = RecordingUi::default();
            let mut h = hooks();
            h.live_target = Rc::new(|_| Some(iptv_core::parental::Target::live(1, "ch-1")));
            let store = CastStore::new(
                true,
                port.clone(),
                DeferredTasks::default(),
                ui.clone(),
                ui,
                h,
            );
            run(store, &port)
        });
        out
    }

    /// What the three steps did: tickets handed out, resolution purposes
    /// cancelled, native casts cancelled.
    fn effects(port: &FakeCastPort) -> (u64, Vec<StreamPurpose>, usize) {
        (
            port.cast_intent(),
            port.state.canceled_resolutions.borrow().clone(),
            port.state.canceled_native_casts.get(),
        )
    }

    /// A cast the receiver dropped while its channel still plays here:
    /// the main player shows "ch-1" and the port resolves it to a row.
    fn interrupt(store: CastStore, port: &FakeCastPort) {
        let channel = ChannelTarget {
            key: "ch-1".to_owned(),
            identity: None,
        };
        port.state
            .resolved_channels
            .borrow_mut()
            .push((channel.clone(), 3));
        store.interrupted.set(Some(Interrupted {
            channel,
            receiver: Target::AirPlay,
            content: iptv_core::parental::Target::live(1, "ch-1"),
        }));
        assert!(store.interrupted(), "the fixture is interrupted");
    }

    #[test]
    fn cancel_on_the_interruption_prompt_retires_the_whole_pending_request() {
        fixture(|store, port| {
            interrupt(store, port);
            let before = effects(port);
            store.local_action(LocalAction::Cancel);
            assert_eq!(
                effects(port),
                (before.0 + 1, vec![StreamPurpose::Cast], 1),
                "one new ticket, the Cast resolution, one native cast"
            );
        });
    }

    #[test]
    fn replacing_a_request_that_a_stop_waits_on_hands_the_new_ticket_to_the_stop() {
        fixture(|store, port| {
            interrupt(store, port);
            let current = port.cast_intent();
            store
                .state
                .update(|state| state.stop_pending = Some(current));
            store.cancel_replacement();
            assert_eq!(
                store.state.with_untracked(|state| state.stop_pending),
                Some(current + 1),
                "the stop keeps waiting, now on the new ticket"
            );
        });
    }

    #[test]
    fn replacing_a_pending_request_retires_the_whole_one_and_clears_the_interruption() {
        fixture(|store, port| {
            interrupt(store, port);
            let before = effects(port);
            store.cancel_replacement();
            assert_eq!(
                effects(port),
                (before.0 + 1, vec![StreamPurpose::Cast], 1),
                "one new ticket, the Cast resolution, one native cast"
            );
            assert!(!store.interrupted(), "the interruption goes with it");
        });
    }

    /// `play_here` while a cast is connecting is not the retirement above:
    /// the viewer hands playback back to this device, and the local start
    /// must wait for the remote session's stop. On a remote receiver it
    /// keeps the current ticket (the stop is its own request) and leaves the
    /// native cast alone; on a local receiver it takes a new one and drops
    /// the native cast. Both cancel the Cast resolution first.
    fn play_here_while_connecting(
        remote: bool,
    ) -> ((u64, Vec<StreamPurpose>, usize), u64, Option<u64>) {
        fixture(|store, port| {
            // A ticket other than the port's first, so a kept ticket cannot
            // be mistaken for a default.
            port.next_cast_intent();
            port.next_cast_intent();
            store.state.update(|state| {
                state.busy = true;
                state.remote = remote;
            });
            let before = effects(port);
            store.local_action(LocalAction::PlayHere);
            let after = effects(port);
            let pending = store.state.with_untracked(|state| state.local_pending);
            (after, before.0, pending)
        })
    }

    #[test]
    fn play_here_on_a_remote_receiver_keeps_the_ticket_and_skips_the_native_cast() {
        let (after, ticket, pending) = play_here_while_connecting(true);
        assert_eq!(
            after,
            (ticket, vec![StreamPurpose::Cast], 0),
            "resolution cancelled, ticket kept, no native cancel"
        );
        assert_eq!(
            pending,
            Some(ticket),
            "the local start waits on that ticket"
        );
    }

    #[test]
    fn play_here_on_a_local_receiver_takes_a_new_ticket_and_cancels_the_native_cast() {
        let (after, ticket, pending) = play_here_while_connecting(false);
        assert_eq!(
            after,
            (ticket + 1, vec![StreamPurpose::Cast], 1),
            "resolution cancelled, a new ticket, one native cancel"
        );
        assert_eq!(
            pending,
            Some(ticket + 1),
            "the local start waits on the new ticket"
        );
    }
    /// A start that fails before the receiver has the channel gives back the
    /// per-use unlock its admission activated, unless the channel still plays
    /// here; both Live TV and Sports hand off through this start.
    #[test]
    fn a_cast_start_that_fails_early_gives_the_pin_unlock_back_unless_it_plays_here() {
        use std::cell::Cell;

        use crate::stores::fakes::cast::{
            DeferredTasks, FakeCastPort, RecordingUi, hooks, sample_receiver,
        };
        use crate::stores::fakes::playback_controllers_tests::seeded::{
            SeedOptions, run_seeded_async,
        };

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let schedule = env.runtime.schedule();
                let authority = iptv_runtime::Runtime::playback_authority(&*schedule, 0)
                    .expect("seeded authority");
                let grant = env
                    .runtime
                    .authorize_cast_playback(authority.clone())
                    .await
                    .expect("authorization check")
                    .expect("seeded grant");
                let (epg, local) =
                    iptv_guide::combined::epg_channel(&*schedule, 0).expect("seeded epg channel");
                let key = schedule.channel_key(0).expect("channel key");
                let target = iptv_core::parental::Target::live(
                    authority.source(),
                    authority.channel().id.as_str(),
                );
                // What plays here when the start comes (none; the channel
                // itself; another channel, as when Sports starts a game while
                // another channel plays) and what is given back.
                let other = iptv_core::parental::Target::live(authority.source(), "another");
                for (playing_row, ended) in [
                    (None, vec![target.clone()]),
                    (Some(0usize), Vec::new()),
                    (Some(1usize), vec![target.clone()]),
                ] {
                    let resolution = epg.resolve(
                        local,
                        None,
                        iptv_runtime::time::playback_clock(1_800_000_000, None),
                    );
                    let tasks = DeferredTasks::default();
                    let port = FakeCastPort::default();
                    *port.state.cast_target.borrow_mut() =
                        Some((Target::Network(sample_receiver("tv-1", "TV")), key.clone()));
                    *port.state.plan_channel.borrow_mut() = Some(CastChannelPlan {
                        key: key.clone(),
                        resolution,
                        context: None,
                        authority: authority.clone(),
                    });
                    *port.state.authorize_grant.borrow_mut() = Some(grant.clone());
                    // No source resolves: the start fails before the receiver.
                    *port.state.resolve_source.borrow_mut() = None;

                    let playing = Rc::new(Cell::new(playing_row));
                    let mut h = hooks();
                    let playing_read = Rc::clone(&playing);
                    h.playing_channel = Rc::new(move || playing_read.get());
                    let (live, elsewhere) = (target.clone(), other.clone());
                    h.live_target = Rc::new(move |row| {
                        Some(if row == 0 {
                            live.clone()
                        } else {
                            elsewhere.clone()
                        })
                    });
                    let ui = RecordingUi::default();
                    let store =
                        CastStore::new(true, port.clone(), tasks.clone(), ui.clone(), ui, h);

                    assert!(store.change(0));
                    tasks.poll();
                    assert!(!store.is_busy(), "the failed start has finished");
                    assert_eq!(
                        *port.state.ended_transfers.borrow(),
                        ended,
                        "playing: {playing_row:?}"
                    );
                }
            })
        });
    }
}
