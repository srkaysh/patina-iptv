//! The actual picker and playback controls with a generated Cast receiver.
use crate::AppHeadlessExt;
use crate::{Headless, personalization, recorded::Recorded};
use iptv_app::{CastHandoffWrite, CastPublication, take_cast_publications, take_handoff_writes};
use iptv_core::{
    cast::{Command, Controls, Error, NetworkProtocol, Receiver, RemoteState},
    playback::PlaySource,
};
use iptv_runtime::cast::{
    Admitted, Authorization, DiscoveryProgress, Port, Prepared, Remote, Retirement, Task,
};
use iptv_settings::{Settings, Value};
use personalization::step;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Clone, Default)]
struct FakeCast {
    scans: Option<Arc<DiscoveryScans>>,
    events: Arc<Mutex<Vec<&'static str>>>,
    states: Arc<Mutex<VecDeque<Result<RemoteState, Error>>>>,
    observations: Recorded<usize>,
    next_command: Arc<Mutex<Option<tokio::sync::oneshot::Receiver<()>>>>,
    load_error: Option<Error>,
    prepare_error: Arc<Mutex<Option<Error>>>,
    allow_error: Option<Error>,
    next_allow_error: Arc<Mutex<Option<Error>>>,
    discovery_error: Arc<Mutex<Option<Error>>>,
    initially_paused: bool,
    paused: Arc<AtomicBool>,
    stop_unconfirmed: bool,
    viewer_stopped: Arc<AtomicBool>,
    discovered_name: Arc<Mutex<Option<String>>>,
    offline: Arc<AtomicBool>,
    requires_pairing: bool,
    controls: Option<Controls>,
    changed_identity: Arc<AtomicBool>,
    airplay: bool,
    extra_airplay: bool,
    pending_forget: Arc<Mutex<Option<tokio::sync::oneshot::Receiver<()>>>>,
    held_prepare: Arc<Mutex<Option<tokio::sync::oneshot::Receiver<()>>>>,
    held_discovery: Arc<Mutex<Option<tokio::sync::oneshot::Receiver<()>>>>,
    held_load: Arc<Mutex<Option<tokio::sync::oneshot::Receiver<()>>>>,
}

impl FakeCast {
    fn hold_next_command(&self) -> tokio::sync::oneshot::Sender<()> {
        let (send, receive) = tokio::sync::oneshot::channel();
        *self.next_command.lock().unwrap() = Some(receive);
        send
    }

    fn load_with_phase(&mut self, phase: &'static str) -> Task<'_, ()> {
        Box::pin(async move {
            self.events.lock().unwrap().push("load");
            let held = self.held_load.lock().unwrap().take();
            if let Some(held) = held {
                let _ = held.await;
            }
            iptv_runtime::boundary_delay::wait("cast", phase, None).await;
            self.load_error.map_or(Ok(()), Err)
        })
    }

    fn command_with_phase(&self, phase: &'static str, command: Command) -> Task<'_, ()> {
        Box::pin(async move {
            let event = match command {
                Command::Pause => "pause",
                Command::Play => "play",
                Command::Stop => "disconnected at stop",
                _ => panic!("unexpected control {command:?}"),
            };
            self.events.lock().unwrap().push(event);
            let held = self.next_command.lock().unwrap().take();
            if let Some(held) = held {
                let _ = held.await;
            }
            iptv_runtime::boundary_delay::wait("cast", phase, None).await;
            if command == Command::Stop {
                Err(Error::Unavailable)
            } else {
                match command {
                    Command::Pause => self.paused.store(true, Ordering::SeqCst),
                    Command::Play => self.paused.store(false, Ordering::SeqCst),
                    _ => {}
                }
                Ok(())
            }
        })
    }

    fn state_with_phase(&self, phase: &'static str) -> Task<'_, RemoteState> {
        Box::pin(async move {
            iptv_runtime::boundary_delay::wait("cast", phase, None).await;
            self.states.lock().unwrap().pop_front().unwrap_or_else(|| {
                if self.paused.load(Ordering::SeqCst) {
                    Ok(RemoteState::Paused)
                } else {
                    Ok(RemoteState::Playing)
                }
            })
        })
    }
}

impl Port for FakeCast {
    fn configure_airplay(&self, mode: iptv_runtime::cast::AirPlayMode) {
        if let Some(scans) = &self.scans {
            *scans.mode.lock().unwrap() = Some(mode);
        }
    }

    fn forget(&self, receiver: Receiver) -> Task<'_, ()> {
        Box::pin(async move {
            assert_eq!(receiver.protocol, NetworkProtocol::AirPlay);
            let wait = self.pending_forget.lock().unwrap().take();
            if let Some(wait) = wait {
                self.events.lock().unwrap().push("forget pending");
                wait.await.map_err(|_| Error::Cancelled)?;
            }
            iptv_runtime::boundary_delay::wait("cast", "network.forget", None).await;
            assert!(self.changed_identity.swap(false, Ordering::SeqCst));
            self.events.lock().unwrap().push("forgot pairing");
            Ok(())
        })
    }

    fn discover(&self) -> Task<'_, Vec<Receiver>> {
        Box::pin(async move {
            iptv_runtime::boundary_delay::wait("cast", "network.discover", None).await;
            if self.offline.load(Ordering::SeqCst) {
                return Ok(Vec::new());
            }
            let mut receivers = vec![Receiver {
                name: self
                    .discovered_name
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| "Generated TV".into()),
                id: if self.airplay {
                    "airplay:generated"
                } else {
                    "googlecast:generated"
                }
                .into(),
                protocol: if self.airplay {
                    NetworkProtocol::AirPlay
                } else {
                    NetworkProtocol::GoogleCast
                },
            }];
            if self.extra_airplay {
                receivers.push(Receiver {
                    id: "airplay:second".into(),
                    name: "Generated AirPlay".into(),
                    protocol: NetworkProtocol::AirPlay,
                });
            }
            Ok(receivers)
        })
    }
    fn discover_progress(&self, progress: DiscoveryProgress) -> Task<'_, Vec<Receiver>> {
        if let Some(scans) = &self.scans {
            return scans.scan(progress);
        }
        Box::pin(async move {
            let held = self.held_discovery.lock().unwrap().take();
            if let Some(held) = held {
                progress(self.discover().await?);
                self.events.lock().unwrap().push("scanning");
                let _ = held.await;
                let result = self.discover().await;
                self.events.lock().unwrap().push("scanned");
                if let Some(error) = self.discovery_error.lock().unwrap().take() {
                    return Err(error);
                }
                return result;
            }
            self.discover().await
        })
    }
    fn prepare(
        &self,
        receiver: Receiver,
        _source: iptv_runtime::cast::Source,
        _configured_provider: bool,
        pairing: iptv_runtime::cast::PairingPrompt,
    ) -> Task<'_, Box<dyn Prepared>> {
        assert!(matches!(
            receiver.id.as_str(),
            "googlecast:generated" | "airplay:generated" | "airplay:second"
        ));
        Box::pin(async move {
            let held = self.held_prepare.lock().unwrap().take();
            if let Some(held) = held {
                self.events.lock().unwrap().push("connecting");
                let _ = held.await;
            }
            iptv_runtime::boundary_delay::wait("cast", "network.prepare", None).await;
            if let Some(error) = self.prepare_error.lock().unwrap().take() {
                return Err(error);
            }
            if receiver.protocol == NetworkProtocol::AirPlay
                && self.changed_identity.load(Ordering::SeqCst)
            {
                self.events.lock().unwrap().push("identity changed");
                return Err(Error::PairingIdentityChanged);
            }
            if self.requires_pairing {
                self.events.lock().unwrap().push("pairing");
                let code = pairing.request().await?;
                assert_eq!(code.as_str(), "0123");
                self.events.lock().unwrap().push("paired");
            }
            Ok(Box::new(self.clone()) as Box<dyn Prepared>)
        })
    }
}
impl Prepared for FakeCast {
    fn load(&mut self) -> Task<'_, ()> {
        self.load_with_phase("network.load")
    }
    fn allow(self: Box<Self>, authorization: &Authorization) -> Task<'_, Admitted> {
        Box::pin(authorization.while_current(async move {
            self.events.lock().unwrap().push("allow");
            iptv_runtime::boundary_delay::wait("cast", "network.allow", None).await;
            if let Some(error) = self
                .next_allow_error
                .lock()
                .unwrap()
                .take()
                .or(self.allow_error)
            {
                return Err(error);
            }
            self.paused.store(self.initially_paused, Ordering::SeqCst);
            Ok(Admitted {
                paused: self.initially_paused,
                remote: Arc::new(*self),
            })
        }))
    }
}
impl Remote for FakeCast {
    fn controls(&self) -> Option<Controls> {
        Some(self.controls.unwrap_or(Controls::ALL))
    }

    fn command(&self, command: Command) -> Task<'_, ()> {
        self.command_with_phase("network.command", command)
    }
    fn stop_checked(&self) -> Task<'_, ()> {
        Box::pin(async move {
            self.stop().await;
            if self.stop_unconfirmed {
                return Err(Error::StopUnconfirmed);
            }
            Ok(())
        })
    }
    fn state(&self) -> Task<'_, RemoteState> {
        self.state_with_phase("network.state")
    }
    fn viewer_stopped(&self) -> bool {
        // The runtime reads this on the engine thread after receiving the worker reply.
        self.observations.record(|count| *count += 1);
        self.viewer_stopped.load(Ordering::SeqCst)
    }
    fn retire(&self) -> Retirement<'_> {
        Box::pin(async {
            self.events.lock().unwrap().push("retire");
            iptv_runtime::boundary_delay::wait("cast", "network.retire", None).await;
        })
    }
}

// These fixtures disable guide.switch_delay. Keep time fixed until the player
// actually opens the preview, then activate the same channel to expand it.
fn choose_fullscreen(app: &mut Headless) {
    step(app.press_key("enter"));
    wait_for_preview(app);
    step(app.press_key("enter"));
}

fn wait_for_preview(app: &mut Headless) {
    step(
        app.wait_outside("the preview plays", Duration::from_secs(5), || {
            iptv_app::player_has_source(0)
        }),
    );
}

// After the caller observes admission or a poll reply, finish that engine
// turn at fixed time. NSH's set_timeout starts its delay when the spawned
// task first runs, which can be after the handoff clears its busy flag.
fn poll_receiver(app: &mut Headless) {
    assert!(
        app.settle(),
        "arm the receiver monitor before advancing time"
    );
    step(app.fast_forward(Duration::from_secs(3)));
}

fn show_controls(app: &mut Headless) {
    if !app.screen().matches("id:play-bar-back").unwrap() {
        step(app.press("id:video"));
    }
    step(app.wait_for("id:play-bar-back"));
}
/// [`show_controls`] with the bar's whole idle delay ahead: a bar already
/// up hides on its own 3 s after the last input, its controls (Apple's
/// AirPlay one among them) with it, and a handoff can take that long on a
/// slow runner. A tap on the video hides a bar that shows (or, had it just
/// hidden, shows it afresh); the next one shows it afresh.
fn show_controls_afresh(app: &mut Headless) {
    if app.screen().matches("id:play-bar-back").unwrap() {
        step(app.press("id:video"));
    }
    show_controls(app);
}
/// The play bar with its Cast control ready: no handoff in flight. The
/// control is in the bar, which hides on its own 3 s after the last input
/// while the handoff runs: wait for the handoff off the bar, then show the
/// bar afresh to read the control.
fn ready_controls(app: &mut Headless) {
    step(crate::isolated::wait_outside(
        app,
        "no cast handoff in flight",
        Duration::from_secs(10),
        || !iptv_app::cast_busy(),
    ));
    show_controls_afresh(app);
    step(
        app.wait_until("Cast button accepts input", Duration::from_secs(10), |s| {
            s.accessibility_state("id:play-bar-cast")
                .is_ok_and(|state| !state.busy && !state.disabled)
        }),
    );
}
fn open_cast(app: &mut Headless) {
    ready_controls(app);
    step(app.play_bar_option("Cast to TV"));
}

fn start_generated_tv(home: crate::isolated::Home, fake: &FakeCast) -> personalization::Fixture {
    iptv_app::install_test_cast_port(Arc::new(fake.clone()));
    let mut settings = Settings::new();
    settings
        .set("guide.after_choosing", Value::choice("stay"))
        .unwrap();
    settings.set("guide.switch_delay", Value::ms(0)).unwrap();
    settings
        .set("playlists.max_connections", Value::Int(1))
        .unwrap();
    let mut fixture = personalization::start(home, settings);
    let app = &mut fixture.app;
    choose_fullscreen(app);
    fixture
}

fn select_generated_tv(home: crate::isolated::Home, fake: &FakeCast) -> personalization::Fixture {
    let mut fixture = start_generated_tv(home, fake);
    let app = &mut fixture.app;
    open_cast(app);
    let suffix = if fake.extra_airplay && !fake.airplay {
        "id:chooser-items >> text:Generated TV · Chromecast"
    } else {
        generated_tv_row(fake.airplay)
    };
    step(app.wait_for(suffix));
    step(app.press(suffix));
    fixture
}

fn generated_tv_row(airplay: bool) -> &'static str {
    if airplay {
        "id:chooser-items >> text:Generated TV · AirPlay"
    } else {
        "id:chooser-items >> text:Generated TV"
    }
}

fn pick_generated_tv(app: &mut Headless, airplay: bool) {
    let row = generated_tv_row(airplay);
    step(app.wait_for(row));
    step(app.press(row));
}

#[test]
fn pairing_cancel_keeps_local_playback_and_retry_preserves_leading_zeroes() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast {
        requires_pairing: true,
        controls: Some(Controls::NONE),
        airplay: true,
        ..Default::default()
    };
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    let pin = "id:cast-pairing-pin";
    step(app.wait_for(pin));
    assert!(iptv_app::player_has_source(0));
    assert_eq!(*fake.events.lock().unwrap(), ["pairing"]);
    step(app.press("text:Cancel"));
    step(
        app.wait_until("pairing was dismissed", Duration::from_secs(10), |screen| {
            !screen.matches(pin).unwrap()
        }),
    );
    assert!(iptv_app::player_has_source(0));
    assert_eq!(*fake.events.lock().unwrap(), ["pairing"]);

    open_cast(app);
    pick_generated_tv(app, true);
    step(app.wait_for(pin));
    step(app.type_text(pin, "012"));
    step(app.submit(pin));
    assert!(app.screen().matches(pin).unwrap());
    step(app.type_text(pin, "3"));
    step(app.submit(pin));
    step(
        app.wait_outside("paired handoff", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"allow") && !iptv_app::player_has_source(0)
        }),
    );
    assert_eq!(
        *fake.events.lock().unwrap(),
        ["pairing", "pairing", "paired", "load", "allow"]
    );
    ready_controls(app);
    assert!(!app.screen().matches("id:play-bar-play-pause").unwrap());
    open_cast(app);
    step(app.press("id:chooser-items >> text:This device"));
    step(
        app.wait_outside("local playback resumed", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    assert_eq!(
        *fake.events.lock().unwrap(),
        [
            "pairing",
            "pairing",
            "paired",
            "load",
            "allow",
            "retire",
            "disconnected at stop"
        ]
    );
}

#[test]
fn a_first_airplay_cast_shows_the_firewall_commands_until_the_viewer_continues() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("IPTV_TEST_AIRPLAY_FIREWALL", "1")],
    ) else {
        return;
    };
    let fake = FakeCast {
        airplay: true,
        ..Default::default()
    };
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    let title = "text:Allow AirPlay in this computer's firewall";
    step(app.wait_for(title));
    assert!(fake.events.lock().unwrap().is_empty());
    assert!(iptv_app::player_has_source(0));

    // Back and Cancel drop the cast and leave the notice for next time.
    step(app.back());
    step(app.wait_for_gone(title, Duration::from_secs(10)));
    open_cast(app);
    pick_generated_tv(app, true);
    step(app.wait_for(title));
    step(app.press("text:Cancel"));
    step(app.wait_for_gone(title, Duration::from_secs(10)));
    assert!(fake.events.lock().unwrap().is_empty());
    assert!(iptv_app::player_has_source(0));

    open_cast(app);
    pick_generated_tv(app, true);
    step(app.wait_for(title));
    step(app.press("text:Continue"));
    step(
        app.wait_outside("cast after continuing", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"allow") && !iptv_app::player_has_source(0)
        }),
    );

    open_cast(app);
    step(app.press("id:chooser-items >> text:This device"));
    step(
        app.wait_outside("local playback resumes", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    open_cast(app);
    pick_generated_tv(app, true);
    step(app.wait_outside(
        "the next cast connects at once",
        Duration::from_secs(10),
        || !iptv_app::player_has_source(0),
    ));
    assert!(!app.screen().matches(title).unwrap());
}

#[test]
fn stopping_playback_closes_a_firewall_notice_that_was_waiting_to_cast() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("IPTV_TEST_AIRPLAY_FIREWALL", "1")],
    ) else {
        return;
    };
    let fake = FakeCast {
        extra_airplay: true,
        ..Default::default()
    };
    // A Chromecast cast is active when the AirPlay receiver is chosen.
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(
        app.wait_outside("first cast started", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"allow") && !iptv_app::player_has_source(0)
        }),
    );
    open_cast(app);
    let row = "id:chooser-items >> text:Generated AirPlay · AirPlay";
    step(app.wait_for(row));
    step(app.press(row));
    let title = "text:Allow AirPlay in this computer's firewall";
    step(app.wait_for(title));
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    step(app.wait_for_gone(title, Duration::from_secs(10)));
    assert!(!iptv_app::player_has_source(0));
}

#[test]
fn a_changed_airplay_identity_requires_an_explicit_forget_and_new_selection() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast {
        changed_identity: Arc::new(AtomicBool::new(true)),
        airplay: true,
        ..Default::default()
    };
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(app.wait_for("text:Forget pairing"));
    assert!(iptv_app::player_has_source(0));
    step(app.press("text:Cancel"));
    assert!(fake.changed_identity.load(Ordering::SeqCst));

    open_cast(app);
    pick_generated_tv(app, true);
    step(app.wait_for("text:Forget pairing"));
    step(app.press("text:Forget pairing"));
    // The fake clears the identity, then records the forget.
    step(
        app.wait_outside("old pairing removed", Duration::from_secs(10), || {
            !fake.changed_identity.load(Ordering::SeqCst)
                && fake.events.lock().unwrap().contains(&"forgot pairing")
        }),
    );
    assert!(iptv_app::player_has_source(0));
    assert_eq!(
        *fake.events.lock().unwrap(),
        ["identity changed", "identity changed", "forgot pairing"]
    );
    open_cast(app);
    pick_generated_tv(app, true);
    step(app.wait_outside(
        "new route selection started playback",
        Duration::from_secs(10),
        || fake.events.lock().unwrap().contains(&"allow") && !iptv_app::player_has_source(0),
    ));
}

#[test]
fn an_unreadable_airplay_pairing_can_be_reset_without_ending_local_playback() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast {
        prepare_error: Arc::new(Mutex::new(Some(Error::PairingStorage))),
        changed_identity: Arc::new(AtomicBool::new(true)),
        airplay: true,
        ..Default::default()
    };
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(app.wait_for("text:Could not access the AirPlay pairing."));
    assert!(iptv_app::player_has_source(0));
    assert!(!app.screen().matches("text:Forget pairing").unwrap());
    *fake.prepare_error.lock().unwrap() = Some(Error::PairingInvalid);
    open_cast(app);
    pick_generated_tv(app, true);
    step(app.wait_for("text:The saved AirPlay pairing is invalid."));
    step(app.press("text:Forget pairing"));
    // The fake clears the identity, then records the forget.
    step(
        app.wait_outside("invalid pairing removed", Duration::from_secs(10), || {
            !fake.changed_identity.load(Ordering::SeqCst)
                && fake.events.lock().unwrap().contains(&"forgot pairing")
        }),
    );
    assert!(iptv_app::player_has_source(0));
    assert_eq!(*fake.events.lock().unwrap(), ["forgot pairing"]);
}

#[test]
fn airplay_timing_errors_identify_the_udp_problem_and_keep_local_playback() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast {
        prepare_error: Arc::new(Mutex::new(Some(Error::AirPlayTimingSocket { port: None }))),
        airplay: true,
        ..Default::default()
    };
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(app.wait_for("text:Could not start AirPlay UDP timing."));
    assert!(iptv_app::player_has_source(0));

    for (error, notification) in [
        (
            Error::AirPlayTimingSocket { port: Some(54183) },
            "text:AirPlay UDP timing failed on port 54183.",
        ),
        (
            Error::AirPlayTiming { port: 54183 },
            "text:AirPlay timing did not arrive. Allow UDP port 54183 from the receiver.",
        ),
    ] {
        *fake.prepare_error.lock().unwrap() = Some(error);
        open_cast(app);
        pick_generated_tv(app, true);
        step(app.wait_for(notification));
        assert!(iptv_app::player_has_source(0));
    }
    assert!(fake.events.lock().unwrap().is_empty());
}

#[test]
fn casting_stop_is_honored_while_forgetting_another_receivers_pairing() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast {
        changed_identity: Arc::new(AtomicBool::new(true)),
        extra_airplay: true,
        ..Default::default()
    };
    let (release, wait) = tokio::sync::oneshot::channel();
    *fake.pending_forget.lock().unwrap() = Some(wait);
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(
        app.wait_outside("first cast started", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"allow") && !iptv_app::player_has_source(0)
        }),
    );
    open_cast(app);
    step(app.wait_for("id:chooser-items >> text:Generated AirPlay · AirPlay"));
    step(app.press("id:chooser-items >> text:Generated AirPlay · AirPlay"));
    step(app.wait_for("text:Forget pairing"));
    step(app.press("text:Forget pairing"));
    step(
        app.wait_outside("forget is pending", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"forget pending")
        }),
    );
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    release.send(()).unwrap();
    step(
        app.wait_outside("active receiver retired", Duration::from_secs(10), || {
            fake.events
                .lock()
                .unwrap()
                .contains(&"disconnected at stop")
        }),
    );
    assert!(!iptv_app::player_has_source(0));
}

#[test]
fn remote_controls_and_play_here_recover_one_connection_after_disconnect() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(
        app.wait_outside("handoff to TV", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"allow") && !iptv_app::player_has_source(0)
        }),
    );
    ready_controls(app);
    for event in ["pause", "play"] {
        step(app.press("id:play-bar-play-pause"));
        // The next press may land while this command is outstanding: it
        // waits for it rather than being lost.
        step(app.wait_outside(event, Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&event)
        }));
    }
    open_cast(app);
    assert!(
        !app.screen()
            .matches("id:chooser-items >> text:Pause")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("id:chooser-items >> text:Play")
            .unwrap()
    );
    step(app.press("id:chooser-items >> text:This device"));
    step(
        app.wait_outside("local playback resumes", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    assert_eq!(
        *fake.events.lock().unwrap(),
        [
            "load",
            "allow",
            "pause",
            "play",
            "retire",
            "disconnected at stop"
        ]
    );
}

#[test]
fn a_cast_return_keeps_the_saved_group_after_its_pin() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    iptv_app::install_test_cast_port(Arc::new(fake.clone()));
    let mut settings = Settings::new();
    settings.set("guide.switch_delay", Value::ms(0)).unwrap();
    settings
        .set("parental.live_enabled", Value::Bool(true))
        .unwrap();
    settings
        .set("parental.unlock_window", Value::choice("every_time"))
        .unwrap();
    let parsed = iptv_providers::m3u::parse_m3u(personalization::M3U);
    let key = parsed.channels.items[0].id.as_str();
    let mut fixture = personalization::launch_prepared(
        home,
        settings,
        |path, source| {
            let mut store = crate::isolated::open_database(path).unwrap();
            crate::resume_favorites::set_pin(&mut store);
            store
                .set_parental_blocked(&iptv_core::parental::Target::live(source.0, key), true)
                .unwrap();
        },
        |_| {},
        |_| {},
    );
    let app = &mut fixture.app;
    step(app.open_guide_groups());
    step(app.press("id:guide-groups >> role:tab[News]"));
    step(app.press_key("right"));
    step(app.wait_for("role:grid[News]"));
    step(app.press_key("enter"));
    crate::resume_favorites::unlock(app);
    crate::parental::wait_for_unlock(app);
    step(app.wait_outside(
        "the protected channel plays",
        Duration::from_secs(5),
        || iptv_app::player_has_source(0),
    ));
    step(app.press_key("enter"));

    let file = fixture
        .home
        .data_dir()
        .join(format!("last_channel-{}", fixture.source.0));
    let saved = serde_json::json!([key, parsed.groups[0].id.as_str()]);
    let stored = || {
        std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
    };
    step(
        app.wait_outside("the News group is saved", Duration::from_secs(5), || {
            stored().as_ref() == Some(&saved)
        }),
    );

    open_cast(app);
    pick_generated_tv(app, false);
    step(
        app.wait_outside("handoff to TV", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"allow") && !iptv_app::player_has_source(0)
        }),
    );
    show_controls_afresh(app);
    step(app.press("id:play-bar-back"));
    step(app.wait_for("role:grid[News]"));
    step(app.open_guide_groups());
    step(app.press("id:guide-groups >> role:tab[Sport]"));
    step(app.press_key("right"));
    step(app.wait_for("role:grid[Sport]"));
    step(app.press("id:guide-preview"));
    open_cast(app);
    step(app.press("id:chooser-items >> text:This device"));
    crate::resume_favorites::unlock(app);
    crate::parental::wait_for_unlock(app);
    step(
        app.wait_outside("local playback resumes", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    drop(fixture.app);

    assert_eq!(stored(), Some(saved));
}

/// A PIN-protected channel chosen while the TV casts, whose cast switch then
/// fails: the PIN's per-use unlock goes with the failed start, so choosing
/// the channel again asks for the PIN again.
#[test]
fn a_failed_cast_switch_after_the_pin_asks_for_the_pin_again() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    iptv_app::install_test_cast_port(Arc::new(fake.clone()));
    let mut settings = Settings::new();
    settings.set("guide.switch_delay", Value::ms(0)).unwrap();
    settings
        .set("parental.live_enabled", Value::Bool(true))
        .unwrap();
    settings
        .set("parental.unlock_window", Value::choice("every_time"))
        .unwrap();
    let parsed = iptv_providers::m3u::parse_m3u(personalization::M3U);
    let protected = parsed.channels.items[1].id.as_str();
    let mut fixture = personalization::launch_prepared(
        home,
        settings,
        |path, source| {
            let mut store = crate::isolated::open_database(path).unwrap();
            crate::resume_favorites::set_pin(&mut store);
            store
                .set_parental_blocked(
                    &iptv_core::parental::Target::live(source.0, protected),
                    true,
                )
                .unwrap();
        },
        |_| {},
        |_| {},
    );
    let app = &mut fixture.app;
    step(app.open_guide_groups());
    step(app.press("id:guide-groups >> role:tab[News]"));
    step(app.press_key("right"));
    step(app.wait_for("role:grid[News]"));
    // Local A, not protected, plays and is handed to the TV.
    step(app.press_key("enter"));
    wait_for_preview(app);
    step(app.press_key("enter"));
    open_cast(app);
    pick_generated_tv(app, false);
    step(
        app.wait_outside("handoff to TV", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"allow") && !iptv_app::cast_busy()
        }),
    );

    // Back to the guide, and the protected channel, whose cast start fails
    // after its PIN.
    *fake.prepare_error.lock().unwrap() = Some(Error::Refused);
    show_controls_afresh(app);
    step(app.press("id:play-bar-back"));
    step(app.wait_for("role:grid[News]"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    crate::resume_favorites::unlock(app);
    crate::parental::wait_for_unlock(app);
    step(
        app.wait_outside("the second start failed", Duration::from_secs(10), || {
            fake.prepare_error.lock().unwrap().is_none() && !iptv_app::cast_busy()
        }),
    );
    assert_eq!(
        fake.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| **e == "allow")
            .count(),
        1,
        "nothing reached the receiver after the first handoff"
    );

    // The retry: no unlock is left from the failed start.
    step(app.press_key("enter"));
    crate::resume_favorites::unlock(app);
    crate::parental::wait_for_unlock(app);
    step(app.wait_outside(
        "the retry is handed to the TV",
        Duration::from_secs(10),
        || {
            fake.events
                .lock()
                .unwrap()
                .iter()
                .filter(|e| **e == "allow")
                .count()
                == 2
                && !iptv_app::cast_busy()
        },
    ));
}

#[test]
fn play_here_restores_local_playback_and_reports_unconfirmed_stop() {
    let Some(home) = isolated!() else { return };
    take_handoff_writes();
    let fake = FakeCast {
        stop_unconfirmed: true,
        ..Default::default()
    };
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    open_cast(app);
    take_handoff_writes();
    step(app.press("id:chooser-items >> text:This device"));
    step(app.wait_for("text:Could not confirm that the TV stopped playback."));
    step(
        app.wait_outside("local playback resumes", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    let writes = take_handoff_writes();
    let trimmed = writes
        .iter()
        .skip_while(|write| matches!(write, CastHandoffWrite::PlaybackPaused(false)))
        .copied()
        .collect::<Vec<_>>();
    assert!(
        matches!(
            trimmed.as_slice(),
            [
                CastHandoffWrite::ClearPlaying,
                CastHandoffWrite::LookupChannel,
                CastHandoffWrite::RemoteChannel(Some(_)),
                CastHandoffWrite::PlaybackPaused(false),
                CastHandoffWrite::ReturnAfterControl(_)
            ]
        ),
        "{writes:?}"
    );
    assert_eq!(
        *fake.events.lock().unwrap(),
        ["load", "allow", "retire", "disconnected at stop"]
    );
}

#[test]
fn an_unconfirmed_system_stop_reports_the_receiver_result_and_releases_the_cast() {
    let Some(home) = isolated!() else { return };
    take_handoff_writes();
    let fake = FakeCast::default();
    fake.states
        .lock()
        .unwrap()
        .push_back(Err(Error::StopUnconfirmed));
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(
        app.wait_outside("cast admitted", Duration::from_secs(10), || {
            count(&fake, "allow") == 1 && !iptv_app::cast_busy()
        }),
    );
    poll_receiver(app);
    step(app.wait_for("text:Could not confirm that the TV stopped playback."));
    step(app.wait_for("text:Casting ended."));
    assert!(!iptv_app::player_has_source(0));
    assert_eq!(*fake.events.lock().unwrap(), ["load", "allow", "retire"]);
    take_handoff_writes();
    play_after_cast_ends(app);
    step(app.wait_outside(
        "reopen after unconfirmed system stop",
        Duration::from_secs(10),
        || iptv_app::player_has_source(0),
    ));
    let writes = take_handoff_writes();
    assert!(
        !writes.contains(&CastHandoffWrite::ClearPlaying),
        "Play must not clear the already empty channel: {writes:?}"
    );
}

#[test]
fn an_unconfirmed_provider_stop_keeps_local_playback_stopped() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    fake.states
        .lock()
        .unwrap()
        .push_back(Err(Error::ProviderStopUnconfirmed));
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(
        app.wait_outside("cast admitted", Duration::from_secs(10), || {
            count(&fake, "allow") == 1 && !iptv_app::cast_busy()
        }),
    );
    poll_receiver(app);
    step(app.wait_for("text:Could not confirm that the TV stopped playback."));
    assert!(!iptv_app::player_has_source(0));
    assert!(!app.screen().matches("id:cast-ended-status").unwrap());
    assert_eq!(*fake.events.lock().unwrap(), ["load", "allow", "retire"]);
}

#[test]
fn an_unconfirmed_system_stop_is_reported_while_forgetting_another_pairing() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast {
        changed_identity: Arc::new(AtomicBool::new(true)),
        extra_airplay: true,
        ..Default::default()
    };
    let (release, wait) = tokio::sync::oneshot::channel();
    *fake.pending_forget.lock().unwrap() = Some(wait);
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    open_cast(app);
    step(app.wait_for("id:chooser-items >> text:Generated AirPlay · AirPlay"));
    step(app.press("id:chooser-items >> text:Generated AirPlay · AirPlay"));
    step(app.wait_for("text:Forget pairing"));
    step(app.press("text:Forget pairing"));
    step(
        app.wait_outside("forget is pending", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"forget pending")
        }),
    );
    fake.states
        .lock()
        .unwrap()
        .push_back(Err(Error::StopUnconfirmed));
    poll_receiver(app);
    step(app.wait_for("text:Could not confirm that the TV stopped playback."));
    assert!(!iptv_app::player_has_source(0));
    release.send(()).unwrap();
    step(
        app.wait_outside("pairing removed", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"forgot pairing")
        }),
    );
    assert_eq!(
        *fake.events.lock().unwrap(),
        [
            "load",
            "allow",
            "identity changed",
            "forget pending",
            "retire",
            "forgot pairing"
        ]
    );
}

#[test]
fn cast_admission_publishes_controls_before_remote_becomes_active() {
    let Some(home) = isolated!() else { return };
    take_cast_publications();
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    ready_controls(&mut fixture.app);

    assert_eq!(
        take_cast_publications(),
        [
            CastPublication {
                controls: Controls::NONE,
                remote: false
            },
            CastPublication {
                controls: Controls::ALL,
                remote: false
            },
            CastPublication {
                controls: Controls::ALL,
                remote: true
            },
        ],
        "a subscriber must see receiver controls before remote playback becomes active"
    );
}

#[test]
fn play_pause_uses_the_receivers_confirmed_pause_state_at_handoff() {
    let Some(home) = isolated!() else { return };
    take_handoff_writes();
    let fake = FakeCast {
        initially_paused: true,
        ..Default::default()
    };
    // A later poll cannot supply the initial pause state for this test.
    fake.states
        .lock()
        .unwrap()
        .extend([Ok(RemoteState::Loading); 10]);
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(crate::isolated::wait_outside(
        app,
        "handoff to paused receiver",
        Duration::from_secs(10),
        || fake.events.lock().unwrap().contains(&"allow"),
    ));
    ready_controls(app);
    let writes = take_handoff_writes();
    let handoff = writes
        .iter()
        .position(|write| *write == CastHandoffWrite::PauseForLoad)
        .expect("the local pause starts the handoff");
    assert!(
        matches!(
            &writes[handoff..],
            [
                CastHandoffWrite::PauseForLoad,
                CastHandoffWrite::StopLocal,
                CastHandoffWrite::RemoteKey,
                CastHandoffWrite::LookupChannel,
                CastHandoffWrite::RemoteChannel(Some(_)),
                CastHandoffWrite::RemoteControls,
                CastHandoffWrite::RemoteActive,
                CastHandoffWrite::PlaybackPaused(true),
                ..,
            ]
        ),
        "{writes:?}"
    );
    step(app.press("id:play-bar-play-pause"));
    step(
        app.wait_outside("play the paused receiver", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"play")
        }),
    );
}

#[test]
fn no_receiver_request_keeps_local_playback() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast {
        load_error: Some(Error::NoRequest { relay_port: 53317 }),
        ..Default::default()
    };
    let mut fixture = select_generated_tv(home, &fake);
    step(fixture.app.wait_for(
        "text:The TV did not request the stream. Allow TCP port 53317 from the TV in your firewall and check Wi-Fi client isolation.",
    ));
    assert!(iptv_app::player_has_source(0));
    assert_eq!(*fake.events.lock().unwrap(), ["load"]);
}

#[test]
fn a_late_receiver_refusal_restores_local_playback() {
    let Some(home) = isolated!() else { return };
    take_handoff_writes();
    let fake = FakeCast {
        allow_error: Some(Error::Refused),
        ..Default::default()
    };
    let mut fixture = start_generated_tv(home, &fake);
    ready_controls(&mut fixture.app);
    step(fixture.app.press("id:play-bar-play-pause"));
    show_controls(&mut fixture.app);
    assert_eq!(
        fixture
            .app
            .screen()
            .accessibility_state("id:play-bar-play-pause")
            .unwrap()
            .pressed,
        Some(nsh_core::Checked::False),
        "the viewer started the handoff paused"
    );
    open_cast(&mut fixture.app);
    pick_generated_tv(&mut fixture.app, false);
    // The start is seven store authorizations and three receiver calls in
    // sequence, so how long it takes is the store's pace, not the toast's:
    // wait for the receiver's refusal, then look for the toast it raised.
    step(
        fixture
            .app
            .wait_outside("the receiver refused", Duration::from_secs(10), || {
                count(&fake, "allow") == 1 && !iptv_app::cast_busy()
            }),
    );
    step(
        fixture
            .app
            .wait_for("text:Could not start playback on the selected device."),
    );
    step(
        fixture
            .app
            .wait_outside("restore local channel", Duration::from_secs(10), || {
                iptv_app::player_has_source(0)
            }),
    );
    assert_eq!(*fake.events.lock().unwrap(), ["load", "allow"]);
    show_controls_afresh(&mut fixture.app);
    assert_eq!(
        fixture
            .app
            .screen()
            .accessibility_state("id:play-bar-play-pause")
            .unwrap()
            .pressed,
        Some(nsh_core::Checked::False),
        "the reopened local player preserves the viewer's pause"
    );
    let writes = take_handoff_writes();
    let handoff = writes
        .iter()
        .position(|write| *write == CastHandoffWrite::PauseForLoad)
        .expect("the local pause starts the handoff");
    assert!(
        matches!(
            &writes[handoff..],
            [
                CastHandoffWrite::PauseForLoad,
                CastHandoffWrite::StopLocal,
                CastHandoffWrite::PlaybackPaused(true),
                CastHandoffWrite::RestorePauseAfterFailure(true),
                CastHandoffWrite::LookupChannel,
                CastHandoffWrite::ClearPlaying,
                CastHandoffWrite::RemoteChannel(Some(_)),
                CastHandoffWrite::PlaybackPaused(false),
                CastHandoffWrite::PlaybackPaused(true),
                CastHandoffWrite::ReturnAfterFailure(_),
                ..,
            ]
        ),
        "{writes:?}"
    );
}

#[test]
fn a_successful_status_resets_the_disconnect_budget() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let missing = Err(Error::Unavailable);
    fake.states.lock().unwrap().extend([
        missing,
        missing,
        Ok(RemoteState::Playing),
        missing,
        missing,
        missing,
    ]);
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(
        app.wait_outside("cast admitted", Duration::from_secs(10), || {
            count(&fake, "allow") == 1 && !iptv_app::cast_busy()
        }),
    );
    // With no commands in flight, each observation acknowledges one poll.
    for poll in 1..=6 {
        poll_receiver(app);
        fake.observations.wait(
            app,
            "receiver status handled",
            Duration::from_secs(10),
            |seen| *seen == poll,
        );
    }
    step(app.wait_for("text:Casting ended."));
    play_after_cast_ends(app);
    step(app.wait_outside(
        "reopen after receiver loss",
        Duration::from_secs(10),
        || iptv_app::player_has_source(0),
    ));
    assert!(fake.states.lock().unwrap().is_empty());
    assert_eq!(*fake.events.lock().unwrap(), ["load", "allow", "retire"]);
}

#[test]
fn a_stale_network_route_cannot_retire_the_current_playback_during_a_channel_change() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    ready_controls(app);
    *fake.prepare_error.lock().unwrap() = Some(Error::Unavailable);
    step(app.press("id:play-bar-next-channel"));
    step(app.wait_for("text:Could not start playback on the selected device."));
    assert_eq!(*fake.events.lock().unwrap(), ["load", "allow"]);
    assert!(!iptv_app::player_has_source(0));
    ready_controls(app);
    step(app.press("id:play-bar-play-pause"));
    step(app.wait_outside(
        "the existing receiver is still controllable",
        Duration::from_secs(10),
        || fake.events.lock().unwrap().contains(&"pause"),
    ));
}

#[test]
fn stop_during_a_failed_cast_channel_switch_keeps_local_playback_closed() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    open_cast(app);
    let reply = fake.hold_next_command();
    step(app.press("id:play-bar-next-channel"));
    step(
        app.wait_outside("retiring old cast", Duration::from_secs(10), || {
            fake.events
                .lock()
                .unwrap()
                .contains(&"disconnected at stop")
        }),
    );
    // Global Stop invalidates the switch ticket and queues its own stop intent.
    // The outgoing receiver stays active in the owner until the worker returns.
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    reply.send(()).unwrap();
    step(app.wait_for("text:Playback is no longer authorized."));
    step(app.wait_for_gone("id:play-bar-next-channel", Duration::from_secs(3)));
    assert!(!iptv_app::player_has_source(0));
    assert_eq!(
        *fake.events.lock().unwrap(),
        ["load", "allow", "retire", "disconnected at stop"]
    );
}

#[test]
fn play_here_keeps_its_chooser_open_while_a_remote_command_finishes() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    open_cast(app);
    let reply = fake.hold_next_command();
    step(app.press("id:play-bar-play-pause"));
    step(
        app.wait_outside("remote pause", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"pause")
        }),
    );
    let here = "id:chooser-items >> text:This device";
    step(app.press(here));
    assert!(app.screen().matches(here).unwrap());
    reply.send(()).unwrap();
    step(
        app.wait_outside("remote pause finished", Duration::from_secs(10), || {
            !iptv_app::cast_busy()
        }),
    );
    step(
        app.wait_outside("local playback", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    assert_eq!(
        *fake.events.lock().unwrap(),
        ["load", "allow", "pause", "retire", "disconnected at stop"]
    );
}

#[test]
fn queued_play_here_resumes_locally_after_an_unconfirmed_system_stop() {
    let Some(home) = isolated!() else { return };
    take_handoff_writes();
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    open_cast(app);
    take_handoff_writes();
    let reply = fake.hold_next_command();
    step(app.press("id:play-bar-play-pause"));
    step(
        app.wait_outside("remote pause is pending", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"pause")
        }),
    );
    let here = "id:chooser-items >> text:This device";
    step(app.press(here));
    assert!(app.screen().matches(here).unwrap());

    fake.states
        .lock()
        .unwrap()
        .push_back(Err(Error::StopUnconfirmed));
    poll_receiver(app);
    step(app.wait_for("text:Could not confirm that the TV stopped playback."));
    assert!(!iptv_app::player_has_source(0));
    assert_eq!(
        *fake.events.lock().unwrap(),
        ["load", "allow", "pause", "retire"]
    );

    assert_eq!(take_handoff_writes(), [CastHandoffWrite::ClearPlaying]);
    reply.send(()).unwrap();
    step(app.wait_outside(
        "queued Play here reopens the local channel",
        Duration::from_secs(10),
        || iptv_app::player_has_source(0),
    ));
    step(app.wait_for_gone(here, Duration::from_secs(3)));
    let writes = take_handoff_writes();
    assert!(
        matches!(
            writes.as_slice(),
            [
                CastHandoffWrite::LookupChannel,
                CastHandoffWrite::RemoteChannel(Some(_)),
                CastHandoffWrite::PlaybackPaused(false),
                CastHandoffWrite::QueuedReturn(_)
            ]
        ),
        "{writes:?}"
    );
    assert_eq!(
        *fake.events.lock().unwrap(),
        ["load", "allow", "pause", "retire"]
    );
}

#[test]
fn a_global_stop_queued_during_pause_uses_its_own_cast_intent() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    open_cast(app);
    let reply = fake.hold_next_command();
    step(app.press("id:play-bar-play-pause"));
    step(
        app.wait_outside("remote pause", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"pause")
        }),
    );
    // Each Stop replaces the preceding intent while the same command is pending.
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    reply.send(()).unwrap();
    step(
        app.wait_outside("remote stopped", Duration::from_secs(10), || {
            fake.events
                .lock()
                .unwrap()
                .contains(&"disconnected at stop")
        }),
    );
    assert!(!iptv_app::player_has_source(0));
    assert_eq!(
        *fake.events.lock().unwrap(),
        ["load", "allow", "pause", "retire", "disconnected at stop"]
    );
}

/// A Pause pressed while the receiver is still loading is the viewer's
/// latest word: the receiver pauses once the handoff settles.
#[test]
fn pause_pressed_during_a_slow_handoff_reaches_the_receiver() {
    let Some(home) = isolated!() else { return };
    take_handoff_writes();
    let fake = FakeCast::default();
    // The receiver keeps loading until the test lets it finish.
    let (release, held) = tokio::sync::oneshot::channel();
    *fake.held_load.lock().unwrap() = Some(held);
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(
        app.wait_outside("the receiver is loading", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"load")
        }),
    );
    let writes = take_handoff_writes();
    assert!(
        writes.ends_with(&[
            CastHandoffWrite::PlaybackPaused(true),
            CastHandoffWrite::PauseForLoad,
        ]),
        "local pause must already be written while receiver load is held: {writes:?}"
    );
    assert!(iptv_app::player_has_source(0));
    step(app.press_remote(nsh_tv::RemoteKey::Pause));
    assert!(iptv_app::cast_busy(), "the press landed during the handoff");
    release.send(()).unwrap();
    step(
        app.wait_outside("the receiver pauses", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"pause")
        }),
    );
    assert_eq!(*fake.events.lock().unwrap(), ["load", "allow", "pause"]);
}

/// Play/Pause pressed while the receiver still answers the previous one
/// waits for that answer, then applies: the second press is not lost.
#[test]
fn play_pause_during_a_remote_command_applies_after_it() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    ready_controls(app);
    let reply = fake.hold_next_command();
    step(app.press("id:play-bar-play-pause"));
    step(
        app.wait_outside("remote pause is pending", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"pause")
        }),
    );
    step(app.press("id:play-bar-play-pause"));
    reply.send(()).unwrap();
    step(
        app.wait_outside("the queued play", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"play")
        }),
    );
    assert_eq!(
        *fake.events.lock().unwrap(),
        ["load", "allow", "pause", "play"]
    );
}

/// A Pause pressed while playback returns to this device applies to the
/// local player once it resumes.
#[test]
fn pause_pressed_while_playback_returns_here_applies_locally() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    open_cast(app);
    let reply = fake.hold_next_command();
    step(app.press("id:chooser-items >> text:This device"));
    step(
        app.wait_outside("remote stop outstanding", Duration::from_secs(10), || {
            fake.events
                .lock()
                .unwrap()
                .contains(&"disconnected at stop")
        }),
    );
    step(app.press_remote(nsh_tv::RemoteKey::Pause));
    reply.send(()).unwrap();
    step(
        app.wait_outside("local playback resumes", Duration::from_secs(10), || {
            iptv_app::player_has_source(0) && !iptv_app::cast_busy()
        }),
    );
    show_controls_afresh(app);
    assert_eq!(
        app.screen()
            .accessibility_state("id:play-bar-play-pause")
            .unwrap()
            .pressed,
        Some(nsh_core::Checked::False),
        "the local player resumed paused"
    );
}

#[derive(Clone)]
struct FakeNative {
    cast: FakeCast,
    cancel: Arc<tokio::sync::Notify>,
    wait_for_approval: bool,
    prepare_gate: Option<Arc<tokio::sync::Notify>>,
    /// Apple's host view, as on macOS and iPad: the play bar's AirPlay
    /// control is then Apple's button, and its menu reports through
    /// `tv.airplay`'s events.
    view: Option<u64>,
}
impl iptv_runtime::cast::NativePort for FakeNative {
    fn view_id(&self) -> Option<u64> {
        self.view
    }
    fn prepare(&self, _source: PlaySource) -> Task<'_, Box<dyn Prepared>> {
        let prepared = self.clone();
        Box::pin(async move {
            if let Some(gate) = &prepared.prepare_gate {
                prepared.cast.events.lock().unwrap().push("preparing");
                gate.notified().await;
            }
            iptv_runtime::boundary_delay::wait("cast", "native.prepare", None).await;
            Ok(Box::new(prepared) as Box<dyn Prepared>)
        })
    }
    fn cancel_pending(&self) {
        self.cast
            .events
            .lock()
            .unwrap()
            .push("cancel native picker");
        self.cancel.notify_one();
    }
    /// A failed handoff's last step: the app lets go of it (its control
    /// no longer busy) once this returns (`casting::start`).
    fn flush(&self) -> Retirement<'_> {
        Box::pin(async {
            self.cast.events.lock().unwrap().push("native flush");
            iptv_runtime::boundary_delay::wait("cast", "native.flush", None).await;
        })
    }
}
impl Prepared for FakeNative {
    fn load(&mut self) -> Task<'_, ()> {
        self.cast.load_with_phase("native.load")
    }
    fn allow(self: Box<Self>, authorization: &Authorization) -> Task<'_, Admitted> {
        Box::pin(authorization.while_current(async move {
            assert!(
                !iptv_app::player_has_source(0),
                "the one-stream account still has a local player source"
            );
            self.cast.events.lock().unwrap().push("native admission");
            iptv_runtime::boundary_delay::wait("cast", "native.allow", None).await;
            if self.wait_for_approval {
                self.cancel.notified().await;
                return Err(Error::Cancelled);
            }
            Ok(Admitted {
                remote: Arc::new(NativeRemote(self.cast)),
                paused: false,
            })
        }))
    }
}
/// AirPlay's remote, recording its own retirement apart from a network receiver's.
struct NativeRemote(FakeCast);
impl Remote for NativeRemote {
    fn controls(&self) -> Option<Controls> {
        self.0.controls()
    }
    fn command(&self, command: Command) -> Task<'_, ()> {
        self.0.command_with_phase("native.command", command)
    }
    fn state(&self) -> Task<'_, RemoteState> {
        self.0.state_with_phase("native.state")
    }
    fn retire(&self) -> Retirement<'_> {
        Box::pin(async {
            self.0.events.lock().unwrap().push("native retire");
            iptv_runtime::boundary_delay::wait("cast", "native.retire", None).await;
        })
    }
}
fn select_generated_airplay(
    home: crate::isolated::Home,
    wait_for_approval: bool,
) -> (personalization::Fixture, FakeCast) {
    let (mut fixture, fake) = start_generated_airplay(home, wait_for_approval, None);
    step(
        fixture
            .app
            .wait_outside("native handoff admission", Duration::from_secs(10), || {
                fake.events.lock().unwrap().contains(&"native admission")
                    && (wait_for_approval || !iptv_app::cast_busy())
            }),
    );
    if !wait_for_approval {
        // Busy clears before the chooser's dismissal reaches the screen.
        step(fixture.app.wait_for_gone(
            "id:chooser-panel >> text:Cast to TV",
            Duration::from_secs(10),
        ));
    }
    (fixture, fake)
}

/// Both senders, as on macOS: the network port and AirPlay's native port.
fn start_with_airplay_beside_cast(
    home: crate::isolated::Home,
    fake: &FakeCast,
    wait_for_approval: bool,
    prepare_gate: Option<Arc<tokio::sync::Notify>>,
) -> personalization::Fixture {
    iptv_app::install_test_cast_port(Arc::new(fake.clone()));
    iptv_app::install_test_native_cast_port(Arc::new(FakeNative {
        cast: fake.clone(),
        cancel: Arc::default(),
        wait_for_approval,
        prepare_gate,
        view: None,
    }));
    let mut settings = Settings::new();
    settings
        .set("guide.after_choosing", Value::choice("stay"))
        .unwrap();
    settings.set("guide.switch_delay", Value::ms(0)).unwrap();
    settings
        .set("playlists.max_connections", Value::Int(1))
        .unwrap();
    let mut fixture = personalization::start(home, settings);
    choose_fullscreen(&mut fixture.app);
    fixture
}

/// The width of `personalization`'s window.
const WINDOW_WIDTH: f32 = 1920.0;

/// The play bar's own AirPlay control, beside Cast to TV.
fn press_airplay(app: &mut Headless) {
    // As `ready_controls`: the handoff off the bar, then the bar afresh.
    step(crate::isolated::wait_outside(
        app,
        "no cast handoff in flight",
        Duration::from_secs(10),
        || !iptv_app::cast_busy(),
    ));
    show_controls_afresh(app);
    step(
        app.wait_until("AirPlay accepts input", Duration::from_secs(10), |s| {
            s.accessibility_state("id:play-bar-airplay")
                .is_ok_and(|state| !state.busy && !state.disabled)
        }),
    );
    step(app.press("id:play-bar-airplay"));
}

fn start_generated_airplay(
    home: crate::isolated::Home,
    wait_for_approval: bool,
    prepare_gate: Option<Arc<tokio::sync::Notify>>,
) -> (personalization::Fixture, FakeCast) {
    let fake = FakeCast::default();
    let mut fixture = start_with_airplay_beside_cast(home, &fake, wait_for_approval, prepare_gate);
    press_airplay(&mut fixture.app);
    (fixture, fake)
}

fn count(fake: &FakeCast, event: &str) -> usize {
    fake.events
        .lock()
        .unwrap()
        .iter()
        .filter(|seen| **seen == event)
        .count()
}

#[test]
fn an_ipad_offers_airplay_as_its_only_destination_control() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    // iPadOS has no network sender: Apple's AirPlay is the only destination.
    iptv_app::remove_test_network_cast_port();
    iptv_app::install_test_native_cast_port(Arc::new(FakeNative {
        cast: fake.clone(),
        cancel: Arc::default(),
        wait_for_approval: false,
        prepare_gate: None,
        view: None,
    }));
    let mut settings = Settings::new();
    settings
        .set("guide.after_choosing", Value::choice("stay"))
        .unwrap();
    settings
        .set("playlists.max_connections", Value::Int(1))
        .unwrap();
    settings.set("guide.switch_delay", Value::ms(0)).unwrap();
    let mut fixture = personalization::start(home, settings);
    let app = &mut fixture.app;
    step(app.set_environment("iPad", |env| {
        env.idiom = nsh_core::platform::Idiom::Pad;
        env.os = nsh_core::platform::Os::Ios;
    }));
    choose_fullscreen(app);
    show_controls(app);
    step(app.wait_for("id:play-bar-airplay"));
    // AirPlay ends the trailing cluster (#478).
    crate::ipad_windows::assert_clusters(app, WINDOW_WIDTH, "an iPad with AirPlay");
    press_airplay(app);
    assert!(!app.screen().matches("id:play-bar-cast").unwrap());
    step(
        app.wait_outside("AirPlay plays", Duration::from_secs(10), || {
            count(&fake, "native admission") == 1
        }),
    );
    assert!(!iptv_app::player_has_source(0));
    // AirPlay keeps its control while it plays; Cast never appears.
    show_controls(app);
    step(app.wait_for("id:play-bar-airplay"));
    assert!(!app.screen().matches("id:play-bar-cast").unwrap());
}

#[test]
fn the_cast_chooser_beside_airplay_lists_only_network_receivers() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = start_with_airplay_beside_cast(home, &fake, false, None);
    let app = &mut fixture.app;
    ready_controls(app);
    step(app.wait_for("id:play-bar-airplay"));
    // Trailing order: AirPlay, then Cast to TV, then Full screen.
    let nodes = app.screen().layout_nodes();
    let x = |selector: &str| {
        let id = app.screen().id(selector).unwrap();
        nodes
            .iter()
            .find(|node| node.id == id)
            .unwrap()
            .bounds
            .origin
            .x
            .0
    };
    assert!(x("id:play-bar-airplay") < x("id:play-bar-cast"));
    // Both sit in the trailing cluster (#478).
    crate::ipad_windows::assert_clusters(app, WINDOW_WIDTH, "a Mac with AirPlay");
    open_cast(app);
    step(app.wait_for(generated_tv_row(false)));
    let screen = app.screen();
    assert!(
        screen
            .matches("id:chooser-items >> text:/This device/")
            .unwrap()
    );
    for gone in [
        "text:Choose a device",
        "id:chooser-native-device-picker",
        "text:/AirPlay/",
    ] {
        assert!(
            !screen
                .matches(&format!("id:chooser-panel >> {gone}"))
                .unwrap(),
            "{gone}"
        );
    }
}

#[test]
fn starting_airplay_retires_the_chromecast_session_under_the_one_stream_rule() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = start_with_airplay_beside_cast(home, &fake, false, None);
    let app = &mut fixture.app;
    open_cast(app);
    pick_generated_tv(app, false);
    step(
        app.wait_outside("Chromecast plays", Duration::from_secs(10), || {
            count(&fake, "allow") == 1
        }),
    );
    assert!(!iptv_app::player_has_source(0));
    press_airplay(app);
    step(
        app.wait_outside("AirPlay plays", Duration::from_secs(10), || {
            count(&fake, "native admission") == 1
        }),
    );
    let events = fake.events.lock().unwrap().clone();
    let retired = events
        .iter()
        .position(|e| *e == "retire")
        .expect("{events:?}");
    let admitted = events
        .iter()
        .position(|e| *e == "native admission")
        .unwrap();
    assert!(retired < admitted, "{events:?}");
    assert_eq!(count(&fake, "native retire"), 0, "{events:?}");
    assert!(!iptv_app::player_has_source(0));
}

#[test]
fn choosing_a_chromecast_retires_the_airplay_session_under_the_one_stream_rule() {
    let Some(home) = isolated!() else { return };
    let (mut fixture, fake) = select_generated_airplay(home, false);
    let app = &mut fixture.app;
    open_cast(app);
    pick_generated_tv(app, false);
    step(
        app.wait_outside("Chromecast plays", Duration::from_secs(10), || {
            count(&fake, "allow") == 1
        }),
    );
    let events = fake.events.lock().unwrap().clone();
    let retired = events
        .iter()
        .position(|e| *e == "native retire")
        .expect("{events:?}");
    let allowed = events.iter().position(|e| *e == "allow").unwrap();
    assert!(retired < allowed, "{events:?}");
    assert_eq!(count(&fake, "retire"), 0, "{events:?}");
    assert!(!iptv_app::player_has_source(0));
}

#[test]
fn choosing_local_before_native_preparation_finishes_never_loads_the_receiver() {
    let Some(home) = isolated!() else { return };
    let gate = Arc::new(tokio::sync::Notify::new());
    let (mut fixture, fake) = start_generated_airplay(home, false, Some(gate.clone()));
    step(
        fixture
            .app
            .wait_outside("native preparation", Duration::from_secs(10), || {
                fake.events.lock().unwrap().contains(&"preparing")
            }),
    );
    step(fixture.app.press("id:chooser-items >> text:Cancel"));
    gate.notify_one();
    ready_controls(&mut fixture.app);
    assert!(iptv_app::player_has_source(0));
    assert_eq!(
        *fake.events.lock().unwrap(),
        ["preparing", "cancel native picker", "native flush"]
    );
}

#[test]
fn native_airplay_remote_controls_and_play_here_share_the_one_stream_handoff() {
    let Some(home) = isolated!() else { return };
    let (mut fixture, fake) = select_generated_airplay(home, false);
    for event in ["pause", "play"] {
        show_controls_afresh(&mut fixture.app);
        step(fixture.app.press("id:play-bar-play-pause"));
        step(
            fixture
                .app
                .wait_outside(event, Duration::from_secs(10), || {
                    fake.events.lock().unwrap().contains(&event)
                }),
        );
    }
    open_cast(&mut fixture.app);
    step(fixture.app.press("id:chooser-items >> text:This device"));
    step(fixture.app.wait_outside(
        "local playback after AirPlay",
        Duration::from_secs(10),
        || iptv_app::player_has_source(0),
    ));
}

#[test]
fn native_picker_cancel_retires_the_pending_handoff_and_restores_local_playback() {
    let Some(home) = isolated!() else { return };
    let (mut fixture, fake) = select_generated_airplay(home, true);
    step(fixture.app.wait_for("id:chooser-items >> text:Cancel"));
    step(fixture.app.press("id:chooser-items >> text:Cancel"));
    step(fixture.app.wait_outside(
        "local playback after cancelled receiver approval",
        Duration::from_secs(10),
        || iptv_app::player_has_source(0),
    ));
    assert!(
        fake.events
            .lock()
            .unwrap()
            .contains(&"cancel native picker")
    );
}

#[test]
fn native_channel_change_retires_the_old_stream_and_stop_does_not_reopen_locally() {
    let Some(home) = isolated!() else { return };
    let (mut fixture, fake) = select_generated_airplay(home, false);
    step(fixture.app.play_bar_option("Channel list"));
    step(fixture.app.wait_for("id:channel-list >> text:/Local B/"));
    step(fixture.app.press("id:channel-list >> text:/Local B/"));
    step(fixture.app.press_at(
        "id:channel-list-beside",
        nsh_core::prelude::point(nsh_core::prelude::px(10.0), nsh_core::prelude::px(10.0)),
    ));
    step(
        fixture
            .app
            .wait_outside("second native channel", Duration::from_secs(10), || {
                fake.events
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|event| **event == "native admission")
                    .count()
                    == 2
            }),
    );
    ready_controls(&mut fixture.app);
    step(fixture.app.press_remote(nsh_tv::RemoteKey::Stop));
    step(
        fixture
            .app
            .wait_outside("native stop", Duration::from_secs(10), || {
                count(&fake, "native retire") == 2
            }),
    );
    assert!(!iptv_app::player_has_source(0));
}

#[test]
fn the_picker_lists_receivers_while_the_scan_continues() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let (release, held) = tokio::sync::oneshot::channel();
    *fake.held_discovery.lock().unwrap() = Some(held);
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    // The receiver was selectable from the first report, before the scan
    // ended. The fake records "scanning" just after that report, and
    // "scanned" only once the scan is released below.
    step(
        app.wait_outside("the first report recorded", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"scanning")
        }),
    );
    assert!(!fake.events.lock().unwrap().contains(&"scanned"));
    step(app.wait_outside("handoff", Duration::from_secs(10), || {
        fake.events.lock().unwrap().contains(&"allow")
    }));
    release.send(()).unwrap();
}

#[test]
fn the_picker_marks_the_receiver_it_is_connecting_to() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let (release, held) = tokio::sync::oneshot::channel();
    *fake.held_prepare.lock().unwrap() = Some(held);
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(app.wait_outside("connecting", Duration::from_secs(10), || {
        fake.events.lock().unwrap().contains(&"connecting")
    }));
    // Reopening the picker while connecting marks the chosen receiver.
    if !app.screen().matches("id:play-bar-back").unwrap() {
        step(app.press("id:video"));
    }
    step(app.wait_for("id:play-bar-back"));
    step(app.play_bar_option("Cast to TV"));
    step(app.wait_for("id:chooser-items >> text:✓  Generated TV"));
    assert!(
        !app.screen()
            .matches("id:chooser-items >> text:✓  This device")
            .unwrap()
    );
    release.send(()).unwrap();
    step(app.wait_outside("handoff", Duration::from_secs(10), || {
        fake.events.lock().unwrap().contains(&"allow")
    }));
    // The handoff can finish before the chooser's close reaches the screen.
    step(app.wait_for_gone(
        "id:chooser-panel >> text:Cast to TV",
        Duration::from_secs(10),
    ));
    open_cast(app);
    step(app.wait_for("id:chooser-items >> text:✓  Generated TV"));
    assert!(
        !app.screen()
            .matches("id:chooser-items >> text:✓  This device")
            .unwrap()
    );
}

#[test]
fn picking_the_selected_named_receiver_keeps_playback_on_that_receiver() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(app.wait_outside("handoff", Duration::from_secs(10), || {
        fake.events.lock().unwrap().contains(&"allow")
    }));
    *fake.discovered_name.lock().unwrap() = Some("Generated receiver renamed".to_owned());
    open_cast(app);
    let receiver = "id:chooser-items >> text:/Generated receiver renamed/";
    step(app.wait_for(receiver));
    assert!(
        !app.screen()
            .matches("id:chooser-items >> text:Chromecast")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("id:chooser-items >> text:AirPlay")
            .unwrap()
    );
    step(app.press(receiver));
    open_cast(app);
    step(app.wait_for("id:chooser-items >> text:/✓  Generated receiver renamed/"));
    assert!(!iptv_app::player_has_source(0));
    assert_eq!(count(&fake, "retire"), 0);
    assert_eq!(count(&fake, "allow"), 1);
}

#[test]
fn explicit_media_keys_are_idempotent_and_share_the_play_bar_transport() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    ready_controls(app);
    step(app.press_remote(nsh_tv::RemoteKey::Play));
    step(app.press_remote(nsh_tv::RemoteKey::Play));
    assert!(!fake.events.lock().unwrap().contains(&"pause"));
    step(app.press_remote(nsh_tv::RemoteKey::Pause));
    step(app.wait_outside("paused", Duration::from_secs(10), || {
        fake.events.lock().unwrap().contains(&"pause") && !iptv_app::cast_busy()
    }));
    show_controls_afresh(app);
    assert_eq!(
        app.screen()
            .accessibility_state("id:play-bar-play-pause")
            .unwrap()
            .pressed,
        Some(nsh_core::Checked::False)
    );
    step(app.press_remote(nsh_tv::RemoteKey::Pause));
    assert_eq!(
        fake.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| **e == "pause")
            .count(),
        1
    );
    show_controls_afresh(app);
    step(app.press("id:play-bar-play-pause"));
    step(app.wait_outside("resumed", Duration::from_secs(10), || {
        fake.events.lock().unwrap().contains(&"play")
    }));
}

#[test]
fn stop_during_the_return_to_local_does_not_reopen_the_local_stream() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    open_cast(app);
    let opens = iptv_app::player_opens(0);
    take_handoff_writes();
    let reply = fake.hold_next_command();
    step(app.press("id:chooser-items >> text:This device"));
    step(
        app.wait_outside("remote stop outstanding", Duration::from_secs(10), || {
            fake.events
                .lock()
                .unwrap()
                .contains(&"disconnected at stop")
        }),
    );
    assert!(
        !iptv_app::player_has_source(0),
        "local stream opened before remote retirement finished"
    );
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    reply.send(()).unwrap();
    // The bar can hide while Stop is still in flight. Observe the handoff
    // itself before checking for even a transient return to local playback.
    let mut writes = Vec::new();
    step(
        app.wait_outside("remote stop handled", Duration::from_secs(10), || {
            writes.extend(take_handoff_writes());
            writes.contains(&CastHandoffWrite::ClearPlaying) && !iptv_app::cast_busy()
        }),
    );
    step(app.wait_for_gone("id:play-bar-cast", Duration::from_secs(10)));
    app.settle();
    writes.extend(take_handoff_writes());
    assert!(
        !writes.iter().any(|write| matches!(
            write,
            CastHandoffWrite::ReturnAfterControl(_) | CastHandoffWrite::QueuedReturn(_)
        )),
        "{writes:?}"
    );
    assert_eq!(iptv_app::player_opens(0), opens);
    assert!(
        !iptv_app::player_has_source(0),
        "a newer Stop intent was overridden by return-to-local"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn open_loopback_cast(
    home: crate::isolated::Home,
    receiver: &iptv_cast::test_support::Receiver,
) -> personalization::Fixture {
    iptv_app::install_test_loopback_cast(receiver.address());
    let hls = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\nsegment.ts\n".to_owned();
    let origin = crate::support::Server::start(&[("/generated.m3u8", hls)]);
    let channel = origin.url("/generated.m3u8");
    let playlist = format!(
        "#EXTM3U\n#EXTINF:-1 group-title=\"News\",Local A\n{channel}\n\
         #EXTINF:-1 group-title=\"News\",Local B\n{channel}\n"
    );
    let mut settings = Settings::new();
    settings
        .set("guide.after_choosing", Value::choice("stay"))
        .unwrap();
    settings.set("guide.switch_delay", Value::ms(0)).unwrap();
    settings
        .set("playlists.max_connections", Value::Int(1))
        .unwrap();
    let mut fixture = personalization::start_with_playlist(home, settings, &playlist);
    choose_fullscreen(&mut fixture.app);
    open_cast(&mut fixture.app);
    step(
        fixture
            .app
            .wait_for("id:chooser-items >> text:Generated Chromecast"),
    );
    step(
        fixture
            .app
            .press("id:chooser-items >> text:Generated Chromecast"),
    );
    fixture
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const PROVIDER_CHANNEL: &str = "http://generated.example.test/channel.m3u8?generated=1";

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn open_provider_cast(
    home: crate::isolated::Home,
    receiver: &iptv_cast::test_support::Receiver,
    provider_urls: bool,
    playlist_url: &str,
) -> personalization::Fixture {
    use iptv_providers::{SecretUrl, model::SourceConfig};

    iptv_app::install_test_loopback_cast(receiver.address());
    let playlist =
        format!("#EXTM3U\n#EXTINF:-1 group-title=\"News\",Local A\n{PROVIDER_CHANNEL}\n");
    let mut settings = Settings::new();
    settings
        .set("guide.after_choosing", Value::choice("stay"))
        .unwrap();
    settings.set("guide.switch_delay", Value::ms(0)).unwrap();
    settings
        .set("playlists.max_connections", Value::Int(1))
        .unwrap();
    settings
        .set(
            "general.chromecast_provider_url",
            Value::Bool(provider_urls),
        )
        .unwrap();
    let mut fixture = personalization::launch_playlist(
        home,
        settings,
        &playlist,
        |path, id| {
            let mut store = crate::isolated::open_database(path).unwrap();
            let mut source = store.source(id).unwrap().unwrap().source;
            let SourceConfig::M3u(config) = &mut source.config else {
                unreachable!()
            };
            config.location = SecretUrl::new(playlist_url);
            store.update_source(id, &source).unwrap();
        },
        |_| {},
        |_| {},
    );
    let app = &mut fixture.app;
    step(app.open_guide_groups());
    step(app.press_key("right"));
    choose_fullscreen(app);
    open_cast(app);
    step(app.wait_for("id:chooser-items >> text:Generated Chromecast"));
    step(app.press("id:chooser-items >> text:Generated Chromecast"));
    fixture
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn chromecast_tries_the_provider_url_before_a_patina_transport() {
    use iptv_cast::test_support::{Event, Load, Receiver};

    let Some(home) = isolated!() else { return };
    let runtime = cast_fixture_runtime();
    let (cert, key) = cast_fixture_keys();
    let receiver = runtime.block_on(Receiver::start(
        Load::ExpectUrl(PROVIDER_CHANNEL),
        cert,
        key,
    ));
    let mut fixture = open_provider_cast(
        home,
        &receiver,
        true,
        "http://generated.example.test/playlist.m3u",
    );
    let app = &mut fixture.app;
    step(
        app.wait_outside("provider playback settles", Duration::from_secs(10), || {
            receiver.events().contains(&Event::Load)
                && !iptv_app::cast_busy()
                && !iptv_app::player_has_source(0)
        }),
    );
    open_cast(app);
    step(app.press("id:chooser-items >> text:This device"));
    step(app.wait_outside(
        "the receiver stops the provider stream",
        Duration::from_secs(10),
        || receiver.events().contains(&Event::Stop) && iptv_app::player_has_source(0),
    ));
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn cast_fixture_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn cast_fixture_keys() -> (Vec<u8>, Vec<u8>) {
    let keys = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    (keys.cert.der().to_vec(), keys.key_pair.serialize_der())
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn chromecast_falls_back_when_the_provider_load_fails_after_buffering() {
    use iptv_cast::test_support::{Event, Load, Receiver};

    let Some(home) = isolated!() else { return };
    let runtime = cast_fixture_runtime();
    let (cert, key) = cast_fixture_keys();
    let receiver = runtime.block_on(Receiver::start_sequence(
        vec![Load::ProviderError(PROVIDER_CHANNEL), Load::ExpectRelay],
        cert,
        key,
    ));
    let mut fixture =
        open_provider_cast(home, &receiver, true, "http://generated.example.test/list");
    step(
        fixture
            .app
            .wait_outside("relay LOAD after provider", Duration::from_secs(15), || {
                receiver
                    .events()
                    .iter()
                    .filter(|event| **event == Event::Load)
                    .count()
                    == 2
                    && !iptv_app::cast_busy()
                    && iptv_app::player_has_source(0)
            }),
    );
    runtime.block_on(receiver.finish()).unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn chromecast_provider_opt_out_uses_a_patina_transport() {
    let Some(home) = isolated!() else { return };
    test_chromecast_keeps_provider_url_on_sender(home, false, "http://generated.example.test/list");
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn chromecast_keeps_urls_from_other_origins_on_the_sender() {
    let Some(home) = isolated!() else { return };
    test_chromecast_keeps_provider_url_on_sender(home, true, "http://different.example.test/list");
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn test_chromecast_keeps_provider_url_on_sender(
    home: crate::isolated::Home,
    provider_urls: bool,
    playlist_url: &str,
) {
    use iptv_cast::test_support::{Event, Load, Receiver};

    let runtime = cast_fixture_runtime();
    let (cert, key) = cast_fixture_keys();
    let receiver = runtime.block_on(Receiver::start(Load::ExpectRelay, cert, key));
    let mut fixture = open_provider_cast(home, &receiver, provider_urls, playlist_url);
    step(
        fixture
            .app
            .wait_outside("relay LOAD", Duration::from_secs(10), || {
                receiver.events().contains(&Event::Load) && !iptv_app::cast_busy()
            }),
    );
    runtime.block_on(receiver.finish()).unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn native_cast_admits_the_gated_relay_before_ack_then_stops_the_owned_media() {
    use iptv_cast::test_support::{Event, Load, Receiver};

    let Some(home) = isolated!() else { return };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let key_pair = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let receiver = runtime.block_on(Receiver::start(
        Load::FetchRelay,
        key_pair.cert.der().to_vec(),
        key_pair.key_pair.serialize_der(),
    ));
    let mut fixture = open_loopback_cast(home, &receiver);
    let app = &mut fixture.app;
    step(app.wait_outside(
        "the receiver fetches the gated manifest",
        Duration::from_secs(10),
        || receiver.events().contains(&Event::FetchedRelay) && !iptv_app::player_has_source(0),
    ));
    ready_controls(app);
    step(app.press("id:play-bar-play-pause"));
    step(app.wait_outside(
        "the receiver confirms pause",
        Duration::from_secs(10),
        || receiver.events().contains(&Event::Paused),
    ));
    open_cast(app);
    step(app.press("id:chooser-items >> text:This device"));
    step(
        app.wait_outside("local playback resumes", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    // Returning to this device also closes the receiver application.
    assert_eq!(
        receiver.events(),
        [
            Event::Load,
            Event::FetchedRelay,
            Event::Paused,
            Event::Stop,
            Event::AppStopped
        ]
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), receiver.finish())
            .await
            .unwrap()
            .unwrap();
    });
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn native_cast_refusal_without_a_fetch_reports_the_relay_port_and_keeps_playing_here() {
    use iptv_cast::test_support::{Event, Load, Receiver};

    let Some(home) = isolated!() else { return };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let key_pair = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let receiver = runtime.block_on(Receiver::start(
        Load::Refuse,
        key_pair.cert.der().to_vec(),
        key_pair.key_pair.serialize_der(),
    ));
    let mut fixture = open_loopback_cast(home, &receiver);
    step(fixture.app.wait_until(
        "a refusal reports the bound relay port",
        Duration::from_secs(10),
        |screen| {
            screen.texts().iter().any(|text| {
                text.strip_prefix("The TV did not request the stream. Allow TCP port ")
                    .and_then(|suffix| suffix.split(' ').next())
                    .and_then(|port| port.parse::<std::num::NonZeroU16>().ok())
                    .is_some()
            })
        },
    ));
    // The refused handoff closes the receiver application it launched.
    assert_eq!(receiver.events(), [Event::Load, Event::AppStopped]);
    assert!(iptv_app::player_has_source(0));
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), receiver.finish())
            .await
            .unwrap()
            .unwrap();
    });
}

/// Apple's host view reports `name`, as its menu and its player do
/// (`screens::airplay::picker`).
fn airplay_event(app: &mut Headless, name: &str, data: serde_json::Value) {
    let host = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("airplay-host"))
        .expect("Apple's AirPlay host is mounted")
        .id;
    app.engine().control().dispatch_event(
        host,
        nsh_core::EventKind::NativeEvent,
        nsh_core::EventPayload::Native {
            name: name.into(),
            data,
        },
    );
    app.settle();
}

/// The play bar's controls on screen now.
fn bar_controls(screen: &nsh_testing::Screen) -> Vec<String> {
    let mut ids: Vec<String> = screen
        .layout_nodes()
        .into_iter()
        .filter_map(|node| node.test_id.map(|id| id.to_string()))
        .filter(|id| id.starts_with("play-bar-") && id != "play-bar-airplay-picker")
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// macOS (beside Cast) or an iPad (alone), with Apple's own AirPlay view.
fn start_with_apple_view(
    home: crate::isolated::Home,
    fake: &FakeCast,
    ipad: bool,
) -> personalization::Fixture {
    start_with_apple_view_held(home, fake, ipad, false, None, 1)
}

/// [`start_with_apple_view`], its handoff waiting for the receiver's
/// approval or held while it prepares.
fn start_with_apple_view_held(
    home: crate::isolated::Home,
    fake: &FakeCast,
    ipad: bool,
    wait_for_approval: bool,
    prepare_gate: Option<Arc<tokio::sync::Notify>>,
    connections: i64,
) -> personalization::Fixture {
    if ipad {
        iptv_app::remove_test_network_cast_port();
    } else {
        iptv_app::install_test_cast_port(Arc::new(fake.clone()));
    }
    iptv_app::install_test_native_cast_port(Arc::new(FakeNative {
        cast: fake.clone(),
        cancel: Arc::default(),
        wait_for_approval,
        prepare_gate,
        view: Some(7),
    }));
    let mut settings = Settings::new();
    settings
        .set("guide.after_choosing", Value::choice("stay"))
        .unwrap();
    settings.set("guide.switch_delay", Value::ms(0)).unwrap();
    // One stream at once by default: the cast holds the account's only
    // connection.
    settings
        .set("playlists.max_connections", Value::Int(connections))
        .unwrap();
    let mut fixture = personalization::start(home, settings);
    step(
        fixture
            .app
            .set_environment(if ipad { "iPad" } else { "Mac" }, |env| {
                if ipad {
                    env.idiom = nsh_core::platform::Idiom::Pad;
                    env.os = nsh_core::platform::Os::Ios;
                } else {
                    env.idiom = nsh_core::platform::Idiom::Desktop;
                    env.os = nsh_core::platform::Os::MacOs;
                }
            }),
    );
    choose_fullscreen(&mut fixture.app);
    if !ipad {
        // Apple's detector sees a destination: the Mac shows the control.
        airplay_event(&mut fixture.app, "routes-detected", serde_json::json!(true));
    }
    // The whole fixture: its home keeps the scenario's storage and native
    // recorder until the app is done.
    fixture
}

/// The viewer picks the receiver in Apple's menu, which then closes.
fn pick_in_apples_menu(app: &mut Headless) {
    show_controls(app);
    step(app.wait_for("id:play-bar-airplay"));
    airplay_event(app, "routes-open", serde_json::json!({}));
    airplay_event(app, "route-selected", serde_json::json!(1));
    airplay_event(app, "routes-closed", serde_json::json!({}));
}

/// The viewer chooses the receiver in Apple's menu, and AirPlay plays.
fn choose_airplay_in_apples_menu(app: &mut Headless, fake: &FakeCast) {
    pick_in_apples_menu(app);
    step(app.wait_outside(
        "the receiver admits AirPlay",
        Duration::from_secs(10),
        || count(fake, "native admission") == 1 && !iptv_app::cast_busy(),
    ));
    expect_airplay_control(app, true);
    assert!(!iptv_app::player_has_source(0));
}

/// Apple's AirPlay control, its handoff settled: AirPlay plays
/// (`selected`) or not, and nothing is pending. The control is in the play
/// bar, which can hide while the handoff runs (`show_controls_afresh`): the
/// caller waits for the handoff on the fakes, never on the bar.
#[track_caller]
fn expect_airplay_control(app: &mut Headless, selected: bool) {
    show_controls_afresh(app);
    step(
        app.wait_until("AirPlay's control settles", Duration::from_secs(10), |s| {
            s.accessibility_state("id:play-bar-airplay-picker")
                .is_ok_and(|state| state.selected == selected && !state.busy)
        }),
    );
}

/// The bar offers again what it offered before casting.
#[track_caller]
fn expect_bar_restored(app: &mut Headless, before: &[String]) {
    show_controls_afresh(app);
    let restored = app.wait_until("the bar's controls return", Duration::from_secs(10), |s| {
        bar_controls(s) == before
    });
    assert!(
        restored.is_ok(),
        "before casting {before:?}, after {:?}",
        bar_controls(app.screen())
    );
}

fn choosing_this_device_in_apples_menu_restores_the_bar(home: crate::isolated::Home, ipad: bool) {
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view(home, &fake, ipad);
    let app = &mut fixture.app;
    show_controls(app);
    app.settle();
    let before = bar_controls(app.screen());
    assert!(
        before.contains(&"play-bar-airplay".to_owned()),
        "{before:?}"
    );
    choose_airplay_in_apples_menu(app, &fake);
    show_controls(app);
    let casting = bar_controls(app.screen());
    assert_ne!(casting, before);
    // This device, in Apple's menu.
    airplay_event(app, "routes-open", serde_json::json!({}));
    airplay_event(app, "routes-closed", serde_json::json!({}));
    airplay_event(app, "local-selected", serde_json::json!({}));
    step(app.wait_outside(
        "local playback after AirPlay",
        Duration::from_secs(10),
        || iptv_app::player_has_source(0),
    ));
    expect_bar_restored(app, &before);
}

#[test]
fn choosing_this_ipad_in_apples_menu_restores_the_play_bar() {
    let Some(home) = isolated!() else { return };
    choosing_this_device_in_apples_menu_restores_the_bar(home, true);
}

fn a_dropped_airplay_route_offers_play_here_and_restores_the_bar(
    home: crate::isolated::Home,
    ipad: bool,
) {
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view(home, &fake, ipad);
    let app = &mut fixture.app;
    show_controls(app);
    app.settle();
    let before = bar_controls(app.screen());
    choose_airplay_in_apples_menu(app, &fake);
    // The receiver's video ends while the route stays on it (on an iPad,
    // a return to this device reports local-selected instead).
    fake.states
        .lock()
        .unwrap()
        .push_back(Ok(RemoteState::Ended));
    poll_receiver(app);
    step(app.wait_for("text:Casting ended."));
    play_after_cast_ends(app);
    step(app.wait_outside(
        "local playback after AirPlay",
        Duration::from_secs(10),
        || iptv_app::player_has_source(0),
    ));
    expect_bar_restored(app, &before);
}

#[test]
fn a_dropped_airplay_route_on_an_ipad_restores_the_play_bar() {
    let Some(home) = isolated!() else { return };
    a_dropped_airplay_route_offers_play_here_and_restores_the_bar(home, true);
}

fn this_device_during_the_handoff_restores_the_bar(
    home: crate::isolated::Home,
    ipad: bool,
    approval: bool,
) {
    let fake = FakeCast::default();
    let gate = (!approval).then(|| Arc::new(tokio::sync::Notify::new()));
    let mut fixture = start_with_apple_view_held(home, &fake, ipad, approval, gate.clone(), 1);
    let app = &mut fixture.app;
    show_controls(app);
    app.settle();
    let before = bar_controls(app.screen());
    pick_in_apples_menu(app);
    let reached = if approval {
        "native admission"
    } else {
        "preparing"
    };
    step(
        app.wait_outside("the handoff waits", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&reached)
        }),
    );
    // The route did not take: Apple's view reports this device again.
    airplay_event(app, "local-selected", serde_json::json!({}));
    if let Some(gate) = gate {
        gate.notify_one();
    }
    step(
        app.wait_outside("the handoff gives up", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"native flush")
        }),
    );
    step(
        app.wait_outside("local playback", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    expect_airplay_control(app, false);
    expect_bar_restored(app, &before);
}

#[test]
fn this_ipad_while_airplay_prepares_restores_the_play_bar() {
    let Some(home) = isolated!() else { return };
    this_device_during_the_handoff_restores_the_bar(home, true, false);
}

#[test]
fn this_ipad_while_the_receiver_approves_restores_the_play_bar() {
    let Some(home) = isolated!() else { return };
    this_device_during_the_handoff_restores_the_bar(home, true, true);
}

#[test]
fn this_mac_while_the_receiver_approves_restores_the_play_bar() {
    let Some(home) = isolated!() else { return };
    this_device_during_the_handoff_restores_the_bar(home, false, true);
}

fn stopping_airplay_from_the_bar_then_playing_restores_it(home: crate::isolated::Home, ipad: bool) {
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view(home, &fake, ipad);
    let app = &mut fixture.app;
    show_controls(app);
    app.settle();
    let before = bar_controls(app.screen());
    choose_airplay_in_apples_menu(app, &fake);
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    step(
        app.wait_outside("AirPlay stopped", Duration::from_secs(10), || {
            count(&fake, "native retire") == 1 && !iptv_app::cast_busy()
        }),
    );
    assert!(!iptv_app::player_has_source(0));
    // The viewer plays the channel again, from the channel list.
    show_controls_afresh(app);
    step(app.play_bar_option("Channel list"));
    step(app.wait_for("id:channel-list >> text:/Local A/"));
    step(app.press("id:channel-list >> text:/Local A/"));
    step(app.press("id:channel-list-beside"));
    step(
        app.wait_outside("local playback", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    expect_bar_restored(app, &before);
}

#[test]
fn stopping_airplay_on_an_ipad_then_playing_restores_the_play_bar() {
    let Some(home) = isolated!() else { return };
    stopping_airplay_from_the_bar_then_playing_restores_it(home, true);
}

#[test]
fn a_cast_that_ends_during_a_remote_command_can_resume_before_its_reply() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    ready_controls(app);
    let reply = fake.hold_next_command();
    step(app.press("id:play-bar-play-pause"));
    step(
        app.wait_outside("remote pause is pending", Duration::from_secs(10), || {
            fake.events.lock().unwrap().contains(&"pause")
        }),
    );
    // The receiver ends the session while the pause is outstanding.
    fake.states
        .lock()
        .unwrap()
        .push_back(Ok(RemoteState::Ended));
    poll_receiver(app);
    step(app.wait_outside(
        "the monitor retires the cast",
        Duration::from_secs(10),
        || fake.events.lock().unwrap().contains(&"retire"),
    ));
    step(app.wait_for("text:Casting ended."));
    play_after_cast_ends(app);
    step(
        app.wait_outside("local playback", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    reply.send(()).unwrap();
}

/// Where a parity scenario casts: a network (Chromecast) receiver from Cast
/// to TV, or AirPlay from Apple's menu. Both come back the same way.
#[derive(Clone, Copy)]
enum Via {
    Chromecast,
    AirPlay,
}

fn cast_via(app: &mut Headless, fake: &FakeCast, via: Via) {
    match via {
        Via::Chromecast => {
            open_cast(app);
            pick_generated_tv(app, false);
            step(crate::isolated::wait_outside(
                app,
                "the Chromecast plays",
                Duration::from_secs(10),
                || count(fake, "allow") == 1,
            ));
            ready_controls(app);
        }
        Via::AirPlay => choose_airplay_in_apples_menu(app, fake),
    }
    assert!(!iptv_app::player_has_source(0));
}

/// This device, chosen where the viewer chose the receiver.
fn choose_this_device(app: &mut Headless, via: Via) {
    match via {
        Via::Chromecast => {
            open_cast(app);
            step(app.press("id:chooser-items >> text:/This device/"));
        }
        Via::AirPlay => {
            airplay_event(app, "routes-open", serde_json::json!({}));
            airplay_event(app, "routes-closed", serde_json::json!({}));
            airplay_event(app, "local-selected", serde_json::json!({}));
        }
    }
}

/// A Mac with both senders: each receiver returns playback here with the
/// play bar it had before casting, by the same path.
fn returning_here_restores_the_bar(home: crate::isolated::Home, via: Via) {
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view(home, &fake, false);
    let app = &mut fixture.app;
    show_controls(app);
    app.settle();
    let before = bar_controls(app.screen());
    for control in ["play-bar-multiview", "play-bar-pip", "play-bar-new-window"] {
        assert!(
            before.contains(&control.to_owned()),
            "{control}: {before:?}"
        );
    }
    cast_via(app, &fake, via);
    show_controls(app);
    let casting = bar_controls(app.screen());
    assert!(
        !casting.contains(&"play-bar-multiview".to_owned()),
        "{casting:?}"
    );
    choose_this_device(app, via);
    step(
        app.wait_outside("local playback", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    expect_bar_restored(app, &before);
}

#[test]
fn this_mac_after_a_chromecast_restores_the_play_bar() {
    let Some(home) = isolated!() else { return };
    returning_here_restores_the_bar(home, Via::Chromecast);
}

#[test]
fn this_mac_after_airplay_restores_the_play_bar_as_after_a_chromecast() {
    let Some(home) = isolated!() else { return };
    returning_here_restores_the_bar(home, Via::AirPlay);
}

fn play_after_cast_ends(app: &mut Headless) {
    assert!(
        !app.screen()
            .matches("id:chooser-items >> text:Play here")
            .unwrap()
    );
    show_controls(app);
    step(app.press("id:play-bar-play-pause"));
    step(app.wait_for_gone("id:cast-ended-status", Duration::from_secs(10)));
}

/// Both kinds of receiver expose recovery through the existing play bar.
fn a_lost_receiver_offers_play(home: crate::isolated::Home, via: Via) {
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view(home, &fake, false);
    let app = &mut fixture.app;
    show_controls(app);
    app.settle();
    let before = bar_controls(app.screen());
    cast_via(app, &fake, via);
    fake.states
        .lock()
        .unwrap()
        .push_back(Ok(RemoteState::Ended));
    poll_receiver(app);
    step(app.wait_for("text:Casting ended."));
    play_after_cast_ends(app);
    step(
        app.wait_outside("local playback", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    expect_bar_restored(app, &before);
}

#[test]
fn a_lost_chromecast_offers_play_and_restores_the_play_bar() {
    let Some(home) = isolated!() else { return };
    a_lost_receiver_offers_play(home, Via::Chromecast);
}

#[test]
fn a_lost_airplay_receiver_offers_play_as_a_chromecast_does() {
    let Some(home) = isolated!() else { return };
    a_lost_receiver_offers_play(home, Via::AirPlay);
}

#[test]
fn a_lost_tv_can_be_rediscovered_and_recast_from_the_guide_without_local_playback() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(
        app.wait_outside("receiver started", Duration::from_secs(10), || {
            count(&fake, "allow") == 1 && !iptv_app::cast_busy()
        }),
    );
    show_controls_afresh(app);
    step(app.press("id:play-bar-back"));
    step(app.wait_for_gone("id:play-bar-back", Duration::from_secs(5)));
    step(app.wait_for("id:guide-preview"));
    fake.offline.store(true, Ordering::SeqCst);
    fake.states
        .lock()
        .unwrap()
        .push_back(Ok(RemoteState::Ended));
    poll_receiver(app);
    step(app.wait_for("id:cast-ended-status"));
    step(app.press("id:guide-preview"));

    let (release, scan) = tokio::sync::oneshot::channel();
    *fake.held_discovery.lock().unwrap() = Some(scan);
    open_cast(app);
    step(
        app.wait_until("waiting for TVs", Duration::from_secs(10), |screen| {
            screen.matches("text:Looking for TVs…").unwrap_or(false)
        }),
    );
    assert!(!app.screen().matches(generated_tv_row(false)).unwrap());
    assert!(!app.screen().matches("text:/✓  This device/").unwrap());
    release.send(()).unwrap();
    let retry = "id:chooser-items >> text:Try again";
    step(app.wait_for(retry));

    *fake.discovered_name.lock().unwrap() = Some("Returning generated TV".to_owned());
    fake.offline.store(false, Ordering::SeqCst);
    step(app.press(retry));
    let returning = "id:chooser-items >> text:Returning generated TV";
    step(app.wait_for(returning));
    *fake.next_allow_error.lock().unwrap() = Some(Error::Refused);
    assert!(!iptv_app::player_has_source(0));
    step(app.press(returning));
    // The start is a chain of store authorizations and receiver calls, so
    // wait for the receiver's refusal, then for what it shows.
    step(
        app.wait_outside("the receiver refused", Duration::from_secs(10), || {
            count(&fake, "allow") == 2 && !iptv_app::cast_busy()
        }),
    );
    step(app.wait_for("text:Could not start playback on the selected device."));
    step(app.wait_for("id:cast-ended-status"));
    assert!(!iptv_app::player_has_source(0));

    open_cast(app);
    step(app.wait_for(returning));
    step(app.press(returning));
    step(
        app.wait_outside("recast started", Duration::from_secs(10), || {
            count(&fake, "allow") == 3 && !iptv_app::cast_busy()
        }),
    );
    step(app.wait_for_gone("id:cast-ended-status", Duration::from_secs(10)));
    assert!(!iptv_app::player_has_source(0));

    fake.states
        .lock()
        .unwrap()
        .push_back(Ok(RemoteState::Ended));
    poll_receiver(app);
    step(app.wait_for("id:cast-ended-status"));
    open_cast(app);
    step(app.wait_for("id:chooser-items >> text:This device"));
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    step(app.wait_for_gone("id:cast-ended-status", Duration::from_secs(10)));
    step(app.wait_for_gone(
        "id:chooser-items >> text:This device",
        Duration::from_secs(10),
    ));
    assert!(!iptv_app::player_has_source(0));
}

#[test]
fn a_discovery_scan_in_progress_cannot_restore_the_receiver_that_just_ended() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    let (release, scan) = tokio::sync::oneshot::channel();
    *fake.held_discovery.lock().unwrap() = Some(scan);
    open_cast(app);
    step(
        app.wait_outside("the scan saw the receiver", Duration::from_secs(10), || {
            count(&fake, "scanning") == 1
        }),
    );
    let receiver = "id:chooser-items >> text:/Generated TV/";
    step(app.wait_for(receiver));
    fake.states
        .lock()
        .unwrap()
        .push_back(Ok(RemoteState::Ended));
    poll_receiver(app);
    step(app.wait_for_gone(receiver, Duration::from_secs(10)));
    release.send(()).unwrap();
    step(app.wait_for("id:chooser-items >> text:Try again"));
    assert!(!app.screen().matches(generated_tv_row(false)).unwrap());
}

#[test]
fn a_failed_cast_scan_keeps_tvs_found_before_the_failure() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = start_generated_tv(home, &fake);
    let app = &mut fixture.app;
    let (release, scan) = tokio::sync::oneshot::channel();
    *fake.held_discovery.lock().unwrap() = Some(scan);
    *fake.discovery_error.lock().unwrap() = Some(Error::Unknown);
    open_cast(app);
    step(app.wait_for(generated_tv_row(false)));
    step(app.back());
    step(app.wait_for_gone(generated_tv_row(false), Duration::from_secs(10)));
    open_cast(app);
    step(app.wait_for(generated_tv_row(false)));
    release.send(()).unwrap();
    step(app.wait_for("text:Could not look for TVs."));
    assert!(app.screen().matches(generated_tv_row(false)).unwrap());
}

fn viewer_stop_during_cast_replacement(home: crate::isolated::Home, different_receiver: bool) {
    let fake = FakeCast {
        extra_airplay: different_receiver,
        ..FakeCast::default()
    };
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    open_cast(app);
    let reply = fake.hold_next_command();
    if different_receiver {
        let row = "id:chooser-items >> text:Generated AirPlay · AirPlay";
        step(app.wait_for(row));
        step(app.press(row));
    } else {
        step(app.press("id:play-bar-next-channel"));
    }
    step(
        app.wait_outside("retiring old cast", Duration::from_secs(10), || {
            count(&fake, "disconnected at stop") == 1
        }),
    );
    take_handoff_writes();
    fake.viewer_stopped.store(true, Ordering::SeqCst);
    reply.send(()).unwrap();
    step(
        app.wait_outside("handoff settled", Duration::from_secs(10), || {
            !iptv_app::cast_busy()
        }),
    );
    assert!(take_handoff_writes().contains(&CastHandoffWrite::ClearPlaying));
    assert_eq!(count(&fake, "load"), 1);
    assert_eq!(count(&fake, "allow"), 1);
    assert!(!iptv_app::player_has_source(0));
    assert!(!app.screen().matches("id:cast-ended-status").unwrap());
}

#[test]
fn a_system_stop_during_a_channel_change_keeps_playback_stopped() {
    let Some(home) = isolated!() else { return };
    viewer_stop_during_cast_replacement(home, false);
}

#[test]
fn a_system_stop_during_a_receiver_change_keeps_playback_stopped() {
    let Some(home) = isolated!() else { return };
    viewer_stop_during_cast_replacement(home, true);
}

#[test]
fn a_system_stop_seen_while_preparing_cancels_the_replacement() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    open_cast(app);
    let (release, held) = tokio::sync::oneshot::channel();
    *fake.held_prepare.lock().unwrap() = Some(held);
    step(app.press("id:play-bar-next-channel"));
    step(
        app.wait_outside("preparing replacement", Duration::from_secs(10), || {
            count(&fake, "connecting") == 1
        }),
    );
    take_handoff_writes();
    fake.viewer_stopped.store(true, Ordering::SeqCst);
    fake.states
        .lock()
        .unwrap()
        .push_back(Ok(RemoteState::Ended));
    poll_receiver(app);
    let mut cleared = false;
    step(app.wait_outside(
        "the monitor cleared the cast",
        Duration::from_secs(10),
        || {
            cleared |= take_handoff_writes().contains(&CastHandoffWrite::ClearPlaying);
            cleared
        },
    ));
    // The canceled preparation may already have dropped its receiver.
    let _ = release.send(());
    step(
        app.wait_outside("handoff settled", Duration::from_secs(10), || {
            !iptv_app::cast_busy()
        }),
    );
    assert_eq!(count(&fake, "load"), 1);
    assert_eq!(count(&fake, "allow"), 1);
    assert!(!iptv_app::player_has_source(0));
    assert!(!app.screen().matches("id:cast-ended-status").unwrap());
}

#[test]
fn a_viewer_stop_from_system_controls_does_not_offer_recovery() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = select_generated_tv(home, &fake);
    let app = &mut fixture.app;
    step(
        app.wait_outside("receiver started", Duration::from_secs(10), || {
            count(&fake, "allow") == 1 && !iptv_app::cast_busy()
        }),
    );
    open_cast(app);
    let reply = fake.hold_next_command();
    step(app.press("id:play-bar-play-pause"));
    step(
        app.wait_outside("remote pause is pending", Duration::from_secs(10), || {
            count(&fake, "pause") == 1
        }),
    );
    step(app.press("id:chooser-items >> text:This device"));
    take_handoff_writes();
    fake.viewer_stopped.store(true, Ordering::SeqCst);
    fake.states
        .lock()
        .unwrap()
        .push_back(Ok(RemoteState::Ended));
    poll_receiver(app);
    let mut cleared = false;
    step(app.wait_outside(
        "the system stop cleared the cast",
        Duration::from_secs(10),
        || {
            cleared |= take_handoff_writes().contains(&CastHandoffWrite::ClearPlaying);
            cleared
        },
    ));
    reply.send(()).unwrap();
    let mut discarded = false;
    step(app.wait_outside(
        "the retired cast's pause reply was discarded",
        Duration::from_secs(10),
        || {
            discarded |= take_handoff_writes().contains(&CastHandoffWrite::DiscardedControlReply);
            discarded
        },
    ));
    step(app.wait_for_gone(
        "id:chooser-items >> text:This device",
        Duration::from_secs(10),
    ));
    assert!(!app.screen().matches("id:cast-ended-status").unwrap());
    assert!(!iptv_app::player_has_source(0));
}

/// Stop ends either cast with nothing playing; playing again restores the bar.
fn stop_then_play_restores_the_bar(home: crate::isolated::Home, via: Via) {
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view(home, &fake, false);
    let app = &mut fixture.app;
    show_controls(app);
    app.settle();
    let before = bar_controls(app.screen());
    cast_via(app, &fake, via);
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    step(
        app.wait_outside("the cast stopped", Duration::from_secs(10), || {
            count(&fake, "retire") + count(&fake, "native retire") == 1 && !iptv_app::cast_busy()
        }),
    );
    assert!(!iptv_app::player_has_source(0));
    step(app.play_bar_option("Channel list"));
    step(app.wait_for("id:channel-list >> text:/Local A/"));
    step(app.press("id:channel-list >> text:/Local A/"));
    step(app.press("id:channel-list-beside"));
    step(
        app.wait_outside("local playback", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    expect_bar_restored(app, &before);
}

#[test]
fn stopping_a_chromecast_then_playing_restores_the_play_bar() {
    let Some(home) = isolated!() else { return };
    stop_then_play_restores_the_bar(home, Via::Chromecast);
}

#[test]
fn stopping_airplay_then_playing_restores_the_play_bar_as_after_a_chromecast() {
    let Some(home) = isolated!() else { return };
    stop_then_play_restores_the_bar(home, Via::AirPlay);
}

/// Multiview's other tile, while one of its tiles plays full screen, is
/// retired with the main player when either kind of cast takes over, and
/// Back cannot bring the grid back over the cast.
fn casting_from_a_multiview_detour_ends_the_session(home: crate::isolated::Home, via: Via) {
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view_held(home, &fake, false, false, None, 2);
    let app = &mut fixture.app;
    show_controls(app);
    step(app.press("id:app-ui >> label:Multiview"));
    let row = "id:multiview-picker >> text:/Local B$/";
    step(app.wait_for(row));
    step(app.press(row));
    step(
        app.wait_outside("two tiles play", Duration::from_secs(10), || {
            (0..2).all(iptv_app::player_has_source)
        }),
    );
    // Local A's tile full screen, from its menu.
    let tile = "id:multiview-ui >> role:button[/^Local A/]";
    for _ in 0..2 {
        if app.screen().matches("id:multiview-menu").unwrap() {
            break;
        }
        step(app.press(tile));
    }
    step(app.press("id:multiview-menu >> text:Full screen"));
    step(app.wait_for_gone("id:multiview-tile", Duration::from_secs(2)));
    assert!(
        iptv_app::player_has_source(1),
        "the grid waits with its tile"
    );
    cast_via(app, &fake, via);
    step(
        app.wait_outside("the other tile stopped", Duration::from_secs(10), || {
            !iptv_app::player_has_source(1)
        }),
    );
    step(app.back());
    app.settle();
    assert!(!app.screen().matches("id:multiview-tile").unwrap());
    assert!(!iptv_app::player_has_source(0));
}

#[test]
fn a_chromecast_from_a_multiview_detour_ends_the_session() {
    let Some(home) = isolated!() else { return };
    casting_from_a_multiview_detour_ends_the_session(home, Via::Chromecast);
}

#[test]
fn airplay_from_a_multiview_detour_ends_the_session_as_a_chromecast_does() {
    let Some(home) = isolated!() else { return };
    casting_from_a_multiview_detour_ends_the_session(home, Via::AirPlay);
}

/// Beside Cast (a Mac), the AirPlay control follows Apple's detector, and
/// stays while its menu is open or AirPlay plays (`airplay::offered`).
#[test]
fn a_macs_airplay_control_shows_with_routes_its_menu_or_its_session() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view(home, &fake, false);
    let app = &mut fixture.app;
    let airplay = "id:play-bar-airplay";
    show_controls(app);
    step(app.wait_for(airplay));
    // No destinations: no control, Cast to TV stays.
    airplay_event(app, "routes-detected", serde_json::json!(false));
    show_controls(app);
    step(app.wait_for_gone(airplay, Duration::from_secs(3)));
    assert!(app.screen().matches("id:play-bar-cast").unwrap());
    // Destinations again.
    airplay_event(app, "routes-detected", serde_json::json!(true));
    show_controls(app);
    step(app.wait_for(airplay));
    // Apple's menu open: it stays though the detector loses them.
    airplay_event(app, "routes-open", serde_json::json!({}));
    airplay_event(app, "routes-detected", serde_json::json!(false));
    assert!(app.screen().matches(airplay).unwrap());
    airplay_event(app, "routes-closed", serde_json::json!({}));
    show_controls(app);
    step(app.wait_for_gone(airplay, Duration::from_secs(3)));
    // While AirPlay plays it stays, whatever the detector says.
    airplay_event(app, "routes-detected", serde_json::json!(true));
    choose_airplay_in_apples_menu(app, &fake);
    airplay_event(app, "routes-detected", serde_json::json!(false));
    show_controls(app);
    assert!(app.screen().matches(airplay).unwrap());
}

/// On an iPad AirPlay is the only destination control: it shows without
/// any detector report.
#[test]
fn an_ipads_airplay_control_shows_without_a_detector() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view(home, &fake, true);
    let app = &mut fixture.app;
    show_controls(app);
    step(app.wait_for("id:play-bar-airplay"));
    assert!(!app.screen().matches("id:play-bar-cast").unwrap());
}

/// Apple's menu open when its button goes (playback stopped under it) is
/// not left open: the play bar is not held, and the control comes back closed.
#[test]
fn apples_menu_is_forgotten_when_its_button_goes() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view(home, &fake, true);
    let app = &mut fixture.app;
    show_controls(app);
    step(app.wait_for("id:play-bar-airplay"));
    airplay_event(app, "routes-open", serde_json::json!({}));
    assert_eq!(
        app.screen()
            .accessibility_state("id:play-bar-airplay-picker")
            .unwrap()
            .expanded,
        Some(true)
    );
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    step(app.wait_for_gone("id:play-bar-airplay", Duration::from_secs(3)));
    step(
        app.wait_outside("local playback stopped", Duration::from_secs(5), || {
            !iptv_app::player_has_source(0)
        }),
    );
    let row = "id:guide-ui >> text:/Local A$/";
    step(app.press(row));
    wait_for_preview(app);
    step(app.press(row));
    show_controls(app);
    step(app.wait_for("id:play-bar-airplay-picker"));
    assert_eq!(
        app.screen()
            .accessibility_state("id:play-bar-airplay-picker")
            .unwrap()
            .expanded,
        Some(false)
    );
}

/// An iPad's narrowest window (Slide Over, 320 points) keeps AirPlay, its
/// only destination control, in the row: Apple's menu opens only from its
/// own button, never from More.
#[test]
fn an_ipads_narrowest_window_keeps_airplay_in_the_play_bar() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view(home, &fake, true);
    let app = &mut fixture.app;
    step(app.set_viewport(nsh_core::Size::new(
        nsh_core::prelude::px(320.0),
        nsh_core::prelude::px(1180.0),
    )));
    app.settle();
    show_controls(app);
    step(app.wait_for("id:play-bar-airplay"));
    let nodes = app.screen().layout_nodes();
    let bounds = |id: &str| {
        let id = app.screen().id(&format!("id:{id}")).unwrap();
        nodes.iter().find(|node| node.id == id).unwrap().bounds
    };
    let airplay = bounds("play-bar-airplay");
    assert!(airplay.size.width.0 >= 44.0, "{airplay:?}");
    assert!(
        airplay.origin.x.0 + airplay.size.width.0 <= 320.0,
        "{airplay:?}"
    );
}

/// Over Apple's button neither Patina's control nor the native host is an
/// AirPlay button of its own: VoiceOver reaches Apple's alone.
#[test]
fn apples_airplay_button_is_the_only_one_for_a_screen_reader() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view(home, &fake, false);
    let app = &mut fixture.app;
    show_controls(app);
    step(app.wait_for("id:play-bar-airplay"));
    assert_eq!(app.screen().count("role:button[AirPlay]").unwrap(), 0);
    // Cast to TV stays Patina's own button.
    assert_eq!(app.screen().count("role:button[Cast to TV]").unwrap(), 1);
}

/// A Mac's menu stays open after a choice: the viewer picks the receiver,
/// AirPlay plays, then this Mac in the same open menu, and only then closes
/// it. Playback comes back as from Chromecast's This device.
fn this_device_in_the_still_open_menu_restores_the_bar(home: crate::isolated::Home, ipad: bool) {
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view(home, &fake, ipad);
    let app = &mut fixture.app;
    show_controls(app);
    app.settle();
    let before = bar_controls(app.screen());
    show_controls(app);
    step(app.wait_for("id:play-bar-airplay"));
    airplay_event(app, "routes-open", serde_json::json!({}));
    airplay_event(app, "route-selected", serde_json::json!(1));
    step(
        app.wait_until("AirPlay plays", Duration::from_secs(10), |s| {
            count(&fake, "native admission") == 1
                && s.accessibility_state("id:play-bar-airplay-picker")
                    .is_ok_and(|state| state.selected && !state.busy)
        }),
    );
    airplay_event(app, "local-selected", serde_json::json!({}));
    step(
        app.wait_outside("local playback", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    airplay_event(app, "routes-closed", serde_json::json!({}));
    expect_bar_restored(app, &before);
    assert_eq!(count(&fake, "native retire"), 1);
}

#[test]
fn this_mac_in_the_still_open_menu_restores_the_play_bar() {
    let Some(home) = isolated!() else { return };
    this_device_in_the_still_open_menu_restores_the_bar(home, false);
}

#[test]
fn this_ipad_in_the_still_open_menu_restores_the_play_bar() {
    let Some(home) = isolated!() else { return };
    this_device_in_the_still_open_menu_restores_the_bar(home, true);
}

/// New window, then `row` picked in its own guide.
fn play_in_a_new_window(app: &mut Headless, row: &str) {
    show_controls(app);
    step(app.play_bar_option("New window"));
    step(app.wait_for("id:auxiliary-player-1 >> id:guide-ui"));
    let row = format!("id:auxiliary-player-1 >> id:guide-row >> text:{row}");
    step(app.wait_for(&row));
    step(app.press(&row));
}

/// The account's one stream plays in the main window: a New window's other
/// channel says so at once, and never retries a refusal of Patina's own.
#[test]
fn a_new_window_past_the_stream_limit_says_so_instead_of_reconnecting() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view(home, &fake, false);
    let app = &mut fixture.app;
    play_in_a_new_window(app, "/Local B$/");
    let refusal = "id:auxiliary-player-1 >> text:/stop another stream or check Streams at once/";
    step(app.wait_for(refusal));
    // Cross the first retry deadline while the refusal remains on screen.
    let retry = iptv_presentation::playback_health::RetryPolicy::default();
    step(app.run_for(Duration::from_millis(retry.first_delay_ms)));
    assert!(app.screen().matches(refusal).unwrap());
    assert_eq!(iptv_app::player_opens(1), 0);
    assert!(!iptv_app::player_has_source(1));
    assert!(
        !app.screen()
            .matches("id:auxiliary-player-1 >> text:/Reconnecting|Retrying/")
            .unwrap()
    );
    assert!(iptv_app::player_has_source(0), "the main window plays on");
}

/// Two streams allowed: after a cast comes back here, a New window plays
/// its own channel (the cast left no claim behind).
fn a_new_window_plays_after_a_cast_returns(home: crate::isolated::Home, via: Via) {
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view_held(home, &fake, false, false, None, 2);
    let app = &mut fixture.app;
    cast_via(app, &fake, via);
    choose_this_device(app, via);
    step(
        app.wait_outside("local playback", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );
    play_in_a_new_window(app, "/Local B$/");
    step(
        app.wait_outside("the new window plays", Duration::from_secs(10), || {
            iptv_app::player_has_source(1)
        }),
    );
}

#[test]
fn a_new_window_plays_after_a_chromecast_returns() {
    let Some(home) = isolated!() else { return };
    a_new_window_plays_after_a_cast_returns(home, Via::Chromecast);
}

#[test]
fn a_new_window_plays_after_airplay_returns() {
    let Some(home) = isolated!() else { return };
    a_new_window_plays_after_a_cast_returns(home, Via::AirPlay);
}

#[test]
fn stop_cancels_busy_airplay_without_stopping_a_receiver() {
    let Some(home) = isolated!() else { return };
    take_cast_publications();
    let fake = FakeCast::default();
    let (release, held) = tokio::sync::oneshot::channel();
    *fake.held_load.lock().unwrap() = Some(held);
    let mut fixture = start_with_apple_view(home, &fake, false);
    let app = &mut fixture.app;
    pick_in_apples_menu(app);
    step(app.wait_outside(
        "AirPlay loading before admission",
        Duration::from_secs(10),
        || count(&fake, "load") == 1 && iptv_app::cast_busy() && iptv_app::player_has_source(0),
    ));
    assert!(!take_cast_publications().iter().any(|state| state.remote));
    let opens = iptv_app::player_opens(0);
    let cancels = count(&fake, "cancel native picker");
    step(app.play_bar_option("Channel list"));
    step(app.wait_for("id:channel-list >> text:/Local B/"));
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    step(app.wait_outside(
        "Stop clears local source and cancels AirPlay",
        Duration::from_secs(10),
        || !iptv_app::player_has_source(0) && count(&fake, "cancel native picker") == cancels + 1,
    ));
    // The runtime may already have dropped the held load on cancellation.
    let _ = release.send(());
    step(app.wait_outside(
        "the canceled handoff flushes",
        Duration::from_secs(10),
        || count(&fake, "native flush") == 1 && !iptv_app::cast_busy(),
    ));
    step(app.wait_for("id:guide-ui >> id:guide-row >> text:Local A"));
    assert_eq!(count(&fake, "native admission"), 0);
    assert_eq!(count(&fake, "disconnected at stop"), 0);
    assert_eq!(iptv_app::player_opens(0), opens);
    assert!(!take_cast_publications().iter().any(|state| state.remote));
}

#[test]
fn auxiliary_stop_does_not_cancel_the_main_cast() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view_held(home, &fake, false, false, None, 2);
    let app = &mut fixture.app;
    choose_airplay_in_apples_menu(app, &fake);
    play_in_a_new_window(app, "/Local B$/");
    step(
        app.wait_outside("the auxiliary is playing", Duration::from_secs(10), || {
            iptv_app::player_has_source(1)
        }),
    );
    step(app.press("id:auxiliary-player-1 >> id:guide-row >> text:Local B"));
    step(app.wait_for("id:auxiliary-player-1 >> label:Video"));
    let cancels = count(&fake, "cancel native picker");
    let main_opens = iptv_app::player_opens(0);
    let auxiliary = "auxiliary-player-1";
    step(app.press_remote_in(nsh_tv::RemoteKey::Stop, Some(auxiliary)));
    step(app.wait_for("id:auxiliary-player-1 >> id:guide-row >> text:Local B"));
    step(app.wait_outside(
        "the auxiliary stream stops",
        Duration::from_secs(10),
        || !iptv_app::player_has_source(1),
    ));
    assert_eq!(count(&fake, "cancel native picker"), cancels);
    assert_eq!(count(&fake, "disconnected at stop"), 0);
    assert_eq!(count(&fake, "native retire"), 0);
    assert_eq!(iptv_app::player_opens(0), main_opens);

    // A main Stop still reaches the same receiver.
    step(app.press_remote_in(nsh_tv::RemoteKey::Stop, Some("app-ui")));
    step(
        app.wait_outside("the main receiver stops", Duration::from_secs(10), || {
            count(&fake, "disconnected at stop") == 1
                && count(&fake, "native retire") == 1
                && !iptv_app::cast_busy()
        }),
    );
    assert_eq!(count(&fake, "native admission"), 1);
    assert_eq!(iptv_app::player_opens(0), main_opens);
    assert!(!iptv_app::player_has_source(0));
}

#[derive(Clone, Debug, Default)]
struct AirPlayHostProps {
    retired: bool,
    detect_routes: Option<bool>,
    finished_choice: Option<u64>,
}

fn airplay_host_in_main(screen: &nsh_testing::Screen, host: nsh_core::NodeId) -> bool {
    let nodes = screen.layout_nodes();
    let host = nodes
        .iter()
        .find(|node| node.id == host && node.test_id.as_deref() == Some("airplay-host"));
    // The zero-sized inaccessible native host is omitted from selector queries.
    std::iter::successors(host, |node| {
        nodes.iter().find(|parent| parent.id == node.parent)
    })
    .any(|node| node.test_id.as_deref() == Some("app-ui"))
}

#[test]
fn airplay_host_stays_main_owned_across_auxiliary_window_transitions() {
    use nsh_core::{
        MountItem, NodeId,
        platform::{Idiom, Os},
    };

    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    iptv_app::install_test_cast_port(Arc::new(fake.clone()));
    iptv_app::install_test_native_cast_port(Arc::new(FakeNative {
        cast: fake.clone(),
        cancel: Arc::default(),
        wait_for_approval: false,
        prepare_gate: None,
        view: Some(7),
    }));
    let mut settings = Settings::new();
    settings
        .set("guide.after_choosing", Value::choice("stay"))
        .unwrap();
    settings.set("guide.switch_delay", Value::ms(0)).unwrap();
    settings
        .set("playlists.max_connections", Value::Int(2))
        .unwrap();
    let props = Recorded::<std::collections::BTreeMap<NodeId, AirPlayHostProps>>::default();
    let recorded = props.clone();
    let mut fixture = personalization::launch(
        home,
        settings,
        |config| {
            config.environment.os = Os::MacOs;
            config.environment.idiom = Idiom::Desktop;
        },
        move |app| {
            app.observe(move |_, batch| {
                recorded.record(|hosts| {
                    for item in &batch.items {
                        match item {
                            MountItem::ComponentProps { id, props } => {
                                for (name, value) in props {
                                    match name.as_ref() {
                                        "detectRoutes" => {
                                            hosts.entry(*id).or_default().detect_routes =
                                                value.as_ref().and_then(serde_json::Value::as_bool)
                                        }
                                        "finishedChoice" => {
                                            hosts.entry(*id).or_default().finished_choice =
                                                value.as_ref().and_then(serde_json::Value::as_u64)
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            MountItem::Delete { id } => {
                                // Retain transient detectors so a later check sees the full history.
                                if let Some(host) = hosts.get_mut(id) {
                                    host.retired = true;
                                }
                            }
                            _ => {}
                        }
                    }
                });
            });
        },
    );
    let app = &mut fixture.app;
    step(app.open_guide_groups());
    step(app.press_key("right"));
    choose_fullscreen(app);
    show_controls(app);
    let initial = props.wait(
        app,
        "one active route detector",
        Duration::from_secs(5),
        |hosts| hosts.values().any(|host| host.detect_routes == Some(true)),
    );
    assert_eq!(initial.len(), 1);
    let host = *initial.keys().next().unwrap();
    assert!(airplay_host_in_main(app.screen(), host));
    airplay_event(app, "routes-detected", serde_json::json!(true));
    step(app.wait_for("id:play-bar-airplay"));

    step(app.press("id:video"));
    step(app.wait_for_gone("id:play-bar-back", Duration::from_secs(5)));
    props.wait(
        app,
        "same detector sleeps with the bar hidden",
        Duration::from_secs(5),
        |hosts| {
            hosts
                .get(&host)
                .is_some_and(|host| host.detect_routes == Some(false))
        },
    );
    show_controls(app);
    props.wait(
        app,
        "same detector resumes with the bar visible",
        Duration::from_secs(5),
        |hosts| {
            hosts
                .get(&host)
                .is_some_and(|host| host.detect_routes == Some(true))
        },
    );
    play_in_a_new_window(app, "/Local B$/");
    step(app.wait_outside(
        "auxiliary source opens beside AirPlay host",
        Duration::from_secs(10),
        || iptv_app::player_has_source(1),
    ));
    step(app.press("id:auxiliary-player-1 >> id:guide-row >> text:Local B"));
    step(app.wait_for("id:auxiliary-player-1 >> label:Video"));
    assert!(airplay_host_in_main(app.screen(), host));
    props.never("auxiliary added another detector", |hosts| {
        hosts.len() != 1 || hosts.get(&host).is_none_or(|props| props.retired)
    });
    step(app.hover("id:auxiliary-player-1 >> label:Video"));
    let pip = "id:auxiliary-player-1 >> label:Picture in picture";
    if !app.screen().matches(pip).unwrap() {
        step(app.press("id:auxiliary-player-1 >> label:Video"));
    }
    step(app.press(pip));
    step(app.wait_for("id:auxiliary-player-1 >> id:pip-video"));
    props.never("auxiliary PiP replaced the main detector", |hosts| {
        hosts.len() != 1 || hosts.get(&host).is_none_or(|props| props.retired)
    });
    step(app.hover("id:auxiliary-player-1 >> id:pip-video"));
    step(app.press("id:auxiliary-player-1 >> id:pip-back"));
    step(app.wait_for_gone(
        "id:auxiliary-player-1 >> id:pip-video",
        Duration::from_secs(5),
    ));
    props.never(
        "restoring the auxiliary mounted another detector",
        |hosts| hosts.len() != 1 || hosts.get(&host).is_none_or(|props| props.retired),
    );
    step(app.press_window_close("player-window-1"));
    step(app.wait_for_gone("id:auxiliary-player-1", Duration::from_secs(5)));
    step(app.wait_outside(
        "closing the auxiliary releases its source",
        Duration::from_secs(5),
        || !iptv_app::player_has_source(1),
    ));
    props.never("closing the auxiliary retired the main detector", |hosts| {
        hosts.len() != 1 || hosts.get(&host).is_none_or(|props| props.retired)
    });

    // A pending menu choice belongs to the channel that opened the menu.
    show_controls(app);
    airplay_event(app, "routes-open", serde_json::json!({}));
    let opens = iptv_app::player_opens(0);
    step(app.play_bar_option("Channel list"));
    step(app.press("id:channel-list >> text:/Local C/"));
    step(app.wait_outside(
        "the new main channel plays",
        Duration::from_secs(10),
        || iptv_app::player_has_source(0) && iptv_app::player_opens(0) > opens,
    ));
    step(app.wait_for("id:channel-list >> text:/Local C.*▶/"));
    airplay_event(app, "route-selected", serde_json::json!(40));
    airplay_event(app, "routes-closed", serde_json::json!({}));
    props.wait(
        app,
        "stale choice 40 is acknowledged",
        Duration::from_secs(5),
        |hosts| {
            hosts
                .get(&host)
                .is_some_and(|host| host.finished_choice == Some(40))
        },
    );
    assert_eq!(count(&fake, "load"), 0);
    assert!(!iptv_app::cast_busy());

    step(app.press_at(
        "id:channel-list-beside",
        nsh_core::prelude::point(nsh_core::prelude::px(10.0), nsh_core::prelude::px(10.0)),
    ));
    // A choice is acknowledged only after the accepted handoff clears busy.
    let (release, held) = tokio::sync::oneshot::channel();
    *fake.held_load.lock().unwrap() = Some(held);
    show_controls(app);
    airplay_event(app, "routes-open", serde_json::json!({}));
    airplay_event(app, "route-selected", serde_json::json!(41));
    airplay_event(app, "routes-closed", serde_json::json!({}));
    step(app.wait_outside(
        "AirPlay choice holds receiver load",
        Duration::from_secs(10),
        || count(&fake, "load") == 1 && iptv_app::cast_busy(),
    ));
    props.never("choice acknowledged while the handoff is busy", |hosts| {
        hosts
            .get(&host)
            .is_none_or(|host| host.finished_choice == Some(41))
    });
    release.send(()).unwrap();
    props.wait(
        app,
        "accepted choice 41 is acknowledged",
        Duration::from_secs(10),
        |hosts| {
            hosts
                .get(&host)
                .is_some_and(|host| host.finished_choice == Some(41))
        },
    );
    assert_eq!(count(&fake, "native admission"), 1);
    assert!(!iptv_app::player_has_source(0));
}

/// Streams at once left Automatic (#482): an M3U playlist, which reports no
/// allowance, gets two, so a New window plays its own channel beside the
/// main window's.
#[test]
fn a_new_window_plays_a_second_stream_at_the_default_streams_at_once() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view_held(home, &fake, false, false, None, 0);
    let app = &mut fixture.app;
    play_in_a_new_window(app, "/Local B$/");
    step(
        app.wait_outside("the new window plays", Duration::from_secs(10), || {
            iptv_app::player_has_source(1)
        }),
    );
    assert!(iptv_app::player_has_source(0));
}

/// The same default lets multiview add its second tile.
#[test]
fn multiview_adds_a_second_tile_at_the_default_streams_at_once() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view_held(home, &fake, false, false, None, 0);
    let app = &mut fixture.app;
    show_controls(app);
    step(app.press("id:app-ui >> label:Multiview"));
    let row = "id:multiview-picker >> text:/Local B$/";
    step(app.wait_for(row));
    step(app.press(row));
    step(
        app.wait_outside("two tiles play", Duration::from_secs(10), || {
            (0..2).all(iptv_app::player_has_source)
        }),
    );
    assert!(
        !app.screen()
            .matches("text:/No provider connection available/")
            .unwrap()
    );
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn a_validated_extensionless_channel_hands_off_as_dash_from_runtime_playback() {
    use iptv_cast::test_support::{Event, Load, Receiver};
    use nsh_core::MountItem;
    use std::io::{Read, Write};

    let Some(home) = isolated!() else { return };
    let runtime = cast_fixture_runtime();
    let (certificate, key) = cast_fixture_keys();
    let receiver = runtime.block_on(Receiver::start(Load::FetchDashRelay, certificate, key));
    iptv_app::install_test_loopback_cast(receiver.address());
    let origin = crate::support::Server::start(&[(
        "/generated",
        r#"<MPD mediaPresentationDuration="PT6S"><Period><AdaptationSet mimeType="video/mp4">
          <SegmentTemplate media="chunk-$Number$.m4s" initialization="init.mp4" duration="2"/>
          <Representation id="v" bandwidth="7000"/>
        </AdaptationSet></Period></MPD>"#
            .into(),
    )]);
    let channel = origin.url("/generated");
    let playlist = format!("#EXTM3U\n#EXTINF:-1 group-title=\"News\",Local A\n{channel}\n");
    let source = Arc::new(Mutex::new(None::<String>));
    let observed = source.clone();
    let mut settings = Settings::new();
    settings
        .set("guide.after_choosing", Value::choice("stay"))
        .unwrap();
    settings.set("guide.switch_delay", Value::ms(0)).unwrap();
    settings
        .set("playlists.max_connections", Value::Int(1))
        .unwrap();
    settings
        .set("general.chromecast_provider_url", Value::Bool(false))
        .unwrap();
    let mut fixture = personalization::launch_playlist(
        home,
        settings,
        &playlist,
        |_, _| {},
        |_| {},
        move |app| {
            app.observe(move |_, batch| {
                for item in &batch.items {
                    if let MountItem::ComponentProps { props, .. } = item {
                        for (name, value) in props {
                            if name.as_ref() == "source" {
                                let url = value.as_ref().and_then(|value| value["url"].as_str());
                                if url.is_some() {
                                    *observed.lock().unwrap() = url.map(str::to_owned);
                                }
                            }
                        }
                    }
                }
            });
        },
    );
    let app = &mut fixture.app;
    step(app.open_guide_groups());
    step(app.press_key("right"));
    choose_fullscreen(app);
    step(app.wait_outside(
        "a native viewing capability",
        Duration::from_secs(10),
        || {
            source
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|url| iptv_app::original_player_source(url).is_some())
        },
    ));
    let local = source.lock().unwrap().clone().unwrap();
    let (address, path) = local
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "GET /{path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut manifest = String::new();
    stream.read_to_string(&mut manifest).unwrap();
    assert!(manifest.starts_with("HTTP/1.1 200") && manifest.contains("<MPD"));

    open_cast(app);
    step(app.wait_for("id:chooser-items >> text:Generated Chromecast"));
    step(app.press("id:chooser-items >> text:Generated Chromecast"));
    step(app.wait_outside(
        "typed DASH load from the receiver",
        Duration::from_secs(12),
        || {
            receiver.events().contains(&Event::FetchedRelay)
                && !iptv_app::cast_busy()
                && !iptv_app::player_has_source(0)
        },
    ));
    open_cast(app);
    step(app.press("id:chooser-items >> text:This device"));
    step(
        app.wait_outside("retire the DASH cast", Duration::from_secs(10), || {
            receiver.events().contains(&Event::Stop) && iptv_app::player_has_source(0)
        }),
    );
}

#[test]
fn unreachable_receiver_is_evicted_from_cast_picker_cache() {
    let Some(home) = isolated!() else { return };
    let fake = FakeCast::default();
    let mut fixture = start_with_apple_view(home, &fake, false);
    let app = &mut fixture.app;

    // First scan is still in flight when the user picks "Generated TV" and the
    // connection fails with Unavailable. Even though the earlier scan returns
    // "Generated TV" when it completes, it must not resurrect the evicted entry.
    let (release_first_scan, hold_first_scan) = tokio::sync::oneshot::channel();
    *fake.held_discovery.lock().unwrap() = Some(hold_first_scan);
    open_cast(app);
    step(app.wait_for("id:chooser-items >> text:Generated TV"));

    *fake.prepare_error.lock().unwrap() = Some(Error::Unavailable);
    step(app.press("id:chooser-items >> text:Generated TV"));
    step(app.wait_for("text:Could not start playback on the selected device."));
    step(
        app.wait_outside("handoff settled", Duration::from_secs(5), || {
            !iptv_app::cast_busy()
        }),
    );
    let _ = release_first_scan.send(());
    step(
        app.wait_outside("first scan finished", Duration::from_secs(5), || {
            count(&fake, "scanned") == 1 && !iptv_app::cast_discovering()
        }),
    );
    app.settle();

    // Re-opening Cast while the next scan is still in flight must not show the
    // evicted receiver from the previous scan's cache.
    fake.offline.store(true, Ordering::SeqCst);
    let (release_second_scan, hold_second_scan) = tokio::sync::oneshot::channel();
    *fake.held_discovery.lock().unwrap() = Some(hold_second_scan);
    open_cast(app);
    step(
        app.wait_outside("second scan started", Duration::from_secs(5), || {
            count(&fake, "scanning") == 2
        }),
    );
    app.settle();
    assert!(
        !app.screen()
            .matches("id:chooser-items >> text:Generated TV")
            .unwrap()
    );
    let _ = release_second_scan.send(());
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn chromecast_fails_fast_without_relay_fallback_when_receiver_is_unreachable() {
    use iptv_providers::{SecretUrl, model::SourceConfig};
    use std::sync::atomic::AtomicUsize;

    let Some(home) = isolated!() else { return };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let peer = listener.local_addr().unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let accepted = attempts.clone();
    let stopping = stop.clone();
    let server = std::thread::spawn(move || {
        while let Ok((stream, _)) = listener.accept() {
            if stopping.load(Ordering::SeqCst) {
                break;
            }
            accepted.fetch_add(1, Ordering::SeqCst);
            drop(stream);
        }
    });
    iptv_app::install_test_loopback_cast(peer);

    // Use a non-loopback synthetic HTTP origin so `configured_provider_url()`
    // admits direct provider playback and enters `direct::Handoff::use_provider`.
    let playlist_url = "http://generated.example.test/playlist.m3u";
    let playlist =
        format!("#EXTM3U\n#EXTINF:-1 group-title=\"News\",Local A\n{PROVIDER_CHANNEL}\n");
    let mut settings = Settings::new();
    settings
        .set("guide.after_choosing", Value::choice("stay"))
        .unwrap();
    settings.set("guide.switch_delay", Value::ms(0)).unwrap();
    settings
        .set("playlists.max_connections", Value::Int(1))
        .unwrap();
    settings
        .set("general.chromecast_provider_url", Value::Bool(true))
        .unwrap();
    settings
        .set("general.chromecast_http_relay", Value::Bool(false))
        .unwrap();
    let mut fixture = personalization::launch_playlist(
        home,
        settings,
        &playlist,
        |path, id| {
            let mut store = crate::isolated::open_database(path).unwrap();
            let mut source = store.source(id).unwrap().unwrap().source;
            let SourceConfig::M3u(config) = &mut source.config else {
                unreachable!()
            };
            config.location = SecretUrl::new(playlist_url);
            store.update_source(id, &source).unwrap();
        },
        |_| {},
        |_| {},
    );
    let app = &mut fixture.app;
    step(app.open_guide_groups());
    step(app.press_key("right"));
    choose_fullscreen(app);
    step(
        app.wait_outside("local playback", Duration::from_secs(10), || {
            iptv_app::player_has_source(0)
        }),
    );

    open_cast(app);
    step(app.wait_for("id:chooser-items >> text:Generated Chromecast"));
    step(app.press("id:chooser-items >> text:Generated Chromecast"));
    step(app.wait_for("text:Could not start playback on the selected device."));
    step(
        app.wait_outside("handoff failed", Duration::from_secs(10), || {
            !iptv_app::cast_busy() && iptv_app::player_has_source(0)
        }),
    );
    // Direct provider connect failed against the unreachable receiver; Patina
    // must abort rather than reconnecting for the HTTP relay fallback.
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    stop.store(true, Ordering::SeqCst);
    let _ = std::net::TcpStream::connect(peer);
    server.join().unwrap();
}

// Snapshot the runtime's protocol configuration at scan start. Hold the
// original scan after progress and its replacement before the first result.
#[derive(Default)]
struct DiscoveryScans {
    mode: Mutex<Option<iptv_runtime::cast::AirPlayMode>>,
    starts: Mutex<Vec<bool>>,
    holds: Mutex<VecDeque<tokio::sync::oneshot::Receiver<()>>>,
}

impl DiscoveryScans {
    fn scan(&self, progress: DiscoveryProgress) -> Task<'_, Vec<Receiver>> {
        Box::pin(async move {
            let enabled = self.mode.lock().unwrap().expect("configured before scan")
                == iptv_runtime::cast::AirPlayMode::Enabled;
            let first = {
                let mut starts = self.starts.lock().unwrap();
                starts.push(enabled);
                starts.len() == 1
            };
            let google = |label: &str| Receiver {
                id: format!("googlecast:{label}"),
                name: label.to_owned(),
                protocol: NetworkProtocol::GoogleCast,
            };
            let mut rows = vec![google(if first { "First TV" } else { "Fresh TV" })];
            if enabled {
                rows.push(Receiver {
                    id: "airplay:generated".into(),
                    name: "Generated TV".into(),
                    protocol: NetworkProtocol::AirPlay,
                });
            }
            let hold = self.holds.lock().unwrap().pop_front();
            if let Some(hold) = hold {
                if first {
                    progress(rows.clone());
                }
                hold.await.map_err(|_| Error::Cancelled)?;
                if first {
                    rows.push(google("Final TV"));
                }
            }
            Ok(rows)
        })
    }
}

#[cfg(any(target_os = "linux", windows))]
mod airplay_scan {
    use super::*;
    const WAIT: Duration = Duration::from_secs(10);
    const AIR: &str = "id:chooser-items >> text:/Generated TV · AirPlay/";
    const FIRST: &str = "id:chooser-items >> text:/First TV/";

    fn switch(fixture: &mut personalization::Fixture, enabled: bool) {
        let app = &mut fixture.app;
        step(app.press_key("f"));
        step(app.wait_for("id:guide-header-program"));
        step(app.open_guide_groups());
        step(app.press("id:navigation-rail >> role:tab[Settings]"));
        step(app.wait_for("role:tab[General]"));
        step(app.press("role:tab[General]"));
        let option = "role:switch[/AirPlay casting/]";
        step(app.wait_for(option));
        let checked = |enabled| {
            Some(if enabled {
                nsh_core::Checked::True
            } else {
                nsh_core::Checked::False
            })
        };
        assert_eq!(
            app.screen().accessibility_state(option).unwrap().checked,
            checked(!enabled)
        );
        step(app.press(option));
        if cfg!(target_os = "linux") && enabled {
            let help = "text:Allow AirPlay in this computer's firewall";
            step(app.wait_for(help));
            step(app.back());
            step(app.wait_for_gone(help, WAIT));
        }
        step(app.wait_until("AirPlay switch changed", WAIT, |s| {
            s.accessibility_state(option)
                .is_ok_and(|v| v.checked == checked(enabled))
        }));
        personalization::saved_settings(app, &fixture.path.with_file_name("settings.json"), |s| {
            s.bool(
                iptv_settings::keys::AIRPLAY_CASTING,
                &iptv_settings::Target::Global,
            ) == enabled
        });
        step(app.close_settings());
        step(app.press_key("f"));
    }

    fn close(app: &mut Headless) {
        step(app.back());
        step(app.wait_for_gone("id:chooser-items >> text:/This device/", WAIT));
    }

    fn held(home: crate::isolated::Home, initial: bool, requested: bool) {
        let scans = Arc::new(DiscoveryScans::default());
        let (finish, original) = tokio::sync::oneshot::channel();
        let (release, replacement) = tokio::sync::oneshot::channel();
        scans.holds.lock().unwrap().extend([original, replacement]);
        let fake = FakeCast {
            scans: Some(scans.clone()),
            ..Default::default()
        };
        let mut fixture = start_generated_tv(home, &fake);
        if !initial {
            switch(&mut fixture, false);
        }
        open_cast(&mut fixture.app);
        step(fixture.app.wait_for(FIRST));
        assert_eq!(fixture.app.screen().matches(AIR).unwrap(), initial);
        close(&mut fixture.app);
        let mounted = Recorded::<Vec<String>>::default();
        if initial != requested {
            switch(&mut fixture, requested);
            // Even a stale row replaced in the next batch is a regression.
            let observed = mounted.clone();
            fixture.app.observe(move |_, batch| {
                for item in &batch.items {
                    if let nsh_core::MountItem::Text { text, .. } = item {
                        let label = text.visible_text();
                        if ["First TV", "Final TV", "Generated TV", "Fresh TV"]
                            .iter()
                            .any(|name| label.contains(name))
                        {
                            observed.record(|rows| rows.push(label.into_owned()));
                        }
                    }
                }
            });
        }
        let app = &mut fixture.app;
        open_cast(app);
        step(app.wait_for("id:chooser-items >> text:/This device/"));
        assert_eq!(app.screen().matches(FIRST).unwrap(), initial == requested);
        assert_eq!(app.screen().matches(AIR).unwrap(), initial && requested);
        assert_eq!(*scans.starts.lock().unwrap(), [initial]);
        finish.send(()).unwrap();
        let last = "id:chooser-items >> text:/Final TV/";
        if initial == requested {
            step(app.wait_for(last));
            step(app.wait_outside("original scan completed", WAIT, || {
                !iptv_app::cast_discovering()
            }));
            assert_eq!(*scans.starts.lock().unwrap(), [initial]);
            return;
        }
        // A replacement starting acknowledges that the first terminal
        // callback was processed. It must leave no obsolete devices visible.
        step(app.wait_outside("replacement scan started", WAIT, || {
            scans.starts.lock().unwrap().len() == 2
        }));
        assert_eq!(*scans.starts.lock().unwrap(), [initial, requested]);
        mounted.never("receiver shown before replacement released", |rows| {
            !rows.is_empty()
        });
        assert!(iptv_app::cast_discovering());
        for stale in [FIRST, AIR, last] {
            assert!(!app.screen().matches(stale).unwrap());
        }
        release.send(()).unwrap();
        step(app.wait_for("id:chooser-items >> text:/Fresh TV/"));
        assert_eq!(app.screen().matches(AIR).unwrap(), requested);
        let rows = mounted.wait(app, "fresh receiver mounted", WAIT, |rows| {
            rows.iter().any(|row| row.contains("Fresh TV"))
        });
        for row in rows {
            assert!(
                row.contains("Fresh TV") || (requested && row.contains("Generated TV")),
                "obsolete receiver mounted after reopening: {row}"
            );
        }
    }

    #[test]
    fn disable_during_scan() {
        let Some(home) = isolated!() else { return };
        held(home, true, false);
    }

    #[test]
    fn enable_during_scan() {
        let Some(home) = isolated!() else { return };
        held(home, false, true);
    }

    #[test]
    fn same_setting_reuses_scan() {
        let Some(home) = isolated!() else { return };
        held(home, true, true);
    }

    #[test]
    fn a_mode_change_allows_rediscovery_but_keeps_replacement_evictions() {
        let Some(home) = isolated!() else { return };
        let fake = FakeCast::default();
        let mut fixture = start_generated_tv(home, &fake);
        let hold = || {
            let (release, scan) = tokio::sync::oneshot::channel();
            *fake.held_discovery.lock().unwrap() = Some(scan);
            release
        };
        let evict = |app: &mut Headless| {
            *fake.prepare_error.lock().unwrap() = Some(Error::Unavailable);
            pick_generated_tv(app, false);
            step(app.wait_outside("unavailable receiver rejected", WAIT, || {
                fake.prepare_error.lock().unwrap().is_none() && !iptv_app::cast_busy()
            }));
            step(app.wait_for_gone("id:chooser-items >> text:/This device/", WAIT));
        };

        let original = hold();
        open_cast(&mut fixture.app);
        evict(&mut fixture.app);
        switch(&mut fixture, false);
        let app = &mut fixture.app;
        let replacement = hold();
        open_cast(app);
        let local = "id:chooser-items >> text:/This device/";
        step(app.wait_for(local));
        assert!(!app.screen().matches(generated_tv_row(false)).unwrap());
        original.send(()).unwrap();
        step(
            app.wait_outside("replacement found the receiver again", WAIT, || {
                count(&fake, "scanning") == 2
            }),
        );
        evict(app);
        replacement.send(()).unwrap();
        step(app.wait_outside("replacement finished", WAIT, || {
            count(&fake, "scanned") == 2 && !iptv_app::cast_discovering()
        }));

        // The replacement also ended with this receiver. Reopening in the
        // same mode must not restore it from the completed scan's cache.
        // A failed scan preserves the rows last shown after progress.
        fake.offline.store(true, Ordering::SeqCst);
        *fake.discovery_error.lock().unwrap() = Some(Error::Unknown);
        let next = hold();
        open_cast(app);
        step(app.wait_for(local));
        assert!(!app.screen().matches(generated_tv_row(false)).unwrap());
        step(app.wait_outside("empty progress reported", WAIT, || {
            count(&fake, "scanning") == 3
        }));
        next.send(()).unwrap();
        step(app.wait_for("text:Could not look for TVs."));
        assert!(!app.screen().matches(generated_tv_row(false)).unwrap());
    }

    #[test]
    fn active_receiver_remains_selected_when_disabled() {
        let Some(home) = isolated!() else { return };
        let scans = Arc::new(DiscoveryScans::default());
        let fake = FakeCast {
            scans: Some(scans.clone()),
            ..Default::default()
        };
        let mut fixture = start_generated_tv(home, &fake);
        let app = &mut fixture.app;
        open_cast(app);
        step(app.wait_for(AIR));
        step(app.press(AIR));
        step(app.wait_outside("active AirPlay handoff", WAIT, || {
            count(&fake, "allow") == 1 && !iptv_app::cast_busy() && !iptv_app::player_has_source(0)
        }));
        step(app.wait_for_gone("id:chooser-items >> text:/This device/", WAIT));
        switch(&mut fixture, false);
        let app = &mut fixture.app;
        open_cast(app);
        step(app.wait_for("id:chooser-items >> text:/Fresh TV/"));
        step(app.wait_for("id:chooser-items >> text:/✓  Generated TV · AirPlay/"));
        assert_eq!(*scans.starts.lock().unwrap(), [true, false]);
        assert_eq!(count(&fake, "retire"), 0);
    }
}
