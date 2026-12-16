use super::*;
use iptv_core::parental::Target;
use iptv_guide::playback::SourceAuthority;
use iptv_providers::{
    model::{M3uSourceConfig, SourceConfig},
    secret::SecretUrl,
};
use std::pin::Pin;
use std::{
    task::{Context, Wake, Waker},
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(5);

struct Ready(mpsc::Sender<()>);
impl Wake for Ready {
    fn wake(self: Arc<Self>) {
        let _ = self.0.send(());
    }
}

struct Handoff {
    started: mpsc::Sender<()>,
    allow: oneshot::Receiver<()>,
    remote: Arc<Relay>,
}
impl Prepared for Handoff {
    fn load(&mut self) -> Task<'_, ()> {
        unreachable!()
    }
    fn allow(self: Box<Self>, authorization: &Authorization) -> Task<'_, Admitted> {
        Box::pin(async move {
            let Handoff {
                started,
                allow,
                remote,
            } = *self;
            let result = authorization
                .while_current(async {
                    started.send(()).unwrap();
                    allow.await.unwrap();
                    Ok(())
                })
                .await;
            if let Err(error) = result {
                remote.retire().await;
                return Err(error);
            }
            Ok(Admitted {
                remote,
                paused: false,
            })
        })
    }
}

struct Relay {
    entering: mpsc::Sender<()>,
    close: Mutex<Option<oneshot::Receiver<()>>>,
    stop_reply: Mutex<Option<oneshot::Receiver<()>>>,
}
impl Remote for Relay {
    fn command(&self, command: Command) -> Task<'_, ()> {
        assert_eq!(command, Command::Stop);
        let reply = self.stop_reply.lock().unwrap().take().expect("one STOP");
        Box::pin(async {
            // Keep the control connection unresponsive until after the owner has drained.
            let _ = reply.await;
            Ok(())
        })
    }
    fn state(&self) -> Task<'_, RemoteState> {
        unreachable!()
    }
    fn retire(&self) -> Retirement<'_> {
        let close = self.close.lock().unwrap().take().expect("one retirement");
        Box::pin(async move {
            self.entering.send(()).unwrap();
            close.await.unwrap();
        })
    }
}

type Admission<'a> = Pin<Box<dyn Future<Output = Result<bool, Error>> + 'a>>;

fn wait_for_admission(
    mut admission: Admission<'_>,
    waker: &Waker,
    notified: &mpsc::Receiver<()>,
) -> Result<bool, Error> {
    // Draining joins retirement; delivering the worker's Join result can wake us later.
    let deadline = Instant::now() + WAIT;
    let mut cx = Context::from_waker(waker);
    loop {
        if let std::task::Poll::Ready(result) = admission.as_mut().poll(&mut cx) {
            return result;
        }
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .expect("cast admission timed out");
        notified
            .recv_timeout(remaining)
            .expect("cast admission wake");
    }
}

struct Trial<'a> {
    admission: Option<Admission<'a>>,
    allow: Option<oneshot::Sender<()>>,
    notified: mpsc::Receiver<()>,
    waker: Waker,
    retirement: RetirementCheck,
    _stop_reply: oneshot::Sender<()>,
}

struct RetirementCheck {
    stopping: mpsc::Receiver<()>,
    release: oneshot::Sender<()>,
    released: mpsc::Receiver<()>,
}

impl RetirementCheck {
    fn finish(self) {
        self.stopping.recv_timeout(WAIT).unwrap();
        assert_eq!(
            self.released.try_recv(),
            Err(mpsc::TryRecvError::Empty),
            "retain claim while the upstream closes"
        );
        self.release.send(()).unwrap();
        assert_eq!(
            self.released.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}

fn owner() -> Runtime {
    let owner = Runtime::new(crate::Ports::for_tests());
    owner.start_services();
    owner
}

impl<'a> Trial<'a> {
    fn begin(owner: &'a Runtime) -> Self {
        let source = SourceAuthority::new(
            1,
            "incarnation".into(),
            SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new("https://example.test/generated.m3u"),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        );
        let catalog = iptv_providers::m3u::parse_m3u(
            "#EXTM3U\n#EXTINF:-1,Generated\nhttps://example.test/live.ts\n",
        );
        let authority = source.resolve(&catalog.channels.items[0]);
        let target = Target::live(1, authority.channel().id.as_str());
        // Apply the owner's initial policy, then take the same grant snapshot as a handoff.
        owner.parental_policy_changed();
        owner.parental.borrow_mut().access.unlock(
            target.clone(),
            crate::time::since_epoch().as_millis() as u64,
        );
        let grant = ExternalPlaybackAuthorization::new(
            owner.parental_snapshot(),
            target.clone(),
            vec![target],
        );
        assert!(grant.is_current());
        let (started, admitting) = mpsc::channel();
        let (allow, gate) = oneshot::channel();
        let (entering, stopping) = mpsc::channel();
        let (release, close) = oneshot::channel();
        let (stop_reply, wait_for_stop) = oneshot::channel();
        let prepared = Handoff {
            started,
            allow: gate,
            remote: Arc::new(Relay {
                entering,
                close: Mutex::new(Some(close)),
                stop_reply: Mutex::new(Some(wait_for_stop)),
            }),
        };
        let (claim, released) = mpsc::channel::<()>();
        let dest = Destination {
            receiver: iptv_core::cast::Target::Network(Receiver {
                name: "Generated TV".into(),
                id: "googlecast:generated".into(),
                protocol: iptv_core::cast::NetworkProtocol::GoogleCast,
            }),
            key: "generated".into(),
            authority,
        };
        let admission = Box::pin(owner.admit_cast(
            owner.next_cast_intent(),
            Box::new(prepared),
            dest,
            Box::new(claim),
            grant,
        ));
        let (wake, notified) = mpsc::channel();
        let waker = Waker::from(Arc::new(Ready(wake)));
        let mut trial = Self {
            admission: Some(admission),
            allow: Some(allow),
            notified,
            waker,
            _stop_reply: stop_reply,
            retirement: RetirementCheck {
                stopping,
                release,
                released,
            },
        };
        assert!(trial.poll().is_pending());
        admitting.recv_timeout(WAIT).unwrap();
        trial
    }

    fn poll(&mut self) -> std::task::Poll<Result<bool, Error>> {
        self.admission
            .as_mut()
            .unwrap()
            .as_mut()
            .poll(&mut Context::from_waker(&self.waker))
    }

    fn verify_denied(self, owner: &Runtime) {
        self.retirement.finish();
        assert_eq!(
            wait_for_admission(self.admission.unwrap(), &self.waker, &self.notified),
            Err(Error::Denied)
        );
        assert!(owner.cast_target().is_none());
        assert!(owner.drain_services());
    }

    fn offer(&mut self) {
        self.allow.take().unwrap().send(()).unwrap();
        self.notified.recv_timeout(WAIT).unwrap();
    }
}

#[test]
fn cancel_pending_cast_retires_the_intent_and_returns_the_new_ticket() {
    let owner = owner();
    let earlier = owner.next_cast_intent();
    let ticket = owner.cancel_pending_cast();
    assert_eq!(ticket, earlier + 1, "one new ticket");
    assert!(owner.cast_intent_current(ticket));
    assert!(
        !owner.cast_intent_current(earlier),
        "the earlier request is retired"
    );
    assert!(owner.drain_services());
}

/// A native route picker that counts the requests to drop its pending cast.
struct RecordingNative(Arc<std::sync::atomic::AtomicUsize>);
impl port::NativePort for RecordingNative {
    fn view_id(&self) -> Option<u64> {
        None
    }
    fn prepare(&self, _source: iptv_core::playback::PlaySource) -> Task<'_, Box<dyn Prepared>> {
        unreachable!()
    }
    fn cancel_pending(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[test]
fn cancel_pending_cast_also_cancels_the_cast_resolution_and_the_native_cast() {
    let cancels = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut ports = crate::Ports::for_tests();
    ports.native_cast = Some(Arc::new(RecordingNative(Arc::clone(&cancels))));
    let owner = Runtime::new(ports);
    owner.start_services();
    let resolving = CancelToken::new();
    owner
        .catalog
        .pending_resolutions()
        .borrow_mut()
        .insert(crate::model::StreamPurpose::Cast, (1, resolving.clone()));
    let earlier = owner.next_cast_intent();
    let ticket = owner.cancel_pending_cast();
    assert_eq!(ticket, earlier + 1, "one new ticket");
    assert!(
        !owner.cast_intent_current(earlier),
        "the request is retired"
    );
    assert!(resolving.is_canceled(), "the Cast resolution is cancelled");
    assert!(
        !owner
            .catalog
            .pending_resolutions()
            .borrow()
            .contains_key(&crate::model::StreamPurpose::Cast)
    );
    assert_eq!(
        cancels.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the native cast in flight is cancelled once"
    );
    assert!(owner.drain_services());
}

#[test]
fn cancel_during_allow_keeps_the_claim_until_relay_shutdown() {
    let owner = owner();
    let mut trial = Trial::begin(&owner);
    drop(trial.admission.take());
    assert_eq!(
        trial.retirement.released.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    );
    trial.allow.take().unwrap().send(()).unwrap();
    trial.retirement.finish();
    assert!(owner.drain_services());
}

#[test]
fn cancel_before_publication_keeps_the_claim_until_relay_shutdown() {
    let owner = owner();
    let mut trial = Trial::begin(&owner);
    trial.offer();
    drop(trial.admission.take());
    trial.retirement.finish();
    assert!(owner.cast_target().is_none());
    assert!(owner.drain_services());
}

#[test]
fn revoked_grant_cannot_publish_an_offered_relay() {
    let owner = owner();
    let mut trial = Trial::begin(&owner);
    trial.offer();
    owner.parental_lock();
    assert!(trial.poll().is_pending());
    trial.verify_denied(&owner);
}

#[test]
fn relock_retires_the_relay_while_receiver_settlement_is_pending() {
    let owner = owner();
    let trial = Trial::begin(&owner);
    owner.parental_lock();
    trial.verify_denied(&owner);
}

#[test]
fn relock_retires_an_offer_while_its_owner_is_suspended() {
    let owner = owner();
    let mut trial = Trial::begin(&owner);
    trial.offer();
    owner.parental_lock();
    trial.verify_denied(&owner);
}

#[test]
fn owner_shutdown_retires_a_suspended_cast_admission() {
    let owner = owner();
    let mut trial = Trial::begin(&owner);
    trial.offer();
    let admission = trial.admission.take().unwrap();
    std::thread::scope(|scope| {
        scope.spawn(move || trial.retirement.finish());
        assert!(owner.drain_services());
    });
    assert!(owner.cast_target().is_none());
    assert_eq!(
        wait_for_admission(admission, &trial.waker, &trial.notified),
        Err(Error::Denied)
    );
}

#[test]
fn owner_shutdown_retires_an_active_cast_without_waiting_for_the_receiver_stop_reply() {
    let owner = owner();
    let mut trial = Trial::begin(&owner);
    trial.offer();
    assert_eq!(trial.poll(), std::task::Poll::Ready(Ok(false)));
    assert!(owner.cast_target().is_some());
    std::thread::scope(|scope| {
        scope.spawn(move || trial.retirement.finish());
        assert!(owner.drain_services());
    });
    assert!(owner.cast_target().is_none());
}

#[test]
fn dropping_an_undrained_owner_retires_its_active_cast() {
    let owner = owner();
    let retirement = {
        let mut trial = Trial::begin(&owner);
        trial.offer();
        assert_eq!(trial.poll(), std::task::Poll::Ready(Ok(false)));
        trial.retirement
    };
    std::thread::scope(|scope| {
        scope.spawn(move || retirement.finish());
        drop(owner);
    });
}
