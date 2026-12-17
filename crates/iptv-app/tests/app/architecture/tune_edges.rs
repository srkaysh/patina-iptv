//! The tune names nothing in `sports_*` (B5, the zero-check).
//!
//! `root/live_tune*` is the tune owner and sits below Sports. Owner decision 20
//! (2026-12-16): the tune names no `sports_*` module. Step B0 froze the ten
//! names it had (`coupling-next/step-b/plan.md`, section 6); each turning PR
//! deleted its entries, and BL (the tune's listener) deleted the last. This is
//! the closed form: the list of allowed names is gone, and a single reference
//! fails the test. What the tune needs from Sports arrives through the
//! listener the window registers at bind (`root/live_tune/listener.rs`), and
//! what Sports needs from the tune it asks for by path (`Driven`).
//!
//! The scan covers the code of the tune's files with line comments removed,
//! for `<module>::<item>` (any prefix path) and for `use` lines that import
//! a `sports_*` module. The modules are the `sports_*` children of `root/` on
//! disk, so a new Sports module is covered without editing this file.
//! Test-only references count, because the fixtures are scanned too.

use super::*;

/// The `sports_*` modules of `root/`, from the directory itself.
fn sports_modules() -> Vec<String> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/root");
    let modules: BTreeSet<String> = std::fs::read_dir(&src)
        .unwrap()
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            let stem = path.file_stem()?.to_str()?.to_owned();
            stem.starts_with("sports_").then_some(stem)
        })
        .collect();
    modules.into_iter().collect()
}

fn tune_files() -> Vec<PathBuf> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/root");
    let mut files = vec![src.join("live_tune.rs")];
    let mut nested: Vec<_> = std::fs::read_dir(src.join("live_tune"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .collect();
    nested.sort();
    files.extend(nested);
    files
}

/// Every `(module, item)` pair written as `module::item` in `text`.
fn sports_references(text: &str, modules: &[String]) -> BTreeSet<(String, String)> {
    let mut found = BTreeSet::new();
    for module in modules {
        let needle = format!("{module}::");
        for (at, _) in text.match_indices(&needle) {
            let before = text[..at].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let item: String = text[at + needle.len()..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !item.is_empty() {
                found.insert((module.clone(), item));
            }
        }
    }
    found
}

/// Whether `line` names `module` as a whole word.
fn names_module(line: &str, module: &str) -> bool {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    line.match_indices(module).any(|(at, _)| {
        !word(line[..at].chars().next_back()) && !word(line[at + module.len()..].chars().next())
    })
}

/// The first line of a `use ...;` statement (grouped or multi-line included)
/// that imports one of the Sports `modules`.
fn sports_import(text: &str, modules: &[String]) -> Option<String> {
    for statement in text.split(';') {
        // Indented too: a `use` inside a function or a module block.
        let is_use = statement.lines().any(|line| {
            ["use ", "pub use ", "pub(crate) use ", "pub(super) use "]
                .iter()
                .any(|head| line.trim_start().starts_with(head))
        });
        if is_use
            && let Some(line) = statement
                .lines()
                .find(|l| modules.iter().any(|m| names_module(l, m)))
        {
            return Some(line.trim().to_owned());
        }
    }
    None
}

#[test]
fn the_tune_names_nothing_in_sports() {
    let modules = sports_modules();
    // The scan is not vacuous: it knows the Sports modules and reads the
    // tune's files (`live_tune.rs` and its children).
    for expected in ["sports_tune", "sports_watch"] {
        assert!(
            modules.iter().any(|m| m == expected),
            "the scan lost `{expected}`: found {modules:?}"
        );
    }
    let files = tune_files();
    assert!(
        files.len() >= 4,
        "the tune's files were not found: {files:?}"
    );
    let mut found = BTreeSet::new();
    for file in files {
        let text = code(&file);
        if let Some(line) = sports_import(&text, &modules) {
            panic!(
                "{}: the tune imports a Sports module (`{line}`); the tune sits below Sports and names nothing in `sports_*` (a listener method carries the call)",
                file.display()
            );
        }
        found.extend(sports_references(&text, &modules));
    }
    assert!(
        found.is_empty(),
        "the tune names a Sports item (owner decision 20: the tune names nothing in `sports_*`; a `TuneListener` method carries the call): {found:?}"
    );
}

#[test]
fn the_edge_scan_finds_a_path_and_ignores_a_longer_name() {
    let modules = vec!["sports_tune".to_owned(), "sports_watch".to_owned()];
    let found = sports_references(
        "crate::root::sports_tune::retry(ui); not_sports_tune::x(); sports_watch::previous(ui, &k);",
        &modules,
    );
    let names: Vec<_> = found.iter().map(|(m, i)| format!("{m}::{i}")).collect();
    assert_eq!(names, ["sports_tune::retry", "sports_watch::previous"]);
}

#[test]
fn a_grouped_or_multi_line_import_of_a_sports_module_is_found() {
    let modules = vec!["sports_tune".to_owned(), "sports_watch".to_owned()];
    let import = |text| sports_import(text, &modules);
    assert!(import("use crate::root::sports_tune;").is_some());
    // Indented: inside a function or a module block.
    assert!(import("fn a() {\n    use crate::root::sports_watch as w").is_some());
    assert!(import("mod m {\n    pub(crate) use crate::root::sports_tune::x;\n}").is_some());
    assert!(import("fn a() {}\nuse crate::root::{\n    sports_tune as st,\n};").is_some());
    assert!(
        import("use crate::root::{\n    live_tune,\n    sports_watch::{previous},\n};").is_some()
    );
    assert!(import("use crate::root::live_tune;\nfn f() { sports_tune::retry(); }").is_none());
    // A longer name is not the module.
    assert!(import("use crate::playback::player::restore_after_sports_tune_stage;").is_none());
}
