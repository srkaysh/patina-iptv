//! Raw threads and Tokio tasks outside the hooked wrappers.
//!
//! The scenario harness keeps a ledger of the off-engine work in flight
//! (`iptv_import::work_ledger`). Its coverage holds only while new work goes
//! through a hooked wrapper: the execution port (`Lane::push`, `Tasks::spawn`
//! and the rest), `workers::Pool`, the file writer, `NetClient`, or
//! `host::background`. A raw `std::thread::spawn`, `thread::Builder`,
//! `tokio::spawn` or `spawn_blocking` in iptv-app, iptv-runtime or iptv-net
//! starts work the ledger cannot see.
//!
//! The sites that exist today are listed per file in
//! `raw-spawn-sites.tsv` with the reason each is not hooked. The list can
//! only shrink: a file with more raw spawns than it lists fails, and so does
//! one with fewer, until the count is lowered (bless mode does that).

use std::collections::BTreeMap;

use super::*;

/// The wrappers themselves: the hooked implementations of the port and of
/// `host::background` start raw threads and tasks, and take the tokens.
const HOOKED_WRAPPERS: &[&str] = &[
    "crates/iptv-app/src/host/native.rs",
    "crates/iptv-runtime/src/native/execution.rs",
];

/// A source file only a test build compiles, by its path.
fn is_test_source(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "tests.rs"
        || name == "testing.rs"
        || name.ends_with("_tests.rs")
        || path.contains("/tests/")
        || path.contains("/testing/")
        || path.contains("/fakes/")
        || path.contains("/test_support/")
}

/// How many raw spawns `source` (shipped code, comments and test items
/// removed) starts.
fn raw_spawns(source: &str) -> usize {
    let source = shipped_in_place(source)
        .lines()
        .map(code_part)
        .collect::<Vec<_>>()
        .join("\n");
    let tokens: Vec<&str> = tokens(&source).collect();
    // Whether the statement the token at `at` is in is an import.
    let imported = |at: usize| {
        let start = tokens[..at]
            .iter()
            .rposition(|token| matches!(*token, ";" | "{" | "}"))
            .map_or(0, |end| end + 1);
        matches!(
            tokens
                .get(start..)
                .and_then(|rest| rest.iter().find(|t| **t != "pub")),
            Some(&"use")
        )
    };
    let mut count = 0;
    for (at, window) in tokens.windows(3).enumerate() {
        if imported(at) {
            continue;
        }
        let previous = at.checked_sub(1).map(|i| tokens[i]);
        let next = tokens.get(at + 3).copied();
        count += usize::from(match window {
            ["thread", "::", "spawn" | "Builder" | "scope"] => true,
            ["tokio", "::", "spawn"] => true,
            ["task", "::", "spawn" | "spawn_blocking" | "spawn_local"] => true,
            // A `JoinSet` spawns through a receiver of any name, so each one
            // made counts as the site that spawns on it.
            ["JoinSet", "::", "new" | "default" | "with_capacity"] => true,
            // A receiver that is a Tokio runtime or handle, not a port.
            ["rt" | "runtime" | "handle", ".", "spawn" | "spawn_blocking"] => next == Some("("),
            _ => false,
        });
        // A bare call to an imported `spawn_blocking` or `spawn_local`; a
        // method (`tasks.spawn_blocking(..)`, the hooked port) follows a `.`
        // and a definition follows `fn`.
        if let ["spawn_blocking" | "spawn_local", "(", _] = window
            && !matches!(previous, Some("." | "::" | "fn"))
        {
            count += 1;
        }
    }
    count
}

fn found() -> BTreeMap<String, usize> {
    let app = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = app.join("../..");
    let mut found = BTreeMap::new();
    for krate in ["iptv-app", "iptv-runtime", "iptv-net"] {
        let root = workspace.join("crates").join(krate).join("src");
        let mut files = Vec::new();
        sources(&root, &mut files);
        files.sort_unstable();
        for file in files {
            let name = file_name(&workspace, &file);
            if is_test_source(&name) || HOOKED_WRAPPERS.contains(&name.as_str()) {
                continue;
            }
            let count = raw_spawns(&std::fs::read_to_string(&file).unwrap());
            if count > 0 {
                found.insert(name, count);
            }
        }
    }
    found
}

fn listed() -> BTreeMap<&'static str, (usize, &'static str)> {
    RAW_SPAWN_SITES
        .iter()
        .map(|&(file, count, reason)| (file, (count, reason)))
        .collect()
}

#[test]
fn raw_threads_and_tasks_stay_inside_the_hooked_wrappers_or_the_reviewed_list() {
    let found = found();
    let listed = listed();
    let mut grown = Vec::new();
    let mut shrunk = Vec::new();
    for (file, &count) in &found {
        match listed.get(file.as_str()) {
            None => grown.push(format!("{file}: {count} new")),
            Some(&(allowed, _)) if count > allowed => {
                grown.push(format!("{file}: {count} against {allowed} listed"));
            }
            Some(&(allowed, _)) if count < allowed => {
                shrunk.push(format!("{file}: {count} against {allowed} listed"));
            }
            Some(_) => {}
        }
    }
    for (file, (allowed, _)) in &listed {
        if !found.contains_key(*file) {
            shrunk.push(format!("{file}: none against {allowed} listed"));
        }
    }
    assert!(
        grown.is_empty(),
        "raw thread or task spawns outside the hooked wrappers; the work ledger cannot see \
         them. Use the execution port (`Lane::push`, `Tasks::spawn`, `Tasks::spawn_blocking`), \
         `workers::Pool`, `host::background`, or add the file to raw-spawn-sites.tsv with a \
         reason it must stay raw: {grown:#?}"
    );
    if !shrunk.is_empty() && is_blessing() {
        let rows = |sites: &BTreeMap<&str, (usize, &str)>| {
            sites
                .iter()
                .map(|(file, (count, reason))| format!("{file}\t{count}\t{reason}"))
                .collect::<Vec<_>>()
        };
        let lowered: BTreeMap<&str, (usize, &str)> = listed
            .iter()
            .filter_map(|(&file, &(_, reason))| {
                found.get(file).map(|&count| (file, (count, reason)))
            })
            .collect();
        write_rows("raw-spawn-sites", rows(&listed), rows(&lowered));
    } else {
        assert!(
            shrunk.is_empty(),
            "fewer raw spawns than listed in raw-spawn-sites.tsv: lower the count or remove the \
             row (IPTV_ARCHITECTURE_BLESS=1 does it): {shrunk:#?}"
        );
    }
}

#[test]
fn every_raw_spawn_site_has_a_reason() {
    for (file, _, reason) in RAW_SPAWN_SITES.iter() {
        assert!(!reason.trim().is_empty(), "{file} needs a reason");
    }
}

#[test]
fn the_scanner_counts_what_it_claims_to() {
    let spawns = |source: &str| raw_spawns(source);
    assert_eq!(spawns("fn a() { std::thread::spawn(|| ()); }"), 1);
    assert_eq!(
        spawns("fn a() { let _ = std::thread::Builder::new().name(n).spawn(f); }"),
        1
    );
    assert_eq!(
        spawns("fn a() { tokio::spawn(async {}); tokio::task::spawn_blocking(f); }"),
        2
    );
    assert_eq!(
        spawns("use tokio::task::spawn_blocking;\nfn a() { spawn_blocking(f); }"),
        1
    );
    assert_eq!(
        spawns("fn a(rt: R) { rt.spawn(f); runtime.spawn_blocking(f); }"),
        2
    );
    assert_eq!(
        spawns("fn a() { tokio::task::spawn_local(f); drop(task::spawn_local(g)); }"),
        2
    );
    assert_eq!(
        spawns("fn a() { let mut set = tokio::task::JoinSet::new(); set.spawn(f); }"),
        1
    );
    assert_eq!(
        spawns("use tokio::task::JoinSet;\nfn a() { let mut set = JoinSet::new(); set.spawn(f); }"),
        1
    );
    // The hooked port, a definition, a comment and a test item are not raw.
    assert_eq!(
        spawns("fn a(t: T) { t.spawn(task); tasks.spawn_blocking(job); }"),
        0
    );
    assert_eq!(
        spawns("trait T { fn spawn_blocking(&self, work: Job); }"),
        0
    );
    assert_eq!(spawns("// std::thread::spawn(f)\nfn a() {}"), 0);
    assert_eq!(
        spawns("fn a() {}\n#[cfg(test)]\nmod tests {\n    fn t() { std::thread::spawn(f); }\n}\n"),
        0
    );
    assert!(is_test_source("crates/iptv-app/src/stores/sports/tests.rs"));
    assert!(is_test_source(
        "crates/iptv-runtime/src/cast/pairing_tests.rs"
    ));
    assert!(!is_test_source("crates/iptv-runtime/src/cast/pairing.rs"));
}
