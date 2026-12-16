//! Viewer-visible outcome of one Sports tune lifecycle through the real
//! callers of `LiveTuneEpoch::release_stage`: a game connects, a second game
//! supersedes it while the first is still connecting, and Back cancels.
//! The channel that was playing returns exactly once, and neither stale
//! preparation publishes a stream. The stage's viewing reservation is not
//! observable from tests, so which caller released or restored it is not
//! checked here; other layers (session currency, the pending main request)
//! would hide a wrong caller. Channels and games are generated.

use std::{sync::atomic::Ordering, time::Duration};

use serde_json::json;

use super::*;
use crate::{AppHeadlessExt, cov_data_player::send, recorded::Recorded};

/// Every source the main player receives, in order, with its native token.
fn record_main_sources(app: &mut Headless) -> Recorded<Vec<(String, Option<u64>)>> {
    let player = crate::vod_library::player(app);
    let sources = Recorded::<Vec<(String, Option<u64>)>>::default();
    let observed = sources.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let nsh_core::MountItem::ComponentProps { id, props } = item
                && *id == player
            {
                for (name, value) in props {
                    if name.as_ref() == "source"
                        && let Some(value) = value
                    {
                        let source = crate::support::upstream_source(value);
                        if let Some(url) = source["url"].as_str() {
                            let token = source["token"].as_u64();
                            observed.record(|all| all.push((url.to_owned(), token)));
                        }
                    }
                }
            }
        }
    });
    sources
}

fn count(sources: &[(String, Option<u64>)], url: &str) -> usize {
    sources.iter().filter(|(seen, _)| seen == url).count()
}

#[test]
fn a_superseded_game_and_a_canceled_game_restore_the_prior_channel_once() {
    let Some(home) = sports_home!() else { return };
    lifecycle(home, false);
}

/// The first game's preparation returns only after Back, while the parked
/// channel is being restored: its stale stage must not restore it again.
#[test]
fn a_superseded_game_returning_after_cancel_restores_nothing_more() {
    let Some(home) = sports_home!() else { return };
    lifecycle(home, true);
}

fn lifecycle(home: crate::isolated::Home, stale_after_back: bool) {
    let server = streams();
    let (a, b, c) = (
        server.url("/a.m3u8"),
        server.url("/b.m3u8"),
        server.url("/c.m3u8"),
    );
    let mut fixture = launch(&server, home, true, &[]);
    let app: &mut Headless = &mut fixture.app;
    let sources = record_main_sources(app);

    // 1. An ordinary channel owns the main surface.
    step(app.press("id:guide-row >> label:Local A"));
    step(app.run_for(DELAY));
    let seen = sources.wait(app, "Local A published", WAIT, |s| {
        s.last()
            .is_some_and(|(url, token)| *url == a && token.is_some())
    });
    let prior = seen.last().unwrap().1.unwrap();
    send(app, "state", json!({"state": "ready", "token": prior}));
    let before = seen.len();
    let requests = iptv_app::main_tune_requests();

    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);

    // 2. Northport – Lake City reserves the main surface and connects.
    let first = iptv_app::hold_source_preparation();
    let first_done =
        iptv_app::watch_playback_continuation(0, iptv_app::PlaybackContinuation::LivePreparation);
    select(app);
    step(app.wait_outside("Local B is connecting", WAIT, || {
        first.wait_entered(Duration::ZERO)
    }));

    // 3. Red Valley – Summit supersedes it before Local B finishes
    // connecting. The supersession parks Local A instead of restoring it,
    // and Local C waits for the capacity Local B's preparation still holds.
    // In the late variant Local C never prepares: arming a gate would hold
    // the restore of Local A instead.
    let second = (!stale_after_back).then(iptv_app::hold_source_preparation);
    let second_done = (!stale_after_back).then(|| {
        iptv_app::watch_playback_continuation(0, iptv_app::PlaybackContinuation::LivePreparation)
    });
    step(app.press("id:sports-timeline >> role:cell[/^Red Valley – Summit/] >> nth=0"));
    wait_text(app, "sports-focused-event", OTHER_GAME);
    step(app.run_for(DELAY));

    // 4. Local B's preparation returns stale while Local C is pending. Its
    // stage was released on supersession, so it restores nothing.
    let mut first = Some(first);
    if !stale_after_back {
        drop(first.take());
        step(
            app.wait_outside("Local B's preparation returned", WAIT, || {
                first_done.load(Ordering::Acquire)
            }),
        );
        let second = second.as_ref().unwrap();
        step(app.wait_outside("Local C is connecting", WAIT, || {
            second.wait_entered(Duration::ZERO)
        }));
    }

    // 5. Back abandons Red Valley – Summit. Its stage is released and the
    // parked Local A returns. Stale preparations then return without
    // publishing or restoring Local A a second time.
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    if stale_after_back {
        drop(first.take());
        step(
            app.wait_outside("Local B's preparation returned", WAIT, || {
                first_done.load(Ordering::Acquire)
            }),
        );
    } else {
        drop(second);
        let second_done = second_done.unwrap();
        step(
            app.wait_outside("Local C's preparation returned", WAIT, || {
                second_done.load(Ordering::Acquire)
            }),
        );
    }
    let restored = sources.wait(app, "Local A restored", WAIT, |s| {
        s[before..]
            .iter()
            .any(|(url, token)| *url == a && token.is_some_and(|t| t != prior))
    });
    let token = restored[before..]
        .iter()
        .find_map(|(url, token)| (*url == a).then_some(*token).flatten())
        .unwrap();
    send(app, "state", json!({"state": "ready", "token": token}));
    app.assert_quiet(Duration::from_millis(200));
    sources.never("only Local A returns, and only once", |s| {
        s[before..].iter().any(|(url, _)| *url != a) || count(&s[before..], &a) != 1
    });
    assert_eq!(iptv_app::main_tune_requests(), requests);

    // 6. Control: the same game still publishes when nothing supersedes it,
    // so the checks above would have seen a stale publication.
    open_rail_item(app, "Sports hub");
    step(app.press("id:sports-timeline >> role:cell[/^Red Valley – Summit/] >> nth=0"));
    wait_text(app, "sports-focused-event", OTHER_GAME);
    step(app.run_for(DELAY));
    let published = sources.wait(app, "Local C published", WAIT, |s| count(s, &c) == 1);
    assert_eq!(count(&published[before..], &a), 1);
    assert_eq!(count(&published, &b), 0);
    assert_eq!(iptv_app::main_tune_requests(), requests + 1);
}
