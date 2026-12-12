//! The chooser and the matcher against synthetic displays: the
//! Chromecast with Google TV's mode table (4K output defaulting to
//! 29.97 Hz), a 60 Hz-only panel and a table without 1000/1001 modes.

use super::rate::choose;
use super::*;

const HZ_2997: f64 = 29.970_029_830_932_617;
const HZ_5994: f64 = 59.940_059_661_865_234;
const HZ_23976: f64 = 23.976_024_627_685_547;

fn mode(id: u32, width: u32, height: u32, hz: f64) -> Mode {
    Mode {
        id,
        width,
        height,
        hz,
        hdr: Some(vec![Hdr::Hdr10, Hdr::Hlg]),
    }
}

/// A uniform table: every rate at 4K and 1080p, each with HDR10 and HLG,
/// 4K 29.97 active.
fn uniform() -> Display {
    let rates = [HZ_23976, 24.0, 25.0, HZ_2997, 30.0, 50.0, HZ_5994, 60.0];
    let mut modes = Vec::new();
    for (i, hz) in rates.iter().enumerate() {
        modes.push(mode(i as u32 + 1, 3840, 2160, *hz));
        modes.push(mode(i as u32 + 11, 1920, 1080, *hz));
    }
    Display {
        identity: Some("SYN:0001:2024:Synthetic TV".into()),
        connection: Connection::Direct,
        active: modes[6].clone(), // 4K 29.97
        modes,
        preference: Preference::Seamless,
    }
}

/// A panel that only does 1080p60.
fn sixty_only() -> Display {
    let only = mode(1, 1920, 1080, 60.0);
    Display {
        identity: None,
        connection: Connection::Unknown,
        active: only.clone(),
        modes: vec![only],
        preference: Preference::Unsupported,
    }
}

/// 1080p at 24, 25, 30, 50 and 60 only: no 1000/1001 modes.
fn whole_only() -> Display {
    let modes: Vec<_> = [24.0, 25.0, 30.0, 50.0, 60.0]
        .iter()
        .enumerate()
        .map(|(i, hz)| mode(i as u32 + 1, 1920, 1080, *hz))
        .collect();
    Display {
        identity: Some("SYN:0003:2022".into()),
        connection: Connection::Indirect,
        active: modes[4].clone(),
        modes,
        preference: Preference::Always,
    }
}

/// A table of 1080p59.94 only (and 50).
fn fractional_only() -> Display {
    let modes = vec![mode(1, 1920, 1080, 50.0), mode(2, 1920, 1080, HZ_5994)];
    Display {
        identity: None,
        connection: Connection::Unknown,
        active: modes[0].clone(),
        modes,
        preference: Preference::Unknown,
    }
}

fn rate(hz: f64) -> Rate {
    Rate::from_hz(hz).unwrap()
}

fn chosen(stream: f64, hdr: Hdr, display: &Display) -> Choice {
    choose(rate(stream), hdr, Some(1080), display, |_| true)
}

fn switch_to(choice: &Choice) -> Option<(u32, bool)> {
    match choice {
        Choice::Switch { mode, near, .. } => Some((mode.id, *near)),
        _ => None,
    }
}

// ---- Rates and the chooser ------------------------------------------------

#[test]
fn rates_are_exact_within_a_hundredth_of_a_hertz() {
    assert_eq!(Rate::from_hz(HZ_5994), Some(Rate::fractional(60)));
    assert_eq!(Rate::from_hz(59.94), Some(Rate::fractional(60)));
    assert_eq!(Rate::from_hz(60.0), Some(Rate::whole(60)));
    assert_eq!(Rate::from_hz(60.009), Some(Rate::whole(60)));
    assert_eq!(Rate::from_hz(HZ_23976), Some(Rate::fractional(24)));
    assert_eq!(Rate::from_hz(25.0), Some(Rate::whole(25)));
    assert_eq!(Rate::from_hz(119.88), Some(Rate::fractional(120)));
    assert_eq!(Rate::from_hz(59.97), None, "between the pair");
    assert_eq!(Rate::from_hz(59.92), None);
    assert_eq!(Rate::from_hz(0.0), None);
    assert_eq!(Rate::from_hz(f64::NAN), None);
    assert_eq!(Rate::from_hz(-50.0), None);
    assert_eq!(Rate::from_hz(10_000.0), None);
    assert!(Rate::fractional(60).is_fractional());
    assert!(!Rate::whole(50).is_fractional());
    assert_eq!(Rate::fractional(60).neighbour(), Rate::whole(60));
    assert_eq!(Rate::whole(60).neighbour(), Rate::fractional(60));
    assert!(Rate::fractional(30).divides(Rate::fractional(60)));
    assert!(Rate::whole(25).divides(Rate::whole(50)));
    assert!(Rate::whole(25).divides(Rate::whole(100)));
    assert!(!Rate::fractional(30).divides(Rate::whole(60)));
    assert!(!Rate::whole(30).divides(Rate::fractional(60)));
    assert!((Rate::fractional(60).hz() - 59.940_06).abs() < 1e-4);
    for rate in [Rate::whole(50), Rate::fractional(60), Rate::fractional(24)] {
        assert_eq!(Rate::from_units(rate.units()), Some(rate));
    }
    assert_eq!(Rate::from_units(59_999), None);
    assert_eq!(Rate::from_units(0), None);
}

#[test]
fn film_prefers_exact_multiples_then_neighbour_multiples_and_avoids_three_two() {
    let mut display = sixty_only();
    assert_eq!(chosen(24.0, Hdr::Sdr, &display), Choice::No(Why::NoMode));
    display.modes.push(mode(2, 1920, 1080, 120.0));
    assert_eq!(
        switch_to(&chosen(24.0, Hdr::Sdr, &display)),
        Some((2, false))
    );
    assert_eq!(
        switch_to(&chosen(HZ_23976, Hdr::Sdr, &display)),
        Some((2, true))
    );
    display.active = display.modes[1].clone();
    display.modes.push(mode(3, 1920, 1080, 24.0));
    assert_eq!(chosen(24.0, Hdr::Sdr, &display), Choice::Stay);
    assert_eq!(chosen(HZ_23976, Hdr::Sdr, &display), Choice::Stay);
    display.modes.push(mode(4, 1920, 1080, 119.88));
    assert_eq!(
        switch_to(&chosen(HZ_23976, Hdr::Sdr, &display)),
        Some((4, false))
    );
}

/// Every row of the target table on the Chromecast, which starts at 4K
/// 29.97: same physical size only.
#[test]
fn the_target_table_on_the_chromecast() {
    let display = uniform();
    // 50, 59.94, 60: the same rate, at 4K.
    assert_eq!(
        switch_to(&chosen(50.0, Hdr::Sdr, &display)),
        Some((6, false))
    );
    assert_eq!(
        switch_to(&chosen(HZ_5994, Hdr::Sdr, &display)),
        Some((7, false))
    );
    assert_eq!(
        switch_to(&chosen(60.0, Hdr::Sdr, &display)),
        Some((8, false))
    );
    // 25, 30: doubled.
    assert_eq!(
        switch_to(&chosen(25.0, Hdr::Sdr, &display)),
        Some((6, false))
    );
    assert_eq!(
        switch_to(&chosen(30.0, Hdr::Sdr, &display)),
        Some((8, false))
    );
    // 29.97 on 29.97: every frame is shown already.
    assert_eq!(chosen(HZ_2997, Hdr::Sdr, &display), Choice::Stay);
    assert_eq!(
        switch_to(&chosen(HZ_23976, Hdr::Sdr, &display)),
        Some((1, false))
    );
    assert_eq!(
        switch_to(&chosen(24.0, Hdr::Sdr, &display)),
        Some((2, false))
    );
    assert_eq!(chosen(48.0, Hdr::Sdr, &display), Choice::No(Why::NoTarget));
    // At 59.94, 29.97 stays (a whole multiple in the same family), 30
    // does not.
    let mut at_5994 = display.clone();
    at_5994.active = display.modes[12].clone();
    assert_eq!(at_5994.active.hz, HZ_5994);
    assert_eq!(chosen(HZ_2997, Hdr::Sdr, &at_5994), Choice::Stay);
    assert_eq!(chosen(HZ_5994, Hdr::Sdr, &at_5994), Choice::Stay);
    assert_eq!(
        switch_to(&chosen(30.0, Hdr::Sdr, &at_5994)),
        Some((8, false))
    );
    // At 50, 25 stays.
    let mut at_50 = display.clone();
    at_50.active = display.modes[10].clone();
    assert_eq!(chosen(25.0, Hdr::Sdr, &at_50), Choice::Stay);
    // At 1080p the 1080p modes are chosen.
    let mut hd = display.clone();
    hd.active = display.modes[7].clone();
    assert_eq!(hd.active.width, 1920);
    assert_eq!(switch_to(&chosen(50.0, Hdr::Sdr, &hd)), Some((16, false)));
}

#[test]
fn a_sixty_hertz_panel_never_switches() {
    let display = sixty_only();
    assert_eq!(chosen(60.0, Hdr::Sdr, &display), Choice::Stay);
    assert_eq!(chosen(30.0, Hdr::Sdr, &display), Choice::Stay);
    // 59.94 on 60 Hz: the neighbour is the best there is.
    assert_eq!(chosen(HZ_5994, Hdr::Sdr, &display), Choice::Stay);
    assert_eq!(chosen(HZ_2997, Hdr::Sdr, &display), Choice::Stay);
    assert_eq!(chosen(50.0, Hdr::Sdr, &display), Choice::No(Why::NoMode));
    assert_eq!(chosen(25.0, Hdr::Sdr, &display), Choice::No(Why::NoMode));
}

/// A 1000/1001 neighbour stands in only where no exact mode exists.
#[test]
fn near_matches_where_no_exact_mode_exists() {
    let whole = whole_only();
    let mut at_50 = whole.clone();
    at_50.active = whole.modes[3].clone();
    assert_eq!(
        switch_to(&chosen(HZ_5994, Hdr::Sdr, &at_50)),
        Some((5, true))
    );
    assert_eq!(
        switch_to(&chosen(HZ_2997, Hdr::Sdr, &at_50)),
        Some((5, true))
    );
    assert_eq!(switch_to(&chosen(60.0, Hdr::Sdr, &at_50)), Some((5, false)));
    // 60 fps on a table of 59.94 only, and the reverse.
    let fractional = fractional_only();
    assert_eq!(
        switch_to(&chosen(60.0, Hdr::Sdr, &fractional)),
        Some((2, true))
    );
    assert_eq!(
        switch_to(&chosen(HZ_5994, Hdr::Sdr, &fractional)),
        Some((2, false))
    );
    // The exact one wins on the Chromecast's table.
    assert_eq!(
        switch_to(&chosen(60.0, Hdr::Sdr, &uniform())),
        Some((8, false))
    );
}

#[test]
fn a_higher_multiple_at_the_current_size_beats_a_resolution_change_or_near_match() {
    for (fps, output, target) in [
        (25.0, 100.0, 50.0),
        (50.0, 100.0, 50.0),
        (30.0, 120.0, 60.0),
        (HZ_5994, 2.0 * HZ_5994, HZ_5994),
    ] {
        let mut display = uniform();
        display.active = display.mode(2).unwrap().clone();
        display
            .modes
            .retain(|m| m.height != 2160 || m.rate() != Some(rate(target)));
        display.modes.push(mode(40, 3840, 2160, output));
        assert_eq!(
            switch_to(&chosen(fps, Hdr::Sdr, &display)),
            Some((40, false)),
            "{fps} fps at {output} Hz"
        );
        display.active = display.mode(40).unwrap().clone();
        assert_eq!(chosen(fps, Hdr::Sdr, &display), Choice::Stay);
    }
}

#[test]
fn hdr_rules() {
    let display = uniform();
    // Unknown never switches.
    assert_eq!(chosen(50.0, Hdr::Unknown, &display), Choice::No(Why::Hdr));
    // On API 34+ modes lacking the type are excluded.
    assert_eq!(
        switch_to(&chosen(50.0, Hdr::Hlg, &display)),
        Some((6, false))
    );
    assert_eq!(
        chosen(50.0, Hdr::DolbyVision, &display),
        Choice::No(Why::NoMode)
    );
    let mut only_one = display.clone();
    only_one.modes[10].hdr = Some(vec![Hdr::DolbyVision, Hdr::Hdr10, Hdr::Hlg]);
    assert_eq!(
        switch_to(&chosen(50.0, Hdr::DolbyVision, &only_one)),
        Some((6, false))
    );
    // Below API 34 an HDR stream never switches; SDR does.
    let mut old = display.clone();
    for mode in &mut old.modes {
        mode.hdr = None;
    }
    assert_eq!(chosen(50.0, Hdr::Hdr10, &old), Choice::No(Why::Hdr));
    assert_eq!(switch_to(&chosen(50.0, Hdr::Sdr, &old)), Some((6, false)));
}

#[test]
fn unusable_modes_are_not_chosen() {
    let display = uniform();
    let choice = choose(rate(50.0), Hdr::Sdr, Some(2160), &display, |m| m.id != 6);
    assert_eq!(choice, Choice::No(Why::NoMode));
    // At 1080 lines the 1080p mode stands in.
    let choice = choose(rate(50.0), Hdr::Sdr, Some(1080), &display, |m| m.id != 6);
    assert_eq!(switch_to(&choice), Some((16, false)));
}

#[test]
fn consent_follows_the_system_preference() {
    assert!(!Preference::Never.allows());
    for preference in [
        Preference::Seamless,
        Preference::Always,
        Preference::Unknown,
        Preference::Unsupported,
    ] {
        assert!(preference.allows(), "{preference:?}");
    }
}

// ---- Memory -------------------------------------------------------------

fn key(hz: f64) -> ModeKey {
    ModeKey {
        width: 3840,
        height: 2160,
        rate: rate(hz),
    }
}

/// `key(hz)` as a setup mode with HDR10 and HLG.
fn setup_mode(hz: f64) -> SetupMode {
    SetupMode {
        key: key(hz),
        hdr: Some(SetupMode::hdr_bits(&[Hdr::Hdr10, Hdr::Hlg])),
    }
}

#[test]
fn memory_is_stored_and_read_back() {
    let mut memory = Memory::new(Some("SYN:0001:2024:Synthetic\nTV".into()));
    memory.modes = vec![setup_mode(50.0), setup_mode(60.0)];
    memory.accept(key(50.0));
    memory.unanswered(key(HZ_5994));
    memory.unanswered(key(60.0));
    memory.unanswered(key(60.0));
    assert!(memory.accepted(key(50.0)));
    assert!(memory.unusable(key(60.0)), "two unanswered trials");
    assert!(!memory.unusable(key(HZ_5994)));
    let text = memory.encode().unwrap();
    assert!(text.starts_with(
        "patina-rate-match 2\nSYN:0001:2024:Synthetic TV\nmodes 3840 2160 50050 5;3840 2160 60060 5\n"
    ));
    let back = Memory::decode(&text).unwrap();
    assert!(back.accepted(key(50.0)));
    assert!(back.unusable(key(60.0)));
    let mut again = back.clone();
    again.unanswered(key(HZ_5994));
    assert!(again.unusable(key(HZ_5994)), "the count was kept");
    // A display without an identity is never stored.
    assert_eq!(Memory::new(None).encode(), None);
    assert_eq!(Memory::decode("patina-rate-match 2\nX\n"), None);
    // A version 1 file (no HDR types) is not read: its modes are tried again.
    assert_eq!(
        Memory::decode("patina-rate-match 1\nSYN\nmodes \naccepted 3840 2160 50050 0\n"),
        None
    );
    // A mode whose HDR types the platform did not give.
    let unknown = Memory::decode("patina-rate-match 2\nSYN\nmodes 3840 2160 50050 -\n").unwrap();
    assert_eq!(
        unknown.modes,
        [SetupMode {
            key: key(50.0),
            hdr: None
        }]
    );
    assert_eq!(Memory::decode(""), None);
    assert_eq!(back.modes, [setup_mode(50.0), setup_mode(60.0)]);
    assert_eq!(
        Memory::decode("patina-rate-match 2\nSYN\naccepted 3840 2160 50050 0\n"),
        None,
        "no mode list: not this version's"
    );
    let damaged = "patina-rate-match 2\nSYN\nmodes \naccepted 3840 2160 50050 0\naccepted x 2160 1 0\nkept 1 1 50050 0\n";
    let damaged = Memory::decode(damaged).unwrap();
    assert!(damaged.accepted(ModeKey {
        width: 3840,
        height: 2160,
        rate: Rate::whole(50)
    }));
    // Forgetting, clearing.
    let mut memory = back;
    memory.forget(key(50.0));
    assert!(!memory.accepted(key(50.0)));
    memory.clear();
    assert!(memory.is_empty());
}

/// What the app's file holds for `display`: its identity and its modes.
fn stored_for(display: &Display) -> Memory {
    let mut memory = Memory::new(display.identity.clone());
    memory.modes = display.setup().1;
    memory
}

// ---- The matcher ----------------------------------------------------------

/// A matcher on a display, its clock, and the host: a request is applied
/// when the test says so.
struct Rig {
    m: Matcher,
    now: u64,
    display: Display,
}

const FULL: Scene = Scene {
    full_screen: true,
    multiview: false,
    focused_overlay: false,
    foreground: true,
};

impl Rig {
    fn on(display: Display) -> Self {
        let mut m = Matcher::new();
        m.set_display(Some(display.clone()), 0);
        m.set_scene(FULL, 0);
        m.set_enabled(true, 0);
        Self { m, now: 0, display }
    }

    fn uniform() -> Self {
        Self::on(uniform())
    }

    /// Runs the clock to `ms` later, through every deadline on the way.
    fn wait(&mut self, ms: u64) {
        let end = self.now + ms;
        while let Some(at) = self.m.deadline().filter(|at| *at <= end) {
            assert!(
                at >= self.now,
                "a deadline in the past: {at} < {}",
                self.now
            );
            self.now = at;
            self.m.tick(at);
            if self.m.deadline() == Some(at) {
                panic!("tick at {at} left its own deadline");
            }
        }
        self.now = end;
        self.m.tick(end);
    }

    fn play(&mut self, token: u64, channel: &str) {
        self.m.set_source(
            Some(Source {
                token,
                channel: channel.into(),
                eligible: true,
                height: Some(1080),
            }),
            self.now,
        );
    }

    fn pacing(&mut self, token: u64, fps: Option<f64>, hdr: Hdr) {
        self.window(token, fps, hdr, true, fps.unwrap_or(0.0), None);
    }

    fn window(
        &mut self,
        token: u64,
        measured: Option<f64>,
        hdr: Hdr,
        clean: bool,
        rendered: f64,
        presented: Option<f64>,
    ) {
        self.m.pacing(
            Pacing {
                token,
                measured,
                hdr,
                speed: 1.0,
                clean,
                rendered,
                presented,
                uneven_share: None,
            },
            self.now,
        );
    }

    fn scene(&mut self, scene: Scene) {
        self.m.set_scene(scene, self.now);
    }

    /// The host makes the requested mode active.
    fn apply(&mut self) {
        let mode = match self.m.request().mode {
            Some(id) => self.display.mode(id).unwrap().clone(),
            None => self.display.modes[6].clone(),
        };
        self.display.active = mode;
        self.m.set_display(Some(self.display.clone()), self.now);
    }

    /// The viewer answers the prompt on screen.
    fn answer(&mut self, answer: Answer) {
        let serial = self.m.prompt().expect("a prompt").serial;
        self.m.answer(serial, answer, self.now);
    }

    fn requested(&self) -> Option<u32> {
        self.m.request().mode
    }

    /// A 50p channel, measured, then the dwell and notice: requested.
    fn switch_to_50(&mut self, token: u64) {
        self.play(token, &format!("fifty-{token}"));
        self.pacing(token, Some(50.0), Hdr::Sdr);
        self.wait(DWELL_MS);
        assert_eq!(self.requested(), Some(6), "50 Hz at 4K");
    }
}

#[test]
fn nothing_happens_while_disabled_or_on_a_device_that_does_not_offer_it() {
    // Enabled is offered and on: a stored `true` on a phone arrives as
    // not enabled, and nothing is ever requested.
    let mut m = Matcher::new();
    m.set_display(Some(uniform()), 0);
    m.set_scene(FULL, 0);
    m.set_source(
        Some(Source {
            token: 1,
            channel: "fifty".into(),
            eligible: true,
            height: Some(1080),
        }),
        0,
    );
    m.pacing(
        Pacing {
            token: 1,
            measured: Some(50.0),
            hdr: Hdr::Sdr,
            speed: 1.0,
            clean: true,
            rendered: 50.0,
            presented: None,
            uneven_share: None,
        },
        0,
    );
    for at in (0..60_000).step_by(500) {
        m.tick(at);
        assert_eq!(m.request().mode, None);
        assert!(!m.notice());
    }
    assert_eq!(m.phase(), Phase::Idle);
    assert_eq!(m.deadline(), None);
}

#[test]
fn dwell_then_notice_then_request() {
    let mut r = Rig::uniform();
    r.play(1, "fifty");
    assert_eq!(r.m.phase(), Phase::Measuring);
    r.wait(3_000);
    r.pacing(1, Some(50.0), Hdr::Sdr);
    assert_eq!(r.m.phase(), Phase::Dwelling);
    r.wait(1_999);
    assert!(!r.m.notice(), "the notice is the last 2 s of the dwell");
    r.wait(1);
    assert!(r.m.notice());
    assert_eq!(r.m.phase(), Phase::Notifying);
    r.wait(1_999);
    assert_eq!(r.requested(), None);
    r.wait(1);
    assert_eq!(r.requested(), Some(6));
    assert!(!r.m.notice());
    assert_eq!(r.m.phase(), Phase::Requesting);
    r.apply();
    assert_eq!(r.m.phase(), Phase::Trial, "first use of 50 Hz on this TV");
}

#[test]
fn a_rate_known_late_still_gets_its_notice() {
    let mut r = Rig::uniform();
    r.play(1, "fifty");
    r.wait(9_000);
    r.pacing(1, Some(50.0), Hdr::Sdr);
    assert!(r.m.notice(), "dwell is past: the notice starts at once");
    r.wait(NOTICE_MS);
    assert_eq!(r.requested(), Some(6));
}

#[test]
fn surfing_never_requests() {
    let mut r = Rig::uniform();
    for token in 1..40 {
        r.play(token, &format!("ch{token}"));
        r.wait(1_000);
        r.pacing(token, Some(50.0), Hdr::Sdr);
        r.wait(3_000);
        assert_eq!(r.requested(), None);
        assert!(!r.m.notice());
    }
}

#[test]
fn back_during_the_notice_cancels_that_channel_until_restart() {
    let mut r = Rig::uniform();
    r.play(1, "fifty");
    r.pacing(1, Some(50.0), Hdr::Sdr);
    r.wait(5_500);
    assert!(r.m.notice());
    assert!(r.m.back(r.now), "Back is used");
    assert!(!r.m.notice());
    r.wait(60_000);
    assert_eq!(r.requested(), None);
    // Zapping away and back: still canceled.
    r.play(2, "other");
    r.play(3, "fifty");
    r.pacing(3, Some(50.0), Hdr::Sdr);
    r.wait(60_000);
    assert_eq!(r.requested(), None);
    // Another 50p channel is matched.
    r.play(4, "fifty-two");
    r.pacing(4, Some(50.0), Hdr::Sdr);
    r.wait(DWELL_MS);
    assert_eq!(r.requested(), Some(6));
    // Back with nothing showing is not the matcher's.
    let mut idle = Rig::uniform();
    assert!(!idle.m.back(0));
    idle.wait(1);
}

#[test]
fn the_notice_waits_for_a_focused_overlay_and_full_screen() {
    let mut r = Rig::uniform();
    r.play(1, "fifty");
    r.pacing(1, Some(50.0), Hdr::Sdr);
    r.wait(5_500);
    assert!(r.m.notice());
    r.scene(Scene {
        focused_overlay: true,
        ..FULL
    });
    assert!(!r.m.notice());
    assert!(!r.m.back(r.now), "Back closes the overlay first");
    r.wait(30_000);
    assert_eq!(r.requested(), None);
    r.scene(FULL);
    assert!(r.m.notice(), "the notice comes back");
    r.wait(NOTICE_MS);
    assert_eq!(r.requested(), Some(6));

    // The guide preview does not dwell.
    let mut r = Rig::uniform();
    r.scene(Scene {
        full_screen: false,
        ..FULL
    });
    r.play(1, "fifty");
    r.pacing(1, Some(50.0), Hdr::Sdr);
    r.wait(60_000);
    assert_eq!(r.requested(), None);
    // Full-screen time adds up across visits.
    r.scene(FULL);
    r.wait(4_000);
    r.scene(Scene {
        full_screen: false,
        ..FULL
    });
    r.wait(10_000);
    r.scene(FULL);
    r.wait(1_000);
    assert!(r.m.notice());

    // Multiview starts nothing; nor does a speed other than 1.0.
    let mut r = Rig::uniform();
    r.scene(Scene {
        multiview: true,
        ..FULL
    });
    r.play(1, "fifty");
    r.pacing(1, Some(50.0), Hdr::Sdr);
    r.wait(60_000);
    assert_eq!(r.requested(), None);
    let mut r = Rig::uniform();
    r.play(1, "fifty");
    r.m.pacing(
        Pacing {
            token: 1,
            measured: Some(50.0),
            hdr: Hdr::Sdr,
            speed: 1.04,
            clean: false,
            rendered: 50.0,
            presented: None,
            uneven_share: None,
        },
        0,
    );
    r.wait(60_000);
    assert_eq!(r.requested(), None);
    r.pacing(1, Some(50.0), Hdr::Sdr);
    r.wait(NOTICE_MS);
    assert_eq!(r.requested(), Some(6), "back at 1.0");
}

#[test]
fn a_trial_kept_is_remembered() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    let prompt = r.m.prompt().unwrap();
    assert_eq!(prompt.ends_at, r.now + TRIAL_MS);
    assert_eq!(prompt.hz, 50.0);
    r.answer(Answer::Keep);
    assert_eq!(r.m.prompt(), None);
    assert!(r.m.memory().accepted(key(50.0)));
    assert!(r.m.lasting(), "a direct, identified TV keeps it");
    r.wait(TRIAL_MS * 3);
    assert_eq!(r.requested(), Some(6), "kept");
    // The same mode on the next 50p channel: no trial.
    r.m.set_enabled(false, r.now);
    assert!(r.m.memory().is_empty(), "turning it off forgets");
    assert_eq!(r.requested(), None);
}

#[test]
fn an_accepted_mode_is_not_tried_again() {
    let mut r = Rig::uniform();
    let mut memory = stored_for(&uniform());
    memory.accept(key(50.0));
    let mut stored = Rig {
        m: Matcher::new(),
        now: 0,
        display: uniform(),
    };
    stored.m.restore(memory);
    stored.m.set_display(Some(uniform()), 0);
    stored.m.set_scene(FULL, 0);
    stored.m.set_enabled(true, 0);
    stored.switch_to_50(1);
    stored.apply();
    assert_eq!(stored.m.prompt(), None);
    assert_eq!(stored.m.phase(), Phase::Confirming);
    // Without the stored file: a trial.
    r.switch_to_50(1);
    r.apply();
    assert!(r.m.prompt().is_some());
}

#[test]
fn stored_modes_are_used_only_on_a_direct_identified_display() {
    let mut memory = stored_for(&uniform());
    memory.accept(key(50.0));
    for (identity, connection, adopted) in [
        (uniform().identity, Connection::Direct, true),
        (uniform().identity, Connection::Indirect, false),
        (uniform().identity, Connection::Unknown, false),
        (Some("SYN:other".into()), Connection::Direct, false),
        (None, Connection::Direct, false),
    ] {
        let mut m = Matcher::new();
        m.restore(memory.clone());
        let mut display = uniform();
        display.identity = identity;
        display.connection = connection;
        m.set_display(Some(display), 0);
        assert_eq!(m.memory().accepted(key(50.0)), adopted, "{connection:?}");
        assert_eq!(
            m.lasting(),
            connection == Connection::Direct && m.memory().identity.is_some(),
            "what is remembered from now on may be stored"
        );
    }
}

#[test]
fn stored_modes_need_the_same_hdr_types() {
    // Kept on a TV whose modes show HDR10 and HLG; the same TV with its
    // HDMI mode or Dolby Vision changed is another setup: trials again.
    let mut memory = stored_for(&uniform());
    memory.accept(key(50.0));
    let mut m = Matcher::new();
    m.restore(memory.clone());
    let mut changed = uniform();
    for mode in &mut changed.modes {
        mode.hdr = Some(vec![Hdr::Hdr10, Hdr::Hlg, Hdr::DolbyVision]);
    }
    m.set_display(Some(changed.clone()), 0);
    assert!(!m.memory().accepted(key(50.0)), "another setup");
    // And on a running matcher: the remembered modes are dropped.
    let mut m = Matcher::new();
    m.restore(memory);
    m.set_display(Some(uniform()), 0);
    assert!(m.memory().accepted(key(50.0)));
    m.set_display(Some(changed), matcher::HOTPLUG_MS + 1);
    assert!(!m.memory().accepted(key(50.0)), "forgotten");
}

#[test]
fn an_answer_for_another_request_answers_nothing() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    let stale = r.m.prompt().unwrap().serial;
    // Unanswered: reverted. The next trial of the channel (#a fresh dwell)
    // asks again under another request.
    r.wait(TRIAL_MS);
    r.apply();
    r.wait(DWELL_MS);
    r.apply();
    let prompt = r.m.prompt().expect("a trial again");
    assert_ne!(prompt.serial, stale);
    // A late answer to the first prompt keeps nothing.
    r.m.answer(stale, Answer::Keep, r.now);
    assert!(r.m.prompt().is_some(), "still asking");
    assert!(!r.m.memory().accepted(key(50.0)));
    r.answer(Answer::Keep);
    assert!(r.m.memory().accepted(key(50.0)));
}

#[test]
fn a_late_answer_from_the_host_settles_no_newer_request() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    let first = r.m.request().serial;
    // Back before the host answered: a revert, a newer request.
    assert!(r.m.back(r.now));
    assert_ne!(r.m.request().serial, first);
    let reverting = r.requested();
    // The host's answer to the first request arrives late.
    r.m.acknowledged(first, Ack::Applied, Some(6), r.now);
    assert_eq!(r.requested(), reverting, "still reverting");
    assert_eq!(r.m.prompt(), None, "no trial for the old request");
    r.m.acknowledged(first, Ack::Rejected, Some(6), r.now);
    assert_eq!(r.requested(), reverting, "nor failed by it");
}

#[test]
fn a_trial_reverted_suppresses_its_target_for_good() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Revert);
    assert_eq!(
        r.requested(),
        Some(4),
        "back to 29.97, where the window was"
    );
    assert_eq!(r.m.phase(), Phase::Reverting);
    r.apply();
    assert_eq!(r.requested(), None, "cleared once active");
    assert_eq!(r.m.phase(), Phase::Measuring);
    let reverted = r.m.request().serial;
    // However long the channel plays, and on other 50p channels.
    r.wait(3_600_000);
    assert_eq!(r.requested(), None);
    r.play(2, "fifty-two");
    r.pacing(2, Some(50.0), Hdr::Sdr);
    r.wait(60_000);
    assert_eq!(r.m.request().serial, reverted, "no alternate 50 Hz request");
    // 59.94 is still matched.
    r.play(3, "sixty");
    r.pacing(3, Some(HZ_5994), Hdr::Sdr);
    r.wait(DWELL_MS);
    assert_eq!(r.requested(), Some(7));
}

#[test]
fn a_timed_out_trial_reverts_and_is_a_trial_again() {
    let mut r = Rig::uniform();
    r.m.set_prompt_ms(30_000);
    r.switch_to_50(1);
    r.apply();
    assert_eq!(r.m.prompt().unwrap().ends_at, r.now + 30_000, "stretched");
    r.wait(29_999);
    assert!(r.m.prompt().is_some());
    r.wait(1);
    assert_eq!(r.m.prompt(), None);
    assert_eq!(r.requested(), Some(4), "the prior mode");
    r.apply();
    assert_eq!(r.requested(), None);
    // The same channel asks again after a fresh dwell, as a trial again.
    r.wait(DWELL_MS - 1);
    assert_eq!(r.requested(), None, "not before the dwell");
    r.wait(1);
    assert_eq!(r.requested(), Some(6), "asked again");
    r.apply();
    assert!(r.m.prompt().is_some(), "a trial again");
    // Unanswered twice: unusable, and never asked for again.
    r.wait(30_000);
    r.apply();
    assert!(r.m.memory().unusable(key(50.0)));
    r.wait(120_000);
    assert_eq!(r.requested(), None, "an unusable mode is not asked for");
    r.play(3, "fifty-three");
    r.pacing(3, Some(50.0), Hdr::Sdr);
    r.wait(60_000);
    assert_eq!(r.requested(), None, "on no channel");
}

#[test]
fn a_trial_stays_armed_across_zaps_and_reverts_when_found_unanswered_on_return() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    // Zaps keep the prompt.
    r.play(2, "news");
    r.pacing(2, Some(25.0), Hdr::Sdr);
    r.wait(2_000);
    assert!(r.m.prompt().is_some());
    // Home: the countdown waits for the return.
    r.scene(Scene {
        foreground: false,
        ..FULL
    });
    r.wait(TRIAL_MS * 4);
    assert_eq!(r.requested(), Some(6));
    r.scene(FULL);
    assert_eq!(r.m.prompt(), None);
    assert_eq!(r.requested(), Some(4), "found unanswered: reverted");
}

#[test]
fn a_trial_found_unanswered_on_return_asks_again_after_a_fresh_dwell() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.scene(Scene {
        foreground: false,
        ..FULL
    });
    r.wait(60_000);
    // Back: the stream reopened under another token; the trial was found
    // unanswered and reverted.
    r.scene(FULL);
    r.play(2, "fifty-1");
    r.pacing(2, Some(50.0), Hdr::Sdr);
    assert_eq!(r.requested(), Some(4), "reverted");
    r.apply();
    assert_eq!(r.requested(), None);
    // The same channel: asked again after a fresh dwell, as a trial.
    r.wait(DWELL_MS - NOTICE_MS - 1);
    assert!(!r.m.notice());
    r.wait(1);
    assert!(r.m.notice(), "the notice again");
    r.wait(NOTICE_MS);
    assert_eq!(r.requested(), Some(6), "50 Hz again");
    r.apply();
    assert!(r.m.prompt().is_some(), "a trial again");
}

#[test]
fn a_reverted_target_does_not_hold_back_another_target_of_the_same_source() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    // Revert: 50 Hz is not asked for again on this source (nor anywhere).
    r.answer(Answer::Revert);
    r.apply();
    r.wait(60_000);
    assert_eq!(r.requested(), None);
    // The same open now carries 59.94p: that target is asked for.
    r.pacing(1, Some(HZ_5994), Hdr::Sdr);
    r.wait(RATE_HOLD);
    assert_eq!(r.requested(), Some(7), "59.94 Hz on the same source");
}

#[test]
fn back_right_after_a_switch_reverts_it() {
    let mut r = Rig::uniform();
    let mut memory = stored_for(&uniform());
    memory.accept(key(50.0));
    r.m.restore(memory);
    r.m.set_display(Some(r.display.clone()), 0);
    // The rig's display was seen before the restore: start again.
    let mut r = Rig {
        m: Matcher::new(),
        now: 0,
        display: uniform(),
    };
    let mut memory = stored_for(&uniform());
    memory.accept(key(50.0));
    r.m.restore(memory);
    r.m.set_display(Some(uniform()), 0);
    r.m.set_scene(FULL, 0);
    r.m.set_enabled(true, 0);
    r.switch_to_50(1);
    r.apply();
    assert_eq!(r.m.prompt(), None, "accepted before");
    r.wait(9_000);
    assert!(r.m.back(r.now), "within 10 s of the switch");
    assert_eq!(r.requested(), Some(4));
    assert!(!r.m.memory().accepted(key(50.0)), "a trial again next time");
    r.apply();
    r.wait(600_000);
    assert_eq!(r.requested(), None, "and no more automatic requests");
    // Later than 10 s, Back is not the matcher's.
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.wait(BACK_MS);
    assert!(!r.m.back(r.now));
    assert_eq!(r.requested(), Some(6));
}

#[test]
fn same_target_zaps_pauses_and_the_guide_keep_the_mode() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    let serial = r.m.request().serial;
    // A 25p channel: 50 Hz shows it; a 50p one: the same target.
    r.play(2, "twenty-five");
    r.pacing(2, Some(25.0), Hdr::Sdr);
    r.wait(30_000);
    r.play(3, "fifty-two");
    r.pacing(3, Some(50.0), Hdr::Sdr);
    // Paused (no clean windows), the guide, multiview.
    r.window(3, Some(50.0), Hdr::Sdr, false, 0.0, None);
    r.scene(Scene {
        full_screen: false,
        ..FULL
    });
    r.wait(30_000);
    r.scene(Scene {
        multiview: true,
        ..FULL
    });
    r.wait(30_000);
    r.scene(FULL);
    r.wait(30_000);
    assert_eq!(r.m.request().serial, serial, "no request at all");
    assert_eq!(r.requested(), Some(6));
    assert_eq!(r.m.phase(), Phase::Matched);
}

#[test]
fn another_target_is_switched_to_after_its_dwell() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.play(2, "sixty");
    r.pacing(2, Some(HZ_5994), Hdr::Sdr);
    r.wait(DWELL_MS - 1);
    assert_eq!(r.requested(), Some(6));
    r.wait(1);
    assert_eq!(r.requested(), Some(7));
    r.apply();
    assert!(r.m.prompt().is_some(), "59.94 is new on this TV");
    // Back now goes to the 50 Hz held before, and holds it.
    assert!(r.m.back(r.now));
    assert_eq!(r.requested(), Some(6));
    r.apply();
    assert_eq!(r.requested(), Some(6));
    assert_eq!(r.m.phase(), Phase::Matched);
}

#[test]
fn a_new_measured_rate_must_hold_ten_seconds() {
    let mut r = Rig::uniform();
    r.play(1, "varies");
    r.pacing(1, Some(HZ_2997), Hdr::Sdr);
    r.wait(10_000);
    assert_eq!(r.requested(), None, "29.97 on 29.97");
    r.pacing(1, Some(50.0), Hdr::Sdr);
    r.wait(RATE_HOLD - NOTICE_MS - 1);
    assert!(!r.m.notice());
    r.wait(1);
    assert!(r.m.notice(), "the last 2 s of the hold");
    r.wait(NOTICE_MS);
    assert_eq!(r.requested(), Some(6));
}

const RATE_HOLD: u64 = 10_000;

#[test]
fn an_ineligible_source_and_no_source_release() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.m.set_source(
        Some(Source {
            token: 2,
            channel: "fifty".into(),
            eligible: false,
            height: Some(1080),
        }),
        r.now,
    );
    assert_eq!(
        r.requested(),
        None,
        "an ineligible source opens in the display's own mode"
    );

    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.m.set_source(None, r.now);
    r.wait(9_999);
    assert_eq!(r.requested(), Some(6));
    r.wait(1);
    assert_eq!(r.requested(), None);

    // A source back within 10 s keeps it.
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.m.set_source(None, r.now);
    r.wait(5_000);
    r.play(2, "fifty");
    r.wait(60_000);
    assert_eq!(r.requested(), Some(6));

    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.m.destroyed(r.now);
    assert_eq!(r.requested(), None);
}

#[test]
fn an_inactive_mode_is_checked_twice_and_matching_stops_after_all_modes_fail() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    let first = r.m.request().serial;
    r.wait(5_000);
    assert_eq!(
        r.m.request().serial,
        first,
        "the same request, looked at again"
    );
    assert_eq!(r.requested(), Some(6));
    r.wait(5_000);
    assert_eq!(r.requested(), None, "released");
    r.wait(NOTICE_MS);
    assert_eq!(r.requested(), Some(16), "try the remaining 1080p50 mode");
    r.wait(2 * matcher::STEP_MS);
    assert_eq!(r.requested(), None, "both 50 Hz modes failed");
    assert_eq!(r.m.phase(), Phase::Failed);
    let exhausted = r.m.request().serial;
    r.play(2, "fifty-two");
    r.pacing(2, Some(50.0), Hdr::Sdr);
    r.wait(60_000);
    assert_eq!(
        r.m.request().serial,
        exhausted,
        "skip both on the next channel"
    );

    r.display.identity = Some("SYN:0005:2024".into());
    r.m.set_display(Some(r.display.clone()), r.now);
    r.wait(NOTICE_MS);
    assert_eq!(r.requested(), Some(6), "try the new display's mode");
}

#[test]
fn a_rejected_request_fails_at_once() {
    let mut display = uniform();
    display.modes.retain(|mode| mode.id != 16);
    let mut r = Rig::on(display);
    r.switch_to_50(1);
    let serial = r.m.request().serial;
    r.m.acknowledged(serial - 1, Ack::Rejected, None, r.now);
    assert_eq!(r.requested(), Some(6), "an old request's answer is stale");
    r.m.acknowledged(serial, Ack::Pending, Some(7), r.now);
    assert_eq!(r.requested(), Some(6));
    r.m.acknowledged(serial, Ack::Rejected, None, r.now);
    assert_eq!(r.requested(), None);
    assert_eq!(r.m.phase(), Phase::Failed);
    // An applied answer confirms like the display event.
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    let serial = r.m.request().serial;
    r.m.acknowledged(serial, Ack::Applied, Some(6), r.now);
    assert_eq!(r.m.phase(), Phase::Trial);
}

#[test]
fn a_720p_output_can_still_use_1080p_for_a_missing_rate() {
    let mut display = uniform();
    display.active = mode(42, 1280, 720, 60.0);
    display.modes.push(display.active.clone());
    assert_eq!(
        switch_to(&choose(rate(25.0), Hdr::Sdr, Some(720), &display, |_| true)),
        Some((16, false))
    );
}

#[test]
fn a_large_mode_table_cannot_cause_a_series_of_blackouts() {
    let mut display = uniform();
    display.modes.push(mode(40, 3840, 2160, 100.0));
    let mut r = Rig::on(display);
    r.switch_to_50(1);
    // A reconnect while the first request is pending keeps its budget.
    r.play(3, "fifty-1");
    r.pacing(3, Some(50.0), Hdr::Sdr);
    for expected in [6, 40] {
        assert_eq!(r.requested(), Some(expected));
        let request = r.m.request().serial;
        r.m.acknowledged(request, Ack::Rejected, Some(4), r.now);
        r.wait(NOTICE_MS);
    }
    assert_eq!(r.m.phase(), Phase::Failed);
    let released = r.m.request();
    r.wait(60_000);
    assert_eq!(r.m.request(), released, "at most one alternative per tune");
    r.play(2, "generated-fifty");
    r.pacing(2, Some(50.0), Hdr::Sdr);
    r.wait(DWELL_MS);
    assert_eq!(
        r.requested(),
        Some(16),
        "skip the two failed modes on the next tune"
    );
}

#[test]
fn unanswered_alternates_do_not_walk_the_mode_table() {
    let mut display = uniform();
    display.modes.push(mode(40, 3840, 2160, 100.0));
    let mut r = Rig::on(display);
    r.switch_to_50(1);
    r.m.acknowledged(r.m.request().serial, Ack::Rejected, Some(4), r.now);
    r.wait(NOTICE_MS);
    for _ in 0..UNANSWERED_LIMIT {
        assert_eq!(r.requested(), Some(40));
        r.apply();
        r.wait(TRIAL_MS);
        assert_eq!(r.requested(), Some(4));
        r.apply();
        r.wait(DWELL_MS);
    }
    assert_eq!(r.requested(), None, "no third mode on this tune");
}

fn uneven_25p() -> Pacing {
    Pacing {
        token: 1,
        measured: Some(25.0),
        hdr: Hdr::Sdr,
        speed: 1.0,
        clean: true,
        rendered: 25.0,
        presented: Some(25.0),
        uneven_share: Some(0.99),
    }
}

fn already_at_50() -> Rig {
    let mut display = uniform();
    display.active = display.mode(6).unwrap().clone();
    let mut r = Rig::on(display);
    r.play(1, "generated");
    r.pacing(1, Some(25.0), Hdr::Sdr);
    r.wait(matcher::CHECK_AFTER_MS);
    r
}

#[test]
fn an_already_matching_mode_with_repeated_judder_gets_one_guarded_alternative() {
    let mut r = already_at_50();
    r.display.modes.push(mode(40, 1920, 1080, 100.0));
    r.m.set_display(Some(r.display.clone()), r.now);
    r.m.pacing(uneven_25p(), r.now);
    r.wait(5_000);
    assert!(!r.m.notice());
    r.m.pacing(uneven_25p(), r.now);
    assert!(r.m.notice());
    assert_eq!(r.requested(), None);
    r.wait(NOTICE_MS);
    assert_eq!(r.requested(), Some(16));
    r.apply();
    assert_eq!(r.m.prompt().unwrap().lines, 1080);
    r.answer(Answer::Keep);
    r.wait(matcher::CHECK_AFTER_MS);
    r.m.pacing(uneven_25p(), r.now);
    r.wait(5_000);
    r.m.pacing(uneven_25p(), r.now);
    assert_eq!(r.requested(), Some(6), "restore the original output");
    r.apply();
    for _ in 0..5 {
        r.wait(5_000);
        r.m.pacing(uneven_25p(), r.now);
    }
    assert!(!r.m.notice());
    assert_eq!(r.requested(), None, "never try the third mode");
}

#[test]
fn ongoing_checks_reset_on_setup_and_source_changes_and_never_downscale_uhd() {
    let mut r = already_at_50();
    r.m.pacing(uneven_25p(), r.now);
    r.display.identity = Some("SYN:0002".into());
    r.m.set_display(Some(r.display.clone()), r.now);
    r.wait(5_000);
    r.m.pacing(uneven_25p(), r.now);
    assert!(!r.m.notice(), "no evidence from the previous setup");
    r.wait(5_000);
    r.m.pacing(uneven_25p(), r.now);
    assert!(r.m.notice());

    r.play(2, "generated");
    assert!(!r.m.notice(), "cancel an obsolete notice on reconnect");
    r.m.set_source(
        Some(Source {
            token: 2,
            channel: "generated".into(),
            eligible: true,
            height: Some(2160),
        }),
        r.now,
    );
    for _ in 0..6 {
        r.wait(5_000);
        r.m.pacing(uneven_25p(), r.now);
        r.m.pacing(
            Pacing {
                token: 2,
                ..uneven_25p()
            },
            r.now,
        );
        assert!(!r.m.notice());
    }
    assert_eq!(r.requested(), None, "no eligible alternative at 4K");
}

#[test]
fn a_kept_mode_can_degrade_after_passing_and_back_restores_it() {
    let mut r = Rig::uniform();
    r.play(1, "generated");
    r.pacing(1, Some(25.0), Hdr::Sdr);
    r.wait(DWELL_MS);
    r.apply();
    r.answer(Answer::Keep);
    r.wait(matcher::CHECK_AFTER_MS);
    r.window(1, Some(25.0), Hdr::Sdr, true, 25.0, Some(25.0));
    assert_eq!(r.m.phase(), Phase::Matched);
    for _ in 0..2 {
        r.wait(5_000);
        r.m.pacing(uneven_25p(), r.now);
    }
    assert!(r.m.notice());
    r.wait(NOTICE_MS);
    assert_eq!(r.requested(), Some(16), "no intermediate switch");
    assert!(!r.m.memory().accepted(key(50.0)));
    r.apply();
    assert!(r.m.back(r.now));
    assert_eq!(r.requested(), Some(6));
    r.apply();
    for _ in 0..4 {
        r.wait(5_000);
        r.m.pacing(uneven_25p(), r.now);
    }
    assert_eq!(r.requested(), Some(6));
    assert!(!r.m.notice());
}

#[test]
fn ongoing_checks_need_fresh_full_screen_evidence_until_the_notice_ends() {
    let mut r = already_at_50();
    let bad = uneven_25p();
    r.m.pacing(bad, r.now);
    r.wait(30_000);
    r.m.pacing(bad, r.now);
    r.m.pacing(bad, r.now);
    assert!(!r.m.notice(), "stale or duplicate evidence");
    for gap in [
        Pacing {
            presented: Some(18.0),
            ..bad
        },
        Pacing {
            measured: None,
            ..bad
        },
        Pacing {
            clean: false,
            ..bad
        },
        Pacing {
            uneven_share: None,
            ..bad
        },
        Pacing { speed: 1.5, ..bad },
        Pacing {
            uneven_share: Some(0.01),
            ..bad
        },
    ] {
        r.wait(2_500);
        r.m.pacing(gap, r.now);
        r.wait(2_500);
        r.m.pacing(bad, r.now);
        assert!(!r.m.notice(), "{gap:?}");
    }
    r.scene(Scene {
        focused_overlay: true,
        ..FULL
    });
    r.wait(5_000);
    r.m.pacing(bad, r.now);
    r.scene(FULL);
    r.wait(5_000);
    r.m.pacing(bad, r.now);
    assert!(!r.m.notice());
    r.wait(5_000);
    r.m.pacing(bad, r.now);
    assert!(r.m.notice());
    r.m.pacing(
        Pacing {
            uneven_share: Some(0.01),
            ..bad
        },
        r.now,
    );
    assert!(!r.m.notice(), "recovered before the switch");
    for _ in 0..2 {
        r.wait(5_000);
        r.m.pacing(bad, r.now);
    }
    assert!(r.m.back(r.now));
    for _ in 0..3 {
        r.wait(5_000);
        r.m.pacing(bad, r.now);
    }
    assert!(!r.m.notice());
    assert_eq!(r.requested(), None);
}

#[test]
fn full_throughput_can_hide_uneven_holds_on_a_reported_50_hz_mode() {
    let mut r = Rig::uniform();
    r.play(1, "generated-twenty-five");
    r.pacing(1, Some(25.0), Hdr::Sdr);
    r.wait(DWELL_MS);
    r.apply();
    r.answer(Answer::Keep);
    r.wait(matcher::CHECK_AFTER_MS);
    let uneven = uneven_25p();
    r.m.pacing(uneven, r.now);
    r.m.pacing(
        Pacing {
            clean: false,
            ..uneven
        },
        r.now,
    );
    r.wait(5_000);
    r.m.pacing(uneven, r.now);
    assert_eq!(r.requested(), Some(6), "buffering interrupts the evidence");
    r.wait(5_000);
    r.m.pacing(uneven, r.now);
    assert_eq!(r.requested(), Some(4));
    assert!(!r.m.memory().accepted(key(50.0)));
    r.apply();
    r.wait(NOTICE_MS);
    assert_eq!(r.requested(), Some(16));
    r.apply();
    r.answer(Answer::Keep);
    r.wait(matcher::CHECK_AFTER_MS);
    r.m.pacing(
        Pacing {
            uneven_share: Some(0.01),
            ..uneven
        },
        r.now,
    );
    assert_eq!(r.m.phase(), Phase::Matched);
}

#[test]
fn a_changed_stream_rate_cannot_fail_the_old_self_check() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.wait(matcher::CHECK_AFTER_MS);
    for _ in 0..2 {
        r.window(1, Some(25.0), Hdr::Sdr, true, 25.0, Some(25.0));
        r.wait(5_000);
    }
    assert_eq!(r.requested(), Some(6));
    assert!(r.m.memory().accepted(key(50.0)));
}

#[test]
fn a_failed_4k50_mode_can_fall_back_to_1080p50() {
    for (fps, failure) in [
        (25.0, Failure::Rejected),
        (25.0, Failure::NotActive),
        (50.0, Failure::SelfCheck),
    ] {
        let mut display = uniform();
        display.active = display.mode(7).unwrap().clone();
        let mut r = Rig::on(display);
        r.play(1, "generated-sports");
        r.pacing(1, Some(fps), Hdr::Sdr);
        r.wait(DWELL_MS);
        assert_eq!(r.requested(), Some(6), "try 4K50 first");

        let failed_serial = r.m.request().serial;
        match failure {
            Failure::Rejected => {
                r.m.acknowledged(failed_serial, Ack::Rejected, Some(7), r.now);
            }
            Failure::NotActive => r.wait(2 * matcher::STEP_MS),
            Failure::SelfCheck => {
                r.apply();
                r.answer(Answer::Keep);
                r.wait(matcher::CHECK_AFTER_MS);
                r.window(1, Some(fps), Hdr::Sdr, true, fps, Some(25.0));
                r.wait(1_000);
                r.window(1, Some(fps), Hdr::Sdr, true, fps, Some(25.0));
                assert_eq!(r.requested(), Some(7), "restore the original mode");
                r.apply();
            }
        }
        assert!(
            r.m.notice(),
            "give notice for the fallback after {failure:?}"
        );
        r.wait(NOTICE_MS);
        assert_eq!(r.requested(), Some(16), "1080p50 after {failure:?}");
        r.m.acknowledged(failed_serial, Ack::Applied, Some(6), r.now);
        assert_eq!(
            r.m.prompt(),
            None,
            "ignore the old request's acknowledgment"
        );
        r.apply();
        let prompt = r.m.prompt().expect("confirm the fallback independently");
        assert_eq!((prompt.lines, prompt.hz), (1080, 50.0));
        r.answer(Answer::Keep);
        r.wait(matcher::CHECK_AFTER_MS);
        r.window(1, Some(fps), Hdr::Sdr, true, fps, Some(fps));
        r.play(2, "generated-sports-two");
        r.pacing(2, Some(fps), Hdr::Sdr);
        r.wait(DWELL_MS);
        assert_eq!(r.requested(), Some(16), "keep it across a same-rate zap");
        assert_eq!(r.m.phase(), Phase::Matched);

        let mut display = r.display.clone();
        display.active = display.mode(7).unwrap().clone();
        let mut restarted = Rig::on(display);
        r.play(4, "generated-sixty");
        r.pacing(4, Some(60.0), Hdr::Sdr);
        r.wait(DWELL_MS);
        assert_eq!(
            r.requested(),
            Some(8),
            "use the original size for a new target"
        );
        restarted.m.restore(r.m.memory().clone());
        restarted.play(3, "generated-sports-three");
        restarted.pacing(3, Some(fps), Hdr::Sdr);
        restarted.wait(DWELL_MS);
        assert_eq!(
            restarted.requested(),
            Some(16),
            "reuse the kept exact match after restarting",
        );
        restarted.apply();
        assert_eq!(restarted.m.prompt(), None);
        restarted.m.set_source(
            Some(Source {
                token: 4,
                channel: "generated-uhd".into(),
                eligible: true,
                height: Some(2160),
            }),
            restarted.now,
        );
        assert_eq!(
            restarted.requested(),
            None,
            "release the HD override for UHD"
        );
        restarted.apply();
        restarted.play(4, "generated-uhd");
        restarted.pacing(4, Some(fps), Hdr::Sdr);
        restarted.wait(DWELL_MS);
        assert_eq!(
            restarted.requested(),
            Some(6),
            "match at 4K even if the rendition temporarily drops to HD"
        );
    }
}

#[test]
fn a_revert_that_misses_clears_the_request() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Revert);
    assert_eq!(r.requested(), Some(4));
    r.wait(5_000);
    assert_eq!(r.requested(), None);
    assert_eq!(r.m.phase(), Phase::Measuring);
}

#[test]
fn stale_tokens_are_ignored() {
    let mut r = Rig::uniform();
    r.play(2, "news");
    r.pacing(1, Some(50.0), Hdr::Sdr);
    r.wait(60_000);
    assert_eq!(r.requested(), None, "the old channel's rate");
    assert_eq!(r.m.phase(), Phase::Measuring);
}

#[test]
fn each_consent_row() {
    for (preference, switches) in [
        (Preference::Never, false),
        (Preference::Seamless, true),
        (Preference::Always, true),
        (Preference::Unknown, true),
        (Preference::Unsupported, true),
    ] {
        let mut display = uniform();
        display.preference = preference;
        let mut r = Rig::on(display);
        r.play(1, "fifty");
        r.pacing(1, Some(50.0), Hdr::Sdr);
        r.wait(DWELL_MS);
        assert_eq!(r.requested().is_some(), switches, "{preference:?}");
        if !switches {
            assert_eq!(r.m.phase(), Phase::Blocked);
        }
    }
    // Never, set while a mode is held, releases it.
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.display.preference = Preference::Never;
    r.m.set_display(Some(r.display.clone()), r.now);
    assert_eq!(r.requested(), None);
}

#[test]
fn a_held_mode_lacking_the_new_streams_hdr_is_released() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.play(2, "fifty-hdr");
    r.pacing(2, Some(50.0), Hdr::Hlg);
    assert_eq!(r.requested(), Some(6), "50 Hz shows HLG");
    r.play(3, "fifty-dv");
    r.pacing(3, Some(50.0), Hdr::DolbyVision);
    assert_eq!(r.requested(), None, "released");
    // Unknown never switches.
    let mut r = Rig::uniform();
    r.play(1, "fifty");
    r.pacing(1, Some(50.0), Hdr::Unknown);
    r.wait(60_000);
    assert_eq!(r.requested(), None);
}

#[test]
fn the_self_check() {
    // Passed: presented at the rate.
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.wait(9_000);
    r.window(1, Some(50.0), Hdr::Sdr, true, 30.0, Some(30.0));
    assert_eq!(r.m.phase(), Phase::Confirming, "too early: not counted");
    r.wait(1_000);
    r.window(1, Some(50.0), Hdr::Sdr, false, 30.0, Some(30.0));
    assert_eq!(r.m.phase(), Phase::Confirming, "not clean: waits");
    r.window(1, Some(50.0), Hdr::Sdr, true, 49.9, Some(49.8));
    assert_eq!(r.m.phase(), Phase::Matched);
    assert_eq!(r.requested(), Some(6));

    // Failed: reverted and another compatible mode gets a trial.
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.wait(10_000);
    r.window(1, Some(50.0), Hdr::Sdr, true, 50.0, Some(25.0));
    assert_eq!(r.requested(), Some(6), "one short window is a dip");
    r.wait(5_000);
    r.window(1, Some(50.0), Hdr::Sdr, true, 50.0, Some(25.0));
    assert_eq!(r.requested(), Some(4), "two in a row are a loss");
    r.apply();
    r.wait(NOTICE_MS);
    assert_eq!(r.requested(), Some(16), "try 1080p50 after rolling back");

    // With no new sample since rollback the failed mode's short
    // window must not excuse the same deficit on the alternate.
    r.apply();
    r.answer(Answer::Keep);
    r.wait(matcher::CHECK_AFTER_MS);
    for _ in 0..2 {
        r.window(1, Some(50.0), Hdr::Sdr, true, 50.0, Some(25.0));
        r.wait(1_000);
    }
    assert_eq!(r.requested(), Some(4), "roll back the alternate too");
    r.apply();
    r.wait(DWELL_MS);
    assert_eq!(r.m.phase(), Phase::Failed);

    // Inconclusive: the codec under-reported before the switch already.
    let mut r = Rig::uniform();
    r.play(1, "fifty");
    r.window(1, Some(50.0), Hdr::Sdr, true, 29.97, Some(20.0));
    r.wait(DWELL_MS);
    r.apply();
    r.answer(Answer::Keep);
    r.wait(10_000);
    // At half throughput every callback can be two pictures apart.
    // Interval evidence cannot override the pre-existing deficit.
    r.m.pacing(
        Pacing {
            token: 1,
            measured: Some(50.0),
            hdr: Hdr::Sdr,
            speed: 1.0,
            clean: true,
            rendered: 50.0,
            presented: Some(25.0),
            uneven_share: Some(1.0),
        },
        r.now,
    );
    assert_eq!(r.requested(), Some(6), "kept");
    assert_eq!(r.m.phase(), Phase::Matched);

    // A near match expects min(stream, display).
    let mut whole = whole_only();
    whole.active = whole.modes[3].clone();
    let mut r = Rig::on(whole);
    r.play(1, "sixty");
    r.pacing(1, Some(HZ_5994), Hdr::Sdr);
    r.wait(DWELL_MS);
    assert_eq!(r.requested(), Some(5));
    r.apply();
    r.answer(Answer::Keep);
    r.wait(10_000);
    r.window(1, Some(HZ_5994), Hdr::Sdr, true, 59.94, Some(54.0));
    assert_eq!(r.m.phase(), Phase::Matched, "54 ≥ 0.9 × 59.94");
}

/// The TV reports the mode applied and keeps its output at 29.97 Hz: the
/// codec presents about 29.97 frames a second of a 59.94p stream. The
/// reported mode proves nothing; the presented count does.
#[test]
fn a_mode_reported_applied_but_not_shown_is_reverted() {
    let mut r = Rig::uniform();
    r.play(1, "sixty");
    // Before: 59.94p on 29.97 Hz, every second frame shown.
    r.window(1, Some(HZ_5994), Hdr::Sdr, true, 29.97, Some(29.97));
    r.wait(DWELL_MS);
    assert_eq!(r.requested(), Some(7));
    let serial = r.m.request().serial;
    r.m.acknowledged(serial, Ack::Applied, Some(7), r.now);
    assert_eq!(r.m.phase(), Phase::Trial, "the report says applied");
    r.answer(Answer::Keep);
    r.wait(10_000);
    r.window(1, Some(HZ_5994), Hdr::Sdr, true, 59.94, Some(29.97));
    r.wait(5_000);
    r.window(1, Some(HZ_5994), Hdr::Sdr, true, 59.94, Some(29.97));
    assert_eq!(r.requested(), Some(4), "reverted to 29.97");
    assert!(r.m.take_notes().contains(&Note::SelfCheck {
        outcome: Check::Failed,
        measured: 29.97
    }));
    r.apply();
    r.wait(NOTICE_MS);
    assert_eq!(r.requested(), Some(17), "try exact 1080p59.94 next");
}

/// Without a presented count (before Android 14) the check concludes
/// nothing: rendered frames alone never revert a mode.
#[test]
fn without_a_presented_count_the_self_check_is_inconclusive() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.wait(10_000);
    r.window(1, Some(50.0), Hdr::Sdr, true, 25.0, None);
    assert_eq!(r.requested(), Some(6), "kept");
    assert_eq!(r.m.phase(), Phase::Matched);
    assert!(r.m.take_notes().contains(&Note::SelfCheck {
        outcome: Check::Inconclusive,
        measured: 25.0
    }));
}

/// The test Chromecast's real table: 4K 23.976–30 with Dolby Vision,
/// HDR10 and HLG; 4K 50, 59.94 and 60 with HDR10 and HLG only; 1080p
/// 23.976–60 with all three; 720p 50, 59.94, 60; 4K 29.97 active. With
/// Dolby Vision on, a 4K 50 or 59.94 request is reported applied while the
/// output stays at 30 Hz: the 4K high-rate modes lack a type the active
/// mode has, so 1080p stands in for a picture of 1080 lines or fewer.
fn chromecast() -> Display {
    let full = || Some(vec![Hdr::DolbyVision, Hdr::Hdr10, Hdr::Hlg]);
    let mut modes = Vec::new();
    for (id, hz) in [(1, HZ_23976), (2, 24.0), (3, 25.0), (4, HZ_2997), (5, 30.0)] {
        modes.push(Mode {
            hdr: full(),
            ..mode(id, 3840, 2160, hz)
        });
    }
    for (id, hz) in [(6, 50.0), (7, HZ_5994), (8, 60.0)] {
        modes.push(mode(id, 3840, 2160, hz));
    }
    let rates = [HZ_23976, 24.0, 25.0, HZ_2997, 30.0, 50.0, HZ_5994, 60.0];
    for (i, hz) in rates.iter().enumerate() {
        modes.push(Mode {
            hdr: full(),
            ..mode(11 + i as u32, 1920, 1080, *hz)
        });
    }
    for (id, hz) in [(21, 50.0), (22, HZ_5994), (23, 60.0)] {
        modes.push(Mode {
            hdr: Some(vec![]),
            ..mode(id, 1280, 720, hz)
        });
    }
    Display {
        identity: Some("SYN:0004:2020".into()),
        connection: Connection::Direct,
        // As the host sends it: the active mode's HDR types are its entry's.
        active: Mode {
            hdr: None,
            ..modes[3].clone()
        },
        modes,
        preference: Preference::Seamless,
    }
}

#[test]
fn the_chromecast_keeps_dolby_vision_by_going_to_1080p() {
    let display = chromecast();
    let at = |fps: f64, height| choose(rate(fps), Hdr::Sdr, height, &display, |_| true);
    // 1080p59.94 (id 17), 1080p50 (16).
    assert_eq!(switch_to(&at(HZ_5994, Some(1080))), Some((17, false)));
    assert_eq!(switch_to(&at(50.0, Some(1080))), Some((16, false)));
    assert_eq!(switch_to(&at(25.0, Some(1080))), Some((16, false)));
    assert_eq!(switch_to(&at(60.0, Some(720))), Some((18, false)));
    assert_eq!(switch_to(&at(30.0, Some(576))), Some((18, false)));
    // A 2160-line picture, or one whose size is not known yet: no switch.
    assert_eq!(at(HZ_5994, Some(2160)), Choice::No(Why::NoMode));
    assert_eq!(at(50.0, None), Choice::No(Why::NoMode));
    // 29.97 on 29.97: nothing to do.
    assert_eq!(at(HZ_2997, Some(1080)), Choice::Stay);
    // HLG at 1080 lines: 1080p50 shows it and keeps Dolby Vision.
    assert_eq!(
        switch_to(&choose(rate(50.0), Hdr::Hlg, Some(1080), &display, |_| {
            true
        })),
        Some((16, false))
    );
    // With Dolby Vision off (the active 4K mode's types are HDR10 and HLG
    // only), 4K 59.94 qualifies again.
    let mut off = display.clone();
    off.modes[3].hdr = Some(vec![Hdr::Hdr10, Hdr::Hlg]);
    assert_eq!(
        switch_to(&choose(rate(HZ_5994), Hdr::Sdr, Some(2160), &off, |_| true)),
        Some((7, false))
    );
    // Below API 34 nothing is known of the modes' types: no parity rule.
    let mut old = display.clone();
    for mode in &mut old.modes {
        mode.hdr = None;
    }
    assert_eq!(
        switch_to(&choose(rate(HZ_5994), Hdr::Sdr, Some(2160), &old, |_| true)),
        Some((7, false))
    );
}

/// The 1080p fallback in the matcher: the picture's size arrives after the
/// open, and the request waits for it.
#[test]
fn the_matcher_waits_for_the_pictures_size_on_the_chromecast() {
    let mut r = Rig::on(chromecast());
    r.m.set_source(
        Some(Source {
            token: 1,
            channel: "sixty".into(),
            eligible: true,
            height: None,
        }),
        0,
    );
    r.pacing(1, Some(HZ_5994), Hdr::Sdr);
    r.wait(30_000);
    assert_eq!(
        r.requested(),
        None,
        "no size yet: 4K has no mode that keeps Dolby Vision"
    );
    r.m.set_source(
        Some(Source {
            token: 1,
            channel: "sixty".into(),
            eligible: true,
            height: Some(1080),
        }),
        r.now,
    );
    assert!(r.m.notice(), "the dwell is long past");
    r.wait(NOTICE_MS);
    assert_eq!(r.requested(), Some(17));
}

#[test]
fn back_in_the_app_the_kept_target_is_asked_for_at_once() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    // Away; a catch-up meanwhile released it.
    r.scene(Scene {
        foreground: false,
        ..FULL
    });
    r.m.set_source(None, r.now);
    r.wait(20_000);
    assert_eq!(r.requested(), None);
    r.apply();
    r.scene(FULL);
    r.play(2, "fifty");
    r.pacing(2, Some(50.0), Hdr::Sdr);
    // Not before the host's fresh report of the system's consent.
    assert_eq!(r.requested(), None, "the consent is read again first");
    r.m.set_display(Some(r.display.clone()), r.now);
    assert_eq!(r.requested(), Some(6), "no dwell, no notice");
}

#[test]
fn back_in_the_app_with_no_new_report_the_old_one_stands_after_a_moment() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.scene(Scene {
        foreground: false,
        ..FULL
    });
    r.m.set_source(None, r.now);
    r.wait(20_000);
    r.apply();
    r.scene(FULL);
    r.play(2, "fifty");
    r.pacing(2, Some(50.0), Hdr::Sdr);
    r.wait(CONSENT_MS - 1);
    assert_eq!(r.requested(), None);
    r.wait(1);
    assert_eq!(r.requested(), Some(6), "unchanged: asked for at once");
}

#[test]
fn back_in_the_app_after_the_system_said_never_nothing_is_asked_for() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.scene(Scene {
        foreground: false,
        ..FULL
    });
    r.m.set_source(None, r.now);
    r.wait(20_000);
    r.apply();
    // Back from the system's settings, where Never was chosen: the
    // focus report comes a moment after the app is in front again.
    r.scene(FULL);
    r.play(2, "fifty");
    r.pacing(2, Some(50.0), Hdr::Sdr);
    r.wait(200);
    assert_eq!(r.requested(), None, "not on the old consent");
    let mut never = r.display.clone();
    never.preference = Preference::Never;
    r.m.set_display(Some(never), r.now);
    r.wait(60_000);
    assert_eq!(r.requested(), None);
}

#[test]
fn another_display_setup_drops_remembered_modes_and_ends_a_trial() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    assert!(r.m.memory().accepted(key(50.0)));
    // The switch's own hotplug: the modes vanish and come back.
    r.switch_to_50(2);
    r.wait(10_000);
    let mut other = r.display.clone();
    other.identity = Some("SYN:other".into());
    r.display = other;
    r.m.set_display(Some(r.display.clone()), r.now);
    assert!(r.m.memory().is_empty(), "another TV");
    // During a trial, within 5 s of the request: kept.
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    let mut blip = r.display.clone();
    blip.modes.truncate(4);
    r.m.set_display(Some(blip), r.now);
    assert!(r.m.prompt().is_some(), "the switch's own hotplug");
    r.m.set_display(Some(r.display.clone()), r.now + 1);
    r.wait(HOTPLUG);
    assert!(r.m.prompt().is_some());
    // Later, another mode list ends the trial.
    let mut changed = r.display.clone();
    changed.modes.truncate(4);
    r.m.set_display(Some(changed), r.now);
    assert_eq!(r.m.prompt(), None);
    assert_eq!(r.requested(), None);
}

const HOTPLUG: u64 = 5_000;

#[test]
fn notes_name_what_happened() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    let notes = r.m.take_notes();
    assert!(notes.contains(&Note::Requested {
        mode: 6,
        width: 3840,
        height: 2160,
        hz: 50.0,
        near: false,
        trial: true
    }));
    assert!(notes.contains(&Note::Confirmed { mode: 6 }));
    assert!(r.m.take_notes().is_empty());
}

/// A window that is not clean carries no new rate: it may hold an older
/// measurement across buffering or another speed.
#[test]
fn only_clean_windows_set_the_rate() {
    let mut r = Rig::uniform();
    r.play(1, "fifty");
    r.window(1, Some(50.0), Hdr::Sdr, false, 0.0, None);
    r.wait(60_000);
    assert_eq!(r.requested(), None);
    r.pacing(1, Some(50.0), Hdr::Sdr);
    r.wait(NOTICE_MS);
    assert_eq!(r.requested(), Some(6));
}

/// A trial on one channel that goes unanswered after a zap holds back
/// that channel only.
#[test]
fn an_unanswered_trial_settles_its_own_channel_only() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.play(2, "sixty");
    r.pacing(2, Some(HZ_5994), Hdr::Sdr);
    r.wait(TRIAL_MS);
    assert_eq!(r.requested(), Some(4), "reverted");
    r.apply();
    r.wait(DWELL_MS);
    assert_eq!(r.requested(), Some(7), "the 59.94 channel is still matched");
}

/// Keep after the countdown ended is the countdown's: the mode reverts.
#[test]
fn keep_after_the_countdown_is_too_late() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    let prompt = r.m.prompt().unwrap();
    r.m.answer(prompt.serial, Answer::Keep, prompt.ends_at);
    assert!(!r.m.memory().accepted(key(50.0)));
    assert_eq!(r.requested(), Some(4));
}

/// Another sink during a switch's own hotplug window counts at once, and a
/// display that goes away takes what it remembered.
#[test]
fn another_sink_counts_at_once() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    let mut other = r.display.clone();
    other.identity = Some("SYN:other".into());
    r.m.set_display(Some(other), r.now + 1);
    assert_eq!(r.m.prompt(), None, "the trial ends");
    assert_eq!(r.requested(), None);

    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.wait(HOTPLUG);
    r.m.set_display(None, r.now);
    assert!(r.m.memory().is_empty());
    r.m.set_display(Some(uniform()), r.now);
    assert!(!r.m.memory().accepted(key(50.0)), "re-added: forgotten");
}

/// A stream whose HDR type changes while its mode is being asked for is
/// checked when the mode becomes active.
#[test]
fn the_hdr_type_is_checked_again_on_confirmation() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.pacing(1, Some(50.0), Hdr::DolbyVision);
    assert_eq!(r.requested(), Some(6), "still asked for");
    r.apply();
    assert_eq!(r.requested(), None, "released: 50 Hz lacks Dolby Vision");
}

/// A stored file is used only for the same mode list: new HDMI settings
/// between launches start with trials again.
#[test]
fn stored_modes_need_the_same_mode_list() {
    let mut memory = stored_for(&uniform());
    memory.accept(key(50.0));
    let mut m = Matcher::new();
    m.restore(memory.clone());
    let mut fewer = uniform();
    fewer.modes.truncate(10);
    m.set_display(Some(fewer), 0);
    assert!(!m.memory().accepted(key(50.0)));
    let mut m = Matcher::new();
    m.restore(memory);
    m.set_display(Some(uniform()), 0);
    assert!(m.memory().accepted(key(50.0)));
}

/// A reconnect of the same channel after an unanswered trial asks again
/// after a fresh dwell, as a trial again.
#[test]
fn a_reconnect_after_an_unanswered_trial_asks_again_after_a_fresh_dwell() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.wait(TRIAL_MS);
    r.apply();
    assert_eq!(r.requested(), None);
    // The same channel reopens under another token.
    r.play(2, "fifty-1");
    r.pacing(2, Some(50.0), Hdr::Sdr);
    r.wait(DWELL_MS - 1);
    assert_eq!(r.requested(), None, "not before a fresh dwell");
    r.wait(1);
    assert_eq!(r.requested(), Some(6));
    r.apply();
    assert!(r.m.prompt().is_some(), "a trial again");
}

/// Back in the app with the dwell almost done: the consent wait holds the
/// session's deadlines back instead of leaving one in the past.
#[test]
fn the_consent_wait_leaves_no_deadline_in_the_past() {
    let mut r = Rig::uniform();
    r.play(1, "fifty");
    r.pacing(1, Some(50.0), Hdr::Sdr);
    r.wait(DWELL_MS - NOTICE_MS - 100);
    assert!(!r.m.notice());
    r.scene(Scene {
        foreground: false,
        ..FULL
    });
    r.wait(30_000);
    r.scene(FULL);
    // `wait` fails on a deadline in the past or one a tick leaves as it was.
    r.wait(CONSENT_MS + DWELL_MS);
    assert_eq!(r.requested(), Some(6));
}

/// Back in the app while the window's kept vote is coming back: the mode
/// held is not asked for again, so Back cannot revert it to itself.
#[test]
fn the_held_mode_is_not_asked_for_again_on_return() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.wait(BACK_MS);
    let serial = r.m.request().serial;
    r.scene(Scene {
        foreground: false,
        ..FULL
    });
    // Home: the system shows its own mode.
    r.display.active = r.display.mode(4).unwrap().clone();
    r.m.set_display(Some(r.display.clone()), r.now);
    r.wait(20_000);
    r.scene(FULL);
    r.m.set_display(Some(r.display.clone()), r.now);
    r.wait(CONSENT_MS + DWELL_MS);
    assert_eq!(r.m.request().serial, serial, "no new request");
    assert_eq!(r.requested(), Some(6));
    // The vote comes back by itself.
    r.display.active = r.display.mode(6).unwrap().clone();
    r.m.set_display(Some(r.display.clone()), r.now);
    assert!(!r.m.back(r.now), "Back has nothing to revert");
    assert_eq!(r.requested(), Some(6));
}

/// A kept mode that does not come back after a return: the host says it
/// is pending again; it is looked for, once more, then failed and
/// released, with no new trial.
#[test]
fn a_kept_mode_that_does_not_come_back_is_recovered_or_released() {
    for comes_back in [true, false] {
        let mut r = Rig::uniform();
        r.switch_to_50(1);
        r.apply();
        r.answer(Answer::Keep);
        r.wait(BACK_MS);
        let serial = r.m.request().serial;
        // After the return's settling, the host: still not shown.
        r.display.active = r.display.mode(4).unwrap().clone();
        r.m.set_display(Some(r.display.clone()), r.now);
        r.m.acknowledged(serial, Ack::Pending, Some(4), r.now);
        assert_eq!(r.m.phase(), Phase::Requesting, "looked for again");
        if comes_back {
            r.wait(3_000);
            r.display.active = r.display.mode(6).unwrap().clone();
            r.m.set_display(Some(r.display.clone()), r.now);
            assert_eq!(r.requested(), Some(6));
            assert_eq!(r.m.prompt(), None, "no new trial");
        } else {
            r.wait(2 * matcher::STEP_MS);
            assert_eq!(r.requested(), None, "failed and released");
        }
    }
}

/// The system turned Never and Patina asked on the old consent: the host
/// holds the request back (`pending`), the report of Never releases it,
/// and the rate is not failed: Always again asks again.
#[test]
fn a_request_held_back_for_never_fails_nothing() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    let serial = r.m.request().serial;
    r.m.acknowledged(serial, Ack::Pending, Some(4), r.now);
    let mut never = r.display.clone();
    never.preference = Preference::Never;
    r.m.set_display(Some(never), r.now);
    assert_eq!(r.requested(), None, "released");
    r.wait(60_000);
    let mut always = r.display.clone();
    always.preference = Preference::Always;
    r.m.set_display(Some(always), r.now);
    r.wait(DWELL_MS);
    assert_eq!(r.requested(), Some(6), "asked again, not failed");
}

/// The host's `pending` for a kept mode can come before the display
/// facts: the mode is not confirmed again from the older facts.
#[test]
fn a_pending_report_before_the_facts_starts_the_recovery() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.wait(BACK_MS);
    let serial = r.m.request().serial;
    // The facts still say 50 Hz; the host says 29.97.
    r.m.acknowledged(serial, Ack::Pending, Some(4), r.now);
    assert_eq!(
        r.m.phase(),
        Phase::Requesting,
        "not confirmed from old facts"
    );
    r.wait(2 * matcher::STEP_MS);
    assert_eq!(r.requested(), None, "failed and released");
}

/// After a switch's own hotplug settles, a held mode whose id the new
/// table does not list is released, even with the same capabilities.
#[test]
fn a_held_id_gone_when_the_hotplug_settles_is_released() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    // Within the hotplug window: the table comes back with new ids.
    for mode in &mut r.display.modes {
        mode.id += 100;
    }
    r.display.active = r.display.mode(106).unwrap().clone();
    r.m.set_display(Some(r.display.clone()), r.now);
    assert_eq!(r.requested(), Some(6), "not yet: the hotplug settles");
    r.wait(matcher::HOTPLUG_MS);
    assert_eq!(r.requested(), None, "released");
}

/// A trial whose mode the TV stops showing closes its prompt: Keep cannot
/// keep a mode not shown, and it is asked about again once it is back.
#[test]
fn a_trial_whose_mode_is_lost_asks_again_once_it_is_back() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    let serial = r.m.request().serial;
    assert!(r.m.prompt().is_some());
    r.wait(6_000);
    r.m.acknowledged(serial, Ack::Pending, Some(8), r.now);
    assert_eq!(r.m.prompt(), None, "no prompt for a mode not shown");
    r.m.answer(serial, Answer::Keep, r.now);
    assert!(!r.m.memory().accepted(key(50.0)));
    r.display.active = r.display.mode(6).unwrap().clone();
    r.m.set_display(Some(r.display.clone()), r.now);
    assert!(r.m.prompt().is_some(), "asked again");
}

/// A kept mode recovered after a blip keeps its old Back window: Back to
/// leave full screen is not taken for a revert.
#[test]
fn a_recovered_mode_opens_no_new_back_window() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.wait(BACK_MS + 1);
    let serial = r.m.request().serial;
    // The host names a mode the facts do not list yet.
    r.m.acknowledged(serial, Ack::Pending, Some(999), r.now);
    assert_eq!(
        r.m.phase(),
        Phase::Requesting,
        "not confirmed from old facts"
    );
    r.wait(1_000);
    r.display.active = r.display.mode(6).unwrap().clone();
    r.m.set_display(Some(r.display.clone()), r.now);
    assert!(!r.m.back(r.now), "Back is not a revert");
    assert!(r.m.memory().accepted(key(50.0)));
}

/// Away from the app, a step under way waits: the window shows the
/// system's mode, and its request applies again only on the return.
#[test]
fn a_recovery_step_waits_while_away() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.wait(BACK_MS);
    let serial = r.m.request().serial;
    r.m.acknowledged(serial, Ack::Pending, Some(4), r.now);
    r.wait(matcher::STEP_MS);
    r.scene(Scene {
        foreground: false,
        ..FULL
    });
    r.wait(60_000);
    assert_eq!(r.requested(), Some(6), "not failed while away");
    r.scene(FULL);
    r.wait(2_000);
    r.display.active = r.display.mode(6).unwrap().clone();
    r.m.set_display(Some(r.display.clone()), r.now);
    assert_eq!(r.requested(), Some(6));
    assert_eq!(r.m.phase(), Phase::Confirming, "back, and checked again");
    assert_eq!(r.m.prompt(), None, "kept: no trial");
}

/// A request whose id a reconnect replaced is released, not failed: the
/// rate is asked for again under the new id.
#[test]
fn a_request_whose_id_was_replaced_is_asked_for_again() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    for mode in &mut r.display.modes {
        mode.id += 100;
    }
    r.display.active = r.display.mode(104).unwrap().clone();
    r.m.set_display(Some(r.display.clone()), r.now);
    r.wait(matcher::HOTPLUG_MS);
    r.wait(DWELL_MS);
    assert_eq!(r.requested(), Some(106), "50 Hz under its new id");
}

/// A revert goes back to the mode held before only while the display
/// still shows the stream in it.
#[test]
fn a_revert_does_not_return_to_a_mode_that_no_longer_shows_the_stream() {
    let mut r = Rig::uniform();
    r.play(1, "fifty-hdr");
    r.pacing(1, Some(50.0), Hdr::Hdr10);
    r.wait(DWELL_MS);
    r.apply();
    r.answer(Answer::Keep);
    // Another HDR10 channel at 59.94: a trial over the held 50 Hz.
    r.play(2, "sixty-hdr");
    r.pacing(2, Some(HZ_5994), Hdr::Hdr10);
    r.wait(DWELL_MS);
    assert_eq!(r.requested(), Some(7));
    r.apply();
    // Meanwhile the 50 Hz mode lost HDR10 (same ids, the hotplug window).
    for mode in &mut r.display.modes {
        if mode.id == 6 {
            mode.hdr = Some(vec![Hdr::Hlg]);
        }
    }
    r.m.set_display(Some(r.display.clone()), r.now);
    // Revert: not back to 50 Hz, which cannot show HDR10 now.
    r.answer(Answer::Revert);
    assert_ne!(r.requested(), Some(6));
}

/// The table changes the held mode's HDR types: it is checked again, and
/// released when it no longer shows the stream.
#[test]
fn a_held_mode_that_loses_the_streams_hdr_type_is_released() {
    let mut r = Rig::uniform();
    r.play(1, "fifty-hdr");
    r.pacing(1, Some(50.0), Hdr::Hdr10);
    r.wait(DWELL_MS);
    assert_eq!(r.requested(), Some(6));
    r.apply();
    r.answer(Answer::Keep);
    r.wait(matcher::HOTPLUG_MS + 1);
    for mode in &mut r.display.modes {
        if mode.id == 6 {
            mode.hdr = Some(vec![Hdr::Hlg]);
        }
    }
    r.display.active = r.display.mode(6).unwrap().clone();
    r.m.set_display(Some(r.display.clone()), r.now);
    assert_eq!(r.requested(), None, "released");
}

/// Back within 10 s of the switch reverts it, Keep or not.
#[test]
fn back_after_keep_still_reverts_within_ten_seconds() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    assert!(r.m.back(r.now + 1));
    assert_eq!(r.requested(), Some(4));
}

/// A gap between short windows starts the count again.
#[test]
fn a_gap_breaks_a_run_of_short_windows() {
    let mut r = Rig::uniform();
    r.switch_to_50(1);
    r.apply();
    r.answer(Answer::Keep);
    r.wait(10_000);
    r.window(1, Some(50.0), Hdr::Sdr, true, 50.0, Some(25.0));
    r.wait(5_000);
    r.window(1, Some(50.0), Hdr::Sdr, false, 0.0, None);
    r.wait(5_000);
    r.window(1, Some(50.0), Hdr::Sdr, true, 50.0, Some(25.0));
    assert_eq!(r.requested(), Some(6), "not two in a row");
}

/// The notice is stretched for a screen reader's user.
#[test]
fn a_longer_notice_delays_the_request() {
    let mut r = Rig::uniform();
    r.m.set_notice_ms(10_000);
    r.play(1, "fifty");
    r.pacing(1, Some(50.0), Hdr::Sdr);
    r.wait(DWELL_MS);
    assert!(r.m.notice());
    assert_eq!(r.requested(), None);
    r.wait(8_000);
    assert_eq!(r.requested(), Some(6));
}
