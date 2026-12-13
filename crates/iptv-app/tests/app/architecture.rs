//! Source-scanning checks for the application's architecture and test harness.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

mod counts;
mod files;
mod host;
mod inventory;
mod league_literals;
mod lex;
mod limits;
mod lists;
mod paths;
mod round_two;
mod source;
mod stability;
mod stores;

use counts::*;
use files::*;
use host::standard_clock_reads;
use lex::*;
use limits::{struct_fields, ui_parameter_functions};
use lists::*;
use paths::*;
use source::*;

/// Count actual calls from shared fixtures as well as direct calls.
#[cfg(target_os = "linux")]
pub(crate) fn uncontrolled_starts(scenario: &str) -> usize {
    UNCONTROLLED_STARTS
        .binary_search_by_key(&scenario, |&(name, _)| name)
        .map_or(0, |i| UNCONTROLLED_STARTS[i].1)
}
