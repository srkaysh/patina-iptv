//! The network adapter's integration tests.
//!
//! One test binary for the crate's integration tests (`tests/it/`, one
//! module per topic): each extra binary costs a link. Tests here share
//! a process, so none may rely on process-wide state (environment,
//! working directory, a global allocator); such a test is a binary of its
//! own in `tests/`.

mod support;

mod log_redaction;
mod net;
mod pipeline;

mod playback;
mod recording;
// `NetClient` takes ledger tokens only with this crate's own `work-ledger`
// feature (which `test-support` turns on); without it there is nothing to
// count. CI's workspace tests enable it through `iptv-runtime/test-support`.
#[cfg(feature = "work-ledger")]
mod work_ledger;

mod audit_transport;
