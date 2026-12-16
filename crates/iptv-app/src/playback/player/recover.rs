//! Recovering a stream: errors and states from the host go through the
//! core's health machine (`iptv_presentation::playback_health::Health`), whose retries run
//! here on timers. A live channel retries for as long as it stays selected
//! (fast, then slowly, then slowly behind the failure card); a retry that
//! comes due while the Android app is away waits for its return
//! ([`resume`]); a catch-up program reopens where it was.

use std::time::Duration;

use iptv_core::playback::{ErrorKind, PlayerState};
use iptv_presentation::playback::Reopen;
use iptv_presentation::playback_health::Retry;
use nsh_core::prelude::*;

use super::{Stream, begin_recovery, later, open, resume as startup, target};
use crate::Playback;

pub(super) fn fail(
    ui: nsh_core::prelude::Owner,
    surface: usize,
    session: u64,
    kind: ErrorKind,
    detail: String,
) {
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    let stream = player.stream(surface);
    if !ui.is_live() || !stream.is_current(session) {
        return;
    }
    let health = stream.health;
    log::warn!("iptv player {surface}: {kind:?} ({detail})");
    let now = crate::root::shared::now_ms(ui);
    let carded = health.with_untracked(|h| h.failure().is_some());
    let retry = player.update_health(ui, surface, |h| h.on_error(kind, detail, now));
    if !carded && let Some(f) = health.with_untracked(|h| h.failure().cloned()) {
        log::warn!(
            "iptv player {surface}: failure card ({:?}, retrying: {})",
            f.kind,
            f.retrying
        );
    }
    if let Some(r) = retry {
        schedule_retry(ui, surface, r);
    } else if surface == 0 {
        crate::playback::on_demand::flush(ui, player, crate::playback::on_demand::Flush::Close);
    }
}

fn schedule_retry(ui: nsh_core::prelude::Owner, surface: usize, retry: Retry) {
    let wait = retry.at_ms.saturating_sub(crate::root::shared::now_ms(ui));
    log::info!("iptv player {surface} retry {} in {wait} ms", retry.attempt);
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    let stream = player.stream(surface);
    watch_indicator(ui, stream, retry.session);
    later(ui, Duration::from_millis(wait), move || {
        run_retry(ui, stream, surface, retry)
    });
}

/// A retry's time came: it reopens the stream, unless the app is away
/// (then it waits for [`resume`]).
fn run_retry(ui: Owner, stream: Stream, surface: usize, retry: Retry) {
    if !ui.is_live() || !stream.is_current(retry.session) {
        return;
    }
    if super::stopped_in_background(lifecycle()) {
        log::info!(
            "iptv player {surface}: retry {} waits for the app",
            retry.attempt
        );
        stream.parked.set(Some(retry));
        return;
    }
    let now = crate::root::shared::now_ms(ui);
    let mut due = false;
    stream.health.update(|h| due = h.due(retry, now));
    if due {
        if super::airing::attempt(ui, stream, retry.session).is_some() {
            // A generic channel reconnect has no authority to replace an
            // expired or changed game. The failure card retries the airing.
            fail(
                ui,
                surface,
                retry.session,
                ErrorKind::Unavailable,
                crate::kit::i18n::tr("Channel unavailable").into(),
            );
            return;
        }
        if surface == 0 && crate::root::player::main_choice_staged(ui) {
            return;
        }
        if surface == 0 {
            resume_position(ui);
        }
        // Recovery never reuses this surface's own input: marking recovery
        // retires a sole-viewer input without dropping replacement admission,
        // while a shared input still held by a recording or another surface
        // stays alive and is re-attached.
        begin_recovery(surface);
        open(ui, surface, retry.session, Default::default(), None);
    }
}

/// The app came back: retries that came due while it was away run now.
pub(super) fn resume(ui: nsh_core::prelude::Owner, surface: usize) {
    let stream = crate::root::player::player(ui).stream(surface);
    if let Some(retry) = stream.parked.get_untracked() {
        stream.parked.set(None);
        run_retry(ui, stream, surface, retry);
    }
}

/// A catch-up program that played reopens where it was, not where it
/// was last opened.
pub(super) fn resume_position(owner: Owner) {
    let Playback::CatchUp {
        start,
        offset,
        window,
    } = crate::root::player::playback_untracked(owner)
    else {
        return;
    };
    let played = crate::root::player::player(owner)
        .main()
        .position_ms
        .get_untracked()
        / 1000;
    if played > 0 {
        let offset = offset.saturating_add(i32::try_from(played).unwrap_or(i32::MAX));
        crate::root::player::command(
            owner,
            crate::root::player::PlayerCommand::SetPlayback(Playback::CatchUp {
                start,
                offset,
                window,
            }),
        );
    }
}

/// Shows the waiting indicator once a quiet reconnect has taken long
/// enough (`Health::indicator`).
fn watch_indicator(ui: Owner, stream: Stream, session: u64) {
    let health = stream.health;
    let Some(at) = health.with_untracked(|h| h.indicator_due()) else {
        return;
    };
    let wait = at.saturating_sub(crate::root::shared::now_ms(ui));
    later(ui, Duration::from_millis(wait), move || {
        if ui.is_live()
            && stream.is_current(session)
            && health.with_untracked(|h| h.indicator_due()) == Some(at)
        {
            // Nothing changed but the time: the overlays read it again.
            health.update(|_| {});
        }
    });
}

/// Arms one stall check at the current deadline (each wait gets its own; a
/// check whose deadline moved does nothing).
pub(super) fn watch_stall(ui: nsh_core::prelude::Owner, surface: usize) {
    // `nsh-platform-tui` native components cannot emit player state or
    // `firstRender` events back to the app, so arming stall recovery there
    // would tear down and reopen live playback on every deadline. As a
    // consequence, health stays in `Loading` and a dead subprocess is not
    // auto-recovered while in TUI mode.
    if crate::host::is_tui_mode() {
        return;
    }
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    let stream = player.stream(surface);
    let health = stream.health;
    let session = health.with_untracked(|h| h.session());
    let Some(at) = health.with_untracked(|h| h.stall_deadline()) else {
        return;
    };
    let wait = at.saturating_sub(crate::root::shared::now_ms(ui));
    later(ui, Duration::from_millis(wait), move || {
        if !ui.is_live() || !stream.is_current(session) {
            return;
        }
        let now = crate::root::shared::now_ms(ui);
        if let Some(r) = player.update_health(ui, surface, |h| h.tick(now)) {
            log::warn!("iptv player {surface}: stalled");
            schedule_retry(ui, surface, r);
        }
    });
}

/// The host's `state` event from `surface`.
pub fn on_state(ui: nsh_core::prelude::Owner, surface: usize, state: PlayerState) {
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    let stream = player.stream(surface);
    if surface == 0 && state == PlayerState::Ended {
        stream.finished.set(true);
        crate::playback::on_demand::flush(ui, player, crate::playback::on_demand::Flush::Ended);
    }
    let health = stream.health;
    let now = crate::root::shared::now_ms(ui);
    let before = health.with_untracked(|h| h.stall_deadline());
    let retry = player.update_health(ui, surface, |h| h.on_state(state, now));
    if let Some(r) = retry {
        schedule_retry(ui, surface, r);
    } else if health.with_untracked(|h| h.stall_deadline()) != before {
        watch_stall(ui, surface);
    }
}

/// The host's `error` event from `surface`: Media3's code name and the
/// HTTP status.
pub fn on_error(ui: nsh_core::prelude::Owner, surface: usize, code: &str, http: Option<u16>) {
    let player = crate::root::player::player(ui);
    let stream = player.stream(surface);
    let (code, http) = match stream.viewing_owner.with(|owner| {
        owner
            .borrow()
            .as_ref()
            .and_then(|o| o.take_viewing_error_code(surface))
    }) {
        Some(transport_code) => (transport_code, None),
        None => (code, http),
    };
    let kind = ErrorKind::from_player_code(code, http);
    if surface == 0
        && kind == ErrorKind::Format
        && let Some(preference) = player.vod.with_untracked(|playing| {
            let (_, source) = playing.as_ref()?;
            iptv_providers::emby::StreamPreference::after_format_error(source)
        })
    {
        retry_surface(ui, surface, preference, None);
        return;
    }
    let session = stream.health.with_untracked(|h| h.session());
    let detail = match http {
        Some(status) => format!("{code} {status}"),
        None => code.to_owned(),
    };
    fail(ui, surface, session, kind, detail);
}

/// The full-screen player shows its failure card (retries may go on
/// behind it).
pub fn failed(owner: Owner) -> bool {
    (crate::root::player::playing_untracked(owner).is_some()
        || startup::source(owner).is_some()
        || crate::playback::on_demand::active(owner))
        && surface_failed(owner, 0)
}

/// `surface` shows its failure card.
pub fn surface_failed(owner: Owner, surface: usize) -> bool {
    crate::root::player::player(owner)
        .stream(surface)
        .health
        .with_untracked(|h| h.failure().is_some())
}

pub(crate) fn sports_retry_channel(ui: Owner) -> Option<String> {
    let stream = crate::root::player::try_player(ui)?.main();
    let session = stream.health.with(|health| {
        let failure = health.failure()?;
        (failure.kind != ErrorKind::HttpsDowngrade && !failure.retrying).then(|| health.session())
    })?;
    let attempt = super::airing::attempt(ui, stream, session)?;
    let alternative = (attempt.playback == Playback::Live)
        .then(|| crate::root::sports_watch::verified_alternative(ui, &attempt.choice.option))??;
    Some(crate::root::sports_watch::channel_name(
        ui,
        &alternative.option,
    ))
}

/// The viewer's "Try again": at once, with the backoff reset.
pub fn retry(ui: nsh_core::prelude::Owner) {
    if let Some(surface) = crate::root::player::surface(ui) {
        retry_surface(ui, surface, Default::default(), None);
    }
}

/// "Try again" on `surface`.
pub fn retry_surface(
    ui: nsh_core::prelude::Owner,
    surface: usize,
    preference: iptv_providers::emby::StreamPreference,
    seek_position: Option<u64>,
) {
    if target(ui, surface).is_none()
        && !(surface == 0
            && (startup::source(ui).is_some() || crate::playback::on_demand::active(ui)))
    {
        return;
    }
    let player = crate::root::player::player(ui);
    let stream = player.stream(surface);
    let previous = stream.health.with_untracked(|health| health.session());
    if let Some(attempt) = super::airing::attempt(ui, stream, previous) {
        if surface == 0
            && attempt.playback == Playback::Live
            && stream.health.with_untracked(|health| {
                health.failure().is_some_and(|failure| {
                    failure.kind != ErrorKind::HttpsDowngrade && !failure.retrying
                })
            })
            && let Some(other) =
                crate::root::sports_watch::verified_alternative(ui, &attempt.choice.option)
        {
            let fullscreen = crate::root::chrome::mode(ui) == crate::ViewMode::Fullscreen;
            crate::root::sports_watch::watch(
                ui,
                other,
                crate::root::sports_tune::SportsPlaybackAction::WatchLive,
                if fullscreen {
                    crate::root::sports_watch::From::Player
                } else {
                    crate::root::sports_watch::From::Hub { fullscreen: false }
                },
                || {},
            );
            return;
        }
        crate::root::player::report_to_tune(
            ui,
            crate::stores::player::PlayerTuneReport::Reopen {
                surface,
                choice: Box::new(attempt.choice),
                playback: attempt.playback,
                kind: Reopen::Retry,
            },
        );
        return;
    }
    if stream.health.with_untracked(|h| {
        h.failure()
            .is_some_and(|f| f.kind == ErrorKind::HttpsDowngrade)
    }) {
        let saved = stream.viewing_owner.with(|owner| {
            owner.borrow().as_ref().map(|o| {
                o.set_setting(
                    iptv_settings::keys::PLAYLISTS_ALLOW_HTTPS_DOWNGRADE.as_str(),
                    iptv_settings::Value::Bool(true),
                )
            })
        });
        if let Some(Err(err)) = saved {
            log::warn!("iptv playback: failed to allow HTTPS downgrade: {err:?}");
            return;
        }
    }
    let now = crate::root::shared::now_ms(ui);
    let mut session = 0;
    stream.parked.set(None);
    stream
        .health
        .update(|health| session = health.retry_now(now));
    if surface == 0 {
        crate::root::player::report_to_tune(
            ui,
            crate::stores::player::PlayerTuneReport::SessionContinued {
                surface,
                previous,
                next: session,
                kind: Reopen::Retry,
            },
        );
    }
    begin_recovery(surface);
    open(ui, surface, session, preference, seek_position);
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use super::*;
    use crate::root::player::{build_player_store, build_secondary_player_store};
    use crate::stores::shared::SharedStore;

    #[component]
    fn RetiredRecoveryTimers() -> impl IntoElement {
        let main = Owner::current();
        let (main_store, player) = build_player_store();
        let shared = SharedStore::new();
        crate::stores::window::FixtureStores::default()
            .with(main_store)
            .with(shared)
            .provide();
        let retrying = player.stream(1);
        let stalling = player.stream(2);
        let windows = [1, 2].map(|surface| {
            nsh_core::element::create_root(|| {
                let window = Owner::current();
                let (state, _) = build_secondary_player_store(main, surface);
                crate::stores::window::FixtureStores::default()
                    .with(state)
                    .with(shared)
                    .provide();

                let now = shared.now_ms();
                let stream = player.stream(surface);
                if surface == 1 {
                    let mut retry = None;
                    stream.health.update(|health| {
                        health.policy.first_delay_ms = 30;
                        health.policy.quiet_reconnect_ms = 10;
                        health.start(true, now);
                        health.resolved(now);
                        health.on_state(PlayerState::Ready, now);
                        retry = health.on_error(ErrorKind::Network, "fixture".into(), now);
                        assert_eq!(health.indicator_due(), Some(now + 10));
                    });
                    let retry = retry.expect("fixture retry");
                    assert_eq!(retry.at_ms, now + 30);
                    schedule_retry(window, surface, retry);
                } else {
                    stream.health.update(|health| {
                        health.policy.stall_ms = 20;
                        health.start(true, now);
                        health.resolved(now);
                        assert_eq!(health.stall_deadline(), Some(now + 20));
                    });
                    watch_stall(window, surface);
                }
            })
            .0
        });
        cleanup(move || windows.iter().for_each(Owner::dispose));

        let initial = untracked(|| (retrying.health.get(), stalling.health.get()));
        let indicator_reads = Rc::new(Cell::new(0));
        let reads = indicator_reads.clone();
        effect(move || {
            retrying.health.with(|_| ());
            reads.set(reads.get() + 1);
        });
        let reads_before_close = Rc::new(Cell::new(0));
        let baseline = reads_before_close.clone();
        let reads = indicator_reads.clone();
        let verified = signal(false);
        view()
            .child(text(move || {
                if verified.get() {
                    "verified"
                } else {
                    "pending"
                }
            }))
            .child(
                view()
                    .label("Retire the recovery window")
                    .w(px(300.0))
                    .h(px(40.0))
                    .on_press(move || {
                        baseline.set(reads.get());
                        windows.iter().for_each(Owner::dispose);
                    }),
            )
            .child(
                view()
                    .label("Verify recovery timers")
                    .w(px(300.0))
                    .h(px(40.0))
                    .on_press(move || {
                        assert!(windows.iter().all(|window| !window.is_live()));
                        assert!(reads_before_close.get() > 0);
                        assert_eq!(indicator_reads.get(), reads_before_close.get());
                        assert_eq!(retrying.health.get_untracked(), initial.0);
                        assert_eq!(stalling.health.get_untracked(), initial.1);
                        assert_eq!(retrying.parked.get_untracked(), None);
                        verified.set(true);
                    }),
            )
    }

    #[test]
    fn retiring_a_window_leaves_retry_stall_and_indicator_timers_inert() {
        let mut config =
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<RetiredRecoveryTimers>());
        config.clock = crate::host::manual_test_clock();
        let mut app = crate::test_support::headless::Headless::start_controlled(config).unwrap();
        app.wait_for("label:Retire the recovery window").unwrap();
        app.press("label:Retire the recovery window").unwrap();
        app.fast_forward(Duration::from_millis(50)).unwrap();
        app.press("label:Verify recovery timers").unwrap();
        app.wait_for("text:verified").unwrap();
    }
}
