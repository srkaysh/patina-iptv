//! What a failing scenario step adds to its error: the off-engine work in
//! flight at that moment (`iptv_import::work_ledger`, names and counts only)
//! and how the previous step ended (the settle audit's classification of it,
//! `settle_exit`). Public (and hidden) so the contract tests can check every
//! phrase; nothing here touches an engine or the ledger.
//!
//! Added only to errors, never to a passing step. Reading it sends the engine
//! nothing: the previous step's exit is what the audit already recorded, and
//! a probe answer the audit has not received yet is not waited for.

use crate::settle_exit::Exit;

/// Where the context starts in an error. A step that fails inside another
/// (`press` in its startup wait, `wait_for_import` in `wait_for_within`)
/// carries it once: [`append`] leaves an error that has it as it is.
pub const MARK: &str = " [in flight: ";

/// How the step before the failing one ended, as far as the settle audit
/// knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Previous {
    /// No settle audit: `IPTV_TEST_STABILITY_DIR` or `IPTV_TEST_SETTLE_AUDIT`
    /// is unset.
    AuditOff,
    /// The audit is on and no action has run yet.
    NoStep,
    /// The audit's classification of the last action (`settle_exit::exit_of`).
    /// `basis` is `probe_unread` when its probe was sent and its answer has
    /// not come yet: the failure does not wait for it.
    Ended {
        action: &'static str,
        exit: Exit,
        basis: &'static str,
    },
}

/// The basis of a step whose probe answer had not come when a later step
/// failed (the audit's row, written later, may still decide it).
pub const PROBE_UNREAD: &str = "probe_unread";

/// The context for a failure: `in_flight` is the ledger's names with their
/// counts, or `None` when the ledger is compiled out.
pub fn format(in_flight: Option<&[(String, usize)]>, previous: Previous) -> String {
    let work = match in_flight {
        None => "ledger off".to_owned(),
        Some([]) => "none".to_owned(),
        Some(held) => held
            .iter()
            .map(|(name, count)| format!("{name} ({count})"))
            .collect::<Vec<_>>()
            .join(", "),
    };
    let step = match previous {
        Previous::AuditOff => "settle audit off".to_owned(),
        Previous::NoStep => "none".to_owned(),
        Previous::Ended {
            action,
            exit,
            basis,
        } => format!("{action} ended {} ({basis})", exit.as_str()),
    };
    format!("{MARK}{work}; previous step: {step}]")
}

/// `err` with the context at its end, unless it already has it.
pub fn append(err: String, in_flight: Option<&[(String, usize)]>, previous: Previous) -> String {
    if err.contains(MARK) {
        return err;
    }
    let context = format(in_flight, previous);
    err + &context
}
