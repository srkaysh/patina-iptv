//! Viewing admission in two phases: reserve, then commit.
//!
//! One start is two steps with the caller's own checks between them: the
//! first decides the PIN and takes the surface's capacity, the second
//! activates the grant and does the parental bookkeeping of a start that is
//! going ahead. Live TV has little between the two and Sports prepares its
//! source between them; either may find it must not go on (`release`). Both
//! callers are in the app (`root/live_tune.rs`, `root/sports_tune.rs`) and call
//! the pair themselves: the runtime has no one-call form.
//!
//! The runtime is the lower layer: it takes facts (a [`ViewingRequest`], a
//! grant, the target being left) and returns plain data ([`Held`]). It never
//! receives a closure, a handle or a window, and it keeps no token: the
//! reservation is the surface's revision, which the caller may copy into its
//! own state.

use super::*;

/// How a viewing is accounted against the provider's connections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewingKind {
    /// A live input may share an existing provider stream.
    Live,
    /// Start-over and replay reserve an independent archive input.
    Archive,
}

/// What a start asks of the runtime: facts only.
#[derive(Clone, Copy, Debug)]
pub struct ViewingRequest<'a> {
    pub surface: usize,
    /// The source and channel key whose capacity is reserved. `None` reserves
    /// nothing (a cast hand-off: the receiver pulls the stream itself).
    pub source: Option<(iptv_library::SourceId, &'a str)>,
    pub kind: ViewingKind,
    /// The parental target. `None`: nothing to check or activate.
    pub target: Option<&'a Target>,
}

/// A reservation of a surface: plain `Copy` data, not a token. The tune
/// state holds the same pair (`Stage { surface, revision, .. }`) and releases
/// it by revision, so there are always two handles to one reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held {
    pub surface: usize,
    /// The surface's reservation revision after the reserve; `None` when the
    /// request reserved no capacity.
    pub revision: Option<u64>,
}

/// The outcome of [`Runtime::reserve_viewing_for`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reserved {
    Held(Held),
    /// The PIN is needed first; nothing was reserved or changed.
    ParentalRequired(Target),
    /// No connection is free; the surface's reservation is as it was.
    CapacityFull,
}

/// A start whose commit went through. Only [`Runtime::commit_viewing`] builds
/// one, so a caller that holds it cannot have carried on from a refusal: the
/// field is private, and the type has no other constructor outside tests.
///
/// ```compile_fail
/// // No one else can build the proof that a commit went through.
/// let _committed = iptv_runtime::parental::Committed(());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Committed(());

impl Committed {
    /// A commit that never went through the runtime, for tests that open a
    /// game without one.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn for_test() -> Self {
        Self(())
    }
}

/// Why [`Runtime::commit_viewing`] did not go through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The reservation is no longer the surface's (a later reserve, a
    /// suspend or a release replaced it). Nothing was changed: the surface
    /// belongs to whoever holds it now.
    Superseded,
    /// The grant went stale between the phases and the channel needs the PIN
    /// again. The reservation is still held: the caller releases it.
    ParentalRequired(Target),
}

impl Runtime {
    /// Decides the PIN for `request`, then reserves capacity on its surface.
    ///
    /// **Parental state:** a current grant for the target counts as allowed
    /// (as does an allowed target), but `reserve` activates no grant, retires
    /// no content and locks nothing: on a denial the previous channel's
    /// unlock and the surface's reservation are as they were.
    ///
    /// **Lease effects of a successful reserve** (as `reserve_viewing` and
    /// `reserve_live_viewing` do them): the surface's lease is replaced (not
    /// stacked), its reservation revision is bumped, the surface's pending
    /// source preparation is cancelled and the previous viewing's unused
    /// inputs are retired. A refused reserve (PIN or capacity) does none of
    /// this. Order: PIN, then capacity.
    pub fn reserve_viewing_for(
        &self,
        request: &ViewingRequest<'_>,
        grant: Option<&VerifiedGrant>,
    ) -> Reserved {
        if let Some(target) = request.target
            && !self.grant_admits(target, grant)
        {
            return Reserved::ParentalRequired(target.clone());
        }
        let Some((source, key)) = request.source else {
            return Reserved::Held(Held {
                surface: request.surface,
                revision: None,
            });
        };
        let reserved = match request.kind {
            ViewingKind::Live => self.reserve_live_viewing(request.surface, source, key),
            ViewingKind::Archive => self.reserve_viewing(request.surface, source),
        };
        if !reserved {
            return Reserved::CapacityFull;
        }
        Reserved::Held(Held {
            surface: request.surface,
            revision: self.viewing_reservation_revision(request.surface),
        })
    }

    /// Carries out a start whose caller's own checks passed: Live TV's grant
    /// rule, then content left, then unblocked-channel-played.
    ///
    /// 1. Refuses with [`Refused::Superseded`], changing nothing, when `held`
    ///    is no longer the surface's revision.
    /// 2. A grant for the target that is current is activated even if the
    ///    channel is allowed. Without one (none, a stale one, or one for
    ///    another target) the channel must be allowed now; otherwise the
    ///    start is refused ([`Refused::ParentalRequired`]), as when the
    ///    channel was locked or protected after the reserve. The reservation
    ///    is left to the caller to release
    ///    ([`Runtime::release_viewing_reservation`]): a caller that restores
    ///    what was playing before needs its release to be the one that
    ///    counts.
    /// 3. `leaving`, if it is not the target, is retired ([`Runtime::parental_content_left`]).
    /// 4. A live start of a target that is not blocked locks per-use unlocks
    ///    ([`Runtime::parental_unblocked_channel_played`]).
    ///
    /// Live TV and Sports both end their start here, on every surface: a
    /// Sports tile applies the unblocked-channel rule like a Live TV tile
    /// (owner decision 20, 3a).
    pub fn commit_viewing(
        &self,
        held: Held,
        request: &ViewingRequest<'_>,
        grant: Option<VerifiedGrant>,
        leaving: Option<&Target>,
    ) -> Result<Committed, Refused> {
        if let Some(revision) = held.revision
            && self.viewing_reservation_revision(held.surface) != Some(revision)
        {
            return Err(Refused::Superseded);
        }
        if let Some(target) = request.target {
            // A grant for another target is no grant for this one.
            let grant = grant.filter(|grant| grant.target() == target);
            let admitted = match grant {
                // Live TV's rule: a current grant is activated even if the
                // channel is allowed.
                Some(grant) if self.grant_is_current(&grant) => self.parental_grant(grant).is_ok(),
                // No grant, or one that went stale: the channel itself
                // decides now, whatever it was at the reserve.
                _ => self.parental_allowed(target),
            };
            if !admitted {
                return Err(Refused::ParentalRequired(target.clone()));
            }
        }
        if let Some(old) = leaving
            && Some(old) != request.target
        {
            self.parental_content_left(old);
        }
        if request.kind == ViewingKind::Live
            && let Some(target) = request.target
            && !self.parental_is_blocked(target)
        {
            self.parental_unblocked_channel_played();
        }
        Ok(Committed(()))
    }

    /// Gives back a reservation the caller's own checks refused. By revision:
    /// it releases only if `held` is still the surface's, so a newer holder's
    /// reservation is never touched, and doing it twice is harmless. Returns
    /// whether this call released it.
    pub fn release_viewing_reservation(&self, held: Held) -> bool {
        held.revision
            .is_some_and(|revision| self.release_viewing_revision(held.surface, revision))
    }

    /// A current grant for `target`, or the target being allowed.
    fn grant_admits(&self, target: &Target, grant: Option<&VerifiedGrant>) -> bool {
        grant.is_some_and(|grant| grant.target() == target && self.grant_is_current(grant))
            || self.parental_allowed(target)
    }
}

/// The outcome of [`Runtime::reserve_and_commit_viewing`].
#[cfg(all(test, feature = "native"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ViewingAdmission {
    Admitted,
    ParentalRequired(Target),
    CapacityFull,
}

#[cfg(all(test, feature = "native"))]
impl Runtime {
    /// A start with nothing between the two phases, as the tests of one
    /// phase's effect on the other need it: reserve, then commit, and the
    /// caller's release when the commit is refused (what a caller does,
    /// `iptv-presentation`'s tune and the app's). Test-only: the shipped code
    /// has no such call.
    pub(crate) fn reserve_and_commit_viewing(
        &self,
        surface: usize,
        source: Option<(iptv_library::SourceId, &str)>,
        live: bool,
        target: Option<&Target>,
        leaving: Option<&Target>,
        grant: Option<VerifiedGrant>,
    ) -> ViewingAdmission {
        let request = ViewingRequest {
            surface,
            source,
            kind: if live {
                ViewingKind::Live
            } else {
                ViewingKind::Archive
            },
            target,
        };
        match self.reserve_viewing_for(&request, grant.as_ref()) {
            Reserved::ParentalRequired(target) => ViewingAdmission::ParentalRequired(target),
            Reserved::CapacityFull => ViewingAdmission::CapacityFull,
            Reserved::Held(held) => match self.commit_viewing(held, &request, grant, leaving) {
                Ok(_) => ViewingAdmission::Admitted,
                Err(Refused::ParentalRequired(target)) => {
                    self.release_viewing_reservation(held);
                    ViewingAdmission::ParentalRequired(target)
                }
                // Not reachable here: nothing runs between the two calls.
                Err(Refused::Superseded) => ViewingAdmission::CapacityFull,
            },
        }
    }
}
