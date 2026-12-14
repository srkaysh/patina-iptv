//! Exercise the bound one-second polling loop with real NSH tasks and a manual clock.
//! A held jobs reply can span ticks without involving a worker or wall time.

use super::*;
use futures_channel::oneshot;
use nsh_core::{ApproxTextEngine, Core, element::Root, prelude::*, time::Clock};
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc;

type Command = Box<dyn FnOnce(RecordingsStore)>;

#[derive(Clone, Default)]
struct Tasks {
    drop_next: Rc<Cell<bool>>,
}

impl TaskPort for Tasks {
    fn spawn(&self, task: BoxFuture<()>) {
        if !self.drop_next.take() {
            drop(spawn(task));
        }
    }
}

struct Client {
    commands: mpsc::UnboundedSender<Command>,
    state: Rc<FakeRecordingsState>,
    tasks: Tasks,
}

// Root props must be Send. Hand off the local fake once at mount instead.
thread_local! {
    static CLIENT: Cell<Option<Client>> = const { Cell::new(None) };
}

#[component]
fn RecordingLibrary() -> impl IntoElement {
    let state = Rc::new(FakeRecordingsState {
        when_holding: true,
        ..Default::default()
    });
    let tasks = Tasks::default();
    let store = RecordingsStore::new(
        FakeRecordingsPort {
            state: state.clone(),
        },
        tasks.clone(),
        LogNotices(state.clone()),
        RecordingsHooks {
            request_parental: Rc::new(|_, current, done| {
                if current() {
                    done();
                }
            }),
            playing_recorded: Rc::new(|| None),
            playing_live_channel: Rc::new(|| Some(0)),
            checkpoint_before_playback: Rc::new(|| true),
            play_recording: Rc::new(|_, _, _| {}),
            stop_playback: Rc::new(|| {}),
            return_to_player: Rc::new(|| {}),
            now_minute: Rc::new(|| 0),
            close_description: Rc::new(|| {}),
        },
    );
    store.bind();
    let (commands, mut receiver) = mpsc::unbounded_channel::<Command>();
    CLIENT.set(Some(Client {
        commands,
        state,
        tasks,
    }));
    drop(spawn(async move {
        while let Some(command) = receiver.recv().await {
            command(store);
        }
    }));
    view()
}

struct Polls {
    core: Core<ApproxTextEngine>,
    client: Client,
    clock: Clock,
    _entered: nsh_core::time::ClockGuard,
}

impl Polls {
    fn new() -> Self {
        let clock = Clock::manual(SystemTime::UNIX_EPOCH);
        let entered = clock.enter();
        let mut core = Core::new(ApproxTextEngine, Size::new(px(320.), px(480.)));
        core.mount_root(&Root::of::<RecordingLibrary>());
        core.commit().unwrap();
        core.run_component_tasks();
        Self {
            core,
            client: CLIENT.take().unwrap(),
            clock,
            _entered: entered,
        }
    }

    fn on_store<T: 'static>(&mut self, action: impl FnOnce(RecordingsStore) -> T + 'static) -> T {
        let result = Rc::new(Cell::new(None));
        let reply = result.clone();
        self.client
            .commands
            .send(Box::new(move |store| reply.set(Some(action(store)))))
            .unwrap();
        self.core.run_component_tasks();
        result.take().unwrap()
    }

    fn calls(&self, name: &str) -> usize {
        self.client
            .state
            .calls
            .borrow()
            .iter()
            .filter(|call| *call == name)
            .count()
    }

    fn tick(&mut self) {
        let next = self.clock.now() + Duration::from_secs(1);
        assert_eq!(self.core.next_task_timer(), Some(next));
        let before = self.calls("sync_recording_contexts");
        self.clock.advance_to(next);
        self.core.run_component_tasks();
        assert_eq!(self.calls("sync_recording_contexts"), before + 1);
    }

    fn hold_read(&self) -> oneshot::Sender<Vec<Job>> {
        let (release, gate) = oneshot::channel();
        assert!(self.client.state.next_read.replace(Some(gate)).is_none());
        release
    }

    fn reply(&mut self, gate: oneshot::Sender<Vec<Job>>, jobs: Vec<Job>) {
        gate.send(jobs).unwrap();
        self.core.run_component_tasks();
    }

    fn delete(&mut self, id: JobId) {
        self.on_store(move |store| {
            store.request_delete(id);
            let choice = store.read_screen(|s| s.delete_choice()).unwrap();
            store.confirm_delete(choice);
        });
    }
}

#[test]
fn slow_poll_publishes_before_the_next_read_starts() {
    let mut polls = Polls::new();
    assert!(!polls.on_store(|store| store.library_offered()));
    let read = polls.hold_read();
    polls.tick();
    polls.tick();
    polls.tick();
    polls.reply(read, vec![sample_completed_job(1)]);
    assert!(polls.on_store(|store| store.library_offered()));
    assert_eq!(polls.calls("recording_jobs"), 1);
    polls.tick();
    assert_eq!(polls.calls("recording_jobs"), 2);
}

#[test]
fn ticks_during_start_preserve_stop_before_the_follow_up_read() {
    let mut polls = Polls::new();
    let mut job = sample_completed_job(1);
    job.status = Status::Recording;
    let target = iptv_core::recording::AiringTarget {
        original: job.request.clone(),
        incarnation: "generated".into(),
        listing: iptv_core::recording::AiringListing::Unlisted,
    };
    let action = polls.hold_read();
    polls.on_store(move |store| store.current(Some(target)));
    assert_eq!(
        polls.on_store(|store| store.recording_control()),
        (true, true)
    );
    polls.tick();
    polls.tick();
    let reload = polls.hold_read();
    polls.reply(action, vec![job.clone()]);
    assert_eq!(
        polls.on_store(|store| store.recording_control()),
        (true, false)
    );
    assert_eq!(polls.calls("recording_jobs"), 2);
    polls.reply(reload, vec![job]);
    polls.tick();
    assert_eq!(polls.calls("recording_jobs"), 3);
}

#[test]
fn prompt_read_allows_open_and_delete_during_a_later_poll() {
    let mut polls = Polls::new();
    let job = sample_completed_job(1);
    polls.client.state.jobs.borrow_mut().push(job.clone());
    polls.tick();
    assert!(polls.on_store(|store| store.library_offered()));
    let before_open = polls.hold_read();
    polls.tick();
    polls.on_store(|store| store.open());
    assert!(polls.on_store(|store| store.is_open()));
    assert_eq!(polls.calls("recording_jobs"), 3);
    polls.reply(before_open, vec![job.clone()]);

    // Start a fresh poll after open so only deletion can invalidate it.
    let stale = polls.hold_read();
    polls.tick();
    assert_eq!(polls.calls("recording_jobs"), 4);
    polls.delete(job.id);
    assert!(polls.client.state.jobs.borrow().is_empty());
    assert!(!polls.on_store(|store| store.library_offered()));
    polls.reply(stale, vec![job]);
    assert!(!polls.on_store(|store| store.library_offered()));
}

#[test]
fn a_tick_waits_for_both_action_readbacks() {
    let mut polls = Polls::new();
    let two = sample_completed_job(2);
    polls
        .client
        .state
        .jobs
        .borrow_mut()
        .extend([sample_completed_job(1), two.clone()]);
    polls.tick();
    polls.on_store(|store| store.open());
    let first = polls.hold_read();
    polls.delete(JobId(1));
    let second = polls.hold_read();
    polls.delete(JobId(2));
    polls.reply(first, vec![two]);
    let before = polls.calls("recording_jobs");
    polls.tick();
    assert_eq!(polls.calls("recording_jobs"), before);
    polls.reply(second, Vec::new());
    let after = polls.calls("recording_jobs");
    polls.tick();
    assert_eq!(polls.calls("recording_jobs"), after + 1);
}

#[test]
fn dropped_task_and_failed_poll_both_release_the_next_tick() {
    let mut polls = Polls::new();
    polls.client.tasks.drop_next.set(true);
    polls.tick();
    assert_eq!(polls.calls("recording_jobs"), 0);
    polls.client.state.fail_jobs.set(true);
    polls.tick();
    assert!(polls.on_store(|store| store.read_screen(|s| s.error.is_some())));
    polls.client.state.fail_jobs.set(false);
    polls
        .client
        .state
        .jobs
        .borrow_mut()
        .push(sample_completed_job(1));
    polls.tick();
    assert!(polls.on_store(|store| store.library_offered()));
}

#[test]
fn disposing_the_owner_drops_the_pending_poll() {
    let mut polls = Polls::new();
    let read = polls.hold_read();
    polls.tick();
    assert_eq!(polls.calls("recording_jobs"), 1);
    drop(polls);
    assert!(read.is_canceled());
}
