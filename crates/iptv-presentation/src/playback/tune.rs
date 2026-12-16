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
    /// The surface the reservation is on. Only the main surface (0) parks
    /// or restores a session; a tile's reservation is only released.
    pub surface: usize,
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
    /// The surface its ticket belongs to: the main surface (`Some(0)`), a
    /// tile already on screen (`Some(n)`), or a new tile (`None`).
    pub surface: Option<usize>,
    pub kind: Kind,
    pub stage: Option<Stage>,
}

impl Work {
    /// On the main surface.
    pub fn main(&self) -> bool {
        self.surface == Some(0)
    }

    /// The slot it holds: 0 for the main surface and a new tile.
    pub fn slot(&self) -> usize {
        self.surface.unwrap_or(0)
    }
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
    Watch {
        already_starting: bool,
        main_session: Option<u64>,
    },
    /// A tune is requested (a Sports watch, a menu Watch, a reopen).
    /// `main_session`: the session on the main surface, which an
    /// interrupted reauthorization parks to resume.
    Request { main_session: Option<u64> },
    /// A new tile is requested: retire the main slot's work, then take a
    /// new auxiliary generation.
    RequestTile { main_session: Option<u64> },
    /// Sports holds work waiting on admission.
    Hold(Work),
    /// A staged reservation was installed for the held work. The stage now
    /// owns restoring the prior session.
    Staged {
        ticket: u64,
        surface: Option<usize>,
        stage: Stage,
    },
    /// That work finished (admitted or ended elsewhere): the machine forgets
    /// it. Work of the main slot wakes waiting tile prompts. `surface` is
    /// the work's surface: tickets of different surfaces can coincide.
    Forget { ticket: u64, surface: Option<usize> },
    /// Admission of the work was rejected. `current`: it was still the
    /// viewer's choice, so its stage releases or its parked session resumes.
    Rejected {
        ticket: u64,
        current: bool,
        /// The work's surface. A tile's request never cancels the main
        /// selection.
        surface: Option<usize>,
    },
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
    Back {
        ticket: u64,
        displaced: bool,
        main_session: Option<u64>,
    },
    /// The viewer zapped back to the channel on screen, or the zap target
    /// did not commit.
    ReturnedToCurrent,
    /// A staged reservation, or a playback that started, now owns the
    /// main surface.
    SurfaceOwned,
    /// Playback left live: a VOD or a recording started, playback stopped, or
    /// the surface closed. The staged choice retires with the tune and nothing
    /// restores over the new content.
    OnDemandStarted,
    /// The runtime's answer to [`Effect::ReleaseStage`], tagged with the
    /// reservation revision it answers. Stale answers are ignored.
    StageReleased { revision: u64, released: bool },
    /// The interpreter tried the prior channel for [`Effect::RestorePriorChannel`]
    /// (gone, locked, retagged, or refused). `nothing_replaced`: the
    /// session on screen is still the one the choice displaced, and no PIN
    /// or selection waits to replace it.
    PriorChannelTried { nothing_replaced: bool },
}

/// What the interpreter carries out for a step.
///
/// A report from the player is a new event. It steps the state as it is when
/// it arrives, at once, even from inside one of these effects. The effects an
/// earlier step had already returned still run to their end, so each one
/// re-checks its own ticket (or stage revision) instead of assuming the state
/// it was decided in. Write every new effect that way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// The slot's work ended: its owner drops what it holds for that ticket
    /// (an inspection control, cancelled on drop). A newer hold in the same
    /// slot is not the owner's to drop.
    DropWork {
        slot: usize,
        ticket: u64,
    },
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
    /// otherwise answer [`Event::PriorChannelTried`].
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
    /// The choice advances the main generation whichever kind of work it
    /// retired: a new tile's work does not advance it by itself.
    advance: bool,
    /// What the choice that caused the retirement does once it has ended.
    then: Then,
}

impl Ending {
    /// A newer choice took over: it owns the next open, so the parked
    /// session stays parked for it. Only the last refusal restores.
    fn replacing(then: Then) -> Self {
        Self {
            restore: false,
            then,
            ..Self::default()
        }
    }
}

/// The rest of a choice that had to wait for the stage release.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Then {
    #[default]
    Nothing,
    /// A new tune: issue its ticket and ask the player for its selection.
    Request,
    /// A new tile: issue its auxiliary ticket.
    Tile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Waiting {
    /// Retiring `work`: park its prior session if the reservation was
    /// still ours, advance, then restore if asked.
    Retire { work: Work, end: Ending },
    /// Restore the prior session now if the reservation was still ours.
    Now(Stage),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TuneState {
    /// The main surface also retires the player's provisional selection.
    surface0: bool,
    epoch: u64,
    auxiliary: u64,
    /// The ticket the current tune continues.
    origin: u64,
    parked: Option<u64>,
    /// Held work, at most one per slot.
    pending: Vec<Work>,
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
            pending: Vec::new(),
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
        match work.surface {
            Some(0) => self.continues(work.ticket) && self.is_current(work.ticket),
            // An existing tile's originality is the player's fact, not a
            // generation: its owner checks it.
            Some(_) => false,
            None => work.ticket != 0 && self.auxiliary == work.ticket,
        }
    }

    /// The generation now current.
    pub fn ticket(&self) -> u64 {
        self.epoch
    }

    /// Whether the auxiliary (tile) generation is `ticket`.
    pub fn auxiliary_current(&self, ticket: u64) -> bool {
        ticket != 0 && self.auxiliary == ticket
    }

    /// The main surface's pending work, if it is still the viewer's choice.
    pub fn main_request(&self) -> Option<Work> {
        self.pending
            .iter()
            .copied()
            .find(|work| work.main() && self.is_original(work))
    }

    /// The parked session, if one waits to be restored.
    pub fn parked(&self) -> Option<u64> {
        self.parked
    }

    /// The work held in `slot`.
    pub fn pending_at(&self, slot: usize) -> Option<Work> {
        self.pending
            .iter()
            .copied()
            .find(|work| work.slot() == slot)
    }

    /// The main slot's work (the main surface or a new tile).
    pub fn pending(&self) -> Option<Work> {
        self.pending_at(0)
    }

    fn take(&mut self, ticket: u64, surface: Option<usize>) -> Option<Work> {
        let index = self
            .pending
            .iter()
            .position(|work| work.ticket == ticket && work.surface == surface)?;
        Some(self.pending.remove(index))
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
        let index = self
            .pending
            .iter()
            .position(|work| work.slot() == 0 && matches(work) && self.is_original(work))?;
        let work = self.pending.remove(index);
        out.push(Effect::DropWork {
            slot: work.slot(),
            ticket: work.ticket,
        });
        out.push(Effect::CancelStreamResolution);
        if let Some(stage) = work.stage {
            self.waiting = Some(Waiting::Retire { work, end });
            out.push(Effect::ReleaseStage(stage));
            return Some(true);
        }
        if work.main()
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
        if work.main() || end.advance {
            self.advance(out);
        } else {
            Self::bump(&mut self.auxiliary);
        }
        if end.restore && work.main() {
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
        match end.then {
            Then::Nothing => {}
            Then::Request => {
                let ticket = self.issue(out);
                if self.surface0 {
                    out.push(Effect::RequestSelection(ticket));
                }
            }
            Then::Tile => {
                let ticket = Self::bump(&mut self.auxiliary);
                out.push(Effect::AuxiliaryIssued(ticket));
            }
        }
    }

    /// Applies `event` and returns the effects to carry out, in order.
    pub fn step(&mut self, event: Event) -> Vec<Effect> {
        let mut out = Vec::new();
        match event {
            Event::Watch {
                already_starting,
                main_session,
            } => {
                if self.surface0 && already_starting {
                    return out;
                }
                // Retire the stage while its ticket is still valid. A stage
                // release carries the advance with it, once answered.
                let retired = self.surface0
                    && self
                        .retire(
                            |_| true,
                            Ending {
                                advance: true,
                                ..Ending::replacing(Then::Nothing)
                            },
                            main_session,
                            &mut out,
                        )
                        .is_some();
                if !retired {
                    self.advance(&mut out);
                }
            }
            Event::Request { main_session } => {
                // Retired work carries the follow-up itself, at once or once
                // its release is answered.
                let retired = self.surface0
                    && self
                        .retire(
                            |_| true,
                            Ending::replacing(Then::Request),
                            main_session,
                            &mut out,
                        )
                        .is_some();
                if !retired {
                    let ticket = self.issue(&mut out);
                    if self.surface0 {
                        out.push(Effect::RequestSelection(ticket));
                    }
                }
            }
            Event::RequestTile { main_session } => {
                let retired = self.surface0
                    && self
                        .retire(
                            |_| true,
                            Ending::replacing(Then::Tile),
                            main_session,
                            &mut out,
                        )
                        .is_some();
                if !retired {
                    let ticket = Self::bump(&mut self.auxiliary);
                    out.push(Effect::AuxiliaryIssued(ticket));
                }
            }
            Event::Hold(work) => {
                self.pending.retain(|held| held.slot() != work.slot());
                self.pending.push(work);
            }
            Event::Staged {
                ticket,
                surface,
                stage,
            } => {
                if let Some(work) = self
                    .pending
                    .iter_mut()
                    .find(|w| w.ticket == ticket && w.surface == surface)
                {
                    work.stage = Some(stage);
                    if stage.surface == 0 {
                        // The reservation now owns restoration of this session.
                        self.parked = None;
                    }
                }
            }
            Event::Forget { ticket, surface } => {
                if let Some(work) = self.take(ticket, surface) {
                    out.push(Effect::DropWork {
                        slot: work.slot(),
                        ticket: work.ticket,
                    });
                    if work.slot() == 0 {
                        out.push(Effect::WakeDeferredTilePrompts);
                    }
                }
            }
            Event::Rejected {
                ticket,
                current,
                surface,
            } => {
                let taken = self.take(ticket, surface);
                if let Some(work) = taken {
                    out.push(Effect::DropWork {
                        slot: work.slot(),
                        ticket: work.ticket,
                    });
                    if work.slot() == 0 {
                        out.push(Effect::WakeDeferredTilePrompts);
                    }
                }
                if current {
                    if surface == Some(0) {
                        out.push(Effect::CancelSelection(ticket));
                    }
                    if let Some(work) = taken {
                        if let Some(stage) = work.stage {
                            self.waiting = Some(Waiting::Now(stage));
                            out.push(Effect::ReleaseStage(stage));
                        } else if work.main() {
                            self.resume_parked(&mut out);
                        }
                    }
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
                    self.retire(
                        |_| true,
                        Ending::replacing(Then::Nothing),
                        main_session,
                        &mut out,
                    );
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
            Event::Back {
                ticket,
                displaced,
                main_session,
            } => {
                if self.continues(ticket) {
                    let restore = !displaced;
                    if self
                        .retire(
                            |w| w.main() && w.ticket == ticket,
                            Ending {
                                restore,
                                prior: displaced,
                                ..Ending::default()
                            },
                            main_session,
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
            Event::SurfaceOwned => self.parked = None,
            Event::OnDemandStarted => {
                // Playback leaves live: retire the main surface's staged
                // work with the tune (its inspection and preview resolution
                // end), advance, and drop the parked resume, which nothing
                // may restore over the new content.
                let end = Ending {
                    leave: true,
                    advance: true,
                    ..Ending::default()
                };
                // A release still waiting for its answer must not park or
                // restore anything over the new content either.
                match &mut self.waiting {
                    Some(Waiting::Retire { end, .. }) => end.leave = true,
                    Some(Waiting::Now(_)) => self.waiting = None,
                    None => {}
                }
                let retired = self.surface0 && self.retire(|_| true, end, None, &mut out).is_some();
                if !retired {
                    self.advance(&mut out);
                    self.parked = None;
                }
            }
            Event::StageReleased { revision, released } => match self.waiting {
                Some(Waiting::Retire { work, end })
                    if work.stage.is_some_and(|s| s.revision == revision) =>
                {
                    self.waiting = None;
                    if released
                        && !end.leave
                        && let Some(stage) = work.stage
                        && stage.surface == 0
                    {
                        self.parked = Some(stage.prior);
                    }
                    // Is the work still the choice its own counter says: the
                    // main origin for the main surface, the auxiliary
                    // generation for a new tile?
                    let current = match work.surface {
                        None => self.auxiliary_current(work.ticket),
                        Some(_) => self.continues(work.ticket),
                    };
                    if current {
                        self.finish_retire(work, end, &mut out);
                    } else {
                        // A newer tune already took over: it owns the
                        // generation and the resume.
                        out.push(Effect::WakeDeferredTilePrompts);
                    }
                }
                Some(Waiting::Now(stage)) if stage.revision == revision => {
                    self.waiting = None;
                    if released && stage.surface == 0 {
                        out.push(Effect::RestoreNow(stage.prior));
                    }
                }
                _ => {}
            },
            Event::PriorChannelTried { nothing_replaced } => {
                if std::mem::take(&mut self.prior) && nothing_replaced {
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
        surface: 0,
        revision: 7,
        prior: 11,
    };

    fn work(ticket: u64, kind: Kind, stage: Option<Stage>) -> Work {
        Work {
            ticket,
            surface: Some(0),
            kind,
            stage,
        }
    }

    /// The ticket the sequence ended on: the last one it issued.
    fn issued(effects: &[Effect]) -> u64 {
        effects
            .iter()
            .rev()
            .find_map(|e| match e {
                Effect::Issued(ticket) => Some(*ticket),
                _ => None,
            })
            .expect("a ticket was issued")
    }

    /// A main-surface tune with one issued ticket and staged Sports work.
    fn staged() -> (TuneState, u64) {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(Event::Hold(work(ticket, Kind::Select, Some(STAGE))));
        (tune, ticket)
    }

    fn ended(why: Why) -> Event {
        Event::PendingEnded {
            why,
            main_session: None,
        }
    }

    /// A reopen that waits for admission parks the session on screen.
    fn park(main_session: Option<u64>) -> Event {
        Event::Reopen {
            kind: Kind::Reauthorize,
            main_session,
            waiting_for_admission: true,
            starting: None,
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
            main_session: None,
        });
        let ticket = issued(&effects);
        assert!(tune.is_current(ticket) && tune.continues(ticket));
        assert_eq!(effects.first(), Some(&Effect::SupersedeSelection));
        let next = issued(&tune.step(Event::Request { main_session: None }));
        assert_ne!(next, ticket);
        assert!(!tune.is_current(ticket), "the older ticket is stale");
    }

    #[test]
    fn a_tile_never_supersedes_the_main_selection() {
        let mut tune = TuneState::new(false);
        let effects = tune.step(Event::Watch {
            already_starting: false,
            main_session: None,
        });
        assert!(!effects.contains(&Effect::SupersedeSelection));
    }

    #[test]
    fn watching_the_channel_already_starting_keeps_its_choice() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        assert!(
            tune.step(Event::Watch {
                already_starting: true,
                main_session: None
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
            [
                Effect::DropWork { slot: 0, ticket: 1 },
                Effect::CancelStreamResolution,
                Effect::ReleaseStage(STAGE)
            ]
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
        let newer = issued(&tune.step(Event::Request { main_session: None }));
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
        let effects = tune.step(Event::Request { main_session: None });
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
        let old = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(Event::Request { main_session: None }); // a newer choice
        tune.step(Event::Hold(work(old, Kind::Select, Some(STAGE))));
        // The held work belongs to the older choice, so nothing is released.
        assert!(tune.step(ended(Why::UserLeft)).is_empty());
        assert!(tune.pending().is_some());
    }

    #[test]
    fn a_leaving_viewer_ends_only_a_choice_not_a_refresh() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(Event::Hold(work(ticket, Kind::Retry, None)));
        assert!(tune.step(ended(Why::UserLeft)).is_empty());
        assert!(tune.pending().is_some(), "a refresh is not a choice");
    }

    #[test]
    fn an_interrupted_reauthorization_parks_the_session_on_screen() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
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
            let ticket = issued(&tune.step(Event::Request { main_session: None }));
            tune.step(park(Some(3)));
            let effects = tune.step(Event::Back {
                ticket,
                displaced,
                main_session: None,
            });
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
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(Event::Back {
            ticket,
            displaced: true,
            main_session: None,
        });
        assert_eq!(
            tune.step(Event::PriorChannelTried {
                nothing_replaced: true
            }),
            [Effect::StopMainSurface]
        );
        assert!(
            tune.step(Event::PriorChannelTried {
                nothing_replaced: true
            })
            .is_empty(),
            "asked once, answered once"
        );
    }

    #[test]
    fn back_on_a_replaced_tune_does_nothing() {
        let mut tune = TuneState::new(true);
        let old = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(park(Some(3)));
        tune.step(Event::Request { main_session: None });
        assert!(
            tune.step(Event::Back {
                ticket: old,
                displaced: false,
                main_session: None,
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
            main_session: None,
        });
        assert!(effects.contains(&Effect::ReleaseStage(STAGE)));
        assert_eq!(resumes(&effects, STAGE.prior), 0, "not before the answer");
        assert_eq!(resumes(&tune.step(released(true)), STAGE.prior), 1);
    }

    #[test]
    fn a_refusal_restores_only_for_the_tune_it_belongs_to() {
        let mut tune = TuneState::new(true);
        let old = issued(&tune.step(Event::Request { main_session: None }));
        let new = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(park(Some(9)));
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
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(park(Some(2)));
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
        tune.step(park(Some(4)));
        tune.step(Event::SurfaceOwned);
        assert!(tune.step(Event::ReturnedToCurrent).is_empty());
    }

    #[test]
    fn leaving_live_retires_staged_work_drops_the_parked_resume_and_restores_nothing() {
        // The oracle is `sports_tune`'s `stopping_playback_retires_a_staged_sports_choice`
        // and `starting_on_demand_playback_retires_a_staged_sports_choice`.
        let (mut tune, ticket) = staged();
        let effects = tune.step(Event::OnDemandStarted);
        assert_eq!(
            effects,
            [
                Effect::DropWork { slot: 0, ticket: 1 },
                Effect::CancelStreamResolution,
                Effect::ReleaseStage(STAGE)
            ]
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

    #[test]
    fn leaving_live_without_staged_work_only_advances_and_drops_the_parked_resume() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(park(Some(6)));
        let effects = tune.step(Event::OnDemandStarted);
        // Dropped, not resumed: the parked session is never restored over
        // the new content, and the sequence is exactly an advance.
        assert_eq!(
            effects,
            [Effect::SupersedeSelection, Effect::Issued(tune.ticket())]
        );
        assert_eq!(resumes(&effects, 6), 0);
        assert_eq!(tune.parked(), None);
        assert!(!tune.is_current(ticket));
        assert!(tune.step(Event::ReturnedToCurrent).is_empty());
    }

    /// Stop reports leaving live twice (its own leave, then the close's), so
    /// the second leave must find nothing to retire, release, drop or
    /// restore in any state: it only advances the generation again.
    fn a_second_leave_only_advances(mut tune: TuneState, answers_release: bool) {
        let first = tune.step(Event::OnDemandStarted);
        let released_first = first.contains(&Effect::ReleaseStage(STAGE));
        if released_first && answers_release {
            tune.step(released(true));
        }
        let second = tune.step(Event::OnDemandStarted);
        assert!(
            second
                .iter()
                .all(|e| matches!(e, Effect::SupersedeSelection | Effect::Issued(_))),
            "a second leave advances and nothing else: {second:?}"
        );
        if released_first && !answers_release {
            // The release is still awaited: its answer restores nothing.
            let after = tune.step(released(true));
            assert!(
                after.iter().all(|e| !matches!(
                    e,
                    Effect::ResumeParked(_) | Effect::RestoreNow(_) | Effect::RestorePriorChannel
                )),
                "{after:?}"
            );
        }
        assert!(tune.pending().is_none(), "no work outlives the leaves");
        assert!(tune.main_request().is_none());
        assert_eq!(tune.parked(), None);
        assert!(tune.step(Event::ReturnedToCurrent).is_empty());
    }

    #[test]
    fn a_second_leave_is_inert_in_every_state_of_the_machine() {
        // Idle, with a ticket issued.
        let mut idle = TuneState::new(true);
        idle.step(Event::Request { main_session: None });
        a_second_leave_only_advances(idle, true);

        // An unstaged main request.
        a_second_leave_only_advances(unstaged(), true);

        // A staged main request, with its release answered between the
        // leaves and with the second leave arriving before the answer.
        a_second_leave_only_advances(staged().0, true);
        a_second_leave_only_advances(staged().0, false);

        // A parked resume (a reopen waiting for admission).
        let mut parked = TuneState::new(true);
        parked.step(park(Some(6)));
        a_second_leave_only_advances(parked, true);

        // Pending auxiliary work (a tile's request).
        let mut tile = TuneState::new(true);
        let main = issued(&tile.step(Event::Request { main_session: None }));
        tile.step(Event::Hold(Work {
            ticket: main,
            surface: None,
            kind: Kind::Select,
            stage: None,
        }));
        a_second_leave_only_advances(tile, true);

        // A window whose store serves a tile (not the main surface).
        let mut other = TuneState::new(false);
        other.step(park(Some(6)));
        a_second_leave_only_advances(other, true);
    }

    #[test]
    fn a_tile_leaving_live_advances_without_touching_the_main_stage() {
        let mut tune = TuneState::new(false);
        tune.step(park(Some(6)));
        let effects = tune.step(Event::OnDemandStarted);
        assert!(!effects.contains(&Effect::SupersedeSelection));
        assert_eq!(tune.parked(), None);
    }

    #[test]
    fn a_retired_tile_moves_only_the_auxiliary_generation() {
        let mut tune = TuneState::new(true);
        let main = issued(&tune.step(Event::Request { main_session: None }));
        // The auxiliary counter stands at 1 after that one issue.
        tune.step(Event::Hold(Work {
            ticket: 1,
            surface: None,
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
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(Event::Hold(work(ticket, Kind::Select, None)));
        tune.step(park(Some(4)));
        tune.step(Event::Staged {
            ticket,
            surface: Some(0),
            stage: STAGE,
        });
        assert_eq!(tune.parked(), None);
        assert_eq!(tune.pending().and_then(|w| w.stage), Some(STAGE));
        // A stage for other work installs nothing.
        let mut other = TuneState::new(true);
        other.step(Event::Staged {
            ticket: 9,
            surface: Some(0),
            stage: STAGE,
        });
        assert!(other.pending().is_none());
    }

    #[test]
    fn finishing_work_forgets_it_and_wakes_prompts_only_for_the_main_slot() {
        for (surface, wakes) in [(Some(0), true), (Some(3), false)] {
            let mut tune = TuneState::new(true);
            let ticket = issued(&tune.step(Event::Request { main_session: None }));
            tune.step(Event::Hold(Work {
                surface,
                ..work(ticket, Kind::Select, None)
            }));
            let effects = tune.step(Event::Forget { ticket, surface });
            assert!(tune.pending().is_none());
            assert_eq!(effects.contains(&Effect::WakeDeferredTilePrompts), wakes);
        }
        // Another ticket's finish leaves held work alone.
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(Event::Hold(work(ticket, Kind::Select, None)));
        tune.step(Event::Forget {
            ticket: ticket + 1,
            surface: Some(0),
        });
        assert!(tune.pending().is_some());
    }

    #[test]
    fn a_rejected_current_choice_with_a_stage_restores_the_prior_session_now() {
        let (mut tune, ticket) = staged();
        let effects = tune.step(Event::Rejected {
            ticket,
            current: true,
            surface: Some(0),
        });
        assert_eq!(
            effects,
            [
                Effect::DropWork { slot: 0, ticket: 1 },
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
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(Event::Hold(work(ticket, Kind::Select, None)));
        tune.step(park(Some(8)));
        let effects = tune.step(Event::Rejected {
            ticket,
            current: true,
            surface: Some(0),
        });
        assert_eq!(resumes(&effects, 8), 1);
    }

    #[test]
    fn a_rejected_choice_that_is_no_longer_current_only_forgets_its_work() {
        let (mut tune, ticket) = staged();
        let effects = tune.step(Event::Rejected {
            ticket,
            current: false,
            surface: Some(0),
        });
        assert_eq!(
            effects,
            [
                Effect::DropWork { slot: 0, ticket: 1 },
                Effect::WakeDeferredTilePrompts
            ]
        );
        assert!(tune.pending().is_none());
        assert!(tune.step(released(true)).is_empty(), "nothing waits");
    }

    #[test]
    fn continuing_a_tune_after_a_wait_keeps_its_origin() {
        let mut tune = TuneState::new(true);
        let origin = issued(&tune.step(Event::Request { main_session: None }));
        let next = issued(&tune.step(Event::Continue));
        assert_ne!(next, origin);
        assert!(tune.is_current(next) && tune.continues(origin));
        assert!(!tune.is_current(origin), "the earlier ticket is stale");
    }

    #[test]
    fn a_tile_request_issues_an_auxiliary_generation_only() {
        let mut tune = TuneState::new(true);
        let main = issued(&tune.step(Event::Request { main_session: None }));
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
        let old = issued(&tune.step(Event::Request { main_session: None }));
        let new = issued(&tune.step(Event::Request { main_session: None }));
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
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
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
        let effects = main.step(Event::Request { main_session: None });
        assert!(effects.contains(&Effect::RequestSelection(issued(&effects))));
        let mut tile = TuneState::new(false);
        let effects = tile.step(Event::Request { main_session: None });
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::RequestSelection(_)))
        );
    }

    #[test]
    fn a_prior_channel_that_failed_stops_the_surface_only_if_nothing_replaced_it() {
        for (nothing_replaced, stops) in [(true, true), (false, false)] {
            let mut tune = TuneState::new(true);
            let ticket = issued(&tune.step(Event::Request { main_session: None }));
            tune.step(Event::Back {
                ticket,
                displaced: true,
                main_session: None,
            });
            let effects = tune.step(Event::PriorChannelTried { nothing_replaced });
            assert_eq!(effects.contains(&Effect::StopMainSurface), stops);
        }
    }

    #[test]
    fn a_tile_reservation_is_released_without_parking_or_restoring_anything() {
        let tile = Stage {
            surface: 2,
            revision: 9,
            prior: 21,
        };
        let mut state = TuneState::new(true);
        let ticket = issued(&state.step(Event::Request { main_session: None }));
        state.step(Event::Hold(Work {
            ticket,
            surface: Some(2),
            kind: Kind::Reauthorize,
            stage: None,
        }));
        state.step(Event::Staged {
            ticket,
            surface: Some(2),
            stage: tile,
        });
        // The main slot's own retirement never touches the tile's slot.
        assert!(state.step(ended(Why::Replaced)).is_empty());
        assert_eq!(state.pending_at(2).and_then(|w| w.stage), Some(tile));
        // A late answer for the tile releases it and restores nothing.
        let effects = state.step(ended(Why::Late(tile)));
        assert_eq!(effects, [Effect::ReleaseStage(tile)]);
        let after = state.step(Event::StageReleased {
            revision: 9,
            released: true,
        });
        assert!(!after.iter().any(|e| matches!(e, Effect::RestoreNow(_))));
        assert_eq!(state.parked(), None);
    }

    #[test]
    fn work_in_different_slots_is_held_and_forgotten_independently() {
        let mut state = TuneState::new(true);
        let ticket = issued(&state.step(Event::Request { main_session: None }));
        state.step(Event::Hold(work(ticket, Kind::Select, None)));
        state.step(Event::Hold(Work {
            ticket: 77,
            surface: Some(3),
            kind: Kind::Reauthorize,
            stage: None,
        }));
        assert!(state.pending_at(0).is_some() && state.pending_at(3).is_some());
        state.step(Event::Forget {
            ticket: 77,
            surface: Some(3),
        });
        assert!(state.pending_at(3).is_none() && state.pending_at(0).is_some());
        // A second hold in a slot replaces the first.
        state.step(Event::Hold(work(ticket + 5, Kind::Select, None)));
        assert_eq!(state.pending().map(|w| w.ticket), Some(ticket + 5));
    }

    #[test]
    fn a_new_choice_parks_the_session_an_interrupted_reauthorization_was_resuming() {
        for event in [
            Event::Request {
                main_session: Some(8),
            },
            Event::Watch {
                already_starting: false,
                main_session: Some(8),
            },
            Event::RequestTile {
                main_session: Some(8),
            },
        ] {
            let mut tune = TuneState::new(true);
            let ticket = issued(&tune.step(Event::Request { main_session: None }));
            tune.step(Event::Hold(work(ticket, Kind::Reauthorize, None)));
            tune.step(event);
            assert_eq!(tune.parked(), Some(8), "{event:?}");
        }
    }

    #[test]
    fn a_choice_that_retires_staged_work_is_issued_once_the_stage_is_released() {
        for (event, wanted) in [
            (
                Event::Request {
                    main_session: Some(5),
                },
                "request",
            ),
            (
                Event::RequestTile {
                    main_session: Some(5),
                },
                "tile",
            ),
        ] {
            let mut tune = TuneState::new(true);
            let old = issued(&tune.step(Event::Request { main_session: None }));
            tune.step(Event::Hold(work(old, Kind::Reauthorize, Some(STAGE))));
            let first = tune.step(event);
            assert!(first.contains(&Effect::ReleaseStage(STAGE)));
            assert!(
                !first
                    .iter()
                    .any(|e| matches!(e, Effect::Issued(_) | Effect::AuxiliaryIssued(_))),
                "nothing is issued before the answer"
            );
            let after = tune.step(released(true));
            let issued_tile = after
                .iter()
                .any(|e| matches!(e, Effect::AuxiliaryIssued(_)));
            let requested = after
                .iter()
                .any(|e| matches!(e, Effect::RequestSelection(_)));
            match wanted {
                "request" => assert!(requested, "the answer issues the request's ticket"),
                _ => assert!(issued_tile, "the answer issues the tile's ticket"),
            }
        }
    }

    // --- Fixes from the independent review of #1080 -----------------------

    const TILE_STAGE: Stage = Stage {
        surface: 1,
        revision: 9,
        prior: 11,
    };

    fn count(effects: &[Effect], wanted: impl Fn(&Effect) -> bool) -> usize {
        effects.iter().filter(|e| wanted(e)).count()
    }

    fn auxiliary_issued(effects: &[Effect]) -> u64 {
        effects
            .iter()
            .rev()
            .find_map(|e| match e {
                Effect::AuxiliaryIssued(ticket) => Some(*ticket),
                _ => None,
            })
            .expect("an auxiliary ticket was issued")
    }

    fn tile_released() -> Event {
        Event::StageReleased {
            revision: TILE_STAGE.revision,
            released: true,
        }
    }

    /// A main tune (generation 1) and a new tile whose auxiliary ticket (2)
    /// differs from it, with the tile's reservation staged on surface 1.
    fn staged_tile() -> (TuneState, u64) {
        let mut tune = TuneState::new(true);
        tune.step(Event::Request { main_session: None });
        let ticket = auxiliary_issued(&tune.step(Event::RequestTile { main_session: None }));
        assert_ne!(ticket, 1, "the two counters must differ for this case");
        tune.step(Event::Hold(Work {
            ticket,
            surface: None,
            kind: Kind::Select,
            stage: Some(TILE_STAGE),
        }));
        (tune, ticket)
    }

    #[test]
    fn a_request_that_retires_a_staged_new_tile_still_issues_its_ticket() {
        let (mut tune, tile) = staged_tile();
        let first = tune.step(Event::Request { main_session: None });
        assert!(first.contains(&Effect::ReleaseStage(TILE_STAGE)));
        let after = tune.step(tile_released());
        let ticket = issued(&after);
        assert!(after.contains(&Effect::RequestSelection(ticket)));
        assert!(tune.is_current(ticket) && !tune.auxiliary_current(tile));
        assert_eq!(tune.parked(), None, "a tile's reservation parks nothing");
    }

    #[test]
    fn a_tile_request_that_retires_a_staged_new_tile_still_issues_its_ticket() {
        let (mut tune, tile) = staged_tile();
        tune.step(Event::RequestTile { main_session: None });
        let after = tune.step(tile_released());
        let next = auxiliary_issued(&after);
        assert!(tune.auxiliary_current(next) && next != tile);
    }

    #[test]
    fn watching_a_channel_retires_a_staged_new_tile_and_advances() {
        let (mut tune, tile) = staged_tile();
        let before = tune.ticket();
        tune.step(Event::Watch {
            already_starting: false,
            main_session: None,
        });
        let after = tune.step(tile_released());
        assert_eq!(count(&after, |e| *e == Effect::SupersedeSelection), 1);
        assert!(tune.ticket() != before, "the main generation advanced");
        assert!(!tune.auxiliary_current(tile));
    }

    #[test]
    fn leaving_live_retires_a_staged_new_tile_and_drops_the_parked_resume() {
        let (mut tune, tile) = staged_tile();
        tune.step(park(Some(3)));
        let before = tune.ticket();
        tune.step(Event::OnDemandStarted);
        let after = tune.step(tile_released());
        assert_eq!(count(&after, |e| *e == Effect::SupersedeSelection), 1);
        assert!(tune.ticket() != before, "the main generation advanced");
        assert_eq!(tune.parked(), None, "nothing resumes over the new content");
        assert!(!tune.auxiliary_current(tile));
    }

    #[test]
    fn a_viewer_leaving_or_a_replacement_ends_a_staged_new_tile() {
        for why in [Why::UserLeft, Why::Replaced] {
            let (mut tune, tile) = staged_tile();
            tune.step(ended(why));
            let after = tune.step(tile_released());
            assert!(
                !tune.auxiliary_current(tile),
                "{why:?}: the tile's ticket is stale"
            );
            assert!(after.contains(&Effect::WakeDeferredTilePrompts), "{why:?}");
            assert_eq!(resumes(&after, TILE_STAGE.prior), 0, "{why:?}");
        }
    }

    #[test]
    fn back_ends_the_main_tune_not_a_new_tile_that_shares_its_ticket_number() {
        let mut tune = TuneState::new(true);
        tune.step(Event::Request { main_session: None }); // epoch 1, auxiliary 1
        tune.step(Event::Continue); // epoch 2
        let main = issued(&tune.step(Event::Request { main_session: None })); // epoch 3, auxiliary 2
        tune.step(park(Some(9)));
        let tile = auxiliary_issued(&tune.step(Event::RequestTile { main_session: None }));
        assert_eq!(tile, main, "the counters meet");
        tune.step(Event::Hold(Work {
            ticket: tile,
            surface: None,
            kind: Kind::Select,
            stage: None,
        }));
        let effects = tune.step(Event::Back {
            ticket: main,
            displaced: false,
            main_session: None,
        });
        assert_eq!(resumes(&effects, 9), 1, "the main tune's Back restores");
        assert!(effects.contains(&Effect::SupersedeSelection));
        assert!(!tune.is_current(main));
        assert!(tune.pending().is_some(), "the tile's work is not Back's");
    }

    /// Main work held without a stage, for the cases that retire it at once.
    fn unstaged() -> TuneState {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(Event::Hold(work(ticket, Kind::Select, None)));
        tune
    }

    #[test]
    fn a_choice_that_retires_unstaged_work_follows_up_exactly_once() {
        let effects = unstaged().step(Event::Request { main_session: None });
        assert_eq!(
            count(&effects, |e| matches!(e, Effect::RequestSelection(_))),
            1
        );
        assert_eq!(count(&effects, |e| *e == Effect::SupersedeSelection), 1);

        let effects = unstaged().step(Event::RequestTile { main_session: None });
        assert_eq!(
            count(&effects, |e| matches!(e, Effect::AuxiliaryIssued(_))),
            1
        );

        let effects = unstaged().step(Event::Watch {
            already_starting: false,
            main_session: None,
        });
        assert_eq!(count(&effects, |e| *e == Effect::SupersedeSelection), 1);
        assert_eq!(count(&effects, |e| matches!(e, Effect::Issued(_))), 1);

        let effects = unstaged().step(Event::OnDemandStarted);
        assert_eq!(count(&effects, |e| *e == Effect::SupersedeSelection), 1);
        assert_eq!(count(&effects, |e| matches!(e, Effect::Issued(_))), 1);
    }

    #[test]
    fn watching_with_nothing_held_supersedes_and_issues_only() {
        let mut tune = TuneState::new(true);
        let effects = tune.step(Event::Watch {
            already_starting: false,
            main_session: Some(4),
        });
        assert_eq!(
            effects,
            [Effect::SupersedeSelection, Effect::Issued(tune.ticket())]
        );
        assert_eq!(tune.parked(), None);
    }

    #[test]
    fn a_prior_channel_refused_at_once_still_stops_the_abandoned_surface() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        let back = tune.step(Event::Back {
            ticket,
            displaced: true,
            main_session: None,
        });
        assert!(back.contains(&Effect::RestorePriorChannel));
        // The prior channel's own tune runs inside the effect: it asks for a
        // ticket and is refused at once.
        let tried = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(ended(Why::Refused { ticket: tried }));
        assert_eq!(
            tune.step(Event::PriorChannelTried {
                nothing_replaced: true
            }),
            [Effect::StopMainSurface]
        );
    }

    #[test]
    fn a_prior_channel_that_something_replaced_is_not_stopped() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(Event::Back {
            ticket,
            displaced: true,
            main_session: None,
        });
        tune.step(Event::Request { main_session: None });
        assert!(
            tune.step(Event::PriorChannelTried {
                nothing_replaced: false
            })
            .is_empty()
        );
        assert!(
            tune.step(Event::PriorChannelTried {
                nothing_replaced: true
            })
            .is_empty(),
            "the question is asked once"
        );
    }

    #[test]
    fn leaving_live_while_a_release_is_pending_parks_nothing_afterwards() {
        let (mut tune, _) = staged();
        tune.step(ended(Why::UserLeft));
        tune.step(Event::OnDemandStarted);
        let after = tune.step(released(true));
        assert_eq!(tune.parked(), None);
        assert_eq!(resumes(&after, STAGE.prior), 0);
        assert!(
            tune.step(Event::ReturnedToCurrent).is_empty(),
            "nothing resumes over the new content"
        );
    }

    #[test]
    fn a_late_admission_answer_after_leaving_live_restores_nothing() {
        let (mut tune, _) = staged();
        tune.step(Event::PendingEnded {
            why: Why::Late(STAGE),
            main_session: None,
        });
        tune.step(Event::OnDemandStarted);
        let after = tune.step(released(true));
        assert!(!after.contains(&Effect::RestoreNow(STAGE.prior)));
    }

    /// The case above retires its held work on leaving, which waits for its
    /// own answer and so replaces the late one. With no work held the late
    /// release is the only thing waiting, and leaving live must still cancel
    /// the restore it would answer with.
    #[test]
    fn a_late_release_with_no_work_held_restores_nothing_after_leaving_live() {
        let mut tune = TuneState::new(true);
        let effects = tune.step(ended(Why::Late(STAGE)));
        assert_eq!(effects, [Effect::ReleaseStage(STAGE)]);
        tune.step(Event::OnDemandStarted);
        let after = tune.step(released(true));
        assert!(
            after.is_empty(),
            "dropped, not resumed or restored: {after:?}"
        );
        assert_eq!(tune.parked(), None);
    }

    // --- Mutations the tests review found alive on 11ca1ee1c ---------------

    fn position(effects: &[Effect], wanted: Effect) -> usize {
        effects
            .iter()
            .position(|e| *e == wanted)
            .unwrap_or_else(|| panic!("{wanted:?} not in {effects:?}"))
    }

    #[test]
    fn a_tiles_rejection_never_cancels_the_main_selection() {
        for surface in [Some(1), None] {
            let mut tune = TuneState::new(true);
            issued(&tune.step(Event::Request { main_session: None }));
            tune.step(Event::Hold(Work {
                ticket: 5,
                surface,
                kind: Kind::Select,
                stage: None,
            }));
            let effects = tune.step(Event::Rejected {
                ticket: 5,
                current: true,
                surface,
            });
            assert!(
                !effects
                    .iter()
                    .any(|e| matches!(e, Effect::CancelSelection(_))),
                "{surface:?}: a tile never cancels the main selection"
            );
        }
        let mut tune = TuneState::new(true);
        let main = issued(&tune.step(Event::Request { main_session: None }));
        let effects = tune.step(Event::Rejected {
            ticket: main,
            current: true,
            surface: Some(0),
        });
        assert!(effects.contains(&Effect::CancelSelection(main)));
    }

    #[test]
    fn stale_new_tile_work_is_not_retired() {
        let mut tune = TuneState::new(true);
        tune.step(Event::Request { main_session: None });
        let tile = auxiliary_issued(&tune.step(Event::RequestTile { main_session: None }));
        tune.step(Event::Hold(Work {
            ticket: tile,
            surface: None,
            kind: Kind::Select,
            stage: None,
        }));
        tune.step(Event::NextAuxiliary); // a later tile took the generation
        for why in [Why::Replaced, Why::UserLeft] {
            assert!(tune.step(ended(why)).is_empty(), "{why:?}");
            assert!(tune.pending().is_some(), "{why:?}: its work is not ended");
        }
    }

    #[test]
    fn a_tile_staging_leaves_the_main_sessions_resume_parked() {
        let mut tune = TuneState::new(true);
        tune.step(Event::Request { main_session: None });
        tune.step(park(Some(3)));
        let tile = auxiliary_issued(&tune.step(Event::RequestTile { main_session: None }));
        tune.step(Event::Hold(Work {
            ticket: tile,
            surface: None,
            kind: Kind::Select,
            stage: None,
        }));
        tune.step(Event::Staged {
            ticket: tile,
            surface: None,
            stage: TILE_STAGE,
        });
        assert_eq!(
            tune.parked(),
            Some(3),
            "a tile's reservation owns no resume"
        );
        // The main surface's own stage does take the resume over.
        let (mut main, ticket) = staged();
        main.step(park(Some(3)));
        main.step(Event::Staged {
            ticket,
            surface: Some(0),
            stage: STAGE,
        });
        assert_eq!(main.parked(), None);
    }

    #[test]
    fn an_interrupted_refresh_or_choice_parks_nothing_only_a_reauthorization_does() {
        for (kind, parks) in [
            (Kind::Retry, false),
            (Kind::Select, false),
            (Kind::Reauthorize, true),
        ] {
            let mut tune = TuneState::new(true);
            let ticket = issued(&tune.step(Event::Request { main_session: None }));
            tune.step(Event::Hold(work(ticket, kind, None)));
            tune.step(Event::PendingEnded {
                why: Why::Replaced,
                main_session: Some(5),
            });
            assert_eq!(tune.parked(), parks.then_some(5), "{kind:?}");
        }
    }

    #[test]
    fn back_without_held_work_advances_and_then_resumes() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(park(Some(3)));
        let effects = tune.step(Event::Back {
            ticket,
            displaced: false,
            main_session: None,
        });
        assert_eq!(
            effects,
            [
                Effect::SupersedeSelection,
                Effect::Issued(tune.ticket()),
                Effect::ResumeParked(3)
            ]
        );
    }

    #[test]
    fn a_retirement_with_a_restore_advances_before_it_resumes() {
        let (mut tune, _) = staged();
        tune.step(ended(Why::UserLeft));
        let after = tune.step(released(true));
        assert_eq!(
            after,
            [
                Effect::SupersedeSelection,
                Effect::Issued(tune.ticket()),
                Effect::ResumeParked(STAGE.prior),
                Effect::WakeDeferredTilePrompts
            ]
        );
        assert!(
            position(&after, Effect::Issued(tune.ticket()))
                < position(&after, Effect::ResumeParked(STAGE.prior))
        );
    }

    #[test]
    fn leaving_live_over_staged_work_drops_the_resume_instead_of_restoring_it() {
        let (mut tune, _) = staged();
        let first = tune.step(Event::OnDemandStarted);
        assert!(first.contains(&Effect::ReleaseStage(STAGE)));
        let after = tune.step(released(true));
        assert_eq!(resumes(&after, STAGE.prior), 0);
        assert!(!after.contains(&Effect::RestoreNow(STAGE.prior)));
        assert_eq!(tune.parked(), None, "dropped");
        assert!(tune.step(Event::ReturnedToCurrent).is_empty());
    }

    #[test]
    fn a_release_answer_for_another_reservation_restores_nothing() {
        let (mut tune, ticket) = staged();
        tune.step(Event::Rejected {
            ticket,
            current: true,
            surface: Some(0),
        });
        let other = Event::StageReleased {
            revision: STAGE.revision + 1,
            released: true,
        };
        assert!(tune.step(other).is_empty(), "another reservation's answer");
        assert!(
            tune.step(released(true))
                .contains(&Effect::RestoreNow(STAGE.prior))
        );
    }

    #[test]
    fn a_choice_over_a_reservation_already_released_still_takes_its_ticket() {
        // The answer says the reservation was gone already: nothing parks,
        // but the choice that retired it still follows up.
        let (mut tune, ticket) = staged();
        tune.step(Event::Request { main_session: None });
        let after = tune.step(released(false));
        assert!(after.iter().any(|e| matches!(e, Effect::Issued(_))));
        assert!(
            after
                .iter()
                .any(|e| matches!(e, Effect::RequestSelection(_)))
        );
        assert_eq!(tune.parked(), None);

        let (mut tune, _) = staged();
        tune.step(Event::RequestTile { main_session: None });
        let after = tune.step(released(false));
        assert!(
            after
                .iter()
                .any(|e| matches!(e, Effect::AuxiliaryIssued(_)))
        );

        let (mut tune, _) = staged();
        let effects = tune.step(Event::Back {
            ticket,
            displaced: false,
            main_session: None,
        });
        assert!(effects.contains(&Effect::ReleaseStage(STAGE)));
        let after = tune.step(released(false));
        assert!(after.iter().any(|e| matches!(e, Effect::Issued(_))));
        assert_eq!(resumes(&after, STAGE.prior), 0);
    }

    #[test]
    fn back_follows_the_origin_of_a_continued_tune_not_its_latest_ticket() {
        let mut tune = TuneState::new(true);
        let origin = issued(&tune.step(Event::Request { main_session: None }));
        let next = issued(&tune.step(Event::Continue));
        assert!(
            tune.step(Event::Back {
                ticket: next,
                displaced: false,
                main_session: None
            })
            .is_empty(),
            "the latest ticket is not the tune's origin"
        );
        let effects = tune.step(Event::Back {
            ticket: origin,
            displaced: false,
            main_session: None,
        });
        assert!(effects.contains(&Effect::SupersedeSelection));
        assert!(!tune.is_current(next), "Back moved the generation on");
    }

    #[test]
    fn a_continued_tune_is_no_longer_the_original_of_its_work() {
        let mut tune = TuneState::new(true);
        let origin = issued(&tune.step(Event::Request { main_session: None }));
        let held = work(origin, Kind::Select, None);
        tune.step(Event::Hold(held));
        assert!(tune.is_original(&held));
        tune.step(Event::Continue);
        assert!(!tune.is_original(&held), "its ticket is no longer current");
        assert!(tune.main_request().is_none());
        // A refresh while a continued ticket still starts reopens nothing
        // for the old origin.
        let effects = tune.step(Event::Reopen {
            kind: Kind::Retry,
            main_session: None,
            waiting_for_admission: false,
            starting: Some(origin),
        });
        assert!(effects.is_empty());
    }

    #[test]
    fn a_displaced_back_over_staged_work_parks_the_prior_session_and_asks_for_the_prior_channel() {
        let (mut tune, ticket) = staged();
        let effects = tune.step(Event::Back {
            ticket,
            displaced: true,
            main_session: None,
        });
        assert!(effects.contains(&Effect::ReleaseStage(STAGE)));
        let after = tune.step(released(true));
        assert_eq!(resumes(&after, STAGE.prior), 0, "a later tune owns it");
        assert!(after.contains(&Effect::RestorePriorChannel));
        assert_eq!(tune.parked(), Some(STAGE.prior));
    }

    #[test]
    fn work_of_another_surface_with_the_same_ticket_is_left_alone() {
        let mut tune = TuneState::new(true);
        let main = Work {
            ticket: 3,
            surface: Some(0),
            kind: Kind::Select,
            stage: Some(STAGE),
        };
        let tile = Work {
            ticket: 3,
            surface: Some(3),
            kind: Kind::Select,
            stage: None,
        };
        tune.step(Event::Hold(main));
        tune.step(Event::Hold(tile));
        let forgotten = tune.step(Event::Forget {
            ticket: 3,
            surface: Some(3),
        });
        assert!(!forgotten.contains(&Effect::DropWork { slot: 0, ticket: 3 }));
        assert_eq!(tune.pending_at(0), Some(main));
        assert_eq!(tune.pending_at(3), None);
        tune.step(Event::Hold(tile));
        let rejected = tune.step(Event::Rejected {
            ticket: 3,
            current: true,
            surface: Some(3),
        });
        assert!(!rejected.contains(&Effect::ReleaseStage(STAGE)));
        assert_eq!(tune.pending_at(0), Some(main), "the main stage is kept");
        assert_eq!(tune.pending_at(3), None);
    }

    #[test]
    fn a_new_tiles_rejection_leaves_the_parked_session_for_the_main_surface() {
        let mut tune = TuneState::new(true);
        tune.step(park(Some(3)));
        let tile = Work {
            ticket: 1,
            surface: None,
            kind: Kind::Select,
            stage: None,
        };
        tune.step(Event::Hold(tile));
        let effects = tune.step(Event::Rejected {
            ticket: 1,
            current: true,
            surface: None,
        });
        assert_eq!(resumes(&effects, 3), 0);
        assert_eq!(tune.parked(), Some(3));
    }

    #[test]
    fn a_refusal_moves_the_generation_on_before_it_restores() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        tune.step(park(Some(9)));
        let effects = tune.step(ended(Why::Refused { ticket }));
        let next = issued(&effects);
        assert_eq!(
            effects,
            [
                Effect::SupersedeSelection,
                Effect::Issued(next),
                Effect::ResumeParked(9)
            ]
        );
        assert!(!tune.is_current(ticket), "a late admission is stale");
        assert!(tune.is_current(next));
    }

    #[test]
    fn leaving_ends_only_the_viewers_own_choice_not_a_transport_refresh() {
        let mut tune = TuneState::new(true);
        let ticket = issued(&tune.step(Event::Request { main_session: None }));
        let refresh = work(ticket, Kind::Retry, None);
        tune.step(Event::Hold(refresh));
        tune.step(ended(Why::UserLeft));
        assert_eq!(
            tune.pending_at(0),
            Some(refresh),
            "a transport refresh outlives the viewer leaving"
        );
    }
}
