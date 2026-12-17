//! What starting a tile or a player window does when admission refuses it,
//! and when it lets it through. `player_windows::open` runs the same start as
//! a multiview tile, without the picker's own checks in front of it.

use std::task::{Poll, Waker};

use super::seeded::{SeedOptions, SeededEnv, run_seeded_async};
use super::*;
use crate::playback::player_windows;

/// Blocks Beta (channel 1) in the guide and waits for the schedule to say so.
pub(super) async fn block_beta(env: &SeededEnv) {
    let rt = &env.runtime;
    iptv_runtime::commands::set_guide_block(
        rt,
        env.source_id,
        iptv_core::organization::BlockKind::Channel,
        env.beta_key.clone(),
        true,
    )
    .await
    .expect("set_guide_block");
    let waker: Rc<RefCell<Option<Waker>>> = Rc::default();
    let wake = Rc::clone(&waker);
    rt.bind(move |_| {
        if let Some(waker) = wake.borrow_mut().take() {
            waker.wake();
        }
    });
    iptv_runtime::data::organization_changed(rt, env.source_id);
    std::future::poll_fn(|cx| {
        if rt.schedule().playback_eligibility(1).is_allowed() {
            *waker.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    rt.unbind();
}

/// What opening a window for Beta left behind: the windows, the channel its
/// surface was given, and whether that surface holds a provider connection.
fn open_beta(fx: &FixtureStores) -> (usize, Option<usize>, bool) {
    let ui = fx.owner;
    player_windows::open(ui, 1);
    (
        root::player_windows::sessions_untracked(ui).len(),
        fx.player.stream(1).channel.get_untracked(),
        fx.runtime.viewing_reservation_revision(1).is_some(),
    )
}

#[test]
fn a_window_admitted_starts_its_channel_on_its_surface() {
    if !crate::host::PLAYER_POPUPS {
        return;
    }
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            assert_eq!(open_beta(&fx), (1, Some(1), true));
            fx.dispose();
        })
    });
}

#[test]
fn a_window_for_a_guide_blocked_channel_starts_nothing() {
    if !crate::host::PLAYER_POPUPS {
        return;
    }
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            block_beta(&env).await;
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            assert_eq!(open_beta(&fx), (0, None, false));
            fx.dispose();
        })
    });
}

#[test]
fn a_window_over_the_connection_limit_starts_nothing() {
    if !crate::host::PLAYER_POPUPS {
        return;
    }
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            env.runtime
                .set_setting("playlists.max_connections", iptv_settings::Value::Int(1))
                .unwrap();
            let lease = env.runtime.reserve_cast_viewing(env.source_id);
            assert!(lease.is_some(), "the one connection is taken");
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            assert_eq!(open_beta(&fx), (0, None, false));
            fx.dispose();
        })
    });
}
