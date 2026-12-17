//! Live-tune root coordinator: pairs parental verification (`ParentalStore`),
//! the two-phase admission pipeline (`guards`, `reserve`, `commit` over
//! `Runtime::reserve_viewing_for` and `commit_viewing`), and playback start
//! across surfaces.
//!
//! A denied, capacity-full, superseded, or late-returning tune never revokes
//! the previous channel's parental unlock or starts playback on another
//! surface.

use std::collections::VecDeque;
use std::num::NonZeroU64;
use std::rc::Rc;

use iptv_core::guide::Schedule;
use iptv_core::parental::Target;
use iptv_guide::combined::{capture_live, resolve_live};
use iptv_presentation::playback::tune::{Effect, Event, Kind as TuneKindWork, Why, Work};
use iptv_presentation::playback::{LiveHistoryTiming, Outcome, Reopen};
use iptv_presentation::playback_health::Health;
use iptv_runtime::Runtime;
use iptv_runtime::model::{LiveViewingCapacity, StreamPurpose};
use iptv_runtime::parental::{
    Committed, Held, Refused, Reserved, VerifiedGrant, ViewingKind, ViewingRequest,
};
#[cfg(test)]
use nsh_core::prelude::use_context;
use nsh_core::prelude::{Owner, set_interval};

use crate::Playback;
use crate::kit::tune_ticket::{TuneGroup, TuneId, TuneIntent, TuneKind, TuneRequest};
use crate::stores::player::{PlayerListener, PlayerReport};
use crate::stores::tune::{SelectionFacts, SelectionStep, TuneStore};
use crate::stores::window::WindowSet;

mod listener;
mod selection;
mod tile;
pub(crate) use listener::TuneListener;
pub(super) use selection::{
    PriorLive, cancel, channel_identity, current_channel, played_live_key, ready_replay_key,
    reuse_guide, start_main, starting,
};
pub(crate) use selection::{notify, previous_channel, previous_key};
pub(crate) use tile::{Destination, tune_surface};

pub(super) use iptv_presentation::playback::tune::Stage;

/// Whether the runtime still holds the reservation `stage` staged. Production
/// code asks the runtime's commit (a stale revision is refused there).
#[cfg(test)]
pub(super) fn stage_active(stage: Stage, owner: &Runtime) -> bool {
    owner.viewing_reservation_revision(stage.surface) == Some(stage.revision)
}

/// What an event issued: the tickets its effects carried back.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Sent {
    pub(super) issued: Option<u64>,
    pub(super) auxiliary: Option<u64>,
    pub(super) reopened: Option<u64>,
}

/// Counts the restores the interpreter carries out for a window, when a test
/// provides it as context: whether leaving live dropped a parked resume or
/// carried it out is not visible anywhere else.
#[cfg(test)]
#[derive(Clone, Default)]
pub(super) struct RestoreProbe(pub(super) std::rc::Rc<std::cell::Cell<usize>>);

/// A test's own step run inside the restore effect, to make a report arrive
/// while the interpreter is mid-sequence.
#[cfg(test)]
#[derive(Clone)]
pub(super) struct RestoreTap(pub(super) std::rc::Rc<dyn Fn()>);

/// A main-surface choice a test holds in the window's tune store, to answer
/// "does a choice wait?" for the player without a tune owner running. The
/// machine's events are sent here, in the owner, not by the test.
#[cfg(test)]
mod main_choice {
    use super::*;

    pub(crate) struct MainChoice {
        store: TuneStore,
        ticket: u64,
    }

    impl MainChoice {
        /// Provides a fresh store for the window and holds a main-surface choice.
        pub(crate) fn held() -> Self {
            let epoch = LiveTuneEpoch::new(0);
            epoch.provide();
            let store = epoch.store();
            let ticket = store
                .step(Event::Request { main_session: None })
                .into_iter()
                .flatten()
                .find_map(|effect| match effect {
                    Effect::Issued(ticket) => Some(ticket),
                    _ => None,
                })
                .expect("a ticket is issued");
            let choice = Self { store, ticket };
            choice.hold();
            choice
        }

        pub(crate) fn hold(&self) {
            self.store.step(Event::Hold(Work {
                ticket: self.ticket,
                surface: Some(0),
                kind: TuneKindWork::Select,
                stage: None,
            }));
        }

        pub(crate) fn forget(&self) {
            self.store.step(Event::Forget {
                ticket: self.ticket,
                surface: Some(0),
            });
        }

        pub(crate) fn waits(&self) -> bool {
            self.store.main_request().is_some()
        }
    }
}

#[cfg(test)]
pub(crate) use main_choice::MainChoice;

/// What the interpreter needs beyond the owner for some effects.
#[derive(Clone, Copy, Default)]
pub(super) struct Link<'a> {
    /// The runtime a late stage release goes to (its own, which may no
    /// longer be the current one).
    pub(super) runtime: Option<&'a Runtime>,
    /// Tries the prior channel; answers whether nothing replaced the
    /// session the choice displaced.
    pub(super) prior: Option<&'a dyn Fn() -> bool>,
}

/// One window's live-tune workflow: a handle over its [`TuneState`].
///
/// Installed on each window's NSH [`Owner`] so superseding a tune on one
/// surface invalidates any in-flight parental prompt for that window without
/// affecting other windows. The generations, the parked session and the
/// staged work exist only in the state; this handle reads them and carries
/// out the effects its transitions return ([`LiveTuneEpoch::send`]).
#[derive(Clone, Copy)]
pub(crate) struct LiveTuneEpoch {
    owner: Owner,
    store: TuneStore,
    pub(crate) surface: usize,
}

impl LiveTuneEpoch {
    /// The window's tune, over the store its window set holds.
    pub(crate) fn of(owner: Owner) -> Option<Self> {
        let lookup = owner.run(WindowSet::lookup);
        let installed = lookup.owner()?;
        let store = lookup.tune()?;
        Some(Self {
            owner: installed,
            store,
            surface: store.surface(),
        })
    }

    /// The store a test adds to its own fixture window set.
    #[cfg(test)]
    pub(crate) fn store(self) -> TuneStore {
        self.store
    }

    /// A tune over a store of its own, for tests that build the pieces by
    /// hand.
    #[cfg(test)]
    pub(crate) fn new(surface: usize) -> Self {
        Self {
            owner: Owner::current(),
            store: TuneStore::new(surface),
            surface,
        }
    }

    /// Adds this tune's store to the fixture window set the test provided
    /// (or makes one), and provides the Sports slots as a window does.
    #[cfg(test)]
    pub(crate) fn provide(self) {
        use crate::stores::window::{FixtureStores, WindowLookup};
        let fixture = match use_context::<WindowLookup>() {
            Some(WindowLookup::Fixture(_, fixture)) => fixture,
            _ => FixtureStores::default(),
        };
        fixture.with(self.store).provide();
        crate::root::window_wiring::bind_sports(self.owner);
    }

    /// Steps the state with `event` and carries out its effects.
    pub(super) fn send(self, event: Event) -> Sent {
        self.send_with(event, Link::default())
    }

    /// The interpreter: it decides nothing. Each effect is one existing
    /// owner operation, and each answer returns as an event.
    pub(super) fn send_with(self, event: Event, link: Link<'_>) -> Sent {
        let mut sent = Sent::default();
        if !self.owner.is_live() {
            return sent;
        }
        let mut queue = VecDeque::from([event]);
        while let Some(event) = queue.pop_front() {
            let Some(effects) = self.store.step(event) else {
                break;
            };
            for effect in effects {
                match effect {
                    Effect::SupersedeSelection => {
                        // Ended handlers must only retire the old choice.
                        notify(
                            self.owner,
                            self.store.select(SelectionStep::Supersede).outcome,
                        );
                    }
                    Effect::DropWork { slot, ticket } => {
                        listener::drop_work(self.owner, slot, ticket);
                    }
                    Effect::CancelStreamResolution => {
                        crate::wiring::runtime_owner::runtime()
                            .cancel_stream_resolution(StreamPurpose::SportsPreview);
                    }
                    Effect::ReleaseStage(stage) => {
                        let current = crate::wiring::runtime_owner::runtime();
                        let released = link
                            .runtime
                            .unwrap_or(&current)
                            .release_viewing_revision(stage.surface, stage.revision);
                        queue.push_back(Event::StageReleased {
                            revision: stage.revision,
                            released,
                        });
                    }
                    Effect::ResumeParked(session) | Effect::RestoreNow(session) => {
                        #[cfg(test)]
                        if let Some(RestoreProbe(count)) =
                            self.owner.run(use_context::<RestoreProbe>)
                        {
                            count.set(count.get() + 1);
                        }
                        #[cfg(test)]
                        if let Some(RestoreTap(tap)) = self.owner.run(use_context::<RestoreTap>) {
                            tap();
                        }
                        crate::playback::player::restore_after_sports_stage(self.owner, session);
                    }
                    Effect::RestorePriorChannel => {
                        let nothing_replaced = link.prior.is_some_and(|try_prior| try_prior());
                        queue.push_back(Event::PriorChannelTried { nothing_replaced });
                    }
                    Effect::StopMainSurface => crate::playback::player::stop_surface(self.owner, 0),
                    Effect::WakeDeferredTilePrompts => {
                        listener::wake_deferred_tile_prompts(self.owner);
                    }
                    Effect::RequestSelection(ticket) => {
                        if let Some(id) = self.id(ticket) {
                            notify(
                                self.owner,
                                self.store.select(SelectionStep::Request(id)).outcome,
                            );
                        }
                    }
                    Effect::CancelSelection(ticket) => {
                        if let Some(id) = self.id(ticket) {
                            self.cancel_selection(id);
                        }
                    }
                    Effect::Issued(ticket) => sent.issued = Some(ticket),
                    Effect::AuxiliaryIssued(ticket) => sent.auxiliary = Some(ticket),
                    Effect::Reopened(ticket) => sent.reopened = Some(ticket),
                }
            }
        }
        sent
    }

    /// Playback leaves live (an on-demand start, the surface closing): the
    /// staged choice retires with the tune and nothing restores over the new
    /// content.
    pub(crate) fn leave(self) {
        self.send(Event::OnDemandStarted);
    }

    /// A new generation, superseding any provisional start.
    pub(crate) fn advance(self) -> u64 {
        self.send(Event::Watch {
            already_starting: false,
            main_session: self.main_session(),
        })
        .issued
        .unwrap_or(0)
    }

    /// The session on the main surface, as a fact for an event. Read
    /// untracked: a tune is started from a key handler or an effect, and the
    /// facts it passes must not subscribe the caller to the stream's health.
    fn main_session(self) -> Option<u64> {
        nsh_core::prelude::untracked(|| crate::playback::player::main_session(self.owner))
    }

    /// What the main surface's choice answers about itself.
    pub(crate) fn selection(self) -> SelectionFacts {
        self.store.selection()
    }

    /// Whether the window is still alive.
    pub(super) fn is_live(self) -> bool {
        self.owner.is_live()
    }

    /// A second OK can promote an already published preview before Ready.
    /// Keep its choice alive, but still retire a different pending tune.
    fn choose_live(self, channel: Option<usize>) {
        let already_starting = self.surface == 0
            && channel.is_some_and(|channel| {
                crate::root::player::facts(self.owner)
                    .is_some_and(|facts| facts.is_playing_live_untracked(channel))
                    && self
                        .store
                        .selection()
                        .starting
                        .is_some_and(|id| self.continues(id))
            });
        self.send(Event::Watch {
            already_starting,
            main_session: self.main_session(),
        });
    }

    /// The channel on screen is the one the viewer returned to: its parked
    /// resume, if any, restores.
    pub(super) fn returned_to_current(self) {
        self.send(Event::ReturnedToCurrent);
    }

    /// Whether a resume is parked at all, whatever session is on screen now.
    #[cfg(test)]
    pub(super) fn has_parked_resume(self) -> bool {
        self.store.parked().is_some()
    }

    /// [`switch_delay_ticket`] by the name the characterization tests ask.
    #[cfg(test)]
    fn on_switch_cancel(self) -> Option<u64> {
        switch_delay_ticket(self.owner)
    }

    /// The switch delay armed under `ticket` is gone and nothing tuned: the
    /// state releases the parked resume unless another choice took over.
    fn switch_delay_cancelled(self, ticket: u64) {
        let main_session = self.main_session();
        self.send(Event::PendingEnded {
            why: Why::DelayCancelled {
                ticket,
                waiting_for_admission: self.waiting_for_admission(),
                main_session,
            },
            main_session,
        });
    }

    /// Whether the main surface waits on staged work or a parked resume
    /// for the session on screen.
    pub(super) fn staged_on_main(self) -> bool {
        self.store.staged_on_main(self.main_session())
    }

    pub(super) fn has_deferred_reauthorization(self) -> bool {
        self.store.parked().is_some_and(|session| {
            crate::playback::player::main_session(self.owner) == Some(session)
        })
    }

    fn id(self, ticket: u64) -> Option<TuneId> {
        Some(TuneId {
            owner: self.owner,
            surface: Some(self.surface),
            origin: NonZeroU64::new(ticket)?,
        })
    }

    /// The identity of work the state holds.
    pub(super) fn work_id(self, work: Work) -> Option<TuneId> {
        Some(TuneId {
            owner: self.owner,
            surface: work.surface,
            origin: NonZeroU64::new(work.ticket)?,
        })
    }

    /// The work held in `slot`, as the state has it.
    pub(super) fn pending_at(self, slot: usize) -> Option<Work> {
        self.store.pending_at(slot)
    }

    /// The main surface's work, while it is still the viewer's choice.
    pub(super) fn main_request(self) -> Option<Work> {
        self.store.main_request()
    }

    /// Forwards the first tune of a window: a new request.
    pub(super) fn begin(self, history: LiveHistoryTiming) -> Option<TuneRequest> {
        let id = self.id(self
            .send(Event::Request {
                main_session: self.main_session(),
            })
            .issued?)?;
        Some(TuneRequest {
            id,
            kind: TuneKind::Select(history),
        })
    }

    pub(super) fn cancel_selection(self, id: TuneId) {
        if id.is_main() {
            notify(
                self.owner,
                self.store.select(SelectionStep::Cancel(id)).outcome,
            );
        }
    }

    /// An already playing session of the main surface serves the waiting
    /// choice `id`: `admitted` runs, then history and the outcome follow, in
    /// that order.
    pub(super) fn reuse_selection(self, id: TuneId, admitted: impl FnOnce()) -> bool {
        if !id.is_main() {
            return false;
        }
        let Some(player) = crate::root::player::try_player(self.owner) else {
            return false;
        };
        let session = player.main().health.with_untracked(Health::session);
        let decision = self.store.select(SelectionStep::Reuse { id, session });
        if decision.outcome != Some(Outcome::Reused(id)) {
            return false;
        }
        admitted();
        selection::apply(self.owner, decision);
        true
    }

    /// A tune continues after a wait (a guide page, a capacity wait): a new
    /// generation under the same origin.
    pub(super) fn resume(self) -> u64 {
        self.send(Event::Continue).issued.unwrap_or(0)
    }

    /// A tile's choice: a new auxiliary generation (after the main slot's
    /// work retires).
    pub(super) fn next_auxiliary(self) -> u64 {
        self.send(Event::NextAuxiliary).auxiliary.unwrap_or(0)
    }

    /// A transport refresh must not displace the viewer's next choice.
    /// Preserve the original ID if the verified feed is still starting.
    pub(super) fn reopen(self, surface: usize, kind: Reopen) -> Option<TuneRequest> {
        if surface != 0 {
            return Some(TuneRequest {
                id: self.tile_id(surface)?,
                kind: TuneKind::Reopen(kind),
            });
        }
        crate::root::player::try_player(self.owner)?;
        let facts = self.store.selection();
        let starting = facts.starting.map(|id| {
            // A ticket of another window or surface is never ours.
            if self.owner == id.owner && Some(self.surface) == id.surface {
                id.origin.get()
            } else {
                0
            }
        });
        let sent = self.send(Event::Reopen {
            kind: match kind {
                Reopen::Reauthorize => TuneKindWork::Reauthorize,
                Reopen::Retry => TuneKindWork::Retry,
            },
            main_session: self.main_session(),
            waiting_for_admission: facts.waiting.is_some(),
            starting,
        });
        Some(TuneRequest {
            id: self.id(sent.reopened?)?,
            kind: TuneKind::Reopen(kind),
        })
    }

    // A PIN on the main player may be granted, canceled or replaced while
    // a tile reopens. Only stopping or replacing that tile retires its session.
    fn tile_id(self, surface: usize) -> Option<TuneId> {
        let session = crate::playback::player::surface_session(self.owner, surface)?;
        Some(TuneId {
            owner: self.owner,
            surface: Some(surface),
            origin: NonZeroU64::new(session)?,
        })
    }

    pub(super) fn waiting_for_admission(self) -> bool {
        self.store.selection().waiting.is_some()
    }

    pub(super) fn auxiliary(self, kind: TuneKind) -> Option<TuneRequest> {
        let sent = self.send(Event::RequestTile {
            main_session: self.main_session(),
        });
        let id = TuneId {
            owner: self.owner,
            surface: None,
            origin: NonZeroU64::new(sent.auxiliary?)?,
        };
        Some(TuneRequest { id, kind })
    }

    pub(crate) fn continues(self, id: TuneId) -> bool {
        self.owner == id.owner
            && Some(self.surface) == id.surface
            && self.owner.is_live()
            && self.store.continues(id.origin.get())
    }

    pub(super) fn is_original(self, id: TuneId) -> bool {
        if self.surface == 0
            && let Some(surface) = id.surface
            && surface != 0
        {
            return self.owner.is_live() && self.tile_id(surface) == Some(id);
        }
        if id.surface.is_none() {
            return self.owner == id.owner && self.auxiliary_current(id.origin.get());
        }
        self.continues(id) && self.is_current(id.origin.get())
    }

    pub(super) fn auxiliary_current(self, ticket: u64) -> bool {
        self.owner.is_live() && self.store.auxiliary_current(ticket)
    }

    /// A newer choice owns the window. Only retire our own wait when the
    /// original target disappeared while a connection was closing.
    fn after_capacity(
        self,
        ticket: u64,
        id: TuneId,
        schedule: &dyn Schedule,
        choice: &iptv_core::live::ChannelTarget,
    ) -> Option<usize> {
        if !self.is_current(ticket) {
            return None;
        }
        let channel = resolve_live(schedule, choice);
        if channel.is_none() {
            self.owner.run(|| retire(self.owner, id));
        }
        channel
    }

    pub(crate) fn is_current(self, ticket: u64) -> bool {
        self.owner.is_live() && self.store.is_current(ticket)
    }
}

/// The ticket a switch delay armed now can release: set while a parked resume
/// waits for the session on screen. A PIN or an admission in progress owns its
/// own outcome.
pub(crate) fn switch_delay_ticket(ui: nsh_core::prelude::Owner) -> Option<u64> {
    let epoch = LiveTuneEpoch::of(ui)?;
    if !epoch.has_deferred_reauthorization() || epoch.waiting_for_admission() {
        return None;
    }
    epoch.store.ticket()
}

/// What browsing tells the window's tune.
pub(crate) enum BrowseReport {
    /// A channel was chosen: a pending tune for another one retires.
    Chose(Option<usize>),
    /// The viewer returned to the channel on screen.
    ReturnedToCurrent,
    /// A switch delay ended with nothing tuned; `ticket` is what
    /// [`switch_delay_ticket`] answered when it was armed.
    SwitchDelayCancelled { ticket: u64 },
}

/// The one entry for browsing into the window's tune. A window without a tune
/// owner ignores it.
pub(crate) fn on_browse(ui: nsh_core::prelude::Owner, report: BrowseReport) {
    let Some(epoch) = LiveTuneEpoch::of(ui) else {
        return;
    };
    match report {
        BrowseReport::Chose(channel) => epoch.choose_live(channel),
        BrowseReport::ReturnedToCurrent => epoch.returned_to_current(),
        BrowseReport::SwitchDelayCancelled { ticket } => epoch.switch_delay_cancelled(ticket),
    }
}

/// What a test reads of the window's main choice.
#[cfg(test)]
pub(crate) fn selection_facts(ui: Owner) -> SelectionFacts {
    LiveTuneEpoch::of(ui)
        .expect("the window has a tune")
        .selection()
}

/// What the window passes its player (`root::player::build_player_store_with`):
/// its reports and requests to start come to the tune owner, and the tune
/// store answers the two questions the player asks about the main surface's
/// pending choice.
pub(crate) fn player_listener(owner: Owner) -> PlayerListener {
    let tune = move || owner.run(WindowSet::lookup).tune();
    PlayerListener {
        report: std::rc::Rc::new(move |report| on_player_report(owner, report)),
        start: std::rc::Rc::new(move |intent| {
            enter(owner, intent);
        }),
        staged_on_main: std::rc::Rc::new(move |session| {
            tune().is_some_and(|tune| tune.staged_on_main(session))
        }),
        waiting_on_main: std::rc::Rc::new(move || {
            tune().is_some_and(|tune| tune.main_request().is_some())
        }),
        ..PlayerListener::default()
    }
}

/// What the player reports to the window's tune, carried out in the order the
/// player made the reports. A report is a new event for the tune state: it
/// steps the state as it is when the report arrives, and the effects an
/// earlier, still-running step returned run to their end, each checking its
/// own ticket (`drop_work`, `StageReleased`) instead of assuming the state it
/// was decided in.
pub(crate) fn on_player_report(ui: nsh_core::prelude::Owner, report: PlayerReport) {
    match report {
        PlayerReport::SessionPhase {
            surface,
            session,
            phase,
        } => selection::observe(ui, surface, session, &phase),
        PlayerReport::SessionContinued {
            surface,
            previous,
            next,
            kind,
        } => selection::continued(ui, surface, previous, next, kind),
        PlayerReport::LeftLive { surface } => {
            if let Some(epoch) = LiveTuneEpoch::of(ui)
                && epoch.surface == surface
            {
                epoch.leave();
            }
            // The tune retired first; the choice it left ends after it.
            selection::stop(ui, surface);
        }
        PlayerReport::MainDisplaced { session } => {
            if let Some(epoch) = LiveTuneEpoch::of(ui) {
                epoch.send(Event::DeferReauthorization { session });
            }
        }
    }
}

/// The one entry into a tune: every caller names an intent. Playback paths
/// reach it through the player's `tune_entry` hook, the owner's own callers
/// directly. Returns whether a start was made (see [`enter_after`]).
pub(crate) fn enter(ui: nsh_core::prelude::Owner, intent: TuneIntent) -> bool {
    enter_after(ui, intent, || true)
}

/// [`enter`] with a step that runs once the guide's block has let the
/// channel through and before the start (a caller moving the list the start
/// reads its history group from): it answers whether to go on. The guide's
/// block (`allow_guide_channel`: the viewer's own block of a channel or its
/// group, with its toast) is decided here, before any ticket is issued, any
/// PIN is asked, or the caller's step runs. Returns `false` when nothing was
/// started (blocked, or the step took the start elsewhere), so a caller only
/// presents a start that happened.
pub(crate) fn enter_after(
    ui: nsh_core::prelude::Owner,
    intent: TuneIntent,
    before: impl FnOnce() -> bool,
) -> bool {
    match intent {
        TuneIntent::Channel {
            channel,
            playback,
            group,
        } => gated_tune(ui, channel, playback, group, before),
        TuneIntent::LastChannel => previous_channel(ui, Box::new(before)),
        TuneIntent::GoLive => {
            let Some(channel) = crate::root::player::playing_untracked(ui) else {
                return false;
            };
            if !matches!(
                crate::root::player::playback_untracked(ui),
                Playback::CatchUp { .. }
            ) {
                return false;
            }
            if !gated_tune(ui, channel, Playback::Live, TuneGroup::Continue, || true) {
                return false;
            }
            crate::root::panels::present_started(ui, crate::root::panels::Started::InPlace);
            true
        }
    }
}

/// The guide's block, the caller's step, then the start (see [`enter_after`]).
fn gated_tune(
    ui: nsh_core::prelude::Owner,
    channel: usize,
    playback: Playback,
    group: TuneGroup,
    before: impl FnOnce() -> bool,
) -> bool {
    if !crate::playback::player::allow_guide_channel(channel) || !before() {
        return false;
    }
    tune(ui, channel, playback, group);
    true
}

/// Starts `channel` live or from the archive, coordinating cast guards,
/// external-player cancellation, parental + capacity admission, and handover.
pub(crate) fn tune(
    ui: nsh_core::prelude::Owner,
    channel: usize,
    playback: Playback,
    group: TuneGroup,
) {
    tune_with_grant(ui, channel, playback, None, group, true);
}

/// Starts `channel` with an optional pre-verified parental grant.
pub(crate) fn tune_with_grant(
    ui: nsh_core::prelude::Owner,
    channel: usize,
    playback: Playback,
    grant: Option<VerifiedGrant>,
    group: TuneGroup,
    can_wait: bool,
) {
    let Some(request) = begin(ui, LiveHistoryTiming::OnStart) else {
        return;
    };
    Tune {
        request,
        group,
        reply: None,
    }
    .dispatch(ui, channel, playback, grant, can_wait);
}

fn begin(ui: Owner, history: LiveHistoryTiming) -> Option<TuneRequest> {
    LiveTuneEpoch::of(ui)?.begin(history)
}

/// Use ordinary admission and report the selection's outcome to its registrant.
pub(super) fn tune_registered(
    ui: Owner,
    channel: usize,
    playback: Playback,
    history: LiveHistoryTiming,
    register: impl FnOnce(TuneId),
) {
    let Some(request) = begin(ui, history) else {
        return;
    };
    register(request.id);
    Tune {
        request,
        group: TuneGroup::Current,
        reply: None,
    }
    .dispatch(ui, channel, playback, None, true);
}

/// The caller checks whether its choice still owns the destination. A delayed
/// admission reports the resolved row, which can move during a guide refresh.
pub(super) fn tune_scoped(
    ui: Owner,
    channel: usize,
    playback: Playback,
    current: impl Fn() -> bool + 'static,
    admitted: impl Fn(usize) + 'static,
) {
    if !current() {
        return;
    }
    if let Some(request) = begin(ui, LiveHistoryTiming::OnStart) {
        Tune {
            request,
            group: TuneGroup::Current,
            reply: Some(AdmissionReply {
                current: Rc::new(current),
                admitted: Rc::new(admitted),
            }),
        }
        .dispatch(ui, channel, playback, None, true);
    }
}

#[derive(Clone)]
struct AdmissionReply {
    current: Rc<dyn Fn() -> bool>,
    admitted: Rc<dyn Fn(usize)>,
}

impl AdmissionReply {
    fn expired(&self) -> bool {
        !(self.current)()
    }

    fn deliver(self, channel: usize) {
        if !self.expired() {
            (self.admitted)(channel);
        }
    }
}

#[derive(Clone)]
struct Tune {
    reply: Option<AdmissionReply>,
    request: TuneRequest,
    group: TuneGroup,
}

impl Tune {
    fn dispatch(
        self,
        ui: Owner,
        channel: usize,
        playback: Playback,
        grant: Option<VerifiedGrant>,
        can_wait: bool,
    ) {
        let id = self.request.id;
        if self.reply.as_ref().is_some_and(AdmissionReply::expired) {
            retire(ui, id);
            return;
        }
        if matches!(
            self.start(ui, channel, playback, grant, can_wait),
            PlayAdmission::Rejected
        ) {
            retire(ui, id);
        }
    }

    fn start(
        self,
        ui: Owner,
        channel: usize,
        playback: Playback,
        grant: Option<VerifiedGrant>,
        can_wait: bool,
    ) -> PlayAdmission {
        let Some(surface) = crate::root::player::surface(ui) else {
            return PlayAdmission::Rejected;
        };
        #[cfg(feature = "test-support")]
        crate::test_support::playback::record_tune_request(surface);
        if !cast_allows(ui, playback) {
            return PlayAdmission::Rejected;
        }
        crate::playback::external_player::cancel_pending(ui);
        if !crate::playback::player::allow_guide_channel(channel) {
            return PlayAdmission::Rejected;
        }
        if let Playback::CatchUp {
            start,
            offset,
            window: Some(window),
        } = playback
        {
            let owner = crate::wiring::runtime_owner::runtime();
            let schedule = owner.schedule();
            let Some((epg, local)) = iptv_guide::combined::epg_channel(&*schedule, channel) else {
                return PlayAdmission::Rejected;
            };
            let Some(pending) = crate::playback::player::PendingArchive::capture(
                &*schedule,
                channel,
                start,
                offset,
                Some(window),
            ) else {
                return PlayAdmission::Rejected;
            };
            // Search can select an indexed listing from an older, unloaded day.
            // Verify it before consuming a PIN or replacing the active player.
            if !epg.supports_archive(local, window) {
                crate::kit::toast::notify(crate::kit::i18n::tr("Channel unavailable"));
                return PlayAdmission::Rejected;
            }
            let at = epg.stored_epg_time(local, window.start);
            if !epg.ensure_loaded(at) {
                let Some(epoch) = LiveTuneEpoch::of(ui) else {
                    return PlayAdmission::Rejected;
                };
                let ticket = epoch.resume();
                crate::wiring::data::pages::wait_for_page(&owner, epg, at, move |result| {
                    if !epoch.is_current(ticket) {
                        return;
                    }
                    ui.run(|| {
                        if self.reply.as_ref().is_some_and(AdmissionReply::expired) {
                            retire(ui, self.request.id);
                            return;
                        }
                        let schedule = crate::wiring::runtime_owner::schedule();
                        if let Some((row, playback)) =
                            result.ok().and_then(|_| pending.remap(&*schedule))
                        {
                            self.dispatch(ui, row, playback, grant, can_wait);
                        } else {
                            retire(ui, self.request.id);
                            crate::kit::toast::notify(crate::kit::i18n::tr(
                                "Guide time changed. Choose the program again.",
                            ));
                        }
                    });
                });
                return PlayAdmission::Pending;
            }
            if !pending.confirmed(&*schedule, channel, crate::kit::clock::wall_unix()) {
                crate::kit::toast::notify(crate::kit::i18n::tr(
                    "Guide time changed. Choose the program again.",
                ));
                return PlayAdmission::Rejected;
            }
        }
        match admit_and_reserve_for_play(
            ui,
            surface,
            channel,
            playback,
            grant,
            Some(&self),
            can_wait,
        ) {
            PlayAdmission::Admitted => {}
            other => return other,
        }
        if surface == 0 && playback == Playback::Live && crate::root::cast::change(ui, channel) {
            // A cast handoff never starts the local player.
            return PlayAdmission::Rejected;
        }
        if surface != 0 {
            crate::playback::player::start_secondary_admitted(ui, channel);
        } else {
            if let Some(epoch) = LiveTuneEpoch::of(ui) {
                epoch.send(Event::SurfaceOwned);
            }
            selection::start_main(ui, channel, playback, self.group, self.request, None);
        }
        if let Some(reply) = self.reply {
            reply.deliver(channel);
        }
        PlayAdmission::Admitted
    }
}

/// Retires an unpublished admission and resumes its parked predecessor.
pub(super) fn retire(ui: Owner, id: TuneId) {
    if let Some(epoch) = LiveTuneEpoch::of(ui).filter(|epoch| epoch.continues(id)) {
        epoch.send(Event::PendingEnded {
            why: Why::Refused {
                ticket: id.origin.get(),
            },
            main_session: None,
        });
    }
}

/// Closes multiview and stops the local player for cast handoff.
pub(crate) fn cast_stop_local(ui: nsh_core::prelude::Owner, target: &Target) {
    crate::playback::multiview::close(ui);
    crate::playback::player::stop_for_handoff(ui, target);
}

/// Applies a pause-state change during cast or local playback handoff.
pub(crate) fn cast_set_paused(ui: nsh_core::prelude::Owner, paused: bool, local_player: bool) {
    if local_player {
        crate::playback::player::set_paused(ui, paused);
    } else {
        crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPaused(paused));
    }
}

/// Returns to local live playback and restores pause if the tune succeeds.
pub(crate) fn cast_return(
    ui: nsh_core::prelude::Owner,
    channel: usize,
    restore_paused: Option<bool>,
) {
    #[cfg(feature = "test-support")]
    let _prep_hint = iptv_runtime::Runtime::source_preparation_hint(0, "cast_return");
    tune(ui, channel, Playback::Live, TuneGroup::Continue);
    if let Some(old_paused) = restore_paused
        && crate::root::player::playing_untracked(ui) == Some(channel)
    {
        crate::root::player::command(
            ui,
            crate::root::player::PlayerCommand::SetPaused(old_paused),
        );
    }
}

/// Plays a recent channel live, full screen, focusing it in the guide and showing its banner.
pub(crate) fn play_recent(ui: nsh_core::prelude::Owner, channel: usize) {
    crate::guide::lists::show_channel(ui, channel);
    if !crate::root::player::facts(ui).is_some_and(|f| f.is_playing_live_untracked(channel)) {
        tune(ui, channel, Playback::Live, TuneGroup::Current);
    }
    crate::root::chrome::apply(
        ui,
        crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
    );
    // Not `present_started`: this hides whatever panel is open first, then
    // shows the banner, where `Started::Watch` leaves an open panel alone.
    crate::root::panels::command(ui, crate::root::panels::PanelCommand::HideAndShowBanner);
}

/// Runs `start` for a pending startup resume, at once or after its PIN.
/// `start` still plays through
/// [`admit_and_reserve_for_play`], which then admits it.
pub(crate) fn admitted(
    ui: nsh_core::prelude::Owner,
    player: crate::playback::player::Player,
    channel: usize,
    name: String,
    start: impl FnOnce(usize, String) + 'static,
) {
    let Some(parental) = ui.run(WindowSet::lookup).parental() else {
        start(channel, name);
        return;
    };
    let owner = crate::wiring::runtime_owner::runtime();
    match crate::wiring::viewing::live_target(ui, channel) {
        Some(target) if !owner.parental_allowed(&target) => {
            let tune_epoch = LiveTuneEpoch::of(ui);
            let ticket = tune_epoch.map(LiveTuneEpoch::advance).unwrap_or(0);
            let current = owner.clone();
            // A refresh changes the generation even when the browser stays
            // on the same playlist. Keep the PIN tied to what is being browsed.
            let browser = move || {
                (
                    current.shown_source(),
                    crate::wiring::data::combined::active(&current),
                )
            };
            let at_prompt = browser();
            let Some(choice) = capture_live(&*owner.schedule(), channel) else {
                return;
            };
            // request_if grants access before invoking start. Reject a reused
            // key before the grant as well as at the playback handoff.
            let grant_choice = choice.clone();
            let grant_owner = owner.clone();
            let still_current = move || {
                ui.is_live()
                    && player.resume_pending()
                    && browser() == at_prompt
                    && tune_epoch.is_none_or(|epoch| epoch.is_current(ticket))
                    && resolve_live(&*grant_owner.schedule(), &grant_choice).is_some()
            };
            parental.request_if(target, still_current, move || {
                let schedule = owner.schedule();
                if let Some(channel) = resolve_live(&*schedule, &choice) {
                    start(channel, schedule.channel_name(channel));
                }
            });
        }
        _ => start(channel, name),
    }
}

enum PlayAdmission {
    Admitted,
    Pending,
    Rejected,
}

fn no_window_capacity(surface: usize) {
    crate::kit::toast::notify_on(
        surface,
        crate::kit::i18n::tr(
            "No provider connection available; stop another stream or check Streams at once",
        ),
    );
}

/// Who asks for a start. What the pipeline does for it depends on this, so it
/// is a name, not the presence of a tune.
#[derive(Clone, Copy)]
enum Starter<'a> {
    /// A viewer's tune, on the main or a secondary window: the cast checks,
    /// the capacity pre-wait of a secondary window and the tune's tickets.
    Tune(&'a Tune),
    /// A multiview tile: the guide's block only.
    Tile,
    /// A start its caller drives (a Sports game): the caller brings the
    /// source and the target and opens its own PIN prompt. The pipeline gives
    /// it the guide's block, the reservation, the commit and the capacity
    /// notice, and takes no tune ticket. A live main start the caller hands to
    /// the cast device (`cast`) reserves no provider stream, as a tune does.
    Driven {
        source: (iptv_library::SourceId, &'a str),
        target: &'a Target,
        cast: bool,
    },
}

/// One start, as the admission pipeline sees it.
#[derive(Clone, Copy)]
struct Step<'a> {
    surface: usize,
    channel: usize,
    playback: Playback,
    starter: Starter<'a>,
    /// Whether a secondary window may still wait for a closing slot.
    can_wait: bool,
}

impl<'a> Step<'a> {
    /// The tune a delayed answer continues; `None` for a tile or a driven start.
    fn tune(&self) -> Option<&'a Tune> {
        match self.starter {
            Starter::Tune(tune) => Some(tune),
            Starter::Tile | Starter::Driven { .. } => None,
        }
    }
}

/// Why a phase stopped a start.
enum Stop {
    /// Settled: refused, or pending a slot or a PIN already asked for.
    Done(PlayAdmission),
    /// The PIN is needed; whoever drives the start asks for it.
    Pin { required: Target, ticket: u64 },
}

/// What [`reserve`] holds for [`commit`].
struct Admission {
    held: Held,
    source: Option<(iptv_library::SourceId, String)>,
    target: Option<Target>,
    /// The channel surface 0 leaves, when it changes.
    leaving: Option<Target>,
    grant: Option<VerifiedGrant>,
    /// Keeps a PIN prompt tied to this start.
    ticket: u64,
}

fn viewing_request<'a>(
    step: Step<'_>,
    source: &'a Option<(iptv_library::SourceId, String)>,
    target: &'a Option<Target>,
) -> ViewingRequest<'a> {
    ViewingRequest {
        surface: step.surface,
        source: source.as_ref().map(|(s, k)| (*s, k.as_str())),
        kind: viewing_kind(step.playback),
        target: target.as_ref(),
    }
}

/// A live start may share a provider stream; any other opens an independent
/// archive input.
fn viewing_kind(playback: Playback) -> ViewingKind {
    if matches!(playback, Playback::Live) {
        ViewingKind::Live
    } else {
        ViewingKind::Archive
    }
}

/// A cast request in flight refuses a start, with the notice.
pub(crate) fn cast_not_busy(ui: Owner) -> bool {
    if nsh_core::prelude::untracked(|| crate::root::cast::is_busy(ui)) {
        crate::kit::toast::notify(crate::kit::i18n::tr(
            "Wait for the current cast request to finish.",
        ));
        return false;
    }
    true
}

/// The cast checks of a tune, each refusal with its notice.
pub(crate) fn cast_allows(ui: Owner, playback: Playback) -> bool {
    cast_not_busy(ui)
        && (playback == Playback::Live || !crate::root::cast::refuse_local_playback(ui))
}

/// The checks a start must pass, run by both phases so no caller can skip the
/// re-check. They change nothing; a refusal shows its notice. A tile and a
/// driven start have no cast check here, only the guide's block.
fn guards(ui: Owner, step: Step<'_>) -> bool {
    (!matches!(step.starter, Starter::Tune(_)) || cast_allows(ui, step.playback))
        && crate::playback::player::allow_guide_channel(step.channel)
}

/// Single synchronous admission-and-reservation gate for `Ui::play` and
/// `player::start_surface`: [`reserve`], then [`commit`] with nothing between.
///
/// Returns `Admitted` only when parental admission and viewing capacity
/// reservation both succeed on `surface` (consuming `grant` and leaving the
/// previous channel on surface 0 if different). When the PIN is needed, opens
/// the window's parental prompt in grant-handoff mode and retries with the
/// resulting [`VerifiedGrant`] if the tune is still current.
fn admit_and_reserve_for_play(
    ui: nsh_core::prelude::Owner,
    surface: usize,
    channel: usize,
    playback: Playback,
    grant: Option<VerifiedGrant>,
    tune: Option<&Tune>,
    can_wait: bool,
) -> PlayAdmission {
    let step = Step {
        surface,
        channel,
        playback,
        starter: tune.map_or(Starter::Tile, Starter::Tune),
        can_wait,
    };
    match reserve(ui, step, grant).and_then(|admission| commit(ui, step, admission)) {
        Ok(Committed) => PlayAdmission::Admitted,
        Err(Stop::Done(stopped)) => stopped,
        Err(Stop::Pin { required, ticket }) => prompt(ui, step, ticket, required),
    }
}

/// Phase one: the guards, a secondary window's capacity pre-wait, then the
/// runtime's PIN check and reservation. `Err` is a start that stops here:
/// refused, or pending a slot, or needing the PIN.
fn reserve(ui: Owner, step: Step<'_>, grant: Option<VerifiedGrant>) -> Result<Admission, Stop> {
    if !guards(ui, step) {
        return Err(Stop::Done(PlayAdmission::Rejected));
    }
    let Step {
        surface,
        channel,
        playback,
        starter,
        can_wait,
    } = step;
    let tune = step.tune();
    let tune_epoch = LiveTuneEpoch::of(ui);
    // A tile's authorization cannot consume the main tune's continuation, and
    // a driven start has its own continuation, so takes no ticket.
    let ticket = match starter {
        Starter::Driven { .. } => 0,
        Starter::Tune(_) => tune_epoch.map_or(0, LiveTuneEpoch::resume),
        Starter::Tile => tune_epoch.map_or(0, LiveTuneEpoch::next_auxiliary),
    };
    let owner = crate::wiring::runtime_owner::runtime();
    let target = match starter {
        Starter::Driven { target, .. } => Some(target.clone()),
        Starter::Tune(_) | Starter::Tile => crate::wiring::viewing::live_target(ui, channel),
    };

    let secondary = surface != 0 && tune.is_some();
    // Do not grant parental access to a secondary window unless it has capacity.
    if secondary {
        let schedule = owner.schedule();
        if let Some(choice) = capture_live(&*schedule, channel)
            && let Some((source, key)) = crate::wiring::data::combined::owner(&owner, &choice.key)
        {
            match owner.live_viewing_capacity(Some(surface), source, &key) {
                LiveViewingCapacity::Available => {}
                LiveViewingCapacity::Closing
                    if can_wait
                        && playback == Playback::Live
                        && let Some(tune) = tune =>
                {
                    let tune = tune.clone();
                    let wait = owner.wait_for_live_viewing_capacity(Some(surface), source, key);
                    crate::wiring::tasks::spawn_in_app(async move {
                        wait.await;
                        if let Some(epoch) = tune_epoch
                            && let Some(channel) = epoch.after_capacity(
                                ticket,
                                tune.request.id,
                                &*owner.schedule(),
                                &choice,
                            )
                        {
                            ui.run(|| tune.dispatch(ui, channel, playback, grant, false));
                        }
                    });
                    return Err(Stop::Done(PlayAdmission::Pending));
                }
                LiveViewingCapacity::Full | LiveViewingCapacity::Closing => {
                    no_window_capacity(surface);
                    return Err(Stop::Done(PlayAdmission::Rejected));
                }
            }
        }
    }

    // A driven start brings its source and names what it leaves when it commits.
    let (leaving, source) = if let Starter::Driven { source, cast, .. } = starter {
        (None, (!cast).then(|| (source.0, source.1.to_owned())))
    } else {
        let casting_live =
            surface == 0 && playback == Playback::Live && owner.cast_target().is_some();
        let leaving = if surface == 0 {
            crate::root::player::playing_untracked(ui)
                .filter(|old| *old != channel)
                .and_then(|old| crate::wiring::viewing::live_target(ui, old))
        } else {
            None
        };
        let source = if !casting_live {
            crate::wiring::viewing::reservation_source(channel)
        } else {
            None
        };
        (leaving, source)
    };

    match owner.reserve_viewing_for(&viewing_request(step, &source, &target), grant.as_ref()) {
        Reserved::Held(held) => Ok(Admission {
            held,
            source,
            target,
            leaving,
            grant,
            ticket,
        }),
        Reserved::CapacityFull => Err(Stop::Done(capacity_full(step))),
        Reserved::ParentalRequired(required) => Err(Stop::Pin { required, ticket }),
    }
}

/// Phase two: the guards again, then the runtime's grant and parental
/// bookkeeping.
fn commit(ui: Owner, step: Step<'_>, admission: Admission) -> Result<Committed, Stop> {
    let owner = crate::wiring::runtime_owner::runtime();
    if !guards(ui, step) {
        release(&owner, step, admission.held);
        return Err(Stop::Done(PlayAdmission::Rejected));
    }
    settle(&owner, step, admission)
}

/// A driven start's caller holds the reservation in its own tune state and
/// releases it there (the state then restores what played before); a release
/// here would leave that state with nothing to restore.
fn release(owner: &Runtime, step: Step<'_>, held: Held) {
    if !matches!(step.starter, Starter::Driven { .. }) {
        owner.release_viewing_reservation(held);
    }
}

/// The runtime's half of phase two, after the guards.
fn settle(owner: &Runtime, step: Step<'_>, admission: Admission) -> Result<Committed, Stop> {
    let Admission {
        held,
        source,
        target,
        leaving,
        grant,
        ticket,
    } = admission;
    let request = viewing_request(step, &source, &target);
    match owner.commit_viewing(held, &request, grant, leaving.as_ref()) {
        Ok(Committed) => Ok(Committed),
        Err(Refused::ParentalRequired(required)) => {
            // Releasing is by revision and idempotent; do not rely on the
            // runtime having done it.
            release(owner, step, held);
            Err(Stop::Pin { required, ticket })
        }
        // A newer start holds the surface now.
        Err(Refused::Superseded) => Err(Stop::Done(PlayAdmission::Rejected)),
    }
}

/// A start its caller drives: Sports' game on the main surface or on a tile.
/// The caller brings the source and the target, keeps its own cast rule, opens
/// its own PIN prompt and releases its own reservation; it gets the same guide
/// guard, reservation and commit as a tune (see [`Starter::Driven`]).
pub(crate) struct Driven<'a> {
    pub(crate) surface: usize,
    pub(crate) channel: usize,
    pub(crate) playback: Playback,
    pub(crate) source: (iptv_library::SourceId, &'a str),
    pub(crate) target: &'a Target,
    /// A live main start handed to the cast device: no provider stream of its
    /// own is reserved (the cast store takes its own).
    pub(crate) cast: bool,
}

/// Why a driven start stopped.
pub(crate) enum DrivenStop {
    /// Refused (the guide's block, no capacity, a newer start holds the
    /// surface). The caller releases what it holds.
    Refused,
    /// The PIN is needed for this target.
    Pin(Target),
}

impl Driven<'_> {
    /// What the start asks of the runtime, for the reservation and again for
    /// the commit: the same facts, so the two cannot disagree.
    #[cfg(test)]
    pub(crate) fn request(&self) -> ViewingRequest<'_> {
        ViewingRequest {
            surface: self.surface,
            source: (!self.cast).then_some(self.source),
            kind: viewing_kind(self.playback),
            target: Some(self.target),
        }
    }

    /// The runtime's commit alone, after the guards (the guards need a window).
    #[cfg(test)]
    pub(crate) fn settle(
        &self,
        owner: &Runtime,
        held: Held,
        grant: Option<VerifiedGrant>,
        leaving: Option<Target>,
    ) -> Result<Committed, DrivenStop> {
        Ok(settle(
            owner,
            self.step(),
            self.admission(held, grant, leaving),
        )?)
    }

    fn admission(
        &self,
        held: Held,
        grant: Option<VerifiedGrant>,
        leaving: Option<Target>,
    ) -> Admission {
        Admission {
            held,
            source: (!self.cast).then(|| (self.source.0, self.source.1.to_owned())),
            target: Some(self.target.clone()),
            leaving,
            grant,
            ticket: 0,
        }
    }

    fn step(&self) -> Step<'_> {
        Step {
            surface: self.surface,
            channel: self.channel,
            playback: self.playback,
            starter: Starter::Driven {
                source: self.source,
                target: self.target,
                cast: self.cast,
            },
            can_wait: false,
        }
    }
}

impl From<Stop> for DrivenStop {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Pin { required, .. } => Self::Pin(required),
            Stop::Done(_) => Self::Refused,
        }
    }
}

/// Phase one for a driven start: the guards, then the runtime's PIN check and
/// reservation. The grant comes back with the reservation for the commit.
pub(crate) fn reserve_driven(
    ui: Owner,
    start: &Driven<'_>,
    grant: Option<VerifiedGrant>,
) -> Result<(Held, Option<VerifiedGrant>), DrivenStop> {
    let admission = reserve(ui, start.step(), grant)?;
    Ok((admission.held, admission.grant))
}

/// Phase two for a driven start: the guards again, then the runtime's grant
/// and parental bookkeeping. On a refusal the reservation is still held, for
/// the caller to release.
pub(crate) fn commit_driven(
    ui: Owner,
    start: &Driven<'_>,
    held: Held,
    grant: Option<VerifiedGrant>,
    leaving: Option<Target>,
) -> Result<Committed, DrivenStop> {
    Ok(commit(
        ui,
        start.step(),
        start.admission(held, grant, leaving),
    )?)
}

fn capacity_full(step: Step<'_>) -> PlayAdmission {
    capacity_notice(step.surface, step.tune().is_some());
    PlayAdmission::Rejected
}

/// The notice for a start with no free provider connection: a window's own
/// (`secondary`: a tune on another window) or the main surface's toast, which
/// names a recording as the likely holder.
pub(crate) fn capacity_notice(surface: usize, secondary: bool) {
    if surface != 0 {
        no_window_capacity(if secondary { surface } else { 0 });
    } else {
        crate::kit::toast::notify(crate::kit::i18n::tr(
            "No provider connection available while recording; stop a recording or check Streams at once",
        ));
    }
}

/// Opens the PIN prompt for a start either phase turned back.
fn prompt(ui: Owner, step: Step<'_>, ticket: u64, required: Target) -> PlayAdmission {
    let Step {
        surface,
        channel,
        playback,
        ..
    } = step;
    let tune = step.tune();
    let tune_epoch = LiveTuneEpoch::of(ui);
    let auxiliary = tune.is_none();
    let scope = tune.and_then(|t| t.reply.as_ref().map(|r| (r.current.clone(), t.request.id)));
    let still_current = move || {
        if let Some((current, id)) = &scope
            && !current()
        {
            if ui.is_live() {
                retire(ui, *id);
            }
            return false;
        }
        tune_epoch.is_none_or(|epoch| {
            if auxiliary {
                epoch.auxiliary_current(ticket)
            } else {
                epoch.is_current(ticket)
            }
        })
    };
    prompt_for_tune(
        ui,
        surface,
        required,
        channel,
        playback,
        tune,
        still_current,
    )
}

fn prompt_for_tune(
    ui: Owner,
    surface: usize,
    target: Target,
    channel: usize,
    playback: Playback,
    tune: Option<&Tune>,
    still_current: impl Fn() -> bool + 'static,
) -> PlayAdmission {
    let Some(parental) = ui.run(WindowSet::lookup).parental() else {
        return PlayAdmission::Rejected;
    };
    let schedule = crate::wiring::runtime_owner::schedule();
    // Resolve by identity again after a PIN, even when a guide refresh
    // moved another channel into the old row.
    let choice = capture_live(&*schedule, channel);
    let live_channel =
        move || resolve_live(&*crate::wiring::runtime_owner::schedule(), choice.as_ref()?);
    let Some(tune) = tune.cloned() else {
        // Rejection rolls back the provisional window or tile while the PIN
        // is checked. A surface number alone cannot authorize playback.
        let window = crate::root::player_windows::on_surface_untracked(ui, surface)
            .map(|session| session.id);
        let resolve = live_channel.clone();
        let current = move || {
            still_current()
                && resolve().is_some_and(|channel| match window {
                    Some(id) => {
                        crate::root::player_windows::awaiting_pin(ui, id)
                            && crate::playback::player_windows::new_window_key(ui, channel)
                                .is_some()
                    }
                    None => crate::root::multiview::awaiting_pin(ui, surface),
                })
        };
        parental.request_grant_if(target, current, move |grant| {
            let Some(channel) = live_channel() else {
                return;
            };
            if let Some(id) = window {
                if crate::root::player_windows::take_rollback(ui, id) {
                    crate::playback::player_windows::open_with_grant(ui, channel, grant);
                }
            } else {
                nsh_core::prelude::batch(|| {
                    if crate::root::multiview::restore_tile(ui, surface, channel) {
                        tune_surface(ui, Destination::Tile(surface), channel, grant);
                    }
                });
            }
        });
        return PlayAdmission::Rejected;
    };
    let archive = match playback {
        Playback::Live => None,
        Playback::CatchUp {
            start,
            offset,
            window,
        } => {
            let Some(pending) = crate::playback::player::PendingArchive::capture(
                &*schedule, channel, start, offset, window,
            ) else {
                return PlayAdmission::Rejected;
            };
            Some(pending)
        }
    };
    let id = tune.request.id;
    parental.request_grant_if_with_cancel(
        target,
        still_current,
        move |grant| {
            let selection = match archive {
                Some(pending) => pending.remap(&*crate::wiring::runtime_owner::schedule()),
                None => live_channel().map(|row| (row, Playback::Live)),
            };
            if let Some((row, playback)) = selection {
                tune.dispatch(ui, row, playback, grant, true);
            } else {
                retire(ui, id);
                if playback != Playback::Live {
                    crate::kit::toast::notify(crate::kit::i18n::tr(
                        "Guide time changed. Choose the program again.",
                    ));
                }
            }
        },
        move || retire(ui, id),
    );
    PlayAdmission::Pending
}

/// Enforces parental blocks across external playback, VOD, recordings, and all
/// live surfaces.
pub(crate) fn enforce(ui: nsh_core::prelude::Owner) {
    crate::playback::external_player::enforce(ui);
    let owner = crate::wiring::runtime_owner::runtime();
    if let Some(vod) = ui.run(WindowSet::lookup).main(|main| main.vod) {
        vod.enforce_parental(|key| owner.parental_allowed(&Runtime::vod_target(key)));
    }

    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    if let Some((playing, _)) = player.vod.get_untracked()
        && (!owner.parental_allowed(&Runtime::vod_target(&playing.key))
            || playing
                .parent
                .as_ref()
                .is_some_and(|parent| !owner.parental_allowed(&Runtime::vod_target(parent))))
    {
        crate::playback::player::stop(ui);
    }
    if let Some((job, _)) = player.recorded.get_untracked() {
        let target = Target::live(job.request.source, job.request.channel.as_str());
        if !owner.parental_allowed(&target) {
            crate::playback::player::stop(ui);
        }
    }
    if let Some(early) = crate::playback::player::resume::source(ui)
        && !owner.parental_allowed(&Target::live(early.source_id, &early.key))
    {
        crate::playback::player::stop_surface(ui, 0);
    }
    for surface in 0..crate::playback::player::SURFACES {
        if let Some((channel, _)) = crate::playback::player::target(ui, surface)
            && let Some(target) = crate::wiring::viewing::live_target(ui, channel)
            && !owner.parental_allowed(&target)
        {
            crate::playback::player::stop_surface(ui, surface);
        }
    }
}

pub(crate) fn bind(ui: nsh_core::prelude::Owner) {
    let _task = set_interval(std::time::Duration::from_secs(1), move || enforce(ui));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::parental::{ParentalHooks, ParentalPort, ParentalStore};
    use crate::stores::ports::{BoxFuture, KeyboardPort, NoticePort, StoreNotice, TaskPort};
    use iptv_core::parental::Pin;
    use iptv_runtime::parental::{CommittedCredential, Error};
    use nsh_core::element::create_root;
    use std::cell::{Cell, RefCell};
    use std::task::{Context, Poll, Waker};

    #[derive(Default)]
    struct TestQueue(RefCell<Vec<BoxFuture<()>>>);
    impl TestQueue {
        fn pump(&self) {
            let waker = Waker::noop();
            let mut cx = Context::from_waker(waker);
            loop {
                let pending: Vec<_> = self.0.borrow_mut().drain(..).collect();
                if pending.is_empty() {
                    break;
                }
                let mut progressed = false;
                let mut remaining = Vec::new();
                for mut fut in pending {
                    match fut.as_mut().poll(&mut cx) {
                        Poll::Ready(()) => progressed = true,
                        Poll::Pending => remaining.push(fut),
                    }
                }
                self.0.borrow_mut().extend(remaining);
                if !progressed {
                    break;
                }
            }
        }
    }

    #[derive(Clone)]
    struct QueuePort(Rc<TestQueue>);
    impl TaskPort for QueuePort {
        fn spawn(&self, task: BoxFuture<()>) {
            self.0.0.borrow_mut().push(task);
        }
    }

    #[derive(Clone, Default)]
    struct NoopNotice;
    impl NoticePort for NoopNotice {
        fn notify(&self, _notice: StoreNotice) {}
    }

    #[derive(Clone, Default)]
    struct NoopKeyboard;
    impl KeyboardPort for NoopKeyboard {
        fn dismiss_keyboard(&self) {}
    }

    struct StubParental {
        locked: bool,
    }
    impl ParentalPort for StubParental {
        fn has_pin(&self) -> bool {
            true
        }
        fn blocked_targets(&self) -> Vec<Target> {
            Vec::new()
        }
        fn target_name(&self, _target: &Target) -> Option<String> {
            None
        }
        fn lock(&self) {}
        fn lock_settings(&self) {}
        fn grant(&self, _grant: VerifiedGrant) -> Result<(), Error> {
            Ok(())
        }
        fn enable_protection(&self, _target: &Target) -> Result<(), ()> {
            Ok(())
        }
        fn refresh(&self) -> BoxFuture<Result<(), Error>> {
            Box::pin(async { Ok(()) })
        }
        fn check(&self, _target: Target) -> BoxFuture<Result<(), Error>> {
            let locked = self.locked;
            Box::pin(async move { if locked { Err(Error::Locked) } else { Ok(()) } })
        }
        fn verify_pin(
            &self,
            _target: Target,
            _pin: Pin,
        ) -> BoxFuture<Result<VerifiedGrant, Error>> {
            Box::pin(async { Err(Error::Locked) })
        }
        fn commit_change_pin(
            &self,
            _old: Option<Pin>,
            _new: Pin,
        ) -> BoxFuture<Result<CommittedCredential, Error>> {
            Box::pin(async { Err(Error::Locked) })
        }
        fn commit_recover_pin(
            &self,
            _code: zeroize::Zeroizing<String>,
            _new: Pin,
        ) -> BoxFuture<Result<CommittedCredential, Error>> {
            Box::pin(async { Err(Error::Locked) })
        }
        fn set_blocked(&self, _target: Target, _blocked: bool) -> BoxFuture<Result<(), Error>> {
            Box::pin(async { Ok(()) })
        }
    }

    impl LiveTuneEpoch {
        pub(crate) fn begin_test_selection(self) -> TuneId {
            self.begin(LiveHistoryTiming::OnStart).unwrap().id
        }
    }

    /// A tune's admission and its resumption after a PIN or a capacity wait
    /// continue it; only a new tune ends it.
    #[test]
    fn live_tune_epoch_continues_a_tune_through_its_admission_and_pin() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_owner, epoch) = create_root(|| LiveTuneEpoch::new(0));
        let tune = epoch.begin(LiveHistoryTiming::OnFirstReady).unwrap();
        assert!(epoch.is_original(tune.id));
        let admission = epoch.resume();
        assert!(epoch.continues(tune.id));
        assert!(!epoch.is_original(tune.id));
        let after_pin = epoch.resume();
        epoch.resume();
        assert!(epoch.continues(tune.id));
        assert!(!epoch.is_current(admission) && !epoch.is_current(after_pin));
        let newer = epoch.begin(LiveHistoryTiming::OnStart).unwrap();
        assert!(!epoch.continues(tune.id));
        assert!(epoch.continues(newer.id));
        let (_other, other) = create_root(|| LiveTuneEpoch::new(0));
        let replacement = other.begin(LiveHistoryTiming::OnFirstReady).unwrap();
        assert_eq!(replacement.id.origin, tune.id.origin);
        assert!(!other.continues(tune.id), "same number in another window");
    }

    #[test]
    fn settings_reset_preserves_a_waiting_game_but_source_change_retires_it() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (ui, (epoch, player)) = create_root(|| {
            let (store, player) =
                crate::root::player::build_player_store_with(player_listener(Owner::current()));
            crate::stores::window::FixtureStores::default()
                .with(store)
                .provide();
            let epoch = LiveTuneEpoch::new(0);
            epoch.provide();
            (epoch, player)
        });
        let request = epoch.begin(LiveHistoryTiming::OnFirstReady).unwrap();
        player.reset_watch_history();
        assert!(epoch.continues(request.id));
        assert!(epoch.selection().waiting.is_some());

        crate::playback::player::source_left(ui, crate::playback::player::SourceLeft::Replaced);
        assert!(!epoch.continues(request.id));
        assert!(epoch.selection().waiting.is_none());
        ui.dispose();
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn delayed_parental_reply_retires_a_replaced_source_before_retry() {
        use crate::playback::browse_playback::tests::catalog;
        use crate::wiring::runtime_owner;
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(runtime_owner::new_runtime(directory.path().to_owned()));
        let queue = Rc::new(TestQueue::default());
        runtime_owner::with_runtime(runtime.clone(), || {
            let (ui, (epoch, _player)) = create_root(|| {
                let epoch = LiveTuneEpoch::new(0);
                let (store, player) =
                    crate::root::player::build_player_store_with(player_listener(Owner::current()));
                let parental = ParentalStore::new(
                    StubParental { locked: false },
                    QueuePort(Rc::clone(&queue)),
                    NoopNotice,
                    NoopKeyboard,
                    ParentalHooks::default(),
                );
                crate::stores::window::FixtureStores::default()
                    .with(store)
                    .with(parental)
                    .with(epoch.store())
                    .provide();
                crate::root::window_wiring::bind_sports(Owner::current());
                (epoch, player)
            });
            let before = catalog(7, "original", false);
            let key = before.channel_key(0).unwrap();
            runtime.set_test_schedule(Rc::new(before));
            let request = epoch.begin(LiveHistoryTiming::OnFirstReady).unwrap();
            let id = request.id;
            let tune = Tune {
                request,
                group: TuneGroup::Current,
                reply: None,
            };
            assert!(matches!(
                prompt_for_tune(
                    ui,
                    0,
                    Target::live(7, key.clone()),
                    0,
                    Playback::Live,
                    Some(&tune),
                    move || epoch.is_original(id)
                ),
                PlayAdmission::Pending
            ));
            let replacement = catalog(7, "replacement", false);
            assert_eq!(replacement.find_channel(&key), Some(0));
            runtime.set_test_schedule(Rc::new(replacement));
            assert!(epoch.continues(id) && epoch.selection().waiting.is_some());
            queue.pump();
            assert!(!epoch.continues(id));
            assert!(epoch.selection().waiting.is_none());
            ui.dispose();
        });
    }

    #[test]
    fn scoped_admission_reports_the_resolved_row_only_to_a_current_caller() {
        let received = Rc::new(Cell::new(None));
        let ticket = Rc::new(());
        let reply = AdmissionReply {
            current: {
                let ticket = Rc::downgrade(&ticket);
                Rc::new(move || ticket.upgrade().is_some())
            },
            admitted: {
                let received = received.clone();
                Rc::new(move |row| received.set(Some(row)))
            },
        };
        let delayed = reply.clone();
        reply.deliver(3);
        assert_eq!(received.take(), Some(3));
        drop(ticket);
        delayed.deliver(7);
        assert_eq!(received.get(), None);
    }

    #[test]
    fn expired_scope_retires_only_its_own_delayed_tune() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (ui, epoch) = create_root(|| {
            let epoch = LiveTuneEpoch::new(1);
            epoch.provide();
            epoch
        });
        let ticket = Rc::new(());
        let request = epoch.begin(LiveHistoryTiming::OnStart).unwrap();
        let tune = Tune {
            request,
            group: TuneGroup::Current,
            reply: Some(AdmissionReply {
                current: {
                    let ticket = Rc::downgrade(&ticket);
                    Rc::new(move || ticket.upgrade().is_some())
                },
                admitted: Rc::new(|_| panic!("expired choice was admitted")),
            }),
        };
        epoch.resume();
        drop(ticket);
        tune.clone().dispatch(ui, 3, Playback::Live, None, false);
        assert!(!epoch.continues(request.id));
        let newer = epoch.begin(LiveHistoryTiming::OnStart).unwrap();
        tune.dispatch(ui, 3, Playback::Live, None, false);
        assert!(epoch.continues(newer.id));
        ui.dispose();
    }

    #[test]
    fn capacity_reply_follows_a_moved_channel_and_retires_only_its_own_wait() {
        use crate::playback::browse_playback::tests::catalog;
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (ui, epoch) = create_root(|| {
            let epoch = LiveTuneEpoch::new(1);
            epoch.provide();
            epoch
        });
        let choice = capture_live(&catalog(7, "first", false), 0).unwrap();
        let original = epoch.begin(LiveHistoryTiming::OnFirstReady).unwrap().id;
        let ticket = epoch.resume();
        let moved = catalog(7, "first", true);
        assert_eq!(
            epoch.after_capacity(ticket, original, &moved, &choice),
            Some(1)
        );
        let replacement = catalog(7, "second", true);
        let newer = epoch.begin(LiveHistoryTiming::OnFirstReady).unwrap().id;
        let latest = epoch.resume();
        assert_eq!(
            epoch.after_capacity(ticket, original, &moved, &choice),
            None
        );
        assert_eq!(
            epoch.after_capacity(ticket, original, &replacement, &choice),
            None
        );
        assert!(epoch.continues(newer));
        assert_eq!(
            epoch.after_capacity(latest, newer, &replacement, &choice),
            None
        );
        assert!(!epoch.continues(newer));
        ui.dispose();
    }

    #[test]
    fn tile_admission_and_recovery_leave_main_selection_current() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_owner, epoch) = create_root(|| LiveTuneEpoch::new(0));
        let main = epoch.begin(LiveHistoryTiming::OnFirstReady).unwrap();
        let tile = epoch.auxiliary(TuneKind::Reopen(Reopen::Retry)).unwrap();
        assert_ne!(main.id, tile.id);
        assert!(epoch.is_original(main.id) && epoch.is_original(tile.id));
        epoch.next_auxiliary();
        assert!(epoch.is_original(main.id) && !epoch.is_original(tile.id));
        let pin = epoch.resume();
        let auxiliary = epoch.next_auxiliary();
        assert!(epoch.auxiliary_current(auxiliary) && epoch.is_current(pin));
        epoch.advance();
        assert!(!epoch.auxiliary_current(auxiliary) && !epoch.is_current(pin));
    }

    #[test]
    fn live_tune_epoch_isolates_surfaces_and_retires_replaced_and_disposed_tunes() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let queue = Rc::new(TestQueue::default());

        let (main_owner, (main_epoch, main_store)) = create_root(|| {
            let epoch = LiveTuneEpoch::new(0);
            epoch.provide();
            let store = ParentalStore::new(
                StubParental { locked: true },
                QueuePort(Rc::clone(&queue)),
                NoopNotice,
                NoopKeyboard,
                ParentalHooks::default(),
            );
            (epoch, store)
        });

        // Surface 0 starts tune A (blocked -> opens prompt).
        let request_a = main_epoch.begin(LiveHistoryTiming::OnFirstReady).unwrap();
        let started_a = Rc::new(Cell::new(false));
        main_store.request_grant_if_with_cancel(
            Target::live(1, "chan-a"),
            move || main_epoch.is_original(request_a.id),
            {
                let started_a = Rc::clone(&started_a);
                move |_| started_a.set(true)
            },
            move || retire(main_owner, request_a.id),
        );
        queue.pump();
        assert!(main_store.is_open());

        // Surface 0 replaces tune A with B before dismissing A's PIN.
        let request_b = main_epoch.begin(LiveHistoryTiming::OnFirstReady).unwrap();
        let ticket_b = main_epoch.resume();
        assert!(!main_epoch.continues(request_a.id));
        assert!(main_epoch.is_current(ticket_b));

        // Surface 1 (secondary window) uses `locked: false` so the callback WOULD
        // fire if disposal or epoch retirement were broken (non-tautological).
        let (child_owner, (child_epoch, child_store)) = create_root(|| {
            let epoch = LiveTuneEpoch::new(0);
            epoch.provide();
            let store = ParentalStore::new(
                StubParental { locked: false },
                QueuePort(Rc::clone(&queue)),
                NoopNotice,
                NoopKeyboard,
                ParentalHooks::default(),
            );
            (epoch, store)
        });
        let child_ticket = child_epoch.advance();
        let child_started = Rc::new(Cell::new(false));
        child_store.request_grant_if(
            Target::live(1, "chan-child"),
            move || child_epoch.is_current(child_ticket),
            {
                let child_started = Rc::clone(&child_started);
                move |_| child_started.set(true)
            },
        );

        // Advancing surface 1's epoch must not affect surface 0's current ticket.
        assert!(main_epoch.is_current(ticket_b));
        assert!(child_epoch.is_current(child_ticket));

        // Disposing surface 1 before its async check completes retires the late event
        // without touching surface 0.
        child_owner.dispose();
        queue.pump();
        assert!(!child_epoch.is_current(child_ticket));
        assert!(
            !child_started.get(),
            "disposed window must drop even an unlocked check reply"
        );
        assert!(main_epoch.is_current(ticket_b));

        // Denied / cancelled tune on surface 0 never fires started_a.
        main_store.close();
        assert!(!started_a.get());
        assert!(main_epoch.is_current(ticket_b));
        assert!(main_epoch.continues(request_b.id));

        // An unlocked request whose ticket is superseded before pump must not fire.
        let (sub_owner, (sub_epoch, sub_store)) = create_root(|| {
            let epoch = LiveTuneEpoch::new(0);
            epoch.provide();
            let store = ParentalStore::new(
                StubParental { locked: false },
                QueuePort(Rc::clone(&queue)),
                NoopNotice,
                NoopKeyboard,
                ParentalHooks::default(),
            );
            (epoch, store)
        });
        let t1 = sub_epoch.advance();
        let fired_t1 = Rc::new(Cell::new(false));
        sub_store.request_grant_if(
            Target::live(1, "chan-old"),
            move || sub_epoch.is_current(t1),
            {
                let fired_t1 = Rc::clone(&fired_t1);
                move |_| fired_t1.set(true)
            },
        );
        let t2 = sub_epoch.advance();
        let fired_t2 = Rc::new(Cell::new(false));
        sub_store.request_grant_if(
            Target::live(1, "chan-new"),
            move || sub_epoch.is_current(t2),
            {
                let fired_t2 = Rc::clone(&fired_t2);
                move |_| fired_t2.set(true)
            },
        );
        queue.pump();
        assert!(!fired_t1.get(), "superseded tune must not fire");
        assert!(fired_t2.get(), "replacing tune must proceed");

        sub_owner.dispose();
        main_owner.dispose();
    }
    /// `LiveTuneEpoch::on_switch_cancel` as `browse_playback::arm` uses it: a
    /// switch delay is armed while a resume is parked, something clears the
    /// delay (a menu opening takes the focus off the channel), and the timer
    /// finds the delay gone. Each test names the order it pins, so a rewrite
    /// that carries the same facts as data instead of a closure has to keep it.
    mod switch_cancel {
        use super::*;
        use crate::playback::browse_playback::tests::catalog;
        use crate::root::guide::GuideCommand;
        use crate::stores::fakes::playback_controllers_tests::{FixtureStores, run_headless_timer};
        use iptv_presentation::browse_playback::{Policy, Surface, Target as BrowseTarget};
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        const DELAY_MS: u64 = 750;
        /// The tests' own observation, taken after the delay's timer.
        const OBSERVE_MS: u64 = DELAY_MS + 100;

        /// What was true after the delay's timer ran.
        #[derive(Clone, Copy, Debug)]
        struct Seen {
            restores: usize,
            still_parked: bool,
            delay_pending: bool,
        }

        type Observed = Arc<Mutex<Option<Seen>>>;

        struct Armed {
            ui: Owner,
            epoch: LiveTuneEpoch,
            /// The ticket the delay was armed under.
            ticket: u64,
            /// The session that is parked and on screen.
            session: u64,
            restores: Rc<Cell<usize>>,
        }

        /// A window with a main session on screen, its choice's resume parked
        /// (the host deferred the reauthorization), no admission waiting, and a
        /// switch delay running on a channel: the state `arm` finds.
        fn parked_with_delay_running(fx: &FixtureStores) -> Armed {
            let ui = fx.owner;
            let epoch = ui.run(|| {
                let epoch = LiveTuneEpoch::new(0);
                epoch.provide();
                epoch
            });
            let restores = Rc::new(Cell::new(0));
            ui.run(|| {
                nsh_core::prelude::provide_context(RestoreProbe(Rc::clone(&restores)));
            });
            let mut session = 0;
            fx.player
                .main()
                .health
                .update(|health| session = health.start(true, 1_000));
            let tune = epoch.begin(LiveHistoryTiming::OnFirstReady).unwrap();
            let ticket = tune.id.origin.get();
            epoch.send(Event::Hold(Work {
                ticket,
                surface: tune.id.surface,
                kind: TuneKindWork::Select,
                stage: None,
            }));
            epoch.send(Event::DeferReauthorization { session });
            // The choice is admitted and on screen: nothing waits for admission.
            epoch.store.select(SelectionStep::Supersede);
            assert!(epoch.has_parked_resume() && epoch.has_deferred_reauthorization());
            assert!(epoch.is_current(ticket) && !epoch.waiting_for_admission());

            let channel = capture_live(&catalog(7, "first", false), 0).unwrap();
            let target = BrowseTarget {
                channel,
                source: Some(7),
                surface: Surface::Overlay,
            };
            let policy = Policy {
                autoplay: true,
                delay_ms: DELAY_MS,
                fullscreen_ms: 0,
                stay: true,
            };
            let now = crate::root::shared::now_ms(ui);
            crate::root::guide::command(
                ui,
                GuideCommand::BrowseFocus {
                    target: Some(target),
                    policy,
                    now_ms: now,
                    playing_live_key: None,
                },
            );
            crate::root::guide::command(ui, GuideCommand::BrowseSelect(now));
            assert!(crate::root::guide::browse_playback_untracked(ui).tune_pending());
            Armed {
                ui,
                epoch,
                ticket,
                session,
                restores,
            }
        }

        /// Arms the timer as the guide does on any activity.
        fn arm(armed: &Armed) {
            crate::playback::browse_playback::activity(armed.ui);
            assert_eq!(
                crate::root::guide::browse_deadline_untracked(armed.ui),
                Some(crate::root::shared::now_ms(armed.ui) + DELAY_MS)
            );
        }

        /// A menu opening takes the focus off the channel: the preview delay
        /// goes without a Tune effect.
        fn menu_clears_the_delay(armed: &Armed) {
            let ui = armed.ui;
            crate::root::guide::command(
                ui,
                GuideCommand::BrowseFocus {
                    target: None,
                    policy: Policy::default(),
                    now_ms: crate::root::shared::now_ms(ui),
                    playing_live_key: None,
                },
            );
            assert!(!crate::root::guide::browse_playback_untracked(ui).tune_pending());
            assert_eq!(crate::root::guide::browse_deadline_untracked(ui), None);
        }

        /// Observes after the delay's own timer (the later alarm of the same
        /// manual clock, so it runs after it).
        fn observe_after_the_timer(armed: &Armed) -> Observed {
            let seen: Observed = Arc::default();
            let out = Arc::clone(&seen);
            let (ui, epoch, restores) = (armed.ui, armed.epoch, Rc::clone(&armed.restores));
            ui.run(|| {
                drop(nsh_core::prelude::set_timeout(
                    Duration::from_millis(OBSERVE_MS),
                    move || {
                        *out.lock().unwrap() = Some(Seen {
                            restores: restores.get(),
                            still_parked: epoch.has_parked_resume(),
                            delay_pending: crate::root::guide::browse_playback_untracked(ui)
                                .tune_pending(),
                        });
                    },
                ));
            });
            seen
        }

        /// `restores`: how many times the parked resume was carried out.
        /// `still_parked`: whether a resume is parked afterwards, when the
        /// test claims it (a restore reopens the session, which parks it
        /// again for its own admission, so a released resume claims nothing).
        fn run(
            restores: usize,
            still_parked: Option<bool>,
            why: &'static str,
            scenario: impl FnOnce(&FixtureStores) -> Observed + Send + 'static,
        ) {
            run_headless_timer(Duration::from_millis(OBSERVE_MS + 100), move |runtime| {
                let fx = FixtureStores::new(runtime);
                let seen = scenario(&fx);
                Box::new(move || {
                    let seen = seen.lock().unwrap().expect("the observation timer ran");
                    assert_eq!(seen.restores, restores, "{why}");
                    if let Some(parked) = still_parked {
                        assert_eq!(seen.still_parked, parked, "{why}: parked afterwards");
                    }
                    assert!(!seen.delay_pending, "{why}: the delay stayed cleared");
                })
            });
        }

        /// ORDER: the timer finds the delay gone (the menu cleared it after
        /// the closure was made at arm time), checks the delay after its own
        /// revalidation, and only then releases the parked resume, once, for
        /// the session that is on screen.
        #[test]
        fn a_delay_cleared_by_a_menu_releases_the_parked_resume_once_when_its_timer_fires() {
            run(
                1,
                None,
                "the cancelled delay resumes the parked session",
                |fx| {
                    let armed = parked_with_delay_running(fx);
                    arm(&armed);
                    menu_clears_the_delay(&armed);
                    assert_eq!(armed.restores.get(), 0, "not before the timer");
                    assert!(armed.epoch.has_parked_resume(), "still parked until then");
                    observe_after_the_timer(&armed)
                },
            );
        }

        /// ORDER: the closure carries the ticket read when the delay was
        /// armed; a newer choice that replaced the tune in between has
        /// advanced the generation, so the timer's release is refused (the
        /// resume stays parked for the choice that now owns it). The resume
        /// is still parked on the session on screen, so only the ticket
        /// refuses it.
        #[test]
        fn a_delay_cleared_after_a_replacement_leaves_the_parked_resume_to_the_newer_choice() {
            run(
                0,
                Some(true),
                "a stale ticket does not release the resume",
                |fx| {
                    let armed = parked_with_delay_running(fx);
                    arm(&armed);
                    assert_eq!(armed.epoch.advance(), armed.ticket + 1);
                    assert!(!armed.epoch.is_current(armed.ticket), "the ticket is stale");
                    assert!(
                        armed.epoch.has_parked_resume()
                            && armed.epoch.has_deferred_reauthorization(),
                        "the session on screen is still the parked one"
                    );
                    menu_clears_the_delay(&armed);
                    observe_after_the_timer(&armed)
                },
            );
        }

        /// ORDER, at the timer: admission that began after the delay was armed
        /// is read when the timer fires (not when the closure was made), and
        /// it owns the outcome, so nothing is released.
        #[test]
        fn a_delay_cleared_while_admission_waits_by_the_timer_leaves_the_outcome_to_admission() {
            run(
                0,
                Some(true),
                "admission waiting at the timer owns the outcome",
                |fx| {
                    let armed = parked_with_delay_running(fx);
                    arm(&armed);
                    menu_clears_the_delay(&armed);
                    // The same choice's admission starts waiting again (a PIN or a
                    // capacity wait): same ticket, so only the flag refuses it.
                    let id = armed
                        .epoch
                        .work_id(armed.epoch.main_request().unwrap())
                        .unwrap();
                    armed.epoch.store.select(SelectionStep::Request(id));
                    assert!(armed.epoch.is_current(armed.ticket));
                    assert!(armed.epoch.waiting_for_admission());
                    observe_after_the_timer(&armed)
                },
            );
        }

        /// ORDER, at arm time: admission already waiting when the delay is
        /// armed means no closure is made at all; admission finishing before
        /// the timer does not bring one back, so nothing is released.
        #[test]
        fn a_delay_armed_while_admission_waits_never_releases_the_parked_resume() {
            run(
                0,
                Some(true),
                "no closure is made while admission waits",
                |fx| {
                    let armed = parked_with_delay_running(fx);
                    let id = armed
                        .epoch
                        .work_id(armed.epoch.main_request().unwrap())
                        .unwrap();
                    armed.epoch.store.select(SelectionStep::Request(id));
                    assert!(armed.epoch.on_switch_cancel().is_none());
                    arm(&armed);
                    menu_clears_the_delay(&armed);
                    // Admission completes before the timer fires.
                    armed.epoch.store.select(SelectionStep::Supersede);
                    assert!(!armed.epoch.waiting_for_admission());
                    assert!(armed.epoch.on_switch_cancel().is_some(), "now it would");
                    observe_after_the_timer(&armed)
                },
            );
        }

        /// ORDER, at the timer: the session that is on screen is read when
        /// the timer fires; if another session took the surface since, the
        /// parked one is not released over it.
        #[test]
        fn a_delay_cleared_after_another_session_took_the_screen_releases_nothing() {
            run(
                0,
                Some(true),
                "the parked session is no longer the one on screen",
                |fx| {
                    let armed = parked_with_delay_running(fx);
                    arm(&armed);
                    menu_clears_the_delay(&armed);
                    let mut next = 0;
                    fx.player
                        .main()
                        .health
                        .update(|health| next = health.start(true, 2_000));
                    assert_ne!(next, armed.session);
                    assert!(armed.epoch.is_current(armed.ticket));
                    assert!(!armed.epoch.has_deferred_reauthorization());
                    observe_after_the_timer(&armed)
                },
            );
        }
    }
}
