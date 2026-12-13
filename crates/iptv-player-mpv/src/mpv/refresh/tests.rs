use super::*;

#[test]
fn preserves_compatible_rates_and_only_uses_advertised_exact_multiples() {
    let rates = [23.976, 24.0, 50.0, 59.94, 60.0, 100.0, 119.88, 120.0];
    for (fps, current, expected) in [
        (25.0, 59.94, Some(50.0)),
        (50.0, 60.0, Some(50.0)),
        (29.97, 60.0, Some(59.94)),
        (30.0, 59.94, Some(60.0)),
        (23.976, 120.0, Some(119.88)),
        (24.0, 60.0, Some(120.0)),
        (24.0, 120.0, None),
        (25.0, 100.0, None),
        (0.0, 60.0, None),
        (f64::NAN, 60.0, None),
        (26.0, 60.0, None),
    ] {
        assert_eq!(select(fps, current, rates), expected);
    }
    assert_eq!(select(23.976, 60.0, [24.0, 23.976]), Some(23.976));
    assert_eq!(select(25.0, 60.0, [25.0, 60.0]), None);
    assert_eq!(select(29.97, 50.0, [60.0]), None);
}

fn target(fps: f64) -> Target {
    Target {
        output: "A".into(),
        fps,
    }
}

#[test]
fn dwell_is_per_stream_rate_and_output_and_resets_on_pause() {
    let now = Instant::now();
    let mut state = Dwell::default();
    let mut tick = |s, name: &str, token, playing, fps| {
        state.update(
            now + Duration::from_secs(s),
            Some(name.into()),
            token,
            playing,
            fps,
        )
    };
    assert_eq!(tick(0, "B", 1, true, 25.0), None);
    assert_eq!(tick(6, "A", 1, true, 25.0), None);
    assert_eq!(tick(8, "A", 2, true, 25.0), None);
    assert_eq!(tick(14, "A", 2, true, 50.0), None);
    assert_eq!(tick(20, "A", 2, false, 50.0), None);
    assert_eq!(tick(25, "A", 2, true, 50.0), None);
    assert_eq!(tick(31, "A", 2, true, 50.0), None);
    assert_eq!(tick(32, "A", 2, true, 50.0), Some(Some(target(50.0))));
    assert_eq!(tick(33, "A", 2, false, 50.0), None);
    assert_eq!(tick(34, "B", 2, true, 50.0), Some(None));
    assert!(tick(41, "B", 2, true, 50.0).unwrap().is_some());
    assert_eq!(
        state.update(now + Duration::from_secs(42), None, 2, false, 0.0),
        Some(None)
    );
}

struct Fake<'a> {
    changes: &'a mut Vec<f64>,
    owned: bool,
}

impl Modes for Fake<'_> {
    type Saved = f64;
    fn applied(_: &f64) -> f64 {
        50.0
    }
    fn apply(&mut self, _: &str, fps: f64, current: &dyn Fn() -> bool) -> Option<f64> {
        assert!(current());
        self.changes.push(fps);
        Some(60.0)
    }
    fn restore(&mut self, saved: f64) -> bool {
        if self.owned {
            self.changes.push(saved);
        }
        self.owned
    }
}

#[test]
fn release_and_shutdown_restore_and_a_manual_change_suspends_switches() {
    for owned in [true, false] {
        let mut changes = Vec::new();
        let (tx, rx) = mpsc::channel();
        // A pending switch was superseded before the worker caught up.
        tx.send(Some(Change {
            target: target(30.0),
            valid: Weak::new(),
        }))
        .unwrap();
        let guard = Arc::new(());
        for fps in [Some(25.0), Some(50.0), Some(24.0), None, Some(50.0)] {
            tx.send(fps.map(|fps| Change {
                target: target(fps),
                valid: Arc::downgrade(&guard),
            }))
            .unwrap();
        }
        drop(tx);
        run(
            Fake {
                changes: &mut changes,
                owned,
            },
            rx,
        );
        if owned {
            assert_eq!(changes, [25.0, 60.0, 24.0, 60.0, 50.0, 60.0]);
        } else {
            assert_eq!(changes, [25.0, 50.0]);
        }
    }
}

#[test]
fn unsupported_playback_releases_a_previous_match_after_a_grace_period() {
    let mut state = Dwell::default();
    let now = Instant::now();
    let mut tick =
        |s, fps| state.update(now + Duration::from_secs(s), Some("A".into()), 1, true, fps);
    assert_eq!(tick(0, 25.0), None);
    assert_eq!(tick(7, 25.0), Some(Some(target(25.0))));
    assert_eq!(tick(8, 0.0), None);
    assert_eq!(tick(9, 25.0), None);
    assert_eq!(tick(14, 15.0), None);
    assert_eq!(tick(20, 15.0), None);
    assert_eq!(tick(21, 15.0), Some(None));
}

#[test]
fn hold_invalidates_a_pending_query_and_resume_requires_a_new_dwell() {
    let mut controller = Controller::default();
    let now = Instant::now();
    let request = target(25.0);
    controller.dwell.requested = Some(request.clone());
    let pending = Arc::downgrade(controller.current.insert(Arc::new(())));
    controller.set_policy(RefreshPolicy::Hold);
    assert!(pending.upgrade().is_none());
    assert_eq!(controller.dwell.requested, Some(request.clone()));
    controller.set_policy(RefreshPolicy::Match);
    assert_eq!(
        controller
            .dwell
            .update(now, Some("A".into()), 1, true, 25.0),
        None
    );
    assert_eq!(
        controller
            .dwell
            .update(now + DWELL, Some("A".into()), 1, true, 25.0),
        Some(Some(request))
    );
    controller.set_policy(RefreshPolicy::Hold);
    assert_eq!(
        controller.dwell.update(now + DWELL, None, 1, false, 0.0),
        Some(None)
    );
}

#[test]
fn controller_lifecycle_starts_worker_cancels_pending_and_stops_on_drop() {
    let mut controller = Controller::default();
    assert!(!controller.enabled());

    controller.set_policy(RefreshPolicy::Match);
    assert!(controller.enabled());

    // Pre-seed a matured candidate so sample() triggers a dispatch immediately
    // without waiting real wall-clock dwell time, using a non-matching output
    // prefix so the real backend never touches a live display server.
    let output = "test:none".to_string();
    controller.dwell.candidate = Some((
        1,
        Some(Target {
            output: output.clone(),
            fps: 50.0,
        }),
        Instant::now() - DWELL,
    ));
    controller.sample(Some(output.clone()), 1, true, 50.0);
    assert!(controller.worker.is_some());
    assert!(controller.current.is_some());

    // Pausing cancels the pending request without tearing down the worker.
    controller.sample(Some(output), 1, false, 50.0);
    assert!(controller.current.is_none());

    // Turning the policy off releases the active request and keeps shutdown bounded.
    controller.set_policy(RefreshPolicy::Off);
    assert!(!controller.enabled());
    drop(controller);
}
