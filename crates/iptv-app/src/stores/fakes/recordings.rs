//! Fake `RecordingsPort` and store tests for [`RecordingsStore`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use iptv_core::on_demand::Progress;
use iptv_core::playback::PlaySource;
use iptv_core::recording::{
    AiringTarget, CaptureSelection, Job, JobId, Request, RetiredSchedule, Status,
};
use iptv_library::SourceId;
use iptv_nav::Action;
use iptv_presentation::capabilities::{RecordNow, RecordingsLibrary};
use iptv_presentation::menu::Origin;
use nsh_core::element::{Runtime, create_root};

use crate::stores::ports::{BoxFuture, NoticePort, StoreNotice, TaskPort};
use crate::stores::recordings::{
    RecordingAction, RecordingStart, RecordingsHooks, RecordingsPort, RecordingsStore,
};

mod polling;

#[derive(Default)]
pub(crate) struct FakeRecordingsState {
    pub(crate) jobs: RefCell<Vec<Job>>,
    when_holding: bool,
    next_read: RefCell<Option<futures_channel::oneshot::Receiver<Vec<Job>>>>,
    pub(crate) fail_jobs: Cell<bool>,
    pub(crate) fail_dismiss: Cell<bool>,
    pub(crate) fail_schedule: Cell<bool>,
    pub(crate) fail_open: Cell<bool>,
    pub(crate) fail_delete: Cell<bool>,
    pub(crate) fail_stop: Cell<bool>,
    pub(crate) calls: RefCell<Vec<String>>,
    pub(crate) notices: RefCell<Vec<StoreNotice>>,
    pub(crate) played: Cell<usize>,
}

pub(crate) struct FakeRecordingsPort {
    pub(crate) state: Rc<FakeRecordingsState>,
}

impl RecordingsPort for FakeRecordingsPort {
    fn has_workers(&self) -> bool {
        true
    }
    fn is_android(&self) -> bool {
        false
    }
    fn is_ipad(&self) -> bool {
        false
    }
    fn performance_probe_enabled(&self) -> bool {
        false
    }
    fn record_now_capability(&self) -> RecordNow {
        RecordNow::Direct
    }
    fn recordings_library_policy(&self) -> RecordingsLibrary {
        if self.state.when_holding {
            RecordingsLibrary::WhenHolding
        } else {
            RecordingsLibrary::Shown
        }
    }
    fn start_recordings(&self) {
        self.state
            .calls
            .borrow_mut()
            .push("start_recordings".to_owned());
    }
    fn sync_recording_contexts(&self) {
        self.state
            .calls
            .borrow_mut()
            .push("sync_recording_contexts".to_owned());
    }
    fn recording_snapshot(&self) -> Vec<Job> {
        self.state.jobs.borrow().clone()
    }
    fn recording_jobs(&self) -> BoxFuture<Result<Vec<Job>, ()>> {
        let jobs = self.state.jobs.borrow().clone();
        let fail = self.state.fail_jobs.get();
        self.state
            .calls
            .borrow_mut()
            .push("recording_jobs".to_owned());
        if let Some(read) = self.state.next_read.borrow_mut().take() {
            return Box::pin(async move { read.await.map_err(|_| ()) });
        }
        Box::pin(async move { if fail { Err(()) } else { Ok(jobs) } })
    }
    fn recording_progress_points(&self) -> BoxFuture<Vec<(JobId, Progress)>> {
        Box::pin(async { vec![] })
    }
    fn recording_progress(&self, _id: JobId) -> BoxFuture<Progress> {
        Box::pin(async { Progress::default() })
    }
    fn retired_recording_schedules(&self) -> BoxFuture<Vec<RetiredSchedule>> {
        Box::pin(async { vec![] })
    }
    fn announce_retired_recordings(&self) -> BoxFuture<bool> {
        Box::pin(async { false })
    }
    fn dismiss_retired_recording_schedules(&self) -> BoxFuture<Result<(), ()>> {
        let fail = self.state.fail_dismiss.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(()) } })
    }
    fn schedule_recording(
        &self,
        request: Request,
        _selection: CaptureSelection,
    ) -> BoxFuture<Result<(), Option<&'static str>>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("schedule_recording({})", request.channel));
        let fail = self.state.fail_schedule.get();
        Box::pin(async move {
            if fail {
                Err(Some("storage full"))
            } else {
                Ok(())
            }
        })
    }
    fn prepare_recording(&self, id: JobId) -> BoxFuture<Result<RecordingStart, ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("prepare_recording({})", id.0));
        let fail = self.state.fail_open.get();
        Box::pin(async move {
            if fail {
                Err(())
            } else {
                let start: RecordingStart = Box::new(|| Ok(PlaySource::new("file:///tmp/rec.ts")));
                Ok(start)
            }
        })
    }
    fn delete_recording(&self, id: JobId) -> BoxFuture<Result<(), ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("delete_recording({})", id.0));
        let fail = self.state.fail_delete.get();
        if !fail {
            self.state.jobs.borrow_mut().retain(|j| j.id != id);
        }
        Box::pin(async move { if fail { Err(()) } else { Ok(()) } })
    }
    fn stop_recording(
        &self,
        id: JobId,
        intent: iptv_presentation::recording::PendingChange,
    ) -> BoxFuture<Result<(), ()>> {
        self.state
            .calls
            .borrow_mut()
            .push(format!("{intent:?}({})", id.0));
        let fail = self.state.fail_stop.get();
        Box::pin(async move { if fail { Err(()) } else { Ok(()) } })
    }
    fn request_notification_permission(&self) -> BoxFuture<()> {
        Box::pin(async {})
    }
    fn notify_start_notice(&self) {
        self.state
            .calls
            .borrow_mut()
            .push("notify_start_notice".to_owned());
    }
    fn notify_reason(&self, reason: &str) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("notify_reason({reason})"));
    }
    fn channel_owner(&self, channel: usize) -> Option<(SourceId, String)> {
        Some((SourceId(1), format!("ch-{channel}")))
    }
    fn program_window(&self, start: i32, end: i32) -> (i64, i64) {
        (i64::from(start) * 60, i64::from(end) * 60)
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
        1_700_000_000
    }
    fn local_offset_minutes(&self, _unix: i64) -> i32 {
        0
    }
}

struct ReadyTasks;
impl TaskPort for ReadyTasks {
    fn spawn(&self, mut task: BoxFuture<()>) {
        assert!(matches!(
            task.as_mut().poll(&mut Context::from_waker(Waker::noop())),
            Poll::Ready(())
        ));
    }
}

struct LogNotices(Rc<FakeRecordingsState>);
impl NoticePort for LogNotices {
    fn notify(&self, notice: StoreNotice) {
        self.0.notices.borrow_mut().push(notice);
    }
}

fn sample_completed_job(id: i64) -> Job {
    Job {
        id: JobId(id),
        request: Request {
            source: 1,
            channel: "ch-0".to_owned(),
            channel_name: "Alpha".to_owned(),
            title: "Evening News".to_owned(),
            start: 1_700_000_000,
            end: 1_700_003_600,
        },
        status: Status::Completed,
        series_start: None,
        message: String::new(),
        bytes: 1024,
        source_current: true,
    }
}

#[test]
fn recordings_open_play_delete_and_close() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeRecordingsState::default());
    state.jobs.borrow_mut().push(sample_completed_job(7));
    let (owner, store) = create_root(|| {
        let s1 = Rc::clone(&state);
        RecordingsStore::new(
            FakeRecordingsPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            LogNotices(Rc::clone(&state)),
            RecordingsHooks {
                request_parental: Rc::new(|_, current, done| {
                    if current() {
                        done();
                    }
                }),
                playing_recorded: Rc::new(|| None),
                playing_live_channel: Rc::new(|| None),
                checkpoint_before_playback: Rc::new(|| true),
                play_recording: Rc::new(move |_, _, _| s1.played.set(s1.played.get() + 1)),
                stop_playback: Rc::new(|| {}),
                return_to_player: Rc::new(|| {}),
                now_minute: Rc::new(|| 100),
                close_description: Rc::new(|| {}),
            },
        )
    });

    assert!(store.library_offered());
    assert!(!store.is_open());
    assert_eq!(store.wall_unix(), 1_700_000_000);
    assert_eq!(store.local_offset_minutes(0), 0);

    store.open();
    assert!(store.is_open());
    assert!(state.calls.borrow().iter().any(|c| c == "recording_jobs"));

    // Play action opens recording via port and invokes play_recording hook.
    store.row_action(JobId(7), RecordingAction::Play);
    assert!(
        state
            .calls
            .borrow()
            .iter()
            .any(|c| c == "prepare_recording(7)")
    );
    assert_eq!(state.played.get(), 1);

    // Request delete + confirm_delete calls port::delete_recording(7).
    store.request_delete(JobId(7));
    if let Some(choice) = store.read_screen(|s| s.delete_choice()) {
        store.confirm_delete(choice);
    }
    assert!(
        state
            .calls
            .borrow()
            .iter()
            .any(|c| c == "delete_recording(7)")
    );

    store.key(Action::Back);
    assert!(!store.is_open());

    owner.dispose();
}

#[test]
fn recordings_open_and_delete_failures_notify_and_preserve_job() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakeRecordingsState::default());
    state.jobs.borrow_mut().push(sample_completed_job(7));
    state.fail_open.set(true);
    state.fail_delete.set(true);
    let (owner, store) = create_root(|| {
        let s1 = Rc::clone(&state);
        RecordingsStore::new(
            FakeRecordingsPort {
                state: Rc::clone(&state),
            },
            ReadyTasks,
            LogNotices(Rc::clone(&state)),
            RecordingsHooks {
                request_parental: Rc::new(|_, current, done| {
                    if current() {
                        done();
                    }
                }),
                playing_recorded: Rc::new(|| None),
                playing_live_channel: Rc::new(|| None),
                checkpoint_before_playback: Rc::new(|| true),
                play_recording: Rc::new(move |_, _, _| s1.played.set(s1.played.get() + 1)),
                stop_playback: Rc::new(|| {}),
                return_to_player: Rc::new(|| {}),
                now_minute: Rc::new(|| 100),
                close_description: Rc::new(|| {}),
            },
        )
    });

    store.open();
    // 1. open_recording failure does not invoke play_recording hook and emits a notice.
    store.row_action(JobId(7), RecordingAction::Play);
    assert!(
        state
            .calls
            .borrow()
            .iter()
            .any(|c| c == "prepare_recording(7)")
    );
    assert_eq!(state.played.get(), 0);
    assert!(
        store.read_screen(|s| s.error.is_some()),
        "open_recording failure while open must surface an error on the screen"
    );

    // 2. delete_recording failure preserves the job and surfaces an error while open.
    store.request_delete(JobId(7));
    if let Some(choice) = store.read_screen(|s| s.delete_choice()) {
        store.confirm_delete(choice);
    }
    assert!(
        state
            .calls
            .borrow()
            .iter()
            .any(|c| c == "delete_recording(7)")
    );
    assert_eq!(state.jobs.borrow().len(), 1);
    assert!(
        store.read_screen(|s| s.error.is_some()),
        "delete_recording failure while open must surface an error on the screen"
    );

    // 3. When the screen is closed, a failing action emits RecordingActionFailed.
    store.close();
    assert!(!store.is_open());
    store.row_action(JobId(7), RecordingAction::Play);
    assert_eq!(
        *state.notices.borrow(),
        vec![StoreNotice::RecordingActionFailed],
        "open_recording failure while closed must emit RecordingActionFailed"
    );

    owner.dispose();
}
