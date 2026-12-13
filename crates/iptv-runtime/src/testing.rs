//! Explicit worker acknowledgements for synthetic lifecycle scenarios only.
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

mod gate;
pub(crate) use gate::GateState;

/// A test-owned release and an acknowledgement from the actual worker.
/// Dropping the gate releases it even when an assertion unwinds.
pub struct TestGate(pub(crate) Arc<GateState>);

impl TestGate {
    pub(crate) fn new() -> Self {
        Self(Arc::default())
    }

    /// Time only bounds a failed test; an elapsed timeout never means ready.
    pub fn wait_entered(&self, limit: Duration) -> bool {
        let progress = self.0.progress.lock().unwrap();
        self.0
            .changed
            .wait_timeout_while(progress, limit, |progress| !progress.entered)
            .unwrap()
            .0
            .entered
    }

    pub fn release(&self) {
        self.0.release();
    }
}

impl Drop for TestGate {
    fn drop(&mut self) {
        self.release();
    }
}

// Compile the same worker gate against Loom's synchronization primitives.
// Explore both an early release and a release after the worker parks.
#[cfg(all(test, target_os = "linux"))]
mod model {
    use loom::sync::{Arc, Condvar, Mutex};

    mod gate {
        include!("testing/gate.rs");
    }

    #[test]
    fn release_cannot_be_lost_before_or_during_pause() {
        loom::model(|| {
            let gate = Arc::new(gate::GateState::default());
            let worker = gate.clone();
            let thread = loom::thread::spawn(move || worker.pause());
            gate.release();
            thread.join().unwrap();
            assert!(gate.progress.lock().unwrap().entered);
        });
    }

    #[test]
    fn acknowledgement_wakes_a_waiting_observer() {
        loom::model(|| {
            let gate = Arc::new(gate::GateState::default());
            let worker = gate.clone();
            let thread = loom::thread::spawn(move || worker.acknowledge());
            let mut state = gate.progress.lock().unwrap();
            while !state.entered {
                state = gate.changed.wait(state).unwrap();
            }
            drop(state);
            thread.join().unwrap();
        });
    }
}
