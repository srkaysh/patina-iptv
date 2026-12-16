//! Step B0: the tune's calls into Sports, frozen.
//!
//! `root/live_tune*` is the tune owner. Owner decision 20 (2026-12-16): the
//! tune names nothing in `sports_*`. Today it names seven items, listed with
//! the PR that turns each around (`coupling-next/step-b/plan.md`, section 6).
//! This test pins that exact list: a new reference fails it (stop condition 9),
//! and each turning PR deletes its entries here, until B5 leaves the list
//! empty and replaces this test with the zero-check.
//!
//! It scans the code of the tune's files with line comments removed, for
//! `sports_tune::<item>` and `sports_watch::<item>` (any prefix path), and for
//! `use` lines that import either module. Test-only references count (the
//! first entry is one), because the fixtures are on the list too.

use super::*;

/// (module, item, the PR that turns it around).
const FROZEN: &[(&str, &str, &str)] = &[
    ("sports_tune", "drop_work", "BL"),
    ("sports_tune", "provide", "BL (test-only today)"),
    ("sports_tune", "retry", "S4"),
    ("sports_tune", "staged_on_main", "B3"),
    ("sports_tune", "wake_deferred_tile_prompts", "BL"),
    ("sports_watch", "on_outcome", "BL"),
    ("sports_watch", "previous", "BL"),
];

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
fn sports_references(text: &str) -> BTreeSet<(String, String)> {
    let mut found = BTreeSet::new();
    for module in ["sports_tune", "sports_watch"] {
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
                found.insert((module.to_owned(), item));
            }
        }
    }
    found
}

#[test]
fn the_tune_names_exactly_these_sports_items() {
    let mut found = BTreeSet::new();
    for file in tune_files() {
        let text = code(&file);
        for line in text.lines() {
            let trimmed = line.trim_start();
            assert!(
                !(trimmed.starts_with("use ")
                    && (trimmed.contains("sports_tune") || trimmed.contains("sports_watch"))),
                "{}: the tune imports a Sports module ({trimmed}); name the item by path or add it to FROZEN with its turning PR",
                file.display()
            );
        }
        found.extend(sports_references(&text));
    }
    let frozen: BTreeSet<_> = FROZEN
        .iter()
        .map(|(module, item, _)| ((*module).to_owned(), (*item).to_owned()))
        .collect();
    let new: Vec<_> = found.difference(&frozen).collect();
    let gone: Vec<_> = frozen.difference(&found).collect();
    assert!(
        new.is_empty(),
        "the tune names a Sports item that is not frozen (stop condition 9): {new:?}"
    );
    assert!(
        gone.is_empty(),
        "a frozen edge is gone: remove it from FROZEN (this is its turning PR's change): {gone:?}"
    );
}

#[test]
fn the_edge_scan_finds_a_path_and_ignores_a_longer_name() {
    let found = sports_references(
        "crate::root::sports_tune::retry(ui); not_sports_tune::x(); sports_watch::previous(ui, &k);",
    );
    let names: Vec<_> = found.iter().map(|(m, i)| format!("{m}::{i}")).collect();
    assert_eq!(names, ["sports_tune::retry", "sports_watch::previous"]);
}
