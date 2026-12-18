//! In-memory [`CastPort`] and unit tests for [`CastStore`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::{Context, Waker};

use iptv_core::cast::{Command, Controls, Error, NetworkProtocol, Receiver, Target};
use iptv_core::playback::PlaySource;
use iptv_guide::playback::{PlaybackContext, Resolution, ResolutionAuthority};
use iptv_runtime::cast::{
    Destination, ExternalPlaybackAuthorization, PairingPrompt, Prepared, Source, SourceFormat,
};
use iptv_runtime::model::{ResolveFailure, StreamPurpose};
use nsh_core::element::{Runtime, create_root};

use crate::stores::{
    cast::{
        AirPlayEvent, CastChannelPlan, CastChooserAction, CastHooks, CastPort, CastStore,
        FirewallKind, PairingAction,
    },
    ports::{BoxFuture, KeyboardPort, NoticePort, StoreNotice, TaskPort},
};

type PendingPrepared = futures_channel::oneshot::Receiver<Result<Box<dyn Prepared>, Error>>;

/// Shared mutable state behind [`FakeCastPort`] so tests can configure
/// capabilities, receivers, and inspect commands.
pub(crate) struct FakeCastState {
    scans: RefCell<Option<Vec<PendingScan>>>,
    pub(crate) cast_available: Cell<bool>,
    pub(crate) network_cast_available: Cell<bool>,
    pub(crate) native_cast_available: Cell<bool>,
    pub(crate) native_cast_view: Cell<Option<u64>>,
    pub(crate) cast_target: RefCell<Option<(Target, String)>>,
    pub(crate) cast_channel_target: RefCell<Option<iptv_core::live::ChannelTarget>>,
    pub(crate) resolved_channels: RefCell<Vec<(iptv_core::live::ChannelTarget, usize)>>,
    pub(crate) cast_controls: Cell<Option<Controls>>,
    pub(crate) active_ticket: Cell<Option<u64>>,
    pub(crate) intent: Cell<u64>,
    pub(crate) airplay_firewall_notice: Cell<bool>,
    pub(crate) airplay_firewall_acknowledged: Cell<bool>,
    pub(crate) airplay_casting_enabled: Cell<bool>,
    pub(crate) is_linux: Cell<bool>,
    pub(crate) is_linux_or_windows: Cell<bool>,
    pub(crate) is_tv: Cell<bool>,
    pub(crate) local_ipv4_subnet: RefCell<Option<String>>,
    pub(crate) firewall_kind: Cell<FirewallKind>,
    pub(crate) airplay_ports: Cell<(u16, u16)>,
    pub(crate) discovered_receivers: RefCell<Vec<Receiver>>,
    pub(crate) copied: RefCell<Vec<String>>,
    pub(crate) commands: RefCell<Vec<Command>>,
    pub(crate) pending_command:
        RefCell<Option<futures_channel::oneshot::Receiver<Result<(), Error>>>>,
    pub(crate) plan_channel: RefCell<Option<CastChannelPlan>>,
    pub(crate) planned_channels: RefCell<Vec<usize>>,
    pub(crate) authorize_grant: RefCell<Option<ExternalPlaybackAuthorization>>,
    pub(crate) resolve_source: RefCell<Option<PlaySource>>,
    pub(crate) pending_prepare_native: RefCell<Option<PendingPrepared>>,
    pub(crate) allow_reserve_and_load: Cell<bool>,
    pub(crate) pending_admit:
        RefCell<Option<futures_channel::oneshot::Receiver<Result<bool, Error>>>>,
    pub(crate) canceled_resolutions: RefCell<Vec<StreamPurpose>>,
    pub(crate) canceled_native_casts: Cell<usize>,
    pub(crate) replaced_network_casts: Cell<usize>,
    pub(crate) replaced_native_casts: Cell<usize>,
    /// The targets whose transferred per-use unlock the store gave back.
    pub(crate) ended_transfers: RefCell<Vec<iptv_core::parental::Target>>,
}

impl Default for FakeCastState {
    fn default() -> Self {
        Self {
            scans: RefCell::default(),
            cast_available: Cell::new(true),
            network_cast_available: Cell::new(true),
            native_cast_available: Cell::new(false),
            native_cast_view: Cell::new(None),
            cast_target: RefCell::new(None),
            cast_channel_target: RefCell::new(None),
            resolved_channels: RefCell::new(vec![(
                iptv_core::live::ChannelTarget {
                    key: "ch-1".to_owned(),
                    identity: None,
                },
                0,
            )]),
            cast_controls: Cell::new(None),
            active_ticket: Cell::new(None),
            intent: Cell::new(1),
            airplay_firewall_notice: Cell::new(false),
            airplay_firewall_acknowledged: Cell::new(false),
            airplay_casting_enabled: Cell::new(true),
            is_linux: Cell::new(true),
            is_linux_or_windows: Cell::new(true),
            is_tv: Cell::new(false),
            local_ipv4_subnet: RefCell::new(Some("192.168.1.0/24".to_owned())),
            firewall_kind: Cell::new(FirewallKind::Ufw),
            airplay_ports: Cell::new((7000, 7001)),
            discovered_receivers: RefCell::new(Vec::new()),
            copied: RefCell::new(Vec::new()),
            commands: RefCell::new(Vec::new()),
            pending_command: RefCell::new(None),
            plan_channel: RefCell::new(None),
            planned_channels: RefCell::new(Vec::new()),
            authorize_grant: RefCell::new(None),
            resolve_source: RefCell::new(None),
            pending_prepare_native: RefCell::new(None),
            allow_reserve_and_load: Cell::new(false),
            pending_admit: RefCell::new(None),
            canceled_resolutions: RefCell::new(Vec::new()),
            canceled_native_casts: Cell::new(0),
            replaced_network_casts: Cell::new(0),
            replaced_native_casts: Cell::new(0),
            ended_transfers: RefCell::new(Vec::new()),
        }
    }
}

/// An in-memory [`CastPort`] with no mDNS, network, or native AirPlay I/O.
#[derive(Clone, Default)]
pub(crate) struct FakeCastPort {
    pub(crate) state: Rc<FakeCastState>,
}

impl CastPort for FakeCastPort {
    fn cast_available(&self) -> bool {
        self.state.cast_available.get()
    }

    fn network_cast_available(&self) -> bool {
        self.state.network_cast_available.get()
    }

    fn native_cast_available(&self) -> bool {
        self.state.native_cast_available.get()
    }

    fn native_cast_view(&self) -> Option<u64> {
        self.state.native_cast_view.get()
    }

    fn cast_target(&self) -> Option<(Target, String)> {
        self.state.cast_target.borrow().clone()
    }

    fn cast_channel_target(&self) -> Option<iptv_core::live::ChannelTarget> {
        self.state.cast_channel_target.borrow().clone().or_else(|| {
            self.state.cast_target.borrow().as_ref().map(|(_, key)| {
                iptv_core::live::ChannelTarget {
                    key: key.clone(),
                    identity: None,
                }
            })
        })
    }

    fn cast_controls(&self) -> Option<Controls> {
        self.state.cast_controls.get()
    }

    fn active_cast_ticket(&self) -> Option<u64> {
        self.state.active_ticket.get()
    }

    fn cast_intent(&self) -> u64 {
        self.state.intent.get()
    }

    fn next_cast_intent(&self) -> u64 {
        let next = self.state.intent.get().saturating_add(1);
        self.state.intent.set(next);
        next
    }

    fn cast_intent_current(&self, ticket: u64) -> bool {
        self.state.intent.get() == ticket
    }

    fn cancel_stream_resolution(&self, purpose: StreamPurpose) {
        self.state.canceled_resolutions.borrow_mut().push(purpose);
    }

    fn cancel_pending_native_cast(&self) {
        self.state
            .canceled_native_casts
            .set(self.state.canceled_native_casts.get() + 1);
    }

    fn cancel_pending_cast(&self) -> u64 {
        let ticket = self.next_cast_intent();
        self.cancel_stream_resolution(StreamPurpose::Cast);
        self.cancel_pending_native_cast();
        ticket
    }

    fn airplay_firewall_notice(&self) -> bool {
        self.state.airplay_firewall_notice.get()
    }

    fn airplay_firewall_acknowledged(&self) -> bool {
        self.state.airplay_firewall_acknowledged.get()
    }

    fn acknowledge_airplay_firewall(&self) {
        self.state.airplay_firewall_acknowledged.set(true);
    }

    fn airplay_casting_enabled(&self) -> bool {
        self.state.airplay_casting_enabled.get()
    }

    fn is_linux(&self) -> bool {
        self.state.is_linux.get()
    }

    fn is_linux_or_windows(&self) -> bool {
        self.state.is_linux_or_windows.get()
    }

    fn is_tv(&self) -> bool {
        self.state.is_tv.get()
    }

    fn local_ipv4_subnet(&self) -> Option<String> {
        self.state.local_ipv4_subnet.borrow().clone()
    }

    fn detect_linux_firewall(&self) -> FirewallKind {
        self.state.firewall_kind.get()
    }

    fn airplay_ports(&self) -> (u16, u16) {
        self.state.airplay_ports.get()
    }

    fn copy_clipboard(&self, text: String) {
        self.state.copied.borrow_mut().push(text);
    }

    fn plan_channel(&self, channel: usize) -> Option<CastChannelPlan> {
        self.state.planned_channels.borrow_mut().push(channel);
        self.state.plan_channel.borrow_mut().take()
    }

    fn resolve_channel(&self, target: &iptv_core::live::ChannelTarget) -> Option<usize> {
        self.state
            .resolved_channels
            .borrow()
            .iter()
            .find(|(candidate, _)| candidate == target)
            .map(|(_, row)| *row)
    }

    fn cast_receivers_progressively(
        &self,
        mut progress: Box<dyn FnMut(Vec<Receiver>)>,
    ) -> BoxFuture<Result<Vec<Receiver>, Error>> {
        if let Some(scans) = self.state.scans.borrow_mut().as_mut() {
            let (finish, result) = futures_channel::oneshot::channel();
            scans.push(PendingScan {
                airplay: self.airplay_casting_enabled(),
                progress,
                finish,
            });
            return Box::pin(async move { result.await.unwrap() });
        }
        let found = self.state.discovered_receivers.borrow().clone();
        Box::pin(async move {
            progress(found.clone());
            Ok(found)
        })
    }

    fn authorize_cast_playback(
        &self,
        _authority: ResolutionAuthority,
    ) -> BoxFuture<Option<ExternalPlaybackAuthorization>> {
        let grant = self.state.authorize_grant.borrow().clone();
        Box::pin(async move { grant })
    }

    fn resolve_stream(
        &self,
        _purpose: StreamPurpose,
        _resolution: Resolution,
        _context: Option<Rc<PlaybackContext>>,
    ) -> BoxFuture<Result<PlaySource, ResolveFailure>> {
        let source = self.state.resolve_source.borrow().clone();
        Box::pin(async move { source.ok_or(ResolveFailure::Cancelled) })
    }

    fn apply_user_agent(&self, _headers: &mut Vec<(String, String)>) {}

    fn viewing_cast_format(
        &self,
        _source: &PlaySource,
        _authority: &ResolutionAuthority,
    ) -> SourceFormat {
        SourceFormat::Unknown
    }

    fn prepare_cast(
        &self,
        _ticket: u64,
        _receiver: Receiver,
        _source: Source,
        _authority: ResolutionAuthority,
        _grant: ExternalPlaybackAuthorization,
        _pairing: PairingPrompt,
    ) -> BoxFuture<Result<Box<dyn Prepared>, Error>> {
        Box::pin(async { Err(Error::Unavailable) })
    }

    fn prepare_native_cast(
        &self,
        _source: PlaySource,
    ) -> BoxFuture<Result<Box<dyn Prepared>, Error>> {
        let pending = self.state.pending_prepare_native.borrow_mut().take();
        Box::pin(async move {
            match pending {
                Some(rx) => rx.await.unwrap_or(Err(Error::Unavailable)),
                None => Err(Error::Unavailable),
            }
        })
    }

    fn replace_native_cast(&self) -> BoxFuture<Result<(), Error>> {
        let state = Rc::clone(&self.state);
        Box::pin(async move {
            state
                .replaced_native_casts
                .set(state.replaced_native_casts.get() + 1);
            Ok(())
        })
    }

    fn replace_network_cast(&self) -> BoxFuture<iptv_runtime::cast::CastObservation<()>> {
        let state = Rc::clone(&self.state);
        Box::pin(async move {
            state
                .replaced_network_casts
                .set(state.replaced_network_casts.get() + 1);
            iptv_runtime::cast::CastObservation {
                result: Ok(()),
                viewer_stopped: false,
            }
        })
    }

    fn cast_command(&self, command: Command) -> BoxFuture<iptv_runtime::cast::CastObservation<()>> {
        let state = Rc::clone(&self.state);
        let pending = state.pending_command.borrow_mut().take();
        Box::pin(async move {
            state.commands.borrow_mut().push(command);
            let result = match pending {
                Some(rx) => rx.await.unwrap_or(Err(Error::Unavailable)),
                None => Ok(()),
            };
            iptv_runtime::cast::CastObservation {
                result,
                viewer_stopped: false,
            }
        })
    }

    fn reserve_cast_viewing(&self, _source: iptv_library::SourceId) -> Option<Box<dyn Send>> {
        self.state
            .allow_reserve_and_load
            .get()
            .then(|| Box::new(()) as Box<dyn Send>)
    }

    fn load_cast(
        &self,
        _ticket: u64,
        prepared: Box<dyn Prepared>,
        _grant: ExternalPlaybackAuthorization,
    ) -> BoxFuture<Result<Box<dyn Prepared>, Error>> {
        let allow = self.state.allow_reserve_and_load.get();
        Box::pin(async move {
            if allow {
                Ok(prepared)
            } else {
                Err(Error::Unavailable)
            }
        })
    }

    fn retire_viewing_inputs(&self, _surface: usize) -> BoxFuture<()> {
        Box::pin(async {})
    }

    fn admit_cast(
        &self,
        _ticket: u64,
        _prepared: Box<dyn Prepared>,
        _destination: Destination,
        _claim: Box<dyn Send>,
        _grant: ExternalPlaybackAuthorization,
    ) -> BoxFuture<Result<bool, Error>> {
        let pending = self.state.pending_admit.borrow_mut().take();
        Box::pin(async move {
            match pending {
                Some(rx) => rx.await.unwrap_or(Err(Error::Unavailable)),
                None => Ok(false),
            }
        })
    }

    fn flush_native_cast(&self) -> BoxFuture<()> {
        Box::pin(async {})
    }

    fn poll_cast(&self, _ticket: u64) -> BoxFuture<iptv_runtime::cast::CastObservation> {
        Box::pin(async {
            iptv_runtime::cast::CastObservation {
                result: Err(Error::Unavailable),
                viewer_stopped: false,
            }
        })
    }

    fn forget_cast_pairing(&self, _receiver: Receiver) -> BoxFuture<Result<(), Error>> {
        Box::pin(async { Ok(()) })
    }

    fn cast_last_peer_ip(&self) -> Option<String> {
        None
    }

    fn parental_end_transfer(&self, target: &iptv_core::parental::Target) {
        self.state.ended_transfers.borrow_mut().push(target.clone());
    }
}

/// Default hooks for [`CastStore`] unit tests.
pub(crate) fn fake_prepared() -> Box<dyn Prepared> {
    struct FakePrepared;
    impl Prepared for FakePrepared {
        fn load(&mut self) -> iptv_runtime::cast::Task<'_, ()> {
            Box::pin(async { Ok(()) })
        }
        fn allow(
            self: Box<Self>,
            _authorization: &iptv_runtime::cast::Authorization,
        ) -> iptv_runtime::cast::Task<'_, iptv_runtime::cast::Admitted> {
            Box::pin(async { Err(Error::Unavailable) })
        }
    }
    Box::new(FakePrepared)
}

/// Default hooks for [`CastStore`] unit tests.
pub(crate) fn hooks() -> CastHooks {
    CastHooks {
        can_cast_playback: Rc::new(|_| true),
        playing_channel: Rc::new(|| Some(0)),
        main_channel_key: Rc::new(|| Some("ch-1".to_owned())),
        main_channel_target: Rc::new(|| {
            Some(iptv_core::live::ChannelTarget {
                key: "ch-1".to_owned(),
                identity: None,
            })
        }),
        is_paused: Rc::new(|| false),
        handoff_stop_local: Rc::new(|_| {}),
        handoff_remote_key: Rc::new(|_| {}),
        handoff_remote_channel: Rc::new(|_| {}),
        handoff_set_paused: Rc::new(|_, _| {}),
        handoff_clear_playing: Rc::new(|| {}),
        handoff_return: Rc::new(|_, _| {}),
        cancel_external_handoff: Rc::new(|| {}),
        live_target: Rc::new(|_| None),
        is_cast_chooser_open: Rc::new(|| false),
        chooser: Rc::new(|_| {}),
    }
}

#[derive(Clone, Default)]
struct ReadyTasks;

impl TaskPort for ReadyTasks {
    fn spawn(&self, mut task: BoxFuture<()>) {
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let _ = task.as_mut().poll(&mut cx);
    }
}

#[derive(Clone, Default)]
pub(crate) struct RecordingUi {
    pub(crate) notices: Rc<RefCell<Vec<StoreNotice>>>,
    keyboard_dismissed: Rc<Cell<usize>>,
}

impl NoticePort for RecordingUi {
    fn notify(&self, notice: StoreNotice) {
        self.notices.borrow_mut().push(notice);
    }
}

impl KeyboardPort for RecordingUi {
    fn dismiss_keyboard(&self) {
        self.keyboard_dismissed
            .set(self.keyboard_dismissed.get() + 1);
    }
}

pub(crate) fn sample_receiver(id: &str, name: &str) -> Receiver {
    Receiver {
        id: id.to_owned(),
        name: name.to_owned(),
        protocol: NetworkProtocol::GoogleCast,
    }
}

#[test]
fn cast_store_open_discovers_receivers_and_pushes_to_chooser() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (_root, ()) = create_root(|| {
        let port = FakeCastPort::default();
        port.state
            .discovered_receivers
            .borrow_mut()
            .push(sample_receiver("tv-living", "Living Room TV"));

        let chooser_events = Rc::new(RefCell::new(Vec::<Vec<String>>::new()));
        let mut h = hooks();
        h.is_cast_chooser_open = Rc::new(|| true);
        let recorded = Rc::clone(&chooser_events);
        h.chooser = Rc::new(move |action| {
            if let CastChooserAction::ShowReceivers(receivers, _) = action {
                recorded
                    .borrow_mut()
                    .push(receivers.into_iter().map(|r| r.name).collect());
            }
        });

        let ui = RecordingUi::default();
        let store = CastStore::new(true, port, ReadyTasks, ui.clone(), ui, h);
        assert!(store.available());

        store.open();
        let seen = chooser_events.borrow();
        assert!(
            seen.iter()
                .any(|names| names == &vec!["Living Room TV".to_owned()]),
            "expected discovered receiver in chooser updates, got {seen:?}"
        );

        // Secondary windows never expose cast.
        let secondary = CastStore::new(
            false,
            FakeCastPort::default(),
            ReadyTasks,
            RecordingUi::default(),
            RecordingUi::default(),
            hooks(),
        );
        assert!(!secondary.available());
    });
}

#[test]
fn cast_store_airplay_events_track_routes_and_menu_serial() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (_root, ()) = create_root(|| {
        let port = FakeCastPort::default();
        port.state.native_cast_available.set(true);
        port.state.native_cast_view.set(Some(42));
        let ui = RecordingUi::default();
        let store = CastStore::new(true, port, ReadyTasks, ui.clone(), ui, hooks());

        assert!(!store.airplay_offered());
        let initial_serial = store.airplay_menu_serial();

        store.airplay_event(AirPlayEvent::RoutesDetected(true));
        assert!(store.airplay_offered());

        store.bump_airplay_menu();
        assert!(store.airplay_menu_serial() > initial_serial);

        store.airplay_event(AirPlayEvent::RoutesDetected(false));
        assert!(!store.airplay_offered());
    });
}

#[test]
fn cast_store_firewall_setup_copies_ufw_rules_and_acknowledges() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (_root, ()) = create_root(|| {
        let port = FakeCastPort::default();
        port.state.firewall_kind.set(FirewallKind::Ufw);
        port.state.airplay_ports.set((7000, 7001));
        let ui = RecordingUi::default();
        let store = CastStore::new(true, port.clone(), ReadyTasks, ui.clone(), ui, hooks());

        assert!(store.prompt().is_none());
        store.pairing_action(PairingAction::ShowAirPlaySetup);
        assert!(store.prompt().is_some());
        assert!(store.firewall_help().is_some());

        store.pairing_action(PairingAction::CopyFirewall);
        let copied = port.state.copied.borrow();
        assert_eq!(copied.len(), 1);
        assert!(copied[0].contains("ufw allow from 192.168.1.0/24 to any port 7000 proto tcp"));
        drop(copied);

        store.pairing_action(PairingAction::FinishFirewall);
        assert!(port.state.airplay_firewall_acknowledged.get());
        assert!(store.prompt().is_none());
    });
}

#[derive(Clone, Default)]
pub(crate) struct DeferredTasks(Rc<RefCell<Vec<BoxFuture<()>>>>);
impl DeferredTasks {
    pub(crate) fn poll(&self) {
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        loop {
            let mut batch = std::mem::take(&mut *self.0.borrow_mut());
            if batch.is_empty() {
                break;
            }
            let mut pending = Vec::new();
            let mut progressed = false;
            for mut task in batch.drain(..) {
                if task.as_mut().poll(&mut cx).is_pending() {
                    pending.push(task);
                } else {
                    progressed = true;
                }
            }
            let spawned = !self.0.borrow().is_empty();
            pending.extend(std::mem::take(&mut *self.0.borrow_mut()));
            *self.0.borrow_mut() = pending;
            if !progressed && !spawned {
                break;
            }
        }
    }
}
impl TaskPort for DeferredTasks {
    fn spawn(&self, future: BoxFuture<()>) {
        self.0.borrow_mut().push(future);
    }
}

#[test]
fn cast_store_reopen_while_discovering_shows_chooser_and_publishes_after_channel_change() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (_root, ()) = create_root(|| {
        let receiver = Receiver {
            id: "airplay:generated".to_owned(),
            name: "Generated TV".to_owned(),
            protocol: NetworkProtocol::AirPlay,
        };
        let port = FakeCastPort::default();
        port.state
            .discovered_receivers
            .borrow_mut()
            .push(receiver.clone());
        let tasks = DeferredTasks::default();
        let ui = RecordingUi::default();
        let chooser_open = Rc::new(Cell::new(false));
        let shown: Rc<RefCell<Vec<Vec<Receiver>>>> = Rc::default();
        let channel = Rc::new(RefCell::new(Some("channel:a".to_owned())));

        let mut test_hooks = hooks();
        let open_flag = chooser_open.clone();
        test_hooks.is_cast_chooser_open = Rc::new(move || open_flag.get());
        let open_on_show = chooser_open.clone();
        let shown_log = shown.clone();
        test_hooks.chooser = Rc::new(move |action| {
            if let CastChooserAction::ShowReceivers(receivers, _) = action {
                open_on_show.set(true);
                shown_log.borrow_mut().push(receivers);
            }
        });
        let ch_hook = channel.clone();
        test_hooks.main_channel_key = Rc::new(move || ch_hook.borrow().clone());

        let store = CastStore::new(true, port, tasks.clone(), ui.clone(), ui, test_hooks);

        // First open starts discovery (held in DeferredTasks) and opens the chooser.
        store.open();
        assert_eq!(tasks.0.borrow().len(), 1);
        assert_eq!(shown.borrow().len(), 1);

        // Close chooser, switch channel, and reopen while discovery is still in flight.
        chooser_open.set(false);
        *channel.borrow_mut() = Some("channel:b".to_owned());
        store.open();
        assert!(
            chooser_open.get(),
            "reopening while discovering shows chooser"
        );
        assert_eq!(tasks.0.borrow().len(), 1, "does not spawn a duplicate scan");
        assert_eq!(shown.borrow().len(), 2);

        // Re-invoking open while already open and discovering does not clobber the chooser.
        store.open();
        assert_eq!(shown.borrow().len(), 2);

        // Completing the in-flight scan publishes discovered receivers to the reopened chooser.
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        for mut fut in tasks.0.borrow_mut().drain(..) {
            assert!(fut.as_mut().poll(&mut cx).is_ready());
        }
        assert_eq!(shown.borrow().last().unwrap(), &vec![receiver]);
    });
}

struct PendingScan {
    airplay: bool,
    progress: Box<dyn FnMut(Vec<Receiver>)>,
    finish: futures_channel::oneshot::Sender<Result<Vec<Receiver>, Error>>,
}

struct Picker {
    store: CastStore,
    port: FakeCastPort,
    tasks: DeferredTasks,
    open: Rc<Cell<bool>>,
    shown: Rc<RefCell<Vec<Receiver>>>,
}

impl Picker {
    fn new() -> Self {
        let port = FakeCastPort::default();
        port.state.scans.replace(Some(Vec::new()));
        let tasks = DeferredTasks::default();
        let ui = RecordingUi::default();
        let open = Rc::new(Cell::new(false));
        let shown = Rc::new(RefCell::new(Vec::new()));
        let mut hooks = hooks();
        let visible = open.clone();
        hooks.is_cast_chooser_open = Rc::new(move || visible.get());
        let show = open.clone();
        let rows = shown.clone();
        hooks.chooser = Rc::new(move |action| {
            if let CastChooserAction::ShowReceivers(receivers, _) = action {
                show.set(true);
                rows.replace(receivers);
            }
        });
        let store = CastStore::new(true, port.clone(), tasks.clone(), ui.clone(), ui, hooks);
        Self {
            store,
            port,
            tasks,
            open,
            shown,
        }
    }

    fn reopen(&self, airplay: bool) {
        self.open.set(false);
        self.port.state.airplay_casting_enabled.set(airplay);
        self.store.open();
    }

    // Poll the one task that owns the transport. A second spawn here
    // would let two scans replace each other's native routes.
    fn poll(&self) {
        let mut tasks = self.tasks.0.borrow_mut();
        assert_eq!(tasks.len(), 1);
        if tasks[0]
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_ready()
        {
            tasks.clear();
        }
    }

    fn next(&self) -> PendingScan {
        self.poll();
        let mut scans = self.port.state.scans.borrow_mut();
        let scans = scans.as_mut().unwrap();
        assert_eq!(scans.len(), 1);
        scans.pop().unwrap()
    }
}

#[test]
fn cast_store_only_the_latest_request_can_replace_a_retiring_scan() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (_root, ()) = create_root(|| {
        let old = sample_receiver("old", "Original TV");
        let fresh = sample_receiver("fresh", "New TV");
        for result in [
            Ok(vec![old.clone()]),
            Err(Error::Cancelled),
            Err(Error::Unknown),
        ] {
            let p = Picker::new();
            p.reopen(true);
            let mut original = p.next();
            (original.progress)(vec![old.clone()]);
            assert_eq!(&*p.shown.borrow(), std::slice::from_ref(&old));
            p.reopen(false);
            p.reopen(true);
            (original.progress)(vec![old.clone()]);
            assert!(p.shown.borrow().is_empty());
            original.finish.send(result).unwrap();
            let mut current = p.next();
            assert!(current.airplay);
            assert!(p.shown.borrow().is_empty());
            (current.progress)(vec![fresh.clone()]);
            (original.progress)(vec![old.clone()]);
            assert_eq!(&*p.shown.borrow(), std::slice::from_ref(&fresh));
            current.finish.send(Ok(vec![fresh.clone()])).unwrap();
            p.poll();
            assert!(p.tasks.0.borrow().is_empty());
            (current.progress)(vec![old.clone()]);
            assert_eq!(&*p.shown.borrow(), std::slice::from_ref(&fresh));
        }
    });
}

#[test]
fn cast_store_a_failed_mode_change_still_retires_cached_routes() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (_root, ()) = create_root(|| {
        let p = Picker::new();
        p.reopen(true);
        let old = sample_receiver("old", "Original TV");
        p.next().finish.send(Ok(vec![old.clone()])).unwrap();
        p.poll();
        assert_eq!(&*p.shown.borrow(), std::slice::from_ref(&old));
        p.reopen(false);
        let off = p.next();
        assert!(!off.airplay);
        off.finish.send(Err(Error::Unknown)).unwrap();
        p.poll();
        p.reopen(true);
        let mut current = p.next();
        assert!(p.shown.borrow().is_empty());
        let fresh = sample_receiver("fresh", "New TV");
        (current.progress)(vec![fresh.clone()]);
        assert_eq!(&*p.shown.borrow(), std::slice::from_ref(&fresh));
        current.finish.send(Ok(vec![fresh])).unwrap();
        p.poll();
    });
}

#[test]
fn cast_store_queued_replacement_needs_an_open_available_picker() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (_root, ()) = create_root(|| {
        enum Loss {
            Closed,
            Network,
            Playback,
        }
        for loss in [Loss::Closed, Loss::Network, Loss::Playback] {
            let p = Picker::new();
            p.reopen(true);
            let mut original = p.next();
            p.reopen(false);
            match loss {
                Loss::Closed => p.open.set(false),
                Loss::Network => {
                    p.port.state.network_cast_available.set(false);
                    p.store.open();
                }
                Loss::Playback => p.port.state.cast_available.set(false),
            }
            (original.progress)(vec![sample_receiver("old", "Old TV")]);
            original.finish.send(Ok(vec![])).unwrap();
            p.poll();
            assert!(p.tasks.0.borrow().is_empty());
            assert_eq!(p.open.get(), !matches!(loss, Loss::Closed));
            assert!(p.shown.borrow().is_empty());
            p.port.state.cast_available.set(true);
            p.port.state.network_cast_available.set(true);
            p.reopen(false);
            let current = p.next();
            assert!(!current.airplay);
            current.finish.send(Ok(vec![])).unwrap();
            p.poll();
        }
    });
}

#[test]
fn cast_store_fixed_protocol_hosts_ignore_the_hidden_switch() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (_root, ()) = create_root(|| {
        let p = Picker::new();
        p.port.state.is_linux_or_windows.set(false);
        p.reopen(true);
        let mut scan = p.next();
        let tv = sample_receiver("tv", "TV");
        (scan.progress)(vec![tv.clone()]);
        p.reopen(false);
        assert_eq!(&*p.shown.borrow(), std::slice::from_ref(&tv));
        scan.finish.send(Ok(vec![tv])).unwrap();
        p.poll();
        assert!(p.tasks.0.borrow().is_empty());
    });
}

#[test]
fn cast_store_rechecks_delayed_dispatch_and_drops_work_for_disposed_windows() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, p) = create_root(Picker::new);
    p.reopen(true);
    p.port.state.airplay_casting_enabled.set(false);
    let mut old = p.next();
    assert!(!old.airplay);
    p.reopen(true);
    owner.dispose();
    (old.progress)(vec![sample_receiver("old", "Old TV")]);
    old.finish.send(Ok(vec![])).unwrap();
    p.poll();
    assert!(p.shown.borrow().is_empty());
    assert!(p.tasks.0.borrow().is_empty());
    assert!(p.port.state.scans.borrow().as_ref().unwrap().is_empty());

    // A second owner sharing the port cannot start a competing search.
    let (_secondary, ()) = create_root(|| {
        let ui = RecordingUi::default();
        let secondary = CastStore::new(
            false,
            p.port.clone(),
            super::NoTasks,
            ui.clone(),
            ui,
            hooks(),
        );
        secondary.open();
    });
}

#[test]
fn cast_start_cancels_pending_external_handoff() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (_root, ()) = create_root(|| {
        let parsed = iptv_providers::m3u::parse_m3u(
            "#EXTM3U\n#EXTINF:-1 tvg-id=\"one\" group-title=\"News\",One\nhttps://example.test/one.ts\n",
        );
        let source = std::sync::Arc::new(iptv_guide::playback::SourceAuthority::new(
            7,
            "inc-1".to_owned(),
            iptv_providers::model::SourceConfig::M3u(iptv_providers::model::M3uSourceConfig {
                location: iptv_providers::SecretUrl::new("https://example.test/list.m3u"),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        ));
        let schedule = iptv_guide::EpgSchedule::from_catalog(
            &parsed.groups,
            &parsed.channels.items,
            iptv_epg::GuideStore::new(),
            1_800_000_000,
        )
        .with_source_authority(Some(source));
        let authority = schedule.resolution_authority(0).expect("seeded authority");
        let resolution = schedule.resolve(
            0,
            None,
            iptv_runtime::time::playback_clock(1_800_000_000, None),
        );
        let port = FakeCastPort::default();
        *port.state.plan_channel.borrow_mut() = Some(CastChannelPlan {
            key: "ch-1".to_owned(),
            resolution,
            context: None,
            authority,
        });
        let canceled = Rc::new(Cell::new(0usize));
        let canceled_hook = Rc::clone(&canceled);
        let mut h = hooks();
        h.live_target = Rc::new(|_| Some(iptv_core::parental::Target::live(7, "ch-1")));
        h.cancel_external_handoff = Rc::new(move || canceled_hook.set(canceled_hook.get() + 1));
        let ui = RecordingUi::default();
        let store = CastStore::new(true, port, DeferredTasks::default(), ui.clone(), ui, h);

        store.select(sample_receiver("tv-1", "TV"));
        assert_eq!(
            canceled.get(),
            1,
            "starting a cast must cancel any pending external handoff"
        );
    });
}
