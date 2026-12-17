//! Feature store for the recordings library, active recording indicators,
//! and Record now / Stop / Delete workflows.

use std::time::Duration;
use std::{cell::Cell, future::poll_fn, pin::pin, rc::Rc, task::Poll};

use iptv_core::guide::Program;
use iptv_core::on_demand::Progress;
use iptv_core::playback::PlaySource;
use iptv_core::recording::{
    AiringTarget, CaptureSelection, Job, JobId, Request, RetiredSchedule, Status,
};
use iptv_import::CancelToken;
use iptv_library::SourceId;
use iptv_nav::Action;
use iptv_presentation::capabilities::{RecordNow, RecordingsLibrary};
use iptv_presentation::menu::{MenuItem, Origin};
use iptv_presentation::recording::{PendingChange, Screen, request_refusal_message};
use nsh_core::prelude::*;

use crate::stores::ports::{BoxFuture, NoticePort, StoreNotice, TaskPort};

pub(crate) use iptv_presentation::recording::RecordingAction;

/// The least Record now asks for. The program on now can end within seconds
/// (a channel without guide data shows hour slots, so at hh:59:59 its slot
/// ends at the next hour), and the recorder takes up a due job only on its
/// next pass, about a second later: a shorter window ended Missed with
/// nothing captured (#488).
const RECORD_NOW_MIN_SECS: i64 = 60;
/// What Record now captures when the program on now has ended or ends
/// within [`RECORD_NOW_MIN_SECS`].
const RECORD_NOW_FALLBACK_SECS: i64 = 3600;

/// Record now captures from `now` to the program's end, or for the fallback
/// hour when that end is less than a minute away.
fn record_now_window(request: &mut Request, now: i64) {
    request.start = now;
    if request.end < now + RECORD_NOW_MIN_SECS {
        request.end = now + RECORD_NOW_FALLBACK_SECS;
    }
}

/// The active job must belong to the selected occurrence. A scheduled job
/// matches its exact window. A started one matches when it began during the
/// occurrence and runs at least to its end: Record now in a program's last
/// minute records the fallback hour ([`record_now_window`]), and the menu must
/// still offer to stop it.
fn occurrence_job(request: &Request, jobs: Vec<Job>) -> Option<Job> {
    jobs.into_iter()
        .filter(|job| {
            job.source_current
                && job.status.active()
                && job.request.source == request.source
                && job.request.channel == request.channel
                && match job.status {
                    Status::Scheduled => {
                        job.request.start == request.start && job.request.end == request.end
                    }
                    _ => {
                        (request.start..request.end).contains(&job.request.start)
                            && job.request.end >= request.end
                    }
                }
        })
        .max_by_key(|job| job.status == Status::Recording)
}

pub(crate) type RecordingStart = Box<dyn FnOnce() -> Result<PlaySource, ()>>;

/// Narrow runtime and host port for [`RecordingsStore`].
pub(crate) trait RecordingsPort {
    fn has_workers(&self) -> bool;
    fn is_android(&self) -> bool;
    fn is_ipad(&self) -> bool;
    fn performance_probe_enabled(&self) -> bool;
    fn record_now_capability(&self) -> RecordNow;
    fn recordings_library_policy(&self) -> RecordingsLibrary;
    fn start_recordings(&self);
    fn sync_recording_contexts(&self);
    fn recording_snapshot(&self) -> Vec<Job>;
    fn recording_jobs(&self) -> BoxFuture<Result<Vec<Job>, ()>>;
    fn recording_progress_points(&self) -> BoxFuture<Vec<(JobId, Progress)>>;
    fn recording_progress(&self, id: JobId) -> BoxFuture<Progress>;
    fn retired_recording_schedules(&self) -> BoxFuture<Vec<RetiredSchedule>>;
    fn announce_retired_recordings(&self) -> BoxFuture<bool>;
    fn dismiss_retired_recording_schedules(&self) -> BoxFuture<Result<(), ()>>;
    fn schedule_recording(
        &self,
        request: Request,
        selection: CaptureSelection,
    ) -> BoxFuture<Result<(), Option<&'static str>>>;
    fn prepare_recording(&self, id: JobId) -> BoxFuture<Result<RecordingStart, ()>>;
    fn delete_recording(&self, id: JobId) -> BoxFuture<Result<(), ()>>;
    fn stop_recording(
        &self,
        id: JobId,
        intent: iptv_presentation::recording::PendingChange,
    ) -> BoxFuture<Result<(), ()>>;
    fn request_notification_permission(&self) -> BoxFuture<()>;
    fn notify_start_notice(&self);
    fn notify_reason(&self, reason: &str);
    fn channel_owner(&self, channel: usize) -> Option<(SourceId, String)>;
    fn program_window(&self, start: i32, end: i32) -> (i64, i64);
    fn origin_is_live(&self, origin: Origin, now_minute: i32) -> bool;
    fn origin_request(&self, origin: Origin) -> Option<(CaptureSelection, i64)>;
    fn origin_airing(&self, origin: Origin) -> Option<AiringTarget>;
    fn wall_unix(&self) -> i64;
    fn local_offset_minutes(&self, unix: i64) -> i32;
}

/// Cross-feature hooks needed by [`RecordingsStore`].
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct RecordingsHooks {
    pub(crate) request_parental:
        Rc<dyn Fn(iptv_core::parental::Target, Box<dyn Fn() -> bool>, Box<dyn FnOnce()>)>,
    pub(crate) playing_recorded: Rc<dyn Fn() -> Option<(JobId, String)>>,
    pub(crate) playing_live_channel: Rc<dyn Fn() -> Option<usize>>,
    pub(crate) checkpoint_before_playback: Rc<dyn Fn() -> bool>,
    pub(crate) play_recording: Rc<dyn Fn(Job, PlaySource, u64)>,
    pub(crate) stop_playback: Rc<dyn Fn()>,
    pub(crate) return_to_player: Rc<dyn Fn()>,
    pub(crate) now_minute: Rc<dyn Fn() -> i32>,
    pub(crate) close_description: Rc<dyn Fn()>,
}

/// Periodic reads must not supersede one another or an action's readback.
/// Actions may overlap, and a task can be dropped after its UI owner is gone.
struct PollPause(Rc<Cell<usize>>);

impl Drop for PollPause {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

struct RecordingsDeps {
    poll_pauses: Rc<Cell<usize>>,
    port: Rc<dyn RecordingsPort>,
    tasks: Rc<dyn TaskPort>,
    notices: Rc<dyn NoticePort>,
    hooks: RecordingsHooks,
}

/// Store for the recordings library screen and Record now actions.
#[derive(Clone, Copy)]
pub(crate) struct RecordingsStore {
    owner: Owner,
    screen: Signal<Screen>,
    open: Memo<bool>,
    deps: Stored<RecordingsDeps>,
    play_cancel: Stored<Option<CancelToken>>,
    /// Whether the window's construction ran [`Self::bind`].
    #[cfg(test)]
    bound: Stored<bool>,
}

impl RecordingsStore {
    pub(crate) fn new(
        port: impl RecordingsPort + 'static,
        tasks: impl TaskPort + 'static,
        notices: impl NoticePort + 'static,
        hooks: RecordingsHooks,
    ) -> Self {
        let screen = signal(Screen::default());
        let open = computed(move || screen.with(|s| s.open));
        Self {
            owner: Owner::current(),
            screen,
            open,
            play_cancel: stored(None),
            #[cfg(test)]
            bound: stored(false),
            deps: stored(RecordingsDeps {
                poll_pauses: Rc::default(),
                port: Rc::new(port),
                tasks: Rc::new(tasks),
                notices: Rc::new(notices),
                hooks,
            }),
        }
    }

    fn port(&self) -> Rc<dyn RecordingsPort> {
        self.deps.with(|d| Rc::clone(&d.port))
    }

    fn tasks(&self) -> Rc<dyn TaskPort> {
        self.deps.with(|d| Rc::clone(&d.tasks))
    }

    fn notices(&self) -> Rc<dyn NoticePort> {
        self.deps.with(|d| Rc::clone(&d.notices))
    }

    fn hooks(&self) -> RecordingsHooks {
        self.deps.with(|d| d.hooks.clone())
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.get()
    }

    pub(crate) fn library_offered(&self) -> bool {
        let port = self.port();
        port.has_workers()
            && port
                .recordings_library_policy()
                .shown(self.screen.with(|s| !s.jobs.is_empty()))
    }

    pub(crate) fn open(&self) {
        if !untracked(|| self.library_offered()) {
            return;
        }
        self.screen.update(Screen::open);
        self.reload(None);
    }

    pub(crate) fn close(&self) {
        self.cancel_play();
        self.screen.update(Screen::close);
    }

    pub(crate) fn back(&self) -> bool {
        self.cancel_play();
        self.screen.update(Screen::back);
        true
    }

    fn cancel_play(&self) {
        if let Some(cancel) = self.play_cancel.with(Option::take) {
            cancel.cancel();
            self.screen.update(|s| s.pending_play = None);
        }
    }

    fn pause_polling(&self) -> PollPause {
        let pauses = self.deps.with(|d| Rc::clone(&d.poll_pauses));
        pauses.set(pauses.get() + 1);
        PollPause(pauses)
    }

    fn reload(&self, pause: Option<PollPause>) {
        if !self.owner.is_live() {
            return;
        }
        let mut generation = 0;
        self.screen.update(|s| generation = s.begin_reload());
        let store = *self;
        let port = self.port();
        self.tasks().spawn(Box::pin(async move {
            let _pause = pause;
            let result = port.recording_jobs().await;
            let points = port.recording_progress_points().await;
            let retired = port.retired_recording_schedules().await;
            if !store.owner.is_live() {
                return;
            }
            store.screen.update(|s| {
                s.finish_reload(
                    generation,
                    result.map_err(|()| "Recordings could not be loaded"),
                    points,
                    retired,
                );
            });
        }));
    }

    async fn read_action_jobs(&self) -> Option<(u64, Vec<Job>)> {
        if !self.owner.is_live() {
            return None;
        }
        let mut generation = 0;
        self.screen.update(|s| generation = s.begin_reload());
        self.port()
            .recording_jobs()
            .await
            .ok()
            .map(|jobs| (generation, jobs))
    }

    fn announce_retired_once(&self) {
        let port = self.port();
        let notices = self.notices();
        self.tasks().spawn(Box::pin(async move {
            if port.announce_retired_recordings().await {
                notices.notify(StoreNotice::ScheduledRecordingRemoved);
            }
        }));
    }

    pub(crate) fn on_startup_recovered(&self) {
        self.port().start_recordings();
        self.announce_retired_once();
    }

    pub(crate) fn bind(&self) {
        #[cfg(test)]
        self.bound.with(|bound| *bound = true);
        let port = self.port();
        port.start_recordings();
        self.announce_retired_once();
        let store = *self;
        effect(move || {
            if store.open.get() {
                return;
            }
            untracked(|| {
                if store.screen.with(|s| s.retired.is_empty()) {
                    return;
                }
                store.screen.update(Screen::dismiss_retired);
                let port = store.port();
                store.tasks().spawn(Box::pin(async move {
                    if port.dismiss_retired_recording_schedules().await.is_err() {
                        log::warn!("iptv recordings: keeping the retired schedule list");
                    }
                }));
            });
        });
        if port.performance_probe_enabled() {
            return;
        }
        self.tasks().spawn(Box::pin(async move {
            loop {
                timer(Duration::from_secs(1)).await;
                if !store.owner.is_live() {
                    return;
                }
                port.sync_recording_contexts();
                if store.deps.with(|d| d.poll_pauses.get() == 0) {
                    store.reload(Some(store.pause_polling()));
                }
            }
        }));
    }

    pub(crate) fn available(&self, channel: usize) -> bool {
        let port = self.port();
        port.has_workers() && port.channel_owner(channel).is_some()
    }

    pub(crate) fn badge(&self, channel: usize, program: Program) -> &'static str {
        if self.screen.with(|s| s.jobs.is_empty()) {
            return "";
        }
        let port = self.port();
        let Some((source, key)) = port.channel_owner(channel) else {
            return "";
        };
        let (start, end) = port.program_window(program.start, program.end);
        let recording = self.screen.with(|s| {
            s.jobs.iter().any(|j| {
                j.status == Status::Recording
                    && j.bytes > 0
                    && j.source_current
                    && j.request.source == source.0
                    && j.request.channel == key
                    && j.request.start < end
                    && j.request.end > start
            })
        });
        if recording { "● " } else { "" }
    }

    pub(crate) fn details_can_record(&self, origin: Origin, now_minute: i32) -> bool {
        self.port().record_now_capability() == RecordNow::Direct
            && self.available(origin.channel)
            && self.port().origin_is_live(origin, now_minute)
    }

    pub(crate) fn record_details(&self, origin: Origin) {
        let now = (self.hooks().now_minute)();
        if !self.details_can_record(origin, now) {
            return;
        }
        (self.hooks().close_description)();
        self.start_origin(origin, true);
    }

    fn playing_channel(&self) -> Option<(i64, String)> {
        let channel = (self.hooks().playing_live_channel)()?;
        self.port()
            .channel_owner(channel)
            .map(|(source, key)| (source.0, key))
    }

    /// Whether the current channel is recording and its Record control is busy.
    pub(crate) fn recording_control(&self) -> (bool, bool) {
        let Some((source, channel)) = self.playing_channel() else {
            return (false, self.screen.with(|s| s.starting.is_some()));
        };
        let now = self.port().wall_unix();
        self.screen.with(|s| {
            let starting = s.starting.as_ref();
            let job = s.active_on(source, &channel, now);
            let active = job.is_some()
                || starting.is_some_and(|r| r.source == source && r.channel == channel);
            let busy = starting.is_some() || job.is_some_and(|job| s.row_busy(job.id));
            (active, busy)
        })
    }

    pub(crate) fn current(&self, target: Option<iptv_core::recording::AiringTarget>) {
        if let Some(target) = target {
            self.record_airing(target, Rc::new(|| true));
        } else if untracked(|| self.port().record_now_capability()).offered() {
            self.open();
        }
    }

    /// An exact airing stays attached to the request even when Record now
    /// adjusts the capture window or parental approval delays submission.
    pub(crate) fn record_airing(
        &self,
        target: iptv_core::recording::AiringTarget,
        current: Rc<dyn Fn() -> bool>,
    ) {
        let port = self.port();
        if !port.has_workers()
            || !untracked(|| port.record_now_capability()).offered()
            || !current()
        {
            return;
        }
        if !(target.original.start..target.original.end).contains(&port.wall_unix()) {
            self.notices()
                .notify(StoreNotice::OnlyProgramOnNowCanRecord);
            return;
        }
        self.start_request(CaptureSelection::Airing(target), current);
    }

    pub(crate) fn toggle_current(&self) {
        if !untracked(|| self.port().record_now_capability()).offered()
            || untracked(|| self.recording_control().1)
        {
            return;
        }
        let Some((source, channel)) = self.playing_channel() else {
            return;
        };
        let now = self.port().wall_unix();
        let job = self
            .screen
            .with_untracked(|s| s.active_on(source, &channel, now).cloned());
        if let Some(job) = job {
            self.execute(job, false, RecordingAction::Stop);
        } else {
            self.record_now();
        }
    }

    fn record_now(&self) {
        let Some(channel) = untracked(|| (self.hooks().playing_live_channel)()) else {
            return;
        };
        let origin = Origin {
            channel,
            program_start: (self.hooks().now_minute)(),
        };
        let Some((selection, _)) = self.port().origin_request(origin) else {
            self.notices().notify(StoreNotice::ChooseAvailableChannel);
            return;
        };
        self.start_request(selection, Rc::new(|| true));
    }

    pub(crate) fn record_origin(&self, origin: Origin) {
        self.start_origin(origin, true);
    }

    fn start_origin(&self, origin: Origin, remembered: bool) {
        let port = self.port();
        if self.screen.with_untracked(|s| s.starting.is_some())
            || !untracked(|| port.record_now_capability()).offered()
        {
            return;
        }
        let context = remembered
            .then(|| {
                self.screen.with_untracked(|s| {
                    s.context
                        .as_ref()
                        .filter(|(saved, _)| *saved == origin)
                        .map(|(_, request)| request.clone())
                })
            })
            .flatten();
        let Some(airing) = context.or_else(|| port.origin_airing(origin)) else {
            self.notices().notify(StoreNotice::ChooseAvailableChannel);
            return;
        };
        self.record_airing(airing, Rc::new(|| true));
    }

    fn start_request(&self, selection: CaptureSelection, current: Rc<dyn Fn() -> bool>) {
        let mut request = selection.original().clone();
        let port = self.port();
        if self.screen.with_untracked(|s| s.starting.is_some()) {
            return;
        }
        let now = port.wall_unix();
        if port.recording_snapshot().iter().any(|job| {
            job.source_current
                && job.status.active()
                && job.request.source == request.source
                && job.request.channel == request.channel
                && job.request.start <= now
                && job.request.end > now
        }) {
            self.notices().notify(StoreNotice::RecordingStarted);
            return;
        }
        record_now_window(&mut request, now);
        let target = iptv_core::parental::Target::recording(&request);
        let store = *self;
        let still_current = Rc::clone(&current);
        (self.hooks().request_parental)(
            target,
            Box::new(move || store.owner.is_live() && still_current()),
            Box::new(move || {
                if store.owner.is_live() && current() {
                    store.start(request, selection);
                }
            }),
        );
    }

    fn channel_action(&self, origin: Origin) -> Option<(MenuItem, Option<Job>)> {
        if !self.available(origin.channel) {
            return None;
        }
        let port = self.port();
        let (selection, program_start) = port.origin_request(origin)?;
        let mut request = selection.original().clone();
        request.start = program_start;
        if let Some(job) = occurrence_job(&request, port.recording_snapshot()) {
            let item = if job.status == Status::Recording {
                MenuItem::StopRecording
            } else {
                MenuItem::CancelRecording
            };
            return Some((item, Some(job)));
        }
        let now = (self.hooks().now_minute)();
        (port.origin_is_live(origin, now) && port.record_now_capability().offered())
            .then_some((MenuItem::RecordNow, None))
    }

    pub(crate) fn channel_menu_action(&self, origin: Origin) -> Option<MenuItem> {
        self.channel_action(origin).map(|(item, _)| item)
    }

    pub(crate) fn perform_channel_action(&self, origin: Origin, item: MenuItem) -> bool {
        let Some((current, job)) = self.channel_action(origin) else {
            return false;
        };
        if current != item {
            return false;
        }
        match (current, job) {
            (MenuItem::StopRecording, Some(job)) => {
                self.execute(job, false, RecordingAction::Stop);
            }
            (MenuItem::CancelRecording, Some(job)) => {
                self.execute(job, false, RecordingAction::Cancel);
            }
            (MenuItem::RecordNow, _) => self.start_origin(origin, false),
            _ => return false,
        }
        true
    }

    pub(crate) fn remember(&self, origin: Origin) {
        let airing = self.port().origin_airing(origin);
        self.screen.update(|s| s.remember_context(origin, airing));
    }

    fn start(&self, mut request: Request, selection: CaptureSelection) {
        if self.screen.with_untracked(|s| s.starting.is_some()) {
            return;
        }
        let port = self.port();
        let now = port.wall_unix();
        request.start = request.start.max(now);
        if let Err(refusal) = request.validate(now) {
            let message = request_refusal_message(refusal);
            port.notify_reason(message);
            self.screen.update(|s| s.show_error(message));
            return;
        }
        self.screen.update(|s| s.begin_start(request.clone()));
        let store = *self;
        let tasks = self.tasks();
        self.tasks().spawn(Box::pin(async move {
            let result = port.schedule_recording(request, selection).await;
            match &result {
                Ok(()) => {
                    port.notify_start_notice();
                    if port.is_android() {
                        tasks.spawn(port.request_notification_permission());
                    }
                }
                Err(reason) => {
                    port.notify_reason(reason.unwrap_or("Recording action failed"));
                }
            }
            if !store.owner.is_live() {
                return;
            }
            let readback = result.is_ok().then(|| store.pause_polling());
            let jobs = if readback.is_some() {
                store.read_action_jobs().await
            } else {
                None
            };
            let error = result.err().map(|reason| {
                reason
                    .filter(|r| iptv_presentation::i18n::is_cataloged(r))
                    .unwrap_or("Recording action failed")
            });
            if !store.owner.is_live() {
                return;
            }
            store.screen.update(|s| s.finish_start(jobs, error));
            store.reload(None);
        }));
    }

    pub(crate) fn select_job(&self, id: JobId) {
        self.screen.update(|s| s.select_job(id));
    }

    pub(crate) fn return_to_player(&self) {
        self.close();
        (self.hooks().return_to_player)();
    }

    pub(crate) fn activate_job(&self, id: JobId) {
        if self.screen.with_untracked(|s| s.row_busy(id)) {
            return;
        }
        let job = self
            .screen
            .with_untracked(|s| s.jobs.iter().find(|j| j.id == id).cloned());
        let Some(job) = job else { return };
        match self.actions_for(&job).first().copied() {
            Some(RecordingAction::StopPlayback) => self.return_to_player(),
            Some(action @ (RecordingAction::Play | RecordingAction::Resume)) => {
                self.screen.update(|s| s.focus_for_action(id));
                self.execute(job, false, action);
            }
            _ => self.select_job(id),
        }
    }

    pub(crate) fn row_action(&self, id: JobId, action: RecordingAction) {
        if self.screen.with_untracked(|s| s.row_busy(id)) {
            return;
        }
        let job = self
            .screen
            .with_untracked(|s| s.jobs.iter().find(|j| j.id == id).cloned());
        if let Some(job) = job
            && self.actions_for(&job).contains(&action)
        {
            self.screen.update(|s| s.focus_for_action(id));
            self.execute(job, false, action);
        }
    }

    pub(crate) fn request_delete(&self, id: JobId) {
        self.screen.update(|s| s.request_delete(id));
    }

    pub(crate) fn confirm_delete(&self, choice: iptv_presentation::recording::DeleteChoice) {
        let job = self
            .screen
            .with_untracked(|s| s.confirmed_job(choice).cloned());
        if let Some(job) = job {
            self.execute(job, true, RecordingAction::Delete);
        }
    }

    pub(crate) fn actions_for(&self, job: &Job) -> Vec<RecordingAction> {
        let playing = (self.hooks().playing_recorded)().map(|p| p.0);
        self.screen.with(|s| s.actions_for(job, playing))
    }

    pub(crate) fn perform(&self, id: JobId, action: RecordingAction) {
        let job = self
            .screen
            .with_untracked(|s| s.focused().filter(|j| s.actions && j.id == id).cloned());
        if let Some(job) = job
            && self.actions_for(&job).contains(&action)
        {
            self.execute(job, false, action);
        }
    }

    fn execute(&self, job: Job, confirm: bool, action: RecordingAction) {
        if self.screen.with_untracked(|s| s.row_busy(job.id)) {
            return;
        }
        let change = match action {
            RecordingAction::Play
            | RecordingAction::Resume
            | RecordingAction::PlayFromBeginning => {
                self.request_play(job, action);
                return;
            }
            RecordingAction::StopPlayback => {
                (self.hooks().stop_playback)();
                return;
            }
            RecordingAction::Delete if !confirm => {
                self.request_delete(job.id);
                return;
            }
            RecordingAction::Delete => PendingChange::Delete,
            RecordingAction::Stop => PendingChange::Stop,
            RecordingAction::Cancel => PendingChange::Cancel,
        };
        let id = job.id;
        let mut ticket = None;
        self.screen.update(|s| ticket = s.begin_change(id, change));
        let Some(ticket) = ticket else { return };
        let store = *self;
        let port = self.port();
        let hooks = self.hooks();
        self.tasks().spawn(Box::pin(async move {
            let result = if change == PendingChange::Delete {
                if !store.owner.is_live() {
                    return;
                }
                if untracked(|| (hooks.playing_recorded)())
                    .is_some_and(|(playing_id, _)| playing_id == id)
                {
                    (hooks.stop_playback)();
                }
                port.delete_recording(id).await
            } else {
                port.stop_recording(id, change).await
            };
            if !store.owner.is_live() {
                return;
            }
            let readback = result.is_ok().then(|| store.pause_polling());
            let jobs = if readback.is_some() {
                store.read_action_jobs().await
            } else {
                None
            };
            let error = result.err().map(|()| {
                if change == PendingChange::Delete {
                    "Recording could not be deleted"
                } else {
                    "Recording action failed; check whether its file is available"
                }
            });
            if !store.owner.is_live() {
                return;
            }
            let mut notify = false;
            store
                .screen
                .update(|s| notify = s.finish_change(ticket, jobs, error));
            if notify {
                store.notices().notify(StoreNotice::RecordingActionFailed);
            }
            store.reload(None);
        }));
    }

    fn request_play(&self, job: Job, action: RecordingAction) {
        self.cancel_play();
        let cancel = CancelToken::new();
        self.play_cancel
            .with(|pending| *pending = Some(cancel.clone()));
        let target = iptv_core::parental::Target::recording(&job.request);
        let store = *self;
        let current = cancel.clone();
        (self.hooks().request_parental)(
            target,
            Box::new(move || store.owner.is_live() && !current.is_canceled()),
            Box::new(move || {
                if store.owner.is_live() && !cancel.is_canceled() {
                    store.open_playback(job, action, cancel);
                }
            }),
        );
    }

    fn open_playback(&self, job: Job, action: RecordingAction, cancel: CancelToken) {
        if self.screen.with_untracked(|s| s.row_busy(job.id)) {
            self.cancel_play();
            return;
        }
        self.screen.update(|s| {
            s.dismiss_row_controls(job.id);
            s.pending_play = Some(job.id);
            s.error = None;
        });
        let hooks = self.hooks();
        if !(hooks.checkpoint_before_playback)() {
            self.cancel_play();
            return;
        }
        let store = *self;
        let port = self.port();
        self.tasks().spawn(Box::pin(async move {
            let id = job.id;
            let mut opening = pin!(async move {
                let progress = port.recording_progress(id).await;
                let start = port.prepare_recording(id).await?;
                let resume = if action == RecordingAction::PlayFromBeginning {
                    0
                } else {
                    progress.resume_ms()
                };
                Ok((start, resume))
            });
            let mut canceled = pin!(cancel.canceled());
            let result = poll_fn(|cx| {
                if canceled.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(None);
                }
                opening.as_mut().poll(cx).map(Some)
            })
            .await;
            let Some(result) = result.filter(|_| store.owner.is_live()) else {
                return;
            };
            store.cancel_play();
            let result = match result {
                Ok((start, resume)) => {
                    // The departing recording can still save through its own lease.
                    if !(hooks.checkpoint_before_playback)() {
                        return;
                    }
                    start().map(|source| (source, resume))
                }
                Err(()) => Err(()),
            };
            match result {
                Ok((source, resume)) => {
                    store.screen.update(Screen::close);
                    (hooks.play_recording)(job, source, resume);
                }
                Err(()) => {
                    let mut notify = false;
                    store.screen.update(|s| {
                        notify = s.action_failed(
                            "Recording action failed; check whether its file is available",
                        );
                    });
                    if notify {
                        store.notices().notify(StoreNotice::RecordingActionFailed);
                    }
                }
            }
        }));
    }

    pub(crate) fn key(&self, action: Action) {
        if action == Action::Back {
            self.back();
            return;
        }
        if self.screen.with_untracked(|s| s.delete_choice().is_some()) {
            match action {
                Action::MoveLeft | Action::MoveRight | Action::MoveUp | Action::MoveDown => {
                    self.screen.update(Screen::toggle_delete_choice);
                }
                Action::Select => {
                    if self.screen.with_untracked(|s| s.delete_selected) {
                        if let Some(choice) = self.screen.with_untracked(Screen::delete_choice) {
                            self.confirm_delete(choice);
                        }
                    } else {
                        self.back();
                    }
                }
                _ => {}
            }
            return;
        }
        if self.screen.with_untracked(|s| s.actions) {
            let length = self
                .screen
                .with_untracked(|s| s.focused().map(|j| self.actions_for(j).len()).unwrap_or(0));
            match action {
                Action::MoveUp => self.screen.update(Screen::previous_action),
                Action::MoveDown => self.screen.update(|s| s.next_action(length)),
                Action::Select => {
                    let command = self.screen.with_untracked(|s| {
                        let job = s.focused()?;
                        Some((job.id, *self.actions_for(job).get(s.action)?))
                    });
                    if let Some((id, action)) = command {
                        self.perform(id, action);
                    }
                }
                _ => {}
            }
        } else {
            match action {
                Action::MoveUp => self.screen.update(|s| s.move_focus(-1)),
                Action::MoveDown => self.screen.update(|s| s.move_focus(1)),
                Action::ShowMenu => {
                    if let Some(id) = self.screen.with_untracked(|s| s.focus) {
                        self.select_job(id);
                    }
                }
                Action::Select => {
                    if let Some(id) = self.screen.with_untracked(|s| s.focus) {
                        self.activate_job(id);
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn read_screen<R>(&self, f: impl FnOnce(&Screen) -> R) -> R {
        self.screen.with(f)
    }

    pub(crate) fn invalidate_context(&self, shifted: impl Fn(usize) -> bool) {
        self.screen.update(|s| s.invalidate_context(shifted));
    }

    pub(crate) fn playing_recorded(&self) -> Option<(JobId, String)> {
        (self.hooks().playing_recorded)()
    }

    pub(crate) fn is_ipad(&self) -> bool {
        self.port().is_ipad()
    }

    pub(crate) fn wall_unix(&self) -> i64 {
        self.port().wall_unix()
    }

    pub(crate) fn local_offset_minutes(&self, unix: i64) -> i32 {
        self.port().local_offset_minutes(unix)
    }
}

/// Test-only reads of what the window's bind steps did. They live in a
/// `#[cfg(test)]` module so the production public-function counts stay put.
#[cfg(test)]
mod bind_probe {
    use super::*;

    impl RecordingsStore {
        pub(crate) fn is_bound(&self) -> bool {
            self.bound.with(|bound| *bound)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_channel::oneshot;
    use nsh_core::element::create_root;
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::task::{Context, Poll, Waker};

    #[test]
    fn record_now_never_asks_for_a_window_the_recorder_cannot_claim() {
        let program = |end| Request {
            source: 1,
            channel: "generated-channel".into(),
            channel_name: "Generated channel".into(),
            title: "Generated program".into(),
            start: 1_800_000_000,
            end,
        };
        let now = 1_800_003_599;
        let mut request = program(1_800_003_600);
        record_now_window(&mut request, now);
        assert_eq!((request.start, request.end), (now, now + 3600));
        let mut request = program(now - 5);
        record_now_window(&mut request, now);
        assert_eq!(request.end, now + 3600);
        let mut request = program(now + 60);
        record_now_window(&mut request, now);
        assert_eq!((request.start, request.end), (now, now + 60));
    }

    #[test]
    fn channel_recording_matches_the_airing_and_owning_playlist() {
        let request = Request {
            source: 1,
            channel: "generated-channel".into(),
            channel_name: "Generated channel".into(),
            title: "Generated program".into(),
            start: 1_800_000_000,
            end: 1_800_003_600,
        };
        let job = Job {
            id: JobId(7),
            source_current: true,
            series_start: None,
            request: request.clone(),
            status: Status::Scheduled,
            bytes: 0,
            message: String::new(),
        };
        let mut next = job.clone();
        next.id = JobId(8);
        next.request.start += 3600;
        next.request.end += 3600;
        let mut other_playlist = job.clone();
        other_playlist.id = JobId(9);
        other_playlist.request.source = 2;
        assert_eq!(
            occurrence_job(&request, vec![next.clone(), other_playlist, job.clone()])
                .map(|job| job.id),
            Some(JobId(7)),
        );
        assert_eq!(occurrence_job(&request, vec![next]), None);
        let mut started = job.clone();
        started.status = Status::Recording;
        started.request.start += 1200;
        assert_eq!(
            occurrence_job(&request, vec![started.clone()]).map(|job| job.id),
            Some(JobId(7))
        );
        let mut extended = started.clone();
        extended.request.start = request.end - 30;
        extended.request.end = extended.request.start + 3600;
        assert_eq!(
            occurrence_job(&request, vec![extended.clone()]).map(|job| job.id),
            Some(JobId(7))
        );
        let following = Request {
            start: request.end,
            end: request.end + 3600,
            ..request.clone()
        };
        assert_eq!(occurrence_job(&following, vec![extended]), None);
        let mut shorter = started;
        shorter.request.end = request.end - 60;
        assert_eq!(occurrence_job(&request, vec![shorter]), None);
        let mut scheduled_longer = job;
        scheduled_longer.request.end += 60;
        assert_eq!(occurrence_job(&request, vec![scheduled_longer]), None);
    }

    #[derive(Default)]
    struct FakeState {
        played_job: Cell<Option<JobId>>,
        workers_unavailable: Cell<bool>,
        channel_unavailable: Cell<bool>,
        jobs: RefCell<Vec<Job>>,
        deleted: RefCell<Vec<JobId>>,
        notices: RefCell<Vec<StoreNotice>>,
        tasks: RefCell<Vec<BoxFuture<()>>>,
        stopped_playback: Cell<usize>,
        played: Cell<usize>,
        activated: Cell<usize>,
        playback_blocked: Cell<bool>,
        scheduled: RefCell<Vec<(Request, CaptureSelection)>>,
        parental_prompts: Cell<usize>,
        parental_reply: RefCell<Option<oneshot::Receiver<()>>>,
        delete_replies: RefCell<HashMap<JobId, oneshot::Receiver<()>>>,
        open_reply: RefCell<Option<oneshot::Receiver<()>>>,
    }

    impl FakeState {
        fn drain(&self) {
            let waker = Waker::noop();
            let mut cx = Context::from_waker(waker);
            loop {
                let Some(mut fut) = self.tasks.borrow_mut().pop() else {
                    break;
                };
                assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Ready(())));
            }
        }
    }

    struct FakePort(Rc<FakeState>);

    impl RecordingsPort for FakePort {
        fn has_workers(&self) -> bool {
            !self.0.workers_unavailable.get()
        }
        fn is_android(&self) -> bool {
            false
        }
        fn is_ipad(&self) -> bool {
            false
        }
        fn performance_probe_enabled(&self) -> bool {
            true
        }
        fn record_now_capability(&self) -> RecordNow {
            RecordNow::Direct
        }
        fn recordings_library_policy(&self) -> RecordingsLibrary {
            RecordingsLibrary::Shown
        }
        fn start_recordings(&self) {}
        fn sync_recording_contexts(&self) {}
        fn recording_snapshot(&self) -> Vec<Job> {
            self.0.jobs.borrow().clone()
        }
        fn recording_jobs(&self) -> BoxFuture<Result<Vec<Job>, ()>> {
            let jobs = self.0.jobs.borrow().clone();
            Box::pin(async move { Ok(jobs) })
        }
        fn recording_progress_points(&self) -> BoxFuture<Vec<(JobId, Progress)>> {
            Box::pin(async { Vec::new() })
        }
        fn recording_progress(&self, _id: JobId) -> BoxFuture<Progress> {
            Box::pin(async { Progress::default() })
        }
        fn retired_recording_schedules(&self) -> BoxFuture<Vec<RetiredSchedule>> {
            Box::pin(async { Vec::new() })
        }
        fn announce_retired_recordings(&self) -> BoxFuture<bool> {
            Box::pin(async { false })
        }
        fn dismiss_retired_recording_schedules(&self) -> BoxFuture<Result<(), ()>> {
            Box::pin(async { Ok(()) })
        }
        fn schedule_recording(
            &self,
            request: Request,
            selection: CaptureSelection,
        ) -> BoxFuture<Result<(), Option<&'static str>>> {
            self.0.scheduled.borrow_mut().push((request, selection));
            Box::pin(async { Ok(()) })
        }
        fn prepare_recording(&self, _id: JobId) -> BoxFuture<Result<RecordingStart, ()>> {
            let reply = self.0.open_reply.borrow_mut().take();
            let state = Rc::clone(&self.0);
            Box::pin(async move {
                reply.ok_or(())?.await.map_err(|_| ())?;
                let start: RecordingStart = Box::new(move || {
                    state.activated.set(state.activated.get() + 1);
                    Ok(PlaySource::new("http://127.0.0.1:1/generated.ts"))
                });
                Ok(start)
            })
        }
        fn delete_recording(&self, id: JobId) -> BoxFuture<Result<(), ()>> {
            self.0.deleted.borrow_mut().push(id);
            let state = Rc::clone(&self.0);
            let reply = state.delete_replies.borrow_mut().remove(&id);
            Box::pin(async move {
                if let Some(reply) = reply {
                    reply.await.map_err(|_| ())?;
                }
                state.jobs.borrow_mut().retain(|j| j.id != id);
                Ok(())
            })
        }
        fn stop_recording(&self, _id: JobId, _intent: PendingChange) -> BoxFuture<Result<(), ()>> {
            Box::pin(async { Ok(()) })
        }
        fn request_notification_permission(&self) -> BoxFuture<()> {
            Box::pin(async {})
        }
        fn notify_start_notice(&self) {}
        fn notify_reason(&self, _reason: &str) {}
        fn channel_owner(&self, _channel: usize) -> Option<(SourceId, String)> {
            (!self.0.channel_unavailable.get()).then(|| (SourceId(1), "ch-1".into()))
        }
        fn program_window(&self, start: i32, end: i32) -> (i64, i64) {
            (start as i64 * 60, end as i64 * 60)
        }
        fn origin_is_live(&self, _origin: Origin, _now_minute: i32) -> bool {
            true
        }
        fn origin_request(&self, _origin: Origin) -> Option<(CaptureSelection, i64)> {
            None
        }
        fn origin_airing(&self, _origin: Origin) -> Option<AiringTarget> {
            None
        }
        fn wall_unix(&self) -> i64 {
            1_800_000_000
        }
        fn local_offset_minutes(&self, _unix: i64) -> i32 {
            0
        }
    }

    impl TaskPort for FakePort {
        fn spawn(&self, task: BoxFuture<()>) {
            self.0.tasks.borrow_mut().push(task);
        }
    }

    impl NoticePort for FakePort {
        fn notify(&self, notice: StoreNotice) {
            self.0.notices.borrow_mut().push(notice);
        }
    }

    fn sample_recording(id: i64) -> Job {
        Job {
            id: JobId(id),
            source_current: true,
            series_start: None,
            request: Request {
                source: 1,
                channel: "generated-channel".into(),
                channel_name: "Generated channel".into(),
                title: format!("Generated recording {id}"),
                start: 1_800_000_000,
                end: 1_800_003_600,
            },
            status: Status::Completed,
            bytes: 2048,
            message: String::new(),
        }
    }

    fn fake_store(state: &Rc<FakeState>) -> RecordingsStore {
        let playing = Rc::clone(state);
        let stopping = Rc::clone(state);
        let parental = Rc::clone(state);
        let admission = Rc::clone(state);
        RecordingsStore::new(
            FakePort(Rc::clone(state)),
            FakePort(Rc::clone(state)),
            FakePort(Rc::clone(state)),
            RecordingsHooks {
                request_parental: Rc::new(move |_, current, done| {
                    if let Some(reply) = parental.parental_reply.borrow_mut().take() {
                        let state = Rc::clone(&parental);
                        parental.tasks.borrow_mut().push(Box::pin(async move {
                            if reply.await.is_ok() && current() {
                                state.parental_prompts.set(state.parental_prompts.get() + 1);
                                done();
                            }
                        }));
                    } else if current() {
                        done();
                    }
                }),
                playing_recorded: Rc::new(|| None),
                playing_live_channel: Rc::new(|| None),
                checkpoint_before_playback: Rc::new(move || !admission.playback_blocked.get()),
                play_recording: Rc::new(move |job, _, _| {
                    playing.played_job.set(Some(job.id));
                    playing.played.set(playing.played.get() + 1)
                }),
                stop_playback: Rc::new(move || {
                    stopping
                        .stopped_playback
                        .set(stopping.stopped_playback.get() + 1);
                }),
                return_to_player: Rc::new(|| {}),
                now_minute: Rc::new(|| 0),
                close_description: Rc::new(|| {}),
            },
        )
    }

    #[test]
    fn worker_availability_and_channel_ownership_gate_distinct_recording_offers() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_root, ()) = nsh_core::element::create_root(|| {
            let state = Rc::new(FakeState::default());
            let store = fake_store(&state);

            assert!(store.library_offered());
            assert!(store.available(0));

            state.channel_unavailable.set(true);
            assert!(store.library_offered());
            assert!(!store.available(0));

            state.channel_unavailable.set(false);
            state.workers_unavailable.set(true);
            assert!(!store.library_offered());
            assert!(!store.available(0));
            store.open();
            assert!(!store.is_open());
            let current_checked = Rc::new(Cell::new(false));
            let checked = Rc::clone(&current_checked);
            let original = sample_recording(1).request;
            store.record_airing(
                AiringTarget {
                    listing: iptv_core::recording::AiringListing::Title(original.title.clone()),
                    original,
                    incarnation: "generated-incarnation".into(),
                },
                Rc::new(move || {
                    checked.set(true);
                    true
                }),
            );
            assert!(!current_checked.get());
            assert!(state.tasks.borrow().is_empty());
        });
    }

    #[test]
    fn open_reload_and_confirm_delete_updates_store_state() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_root, ()) = nsh_core::element::create_root(|| {
            let state = Rc::new(FakeState::default());
            state.jobs.borrow_mut().push(sample_recording(1));
            let store = fake_store(&state);
            store.open();
            assert!(store.is_open());
            state.drain();
            assert_eq!(store.read_screen(|s| s.jobs.len()), 1);

            store.request_delete(JobId(1));
            assert!(store.read_screen(|s| s.delete_choice().is_some()));
            if let Some(choice) = store.read_screen(|s| s.delete_choice()) {
                store.confirm_delete(choice);
            }
            state.drain();
            assert_eq!(*state.deleted.borrow(), vec![JobId(1)]);
            assert!(store.read_screen(|s| s.jobs.is_empty()));
        });
    }

    #[test]
    fn a_removed_menu_target_and_a_dismissed_choice_cannot_delete() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (_root, ()) =
            create_root(|| {
                let state = Rc::new(FakeState::default());
                state
                    .jobs
                    .borrow_mut()
                    .extend([sample_recording(1), sample_recording(2)]);
                let store = fake_store(&state);
                store.open();
                state.drain();
                let a = JobId(1);
                let b = JobId(2);
                store.select_job(a);
                store
                    .screen
                    .update(|s| s.reload(vec![sample_recording(2), sample_recording(1)]));
                assert_eq!(store.read_screen(|s| s.focus), Some(a));
                store.screen.update(|s| s.reload(vec![sample_recording(2)]));
                store.select_job(b);
                store.perform(a, RecordingAction::Delete);
                assert!(store.read_screen(|s| s.focus == Some(b)
                    && s.actions
                    && s.delete_choice().is_none()));
                store.perform(b, RecordingAction::Delete);
                let first = store.read_screen(Screen::delete_choice).unwrap();
                store.back();
                store.request_delete(b);
                let second = store.read_screen(Screen::delete_choice).unwrap();
                store.confirm_delete(first);
                state.drain();
                assert!(state.deleted.borrow().is_empty());
                assert_eq!(store.read_screen(Screen::delete_choice), Some(second));
                store.confirm_delete(second);
                store.confirm_delete(second);
                state.drain();
                assert_eq!(*state.deleted.borrow(), [b]);
            });
    }

    #[test]
    fn overlapping_deletes_unlock_only_the_matching_row_and_allow_back() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        for order in [[1, 2], [2, 1]] {
            let (root, ()) = create_root(|| {
                let state = Rc::new(FakeState::default());
                state
                    .jobs
                    .borrow_mut()
                    .extend([sample_recording(1), sample_recording(2)]);
                let store = fake_store(&state);
                store.open();
                state.drain();
                let mut deletes = HashMap::new();
                let mut cx = Context::from_waker(Waker::noop());

                for id in [JobId(1), JobId(2)] {
                    let (release, reply) = oneshot::channel();
                    state.delete_replies.borrow_mut().insert(id, reply);
                    store.request_delete(id);
                    if let Some(choice) = store.read_screen(|s| s.delete_choice()) {
                        store.confirm_delete(choice);
                    }
                    let mut task = state.tasks.borrow_mut().pop().unwrap();
                    assert!(task.as_mut().poll(&mut cx).is_pending());
                    deletes.insert(id, (release, task));
                }

                assert!(store.read_screen(|s| s.row_busy(JobId(1)) && s.row_busy(JobId(2))));
                assert!(store.back());
                assert!(!store.is_open());
                store.open();
                state.drain();
                store.request_delete(JobId(1));
                assert!(!store.read_screen(|s| s.delete_choice().is_some()));
                assert_eq!(state.deleted.borrow().len(), 2);

                for (index, id) in order.into_iter().map(JobId).enumerate() {
                    let (release, mut task) = deletes.remove(&id).unwrap();
                    release.send(()).unwrap();
                    assert!(task.as_mut().poll(&mut cx).is_ready());
                    assert!(!store.read_screen(|s| s.row_busy(id)));
                    if index == 0 {
                        assert!(store.read_screen(|s| s.row_busy(JobId(order[1]))));
                    }
                    state.drain();
                }
                assert!(store.read_screen(|s| s.jobs.is_empty()));
            });
            root.dispose();
        }
    }

    #[test]
    fn sports_recording_late_pin_rechecks_before_submitting_the_exact_airing() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        for stale_at in [None, Some(2), Some(3)] {
            let (root, ()) = create_root(|| {
                let state = Rc::new(FakeState::default());
                let store = fake_store(&state);
                let (release, reply) = oneshot::channel();
                *state.parental_reply.borrow_mut() = Some(reply);
                let mut original = sample_recording(1).request;
                original.start -= 61;
                let target = AiringTarget {
                    listing: iptv_core::recording::AiringListing::Exact {
                        title: original.title.clone(),
                        sub_title: Some("Generated game".into()),
                    },
                    original,
                    incarnation: "generated".into(),
                };
                let checks = Rc::new(Cell::new(0));
                let counter = Rc::clone(&checks);
                store.record_airing(
                    target.clone(),
                    Rc::new(move || {
                        counter.set(counter.get() + 1);
                        Some(counter.get()) != stale_at
                    }),
                );
                let mut pending = state.tasks.borrow_mut().pop().unwrap();
                let mut cx = Context::from_waker(Waker::noop());
                assert!(pending.as_mut().poll(&mut cx).is_pending());
                assert_eq!(checks.get(), 1);
                assert!(state.scheduled.borrow().is_empty());
                release.send(()).unwrap();
                assert!(pending.as_mut().poll(&mut cx).is_ready());
                state.drain();
                assert_eq!(checks.get(), stale_at.unwrap_or(3));
                let writes = state.scheduled.borrow();
                if stale_at.is_some() {
                    assert!(writes.is_empty());
                } else {
                    assert_eq!(writes.len(), 1);
                    assert_eq!(writes[0].0.start, 1_800_000_000);
                    assert!(writes[0].1 == CaptureSelection::Airing(target));
                }
            });
            root.dispose();
        }
    }

    /// Today's two answers differ for a job still recording past its end:
    /// the screen's `active_on` still counts it, the start request does not
    /// and submits another recording (wave 2, L-041: the owner picks).
    #[test]
    fn a_job_recording_past_its_end_is_active_on_the_channel_but_not_to_a_new_start() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            let now = 1_800_000_000;
            let mut overrun = sample_recording(1);
            overrun.status = Status::Recording;
            overrun.request.start = now - 3_600;
            overrun.request.end = now - 1;
            state.jobs.borrow_mut().push(overrun.clone());
            let store = fake_store(&state);
            store.open();
            state.drain();

            let active =
                store.read_screen(|s| s.active_on(1, "generated-channel", now).map(|job| job.id));
            assert_eq!(active, Some(JobId(1)));

            let mut original = overrun.request;
            original.start = now;
            original.end = now + 3_600;
            store.record_airing(
                AiringTarget {
                    listing: iptv_core::recording::AiringListing::Title(original.title.clone()),
                    original,
                    incarnation: "generated-incarnation".into(),
                },
                Rc::new(|| true),
            );
            state.drain();
            assert_eq!(state.scheduled.borrow().len(), 1, "a second recording");
        });
        root.dispose();
    }

    #[test]
    fn back_retires_the_recording_choice_before_a_late_parental_check() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            state.jobs.borrow_mut().push(sample_recording(1));
            let store = fake_store(&state);
            store.open();
            state.drain();

            let (release, reply) = oneshot::channel();
            *state.parental_reply.borrow_mut() = Some(reply);
            store.activate_job(JobId(1));
            let mut task = state.tasks.borrow_mut().pop().unwrap();
            let mut cx = Context::from_waker(Waker::noop());
            assert!(task.as_mut().poll(&mut cx).is_pending());
            assert!(store.back());
            assert!(!store.is_open());
            release.send(()).unwrap();
            assert!(task.as_mut().poll(&mut cx).is_ready());
            assert_eq!(state.parental_prompts.get(), 0);
            assert_eq!(state.played.get(), 0);
        });
        root.dispose();
    }

    #[test]
    fn back_retires_playback_while_the_recording_source_is_opening() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            state.jobs.borrow_mut().push(sample_recording(1));
            let store = fake_store(&state);
            store.open();
            state.drain();

            let (release, reply) = oneshot::channel();
            *state.open_reply.borrow_mut() = Some(reply);
            store.activate_job(JobId(1));
            let mut task = state.tasks.borrow_mut().pop().unwrap();
            let mut cx = Context::from_waker(Waker::noop());
            assert!(task.as_mut().poll(&mut cx).is_pending());
            assert!(store.back());
            assert!(!store.is_open());
            release.send(()).unwrap();
            assert!(task.as_mut().poll(&mut cx).is_ready());
            assert_eq!(state.played.get(), 0);
            assert!(!store.read_screen(|s| s.row_busy(JobId(1))));
        });
        root.dispose();
    }

    #[test]
    fn cast_starting_during_relay_preparation_clears_pending_playback_without_adoption() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (root, ()) = create_root(|| {
            let state = Rc::new(FakeState::default());
            state.jobs.borrow_mut().push(sample_recording(1));
            let store = fake_store(&state);
            store.open();
            state.drain();

            let (release, reply) = oneshot::channel();
            *state.open_reply.borrow_mut() = Some(reply);
            store.activate_job(JobId(1));
            let mut task = state.tasks.borrow_mut().pop().unwrap();
            let mut cx = Context::from_waker(Waker::noop());
            assert!(task.as_mut().poll(&mut cx).is_pending());
            assert_eq!(store.read_screen(|s| s.pending_play), Some(JobId(1)));

            state.playback_blocked.set(true);
            release.send(()).unwrap();
            assert!(task.as_mut().poll(&mut cx).is_ready());
            assert!(store.is_open());
            assert_eq!(store.read_screen(|s| s.pending_play), None);
            assert_eq!(state.activated.get(), 0);
            assert_eq!(state.played.get(), 0);
        });
        root.dispose();
    }

    use crate::test_support::row_press::{
        self,
        Gesture::{self, Drag, Hold, Tap},
    };

    #[derive(Clone, PartialEq, Props)]
    struct RowProbeProps {
        case: String,
    }

    #[component]
    fn RowProbe(props: RowProbeProps) -> impl IntoElement {
        use crate::kit::facts::{InputFacts, Kit, ThemeFacts, TouchHook};
        let input = signal(crate::Input::Pointer);
        let kit = Kit::new(
            ThemeFacts::new(signal(crate::theme::Theme::default())),
            InputFacts::new(input),
        );
        let published = signal(false);
        let result = signal("Not sampled".to_owned());

        let state = Rc::new(FakeState::default());
        let store = fake_store(&state);
        let (release, reply) = oneshot::channel();
        *state.open_reply.borrow_mut() = Some(reply);
        release.send(()).unwrap();
        store.screen.update(|s| {
            s.open();
            s.reload((1..41).map(sample_recording).collect());
        });
        drop(set_timeout(row_press::PUBLISH_AT, move || {
            if props.case == "scroll" {
                input.set(crate::Input::Keys);
                for _ in 0..31 {
                    store.key(Action::MoveDown);
                }
            } else {
                let mut jobs: Vec<_> = (1..41).map(sample_recording).collect();
                match props.case.as_str() {
                    "swap" => jobs.swap(1, 2),
                    "remove" => {
                        jobs.remove(1);
                    }
                    "metadata" => jobs[1].bytes += 100,
                    "stable" => {}
                    _ => unreachable!(),
                }
                store.screen.update(|s| {
                    let generation = s.begin_reload();
                    s.finish_reload(generation, Ok(jobs), vec![], vec![]);
                });
            }
            published.set(true);
        }));
        let inspect = move || {
            let pending = store.read_screen(|s| s.pending_play);
            state.drain();
            assert_eq!(state.activated.get(), usize::from(pending.is_some()));
            assert_eq!(state.played.get(), usize::from(pending.is_some()));
            assert_eq!(state.played_job.get(), pending);
            store.read_screen(|s| {
                if let Some(job) = pending {
                    assert!(!s.actions);
                    format!("Play {}", job.0)
                } else if s.actions {
                    format!("Options {}", s.focus.unwrap().0)
                } else {
                    "Canceled".into()
                }
            })
        };

        view()
            .w(px(1280.))
            .h(px(720.))
            .child(text(move || {
                if published.get() {
                    "Published"
                } else {
                    "Initial"
                }
            }))
            .child(text(move || result.get()))
            .child(text("Sample").on_press(move || result.set(inspect())))
            .child(crate::screens::recordings_view::layer(
                store,
                kit,
                TouchHook::new(|| {}),
                || false,
            ))
    }

    fn check_press(case: &'static str, selector: &str, gesture: Gesture, expected: &str) {
        let root =
            nsh_core::element::Root::new::<RowProbe>(move || RowProbeProps { case: case.into() });
        row_press::check(
            nsh_engine::EngineConfig::new(root),
            selector,
            gesture,
            expected,
            (case == "scroll").then_some("role:button[/^Completed · Generated recording 27 · /]"),
            (case == "swap").then_some((
                "role:button[/^Completed · Generated recording 3 · /]",
                "Play 3",
            )),
        );
    }
    const ROW: &str = "role:button[/^Completed · Generated recording 2 · /]";
    const MORE: &str = "label:More options for Generated recording 2";
    #[test]
    fn list_reuse_controls() {
        check_press("stable", ROW, Tap, "Play 2");
        check_press("stable", ROW, Hold, "Options 2");
        check_press("stable", ROW, Drag, "Canceled");
        check_press("metadata", ROW, Tap, "Play 2");
        check_press("stable", MORE, Tap, "Options 2");
    }
    #[test]
    fn list_reuse_swap_tap() {
        check_press("swap", ROW, Tap, "Canceled");
    }
    #[test]
    fn list_reuse_swap_hold() {
        check_press("swap", ROW, Hold, "Canceled");
    }
    #[test]
    fn list_reuse_remove_tap() {
        check_press("remove", ROW, Tap, "Canceled");
    }
    #[test]
    fn list_reuse_remove_hold() {
        check_press("remove", ROW, Hold, "Canceled");
    }
    #[test]
    fn list_reuse_scroll_tap() {
        check_press("scroll", ROW, Tap, "Canceled");
    }
    #[test]
    fn list_reuse_scroll_hold() {
        check_press("scroll", ROW, Hold, "Canceled");
    }
    #[test]
    fn list_reuse_more_after_swap() {
        check_press("swap", MORE, Tap, "Canceled");
    }
}
