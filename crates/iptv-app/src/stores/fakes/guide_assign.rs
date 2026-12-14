//! Scripted guide candidates and save completions for synthetic fixtures.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    task::{Context, Poll, Waker},
};

use futures_channel::oneshot;
use iptv_library::SourceId;
use iptv_runtime::data::assign::{Applied, Choice};

use crate::stores::{
    guide_assign::{GuideAssignPort, LoadedGuideData, ResolvedChannel},
    ports::{BoxFuture, KeyboardPort, NoticePort, StoreNotice, TaskPort},
};

type ChooseCallback = Box<dyn FnOnce(Applied)>;

#[derive(Default)]
pub(crate) struct FakePort {
    resolved: RefCell<VecDeque<Option<ResolvedChannel>>>,
    loads: RefCell<VecDeque<oneshot::Receiver<LoadedGuideData>>>,
    tasks: RefCell<Vec<BoxFuture<()>>>,
    pub(crate) chosen: RefCell<Vec<(SourceId, String, Choice)>>,
    completions: RefCell<Vec<ChooseCallback>>,
    answer: Cell<Option<Applied>>,
    pub(crate) notices: RefCell<Vec<StoreNotice>>,
    pub(crate) keyboard_dismissals: Cell<usize>,
}

impl FakePort {
    #[cfg(feature = "test-support")]
    pub(crate) fn answer_choices(&self, answer: Applied) {
        self.answer.set(Some(answer));
    }

    pub(crate) fn push_channel(&self, playlist: SourceId, key: &str, name: &str) {
        self.resolved.borrow_mut().push_back(Some(ResolvedChannel {
            playlist,
            incarnation: Some(format!("inc-{}", playlist.0)),
            key: key.to_owned(),
            name: name.to_owned(),
        }));
    }

    #[cfg(test)]
    pub(crate) fn push_missing_channel(&self) {
        self.resolved.borrow_mut().push_back(None);
    }

    pub(crate) fn push_load(&self) -> oneshot::Sender<LoadedGuideData> {
        let (tx, rx) = oneshot::channel();
        self.loads.borrow_mut().push_back(rx);
        tx
    }

    pub(crate) fn poll_tasks(&self) {
        let mut pending = Vec::new();
        let mut tasks = std::mem::take(&mut *self.tasks.borrow_mut());
        let mut cx = Context::from_waker(Waker::noop());
        for mut task in tasks.drain(..) {
            if task.as_mut().poll(&mut cx) == Poll::Pending {
                pending.push(task);
            }
        }
        self.tasks.borrow_mut().extend(pending);
    }

    #[cfg(test)]
    pub(crate) fn complete_oldest_save(&self, applied: Applied) {
        let cb = self.completions.borrow_mut().remove(0);
        cb(applied);
    }
}

impl GuideAssignPort for Rc<FakePort> {
    fn resolve_channel(&self, _channel: usize) -> Option<ResolvedChannel> {
        self.resolved.borrow_mut().pop_front().flatten()
    }

    fn load(&self, _playlist: SourceId, _key: String) -> BoxFuture<LoadedGuideData> {
        let rx = self
            .loads
            .borrow_mut()
            .pop_front()
            .expect("test queued a load receiver");
        Box::pin(async move { rx.await.expect("test sent loaded guide data") })
    }

    fn choose(
        &self,
        playlist: SourceId,
        _incarnation: Option<String>,
        key: String,
        choice: Choice,
        on_done: Box<dyn FnOnce(Applied)>,
    ) {
        self.chosen.borrow_mut().push((playlist, key, choice));
        if let Some(answer) = self.answer.get() {
            on_done(answer);
        } else {
            self.completions.borrow_mut().push(on_done);
        }
    }
}

impl TaskPort for Rc<FakePort> {
    fn spawn(&self, task: BoxFuture<()>) {
        self.tasks.borrow_mut().push(task);
    }
}

impl NoticePort for Rc<FakePort> {
    fn notify(&self, notice: StoreNotice) {
        self.notices.borrow_mut().push(notice);
    }
}

impl KeyboardPort for Rc<FakePort> {
    fn dismiss_keyboard(&self) {
        self.keyboard_dismissals
            .set(self.keyboard_dismissals.get() + 1);
    }
}
