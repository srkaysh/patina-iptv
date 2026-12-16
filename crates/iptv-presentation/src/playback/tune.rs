//! The live tune workflow as a pure state machine (a pilot).
//!
//! One window's tune state: the generation counters that retire stale
//! tickets, the session parked so a refusal or cancel can restore it, and
//! the Sports work holding a staged reservation. [`TuneState::step`] takes an
//! [`Event`] and returns the [`Effect`]s the caller carries out, in order.
//! It reads no store, runtime, clock or owner: facts arrive as event
//! fields, and an effect's answer comes back as another event.
//!
//! Callers report what happened or what the viewer wants, with the facts
//! they own; they never say whether to park, restore or resume. The order
//! this type fixes, once: retire the staged work (releasing its
//! reservation), advance the generation, then exactly one of start a new
//! tune, restore the parked session, or keep it parked.

/// A staged viewing reservation: its revision, and the main session it
/// displaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stage {
    pub revision: u64,
    pub prior: u64,
}

/// What kind of tune the work is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The viewer chose it.
    Select,
    /// A transport refresh that needs the viewer's approval again.
    Reauthorize,
    /// A transport refresh that does not.
    Retry,
}

/// Sports work waiting on admission, as data: the closure stays with its
/// owner. `ticket` is the generation it was issued at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Work {
    pub ticket: u64,
    /// On the main surface (not an auxiliary tile).
    pub main: bool,
    pub kind: Kind,
    pub stage: Option<Stage>,
}

/// Why pending work ended: a fact the caller knows, not a choice of path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Another tune replaced it: a newer choice takes over any parked
    /// session, so this retirement restores nothing.
    Replaced,
    /// The viewer left or the requesting feature went off (Back, a hub
    /// closing, Sports disabled): only a choice the viewer made ends.
    UserLeft,
    /// Admission refused it, or the choice no longer resolves.
    Refused { ticket: u64 },
    /// A switch delay was cancelled before anything started.
    DelayCancelled {
        ticket: u64,
        waiting_for_admission: bool,
        main_session: Option<u64>,
    },
    /// Its admission finished after it stopped being the current choice.
    Late(Stage),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The viewer wants to watch a channel. `already_starting`: it is the
    /// channel already starting, so its choice stays.
    Watch { already_starting: bool },
    /// A tune is requested (a Sports watch, a menu Watch, a reopen).
    Request,
    /// Sports holds work waiting on admission.
    Hold(Work),
    /// A staged reservation was installed for the held work. The stage now
    /// owns restoring the prior session.
    Staged { ticket: u64, stage: Stage },
    /// That work finished (admitted or ended elsewhere): the machine forgets
    /// it. `slot0`: it used the main slot, so waiting tile prompts wake.
    Forget { ticket: u64, slot0: bool },
    /// Admission of the work was rejected. `current`: it was still the
    /// viewer's choice, so its stage releases or its parked session resumes.
    Rejected {
        ticket: u64,
        current: bool,
        slot0: bool,
    },
    /// A choice was withdrawn before any work was held (a retired tile, a
    /// choice whose channel vanished while a connection closed).
    Withdrawn { auxiliary: bool },
    /// A tune continues after a wait (a guide page, a capacity wait): a
    /// new generation, the same origin.
    Continue,
    /// A tile is requested: a new auxiliary generation.
    NextAuxiliary,
    /// A transport refresh on the main surface wants a ticket.
    /// `starting`: the ticket the player is still starting, if any.
    Reopen {
        kind: Kind,
        main_session: Option<u64>,
        waiting_for_admission: bool,
        starting: Option<u64>,
    },
    /// A replacement owns the next open: remember which transport to
    /// restore if the viewer cancels or admission fails, unless the stage
    /// already owns that.
    DeferReauthorization { session: u64 },
    /// Pending work ended for `why`; `main_session` is the session on the
    /// main surface, if any.
    PendingEnded { why: Why, main_session: Option<u64> },
    /// Back on a tune. `displaced`: a later tune already owns the surface
    /// (a fact), so the session parked for it stays parked.
    Back { ticket: u64, displaced: bool },
    /// The viewer zapped back to the channel on screen, or the zap target
    /// did not commit.
    ReturnedToCurrent,
    /// A host reopen that needs approval again found the main surface
    /// waiting for admission.
    ReopenWhileWaiting { main_session: Option<u64> },
    /// A staged reservation, or a playback that started, now owns the
    /// main surface.
    SurfaceOwned,
    /// A VOD or a recording started on the main surface.
    OnDemandStarted,
    /// The main surface was closed.
    SurfaceClosed,
    /// The runtime's answer to [`Effect::ReleaseStage`], tagged with the
    /// reservation revision it answers. Stale answers are ignored.
    StageReleased { revision: u64, released: bool },
    /// The interpreter could not resolve the prior channel (gone, locked
    /// or retagged) for [`Effect::RestorePriorChannel`].
    PriorChannelUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Retire the player's provisional selection.
    SupersedeSelection,
    /// Cancel the Sports preview's stream resolution.
    CancelStreamResolution,
    /// Release the reservation; the answer returns as
    /// [`Event::StageReleased`].
    ReleaseStage(Stage),
    /// Restore a session the surface may still show. The interpreter
    /// checks the session again before opening.
    ResumeParked(u64),
    /// Restore a session now (a late admission).
    RestoreNow(u64),
    /// TuneState the channel playing before the choice, if it is still allowed;
    /// otherwise answer [`Event::PriorChannelUnavailable`].
    RestorePriorChannel,
    /// Stop the main surface: nothing may play there.
    StopMainSurface,
    WakeDeferredTilePrompts,
    /// The generation a new tune carries.
    Issued(u64),
    /// The generation a tile's tune carries.
    AuxiliaryIssued(u64),
    /// A refresh may proceed under this ticket.
    Reopened(u64),
    /// Tell the player a selection was requested (main surface).
    RequestSelection(u64),
    /// Tell the player the selection was cancelled.
    CancelSelection(u64),
}

/// How a retirement ends once the stage is released.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Ending {
    /// Restore the parked session after advancing.
    restore: bool,
    /// Back displaced by a later tune: the prior channel follows.
    prior: bool,
    /// Playback left live: nothing may restore a parked session over it.
    leave: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Waiting {
    /// Retiring `work`: park its prior session if the reservation was
    /// still ours, advance, then restore if asked.
    Retire { work: Work, end: Ending },
    /// Restore the prior session now if the reservation was still ours.
    Now(Stage),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TuneState {
    /// The main surface also retires the player's provisional selection.
    surface0: bool,
    epoch: u64,
    auxiliary: u64,
    /// The ticket the current tune continues.
    origin: u64,
    parked: Option<u64>,
    pending: Option<Work>,
    /// An effect whose answer the next transition needs.
    waiting: Option<Waiting>,
    /// Back displaced by a later tune is waiting on the prior channel.
    prior: bool,
}

impl TuneState {
    pub fn new(surface0: bool) -> Self {
        Self {
            surface0,
            epoch: 0,
            auxiliary: 0,
            origin: 0,
            parked: None,
            pending: None,
            waiting: None,
            prior: false,
        }
    }

    /// Whether `ticket` is the generation now current.
    pub fn is_current(&self, ticket: u64) -> bool {
        ticket != 0 && self.epoch == ticket
    }

    /// Whether `ticket` is the current tune's own origin.
    pub fn continues(&self, ticket: u64) -> bool {
        self.origin == ticket
    }

    /// Whether the work is still the one the viewer chose last.
    pub fn is_original(&self, work: &Work) -> bool {
        if work.main {
            self.continues(work.ticket) && self.is_current(work.ticket)
        } else {
            work.ticket != 0 && self.auxiliary == work.ticket
        }
    }

    /// Whether the auxiliary (tile) generation is `ticket`.
    pub fn auxiliary_current(&self, ticket: u64) -> bool {
        ticket != 0 && self.auxiliary == ticket
    }

    /// The main surface's pending work, if it is still the viewer's choice.
    pub fn main_request(&self) -> Option<Work> {
        self.pending
            .filter(|work| work.main && self.is_original(work))
    }

    /// The parked session, if one waits to be restored.
    pub fn parked(&self) -> Option<u64> {
        self.parked
    }

    pub fn pending(&self) -> Option<Work> {
        self.pending
    }

    fn bump(counter: &mut u64) -> u64 {
        *counter = counter.wrapping_add(1).max(1);
        *counter
    }

    fn advance(&mut self, out: &mut Vec<Effect>) -> u64 {
        if self.surface0 {
            out.push(Effect::SupersedeSelection);
        }
        self.issue(out)
    }

    fn issue(&mut self, out: &mut Vec<Effect>) -> u64 {
        Self::bump(&mut self.auxiliary);
        let ticket = Self::bump(&mut self.epoch);
        self.origin = ticket;
        self.prior = false;
        out.push(Effect::Issued(ticket));
        ticket
    }

    fn resume_parked(&mut self, out: &mut Vec<Effect>) {
        if let Some(session) = self.parked.take() {
            out.push(Effect::ResumeParked(session));
        }
    }

    /// Takes the pending work `matches` selects, if it is still original.
    /// `None`: nothing ended. `Some(waits)`: it ended, and `waits` says the
    /// rest of the sequence waits for the runtime's answer to the stage
    /// release.
    fn retire(
        &mut self,
        matches: impl Fn(&Work) -> bool,
        end: Ending,
        main_session: Option<u64>,
        out: &mut Vec<Effect>,
    ) -> Option<bool> {
        let Some(work) = self
            .pending
            .filter(|work| matches(work) && self.is_original(work))
        else {
            return None;
        };
        self.pending = None;
        out.push(Effect::CancelStreamResolution);
        if let Some(stage) = work.stage {
            self.waiting = Some(Waiting::Retire { work, end });
            out.push(Effect::ReleaseStage(stage));
            return Some(true);
        }
        if work.main
            && work.kind == Kind::Reauthorize
            && let Some(session) = main_session
        {
            // A new choice interrupted the host's only resume.
            self.parked = Some(session);
        }
        self.finish_retire(work, end, out);
        Some(false)
    }

    fn finish_retire(&mut self, work: Work, end: Ending, out: &mut Vec<Effect>) {
        if work.main {
            self.advance(out);
        } else {
            Self::bump(&mut self.auxiliary);
        }
        if end.restore && work.main {
            self.resume_parked(out);
        }
        if end.leave {
            self.parked = None;
        }
        out.push(Effect::WakeDeferredTilePrompts);
        if end.prior {
            self.prior = true;
            out.push(Effect::RestorePriorChannel);
        }
    }

    /// Applies `event` and returns the effects to carry out, in order.
    pub fn step(&mut self, event: Event) -> Vec<Effect> {
        let mut out = Vec::new();
        match event {
            Event::Watch { already_starting } => {
                if self.surface0 && already_starting {
                    return out;
                }
                // Retire the stage while its ticket is still valid. A stage
                // release carries the advance with it, once answered.
                let waits = self.surface0
                    && self.retire(|_| true, Ending::default(), None, &mut out) == Some(true);
                if !waits {
                    self.advance(&mut out);
                }
            }
            Event::Request => {
                let waits = self.surface0
                    && self.retire(|_| true, Ending::default(), None, &mut out) == Some(true);
                if !waits {
                    let ticket = self.issue(&mut out);
                    if self.surface0 {
                        out.push(Effect::RequestSelection(ticket));
                    }
                }
            }
            Event::Hold(work) => self.pending = Some(work),
            Event::Staged { ticket, stage } => {
                if let Some(work) = self.pending.as_mut().filter(|w| w.ticket == ticket) {
                    work.stage = Some(stage);
                    // The reservation now owns restoration of this session.
                    self.parked = None;
                }
            }
            Event::Forget { ticket, slot0 } => {
                if self.pending.is_some_and(|work| work.ticket == ticket) {
                    self.pending = None;
                    if slot0 {
                        out.push(Effect::WakeDeferredTilePrompts);
                    }
                }
            }
            Event::Rejected {
                ticket,
                current,
                slot0,
            } => {
                let taken = self.pending.filter(|work| work.ticket == ticket);
                if taken.is_some() {
                    self.pending = None;
                    if slot0 {
                        out.push(Effect::WakeDeferredTilePrompts);
                    }
                }
                if current {
                    out.push(Effect::CancelSelection(ticket));
                    if let Some(work) = taken {
                        if let Some(stage) = work.stage {
                            self.waiting = Some(Waiting::Now(stage));
                            out.push(Effect::ReleaseStage(stage));
                        } else if work.main {
                            self.resume_parked(&mut out);
                        }
                    }
                }
            }
            Event::Withdrawn { auxiliary } => {
                if auxiliary {
                    Self::bump(&mut self.auxiliary);
                } else {
                    self.advance(&mut out);
                }
            }
            Event::Continue => {
                let ticket = Self::bump(&mut self.epoch);
                out.push(Effect::Issued(ticket));
            }
            Event::NextAuxiliary => {
                let ticket = Self::bump(&mut self.auxiliary);
                out.push(Effect::AuxiliaryIssued(ticket));
            }
            Event::Reopen {
                kind,
                main_session,
                waiting_for_admission,
                starting,
            } => {
                if waiting_for_admission {
                    if kind == Kind::Reauthorize
                        && let Some(session) = main_session
                    {
                        self.parked = Some(session);
                    }
                } else if let Some(ticket) = starting {
                    // A transport refresh must not displace the viewer's
                    // next choice: keep the original ticket if still starting.
                    if self.continues(ticket) && self.is_current(ticket) {
                        out.push(Effect::Reopened(ticket));
                    }
                } else {
                    let ticket = self.issue(&mut out);
                    out.push(Effect::Reopened(ticket));
                }
            }
            Event::DeferReauthorization { session } => {
                if let Some(work) = self.main_request()
                    && work.stage.is_none()
                {
                    self.parked = Some(session);
                }
            }
            Event::PendingEnded { why, main_session } => match why {
                Why::Replaced => {
                    self.retire(|_| true, Ending::default(), main_session, &mut out);
                }
                Why::UserLeft => {
                    self.retire(
                        |w| w.kind == Kind::Select,
                        Ending {
                            restore: true,
                            ..Ending::default()
                        },
                        main_session,
                        &mut out,
                    );
                }
                Why::Refused { ticket } => {
                    if self.continues(ticket) {
                        self.advance(&mut out);
                        self.resume_parked(&mut out);
                    }
                }
                Why::DelayCancelled {
                    ticket,
                    waiting_for_admission,
                    main_session,
                } => {
                    // A PIN or an admission in progress owns its outcome.
                    if self.parked.is_some()
                        && self.parked == main_session
                        && !waiting_for_admission
                        && self.is_current(ticket)
                    {
                        self.resume_parked(&mut out);
                    }
                }
                Why::Late(stage) => {
                    self.waiting = Some(Waiting::Now(stage));
                    out.push(Effect::ReleaseStage(stage));
                }
            },
            Event::Back { ticket, displaced } => {
                if self.continues(ticket) {
                    let restore = !displaced;
                    if self
                        .retire(
                            |w| w.ticket == ticket,
                            Ending {
                                restore,
                                prior: displaced,
                                ..Ending::default()
                            },
                            None,
                            &mut out,
                        )
                        .is_none()
                    {
                        self.advance(&mut out);
                        if restore {
                            self.resume_parked(&mut out);
                        }
                        if displaced {
                            self.prior = true;
                            out.push(Effect::RestorePriorChannel);
                        }
                    }
                }
            }
            Event::ReturnedToCurrent => self.resume_parked(&mut out),
            Event::ReopenWhileWaiting { main_session } => {
                if let Some(session) = main_session {
                    self.parked = Some(session);
                }
            }
            Event::SurfaceOwned => self.parked = None,
            Event::OnDemandStarted | Event::SurfaceClosed => {
                // Playback leaves live: retire the main surface's staged
                // work with the tune (its inspection and preview resolution
                // end), advance, and drop the parked resume, which nothing
                // may restore over the new content.
                let end = Ending {
                    leave: true,
                    ..Ending::default()
                };
                let waits =
                    self.surface0 && self.retire(|_| true, end, None, &mut out) == Some(true);
                if !waits {
                    self.advance(&mut out);
                    self.parked = None;
                }
            }
            Event::StageReleased { revision, released } => match self.waiting {
                Some(Waiting::Retire { work, end })
                    if work.stage.is_some_and(|s| s.revision == revision) =>
                {
                    self.waiting = None;
                    if released && let Some(stage) = work.stage {
                        self.parked = Some(stage.prior);
                    }
                    if self.continues(work.ticket) {
                        self.finish_retire(work, end, &mut out);
                    } else {
                        // A newer tune already took over: it owns the
                        // generation and the resume.
                        out.push(Effect::WakeDeferredTilePrompts);
                    }
                }
                Some(Waiting::Now(stage)) if stage.revision == revision => {
                    self.waiting = None;
                    if released {
                        out.push(Effect::RestoreNow(stage.prior));
                    }
                }
                _ => {}
            },
            Event::PriorChannelUnavailable => {
                if std::mem::take(&mut self.prior) {
                    out.push(Effect::StopMainSurface);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAGE: Stage = Stage {
        revision: 7,
        prior: 11,
    };

    fn work(ticket: u64, kind: Kind, stage: Option<Stage>) -> Work {
        Work {
            ticket,
            main: true,
            kind,
            stage,
        }
    }

    fn issued(effects: &[Effect]) -> u64 {
        effects
            .iter()
            .find_map(|e| match e {
                Effect::Issued(ticket) => Some(*ticket),
                _ => None,
            })
            .expect("a ticket was issued")
    }

    /// A main-surface tune with one issued ticket and staged Sports work.
    fn staged() -> (TuneState, u64) {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request));
        tune.step(Event::Hold(work(ticket, Kind::Select, Some(STAGE))));
        (tune, ticket)
    }

    fn ended(why: Why) -> Event {
        Event::PendingEnded {
            why,
            main_session: None,
        }
    }

    fn released(released: bool) -> Event {
        Event::StageReleased {
            revision: STAGE.revision,
            released,
        }
    }

    fn resumes(effects: &[Effect], session: u64) -> usize {
        effects
            .iter()
            .filter(|e| **e == Effect::ResumeParked(session))
            .count()
    }

    #[test]
    fn watching_issues_a_current_ticket_and_supersedes_a_provisional_start() {
        let mut tune = TuneState::new(true);
        let effects = tune.step(Event::Watch {
            already_starting: false,
        });
        let ticket = issued(&effects);
        assert!(tune.is_current(ticket) && tune.continues(ticket));
        assert_eq!(effects.first(), Some(&Effect::SupersedeSelection));
        let next = issued(&tune.step(Event::Request));
        assert_ne!(next, ticket);
        assert!(!tune.is_current(ticket), "the older ticket is stale");
    }

    #[test]
    fn a_tile_never_supersedes_the_main_selection() {
        let mut tune = TuneState::new(false);
        let effects = tune.step(Event::Watch {
            already_starting: false,
        });
        assert!(!effects.contains(&Effect::SupersedeSelection));
    }

    #[test]
    fn watching_the_channel_already_starting_keeps_its_choice() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request));
        assert!(
            tune.step(Event::Watch {
                already_starting: true
            })
            .is_empty()
        );
        assert!(tune.is_current(ticket));
    }

    #[test]
    fn a_replaced_stage_parks_the_prior_session_and_restores_nothing() {
        let (mut tune, ticket) = staged();
        let effects = tune.step(ended(Why::Replaced));
        // Stream resolution cancelled, then the release, then nothing until
        // the runtime answers.
        assert_eq!(
            effects,
            [Effect::CancelStreamResolution, Effect::ReleaseStage(STAGE)]
        );
        let after = tune.step(released(true));
        assert_eq!(tune.parked(), Some(STAGE.prior));
        assert_eq!(resumes(&after, STAGE.prior), 0);
        assert!(!tune.is_current(ticket), "the generation moved on");
        assert!(after.contains(&Effect::WakeDeferredTilePrompts));
    }

    #[test]
    fn leaving_staged_work_restores_the_prior_session_exactly_once() {
        let (mut tune, _) = staged();
        tune.step(ended(Why::UserLeft));
        let after = tune.step(released(true));
        assert_eq!(resumes(&after, STAGE.prior), 1);
        assert_eq!(tune.parked(), None);
        assert!(
            tune.step(Event::ReturnedToCurrent).is_empty(),
            "a second restore finds nothing parked"
        );
    }

    #[test]
    fn a_reservation_already_released_parks_and_restores_nothing() {
        let (mut tune, _) = staged();
        tune.step(ended(Why::UserLeft));
        let after = tune.step(released(false));
        assert_eq!(tune.parked(), None);
        assert_eq!(resumes(&after, STAGE.prior), 0);
    }

    #[test]
    fn a_stale_release_answer_is_ignored() {
        let (mut tune, _) = staged();
        tune.step(ended(Why::UserLeft));
        let other = Event::StageReleased {
            revision: STAGE.revision + 1,
            released: true,
        };
        assert!(tune.step(other).is_empty());
        assert_eq!(tune.parked(), None, "nothing parked by another answer");
        // The real answer still completes the retirement.
        assert_eq!(resumes(&tune.step(released(true)), STAGE.prior), 1);
        // A repeated answer finds nothing waiting.
        assert!(tune.step(released(true)).is_empty());
    }

    #[test]
    fn an_answer_after_a_newer_tune_took_over_restores_nothing() {
        let (mut tune, _) = staged();
        tune.step(ended(Why::UserLeft));
        let newer = issued(&tune.step(Event::Request));
        let after = tune.step(released(true));
        assert!(
            tune.is_current(newer),
            "the newer tune keeps its generation"
        );
        assert_eq!(resumes(&after, STAGE.prior), 0);
        assert_eq!(
            tune.parked(),
            Some(STAGE.prior),
            "it stays parked for the newer tune"
        );
    }

    #[test]
    fn a_new_request_retires_the_staged_work_it_replaces() {
        let (mut tune, ticket) = staged();
        let effects = tune.step(Event::Request);
        assert!(effects.contains(&Effect::ReleaseStage(STAGE)));
        assert!(!effects.iter().any(|e| matches!(e, Effect::Issued(_))));
        let after = tune.step(released(true));
        let next = issued(&after);
        assert!(tune.is_current(next) && !tune.is_current(ticket));
        assert_eq!(tune.parked(), Some(STAGE.prior), "parked for the new tune");
        assert_eq!(resumes(&after, STAGE.prior), 0);
    }

    #[test]
    fn a_stale_retirement_ends_nothing() {
        let mut tune = TuneState::new(true);
        let old = issued(&tune.step(Event::Request));
        tune.step(Event::Request); // a newer choice
        tune.step(Event::Hold(work(old, Kind::Select, Some(STAGE))));
        // The held work belongs to the older choice, so nothing is released.
        assert!(tune.step(ended(Why::UserLeft)).is_empty());
        assert!(tune.pending().is_some());
    }

    #[test]
    fn a_leaving_viewer_ends_only_a_choice_not_a_refresh() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request));
        tune.step(Event::Hold(work(ticket, Kind::Retry, None)));
        assert!(tune.step(ended(Why::UserLeft)).is_empty());
        assert!(tune.pending().is_some(), "a refresh is not a choice");
    }

    #[test]
    fn an_interrupted_reauthorization_parks_the_session_on_screen() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request));
        tune.step(Event::Hold(work(ticket, Kind::Reauthorize, None)));
        tune.step(Event::PendingEnded {
            why: Why::Replaced,
            main_session: Some(5),
        });
        assert_eq!(tune.parked(), Some(5));
    }

    #[test]
    fn back_restores_unless_a_later_tune_displaced_it() {
        for (displaced, restores) in [(false, 1), (true, 0)] {
            let mut tune = TuneState::new(true);
            let ticket = issued(&tune.step(Event::Request));
            tune.step(Event::ReopenWhileWaiting {
                main_session: Some(3),
            });
            let effects = tune.step(Event::Back { ticket, displaced });
            assert_eq!(resumes(&effects, 3), restores, "displaced={displaced}");
            assert_eq!(
                effects.contains(&Effect::RestorePriorChannel),
                displaced,
                "the prior channel follows only a displaced Back"
            );
            assert!(!tune.is_current(ticket));
        }
    }

    #[test]
    fn a_displaced_back_that_finds_no_prior_channel_stops_the_surface() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request));
        tune.step(Event::Back {
            ticket,
            displaced: true,
        });
        assert_eq!(
            tune.step(Event::PriorChannelUnavailable),
            [Effect::StopMainSurface]
        );
        assert!(
            tune.step(Event::PriorChannelUnavailable).is_empty(),
            "asked once, answered once"
        );
    }

    #[test]
    fn a_new_tune_cancels_the_wait_for_the_prior_channel() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request));
        tune.step(Event::Back {
            ticket,
            displaced: true,
        });
        tune.step(Event::Request);
        assert!(tune.step(Event::PriorChannelUnavailable).is_empty());
    }

    #[test]
    fn back_on_a_replaced_tune_does_nothing() {
        let mut tune = TuneState::new(true);
        let old = issued(&tune.step(Event::Request));
        tune.step(Event::ReopenWhileWaiting {
            main_session: Some(3),
        });
        tune.step(Event::Request);
        assert!(
            tune.step(Event::Back {
                ticket: old,
                displaced: false
            })
            .is_empty()
        );
        assert_eq!(tune.parked(), Some(3), "the newer tune owns the resume");
    }

    #[test]
    fn back_with_staged_work_releases_it_and_restores_once() {
        let (mut tune, ticket) = staged();
        let effects = tune.step(Event::Back {
            ticket,
            displaced: false,
        });
        assert!(effects.contains(&Effect::ReleaseStage(STAGE)));
        assert_eq!(resumes(&effects, STAGE.prior), 0, "not before the answer");
        assert_eq!(resumes(&tune.step(released(true)), STAGE.prior), 1);
    }

    #[test]
    fn a_refusal_restores_only_for_the_tune_it_belongs_to() {
        let mut tune = TuneState::new(true);
        let old = issued(&tune.step(Event::Request));
        let new = issued(&tune.step(Event::Request));
        tune.step(Event::ReopenWhileWaiting {
            main_session: Some(9),
        });
        assert!(tune.step(ended(Why::Refused { ticket: old })).is_empty());
        let effects = tune.step(ended(Why::Refused { ticket: new }));
        assert_eq!(resumes(&effects, 9), 1);
    }

    #[test]
    fn a_cancelled_delay_restores_only_when_nothing_else_owns_the_outcome() {
        let delay = |ticket, waiting_for_admission, main_session| {
            ended_with(Why::DelayCancelled {
                ticket,
                waiting_for_admission,
                main_session,
            })
        };
        fn ended_with(why: Why) -> Event {
            Event::PendingEnded {
                why,
                main_session: None,
            }
        }
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request));
        tune.step(Event::ReopenWhileWaiting {
            main_session: Some(2),
        });
        // A PIN or admission in progress owns its own outcome.
        assert!(tune.step(delay(ticket, true, Some(2))).is_empty());
        // The parked session is no longer on screen.
        assert!(tune.step(delay(ticket, false, Some(8))).is_empty());
        // The delay belonged to an older choice.
        assert!(tune.step(delay(ticket + 1, false, Some(2))).is_empty());
        assert_eq!(resumes(&tune.step(delay(ticket, false, Some(2))), 2), 1);
    }

    #[test]
    fn a_late_admission_restores_now_only_if_the_reservation_was_ours() {
        for (answer, restores) in [(true, true), (false, false)] {
            let mut tune = TuneState::new(true);
            let effects = tune.step(ended(Why::Late(STAGE)));
            assert_eq!(effects, [Effect::ReleaseStage(STAGE)]);
            let after = tune.step(released(answer));
            assert_eq!(after.contains(&Effect::RestoreNow(STAGE.prior)), restores);
        }
    }

    #[test]
    fn a_surface_taken_over_clears_the_parked_session() {
        let mut tune = TuneState::new(true);
        tune.step(Event::ReopenWhileWaiting {
            main_session: Some(4),
        });
        tune.step(Event::SurfaceOwned);
        assert!(tune.step(Event::ReturnedToCurrent).is_empty());
    }

    #[test]
    fn leaving_live_retires_staged_work_drops_the_parked_resume_and_restores_nothing() {
        // The oracle is `sports_tune`'s `stopping_playback_retires_a_staged_sports_choice`
        // and `starting_on_demand_playback_retires_a_staged_sports_choice`.
        for event in [Event::OnDemandStarted, Event::SurfaceClosed] {
            let (mut tune, ticket) = staged();
            let effects = tune.step(event);
            assert_eq!(
                effects,
                [Effect::CancelStreamResolution, Effect::ReleaseStage(STAGE)]
            );
            let after = tune.step(released(true));
            assert!(
                tune.pending().is_none(),
                "no pending work outlives the stage"
            );
            assert_eq!(
                tune.parked(),
                None,
                "no parked game resumes over the content"
            );
            assert_eq!(resumes(&after, STAGE.prior), 0);
            assert!(!tune.is_current(ticket));
        }
    }

    #[test]
    fn leaving_live_without_staged_work_only_advances_and_drops_the_parked_resume() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request));
        tune.step(Event::ReopenWhileWaiting {
            main_session: Some(6),
        });
        let effects = tune.step(Event::SurfaceClosed);
        assert!(!effects.iter().any(|e| matches!(e, Effect::ReleaseStage(_))));
        assert_eq!(tune.parked(), None);
        assert!(!tune.is_current(ticket));
    }

    #[test]
    fn a_tile_leaving_live_advances_without_touching_the_main_stage() {
        let mut tune = TuneState::new(false);
        tune.step(Event::ReopenWhileWaiting {
            main_session: Some(6),
        });
        let effects = tune.step(Event::SurfaceClosed);
        assert!(!effects.contains(&Effect::SupersedeSelection));
        assert_eq!(tune.parked(), None);
    }

    #[test]
    fn a_retired_tile_moves_only_the_auxiliary_generation() {
        let mut tune = TuneState::new(true);
        let main = issued(&tune.step(Event::Request));
        // The auxiliary counter stands at 1 after that one issue.
        tune.step(Event::Hold(Work {
            ticket: 1,
            main: false,
            kind: Kind::Select,
            stage: None,
        }));
        let effects = tune.step(ended(Why::UserLeft));
        assert!(effects.contains(&Effect::WakeDeferredTilePrompts));
        assert!(tune.is_current(main), "the main generation is untouched");
        assert!(tune.pending().is_none());
    }

    #[test]
    fn a_staged_reservation_owns_restoration_so_nothing_stays_parked() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request));
        tune.step(Event::Hold(work(ticket, Kind::Select, None)));
        tune.step(Event::ReopenWhileWaiting {
            main_session: Some(4),
        });
        tune.step(Event::Staged {
            ticket,
            stage: STAGE,
        });
        assert_eq!(tune.parked(), None);
        assert_eq!(tune.pending().and_then(|w| w.stage), Some(STAGE));
        // A stage for other work installs nothing.
        let mut other = TuneState::new(true);
        other.step(Event::Staged {
            ticket: 9,
            stage: STAGE,
        });
        assert!(other.pending().is_none());
    }

    #[test]
    fn finishing_work_forgets_it_and_wakes_prompts_only_for_the_main_slot() {
        for (slot0, wakes) in [(true, true), (false, false)] {
            let mut tune = TuneState::new(true);
            let ticket = issued(&tune.step(Event::Request));
            tune.step(Event::Hold(work(ticket, Kind::Select, None)));
            let effects = tune.step(Event::Forget { ticket, slot0 });
            assert!(tune.pending().is_none());
            assert_eq!(effects.contains(&Effect::WakeDeferredTilePrompts), wakes);
        }
        // Another ticket's finish leaves held work alone.
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request));
        tune.step(Event::Hold(work(ticket, Kind::Select, None)));
        tune.step(Event::Forget {
            ticket: ticket + 1,
            slot0: true,
        });
        assert!(tune.pending().is_some());
    }

    #[test]
    fn a_rejected_current_choice_with_a_stage_restores_the_prior_session_now() {
        let (mut tune, ticket) = staged();
        let effects = tune.step(Event::Rejected {
            ticket,
            current: true,
            slot0: true,
        });
        assert_eq!(
            effects,
            [
                Effect::WakeDeferredTilePrompts,
                Effect::CancelSelection(ticket),
                Effect::ReleaseStage(STAGE)
            ]
        );
        let after = tune.step(released(true));
        assert!(after.contains(&Effect::RestoreNow(STAGE.prior)));
        assert!(tune.pending().is_none());
    }

    #[test]
    fn a_rejected_current_choice_without_a_stage_resumes_the_parked_session() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request));
        tune.step(Event::Hold(work(ticket, Kind::Select, None)));
        tune.step(Event::ReopenWhileWaiting {
            main_session: Some(8),
        });
        let effects = tune.step(Event::Rejected {
            ticket,
            current: true,
            slot0: true,
        });
        assert_eq!(resumes(&effects, 8), 1);
    }

    #[test]
    fn a_rejected_choice_that_is_no_longer_current_only_forgets_its_work() {
        let (mut tune, ticket) = staged();
        let effects = tune.step(Event::Rejected {
            ticket,
            current: false,
            slot0: true,
        });
        assert_eq!(effects, [Effect::WakeDeferredTilePrompts]);
        assert!(tune.pending().is_none());
        assert!(tune.step(released(true)).is_empty(), "nothing waits");
    }

    #[test]
    fn a_withdrawn_choice_moves_only_the_generation_it_names() {
        let mut tune = TuneState::new(true);
        let main = issued(&tune.step(Event::Request));
        let effects = tune.step(Event::Withdrawn { auxiliary: true });
        assert!(effects.is_empty());
        assert!(tune.is_current(main), "the main generation is untouched");
        let effects = tune.step(Event::Withdrawn { auxiliary: false });
        assert_eq!(effects.first(), Some(&Effect::SupersedeSelection));
        assert!(!tune.is_current(main));
    }

    #[test]
    fn continuing_a_tune_after_a_wait_keeps_its_origin() {
        let mut tune = TuneState::new(true);
        let origin = issued(&tune.step(Event::Request));
        let next = issued(&tune.step(Event::Continue));
        assert_ne!(next, origin);
        assert!(tune.is_current(next) && tune.continues(origin));
        assert!(!tune.is_current(origin), "the earlier ticket is stale");
    }

    #[test]
    fn a_tile_request_issues_an_auxiliary_generation_only() {
        let mut tune = TuneState::new(true);
        let main = issued(&tune.step(Event::Request));
        let effects = tune.step(Event::NextAuxiliary);
        let [Effect::AuxiliaryIssued(ticket)] = effects[..] else {
            panic!("one auxiliary ticket: {effects:?}");
        };
        assert!(tune.auxiliary_current(ticket));
        assert!(tune.is_current(main));
    }

    #[test]
    fn a_refresh_keeps_the_ticket_still_starting_and_never_displaces_a_newer_choice() {
        let reopen = |starting, waiting| Event::Reopen {
            kind: Kind::Reauthorize,
            main_session: Some(2),
            waiting_for_admission: waiting,
            starting,
        };
        let mut tune = TuneState::new(true);
        let old = issued(&tune.step(Event::Request));
        let new = issued(&tune.step(Event::Request));
        // The ticket the player still starts is not the original any more.
        assert!(tune.step(reopen(Some(old), false)).is_empty());
        assert_eq!(tune.step(reopen(Some(new), false)), [Effect::Reopened(new)]);
        // Nothing starting: the refresh takes a fresh ticket.
        let effects = tune.step(reopen(None, false));
        let fresh = issued(&effects);
        assert_eq!(effects.last(), Some(&Effect::Reopened(fresh)));
        assert!(tune.is_current(fresh));
    }

    #[test]
    fn a_refresh_while_admission_waits_parks_the_session_and_gets_no_ticket() {
        let mut tune = TuneState::new(true);
        let effects = tune.step(Event::Reopen {
            kind: Kind::Reauthorize,
            main_session: Some(2),
            waiting_for_admission: true,
            starting: None,
        });
        assert!(effects.is_empty());
        assert_eq!(tune.parked(), Some(2));
        // A retry refresh parks nothing.
        let mut other = TuneState::new(true);
        other.step(Event::Reopen {
            kind: Kind::Retry,
            main_session: Some(2),
            waiting_for_admission: true,
            starting: None,
        });
        assert_eq!(other.parked(), None);
    }

    #[test]
    fn deferring_a_reauthorization_parks_only_before_a_reservation() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request));
        tune.step(Event::Hold(work(ticket, Kind::Reauthorize, None)));
        tune.step(Event::DeferReauthorization { session: 3 });
        assert_eq!(tune.parked(), Some(3));
        let (mut staged_tune, _) = staged();
        staged_tune.step(Event::DeferReauthorization { session: 3 });
        assert_eq!(staged_tune.parked(), None, "the stage already owns it");
        // Without a main request there is nothing to defer.
        let mut idle = TuneState::new(true);
        idle.step(Event::DeferReauthorization { session: 3 });
        assert_eq!(idle.parked(), None);
    }

    #[test]
    fn a_main_request_asks_the_player_to_select_and_a_tile_does_not() {
        let mut main = TuneState::new(true);
        let effects = main.step(Event::Request);
        assert!(effects.contains(&Effect::RequestSelection(issued(&effects))));
        let mut tile = TuneState::new(false);
        let effects = tile.step(Event::Request);
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::RequestSelection(_)))
        );
    }
}
