//! A Sports choice owns the event and airing across every playback wait.

use std::{cell::Cell, rc::Rc, time::Duration};

use iptv_core::{parental::Target, playback::PlaySource};
use iptv_guide::playback::{Archive, Resolution, ResolutionAuthority};
use iptv_presentation::playback::{LiveHistoryTiming, Reopen};
use iptv_runtime::{
    Runtime,
    inspection::InspectionControl,
    model::{LiveViewingCapacity, SourceId, StreamPurpose},
    parental::{SportsViewingKind, VerifiedGrant, ViewingAdmission},
    sports::{SportsAdmission, SportsOption},
};
use nsh_core::prelude::{
    Owner, Stored, batch, effect, provide_context, set_timeout, stored, untracked, use_context,
};

use crate::{
    Playback,
    playback::player::{self, PreparedSports},
    root::live_tune::{
        LiveTuneEpoch, Stage, StageRelease, TuneId, TuneKind, TuneRequest, live_target,
    },
    stores::window::WindowSet,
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
    prepared: Option<Prepared>,
}

impl Pending {
    fn of(ui: Owner) -> Option<Self> {
        ui.run(use_context::<Self>)
    }

    fn on(ui: Owner, surface: usize) -> Option<Stored<Option<PendingWork>>> {
        Self::of(ui)?.slots.get(surface).copied()
    }
}

struct PendingWork {
    tune: TuneRequest,
    control: InspectionControl,
    stage: Option<Stage>,
}

impl PendingWork {
    fn install_stage(&mut self, epoch: LiveTuneEpoch, stage: Stage) {
        if stage.surface == 0 {
            // The reservation now owns restoration of this session.
            epoch.stage_owns_resume();
        }
        self.stage = Some(stage);
    }
}

impl Drop for PendingWork {
    fn drop(&mut self) {
        self.control.cancel.cancel();
    }
}

pub(super) fn provide(ui: Owner) {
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
    Pending::on(ui, 0).is_some_and(|pending| {
        pending.try_with(|work| {
            work.as_ref()
                .is_some_and(|item| epoch.is_original(item.tune.id))
        }) == Some(true)
    })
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
        ui.run(|| {
            prompt(
                deferred.request,
                deferred.required,
                deferred.waits,
                deferred.prepared,
            )
        });
    }
}

/// Back and hub closure can both run for a single dismissal. After
/// abandoning the choice, leave recovery of its previous stream alone.
pub(crate) fn cancel(ui: Owner) {
    retire(ui, |tune| matches!(tune.kind, TuneKind::Select(_)), true);
}

/// An in-flight reopen may belong to the very choice being abandoned.
/// Once that choice owns the player, the caller restores its predecessor.
pub(super) fn abandon(ui: Owner, id: TuneId, restore: bool) -> bool {
    retire(ui, |tune| tune.id == id, restore).is_some()
}

/// A replacement takes over any parked resume. Only the last refusal
/// should restore it, even when Sports hands off to a normal channel.
pub(super) fn supersede(ui: Owner) {
    retire(ui, |_| true, false);
}

fn retire(ui: Owner, matches: impl FnOnce(TuneRequest) -> bool, restore: bool) -> Option<()> {
    if !ui.is_live() {
        return None;
    }
    let epoch = LiveTuneEpoch::of(ui)?;
    let work = Pending::on(ui, 0)?
        .try_with(|slot| slot.take_if(|work| matches(work.tune) && epoch.is_original(work.tune.id)))
        .flatten()?;
    let owner = crate::wiring::runtime_owner::runtime();
    owner.cancel_stream_resolution(StreamPurpose::SportsPreview);
    if let Some(stage) = work.stage {
        epoch.release_stage(&owner, stage, StageRelease::Park);
    } else if work.tune.id.is_main()
        && work.tune.kind == TuneKind::Reopen(Reopen::Reauthorize)
        && let Some(session) = player::main_session(ui)
    {
        // A new choice interrupted the host's only resume before reservation.
        // A failed authorization goes through Request::reject and stays final.
        epoch.park_resume(session);
    }
    epoch.retire(work.tune.id);
    if restore && work.tune.id.is_main() {
        epoch.resume_deferred();
    }
    wake_deferred_tile_prompts(ui);
    Some(())
}

fn with_main_request(ui: Owner, f: impl FnOnce(LiveTuneEpoch, &PendingWork) -> bool) -> bool {
    if !ui.is_live() {
        return false;
    }
    let Some(epoch) = LiveTuneEpoch::of(ui) else {
        return false;
    };
    Pending::on(ui, 0).is_some_and(|pending| {
        pending.try_with(|work| {
            work.as_ref()
                .filter(|item| item.tune.id.is_main() && epoch.is_original(item.tune.id))
                .is_some_and(|item| f(epoch, item))
        }) == Some(true)
    })
}

pub(crate) fn staged_on_main(ui: Owner) -> bool {
    with_main_request(ui, |epoch, work| {
        epoch.has_deferred_reauthorization() || work.stage.is_some()
    })
}

/// A replacement owns the next open. Before reservation, remember which
/// transport to restore if the viewer cancels or admission fails. Once
/// reserved, the stage already owns that responsibility.
pub(crate) fn defer_main_reauthorization(ui: Owner, session: u64) -> bool {
    with_main_request(ui, |epoch, work| {
        if work.stage.is_none() {
            epoch.park_resume(session);
        }
        true
    })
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

pub(crate) fn now() -> i64 {
    let schedule = crate::wiring::runtime_owner::schedule();
    if !schedule.follows_wall_clock() {
        iptv_core::guide::unix_of(&*schedule, crate::kit::clock::now_minute_in(&*schedule))
    } else {
        crate::kit::clock::wall_unix()
    }
}

struct Request {
    ui: Owner,
    owner: Rc<Runtime>,
    epoch: LiveTuneEpoch,
    tune: TuneRequest,
    pending: Stored<Option<PendingWork>>,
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

    fn staged(&self, stage: Stage) {
        self.pending.try_with(|pending| {
            if let Some(work) = pending.as_mut().filter(|work| work.tune.id == self.tune.id) {
                work.install_stage(self.epoch, stage);
            }
        });
    }

    fn finish(&self) -> Option<PendingWork> {
        let work = self
            .pending
            .try_with(|pending| {
                if pending
                    .as_ref()
                    .is_some_and(|item| item.tune.id == self.tune.id)
                {
                    pending.take()
                } else {
                    None
                }
            })
            .flatten();
        if work.is_some() && self.destination.slot() == 0 {
            wake_deferred_tile_prompts(self.ui);
        }
        work
    }

    // Dismissing the PIN abandons this request without saying that the
    // airing changed. A failed admission also runs the caller's fallback.
    fn cancel(&self) {
        self.rejected.take();
        self.reject();
    }

    fn reject(&self) {
        let pending = self.finish();
        if !self.current() {
            return;
        }
        self.epoch.cancel_selection(self.tune.id);
        if let Some(work) = pending {
            if let Some(stage) = work.stage {
                self.epoch
                    .release_stage(&self.owner, stage, StageRelease::RestoreNow);
            } else if work.tune.id.is_main() {
                self.epoch.resume_deferred();
            }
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
    player::sports_event_playing(ui, &choice.option).map(|playback| match playback {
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
    !with_main_request(ui, |_, _| true)
        && choice.option.confirms_live(&choice.option.event, now())
        && Destination::NewTile.surface(ui, row).is_some()
}

/// Adds a newly verified game while preserving the existing active stream.
pub(crate) fn select_multiview(ui: Owner, choice: SportsOption, rejected: impl FnOnce() + 'static) {
    if with_main_request(ui, |_, _| true) {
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
    let active = pending.with(|slot| {
        slot.as_ref()
            .map(|work| work.tune.id)
            .filter(|id| epoch.is_original(*id))
    });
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
            // reopen of the previous channel against its own admission.
            supersede(ui);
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
            tune,
            control: control.clone(),
            stage: None,
        });
    });
    Some(Rc::new(Request {
        ui,
        owner,
        epoch,
        tune,
        pending,
        choice,
        action,
        destination,
        reopen,
        control,
        rejected: Cell::new(Some(Box::new(rejected))),
    }))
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
        verify(request, None, Waits::default(), None);
    } else {
        ui.run(|| {
            let _task = set_timeout(Duration::from_millis(delay_ms), move || {
                verify(request, None, Waits::default(), None);
            });
        });
    }
}

#[derive(Default)]
struct Waits {
    pin_requested: bool,
    capacity_waited: bool,
}

fn verify(
    request: Rc<Request>,
    grant: Option<VerifiedGrant>,
    waits: Waits,
    prepared: Option<Prepared>,
) {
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
            Ok(admission) => ui.run(|| admit(request, admission, grant, waits, prepared)),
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

struct Prepared {
    playback: Playback,
    authority: ResolutionAuthority,
    source: PlaySource,
}

fn admit(
    request: Rc<Request>,
    admission: SportsAdmission,
    grant: Option<VerifiedGrant>,
    mut waits: Waits,
    prepared: Option<Prepared>,
) {
    let Some((channel, playback)) = request.selection(&admission) else {
        request.reject();
        return;
    };
    let ui = request.ui;
    let owner = &request.owner;
    if !local_allowed(ui, owner, channel) {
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
        && player::can_reuse_sports(ui, channel, playback, &authority, option)
    {
        let already_previewed = player::sports_event_playing(ui, option) == Some(playback);
        if !request.epoch.reuse_selection(request.tune.id, || {
            player::mark_sports_event(ui, request.choice.clone(), playback, already_previewed);
            request.finish();
        }) {
            request.reject();
            return;
        }
        if already_previewed {
            fullscreen(ui);
        }
        return;
    }

    if playback == Playback::Live {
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
                    verify(request, grant, waits, prepared);
                });
                return;
            }
            LiveViewingCapacity::Closing | LiveViewingCapacity::Full => {
                request.reject();
                return;
            }
        }
    }

    if grant.is_none() && !owner.parental_allowed(&target) {
        if waits.pin_requested {
            request.reject();
        } else {
            prompt(request, target, waits, prepared);
        }
        return;
    }

    let source_input = match prepared {
        Some(prepared)
            if prepared.authority == authority && same_opening(prepared.playback, playback) =>
        {
            prepared.source
        }
        Some(_) => {
            request.reject();
            return;
        }
        None => match player::guide_stream_resolution(&*schedule, channel, playback) {
            Some(Resolution::Play(source)) => source,
            Some(resolution @ Resolution::StalkerLink(_)) => {
                let lookup = owner.resolve_stream(
                    request.destination.purpose(),
                    resolution,
                    Runtime::playback_context(&*schedule, channel),
                );
                crate::wiring::tasks::spawn_in_app(async move {
                    match lookup.await {
                        Ok(source) => verify(
                            request,
                            grant,
                            waits,
                            Some(Prepared {
                                playback,
                                authority,
                                source,
                            }),
                        ),
                        Err(_) => request.reject(),
                    }
                });
                return;
            }
            Some(Resolution::Unavailable(_)) | None => {
                request.reject();
                return;
            }
        },
    };

    let Some(prior_session) = player::surface_session(ui, request.destination.slot()) else {
        request.reject();
        return;
    };
    let kind = if playback == Playback::Live {
        SportsViewingKind::Live
    } else {
        SportsViewingKind::Archive
    };
    match owner.reserve_sports_viewing(
        surface,
        source,
        &option.channel.channel,
        kind,
        grant.as_ref(),
    ) {
        ViewingAdmission::Admitted => {
            let Some(revision) = owner.viewing_reservation_revision(surface) else {
                request.reject();
                return;
            };
            let stage = Stage {
                surface,
                revision,
                prior_session,
            };
            request.staged(stage);
            prepare(
                request,
                admission,
                stage,
                grant,
                Prepared {
                    playback,
                    authority,
                    source: source_input,
                },
            );
        }
        ViewingAdmission::ParentalRequired(required) if !waits.pin_requested => {
            prompt(
                request,
                required,
                waits,
                Some(Prepared {
                    playback,
                    authority,
                    source: source_input,
                }),
            );
        }
        ViewingAdmission::CapacityFull | ViewingAdmission::ParentalRequired(_) => {
            request.reject();
        }
    }
}

fn prompt(request: Rc<Request>, required: Target, mut waits: Waits, prepared: Option<Prepared>) {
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
                    prepared,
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
            verify(request, grant, waits, prepared);
        },
        move || {
            if let Some(guard) = &cancel_guard {
                guard.release();
            }
            cancelled.cancel();
        },
    );
}

fn local_allowed(ui: Owner, owner: &Runtime, channel: usize) -> bool {
    !untracked(|| crate::root::cast::is_busy(ui))
        && owner.cast_target().is_none()
        && !crate::root::cast::refuse_local_playback(ui)
        && player::allow_guide_channel(channel)
}

pub(super) fn fullscreen(ui: Owner) {
    crate::root::chrome::apply(
        ui,
        crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
    );
    crate::root::panels::show_playing(ui);
}

/// The existing player remains the visible session while the candidate relay
/// opens. The owner/airing and descriptor must still match before native dispatch.
fn prepare(
    request: Rc<Request>,
    admission: SportsAdmission,
    stage: Stage,
    grant: Option<VerifiedGrant>,
    prepared: Prepared,
) {
    let owner = &request.owner;
    let option = admission.option();
    let source_id = SourceId(option.channel.source);
    let channel_key = option.channel.channel.clone();
    let mut input = prepared.source;
    owner.apply_user_agent(&mut input.headers);
    input.allow_https_downgrade = owner.allows_https_downgrade();

    let live = prepared.playback == Playback::Live;
    let continuation = async move {
        let owner = &request.owner;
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
            request
                .epoch
                .release_stage(&request.owner, stage, StageRelease::RestoreNow);
            return;
        }
        let Ok(source) = source else {
            request.reject();
            return;
        };
        let admission = request.revalidate().await;
        if !request.current() {
            request.finish();
            request
                .epoch
                .release_stage(&request.owner, stage, StageRelease::RestoreNow);
            return;
        }
        let Ok(admission) = admission else {
            request.reject();
            return;
        };
        // The new admission proves the original event, source and exact airing.
        // Its row can move while the relay prepares the selected stream.
        let Some((channel, current)) = request.selection(&admission) else {
            request.reject();
            return;
        };
        let ui = request.ui;
        let ready = {
            let owner = &request.owner;
            stage.active(owner)
                && local_allowed(ui, owner, channel)
                && player::surface_session(ui, request.destination.slot())
                    == Some(stage.prior_session)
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
        if !request.owner.parental_allowed(&target)
            && grant.is_none_or(|grant| {
                grant.target() != &target || request.owner.parental_grant(grant).is_err()
            })
        {
            request.reject();
            return;
        }
        let prepared = PreparedSports {
            choice: request.choice.clone(),
            source,
            input,
            authority: prepared.authority,
        };
        let committed = ui.run(|| {
            batch(|| {
                if request.destination == Destination::NewTile
                    && !crate::playback::multiview::commit_sports_tile(ui, channel, stage.surface)
                {
                    return false;
                }
                if stage.surface == 0 {
                    let old = crate::root::player::playing_untracked(ui)
                        .and_then(|row| live_target(ui, row));
                    if let Some(old) = old.as_ref().filter(|old| *old != &target) {
                        request.owner.parental_content_left(old);
                    }
                    if live && !request.owner.parental_is_blocked(&target) {
                        request.owner.parental_unblocked_channel_played();
                    }
                }
                request.finish();
                #[cfg(feature = "test-support")]
                crate::test_support::playback::record_tune_request(stage.surface);
                if stage.surface == 0 {
                    player::start_sports_admitted(ui, channel, current, prepared, request.tune);
                    crate::root::sports_watch::admitted(
                        ui,
                        &request.choice.option,
                        request.tune.id,
                    );
                } else {
                    player::start_sports_tile(ui, stage.surface, channel, prepared);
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

#[cfg(test)]
pub(super) fn install_test_pending_select(
    ui: Owner,
    epoch: &LiveTuneEpoch,
    revision: u64,
    prior_session: u64,
) -> Option<TuneId> {
    let tune = epoch.begin(LiveHistoryTiming::OnFirstReady)?;
    let slot = Pending::on(ui, 0)?;
    slot.try_with(|pending| {
        *pending = Some(PendingWork {
            tune,
            control: InspectionControl::default(),
            stage: Some(Stage {
                surface: 0,
                revision,
                prior_session,
            }),
        });
    });
    Some(tune.id)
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
    let Some(slot) = Pending::on(ui, 0) else {
        return false;
    };
    slot.try_with(|pending| {
        *pending = Some(PendingWork {
            tune,
            control: InspectionControl::default(),
            stage: Some(Stage {
                surface: 0,
                revision,
                prior_session,
            }),
        });
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn local_allowed_blocks_runtime_receiver_with_ui_flags_clear() {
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
                    !local_allowed(ui, &env.runtime, 0),
                    "sports local_allowed must block when runtime cast_target is present even with both UI flags clear"
                );

                // Clear runtime receiver; with both UI flags clear, local_allowed succeeds.
                env.runtime
                    .replace_native_cast()
                    .await
                    .expect("clear runtime cast target");
                assert!(env.runtime.cast_target().is_none());
                assert!(local_allowed(ui, &env.runtime, 0));

                fx.dispose();
            })
        });
    }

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
                let pending_slot = Pending::on(ui, 0).expect("main pending slot");
                pending_slot.try_with(|slot| {
                    *slot = Some(PendingWork {
                        tune: tune_1,
                        control: InspectionControl::default(),
                        stage: None,
                    });
                });
                assert!(defer_main_reauthorization(ui, prior_session));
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
                    prior_session,
                };
                pending_slot.try_with(|slot| {
                    if let Some(work) = slot.as_mut() {
                        work.install_stage(epoch, stage_1);
                    }
                });
                assert!(!epoch.has_deferred_reauthorization());
                assert!(staged_on_main(ui));
                assert!(stage_1.active(&env.runtime));

                // 2. Retiring with restore=false releases the runtime viewing reservation and
                // parks prior_session in deferred_reauthorization (without restoring yet).
                assert!(retire(ui, |_| true, false).is_some());
                assert!(!stage_1.active(&env.runtime));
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
                    prior_session,
                };
                pending_slot.try_with(|slot| {
                    *slot = Some(PendingWork {
                        tune: tune_2,
                        control: InspectionControl::default(),
                        stage: Some(stage_2),
                    });
                });
                assert!(retire(ui, |_| true, true).is_some());
                assert!(!stage_2.active(&env.runtime));
                assert!(!epoch.has_deferred_reauthorization());

                // 4. Retiring an unstaged Reopen::Reauthorize parks main_session.
                let tune_3 = TuneRequest {
                    id: epoch
                        .begin(iptv_presentation::playback::LiveHistoryTiming::OnFirstReady)
                        .expect("main tune 3")
                        .id,
                    kind: TuneKind::Reopen(Reopen::Reauthorize),
                };
                pending_slot.try_with(|slot| {
                    *slot = Some(PendingWork {
                        tune: tune_3,
                        control: InspectionControl::default(),
                        stage: None,
                    });
                });
                assert!(retire(ui, |_| true, false).is_some());
                assert!(epoch.has_deferred_reauthorization());

                // 5. Direct `release_stage(..., StageRelease::RestoreNow)` releases the
                // reservation immediately without parking it into `deferred_reauthorization`.
                epoch.stage_owns_resume();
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
                    prior_session,
                };
                assert!(stage_4.active(&env.runtime));
                epoch.release_stage(&env.runtime, stage_4, StageRelease::RestoreNow);
                assert!(!stage_4.active(&env.runtime));
                assert!(!epoch.has_deferred_reauthorization());

                let restored = player::main_session(ui).expect("reauthorized");
                assert_ne!(restored, prior_session);
                assert_eq!(crate::root::player::playing_untracked(ui), Some(0));

                // 6. Stale/already-released revision on surface 0 must not park a resume.
                epoch.release_stage(&env.runtime, stage_4, StageRelease::RestoreNow);
                assert_eq!(player::main_session(ui), Some(restored));
                epoch.release_stage(&env.runtime, stage_4, StageRelease::Park);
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
                    prior_session,
                };
                assert!(tile_stage.active(&env.runtime));
                epoch.release_stage(&env.runtime, tile_stage, StageRelease::Park);
                assert!(!tile_stage.active(&env.runtime));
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
                    prior_session,
                };
                install_test_pending_select(ui, &epoch, revision, prior_session)
                    .expect("staged choice");
                epoch.park_resume(prior_session);
                assert!(staged_on_main(ui));
                assert!(stage.active(&env.runtime));
                assert!(epoch.has_parked_resume(), "a game is parked to resume");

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
                    !stage.active(&env.runtime),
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
}
