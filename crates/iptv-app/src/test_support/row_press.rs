//! Controlled pointer input for rows that can be rebound during a gesture.

use super::headless::Headless;
use nsh_core::prelude::px;
use std::time::Duration;

pub(crate) const PUBLISH_AT: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Copy)]
pub(crate) enum Gesture {
    Tap,
    Hold,
    Drag,
}

pub(crate) fn check(
    mut config: nsh_engine::EngineConfig,
    selector: &str,
    gesture: Gesture,
    expected: &str,
    after_scroll: Option<&str>,
    fresh: Option<(&str, &str)>,
) {
    config.viewport = nsh_core::Size::new(px(1280.), px(720.));
    let mut app = Headless::start_controlled(config).unwrap();
    app.wait_for(selector).unwrap();
    assert!(app.screen().shows("Initial") && !app.screen().shows("Published"));
    match gesture {
        Gesture::Hold => app.long_press(selector).unwrap(),
        Gesture::Tap | Gesture::Drag => {
            let delta = if matches!(gesture, Gesture::Drag) {
                -155.
            } else {
                0.
            };
            app.drag_and_hold(selector, nsh_core::geometry::point(px(0.), px(delta)))
                .unwrap();
            // Release after publication, before long-press recognition.
            app.run_for(Duration::from_millis(200)).unwrap();
        }
    }
    assert!(app.screen().shows("Published"));
    // Observe eviction before release. Report an incorrect dispatch first,
    // since a wrongly opened modal can hide the list from accessibility.
    let scrolled = after_scroll.map(|next| {
        !app.screen().matches(selector).unwrap() && app.screen().matches(next).unwrap()
    });
    if !matches!(gesture, Gesture::Hold) {
        app.drop_held().unwrap();
    }
    // Sample on the UI lane after input. No worker or timer has to finish.
    sample(&mut app, "Not sampled", expected, selector, gesture);
    if let Some(evicted) = scrolled {
        assert!(evicted, "{selector} did not scroll to {after_scroll:?}");
    }
    if let Some((next, result)) = fresh {
        app.press(next).unwrap();
        sample(&mut app, expected, result, next, Gesture::Tap);
    }
}

fn sample(app: &mut Headless, previous: &str, expected: &str, selector: &str, gesture: Gesture) {
    assert!(app.screen().shows(previous));
    let sample = app.screen().id("text:Sample").unwrap();
    app.engine().control().dispatch_event(
        sample,
        nsh_core::EventKind::Press,
        nsh_core::EventPayload::None,
    );
    app.wait_for_gone(&format!("text:{previous}"), Duration::from_secs(2))
        .unwrap();
    assert!(
        app.screen().shows(expected),
        "{selector} {gesture:?} expected {expected}, visible {:?}",
        app.screen().texts()
    );
}
