//! A Sports choice owns the event and airing across every playback wait.

use std::{cell::Cell, rc::Rc, time::Duration};

use iptv_core::parental::Target;
use iptv_guide::playback::{Archive, Resolution, ResolutionAuthority};
use iptv_presentation::playback::tune::{Event, Kind as WorkKind, Why, Work};
use iptv_presentation::playback::{LiveHistoryTiming, Reopen};
use iptv_runtime::{
    Runtime,
    inspection::InspectionControl,
    model::{LiveViewingCapacity, SourceId, StreamPurpose},
    parental::{Held, VerifiedGrant},
    sports::{SportsAdmission, SportsOption},
};
use nsh_core::prelude::{
    Owner, Stored, batch, effect, provide_context, set_timeout, stored, untracked, use_context,
};

use crate::{
    Playback,
    kit::tune_ticket::{TuneId, TuneKind, TuneRequest},
    playback::player::{self, PreparedOpen},
    root::live_tune::{Driven, DrivenStop, Link, LiveTuneEpoch, Stage},
    stores::window::WindowSet,
    wiring::{schedule_clock::now, viewing::live_target},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SportsPlaybackAction {
    WatchLive,
    StartOver,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Destination {
    Main,
    NewTile,
    ExistingTile(usize),
}

impl Destination {
    // A new tile is still a viewer choice rooted in the current main
    // session. An existing tile reopens independently of changes there.
    fn slot(self) -> usize {
        match self {
            Self::Main | Self::NewTile => 0,
            Self::ExistingTile(surface) => surface,
        }
    }

    fn purpose(self) -> StreamPurpose {
        match self.slot() {
            0 => StreamPurpose::SportsPreview,
            surface => StreamPurpose::Surface(surface),
        }
    }

    fn surface(self, ui: Owner, channel: usize) -> Option<usize> {
        match self {
            Self::Main => Some(0),
            Self::NewTile => crate::playback::multiview::sports_surface(ui, channel),
            Self::ExistingTile(surface) => (crate::root::multiview::tile_on(ui, surface).is_some()
                && player::target(ui, surface) == Some((channel, Playback::Live)))
            .then_some(surface),
        }
    }
}

/// Viewer choices and the main reopen share slot 0. Each mounted tile
/// can independently reauthorize its own session on foreground.
#[derive(Clone, Copy)]
struct Pending {
    slots: [Stored<Option<PendingWork>>; player::SURFACES],
    deferred_prompts: Stored<Vec<DeferredTilePrompt>>,
    tile_prompt: Stored<Option<TuneId>>,
}

struct DeferredTilePrompt {
    request: Rc<Request>,
    required: Target,
    waits: Waits,
}

impl Pending {
    fn of(ui: Owner) -> Option<Self> {
        ui.run(use_context::<Self>)
    }

    fn on(ui: Owner, surface: usize) -> Option<Stored<Option<PendingWork>>> {
        Self::of(ui)?.slots.get(surface).copied()
    }
}

/// What Sports holds for a slot's pending work: the inspection control it
/// cancels on drop. The work's identity, kind and stage live in the live-tune
/// state, which is the only owner of them.
struct PendingWork {
    control: InspectionControl,
}

impl Drop for PendingWork {
    fn drop(&mut self) {
        self.control.cancel.cancel();
    }
}

pub(crate) fn provide(ui: Owner) {
    provide_context(Pending {
        slots: std::array::from_fn(|_| stored(None)),
        deferred_prompts: stored(Vec::new()),
        tile_prompt: stored(None),
    });
    effect(move || {
        let Some(parental) = ui.run(WindowSet::lookup).parental() else {
            return;
        };
        if !parental.is_open() {
            wake_deferred_tile_prompts(ui);
        }
    });
}

pub(super) fn wake_deferred_tile_prompts(ui: Owner) {
    if !ui.is_live() {
        return;
    }
    let has_deferred = Pending::of(ui)
        .and_then(|pending| pending.deferred_prompts.try_with(|queue| !queue.is_empty()))
        .unwrap_or(false);
    if !has_deferred {
        return;
    }
    crate::wiring::tasks::spawn_in_app(async move {
        drain_deferred_tile_prompts(ui);
    });
}

fn has_slot0_request(ui: Owner) -> bool {
    if !ui.is_live() {
        return false;
    }
    let Some(epoch) = LiveTuneEpoch::of(ui) else {
        return false;
    };
    epoch
        .pending_at(0)
        .and_then(|work| epoch.work_id(work))
        .is_some_and(|id| epoch.is_original(id))
}

fn pin_gate_busy(
    ui: Owner,
    epoch: LiveTuneEpoch,
    parental: crate::stores::parental::ParentalStore,
) -> bool {
    let tile_prompt_active = Pending::of(ui)
        .and_then(|pending| {
            pending.tile_prompt.try_with(|active| {
                if let Some(id) = *active
                    && !epoch.is_original(id)
                {
                    *active = None;
                }
                active.is_some()
            })
        })
        .unwrap_or(false);
    untracked(|| parental.is_open())
        || epoch.waiting_for_admission()
        || has_slot0_request(ui)
        || tile_prompt_active
}

struct TilePromptGuard {
    ui: Owner,
    id: TuneId,
    released: Cell<bool>,
}

impl TilePromptGuard {
    fn acquire(ui: Owner, id: TuneId) -> Rc<Self> {
        if let Some(pending) = Pending::of(ui) {
            pending.tile_prompt.try_with(|active| *active = Some(id));
        }
        Rc::new(Self {
            ui,
            id,
            released: Cell::new(false),
        })
    }

    fn release(&self) {
        if self.released.replace(true) {
            return;
        }
        if self.ui.is_live()
            && let Some(pending) = Pending::of(self.ui)
        {
            pending.tile_prompt.try_with(|active| {
                if *active == Some(self.id) {
                    *active = None;
                }
            });
            wake_deferred_tile_prompts(self.ui);
        }
    }
}

impl Drop for TilePromptGuard {
    fn drop(&mut self) {
        self.release();
    }
}

fn drain_deferred_tile_prompts(ui: Owner) {
    if !ui.is_live() {
        return;
    }
    let Some(pending) = Pending::of(ui) else {
        return;
    };
    let next = pending
        .deferred_prompts
        .try_with(|queue| {
            queue.retain(|item| item.request.current());
            let first = queue.first()?;
            let parental = ui.run(WindowSet::lookup).parental();
            if let Some(parental) = parental
                && pin_gate_busy(ui, first.request.epoch, parental)
            {
                return None;
            }
            Some(queue.remove(0))
        })
        .flatten();
    if let Some(deferred) = next {
        ui.run(|| prompt(deferred.request, deferred.required, deferred.waits));
    }
}

/// Back and hub closure can both run for a single dismissal. After
/// abandoning the choice, leave recovery of its previous stream alone.
pub(crate) fn cancel(ui: Owner) {
    end(ui, Why::UserLeft);
}

/// A replacement takes over any parked resume. Only the last refusal
/// should restore it, even when Sports hands off to a normal channel.
pub(super) fn supersede(ui: Owner) {
    end(ui, Why::Replaced);
}

fn end(ui: Owner, why: Why) {
    if !ui.is_live() {
        return;
    }
    if let Some(epoch) = LiveTuneEpoch::of(ui) {
        epoch.send(Event::PendingEnded {
            why,
            main_session: nsh_core::prelude::untracked(|| player::main_session(ui)),
        });
    }
}

/// The machine ended the work `ticket` in `slot`: drop its inspection
/// control, unless the state already holds a different ticket there (a newer
/// hold took the slot since, and the control is its).
pub(super) fn drop_work(ui: Owner, slot: usize, ticket: u64) {
    if LiveTuneEpoch::of(ui)
        .and_then(|epoch| epoch.pending_at(slot))
        .is_some_and(|held| held.ticket != ticket)
    {
        return;
    }
    if let Some(pending) = Pending::on(ui, slot) {
        // Dropping the work cancels its inspection.
        let _ = pending.try_with(|pending| pending.take());
    }
}

fn has_main_request(ui: Owner) -> bool {
    ui.is_live() && LiveTuneEpoch::of(ui).is_some_and(|epoch| epoch.main_request().is_some())
}

pub(crate) fn staged_on_main(ui: Owner) -> bool {
    ui.is_live() && LiveTuneEpoch::of(ui).is_some_and(|epoch| epoch.staged_on_main())
}

/// Retry the same selection through fresh airing, access and capacity checks.
pub(crate) fn retry(
    ui: Owner,
    surface: usize,
    choice: SportsOption,
    playback: Playback,
    kind: Reopen,
) {
    let action = match playback {
        Playback::Live => SportsPlaybackAction::WatchLive,
        Playback::CatchUp { .. } => SportsPlaybackAction::StartOver,
    };
    let event = choice.option.event.clone();
    let destination = if surface == 0 {
        Destination::Main
    } else {
        Destination::ExistingTile(surface)
    };
    if let Some(request) = choose(
        ui,
        choice,
        action,
        destination,
        TuneKind::Reopen(kind),
        move || {
            if let Some(store) = crate::root::sports::store(ui) {
                store.show_details(event, true);
                store.reload();
            }
        },
    ) {
        dispatch(request, true);
    }
}

/// A request overtaken after its reservation: the state ends it and the
/// reservation is released on the runtime that holds it.
fn late_on(epoch: &LiveTuneEpoch, runtime: &Runtime, stage: Stage) {
    if !epoch.is_live() {
        // The window's state is gone: nothing else will release it.
        runtime.release_viewing_revision(stage.surface, stage.revision);
        return;
    }
    epoch.send_with(
        Event::PendingEnded {
            why: Why::Late(stage),
            main_session: None,
        },
        Link {
            runtime: Some(runtime),
            prior: None,
        },
    );
}

struct Request {
    ui: Owner,
    owner: Rc<Runtime>,
    epoch: LiveTuneEpoch,
    tune: TuneRequest,
    choice: SportsOption,
    action: SportsPlaybackAction,
    destination: Destination,
    reopen: bool,
    control: InspectionControl,
    rejected: Cell<Option<Box<dyn FnOnce()>>>,
}

impl Request {
    fn current(&self) -> bool {
        self.epoch.is_original(self.tune.id)
            && Rc::ptr_eq(&self.owner, &crate::wiring::runtime_owner::runtime())
    }

    /// The request was overtaken: its reservation restores the session it
    /// displaced, on the runtime that holds it.
    fn late(&self, stage: Stage) {
        late_on(&self.epoch, &self.owner, stage);
    }

    fn staged(&self, stage: Stage) {
        self.epoch.send(Event::Staged {
            ticket: self.tune.id.origin.get(),
            surface: self.tune.id.surface,
            stage,
        });
    }

    /// The work is done (admitted or ended elsewhere): the state forgets it.
    fn finish(&self) {
        self.epoch.send(Event::Forget {
            ticket: self.tune.id.origin.get(),
            surface: self.tune.id.surface,
        });
    }

    // Dismissing the PIN abandons this request without saying that the
    // airing changed. A failed admission also runs the caller's fallback.
    fn cancel(&self) {
        self.rejected.take();
        self.reject();
    }

    fn reject(&self) {
        #[cfg(feature = "test-support")]
        crate::test_support::playback::record_sports_rejection();
        let current = self.current();
        self.epoch.send(Event::Rejected {
            ticket: self.tune.id.origin.get(),
            current,
            surface: self.tune.id.surface,
        });
        if !current {
            return;
        }
        // Restoring a verified stream can itself advance the epoch.
        if let Some(rejected) = self.rejected.take() {
            self.ui.run(rejected);
        }
    }

    async fn revalidate(&self) -> iptv_runtime::inspection::InspectionResult<SportsAdmission> {
        let choice = self.choice.clone();
        let control = self.control.clone();
        match self.action {
            SportsPlaybackAction::WatchLive => {
                self.owner.revalidate_sports(choice, now(), control).await
            }
            SportsPlaybackAction::StartOver => {
                self.owner
                    .revalidate_sports_archive(choice, now(), control)
                    .await
            }
        }
    }

    fn selection(&self, admission: &SportsAdmission) -> Option<(usize, Playback)> {
        if !self.current() {
            return None;
        }
        match self.action {
            SportsPlaybackAction::WatchLive => self
                .owner
                .sports_live_row(admission, now())
                .ok()
                .map(|row| (row, Playback::Live)),
            SportsPlaybackAction::StartOver => self
                .owner
                .sports_archive_row(admission, now())
                .ok()
                .map(|(row, start)| {
                    let offset = self.choice.replay_offset(now());
                    let airing = admission.option().airing;
                    (
                        row,
                        Playback::CatchUp {
                            start,
                            offset,
                            window: Some(Archive {
                                start: airing.start(),
                                end: airing.end(),
                            }),
                        },
                    )
                }),
        }
    }
}

/// Whether the current session already previewed this event. UI uses this
/// only to suppress the first-OK chooser. Selection revalidates all authority.
pub(crate) fn playing_action(ui: Owner, choice: &SportsOption) -> Option<SportsPlaybackAction> {
    crate::root::sports_watch::event_playing(ui, &choice.option).map(|playback| match playback {
        Playback::Live => SportsPlaybackAction::WatchLive,
        Playback::CatchUp { .. } => SportsPlaybackAction::StartOver,
    })
}

/// The hub uses the guide switch delay. A choice over the video starts
/// immediately. Register its game before either path can resolve or reuse.
pub(super) fn select(
    ui: Owner,
    choice: SportsOption,
    action: SportsPlaybackAction,
    delayed: bool,
    register: impl FnOnce(TuneId),
    rejected: impl FnOnce() + 'static,
) {
    if let Some(request) = choose(
        ui,
        choice,
        action,
        Destination::Main,
        TuneKind::Select(LiveHistoryTiming::OnFirstReady),
        rejected,
    ) {
        register(request.tune.id);
        dispatch(request, delayed);
    }
}

/// Whether this choice can be offered as another tile. Admission still
/// revalidates the game and account capacity before mounting its stream.
pub(crate) fn can_add_to_multiview(ui: Owner, choice: &SportsOption) -> bool {
    let owner = crate::wiring::runtime_owner::runtime();
    let Some(row) = owner.sports_option_current_row(choice) else {
        return false;
    };
    !has_main_request(ui)
        && choice.option.confirms_live(&choice.option.event, now())
        && Destination::NewTile.surface(ui, row).is_some()
}

/// Adds a newly verified game while preserving the existing active stream.
pub(crate) fn select_multiview(ui: Owner, choice: SportsOption, rejected: impl FnOnce() + 'static) {
    if has_main_request(ui) {
        ui.run(rejected);
        return;
    }
    if let Some(request) = choose(
        ui,
        choice,
        SportsPlaybackAction::WatchLive,
        Destination::NewTile,
        TuneKind::Select(LiveHistoryTiming::OnStart),
        rejected,
    ) {
        dispatch(request, true);
    }
}

fn choose(
    ui: Owner,
    choice: SportsOption,
    action: SportsPlaybackAction,
    destination: Destination,
    kind: TuneKind,
    rejected: impl FnOnce() + 'static,
) -> Option<Rc<Request>> {
    let epoch = LiveTuneEpoch::of(ui).filter(|epoch| epoch.surface == 0)?;
    let surface = destination.slot();
    let pending = Pending::on(ui, surface)?;
    let active = epoch
        .pending_at(surface)
        .and_then(|work| epoch.work_id(work))
        .filter(|id| epoch.is_original(*id));
    if destination != Destination::Main && active.is_some_and(TuneId::is_main) {
        return None;
    }
    let tune = match kind {
        TuneKind::Reopen(reason) => {
            if let Some(id) = active {
                if id.is_main() || destination != Destination::Main {
                    return None;
                }
                supersede(ui);
            }
            if destination == Destination::NewTile {
                return None;
            }
            epoch.reopen(surface, reason)?
        }
        TuneKind::Select(history) => {
            // A new choice takes over a displaced stream without racing a
            // reopen of the previous channel against its own admission:
            // the state retires the held work as it issues the new ticket.
            if destination == Destination::Main {
                epoch.begin(history)?
            } else {
                epoch.auxiliary(kind)?
            }
        }
    };
    let reopen = matches!(kind, TuneKind::Reopen(_))
        || (tune.id.is_main() && epoch.has_deferred_reauthorization());
    let owner = crate::wiring::runtime_owner::runtime();
    owner.cancel_stream_resolution(destination.purpose());
    let control = InspectionControl::default();
    pending.try_with(|pending| {
        *pending = Some(PendingWork {
            control: control.clone(),
        });
    });
    hold(epoch, tune);
    Some(Rc::new(Request {
        ui,
        owner,
        epoch,
        tune,
        choice,
        action,
        destination,
        reopen,
        control,
        rejected: Cell::new(Some(Box::new(rejected))),
    }))
}

/// The state holds the request's work, keyed by its ticket and surface.
fn hold(epoch: LiveTuneEpoch, tune: TuneRequest) {
    epoch.send(Event::Hold(Work {
        ticket: tune.id.origin.get(),
        surface: tune.id.surface,
        kind: match tune.kind {
            TuneKind::Select(_) => WorkKind::Select,
            TuneKind::Reopen(Reopen::Reauthorize) => WorkKind::Reauthorize,
            TuneKind::Reopen(Reopen::Retry) => WorkKind::Retry,
        },
        stage: None,
    }));
}

fn dispatch(request: Rc<Request>, delayed: bool) {
    let ui = request.ui;
    if !matches!(request.destination, Destination::ExistingTile(_)) {
        crate::root::player::command(ui, crate::root::player::PlayerCommand::CancelPendingZap);
        crate::playback::external_player::cancel_pending(ui);
    }
    // The guide's switch delay (`browse_playback`): one setting for both.
    let delay_ms = if delayed {
        crate::playback::browse_playback::switch_delay_ms(ui)
    } else {
        0
    };
    // Promotion rechecks evidence too. An already-ready player need not wait
    // through the delay intended for opening a different stream.
    let likely_promotion = request.destination == Destination::Main
        && playing_action(ui, &request.choice) == Some(request.action);
    if delay_ms == 0 || request.reopen || likely_promotion {
        verify(request, None, Waits::default());
    } else {
        ui.run(|| {
            let _task = set_timeout(Duration::from_millis(delay_ms), move || {
                verify(request, None, Waits::default());
            });
        });
    }
}

#[derive(Default)]
struct Waits {
    pin_requested: bool,
    capacity_waited: bool,
}

fn verify(request: Rc<Request>, grant: Option<VerifiedGrant>, waits: Waits) {
    if !request.current() {
        return;
    }
    crate::wiring::tasks::spawn_in_app(async move {
        let result = request.revalidate().await;
        if !request.current() {
            return;
        }
        let ui = request.ui;
        match result {
            Ok(admission) => ui.run(|| admit(request, admission, grant, waits)),
            Err(_) => request.reject(),
        }
    });
}

// A refresh may move the same UTC airing to a different guide minute.
// A prepared stream is usable only for the exact opening it resolved.
fn same_opening(prepared: Playback, current: Playback) -> bool {
    match (prepared, current) {
        (Playback::Live, Playback::Live) => true,
        (
            Playback::CatchUp {
                window: Some(before),
                offset: from,
                ..
            },
            Playback::CatchUp {
                window: Some(after),
                offset: to,
                ..
            },
        ) => before == after && from == to,
        _ => false,
    }
}

/// What `admit` settled about the stream to open: the airing's playback and
/// authority, the guide row it was read from, and the guide's own answer for the
/// stream. A provider lookup (a Stalker link) is not made here: the PIN comes
/// first (3e), so the lookup is `prepare`'s, after the reservation.
struct Opening {
    playback: Playback,
    authority: ResolutionAuthority,
    channel: usize,
    resolution: Resolution,
}

fn admit(
    request: Rc<Request>,
    admission: SportsAdmission,
    grant: Option<VerifiedGrant>,
    mut waits: Waits,
) {
    let Some((channel, playback)) = request.selection(&admission) else {
        request.reject();
        return;
    };
    let ui = request.ui;
    let owner = &request.owner;
    if !local_allowed(ui, request.destination, playback, channel) {
        request.reject();
        return;
    }

    let Some(surface) = request.destination.surface(ui, channel) else {
        request.reject();
        return;
    };
    let option = admission.option();
    let source = SourceId(option.channel.source);
    let target = Target::live(source.0, &option.channel.channel);
    if live_target(ui, channel).as_ref() != Some(&target) {
        request.reject();
        return;
    }
    let schedule = owner.schedule();
    let Some(authority) = Runtime::playback_authority(&*schedule, channel) else {
        request.reject();
        return;
    };
    if surface == 0
        && !request.reopen
        && !staged_on_main(ui)
        && owner.parental_allowed(&target)
        && crate::root::sports_watch::can_reuse(ui, channel, playback, &authority, option)
    {
        let already_previewed =
            crate::root::sports_watch::event_playing(ui, option) == Some(playback);
        if !request.epoch.reuse_selection(request.tune.id, || {
            crate::root::sports_watch::mark_event(
                ui,
                request.choice.clone(),
                playback,
                already_previewed,
            );
            request.finish();
        }) {
            request.reject();
            return;
        }
        if already_previewed {
            crate::root::panels::present_started(ui, crate::root::panels::Started::Watch);
        }
        return;
    }

    // A live main start goes to the cast device when one is present: it takes
    // no provider stream of its own here.
    let casting = surface == 0 && playback == Playback::Live && owner.cast_target().is_some();
    if playback == Playback::Live && !casting {
        match owner.live_viewing_capacity(Some(surface), source, &option.channel.channel) {
            LiveViewingCapacity::Available => {}
            LiveViewingCapacity::Closing if !waits.capacity_waited => {
                waits.capacity_waited = true;
                let wait = owner.wait_for_live_viewing_capacity(
                    Some(surface),
                    source,
                    option.channel.channel.clone(),
                );
                crate::wiring::tasks::spawn_in_app(async move {
                    wait.await;
                    verify(request, grant, waits);
                });
                return;
            }
            LiveViewingCapacity::Closing | LiveViewingCapacity::Full => {
                crate::root::live_tune::capacity_notice(surface, false);
                request.reject();
                return;
            }
        }
    }

    // The guide's own answer for the stream. The PIN is the reservation's
    // (`reserve_driven` answers `Pin`), and a provider lookup follows it in
    // `prepare`: no request to the provider before the PIN.
    let resolution = match player::guide_stream_resolution(&*schedule, channel, playback) {
        Some(Resolution::Unavailable(_)) | None => {
            request.reject();
            return;
        }
        Some(resolution) => resolution,
    };

    let Some(prior_session) = player::surface_session(ui, request.destination.slot()) else {
        request.reject();
        return;
    };
    let start = Driven {
        cast: casting,
        ..driven(
            surface,
            channel,
            playback,
            source,
            &option.channel.channel,
            &target,
        )
    };
    match crate::root::live_tune::reserve_driven(ui, &start, grant) {
        Ok((held, grant)) => {
            // A start handed to the cast device holds no provider stream, so
            // no revision: it commits at once and leaves no stage to restore.
            if casting {
                hand_to_cast(request, &start, held, grant);
                return;
            }
            let Some(revision) = held.revision else {
                request.reject();
                return;
            };
            let stage = Stage {
                surface: held.surface,
                revision,
                prior: prior_session,
            };
            request.staged(stage);
            prepare(
                request,
                admission,
                stage,
                grant,
                Opening {
                    playback,
                    authority,
                    channel,
                    resolution,
                },
            );
        }
        Err(DrivenStop::Pin(required)) if !waits.pin_requested => {
            prompt(request, required, waits);
        }
        Err(DrivenStop::Refused | DrivenStop::Pin(_)) => {
            request.reject();
        }
    }
}

/// A Sports start as the admission pipeline sees it: the same facts for the
/// reservation and the commit, so the two cannot disagree. A live start may
/// share a provider stream; any other opens an independent archive input.
fn driven<'a>(
    surface: usize,
    channel: usize,
    playback: Playback,
    source: SourceId,
    key: &'a str,
    target: &'a Target,
) -> Driven<'a> {
    Driven {
        surface,
        channel,
        playback,
        source: (source, key),
        target,
        cast: false,
    }
}

/// The channel a start leaves: only the main surface has one (a tile opens
/// beside what plays).
fn leaving_on(surface: usize, playing: Option<Target>) -> Option<Target> {
    playing.filter(|_| surface == 0)
}

fn prompt(request: Rc<Request>, required: Target, mut waits: Waits) {
    let Some(parental) = request.ui.run(WindowSet::lookup).parental() else {
        request.reject();
        return;
    };
    // The window has one PIN gate, including while the check that opens
    // it is in flight. A recovering tile cannot replace a main request,
    // so defer its prompt until the gate is free instead of dropping it.
    if let Destination::ExistingTile(surface) = request.destination
        && pin_gate_busy(request.ui, request.epoch, parental)
    {
        if let Some(pending) = Pending::of(request.ui) {
            pending.deferred_prompts.try_with(|queue| {
                queue.retain(|item| {
                    item.request.current() && item.request.destination.slot() != surface
                });
                queue.push(DeferredTilePrompt {
                    request,
                    required,
                    waits,
                });
                #[cfg(feature = "test-support")]
                crate::test_support::playback::record_deferred_tile_prompt();
            });
        } else {
            request.cancel();
        }
        return;
    }
    let guard = matches!(request.destination, Destination::ExistingTile(_))
        .then(|| TilePromptGuard::acquire(request.ui, request.tune.id));
    waits.pin_requested = true;
    let still_current = Rc::clone(&request);
    let cancelled = Rc::clone(&request);
    let current_guard = guard.clone();
    let grant_guard = guard.clone();
    let cancel_guard = guard;
    parental.request_grant_if_with_cancel(
        required,
        move || {
            let _keep_guard = &current_guard;
            still_current.current()
        },
        move |grant| {
            if let Some(guard) = &grant_guard {
                guard.release();
            }
            verify(request, grant, waits);
        },
        move || {
            if let Some(guard) = &cancel_guard {
                guard.release();
            }
            cancelled.cancel();
        },
    );
}

/// Sports follows Live TV's cast rules (B4b): a main start passes a tune's
/// checks (a request in flight refuses with its notice; a start that is not
/// live is refused locally while a cast target is present), and a tile has none
/// but the guide's block, as a Live TV tile.
fn local_allowed(ui: Owner, destination: Destination, playback: Playback, channel: usize) -> bool {
    (destination != Destination::Main || crate::root::live_tune::cast_allows(ui, playback))
        && player::allow_guide_channel(channel)
}

/// Whether a start whose stream is ready may still open a local player: a main
/// start may not once a cast request is in flight or a cast target appeared
/// meanwhile (the start was admitted before it, and a live one would have been
/// handed to the device); a tile does not depend on the cast.
fn still_local(ui: Owner, owner: &Runtime, destination: Destination) -> bool {
    destination != Destination::Main
        || (!untracked(|| crate::root::cast::is_busy(ui)) && owner.cast_target().is_none())
}

/// A live main start while a cast target is present goes to the cast device,
/// as a tune does, after the admission and with no local player: the commit,
/// then the device's own start.
fn hand_to_cast(
    request: Rc<Request>,
    start: &Driven<'_>,
    held: Held,
    grant: Option<VerifiedGrant>,
) {
    let ui = request.ui;
    let handed = ui.run(|| {
        batch(|| {
            let leaving = leaving_on(
                held.surface,
                crate::root::player::playing_untracked(ui).and_then(|row| live_target(ui, row)),
            );
            crate::root::live_tune::commit_driven(ui, start, held, grant, leaving).is_ok()
                && crate::root::cast::change(ui, start.channel)
        })
    });
    if handed {
        request.finish();
    } else {
        request.reject();
    }
}

/// Live TV's notice for a program whose row moved while its start was in flight.
fn guide_time_changed() {
    crate::kit::toast::notify(crate::kit::i18n::tr(
        "Guide time changed. Choose the program again.",
    ));
}

/// The existing player remains the visible session while the candidate relay
/// opens. The owner/airing and descriptor must still match before native dispatch.
fn prepare(
    request: Rc<Request>,
    admission: SportsAdmission,
    stage: Stage,
    grant: Option<VerifiedGrant>,
    prepared: Opening,
) {
    let owner = &request.owner;
    let option = admission.option();
    let source_id = SourceId(option.channel.source);
    let channel_key = option.channel.channel.clone();
    // The provider lookup, if the stream needs one, starts here: after the PIN
    // and the reservation, in the row `admit` read it from.
    let (ready, lookup) = match prepared.resolution {
        Resolution::Play(source) => (Some(source), None),
        resolution => (
            None,
            Some(owner.resolve_stream(
                request.destination.purpose(),
                resolution,
                Runtime::playback_context(&*owner.schedule(), prepared.channel),
            )),
        ),
    };

    let live = prepared.playback == Playback::Live;
    let prepared_playback = prepared.playback;
    let continuation = async move {
        let owner = &request.owner;
        let looked_up = match (ready, lookup) {
            (Some(source), _) => Some(source),
            (None, Some(lookup)) => lookup.await.ok(),
            (None, None) => None,
        };
        if !request.current() {
            request.finish();
            request.late(stage);
            return;
        }
        let Some(mut input) = looked_up else {
            request.reject();
            return;
        };
        owner.apply_user_agent(&mut input.headers);
        input.allow_https_downgrade = owner.allows_https_downgrade();
        let source = if live {
            owner
                .prepare_live_source(
                    stage.surface,
                    source_id,
                    channel_key.clone(),
                    input.clone(),
                    prepared.authority.clone(),
                )
                .await
        } else {
            owner
                .prepare_independent_source(
                    stage.surface,
                    Some((source_id, channel_key.clone())),
                    input.clone(),
                    Some(prepared.authority.clone()),
                )
                .await
        };
        if !request.current() {
            request.finish();
            request.late(stage);
            return;
        }
        let Ok(source) = source else {
            request.reject();
            return;
        };
        let admission = request.revalidate().await;
        if !request.current() {
            request.finish();
            request.late(stage);
            return;
        }
        let admission = match admission {
            Ok(admission) => admission,
            Err(error) => {
                // The guide no longer holds the airing the viewer chose:
                // Live TV's notice for the same. Any other failure (busy,
                // cancelled, a deadline) says nothing new.
                if matches!(
                    error,
                    iptv_library::inspection::InspectionError::StaleEvidence
                ) {
                    guide_time_changed();
                }
                request.reject();
                return;
            }
        };
        // The new admission proves the original event, source and exact airing.
        // Its row can move while the relay prepares the selected stream.
        let Some((channel, current)) = request.selection(&admission) else {
            // Revalidation and this lookup read the same guide and store in one
            // continuation, so a moved airing fails revalidation first (the
            // notice above); this arm is a race with a publish and says nothing.
            request.reject();
            return;
        };
        let ui = request.ui;
        let ready = {
            let owner = &request.owner;
            still_local(ui, owner, request.destination)
                && player::surface_session(ui, request.destination.slot()) == Some(stage.prior)
                && same_opening(prepared.playback, current)
                && request.destination.surface(ui, channel) == Some(stage.surface)
                && Runtime::playback_authority(&*owner.schedule(), channel).as_ref()
                    == Some(&prepared.authority)
        };
        if !ready {
            request.reject();
            return;
        }
        let target = Target::live(source_id.0, &channel_key);
        let prepared = PreparedOpen {
            source,
            input,
            authority: prepared.authority,
        };
        let committed = ui.run(|| {
            batch(|| {
                // The grant, the content left and "an unblocked channel
                // played" are the runtime's, on every surface, before the
                // tile mounts (a refusal after it would leave a tile with
                // no player). A refusal leaves the reservation to the
                // rejection below, which restores what played before.
                let leaving = leaving_on(
                    stage.surface,
                    crate::root::player::playing_untracked(ui).and_then(|row| live_target(ui, row)),
                );
                let start = driven(
                    stage.surface,
                    channel,
                    prepared_playback,
                    source_id,
                    &channel_key,
                    &target,
                );
                let held = Held {
                    surface: stage.surface,
                    revision: Some(stage.revision),
                };
                let Ok(committed) =
                    crate::root::live_tune::commit_driven(ui, &start, held, grant, leaving)
                else {
                    return false;
                };
                if request.destination == Destination::NewTile
                    && !crate::playback::multiview::commit_sports_tile(ui, channel, stage.surface)
                {
                    return false;
                }
                request.finish();
                #[cfg(feature = "test-support")]
                crate::test_support::playback::record_tune_request(stage.surface);
                if stage.surface == 0 {
                    crate::root::sports_watch::start_game_on_main(
                        ui,
                        channel,
                        current,
                        request.tune,
                        request.choice.clone(),
                        prepared,
                        committed,
                    );
                    crate::root::sports_watch::admitted(
                        ui,
                        &request.choice.option,
                        request.tune.id,
                    );
                } else {
                    crate::root::sports_watch::start_game_on_tile(
                        ui,
                        stage.surface,
                        channel,
                        request.choice.clone(),
                        prepared,
                        committed,
                    );
                }
                true
            })
        });
        if !committed {
            request.reject();
        }
    };
    #[cfg(feature = "test-support")]
    let continuation = crate::test_support::playback::acknowledge(
        stage.surface,
        if live {
            crate::test_support::playback::PlaybackContinuation::LivePreparation
        } else {
            crate::test_support::playback::PlaybackContinuation::IndependentPreparation
        },
        continuation,
    );
    crate::wiring::tasks::spawn_in_app(continuation);
}

/// Holds `tune` with the control Sports keeps for it, staged if `stage` is set.
#[cfg(test)]
pub(super) fn install_test_pending(
    ui: Owner,
    epoch: &LiveTuneEpoch,
    tune: TuneRequest,
    stage: Option<Stage>,
) -> bool {
    let Some(slot) = Pending::on(ui, 0) else {
        return false;
    };
    slot.try_with(|pending| {
        *pending = Some(PendingWork {
            control: InspectionControl::default(),
        });
    });
    hold(*epoch, tune);
    if let Some(stage) = stage {
        epoch.send(Event::Staged {
            ticket: tune.id.origin.get(),
            surface: tune.id.surface,
            stage,
        });
    }
    true
}

#[cfg(test)]
pub(super) fn install_test_pending_select(
    ui: Owner,
    epoch: &LiveTuneEpoch,
    revision: u64,
    prior_session: u64,
) -> Option<TuneId> {
    let tune = epoch.begin(LiveHistoryTiming::OnFirstReady)?;
    let stage = Stage {
        surface: 0,
        revision,
        prior: prior_session,
    };
    install_test_pending(ui, epoch, tune, Some(stage)).then_some(tune.id)
}

#[cfg(test)]
pub(super) fn install_test_pending_reopen(
    ui: Owner,
    epoch: &LiveTuneEpoch,
    revision: u64,
    prior_session: u64,
) -> bool {
    let Some(tune) = epoch.reopen(0, Reopen::Reauthorize) else {
        return false;
    };
    let stage = Stage {
        surface: 0,
        revision,
        prior: prior_session,
    };
    install_test_pending(ui, epoch, tune, Some(stage))
}

#[cfg(test)]
#[path = "sports_tune/parked/tests.rs"]
mod parked_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::root::live_tune::stage_active;
    use iptv_runtime::parental::{Reserved, ViewingKind};

    /// A start as `admit` and `prepare` build it (channel row 0: the unit
    /// tests have no guide to block it).
    fn viewing_request<'a>(
        surface: usize,
        source: SourceId,
        key: &'a str,
        playback: Playback,
        target: &'a Target,
    ) -> Driven<'a> {
        driven(surface, 0, playback, source, key, target)
    }

    /// The runtime's commit for a Sports start, after the guards: the same
    /// call `prepare` makes, and the [`Committed`] it hands on.
    fn committed(
        owner: &Runtime,
        stage: Stage,
        start: &Driven<'_>,
        grant: Option<VerifiedGrant>,
        leaving: Option<&Target>,
    ) -> bool {
        let held = Held {
            surface: stage.surface,
            revision: Some(stage.revision),
        };
        start.settle(owner, held, grant, leaving.cloned()).is_ok()
    }

    // Step B2: what a Sports start asks of the runtime, and what it does with the
    // answer. The rules themselves are the runtime's (`iptv-runtime`'s own
    // tests); these pin that Sports passes them the right facts, on every
    // surface, with nothing the runtime could not see.

    #[test]
    fn a_sports_start_asks_the_runtime_for_the_same_facts_twice() {
        let source = SourceId(7);
        let target = Target::live(7, "chan-a");
        let live_start = viewing_request(1, source, "chan-a", Playback::Live, &target);
        let live = live_start.request();
        assert_eq!(live.surface, 1);
        assert_eq!(live.source, Some((source, "chan-a")));
        assert_eq!(live.kind, ViewingKind::Live);
        assert_eq!(
            live.target,
            Some(&target),
            "the PIN is decided on this target"
        );
        let replay = Playback::CatchUp {
            start: 60,
            offset: 15,
            window: Some(Archive {
                start: 10_015,
                end: 13_615,
            }),
        };
        assert_eq!(
            viewing_request(0, source, "chan-a", replay, &target)
                .request()
                .kind,
            ViewingKind::Archive
        );
    }

    #[test]
    fn only_the_main_surface_leaves_a_channel() {
        let playing = Target::live(7, "chan-a");
        assert_eq!(leaving_on(0, Some(playing.clone())), Some(playing.clone()));
        assert_eq!(leaving_on(1, Some(playing)), None, "a tile opens beside it");
        assert_eq!(leaving_on(0, None), None);
    }

    /// A runtime with a PIN, live protection, a protected channel `chan-a` and
    /// an open one, all locked.
    async fn protected(
        env: &crate::stores::fakes::playback_controllers_tests::seeded::SeededEnv,
        window: &str,
    ) -> (Target, Target) {
        use iptv_core::parental::Pin;

        env.runtime.parental_refresh().await.unwrap();
        env.runtime
            .parental_change_pin(None, Pin::parse("2468").unwrap())
            .await
            .unwrap();
        env.runtime
            .set_setting("parental.live_enabled", iptv_settings::Value::Bool(true))
            .unwrap();
        env.runtime
            .set_setting(
                "parental.unlock_window",
                iptv_settings::Value::Enum(window.into()),
            )
            .unwrap();
        let blocked = Target::live(env.source_id.0, "chan-a");
        let open = Target::live(env.source_id.0, "chan-open");
        env.runtime
            .parental_authorize(Target::settings(), Pin::parse("2468").unwrap())
            .await
            .unwrap();
        env.runtime
            .parental_set_blocked(blocked.clone(), true)
            .await
            .unwrap();
        env.runtime.parental_lock();
        (blocked, open)
    }

    async fn grant(
        env: &crate::stores::fakes::playback_controllers_tests::seeded::SeededEnv,
        target: &Target,
    ) -> VerifiedGrant {
        env.runtime
            .parental_verify_pin(
                target.clone(),
                iptv_core::parental::Pin::parse("2468").unwrap(),
            )
            .await
            .unwrap()
    }

    /// Reserves `surface` for `target` and stages it, as `admit` does.
    fn stage(
        env: &crate::stores::fakes::playback_controllers_tests::seeded::SeededEnv,
        surface: usize,
        target: &Target,
        grant: Option<&VerifiedGrant>,
        playback: Playback,
    ) -> Stage {
        let viewing = viewing_request(surface, env.source_id, &target.id, playback, target);
        let Reserved::Held(held) = env.runtime.reserve_viewing_for(&viewing.request(), grant)
        else {
            panic!("the reservation was refused")
        };
        Stage {
            surface,
            revision: held.revision.unwrap(),
            prior: Default::default(),
        }
    }

    #[test]
    fn a_sports_commit_activates_its_grant_and_refuses_a_channel_that_is_locked_again() {
        use crate::stores::fakes::playback_controllers_tests::seeded::{
            SeedOptions, run_seeded_async,
        };
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let (blocked, _) = protected(&env, "until_restart").await;
                let viewing = |surface| {
                    viewing_request(surface, env.source_id, "chan-a", Playback::Live, &blocked)
                };

                // With its grant, the channel opens and is unlocked.
                let verified = grant(&env, &blocked).await;
                let staged = stage(&env, 0, &blocked, Some(&verified), Playback::Live);
                assert!(
                    !env.runtime.parental_allowed(&blocked),
                    "reserve activates nothing"
                );
                assert!(committed(
                    &env.runtime,
                    staged,
                    &viewing(0),
                    Some(verified),
                    None
                ));
                assert!(env.runtime.parental_allowed(&blocked));

                // The lock comes back before the commit and no grant stands
                // for the channel: refused, and the reservation is left for
                // the rejection to release (so the prior session is restored).
                env.runtime.parental_lock();
                assert!(env.runtime.release_viewing_revision(0, staged.revision));
                let staged_again = stage(
                    &env,
                    1,
                    &blocked,
                    Some(&grant(&env, &blocked).await),
                    Playback::Live,
                );
                env.runtime.parental_lock();
                assert!(!committed(
                    &env.runtime,
                    staged_again,
                    &viewing(1),
                    None,
                    None
                ));
                assert!(!env.runtime.parental_allowed(&blocked));
                assert_eq!(
                    env.runtime.viewing_reservation_revision(1),
                    Some(staged_again.revision)
                );
                assert!(
                    env.runtime
                        .release_viewing_revision(1, staged_again.revision)
                );
            })
        });
    }

    #[test]
    fn a_sports_commit_retires_the_channel_it_leaves_and_locks_for_an_open_live_one_on_every_surface()
     {
        use crate::stores::fakes::playback_controllers_tests::seeded::{
            SeedOptions, run_seeded_async,
        };
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let (blocked, open) = protected(&env, "every_time").await;
                let replay = Playback::CatchUp {
                    start: 60,
                    offset: 15,
                    window: Some(Archive {
                        start: 10_015,
                        end: 13_615,
                    }),
                };
                let unlock = async || {
                    env.runtime
                        .parental_grant(grant(&env, &blocked).await)
                        .unwrap();
                    assert!(env.runtime.parental_allowed(&blocked), "precondition");
                };
                let give_back = |surface: usize, staged: Stage| {
                    assert!(
                        env.runtime
                            .release_viewing_revision(surface, staged.revision)
                    );
                };

                // An archive start applies no "unblocked channel played", so
                // only the content it leaves retires the unlock.
                unlock().await;
                let staged = stage(&env, 0, &open, None, replay);
                let viewing = viewing_request(0, env.source_id, "chan-open", replay, &open);
                assert!(committed(&env.runtime, staged, &viewing, None, None));
                assert!(env.runtime.parental_allowed(&blocked), "nothing was left");
                give_back(0, staged);
                let staged = stage(&env, 0, &open, None, replay);
                assert!(committed(
                    &env.runtime,
                    staged,
                    &viewing,
                    None,
                    Some(&blocked)
                ));
                assert!(!env.runtime.parental_allowed(&blocked), "the channel left");
                give_back(0, staged);

                // A live start of an open channel locks it too, on a tile
                // (owner decision 20, 3a) though nothing is left.
                unlock().await;
                let tile = stage(&env, 1, &open, None, Playback::Live);
                let viewing = viewing_request(1, env.source_id, "chan-open", Playback::Live, &open);
                assert!(committed(&env.runtime, tile, &viewing, None, None));
                assert!(
                    !env.runtime.parental_allowed(&blocked),
                    "a tile re-locks too"
                );
                give_back(1, tile);
            })
        });
    }

    #[test]
    fn a_sports_commit_for_a_reservation_that_was_replaced_is_refused() {
        use crate::stores::fakes::playback_controllers_tests::seeded::{
            SeedOptions, run_seeded_async,
        };
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let (_, open) = protected(&env, "every_time").await;
                let first = stage(&env, 0, &open, None, Playback::Live);
                let second = stage(&env, 0, &open, None, Playback::Live);
                let viewing = viewing_request(0, env.source_id, "chan-open", Playback::Live, &open);
                assert!(!committed(&env.runtime, first, &viewing, None, None));
                assert_eq!(
                    env.runtime.viewing_reservation_revision(0),
                    Some(second.revision),
                    "the newer reservation is not released by the refused commit"
                );
                assert!(committed(&env.runtime, second, &viewing, None, None));
            })
        });
    }

    #[test]
    fn a_sports_reservation_asks_for_the_pin_before_it_takes_a_lease() {
        use crate::stores::fakes::playback_controllers_tests::seeded::{
            SeedOptions, run_seeded_async,
        };
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let (blocked, _) = protected(&env, "every_time").await;
                let viewing = viewing_request(1, env.source_id, "chan-a", Playback::Live, &blocked);
                assert_eq!(
                    env.runtime.reserve_viewing_for(&viewing.request(), None),
                    Reserved::ParentalRequired(blocked.clone())
                );
                assert_eq!(env.runtime.viewing_reservation_revision(1), None);
            })
        });
    }

    #[test]
    fn prepared_replay_survives_a_new_epoch_only_for_the_same_airing_and_offset() {
        let replay = |start, end, offset| Playback::CatchUp {
            start,
            offset,
            window: Some(Archive { start: 10_015, end }),
        };
        let original = replay(60, 13_615, 15);
        assert!(same_opening(original, replay(0, 13_615, 15)));
        assert!(!same_opening(original, replay(60, 13_616, 15)));
        assert!(!same_opening(original, replay(60, 13_615, 0)));
        assert!(!same_opening(original, Playback::Live));
    }

    #[test]
    fn still_local_blocks_a_main_start_on_a_runtime_receiver_with_ui_flags_clear() {
        use std::sync::Arc;

        use iptv_core::cast::{Command, Controls, RemoteState};
        use iptv_runtime::cast::{Admitted, Authorization, Prepared, Remote, Retirement, Task};

        use crate::root;
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::shared::SharedCommand;

        struct StubRemote;
        impl Remote for StubRemote {
            fn controls(&self) -> Option<Controls> {
                None
            }
            fn command(&self, _command: Command) -> Task<'_, ()> {
                Box::pin(async { Ok(()) })
            }
            fn state(&self) -> Task<'_, RemoteState> {
                Box::pin(async { Ok(RemoteState::Playing) })
            }
            fn retire(&self) -> Retirement<'_> {
                Box::pin(async {})
            }
        }
        struct AdmittingPrepared;
        impl Prepared for AdmittingPrepared {
            fn load(&mut self) -> Task<'_, ()> {
                Box::pin(async { Ok(()) })
            }
            fn allow(self: Box<Self>, _authorization: &Authorization) -> Task<'_, Admitted> {
                Box::pin(async {
                    Ok(Admitted {
                        remote: Arc::new(StubRemote),
                        paused: false,
                    })
                })
            }
        }

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));

                let schedule = env.runtime.schedule();
                let authority = iptv_runtime::Runtime::playback_authority(&*schedule, 0)
                    .expect("seeded authority");
                let key = schedule.channel_key(0).expect("seeded channel key");
                let grant = env
                    .runtime
                    .authorize_cast_playback(authority.clone())
                    .await
                    .expect("authorization check")
                    .expect("seeded grant");
                let ticket = env.runtime.next_cast_intent();
                env.runtime
                    .admit_cast(
                        ticket,
                        Box::new(AdmittingPrepared),
                        iptv_runtime::cast::Destination {
                            receiver: iptv_core::cast::Target::AirPlay,
                            key,
                            authority,
                        },
                        Box::new(()),
                        grant,
                    )
                    .await
                    .expect("admit runtime cast target");

                // Runtime has an active cast receiver while CastStore UI flags are BOTH clear.
                assert!(env.runtime.cast_target().is_some());
                assert!(!root::cast::is_remote(ui));
                assert!(!root::cast::is_busy(ui));
                assert!(
                    !still_local(ui, &env.runtime, Destination::Main),
                    "a main start must not open locally when a runtime cast_target is present, even with both UI flags clear"
                );
                assert!(
                    still_local(ui, &env.runtime, Destination::NewTile),
                    "a tile does not depend on the cast"
                );

                // Clear runtime receiver; with both UI flags clear, a main start may open locally.
                env.runtime
                    .replace_native_cast()
                    .await
                    .expect("clear runtime cast target");
                assert!(env.runtime.cast_target().is_none());
                assert!(still_local(ui, &env.runtime, Destination::Main));

                fx.dispose();
            })
        });
    }

    /// The guide's block is the commit's guard, run again after the stream is
    /// prepared: a block published meanwhile refuses the start, and the
    /// reservation stays for the caller to release (its tune state then
    /// restores what played before).
    #[test]
    fn a_guide_block_published_while_a_start_prepares_refuses_its_commit() {
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
            tile::block_beta,
        };

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                let target = Target::live(env.source_id.0, &env.beta_key);
                // Beta is guide row 1; a tile is surface 1.
                let beta = driven(1, 1, Playback::Live, env.source_id, &env.beta_key, &target);

                // Control: unblocked, the same start commits.
                let (held, grant) = crate::root::live_tune::reserve_driven(ui, &beta, None)
                    .unwrap_or_else(|_| panic!("the reservation was refused"));
                assert!(
                    crate::root::live_tune::commit_driven(ui, &beta, held, grant, None).is_ok()
                );

                let (held, grant) = crate::root::live_tune::reserve_driven(ui, &beta, None)
                    .unwrap_or_else(|_| panic!("the reservation was refused"));
                block_beta(&env).await;
                assert!(matches!(
                    crate::root::live_tune::commit_driven(ui, &beta, held, grant, None),
                    Err(DrivenStop::Refused)
                ));
                assert!(
                    env.runtime.viewing_reservation_revision(1).is_some(),
                    "the caller releases it"
                );

                fx.dispose();
            })
        });
    }

    /// A parked resume only holds back a retry while the session it waits to
    /// restore is the one on screen (`TuneStore::staged_on_main`): once the
    /// main player shows another session, the retry may open.
    #[test]
    fn a_parked_resume_does_not_hold_back_a_retry_once_another_session_is_on_screen() {
        use crate::root::live_tune::LiveTuneEpoch;
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::shared::SharedCommand;

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    epoch
                });
                let mut parked = 0;
                fx.player
                    .main()
                    .health
                    .update(|h| parked = h.start(true, 1_000));
                let tune = epoch
                    .begin(iptv_presentation::playback::LiveHistoryTiming::OnFirstReady)
                    .expect("main tune");
                assert!(install_test_pending(ui, &epoch, tune, None));
                assert!(crate::root::player::main_choice_waiting(ui));
                crate::root::live_tune::on_player_report(
                    ui,
                    crate::stores::player::PlayerReport::MainDisplaced { session: parked },
                );
                assert!(staged_on_main(ui), "the parked session is on screen");

                let mut other = 0;
                fx.player
                    .main()
                    .health
                    .update(|h| other = h.start(true, 2_000));
                assert_ne!(other, parked);
                assert_eq!(player::main_session(ui), Some(other));
                assert!(
                    !staged_on_main(ui),
                    "another session is on screen: nothing holds back a retry"
                );
                fx.dispose();
            })
        });
    }

    /// A main request that holds neither a stage nor a parked resume does not
    /// hold back a retry of the main surface: only staged work or a parked
    /// resume of the session on screen does (`staged_on_main`).
    #[test]
    fn a_main_request_without_a_stage_or_a_parked_resume_does_not_hold_back_a_retry() {
        use crate::root::live_tune::LiveTuneEpoch;
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::shared::SharedCommand;

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    epoch
                });
                fx.player.main().health.update(|h| {
                    h.start(true, 1_000);
                });
                let tune = epoch
                    .begin(iptv_presentation::playback::LiveHistoryTiming::OnFirstReady)
                    .expect("main tune");
                assert!(install_test_pending(ui, &epoch, tune, None));
                assert!(
                    epoch.main_request().is_some(),
                    "the main surface holds a request"
                );
                assert!(!epoch.has_deferred_reauthorization());
                assert!(!staged_on_main(ui), "a request alone holds back no retry");
                assert!(
                    !crate::root::player::main_choice_staged(ui),
                    "the player's question agrees"
                );
                fx.dispose();
            })
        });
    }

    use super::late_on as late;

    #[test]
    fn parked_resume_transitions_across_stage_release_park_and_restore() {
        use crate::root::live_tune::LiveTuneEpoch;
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::shared::SharedCommand;

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    epoch
                });

                // Establish a main session on surface 0 so `has_deferred_reauthorization` matches.
                let mut prior_session = 0;
                fx.player
                    .main()
                    .health
                    .update(|h| prior_session = h.start(true, 1_000));
                assert_eq!(player::main_session(ui), Some(prior_session));

                // 1. Pre-reservation: deferring parks prior_session; once a stage is installed,
                // the stage owns restoration and clears the parked slot.
                let tune_1 = epoch
                    .begin(iptv_presentation::playback::LiveHistoryTiming::OnFirstReady)
                    .expect("main tune 1");
                assert!(install_test_pending(ui, &epoch, tune_1, None));
                assert!(crate::root::player::main_choice_waiting(ui));
                crate::root::live_tune::on_player_report(
                    ui,
                    crate::stores::player::PlayerReport::MainDisplaced {
                        session: prior_session,
                    },
                );
                assert!(epoch.has_deferred_reauthorization());
                assert!(staged_on_main(ui));

                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let rev_1 = env
                    .runtime
                    .viewing_reservation_revision(0)
                    .expect("reserve stage 1");
                let stage_1 = Stage {
                    surface: 0,
                    revision: rev_1,
                    prior: prior_session,
                };
                epoch.send(Event::Staged {
                    ticket: tune_1.id.origin.get(),
                    surface: tune_1.id.surface,
                    stage: stage_1,
                });
                assert!(!epoch.has_deferred_reauthorization());
                assert!(staged_on_main(ui));
                assert!(stage_active(stage_1, &env.runtime));

                // 2. Retiring with restore=false releases the runtime viewing reservation and
                // parks prior_session in deferred_reauthorization (without restoring yet).
                supersede(ui);
                assert!(!stage_active(stage_1, &env.runtime));
                assert!(epoch.has_deferred_reauthorization());

                // 3. Releasing a stage with restore=true releases the reservation and clears
                // deferred_reauthorization via resume_deferred.
                let tune_2 = epoch
                    .begin(iptv_presentation::playback::LiveHistoryTiming::OnFirstReady)
                    .expect("main tune 2");
                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let rev_2 = env
                    .runtime
                    .viewing_reservation_revision(0)
                    .expect("reserve stage 2");
                let stage_2 = Stage {
                    surface: 0,
                    revision: rev_2,
                    prior: prior_session,
                };
                assert!(install_test_pending(ui, &epoch, tune_2, Some(stage_2)));
                cancel(ui);
                assert!(!stage_active(stage_2, &env.runtime));
                assert!(!epoch.has_deferred_reauthorization());

                // 4. Retiring an unstaged Reopen::Reauthorize parks main_session.
                let tune_3 = TuneRequest {
                    id: epoch
                        .begin(iptv_presentation::playback::LiveHistoryTiming::OnFirstReady)
                        .expect("main tune 3")
                        .id,
                    kind: TuneKind::Reopen(Reopen::Reauthorize),
                };
                assert!(install_test_pending(ui, &epoch, tune_3, None));
                supersede(ui);
                assert!(epoch.has_deferred_reauthorization());

                // 5. A late release (`Why::Late`) releases the
                // reservation immediately without parking it into `deferred_reauthorization`.
                epoch.send(Event::SurfaceOwned);
                assert!(!epoch.has_deferred_reauthorization());
                crate::root::live_tune::tune_registered(
                    ui,
                    0,
                    Playback::Live,
                    LiveHistoryTiming::OnFirstReady,
                    |_| {},
                );
                let prior_session = player::main_session(ui).expect("main live session");
                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let rev_4 = env
                    .runtime
                    .viewing_reservation_revision(0)
                    .expect("reserve stage 4");
                let stage_4 = Stage {
                    surface: 0,
                    revision: rev_4,
                    prior: prior_session,
                };
                assert!(stage_active(stage_4, &env.runtime));
                late(&epoch, &env.runtime, stage_4);
                assert!(!stage_active(stage_4, &env.runtime));
                assert!(!epoch.has_deferred_reauthorization());

                let restored = player::main_session(ui).expect("reauthorized");
                assert_ne!(restored, prior_session);
                assert_eq!(crate::root::player::playing_untracked(ui), Some(0));

                // 6. Stale/already-released revision on surface 0 must not park a resume.
                late(&epoch, &env.runtime, stage_4);
                assert_eq!(player::main_session(ui), Some(restored));
                let tune_5 = epoch
                    .begin(iptv_presentation::playback::LiveHistoryTiming::OnFirstReady)
                    .expect("main tune 5");
                assert!(install_test_pending(ui, &epoch, tune_5, Some(stage_4)));
                supersede(ui);
                assert!(!epoch.has_deferred_reauthorization());

                // 7. Non-main surface (surface 1) releases its own reservation without
                // touching surface 0's deferred_reauthorization slot.
                assert!(env.runtime.reserve_viewing(1, env.source_id));
                let rev_tile = env
                    .runtime
                    .viewing_reservation_revision(1)
                    .expect("reserve tile stage");
                let tile_stage = Stage {
                    surface: 1,
                    revision: rev_tile,
                    prior: prior_session,
                };
                assert!(stage_active(tile_stage, &env.runtime));
                late(&epoch, &env.runtime, tile_stage);
                assert!(!stage_active(tile_stage, &env.runtime));
                assert!(!epoch.has_deferred_reauthorization());

                fx.dispose();
            })
        });
    }

    /// What a staged Sports choice on the main surface leaves behind when
    /// playback leaves live: its reservation, its pending work and a parked
    /// resume must all be gone, so nothing restores a game over the new
    /// content.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Leave {
        Stop,
        PlayVod,
    }

    fn leaving_live_retires_a_staged_sports_choice(leave: Leave) {
        use crate::root::live_tune::LiveTuneEpoch;
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::shared::SharedCommand;

        run_seeded_async(SeedOptions::default(), move |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    epoch
                });
                let probe = crate::root::live_tune::RestoreProbe::default();
                ui.run(|| provide_context(probe.clone()));
                let mut prior_session = 0;
                fx.player
                    .main()
                    .health
                    .update(|h| prior_session = h.start(true, 1_000));

                // A Sports choice has reserved the surface and parked the
                // game that was playing.
                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let revision = env
                    .runtime
                    .viewing_reservation_revision(0)
                    .expect("stage reservation");
                let stage = Stage {
                    surface: 0,
                    revision,
                    prior: prior_session,
                };
                install_test_pending_select(ui, &epoch, revision, prior_session)
                    .expect("staged choice");
                // A reopen waiting for admission parks the session on screen.
                epoch.send(Event::Reopen {
                    kind: WorkKind::Reauthorize,
                    main_session: Some(prior_session),
                    waiting_for_admission: true,
                    starting: None,
                });
                assert!(staged_on_main(ui));
                assert!(stage_active(stage, &env.runtime));
                assert!(epoch.has_parked_resume(), "a game is parked to resume");
                probe.0.set(0);

                match leave {
                    Leave::Stop => player::stop(ui),
                    Leave::PlayVod => player::play_vod(
                        ui,
                        generated_vod(),
                        iptv_core::playback::PlaySource::new("https://example.test/movie.mp4"),
                        false,
                    ),
                }

                assert!(!staged_on_main(ui), "{leave:?}: the stage is retired");
                assert!(
                    !stage_active(stage, &env.runtime),
                    "{leave:?}: the stage's reservation is released"
                );
                assert!(
                    Pending::on(ui, 0)
                        .expect("main pending slot")
                        .try_with(|slot| slot.is_none())
                        == Some(true),
                    "{leave:?}: no pending work outlives the stage"
                );
                assert!(
                    !epoch.has_parked_resume() && !epoch.has_deferred_reauthorization(),
                    "{leave:?}: no parked game resumes over the new content"
                );
                assert_eq!(
                    probe.0.get(),
                    0,
                    "{leave:?}: the parked game is dropped, not restored"
                );
                fx.dispose();
            })
        });
    }

    /// The rule for a report that arrives while the tune is mid-sequence: it
    /// steps the state as it is then, at once, and the effects the earlier
    /// step had already returned run to their end. Here the viewer leaves
    /// live (a report) from inside the restore a released stage asked for:
    /// that restore still runs once, nothing is left parked or pending
    /// afterwards, and nothing panics on the re-entrant step.
    #[test]
    fn a_report_arriving_inside_an_effect_steps_at_once_and_the_earlier_effects_finish() {
        use crate::root::live_tune::LiveTuneEpoch;
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::player::PlayerReport;
        use crate::stores::shared::SharedCommand;

        run_seeded_async(SeedOptions::default(), move |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    epoch
                });
                let probe = crate::root::live_tune::RestoreProbe::default();
                let sent = Rc::new(std::cell::Cell::new(0));
                let tap_sent = Rc::clone(&sent);
                let parked_after_report = Rc::new(std::cell::Cell::new(true));
                let tap_parked = Rc::clone(&parked_after_report);
                ui.run(|| {
                    provide_context(probe.clone());
                    provide_context(crate::root::live_tune::RestoreTap(Rc::new(move || {
                        tap_sent.set(tap_sent.get() + 1);
                        crate::root::live_tune::on_player_report(
                            ui,
                            PlayerReport::LeftLive { surface: 0 },
                        );
                        // At once: the state is already stepped when the
                        // report returns, before the effect finishes.
                        tap_parked.set(epoch.has_parked_resume());
                    })));
                });
                let mut prior_session = 0;
                fx.player
                    .main()
                    .health
                    .update(|h| prior_session = h.start(true, 1_000));

                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let revision = env
                    .runtime
                    .viewing_reservation_revision(0)
                    .expect("stage reservation");
                let stage = Stage {
                    surface: 0,
                    revision,
                    prior: prior_session,
                };
                install_test_pending_select(ui, &epoch, revision, prior_session)
                    .expect("staged choice");
                epoch.send(Event::Reopen {
                    kind: WorkKind::Reauthorize,
                    main_session: Some(prior_session),
                    waiting_for_admission: true,
                    starting: None,
                });
                assert!(epoch.has_parked_resume(), "a game is parked to resume");
                probe.0.set(0);

                // The choice is overtaken: its stage releases, and the
                // restore that follows is where the viewer leaves live.
                late(&epoch, &env.runtime, stage);

                assert_eq!(sent.get(), 1, "the report arrived inside the restore");
                assert!(
                    !parked_after_report.get(),
                    "the report stepped the state before its call returned"
                );
                assert_eq!(probe.0.get(), 1, "the restore already decided still ran");
                assert!(
                    !epoch.has_parked_resume() && !epoch.has_deferred_reauthorization(),
                    "nothing stays parked after the report"
                );
                assert!(!staged_on_main(ui), "nothing stays staged");
                assert!(!stage_active(stage, &env.runtime));
                fx.dispose();
            })
        });
    }

    #[test]
    fn stopping_playback_retires_a_staged_sports_choice() {
        leaving_live_retires_a_staged_sports_choice(Leave::Stop);
    }

    #[test]
    fn starting_on_demand_playback_retires_a_staged_sports_choice() {
        leaving_live_retires_a_staged_sports_choice(Leave::PlayVod);
    }

    fn generated_vod() -> iptv_core::vod::Playing {
        use iptv_core::vod::{Card, Details, Key, Kind, Playing, Progress};

        let key = Key {
            source: 1,
            kind: Kind::Movie,
            id: "generated-movie".into(),
        };
        Playing {
            key: key.clone(),
            parent: None,
            title: "Generated movie".into(),
            progress: Progress::default(),
            details: Details {
                backdrop: None,
                trailer: None,
                incarnation: "generated-source".into(),
                item: Card {
                    key,
                    name: "Generated movie".into(),
                    source_name: "Generated playlist".into(),
                    categories: Vec::new(),
                    poster: None,
                    plot: None,
                    year: None,
                    rating_x10: None,
                    duration_secs: None,
                    progress: Progress::default(),
                },
                episodes: Vec::new(),
                resume_episode: None,
            },
            last_saved_ms: None,
            ended: false,
        }
    }

    /// What the review of #1080 found: the late release rides on the window's
    /// state, so a request that outlives its window left its reservation.
    #[test]
    fn a_late_release_frees_the_reservation_after_the_window_is_gone() {
        use crate::root::live_tune::LiveTuneEpoch;
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::shared::SharedCommand;

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    epoch
                });
                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let revision = env
                    .runtime
                    .viewing_reservation_revision(0)
                    .expect("stage reservation");
                let stage = Stage {
                    surface: 0,
                    revision,
                    prior: 1,
                };
                assert!(stage_active(stage, &env.runtime));

                fx.dispose();
                late_on(&epoch, &env.runtime, stage);

                assert!(
                    !stage_active(stage, &env.runtime),
                    "the overtaken request's reservation is released"
                );
            })
        });
    }

    /// A displaced Back whose prior channel is refused at once (a cast
    /// request is busy) still stops the abandoned game: it must not keep
    /// publishing.
    #[test]
    fn a_displaced_back_with_a_refused_prior_channel_stops_the_abandoned_game() {
        use crate::Playback;
        use crate::root::live_tune::{LiveTuneEpoch, PriorLive};
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::player::PlayerCommand;
        use crate::stores::shared::SharedCommand;
        use iptv_core::playback::PlayerState;

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                ui.run(|| {
                    LiveTuneEpoch::new(0).provide();
                    provide(ui);
                });
                let schedule = env.runtime.schedule();
                let key = schedule.channel_key(0).expect("seeded channel 0 key");
                let identity = iptv_guide::combined::live_identity(&*schedule, 0)
                    .expect("seeded channel 0 identity");
                drop(schedule);
                // Channel 0 is on screen and ready.
                fx.player_store.command(PlayerCommand::SetPlaying(Some(0)));
                fx.player_store
                    .command(PlayerCommand::SetPlayback(Playback::Live));
                fx.player.main().key.set(Some(key.clone()));
                fx.player.main().health.update(|h| {
                    h.start(true, 500);
                    h.resolved(501);
                    h.on_state(PlayerState::Ready, 502);
                });
                // A later choice (channel 1) is starting, displacing it.
                let started = std::cell::Cell::new(None);
                crate::root::live_tune::tune_registered(
                    ui,
                    1,
                    Playback::Live,
                    iptv_presentation::playback::LiveHistoryTiming::OnFirstReady,
                    |id| started.set(Some(id)),
                );
                let id = started.get().expect("registered tune id");
                assert_eq!(fx.starting(), Some(id));

                // Back asks for channel 0 again, and a cast request refuses it.
                fx.cast.set_busy_for_test(true);
                crate::root::live_tune::cancel(ui, id, Some(PriorLive::from_parts(key, identity)));

                assert_eq!(
                    crate::root::player::playing_untracked(ui),
                    None,
                    "the abandoned game must not keep publishing"
                );
                fx.cast.set_busy_for_test(false);
                fx.dispose();
            })
        });
    }

    /// A staged Sports choice on the main surface over a playing game.
    fn with_staged_choice(
        check: fn(Owner, crate::root::live_tune::LiveTuneEpoch, &Rc<Runtime>, Stage, TuneId),
    ) {
        use crate::root::live_tune::LiveTuneEpoch;
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::shared::SharedCommand;

        run_seeded_async(SeedOptions::default(), move |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    epoch
                });
                let mut prior_session = 0;
                fx.player
                    .main()
                    .health
                    .update(|h| prior_session = h.start(true, 1_000));
                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let revision = env
                    .runtime
                    .viewing_reservation_revision(0)
                    .expect("stage reservation");
                let id = install_test_pending_select(ui, &epoch, revision, prior_session)
                    .expect("staged choice");
                let stage = Stage {
                    surface: 0,
                    revision,
                    prior: prior_session,
                };
                check(ui, epoch, &env.runtime, stage, id);
                fx.dispose();
            })
        });
    }

    fn slot_is_empty(ui: Owner) -> bool {
        Pending::on(ui, 0)
            .expect("main pending slot")
            .try_with(|slot| slot.is_none())
            == Some(true)
    }

    /// The machine's `DropWork` names the work it ended: a newer hold that
    /// took the slot since is left alone.
    #[test]
    fn dropping_work_leaves_a_newer_hold_in_the_slot() {
        with_staged_choice(|ui, _epoch, _runtime, _stage, id| {
            let ticket = id.origin.get();
            drop_work(ui, 0, ticket + 1000);
            assert!(!slot_is_empty(ui), "another ticket's drop leaves the hold");
            drop_work(ui, 0, ticket);
            assert!(slot_is_empty(ui), "its own ticket drops it");
        });
    }

    /// `advance` (the startup-resume PIN path) is a Watch: it retires a
    /// staged Sports choice, parks the game it displaced for the newer tune,
    /// and returns the ticket it issued.
    #[test]
    fn advancing_retires_a_staged_choice_and_returns_the_ticket_it_issued() {
        with_staged_choice(|ui, epoch, runtime, stage, id| {
            assert!(epoch.is_original(id));
            let ticket = epoch.advance();
            assert_ne!(ticket, 0, "a ticket was issued");
            assert!(!epoch.is_original(id), "the staged choice is stale");
            assert!(epoch.is_current(ticket), "it is the ticket now current");
            assert!(slot_is_empty(ui), "its Sports work is dropped");
            assert!(!stage_active(stage, runtime), "its reservation is released");
            assert!(epoch.has_parked_resume(), "the displaced game is parked");
        });
    }

    /// Leaving live with only a parked resume (no staged work) drops it: the
    /// interpreter restores nothing over the new content. A resume carried
    /// out instead of dropped looks the same to every other assertion.
    fn leaving_live_drops_a_lone_parked_resume(leave: Leave) {
        use crate::root::live_tune::LiveTuneEpoch;
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::shared::SharedCommand;

        run_seeded_async(SeedOptions::default(), move |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    epoch
                });
                let probe = crate::root::live_tune::RestoreProbe::default();
                ui.run(|| provide_context(probe.clone()));
                let mut session = 0;
                fx.player
                    .main()
                    .health
                    .update(|h| session = h.start(true, 1_000));
                epoch.send(Event::Reopen {
                    kind: WorkKind::Reauthorize,
                    main_session: Some(session),
                    waiting_for_admission: true,
                    starting: None,
                });
                assert!(epoch.has_parked_resume(), "a game is parked to resume");
                probe.0.set(0);

                match leave {
                    Leave::Stop => player::stop(ui),
                    Leave::PlayVod => player::play_vod(
                        ui,
                        generated_vod(),
                        iptv_core::playback::PlaySource::new("https://example.test/movie.mp4"),
                        false,
                    ),
                }

                assert!(
                    !epoch.has_parked_resume(),
                    "{leave:?}: the resume is dropped"
                );
                assert_eq!(
                    probe.0.get(),
                    0,
                    "{leave:?}: nothing is restored over the new content"
                );
                fx.dispose();
            })
        });
    }

    #[test]
    fn stopping_playback_drops_a_lone_parked_resume_without_restoring_it() {
        leaving_live_drops_a_lone_parked_resume(Leave::Stop);
    }

    #[test]
    fn starting_on_demand_playback_drops_a_lone_parked_resume_without_restoring_it() {
        leaving_live_drops_a_lone_parked_resume(Leave::PlayVod);
    }

    /// An overtaken request's reservation is released on the runtime that
    /// holds it, even when the shell's current runtime is another one.
    #[test]
    fn a_late_release_goes_to_the_runtime_that_holds_the_reservation() {
        use crate::root::live_tune::LiveTuneEpoch;
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::shared::SharedCommand;

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    epoch
                });
                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let revision = env
                    .runtime
                    .viewing_reservation_revision(0)
                    .expect("stage reservation");
                let stage = Stage {
                    surface: 0,
                    revision,
                    prior: 1,
                };
                // Another runtime is the shell's current one when the late
                // answer arrives.
                let dir = tempfile::tempdir().unwrap();
                let other = Rc::new(iptv_runtime::Runtime::new(iptv_runtime::Ports::new(
                    dir.path().to_path_buf(),
                    |_| Ok(iptv_runtime::model::DatabaseKey::from_bytes([7; 32])),
                )));
                crate::wiring::runtime_owner::with_runtime(other, || {
                    late_on(&epoch, &env.runtime, stage);
                });
                assert!(
                    !stage_active(stage, &env.runtime),
                    "the reservation is released on the runtime that holds it"
                );
                fx.dispose();
            })
        });
    }

    fn watch_option(event: &str) -> iptv_core::sports::WatchOption {
        let t = now();
        iptv_core::sports::WatchOption {
            event: iptv_core::sports::EventKey(event.into()),
            channel: iptv_core::live::Identity {
                source: 1,
                incarnation: "generated".into(),
                channel: "a".into(),
            },
            airing: iptv_core::sports::Interval::new(t - 600, t + 3_600).expect("valid interval"),
            revision: String::new(),
            name: "Channel".into(),
            status: iptv_core::sports::WatchStatus::Confirmed,
        }
    }

    /// A main request for `tune` whose rejection continuation sets `ran`.
    fn test_request(
        ui: Owner,
        runtime: &Rc<Runtime>,
        epoch: crate::root::live_tune::LiveTuneEpoch,
        tune: TuneRequest,
        destination: Destination,
        ran: &Rc<Cell<bool>>,
    ) -> Rc<Request> {
        let ran = Rc::clone(ran);
        Rc::new(Request {
            ui,
            owner: Rc::clone(runtime),
            epoch,
            tune,
            choice: SportsOption::without_evidence(watch_option("generated-game")),
            action: SportsPlaybackAction::WatchLive,
            destination,
            reopen: false,
            control: InspectionControl::default(),
            rejected: Cell::new(Some(Box::new(move || ran.set(true)))),
        })
    }

    /// A request the viewer already replaced can still fail late (its stream
    /// address lookup ends after the newer choice began). Its failure only
    /// forgets its work: the continuation it carries (restore the hub's
    /// focus, show details) belongs to a choice nobody is waiting on.
    #[test]
    fn a_replaced_request_that_fails_late_does_not_run_its_rejection_continuation() {
        use crate::root::live_tune::LiveTuneEpoch;
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::shared::SharedCommand;

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    epoch
                });
                let (first_ran, second_ran) =
                    (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));

                let first = epoch
                    .begin(LiveHistoryTiming::OnFirstReady)
                    .expect("first tune");
                assert!(install_test_pending(ui, &epoch, first, None));
                let stale = test_request(
                    ui,
                    &env.runtime,
                    epoch,
                    first,
                    Destination::Main,
                    &first_ran,
                );
                // The newer choice takes over the main surface.
                let second = epoch
                    .begin(LiveHistoryTiming::OnFirstReady)
                    .expect("second tune");
                assert!(install_test_pending(ui, &epoch, second, None));
                let newer = test_request(
                    ui,
                    &env.runtime,
                    epoch,
                    second,
                    Destination::Main,
                    &second_ran,
                );
                assert!(!stale.current(), "the first request was replaced");
                assert!(newer.current());

                stale.reject();
                assert!(
                    !first_ran.get(),
                    "a replaced request's failure runs no continuation"
                );

                // Control: the request the viewer is waiting on still reports.
                newer.reject();
                assert!(
                    second_ran.get(),
                    "the current request's failure runs its continuation"
                );
                fx.dispose();
            })
        });
    }

    /// Accepts connections and never answers, so a link request to it stays
    /// pending until it is cancelled.
    struct SilentPortal {
        address: String,
        stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
        worker: Option<std::thread::JoinHandle<()>>,
    }

    impl SilentPortal {
        fn new() -> Self {
            use std::sync::{Arc, atomic::AtomicBool};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap().to_string();
            let stopped = Arc::new(AtomicBool::new(false));
            let stop = Arc::clone(&stopped);
            let worker = std::thread::spawn(move || {
                let mut held = Vec::new();
                for stream in listener.incoming().flatten() {
                    if stop.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    held.push(stream);
                }
            });
            Self {
                address,
                stopped,
                worker: Some(worker),
            }
        }

        fn resolution(&self) -> (Resolution, Rc<iptv_guide::playback::PlaybackContext>) {
            use iptv_guide::playback::{PlaybackContext, StalkerLink};
            use iptv_providers::{
                model::MacAddress,
                stalker::{PortalMode, StalkerPortal, StalkerSession},
            };
            let portal = StalkerPortal::new(
                &format!("http://{}/portal.php", self.address),
                MacAddress::parse("00:1A:79:00:00:99").unwrap(),
                PortalMode::Full,
            )
            .unwrap();
            let session = StalkerSession::new(portal);
            let context = Rc::new(PlaybackContext::stalker(session.clone()));
            let link = Resolution::StalkerLink(Box::new(StalkerLink {
                session,
                cmd: "ffmpeg http://stream.example.test/held/1.ts".to_owned(),
                channel_headers: Vec::new(),
            }));
            (link, context)
        }
    }

    impl Drop for SilentPortal {
        fn drop(&mut self) {
            self.stopped
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = std::net::TcpStream::connect(&self.address);
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }

    /// Retiring a staged Sports choice cancels the stream address lookup it
    /// may still be waiting on: the machine's `CancelStreamResolution` effect
    /// reaches the runtime, for the Sports preview's purpose only.
    #[test]
    fn retiring_a_staged_choice_cancels_its_pending_stream_lookup() {
        use crate::root::live_tune::LiveTuneEpoch;
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::shared::SharedCommand;
        use iptv_runtime::model::{ResolveFailure, StreamPurpose};

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    epoch
                });
                let mut prior_session = 0;
                fx.player
                    .main()
                    .health
                    .update(|h| prior_session = h.start(true, 1_000));
                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let revision = env
                    .runtime
                    .viewing_reservation_revision(0)
                    .expect("stage reservation");
                install_test_pending_select(ui, &epoch, revision, prior_session)
                    .expect("staged choice");

                let portal = SilentPortal::new();
                let (resolution, context) = portal.resolution();
                let other = SilentPortal::new();
                let (other_resolution, other_context) = other.resolution();
                let sports = env.runtime.resolve_stream(
                    StreamPurpose::SportsPreview,
                    resolution,
                    Some(context),
                );
                // A lookup for another purpose is not this work's.
                let unrelated = env.runtime.resolve_stream(
                    StreamPurpose::External,
                    other_resolution,
                    Some(other_context),
                );

                epoch.advance();

                assert_eq!(
                    sports.await,
                    Err(ResolveFailure::Cancelled),
                    "the retired choice's lookup is cancelled"
                );
                env.runtime
                    .cancel_stream_resolution(StreamPurpose::External);
                assert_eq!(
                    unrelated.await,
                    Err(ResolveFailure::Cancelled),
                    "control: only this cancel ended the other purpose's lookup"
                );
                fx.dispose();
            })
        });
    }

    /// Lets the other tasks on the executor run once, whatever the executor.
    async fn yield_once() {
        let mut yielded = false;
        std::future::poll_fn(|cx| {
            if yielded {
                std::task::Poll::Ready(())
            } else {
                yielded = true;
                cx.waker().wake_by_ref();
                std::task::Poll::Pending
            }
        })
        .await;
    }

    /// A tile's PIN prompt waits behind the main request (the window has one
    /// PIN gate). When that request ends, the machine's wake effect drains
    /// the queue: nothing else wakes it, because the gate was never open.
    #[test]
    fn ending_the_main_request_wakes_a_tile_prompt_waiting_behind_it() {
        use crate::root::live_tune::LiveTuneEpoch;
        use crate::stores::fakes::playback_controllers_tests::{
            FixtureStores,
            seeded::{SeedOptions, run_seeded_async},
        };
        use crate::stores::shared::SharedCommand;

        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    epoch
                });
                let ran = Rc::new(Cell::new(false));
                // The tile's work is issued first: a new main choice would
                // replace it. The main request is then held beside it.
                let tile = epoch
                    .auxiliary(TuneKind::Select(LiveHistoryTiming::OnStart))
                    .expect("tile tune");
                let main = TuneRequest {
                    id: TuneId {
                        owner: ui,
                        surface: Some(0),
                        origin: std::num::NonZeroU64::new(9_000).unwrap(),
                    },
                    kind: TuneKind::Select(LiveHistoryTiming::OnFirstReady),
                };
                assert!(install_test_pending(ui, &epoch, main, None));
                let request =
                    test_request(ui, &env.runtime, epoch, tile, Destination::NewTile, &ran);
                assert!(request.current(), "the tile's work is the original");
                let queued = || {
                    Pending::of(ui)
                        .and_then(|pending| pending.deferred_prompts.try_with(|queue| queue.len()))
                        .expect("deferred queue")
                };
                Pending::of(ui)
                    .expect("pending")
                    .deferred_prompts
                    .try_with(|queue| {
                        queue.push(DeferredTilePrompt {
                            request: Rc::clone(&request),
                            required: Target::live(env.source_id.0, "generated"),
                            waits: Waits::default(),
                        });
                    });
                assert_eq!(queued(), 1);

                // The main request ends: its work is forgotten.
                epoch.send(Event::Forget {
                    ticket: main.id.origin.get(),
                    surface: main.id.surface,
                });

                // The drain runs as a task: yield until it has, a bounded
                // number of times on the single-threaded executor.
                for _ in 0..50 {
                    if queued() == 0 {
                        break;
                    }
                    yield_once().await;
                }
                assert_eq!(queued(), 0, "the waiting tile prompt was woken and drained");
                fx.dispose();
            })
        });
    }
}
