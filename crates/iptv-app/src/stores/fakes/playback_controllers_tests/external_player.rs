//! Baseline pins for `playback/external_player.rs`.

use std::rc::Rc;

use iptv_core::parental::Target;
use iptv_presentation::external_player::Handoff;
use iptv_presentation::lists::{ChannelList, Entry, ListId};

use super::seeded::{SeedOptions, run_seeded_async};
use super::{FixtureStores, record_effect, with_fixture};
use crate::host::ExternalSession;
use crate::playback::external_player;
use crate::root::{self, external_player::ExternalTransport};
use crate::stores::guide::GuideCommand;
use crate::stores::shared::SharedCommand;

fn sample_target(id: &str) -> Target {
    Target::live(1, id)
}

#[test]
fn external_player_pending_target_handoff_target_and_cancel_pending_order() {
    with_fixture(|fx| {
        let ui = fx.owner;
        let target = sample_target("ch-1");
        assert_eq!(external_player::pending_target(ui), None);
        assert_eq!(external_player::handoff_target(ui), None);
        assert!(!external_player::is_playing(ui));

        let initial_ticket = root::external_player::request_untracked(ui);
        // Pin that pending_target() is untracked (does not subscribe to mark_pending).
        let pending_trace =
            record_effect(ui, move || external_player::pending_target(ui).is_some());
        assert_eq!(*pending_trace.borrow(), vec![false]);

        root::external_player::mark_pending(ui, initial_ticket, target.clone());
        assert_eq!(*pending_trace.borrow(), vec![false]);
        assert_eq!(external_player::pending_target(ui), Some(target.clone()));
        assert_eq!(external_player::handoff_target(ui), Some(target.clone()));

        // Pin that cancel_pending bumps the request ticket (supersede), which
        // immediately invalidates pending_target in the same reactive turn.
        let trace = record_effect(ui, move || {
            (
                fx.external_player.request(),
                external_player::pending_target(ui).is_some(),
            )
        });
        trace.borrow_mut().clear();

        external_player::cancel_pending(ui);

        assert_eq!(*trace.borrow(), vec![(initial_ticket + 1, false)]);
        assert_eq!(external_player::pending_target(ui), None);
        assert_eq!(external_player::handoff_target(ui), None);

        fx.dispose();
    });
}

#[test]
fn external_player_stop_returned_and_enforce_without_active_session() {
    with_fixture(|fx| {
        let ui = fx.owner;
        let target = sample_target("ch-2");
        let ticket = root::external_player::request_untracked(ui);
        root::external_player::mark_pending(ui, ticket, target);

        // stop() runs cancel_pending() (bumps ticket + clears pending target).
        external_player::stop(ui);
        assert_eq!(root::external_player::request_untracked(ui), ticket + 1);
        assert_eq!(external_player::pending_target(ui), None);

        // returned() delegates to stop() + host::external_player_returned().
        let ticket2 = root::external_player::request_untracked(ui);
        root::external_player::mark_pending(ui, ticket2, sample_target("ch-3"));
        external_player::returned(ui);
        assert_eq!(root::external_player::request_untracked(ui), ticket2 + 1);
        assert_eq!(external_player::pending_target(ui), None);

        // enforce() with no active session is a clean no-op.
        external_player::enforce(ui);
        assert!(!external_player::is_playing(ui));

        fx.dispose();
    });
}

#[test]
fn external_player_maybe_open_returns_false_without_external_group_and_missing_handler_opens_reset()
{
    with_fixture(|fx| {
        let ui = fx.owner;

        // Without a group enabled for external playback, maybe_open returns false (Internal).
        assert!(!external_player::maybe_open(ui, 0, None));

        // missing_handler opens the external-player reset menu for the given list.
        assert!(!root::menu::is_menu_open(ui));
        external_player::missing_handler(ui, ListId::All);
        assert!(root::menu::is_menu_open(ui));

        // Disposed window: enforce/cancel_pending/stop/pending_target are safe no-ops.
        fx.dispose();
        assert_eq!(external_player::pending_target(ui), None);
        assert_eq!(external_player::handoff_target(ui), None);
        assert!(!external_player::is_playing(ui));
        external_player::enforce(ui);
        external_player::cancel_pending(ui);
        external_player::stop(ui);
    });
}

#[test]
fn external_player_retired_active_session_cleared_by_enforce_and_cancel_pending() {
    run_seeded_async(
        SeedOptions {
            external_player_group: true,
        },
        |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                let authority =
                    iptv_runtime::Runtime::playback_authority(&*env.runtime.schedule(), 0)
                        .expect("seeded authority");
                let target = Target::live(authority.source(), authority.channel().id.as_str());

                // 1. Activate a retired session: is_playing() and handoff_target() stay false/None,
                //    and enforce() clears the retired session from the store.
                let ticket = root::external_player::request_untracked(ui);
                let handoff = Handoff {
                    ticket,
                    target: target.clone(),
                };
                let transport = ExternalTransport {
                    authority: authority.clone(),
                    group: env.group_id.clone(),
                    session: ExternalSession::retired_for_test(),
                };
                assert!(root::external_player::activate(
                    ui,
                    handoff.clone(),
                    transport.clone()
                ));
                assert!(root::external_player::active(ui).is_some());
                assert!(!external_player::is_playing(ui));
                assert_eq!(external_player::handoff_target(ui), None);

                external_player::enforce(ui);
                assert!(
                    root::external_player::active(ui).is_none(),
                    "enforce() must clear a retired active session"
                );

                // 2. cancel_pending() also bumps the ticket and clears a retired active session.
                let ticket2 = root::external_player::request_untracked(ui);
                let handoff2 = Handoff {
                    ticket: ticket2,
                    target: target.clone(),
                };
                assert!(root::external_player::activate(
                    ui,
                    handoff2,
                    transport.clone()
                ));
                root::external_player::mark_pending(ui, ticket2, target.clone());
                assert_eq!(external_player::handoff_target(ui), Some(target.clone()));

                external_player::cancel_pending(ui);
                assert_eq!(root::external_player::request_untracked(ui), ticket2 + 1);
                assert_eq!(external_player::pending_target(ui), None);
                assert!(
                    root::external_player::active(ui).is_none(),
                    "cancel_pending() must clear a retired active session"
                );

                // 3. stop() cancels pending, closes any active session, and clears pending target.
                let ticket3 = root::external_player::request_untracked(ui);
                let handoff3 = Handoff {
                    ticket: ticket3,
                    target: target.clone(),
                };
                assert!(root::external_player::activate(ui, handoff3, transport));
                root::external_player::mark_pending(ui, ticket3, target);
                external_player::stop(ui);
                assert_eq!(root::external_player::request_untracked(ui), ticket3 + 1);
                assert_eq!(external_player::pending_target(ui), None);

                fx.dispose();
            })
        },
    );
}

#[test]
fn external_player_maybe_open_checks_group_membership_and_supersedes_ticket() {
    run_seeded_async(
        SeedOptions {
            external_player_group: true,
        },
        |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));

                // 1. In ALL list (not a provider group), maybe_open returns false (Internal).
                assert!(!external_player::maybe_open(ui, 0, None));

                // 2. Select the seeded "News" group (index 0, external_player = true).
                let group_entry = Entry::Group(0).index();
                fx.guide.command(GuideCommand::RestoreCatalog {
                    list: Rc::new(ChannelList::new(group_entry, vec![0, 1])),
                    focus: Default::default(),
                    default_row: false,
                    opening: iptv_presentation::lists::Opening::Settled,
                });

                // Channel outside the group returns false (Internal).
                assert!(!external_player::maybe_open(ui, 99, None));

                // 3. Channel 0 inside the external-player group: if a handler is available,
                //    maybe_open supersedes the request ticket and returns true (Handled);
                //    immediately cancel_pending so no external process is launched.
                assert!(
                    env.runtime.schedule().group_preferences(0).external_player,
                    "seeded group 0 must have external_player=true"
                );
                assert!(
                    env.runtime.schedule().group_channels(0).contains(&0),
                    "seeded group 0 must contain channel 0"
                );
                assert_eq!(root::guide::list_entry_untracked(ui), group_entry);
                struct HandlerGuard;
                impl Drop for HandlerGuard {
                    fn drop(&mut self) {
                        crate::host::set_external_player_handler(None);
                    }
                }
                crate::host::set_external_player_handler(Some(true));
                let _guard = HandlerGuard;
                assert!(crate::host::external_player_available());
                let before = root::external_player::request_untracked(ui);
                if crate::host::EXTERNAL_PLAYER {
                    assert!(external_player::maybe_open(ui, 0, None));
                    assert_eq!(
                        root::external_player::request_untracked(ui),
                        before + 1,
                        "maybe_open must bump request ticket via cancel_pending"
                    );
                    external_player::cancel_pending(ui);
                    assert_eq!(root::external_player::request_untracked(ui), before + 2);
                } else {
                    assert!(!external_player::maybe_open(ui, 0, None));
                    assert_eq!(
                        root::external_player::request_untracked(ui),
                        before,
                        "unsupported hosts must not bump the external-player ticket"
                    );
                }

                fx.dispose();
            })
        },
    );
}

// --- Characterization of the external route's fallback (closing-list L-013) ---
//
// Each exit of `open_from` that cannot go ahead ends the same way: an archive
// choice is consumed (`Handled`), a live start plays here (`Internal`). The
// exits return before the request ticket is bumped, so the ticket tells an
// exit from a start that goes ahead. A handler is forced available so the
// answer does not depend on the machine's installed players.

struct HandlerGuard;

impl Drop for HandlerGuard {
    fn drop(&mut self) {
        crate::host::set_external_player_handler(None);
    }
}

/// What `open_from` answers for a live start and for an archive choice on
/// `channel`, with the request ticket each left behind.
struct Answers {
    live: (bool, u64),
    choice: (bool, u64),
    ticket_before: u64,
}

fn answers(
    env: &super::seeded::SeededEnv,
    ui: nsh_core::prelude::Owner,
    channel: usize,
) -> Option<Answers> {
    use crate::playback::external_player::{Outcome, open_from};
    if !crate::host::EXTERNAL_PLAYER {
        return None;
    }
    let schedule = env.runtime.schedule();
    let program = schedule.program_at(0, 0);
    let choice = crate::playback::archive_playback::Choice::captured_for_test(
        &*schedule,
        ListId::of(Entry::Group(0).index(), &*schedule),
        0,
        program,
    )
    .expect("a captured choice");
    drop(schedule);
    let ticket_before = root::external_player::request_untracked(ui);
    let live = open_from(ui, channel, None, None);
    let live = (
        matches!(live, Outcome::Handled),
        root::external_player::request_untracked(ui),
    );
    external_player::cancel_pending(ui);
    let ticket_before_choice = root::external_player::request_untracked(ui);
    let handled = open_from(ui, channel, None, Some(choice));
    assert!(
        !matches!(handled, Outcome::MissingHandler(_)),
        "the forced handler is available"
    );
    let choice = (
        matches!(handled, Outcome::Handled),
        root::external_player::request_untracked(ui) - ticket_before_choice,
    );
    external_player::cancel_pending(ui);
    Some(Answers {
        live: (live.0, live.1 - ticket_before),
        choice,
        ticket_before,
    })
}

fn in_the_external_group(
    env: &super::seeded::SeededEnv,
    fx: &FixtureStores,
) -> (nsh_core::prelude::Owner, HandlerGuard) {
    let ui = fx.owner;
    root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
    fx.guide.command(GuideCommand::RestoreCatalog {
        list: Rc::new(ChannelList::new(Entry::Group(0).index(), vec![0, 1])),
        focus: Default::default(),
        default_row: false,
        opening: iptv_presentation::lists::Opening::Settled,
    });
    crate::host::set_external_player_handler(Some(true));
    (ui, HandlerGuard)
}

#[test]
fn a_start_that_goes_ahead_hands_off_for_a_live_start_and_an_archive_choice() {
    run_seeded_async(
        SeedOptions {
            external_player_group: true,
        },
        |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let (ui, _guard) = in_the_external_group(&env, &fx);
                if let Some(a) = answers(&env, ui, 0) {
                    // Both are consumed and both bumped the ticket: not an exit.
                    assert_eq!((a.live.0, a.live.1), (true, 1), "live, {}", a.ticket_before);
                    assert_eq!(a.choice, (true, 1));
                }
                fx.dispose();
            })
        },
    );
}

#[test]
fn a_channel_outside_the_group_is_consumed_for_an_archive_choice_and_plays_here_for_live() {
    run_seeded_async(
        SeedOptions {
            external_player_group: true,
        },
        |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let (ui, _guard) = in_the_external_group(&env, &fx);
                if let Some(a) = answers(&env, ui, 99) {
                    assert_eq!(a.live, (false, 0), "live plays here, nothing superseded");
                    assert_eq!(
                        a.choice,
                        (true, 0),
                        "the choice is consumed, nothing started"
                    );
                }
                fx.dispose();
            })
        },
    );
}

/// An archive choice whose list the guide has left cannot resolve: the entry
/// point consumes it (`unresolved`), without starting anything. Not an exit of
/// `open_from`, so it holds on every host.
#[test]
fn an_archive_choice_whose_list_is_gone_is_consumed_without_a_start() {
    run_seeded_async(
        SeedOptions {
            external_player_group: true,
        },
        |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let (ui, _guard) = in_the_external_group(&env, &fx);
                let schedule = env.runtime.schedule();
                let choice = crate::playback::archive_playback::Choice::captured_for_test(
                    &*schedule,
                    ListId::of(Entry::Group(0).index(), &*schedule),
                    0,
                    schedule.program_at(0, 0),
                )
                .expect("a captured choice");
                drop(schedule);
                assert!(
                    choice.resolve(ui).is_some(),
                    "it resolves where it was made"
                );
                // The guide moves to another list.
                fx.guide.command(GuideCommand::RestoreCatalog {
                    list: Rc::new(ChannelList::new(Entry::All.index(), vec![0, 1])),
                    focus: Default::default(),
                    default_row: false,
                    opening: iptv_presentation::lists::Opening::Settled,
                });
                assert!(choice.resolve(ui).is_none(), "it no longer resolves");
                let ticket = root::external_player::request_untracked(ui);
                assert!(matches!(
                    external_player::open_archive(ui, choice),
                    external_player::Outcome::Handled
                ));
                assert_eq!(root::external_player::request_untracked(ui), ticket);
                fx.dispose();
            })
        },
    );
}

// The other five exits of `open_from` cannot be reached from this fixture, so
// no test pins them: the channel's parental target and the group's owner are
// the same runtime lookup of the shown source (`combined::owner`), which the
// window's own library choice no longer decides and which the fixture cannot
// clear (`iptv_runtime::library::set_shown` is crate-private); a channel
// without a key already fails that lookup; a guide schedule is always an EPG
// or combined one; and a source with no resolution authority cannot be
// imported here.

// --- Characterization of when a handoff slot ending ends the parental transfer
// (closing-list L-014) ---
//
// Clearing one of the two slots (pending, active) ends the per-use grant of its
// target unless the other slot still holds the same target. A pending slot
// holds it always; an active slot only while its session is open. The grant is
// the observable: `parental_allowed` for a blocked channel.

/// A blocked live channel the viewer has just unlocked for one use.
async fn unlocked_channel(env: &super::seeded::SeededEnv) -> Target {
    use iptv_core::parental::{ContentKind, Pin};
    let runtime = &env.runtime;
    let pin = Pin::parse("2468").unwrap();
    // The window's own parental store may move the epoch before the setup's
    // settings grant applies, so the viewer unlocks settings with the PIN.
    let _ = runtime.parental_change_pin(None, pin.clone()).await;
    assert!(runtime.parental_has_pin());
    runtime
        .parental_authorize(Target::settings(), pin.clone())
        .await
        .unwrap();
    runtime
        .parental_enable_protection(ContentKind::Live)
        .unwrap();
    let authority = iptv_runtime::Runtime::playback_authority(&*runtime.schedule(), 0)
        .expect("seeded authority");
    let target = Target::live(authority.source(), authority.channel().id.as_str());
    runtime
        .parental_set_blocked(target.clone(), true)
        .await
        .unwrap();
    runtime
        .parental_authorize(target.clone(), pin)
        .await
        .unwrap();
    assert!(runtime.parental_allowed(&target), "unlocked for one use");
    target
}

/// The active slot holds `target` with this session; the pending slot too, if asked.
fn slots(
    ui: nsh_core::prelude::Owner,
    target: &Target,
    session: ExternalSession,
    pending_too: bool,
    authority: &iptv_guide::playback::ResolutionAuthority,
    group: &str,
) {
    let ticket = root::external_player::request_untracked(ui);
    let handoff = Handoff {
        ticket,
        target: target.clone(),
    };
    assert!(root::external_player::activate(
        ui,
        handoff,
        ExternalTransport {
            authority: authority.clone(),
            group: group.to_owned(),
            session,
        }
    ));
    if pending_too {
        root::external_player::mark_pending(ui, ticket, target.clone());
    }
}

/// Runs `end` over the slots and says whether the viewer's unlock survived.
fn survives(
    pending_too: bool,
    session: fn() -> ExternalSession,
    pending_only: bool,
    end: fn(nsh_core::prelude::Owner),
) -> bool {
    // The test body runs on the engine's thread, so the answer crosses by a
    // cell of this call, never one shared with a test running beside it.
    let out = std::sync::Arc::new(std::sync::Mutex::new(None));
    let sent = std::sync::Arc::clone(&out);
    run_seeded_async(
        SeedOptions {
            external_player_group: true,
        },
        move |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                let target = unlocked_channel(&env).await;
                let authority =
                    iptv_runtime::Runtime::playback_authority(&*env.runtime.schedule(), 0)
                        .expect("seeded authority");
                if pending_only {
                    let ticket = root::external_player::request_untracked(ui);
                    root::external_player::mark_pending(ui, ticket, target.clone());
                } else {
                    slots(
                        ui,
                        &target,
                        session(),
                        pending_too,
                        &authority,
                        &env.group_id,
                    );
                }
                end(ui);
                let kept = env.runtime.parental_allowed(&target);
                fx.dispose();
                *sent.lock().unwrap() = Some(kept);
            })
        },
    );
    let kept = out.lock().unwrap().take();
    kept.expect("the test ran")
}

#[test]
fn clearing_a_retired_session_ends_the_transfer_unless_a_pending_handoff_holds_it() {
    let retired = ExternalSession::retired_for_test;
    assert!(!survives(false, retired, false, external_player::enforce));
    assert!(survives(true, retired, false, external_player::enforce));
}

#[test]
fn clearing_the_pending_handoff_ends_the_transfer_unless_an_open_session_holds_it() {
    let retired = ExternalSession::retired_for_test;
    // Nothing else holds the target.
    assert!(!survives(
        false,
        retired,
        true,
        external_player::cancel_pending
    ));
    // A retired session does not hold it.
    assert!(!survives(
        true,
        retired,
        false,
        external_player::cancel_pending
    ));
    // `cancel_pending` also clears the retired session afterwards, which ends
    // the transfer by itself; the pending clearing alone is what holds or not.
    assert!(!survives(true, retired, false, |ui| {
        external_player::clear_pending_target(ui, None)
    }));
    // An open session does.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        assert!(survives(
            true,
            ExternalSession::open_for_test,
            false,
            external_player::cancel_pending
        ));
        assert!(survives(
            true,
            ExternalSession::open_for_test,
            false,
            |ui| external_player::clear_pending_target(ui, None)
        ));
    }
}
