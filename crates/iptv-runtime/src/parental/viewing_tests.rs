//! Characterization of viewing admission in the runtime (step B1, NSH-free).
//! Each test drives the public runtime calls and reads what they leave behind
//! (parental unlocks, the surface's reservation revision). Channels, the
//! source and the PIN are synthetic.
//!
//! Part 1 pins a reserve and a commit called back to back (what Live TV does,
//! `reserve_and_commit_viewing` in `viewing.rs`) as `admit_and_reserve_viewing` did before
//! B5 removed it. Part 2 pins the two phases themselves.

use super::*;
use iptv_providers::{
    SecretUrl,
    model::{M3uSourceConfig, Source, SourceConfig},
};

const PIN: &str = "2468";

fn source(path: &str) -> Source {
    Source {
        name: "Generated source".into(),
        config: SourceConfig::M3u(M3uSourceConfig {
            location: SecretUrl::new(format!("https://example.invalid/{path}.m3u")),
            user_agent: None,
            referrer: None,
            origin: None,
        }),
    }
}

/// A runtime with a PIN, live protection on, two blocked channels `a` and `b`
/// and one open channel `open`, everything locked.
struct Rig {
    _dir: tempfile::TempDir,
    owner: std::rc::Rc<Runtime>,
    id: iptv_library::SourceId,
    a: Target,
    b: Target,
    open: Target,
}

async fn rig(window: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let owner = std::rc::Rc::new(Runtime::new(crate::Ports::new(
        dir.path().to_owned(),
        |_| Ok(iptv_store_sqlite::DatabaseKey::from_bytes([0x67; 32])),
    )));
    owner.start_services();
    let id = owner
        .services()
        .call(|store| store.add_source(&source("generated-viewing")))
        .await
        .unwrap();
    owner
        .parental_change_pin(None, Pin::parse(PIN).unwrap())
        .await
        .unwrap();
    owner
        .set_setting("parental.live_enabled", iptv_settings::Value::Bool(true))
        .unwrap();
    owner
        .set_setting(
            "parental.unlock_window",
            iptv_settings::Value::Enum(window.into()),
        )
        .unwrap();
    let (a, b, open) = (
        Target::live(id.0, "chan-a"),
        Target::live(id.0, "chan-b"),
        Target::live(id.0, "chan-open"),
    );
    owner.parental_set_blocked(a.clone(), true).await.unwrap();
    owner.parental_set_blocked(b.clone(), true).await.unwrap();
    owner.parental_lock();
    // Room for several surfaces; capacity tests lower it again.
    owner
        .set_setting("playlists.max_connections", iptv_settings::Value::Int(6))
        .unwrap();
    owner.apply_stream_limits().await;
    Rig {
        _dir: dir,
        owner,
        id,
        a,
        b,
        open,
    }
}

impl Rig {
    async fn grant(&self, target: &Target) -> VerifiedGrant {
        self.owner
            .parental_verify_pin(target.clone(), Pin::parse(PIN).unwrap())
            .await
            .unwrap()
    }

    /// `reserve_and_commit_viewing` on `surface` for `target`, a live channel
    /// of the rig's source.
    fn admit(
        &self,
        surface: usize,
        target: &Target,
        live: bool,
        leaving: Option<&Target>,
        grant: Option<VerifiedGrant>,
    ) -> ViewingAdmission {
        self.owner.reserve_and_commit_viewing(
            surface,
            Some((self.id, key_of(target))),
            live,
            Some(target),
            leaving,
            grant,
        )
    }

    /// Takes `target` off the block list, which needs the settings authority;
    /// the content unlocks it leaves behind are dropped again.
    async fn unblock(&self, target: &Target) {
        self.owner
            .parental_authorize(Target::settings(), Pin::parse(PIN).unwrap())
            .await
            .unwrap();
        self.owner
            .parental_set_blocked(target.clone(), false)
            .await
            .unwrap();
        self.owner.parental_lock();
    }

    /// Puts `target` on the block list, which needs the settings authority.
    async fn block(&self, target: &Target) {
        self.owner
            .parental_authorize(Target::settings(), Pin::parse(PIN).unwrap())
            .await
            .unwrap();
        self.owner
            .parental_set_blocked(target.clone(), true)
            .await
            .unwrap();
        self.owner.parental_lock();
    }

    /// Streams at once, applied now rather than on the settings task.
    async fn set_limit(&self, streams: i64) {
        self.owner
            .set_setting(
                "playlists.max_connections",
                iptv_settings::Value::Int(streams),
            )
            .unwrap();
        self.owner.apply_stream_limits().await;
    }

    /// The request for a start of `target` on `surface`.
    fn request<'a>(
        &'a self,
        surface: usize,
        target: &'a Target,
        kind: ViewingKind,
    ) -> ViewingRequest<'a> {
        ViewingRequest {
            surface,
            source: Some((self.id, key_of(target))),
            kind,
            target: Some(target),
        }
    }

    fn revision(&self, surface: usize) -> Option<u64> {
        self.owner.viewing_reservation_revision(surface)
    }
}

fn key_of(target: &Target) -> &str {
    &target.id
}

// ---- 1. reserve then commit, back to back -------------------------------------

/// Content left is retired once, and only for a different target: the
/// previous channel's per-use unlock goes when the target differs and stays
/// when the "new" channel is the one already playing.
#[tokio::test(flavor = "current_thread")]
async fn admission_retires_the_previous_channel_only_when_the_target_differs() {
    let rig = rig("every_time").await;
    let grant_a = rig.grant(&rig.a).await;
    assert_eq!(
        rig.admit(0, &rig.a, true, None, Some(grant_a)),
        ViewingAdmission::Admitted
    );
    assert!(rig.owner.parental_allowed(&rig.a));

    // Leaving the channel being started changes nothing.
    let grant_a_again = rig.grant(&rig.a).await;
    assert_eq!(
        rig.admit(0, &rig.a, true, Some(&rig.a), Some(grant_a_again)),
        ViewingAdmission::Admitted
    );
    assert!(rig.owner.parental_allowed(&rig.a));

    // Leaving another channel retires its unlock.
    let grant_b = rig.grant(&rig.b).await;
    assert_eq!(
        rig.admit(0, &rig.b, true, Some(&rig.a), Some(grant_b)),
        ViewingAdmission::Admitted
    );
    assert!(rig.owner.parental_allowed(&rig.b));
    assert!(!rig.owner.parental_allowed(&rig.a));
    assert!(rig.owner.drain_services());
}

/// An open live channel locks the per-use grants of the blocked ones; a
/// blocked channel, an archive start and a start with no target do not.
#[tokio::test(flavor = "current_thread")]
async fn only_a_live_open_channel_counts_as_an_unblocked_channel_played() {
    let rig = rig("every_time").await;
    let grant_a = rig.grant(&rig.a).await;
    assert_eq!(
        rig.admit(0, &rig.a, true, None, Some(grant_a)),
        ViewingAdmission::Admitted
    );
    assert!(
        rig.owner.parental_allowed(&rig.a),
        "a blocked channel playing locks nothing"
    );

    assert_eq!(
        rig.admit(0, &rig.open, false, None, None),
        ViewingAdmission::Admitted
    );
    assert!(
        rig.owner.parental_allowed(&rig.a),
        "an archive start of an open channel locks nothing"
    );

    assert_eq!(
        rig.owner
            .reserve_and_commit_viewing(0, None, true, None, None, None),
        ViewingAdmission::Admitted
    );
    assert!(
        rig.owner.parental_allowed(&rig.a),
        "a start with no target (a cast hand-off) locks nothing"
    );

    assert_eq!(
        rig.admit(0, &rig.open, true, None, None),
        ViewingAdmission::Admitted
    );
    assert!(
        !rig.owner.parental_allowed(&rig.a),
        "a live open channel playing locks the earlier unlock"
    );
    assert!(rig.owner.drain_services());
}

/// Live TV's grant rule: a current grant is activated even when the channel
/// is already allowed. With "until restart" activation unlocks everything, so
/// the other blocked channel shows whether it happened.
#[tokio::test(flavor = "current_thread")]
async fn a_current_grant_is_activated_even_when_the_channel_is_allowed() {
    let rig = rig("until_restart").await;
    rig.unblock(&rig.a).await;
    let grant_a = rig.grant(&rig.a).await;
    assert!(rig.owner.parental_allowed(&rig.a));
    assert!(!rig.owner.parental_allowed(&rig.b));
    assert_eq!(
        rig.admit(0, &rig.a, true, None, Some(grant_a)),
        ViewingAdmission::Admitted
    );
    assert!(
        rig.owner.parental_allowed(&rig.b),
        "the grant was activated although the channel was allowed"
    );

    // Control: no grant, nothing unlocked.
    rig.owner.parental_lock();
    assert_eq!(
        rig.admit(0, &rig.a, true, None, None),
        ViewingAdmission::Admitted
    );
    assert!(!rig.owner.parental_allowed(&rig.b));
    assert!(rig.owner.drain_services());
}

/// A stale grant for a channel that has become allowed is ignored, not
/// refused: the start goes ahead and nothing is activated.
#[tokio::test(flavor = "current_thread")]
async fn a_stale_grant_for_a_channel_that_became_allowed_is_ignored() {
    let rig = rig("until_restart").await;
    let grant_a = rig.grant(&rig.a).await;
    rig.unblock(&rig.a).await;
    rig.owner.parental_lock();
    assert!(rig.owner.parental_allowed(&rig.a));
    assert_eq!(
        rig.admit(0, &rig.a, true, None, Some(grant_a)),
        ViewingAdmission::Admitted
    );
    assert!(
        !rig.owner.parental_allowed(&rig.b),
        "a stale grant activates nothing"
    );
    assert!(rig.owner.drain_services());
}

/// Admission reserves capacity on the surface: each one replaces the
/// surface's reservation (a new revision, the old one released nothing more),
/// a start with no source touches no reservation, and a refused one leaves the
/// surface's current reservation as it was.
#[tokio::test(flavor = "current_thread")]
async fn admission_replaces_the_surfaces_reservation_and_a_refusal_leaves_it() {
    let rig = rig("every_time").await;
    assert_eq!(rig.revision(0), None);
    assert_eq!(
        rig.admit(0, &rig.open, true, None, None),
        ViewingAdmission::Admitted
    );
    let first = rig.revision(0).expect("a reservation");

    assert_eq!(
        rig.admit(0, &rig.open, true, None, None),
        ViewingAdmission::Admitted
    );
    let second = rig.revision(0).expect("a reservation");
    assert!(second > first, "a new revision on the same surface");
    assert!(
        !rig.owner.release_viewing_revision(0, first),
        "the first revision no longer owns the surface"
    );

    assert_eq!(
        rig.owner
            .reserve_and_commit_viewing(0, None, true, None, None, None),
        ViewingAdmission::Admitted
    );
    assert_eq!(rig.revision(0), Some(second), "no source, no reservation");

    // Denied by the PIN: the reservation stays.
    assert_eq!(
        rig.admit(0, &rig.a, true, None, None),
        ViewingAdmission::ParentalRequired(rig.a.clone())
    );
    assert_eq!(rig.revision(0), Some(second));

    // Denied by capacity (a cast lease and a limit of one): the same.
    let cast = rig.owner.reserve_cast_viewing(rig.id).unwrap();
    rig.set_limit(1).await;
    assert_eq!(
        rig.admit(1, &rig.open, false, None, None),
        ViewingAdmission::CapacityFull
    );
    assert_eq!(rig.revision(0), Some(second));
    assert_eq!(rig.revision(1), None);
    drop(cast);
    assert!(rig.owner.drain_services());
}

// ---- 2. the two phases ------------------------------------------------------

fn held(reserved: Reserved) -> Held {
    match reserved {
        Reserved::Held(held) => held,
        other => panic!("expected a reservation, got {other:?}"),
    }
}

/// `reserve` asks the PIN first and capacity second, and activates nothing:
/// not the grant it was shown, not the previous channel's retirement, not the
/// unblocked-channel rule.
#[tokio::test(flavor = "current_thread")]
async fn reserve_decides_the_pin_then_capacity_and_touches_no_parental_state() {
    let rig = rig("every_time").await;
    // The previous channel's unlock, to see it untouched.
    let grant_b = rig.grant(&rig.b).await;
    assert_eq!(
        rig.admit(0, &rig.b, true, None, Some(grant_b)),
        ViewingAdmission::Admitted
    );
    assert!(rig.owner.parental_allowed(&rig.b));
    let before = rig.revision(0);

    // Blocked and no grant: asked for the PIN, nothing reserved.
    assert_eq!(
        rig.owner
            .reserve_viewing_for(&rig.request(1, &rig.a, ViewingKind::Live), None),
        Reserved::ParentalRequired(rig.a.clone())
    );
    assert_eq!(rig.revision(1), None);

    // With the grant: reserved, but the grant is not activated.
    let grant_a = rig.grant(&rig.a).await;
    let held_a = held(
        rig.owner
            .reserve_viewing_for(&rig.request(1, &rig.a, ViewingKind::Live), Some(&grant_a)),
    );
    assert_eq!(held_a.surface, 1);
    assert_eq!(held_a.revision, rig.revision(1));
    assert!(held_a.revision.is_some());
    assert!(
        !rig.owner.parental_allowed(&rig.a),
        "the grant is not spent"
    );
    assert!(
        rig.owner.parental_allowed(&rig.b),
        "nothing was retired by reserving"
    );
    assert_eq!(rig.revision(0), before, "another surface is untouched");

    // An open live channel reserved does not count as played.
    held(
        rig.owner
            .reserve_viewing_for(&rig.request(2, &rig.open, ViewingKind::Live), None),
    );
    assert!(
        rig.owner.parental_allowed(&rig.b),
        "reserve does not lock the per-use unlocks"
    );

    // The PIN is asked before capacity: with no room, a blocked channel
    // still asks for the PIN, and with its grant it is refused for capacity.
    let cast = rig.owner.reserve_cast_viewing(rig.id).unwrap();
    rig.set_limit(1).await;
    assert_eq!(
        rig.owner
            .reserve_viewing_for(&rig.request(3, &rig.a, ViewingKind::Archive), None),
        Reserved::ParentalRequired(rig.a.clone())
    );
    let grant_a2 = rig.grant(&rig.a).await;
    assert_eq!(
        rig.owner.reserve_viewing_for(
            &rig.request(3, &rig.a, ViewingKind::Archive),
            Some(&grant_a2)
        ),
        Reserved::CapacityFull
    );
    assert_eq!(rig.revision(3), None);
    drop(cast);
    assert!(rig.owner.drain_services());
}

/// A grant admits only its own channel and only while it stands: a grant for
/// another channel, or one that went stale, is asked for again at the reserve
/// and the surface's lease is left alone.
#[tokio::test(flavor = "current_thread")]
async fn reserve_asks_for_the_pin_again_for_a_grant_of_another_channel_or_a_stale_one() {
    let rig = rig("until_restart").await;
    let held_open = held(
        rig.owner
            .reserve_viewing_for(&rig.request(1, &rig.open, ViewingKind::Live), None),
    );

    // A grant for Local B does not admit blocked Local A.
    let grant_b = rig.grant(&rig.b).await;
    assert_eq!(
        rig.owner
            .reserve_viewing_for(&rig.request(1, &rig.a, ViewingKind::Live), Some(&grant_b)),
        Reserved::ParentalRequired(rig.a.clone())
    );
    assert_eq!(
        rig.revision(1),
        held_open.revision,
        "the lease is left alone"
    );

    // Local A's own grant, once the lock came back, is stale.
    let grant_a = rig.grant(&rig.a).await;
    rig.owner.parental_lock();
    assert_eq!(
        rig.owner
            .reserve_viewing_for(&rig.request(1, &rig.a, ViewingKind::Live), Some(&grant_a)),
        Reserved::ParentalRequired(rig.a.clone())
    );
    assert_eq!(
        rig.revision(1),
        held_open.revision,
        "the lease is left alone"
    );

    // A current grant for it admits.
    let grant_a = rig.grant(&rig.a).await;
    let admitted = held(
        rig.owner
            .reserve_viewing_for(&rig.request(1, &rig.a, ViewingKind::Live), Some(&grant_a)),
    );
    assert_ne!(admitted.revision, held_open.revision);
    assert!(rig.owner.drain_services());
}

/// A reserve on a surface replaces its lease and bumps its revision, so the
/// earlier `Held` is stale; a request with no source reserves nothing and
/// holds no revision.
#[tokio::test(flavor = "current_thread")]
async fn reserve_replaces_the_surfaces_lease_and_the_earlier_hold_goes_stale() {
    let rig = rig("every_time").await;
    let request = rig.request(0, &rig.open, ViewingKind::Live);
    let first = held(rig.owner.reserve_viewing_for(&request, None));
    let second = held(rig.owner.reserve_viewing_for(&request, None));
    assert!(second.revision > first.revision);
    assert_eq!(rig.revision(0), second.revision);
    assert!(
        !rig.owner.release_viewing_reservation(first),
        "the first hold no longer owns the surface"
    );
    assert_eq!(rig.revision(0), second.revision);
    assert_eq!(
        rig.owner.commit_viewing(first, &request, None, None),
        Err(Refused::Superseded)
    );

    let cast = ViewingRequest {
        source: None,
        ..request
    };
    assert_eq!(
        held(rig.owner.reserve_viewing_for(&cast, None)),
        Held {
            surface: 0,
            revision: None
        }
    );
    assert_eq!(rig.revision(0), second.revision, "no source, no change");
    assert!(rig.owner.drain_services());
}

/// A refused commit changes nothing: the grant is not activated, the leaving
/// channel is not retired, and the surface's current reservation stays.
#[tokio::test(flavor = "current_thread")]
async fn a_commit_for_a_stale_revision_is_refused_and_changes_nothing() {
    let rig = rig("every_time").await;
    let grant_b = rig.grant(&rig.b).await;
    assert_eq!(
        rig.admit(0, &rig.b, true, None, Some(grant_b)),
        ViewingAdmission::Admitted
    );
    let grant_a = rig.grant(&rig.a).await;
    let request_a = rig.request(1, &rig.a, ViewingKind::Live);
    let stale = held(rig.owner.reserve_viewing_for(&request_a, Some(&grant_a)));
    // The surface is reserved again by someone else.
    let current = held(
        rig.owner
            .reserve_viewing_for(&rig.request(1, &rig.open, ViewingKind::Live), None),
    );

    assert_eq!(
        rig.owner
            .commit_viewing(stale, &request_a, Some(grant_a), Some(&rig.b)),
        Err(Refused::Superseded)
    );
    assert!(
        !rig.owner.parental_allowed(&rig.a),
        "the grant was not used"
    );
    assert!(
        rig.owner.parental_allowed(&rig.b),
        "the leaving channel was not retired"
    );
    assert_eq!(rig.revision(1), current.revision);

    // A released hold is stale too.
    assert!(rig.owner.release_viewing_reservation(current));
    assert_eq!(rig.revision(1), None);
    assert_eq!(
        rig.owner.commit_viewing(
            current,
            &rig.request(1, &rig.open, ViewingKind::Live),
            None,
            None
        ),
        Err(Refused::Superseded)
    );
    assert!(rig.owner.drain_services());
}

/// Release is by revision and idempotent: the first call gives the
/// reservation back, later calls and a stale hold change nothing.
#[tokio::test(flavor = "current_thread")]
async fn release_is_by_revision_and_idempotent() {
    let rig = rig("every_time").await;
    let request = rig.request(0, &rig.open, ViewingKind::Live);
    let first = held(rig.owner.reserve_viewing_for(&request, None));
    assert!(rig.owner.release_viewing_reservation(first));
    assert_eq!(rig.revision(0), None);
    assert!(!rig.owner.release_viewing_reservation(first));

    let second = held(rig.owner.reserve_viewing_for(&request, None));
    assert!(
        !rig.owner.release_viewing_reservation(first),
        "an old hold cannot release a newer reservation"
    );
    assert_eq!(rig.revision(0), second.revision);
    assert!(rig.owner.release_viewing_reservation(second));
    assert!(!rig.owner.release_viewing_reservation(second));
    assert!(
        !rig.owner.release_viewing_reservation(Held {
            surface: 0,
            revision: None
        }),
        "a hold with no revision has nothing to release"
    );
    assert!(rig.owner.drain_services());
}

/// What commit does, step by step, each seen alone: the grant is activated,
/// the leaving channel is retired only when it is not the target, and a live
/// open channel (only) locks the per-use unlocks.
#[tokio::test(flavor = "current_thread")]
async fn commit_activates_the_grant_retires_the_leaving_channel_and_locks_for_a_live_open_channel()
{
    let rig = rig("every_time").await;
    // Activates the grant, and nothing else.
    let grant_a = rig.grant(&rig.a).await;
    let request_a = rig.request(0, &rig.a, ViewingKind::Live);
    let held_a = held(rig.owner.reserve_viewing_for(&request_a, Some(&grant_a)));
    assert!(!rig.owner.parental_allowed(&rig.a));
    assert_eq!(
        rig.owner
            .commit_viewing(held_a, &request_a, Some(grant_a), None),
        Ok(Committed::for_test())
    );
    assert!(rig.owner.parental_allowed(&rig.a));
    assert_eq!(rig.revision(0), held_a.revision, "the reservation stays");

    // Leaving the channel itself retires nothing; leaving another one does.
    let grant_a2 = rig.grant(&rig.a).await;
    let held_a2 = held(rig.owner.reserve_viewing_for(&request_a, Some(&grant_a2)));
    assert!(
        rig.owner
            .commit_viewing(held_a2, &request_a, Some(grant_a2), Some(&rig.a))
            .is_ok()
    );
    assert!(rig.owner.parental_allowed(&rig.a));
    let grant_b = rig.grant(&rig.b).await;
    let request_b = rig.request(0, &rig.b, ViewingKind::Live);
    let held_b = held(rig.owner.reserve_viewing_for(&request_b, Some(&grant_b)));
    assert!(
        rig.owner
            .commit_viewing(held_b, &request_b, Some(grant_b), Some(&rig.a))
            .is_ok()
    );
    assert!(rig.owner.parental_allowed(&rig.b));
    assert!(
        !rig.owner.parental_allowed(&rig.a),
        "the leaving channel went"
    );

    // An archive start of an open channel locks nothing; a live one does.
    let archive = rig.request(0, &rig.open, ViewingKind::Archive);
    let held_archive = held(rig.owner.reserve_viewing_for(&archive, None));
    assert!(
        rig.owner
            .commit_viewing(held_archive, &archive, None, None)
            .is_ok()
    );
    assert!(rig.owner.parental_allowed(&rig.b));
    let live = rig.request(0, &rig.open, ViewingKind::Live);
    let held_live = held(rig.owner.reserve_viewing_for(&live, None));
    assert!(
        rig.owner
            .commit_viewing(held_live, &live, None, None)
            .is_ok()
    );
    assert!(
        !rig.owner.parental_allowed(&rig.b),
        "a live open channel locks the per-use unlocks"
    );
    assert!(rig.owner.drain_services());
}

/// A grant that went stale between the phases for a channel that needs the
/// PIN: commit refuses and leaves the reservation to its caller (the atomic
/// call releases it, as it always did when activation failed; Sports releases
/// it through its own rejection, which then restores what played before). A stale grant for a channel that is allowed now
/// is ignored, and a grant for another target is never used.
#[tokio::test(flavor = "current_thread")]
async fn a_grant_that_went_stale_between_the_phases_is_refused_and_the_caller_releases() {
    let rig = rig("until_restart").await;
    let grant_a = rig.grant(&rig.a).await;
    let request_a = rig.request(0, &rig.a, ViewingKind::Live);
    let held_a = held(rig.owner.reserve_viewing_for(&request_a, Some(&grant_a)));
    assert!(held_a.revision.is_some());
    rig.owner.parental_lock();
    assert_eq!(
        rig.owner
            .commit_viewing(held_a, &request_a, Some(grant_a), None),
        Err(Refused::ParentalRequired(rig.a.clone()))
    );
    assert_eq!(
        rig.revision(0),
        held_a.revision,
        "commit leaves the reservation to the caller"
    );
    assert!(rig.owner.release_viewing_reservation(held_a));
    assert_eq!(rig.revision(0), None);
    assert!(!rig.owner.parental_allowed(&rig.a));

    // Allowed by the time of the commit: the stale grant is ignored.
    let rig = self::rig("until_restart").await;
    rig.unblock(&rig.a).await;
    let grant = rig.grant(&rig.a).await;
    let request = rig.request(0, &rig.a, ViewingKind::Live);
    let held = held(rig.owner.reserve_viewing_for(&request, Some(&grant)));
    rig.owner.parental_lock();
    assert!(
        rig.owner
            .commit_viewing(held, &request, Some(grant), None)
            .is_ok()
    );
    assert_eq!(rig.revision(0), held.revision);
    assert!(
        !rig.owner.parental_allowed(&rig.b),
        "the stale grant activated nothing"
    );

    // A grant for another target is ignored too.
    let grant_b = rig.grant(&rig.b).await;
    let held_open = self::held(
        rig.owner
            .reserve_viewing_for(&rig.request(1, &rig.open, ViewingKind::Live), None),
    );
    assert!(
        rig.owner
            .commit_viewing(
                held_open,
                &rig.request(1, &rig.open, ViewingKind::Live),
                Some(grant_b),
                None
            )
            .is_ok()
    );
    assert!(!rig.owner.parental_allowed(&rig.b));
    assert!(rig.owner.drain_services());
}

/// Reserved when it was allowed, then protected or locked before the commit:
/// with no grant for the target (none at all, or one for another channel)
/// commit asks for the PIN again, releases the surface and activates nothing.
#[tokio::test(flavor = "current_thread")]
async fn a_channel_locked_after_the_reserve_is_refused_when_there_is_no_grant_for_it() {
    let rig = rig("until_restart").await;
    let request_a = rig.request(0, &rig.a, ViewingKind::Live);

    // Reserved on a grant, the lock comes back, nothing to commit with.
    let grant_a = rig.grant(&rig.a).await;
    let held_a = held(rig.owner.reserve_viewing_for(&request_a, Some(&grant_a)));
    drop(grant_a);
    rig.owner.parental_lock();
    assert_eq!(
        rig.owner.commit_viewing(held_a, &request_a, None, None),
        Err(Refused::ParentalRequired(rig.a.clone()))
    );
    assert_eq!(rig.revision(0), held_a.revision, "the caller releases");
    assert!(rig.owner.release_viewing_reservation(held_a));
    assert!(!rig.owner.parental_allowed(&rig.a));

    // A grant for another channel does not stand in for it.
    let grant_a = rig.grant(&rig.a).await;
    let held_a = held(rig.owner.reserve_viewing_for(&request_a, Some(&grant_a)));
    drop(grant_a);
    rig.owner.parental_lock();
    let grant_b = rig.grant(&rig.b).await;
    assert_eq!(
        rig.owner
            .commit_viewing(held_a, &request_a, Some(grant_b), None),
        Err(Refused::ParentalRequired(rig.a.clone()))
    );
    assert_eq!(rig.revision(0), held_a.revision);
    assert!(rig.owner.release_viewing_reservation(held_a));
    assert!(
        !rig.owner.parental_allowed(&rig.b),
        "the other grant was not used"
    );

    // Open at the reserve, protected before the commit.
    let open_request = rig.request(0, &rig.open, ViewingKind::Live);
    let held_open = held(rig.owner.reserve_viewing_for(&open_request, None));
    rig.block(&rig.open).await;
    assert_eq!(
        rig.owner
            .commit_viewing(held_open, &open_request, None, None),
        Err(Refused::ParentalRequired(rig.open.clone()))
    );
    assert_eq!(rig.revision(0), held_open.revision);
    assert!(rig.owner.release_viewing_reservation(held_open));
    assert_eq!(rig.revision(0), None);

    // Control: still allowed at the commit, no grant needed.
    let allowed = rig.request(1, &rig.b, ViewingKind::Live);
    let grant_b = rig.grant(&rig.b).await;
    let held_b = held(rig.owner.reserve_viewing_for(&allowed, Some(&grant_b)));
    drop(grant_b);
    rig.unblock(&rig.b).await;
    assert!(
        rig.owner
            .commit_viewing(held_b, &allowed, None, None)
            .is_ok()
    );
    assert_eq!(rig.revision(1), held_b.revision);
    assert!(rig.owner.drain_services());
}
