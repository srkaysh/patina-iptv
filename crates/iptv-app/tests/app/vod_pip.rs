//! A movie in picture in picture (owner decision 17): the compact window
//! plays it, offers no channel to change, and Play starts a finished
//! movie again. Run as a desktop app, the keys as on a TV, like
//! `pip_control.rs`.
//!
//! Synthetic data only: the library of `vod_finished_back.rs`.
use crate::{
    headless::Headless,
    personalization::step,
    support::Server,
    vod_finished_back::seed_movie,
    vod_library::{SERIES_INFO, engine, observe_props, player},
};
use nsh_core::{EventKind, EventPayload, platform::Idiom};
use serde_json::json;
use std::time::Duration;

const PIP: &str = "text:Picture in picture";
const COMPACT: &str = "id:pip-video";
const MOVIE: &str = "label:/^Generated Aurora ·/";

#[test]
fn a_finished_movie_plays_again_from_the_picture_in_picture_window() {
    let Some(home) = isolated!() else { return };
    let server = Server::start(&[("/player_api.php", SERIES_INFO.into())]);
    seed_movie(&home, &server);
    let mut config = engine(Idiom::Tv);
    config.environment.os = nsh_core::platform::Os::Linux;
    let mut app = Headless::start_controlled(config).unwrap();
    let props = observe_props(&mut app);
    step(app.wait_for_within("text:Generated group", Duration::from_secs(20)));
    let surface = player(&app);
    crate::browse_fixture::open_rail_item(&mut app, "Movies");
    step(app.wait_for("id:vod-screen"));
    step(app.wait_for(MOVIE));
    step(app.press(MOVIE));
    step(app.wait_for("text:Play from beginning"));
    step(app.press("text:Play"));
    step(app.wait_for_gone("id:vod-screen", Duration::from_secs(5)));
    step(app.wait_outside(
        "the movie's source published",
        Duration::from_secs(5),
        || {
            props
                .lock()
                .unwrap()
                .get("source")
                .is_some_and(|value| !value.is_null())
        },
    ));
    let token = props.lock().unwrap()["source"]["token"].clone();
    let send = |app: &mut Headless, name: &str, data: serde_json::Value| {
        app.engine().control().dispatch_event(
            surface,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: name.into(),
                data,
            },
        );
        app.settle();
    };
    send(&mut app, "state", json!({"state": "ready"}));
    send(
        &mut app,
        "timeline",
        json!({"token": token, "seekId": 0, "ms": 25_000, "durationMs": 30_000, "seekable": true}),
    );

    // Menu over the full-screen movie, then its Picture in picture button.
    step(app.press_key("m"));
    step(app.wait_for(PIP));
    step(app.press(PIP));
    step(app.wait_for(COMPACT));
    let opens = iptv_app::player_opens(0);

    // The window has no channel to change: Play only.
    step(app.hover(COMPACT));
    step(app.wait_for("id:pip-back"));
    assert!(app.screen().matches("id:pip-play").unwrap());
    assert!(
        !app.screen().matches("id:pip-previous").unwrap()
            && !app.screen().matches("id:pip-next").unwrap(),
        "a movie has no channel to change"
    );

    // The movie ends in the window: it stays, and Play starts it again.
    send(
        &mut app,
        "timeline",
        json!({"token": token, "seekId": 0, "ms": 30_000, "durationMs": 30_000, "seekable": true}),
    );
    send(&mut app, "state", json!({"state": "ended"}));
    assert!(app.screen().matches(COMPACT).unwrap(), "the window stays");
    assert_eq!(iptv_app::player_opens(0), opens, "nothing opened yet");
    step(app.hover(COMPACT));
    step(app.wait_for("id:pip-play"));
    step(app.press("id:pip-play"));
    step(
        app.wait_outside("the movie opened again", Duration::from_secs(5), || {
            iptv_app::player_opens(0) > opens
        }),
    );
    assert_eq!(iptv_app::player_opens(0), opens + 1, "the same movie, once");
    assert!(
        app.screen().matches(COMPACT).unwrap(),
        "still in the window"
    );
}
