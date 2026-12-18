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

use std::collections::{BTreeMap, BTreeSet};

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

/// A path a `use` tree imports, and the name it binds.
type Import<'a> = (Vec<&'a str>, &'a str);

/// The paths a `use` tree imports, each with the name it binds: `a::{b, c as
/// d}` is `a::b` bound as `b` and `a::c` bound as `d`. `tokens` start after
/// the `use` keyword; `at` is left on the token that ends the tree.
fn use_tree<'a>(tokens: &[&'a str], at: &mut usize, prefix: &[&'a str], out: &mut Vec<Import<'a>>) {
    let mut path = prefix.to_vec();
    while let Some(&token) = tokens.get(*at) {
        match token {
            "{" => {
                *at += 1;
                while tokens.get(*at).is_some_and(|t| *t != "}" && *t != ";") {
                    use_tree(tokens, at, &path, out);
                    if tokens.get(*at) == Some(&",") {
                        *at += 1;
                    }
                }
                if tokens.get(*at) == Some(&"}") {
                    *at += 1;
                }
                return;
            }
            "::" => *at += 1,
            "*" => {
                *at += 1;
                return;
            }
            "," | "}" | ";" => return,
            word => {
                *at += 1;
                path.push(word);
                if tokens.get(*at) == Some(&"as") {
                    let bound = tokens.get(*at + 1).copied().unwrap_or(word);
                    *at += 2;
                    out.push((path, bound));
                    return;
                }
                if tokens.get(*at) != Some(&"::") {
                    out.push((path, word));
                    return;
                }
            }
        }
    }
}

/// Every import of a file: the token ranges of its `use` statements (the
/// `use` keyword to the `;`, nested trees included), and the paths they
/// import with the names they bind.
fn imports<'a>(tokens: &[&'a str]) -> (Vec<std::ops::Range<usize>>, Vec<Import<'a>>) {
    let (mut ranges, mut bound) = (Vec::new(), Vec::new());
    let mut at = 0;
    while at < tokens.len() {
        if tokens[at] != "use" {
            at += 1;
            continue;
        }
        let mut cursor = at + 1;
        use_tree(tokens, &mut cursor, &[], &mut bound);
        let end = tokens[at..]
            .iter()
            .position(|t| *t == ";")
            .map_or(tokens.len(), |n| at + n + 1);
        ranges.push(at..end);
        at = end;
    }
    (ranges, bound)
}

/// What a bare name imported from `std::thread`, `tokio` or `tokio::task`
/// starts: `spawn`, `spawn_blocking`, `spawn_local` and `thread::Builder`.
fn spawning_import(path: &[&str]) -> bool {
    let (Some(&last), Some(&parent)) = (path.last(), path.iter().rev().nth(1)) else {
        return false;
    };
    matches!(
        (parent, last),
        ("thread", "spawn" | "Builder" | "scope")
            | ("tokio", "spawn")
            | ("task", "spawn" | "spawn_blocking" | "spawn_local")
    )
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
    let (import_ranges, imported_paths) = imports(&tokens);
    let imported = |at: usize| import_ranges.iter().any(|range| range.contains(&at));
    // The names this file binds to a spawning function by `use`, renames
    // included: `use std::thread::spawn as go;` makes `go(..)` a spawn.
    let bound: BTreeSet<&str> = imported_paths
        .iter()
        .filter(|(path, _)| spawning_import(path))
        .map(|(_, name)| *name)
        .collect();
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
        // A bare call to an imported spawn function (or `Builder::new`); a
        // method (`tasks.spawn(..)`, the hooked port) follows a `.`, a path
        // already counted above follows a `::`, and a definition follows
        // `fn`.
        if !matches!(previous, Some("." | "::" | "fn")) {
            let name = window[0];
            let called = window[1] == "(" || (window[1] == "::" && window[2] == "new");
            let spawning = matches!(name, "spawn_blocking" | "spawn_local") && window[1] == "("
                || bound.contains(name) && called;
            count += usize::from(spawning);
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
    // A grouped import is one import, not a spawn site (and a call after it
    // is still exactly one).
    assert_eq!(spawns("use tokio::{task::spawn_blocking};"), 0);
    assert_eq!(
        spawns("use tokio::{task::spawn_blocking};\nfn a() { spawn_blocking(f); }"),
        1
    );
    assert_eq!(
        spawns("use std::{thread::{self, spawn}, time::Duration};"),
        0
    );
    assert_eq!(spawns("pub use std::thread::{spawn};"), 0);
    // An imported `spawn` is a raw spawn when it is called, however it is
    // imported and named; a method of that name is not.
    assert_eq!(
        spawns("use std::thread::spawn; fn a() { spawn(|| ()); }"),
        1
    );
    assert_eq!(spawns("use tokio::spawn; fn a() { spawn(async {}); }"), 1);
    assert_eq!(
        spawns("use tokio::task::{spawn, JoinHandle}; fn a() { spawn(async {}); }"),
        1
    );
    assert_eq!(
        spawns("use std::thread::spawn as go; fn a() { go(|| ()); go(|| ()); }"),
        2
    );
    assert_eq!(
        spawns("use std::thread::Builder; fn a() { let _ = Builder::new().spawn(f); }"),
        1
    );
    assert_eq!(
        spawns("use std::thread::spawn; fn a(t: T) { t.spawn(task); tasks.spawn(job); }"),
        0
    );
    assert_eq!(spawns("use my::pool::spawn; fn a() { spawn(job); }"), 0);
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
