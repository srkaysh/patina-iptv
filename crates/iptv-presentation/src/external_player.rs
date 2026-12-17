//! External playback request identities and transfer targets.

use crate::lists::ListId;
use iptv_core::parental::Target;

/// What the external-player route does with a start: it took it, the caller
/// plays here instead, or the caller plays here and offers to reset the
/// group's missing player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Handled,
    Internal,
    MissingHandler(ListId),
}

/// How a start ends when it cannot go ahead as a handoff (its channel is not
/// in the group, or a lookup the handoff needs found nothing): a guide
/// archive choice is consumed, so it never falls through to the live channel;
/// a live start plays here.
#[must_use]
pub fn unresolved(archive_choice: bool) -> Outcome {
    if archive_choice {
        Outcome::Handled
    } else {
        Outcome::Internal
    }
}

/// Whether a handoff slot still holds the parental transfer of `target` once
/// another slot cleared: the pending handoff always, the active one only while
/// its session is open. Each slot is the target it holds, and for the active
/// one whether its session is open. The transfer ends when this is false.
#[must_use]
pub fn transfer_held(
    target: &Target,
    pending: Option<&Target>,
    active: Option<(&Target, bool)>,
) -> bool {
    pending == Some(target) || active.is_some_and(|(held, open)| held == target && open)
}

#[derive(Clone, PartialEq, Eq)]
pub struct Handoff {
    pub ticket: u64,
    pub target: Target,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct State {
    request: u64,
    pending: Option<Handoff>,
    active: Option<Handoff>,
}

impl State {
    pub fn request(&self) -> u64 {
        self.request
    }

    /// Invalidate async authorization and give the next request its identity.
    pub fn supersede(&mut self) {
        self.request = self.request.wrapping_add(1);
    }

    pub fn mark_pending(&mut self, ticket: u64, target: Target) {
        if ticket == self.request {
            self.pending = Some(Handoff { ticket, target });
        }
    }

    pub fn pending_target(&self) -> Option<&Target> {
        self.pending
            .as_ref()
            .filter(|pending| pending.ticket == self.request)
            .map(|pending| &pending.target)
    }

    /// Recover the affected target even when the request has been invalidated.
    pub fn clear_pending(&mut self, ticket: Option<u64>) -> Option<Target> {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| ticket.is_none_or(|ticket| ticket == pending.ticket))
        {
            self.pending.take().map(|pending| pending.target)
        } else {
            None
        }
    }

    pub fn activate(&mut self, handoff: Handoff) {
        if handoff.ticket == self.request {
            self.active = Some(handoff);
        }
    }

    pub fn active(&self) -> Option<&Handoff> {
        self.active.as_ref()
    }

    pub fn is_active(&self, ticket: u64) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.ticket == ticket)
    }

    pub fn clear_active(&mut self, ticket: u64) {
        if self.is_active(ticket) {
            self.active = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_handoff_cleanup_cannot_remove_its_replacement() {
        let mut state = State::default();
        let old = Target::live(1, "old");
        let new = Target::live(2, "new");
        state.mark_pending(0, old.clone());
        state.supersede();
        assert_eq!(state.pending_target(), None);
        assert_eq!(state.clear_pending(Some(0)), Some(old));
        state.mark_pending(1, new.clone());
        assert_eq!(state.clear_pending(Some(0)), None);
        state.activate(Handoff {
            ticket: 1,
            target: new.clone(),
        });
        state.clear_active(0);
        assert!(state.is_active(1));
        assert_eq!(state.pending_target(), Some(&new));
        state.supersede();
        state.activate(Handoff {
            ticket: 1,
            target: Target::live(3, "stale"),
        });
        assert_eq!(state.active().map(|active| &active.target), Some(&new));
    }
    #[test]
    fn an_unresolved_start_is_consumed_for_an_archive_choice_and_plays_here_for_live() {
        assert_eq!(unresolved(true), Outcome::Handled);
        assert_eq!(unresolved(false), Outcome::Internal);
    }

    #[test]
    fn the_transfer_is_held_by_a_pending_handoff_or_an_open_session_of_the_same_target() {
        let target = Target::live(1, "held");
        let other = Target::live(1, "other");
        let held = |pending: Option<&Target>, active: Option<(&Target, bool)>| {
            transfer_held(&target, pending, active)
        };
        assert!(!held(None, None));
        assert!(held(Some(&target), None));
        assert!(!held(Some(&other), None));
        assert!(held(None, Some((&target, true))));
        assert!(
            !held(None, Some((&target, false))),
            "a retired session holds nothing"
        );
        assert!(!held(None, Some((&other, true))));
        assert!(held(Some(&target), Some((&target, false))));
        assert!(held(Some(&other), Some((&target, true))));
    }
}
