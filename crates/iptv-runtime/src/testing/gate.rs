use super::{Condvar, Mutex};

#[derive(Default)]
pub(super) struct Progress {
    pub(super) entered: bool,
    released: bool,
}

#[derive(Default)]
pub(crate) struct GateState {
    pub(super) progress: Mutex<Progress>,
    pub(super) changed: Condvar,
}

impl GateState {
    pub(super) fn release(&self) {
        self.progress.lock().unwrap().released = true;
        self.changed.notify_all();
    }

    pub(crate) fn acknowledge(&self) {
        self.progress.lock().unwrap().entered = true;
        self.changed.notify_all();
    }
    /// Called only after a worker has reached the boundary being exercised.
    pub(crate) fn pause(&self) {
        let mut progress = self.progress.lock().unwrap();
        progress.entered = true;
        self.changed.notify_all();
        while !progress.released {
            progress = self.changed.wait(progress).unwrap();
        }
    }
}
