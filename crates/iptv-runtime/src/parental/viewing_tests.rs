//! Characterization of viewing admission in the runtime (step B1, NSH-free).
//! Each test drives the public runtime calls and reads what they leave behind
//! (parental unlocks, the surface's reservation revision). Channels, the
//! source and the PIN are synthetic.
//!
//! Part 1 pins `admit_and_reserve_viewing` as it is, so that re-expressing it
//! as a reserve and a commit cannot change it. The two-phase calls are pinned
//! further down.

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

    /// `admit_and_reserve_viewing` on `surface` for `target`, a live channel
    /// of the rig's source.
    fn admit(
        &self,
        surface: usize,
        target: &Target,
        live: bool,
        leaving: Option<&Target>,
        grant: Option<VerifiedGrant>,
    ) -> ViewingAdmission {
        self.owner.admit_and_reserve_viewing(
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

    fn revision(&self, surface: usize) -> Option<u64> {
        self.owner.viewing_reservation_revision(surface)
    }
}

fn key_of(target: &Target) -> &str {
    &target.id
}

// ---- 1. admit_and_reserve_viewing today -------------------------------------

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
            .admit_and_reserve_viewing(0, None, true, None, None, None),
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
            .admit_and_reserve_viewing(0, None, true, None, None, None),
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
    rig.owner
        .set_setting("playlists.max_connections", iptv_settings::Value::Int(2))
        .unwrap();
    let cast = rig.owner.reserve_cast_viewing(rig.id).unwrap();
    rig.owner
        .set_setting("playlists.max_connections", iptv_settings::Value::Int(1))
        .unwrap();
    assert_eq!(
        rig.admit(1, &rig.open, false, None, None),
        ViewingAdmission::CapacityFull
    );
    assert_eq!(rig.revision(0), Some(second));
    assert_eq!(rig.revision(1), None);
    drop(cast);
    assert!(rig.owner.drain_services());
}
