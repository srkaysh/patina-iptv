//! Produce a report from one source checkout and its reviewed round-one data.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::super::counts::{count_rows, root_call_rows};
use super::super::files::{app_sources_at, file_name, shipped, sources, store_file_sets};
use super::categories;
use super::measure;
use super::scan::{RootEntryEvidence, Scan};
use super::sites;
use super::source::Source;

pub(crate) fn write_report(root: &Path, round_one: &Path, output: &Path) -> std::io::Result<()> {
    let app_crate = root.join("crates/iptv-app");
    let (app_root, files) = app_sources_at(&app_crate);
    let stores = fs::read_to_string(round_one.join("converted-stores.tsv"))?;
    let needs = fs::read_to_string(round_one.join("converted-store-needs.tsv"))?;
    // Use the source revision's audit, which older merge bases do not have.
    let ledger = app_crate.join("tests/app/architecture-data/root-caller-ledger.tsv");
    let ledger = match fs::read_to_string(ledger) {
        Ok(ledger) => ledger,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    let root_entries = root_entry_evidence(&ledger);
    let stores = store_file_sets(&app_root, &files, &stores);
    let mut owned = BTreeMap::new();
    // Apply stores last so the presentation paths cannot erase their ownership.
    for (name, files) in &stores {
        owned.extend(
            files
                .pages
                .iter()
                .chain(&files.ports)
                .map(|path| (path, name.as_str())),
        );
    }
    for (name, files) in &stores {
        owned.extend(files.store.iter().map(|path| (path, name.as_str())));
    }
    let labels = needs
        .lines()
        .map(|line| {
            let [store, need, owner] = columns(line);
            ((store.to_owned(), need.to_owned()), owner.to_owned())
        })
        .collect();

    let counts = count_rows(&app_root, &files)?;
    let mut app = Vec::new();
    let mut sites = Vec::new();
    let mut size = BTreeMap::<String, usize>::new();
    for path in files {
        let file = file_name(&app_root, &path);
        let tree = file.split_once('/').map_or("crate", |(tree, _)| tree);
        let owner = owned.get(&file).copied().unwrap_or_else(|| {
            file.strip_prefix("root/")
                .and_then(|path| path.split(['/', '.']).next())
                .unwrap_or(tree)
        });
        let raw = fs::read_to_string(&path)?;
        sites.extend(root_call_rows(&file, &raw));
        if !file.ends_with("/tests.rs") {
            *size.entry(tree.to_owned()).or_default() += shipped(&raw).lines().count();
        }
        app.push(Source::parse(&file, owner, &raw));
    }
    let runtime = read_tree(&root.join("crates/iptv-runtime/src"), "", "runtime", true)?;
    let tests = read_tree(&app_crate.join("tests/app"), "tests/app/", "tests", false)?;
    let workflow = sites::analyze(&app);
    let scan = Scan::new(&app);
    let crossings = scan.crossings(&labels);
    let size = size
        .into_iter()
        .map(|(tree, count)| format!("{tree}\t{count}"))
        .collect();
    fs::create_dir_all(output)?;
    for (name, mut records) in [
        ("store-owners", stores.keys().cloned().collect()),
        ("crossings", crossings.rows()),
        ("playback-to-chooser", scan.playback_chooser_rows()),
        ("crossing-owner-evidence", crossings.owner_evidence_rows()),
        ("crossing-return-slots", crossings.return_rows()),
        ("root-functions", scan.root_rows(&root_entries)),
        ("screen-references", measure::screen_rows(&scan)),
        ("runtime-ports", measure::port_rows(&app)),
        ("runtime-state-accesses", measure::runtime_rows(&runtime)),
        ("wiring", measure::wiring_rows(&scan)),
        ("test-tiers", measure::test_rows(&app, &tests)),
        ("absent-stores", measure::absent_rows(&scan)),
        ("app-size", size),
        ("architecture-counts", counts),
        ("root-call-sites", sites),
        ("operation-roles", categories::roles(&app)),
        (
            "protocol-candidates",
            categories::candidates(&app, &runtime),
        ),
        ("workflow-sites", workflow.site_rows()),
        ("workflow-sites-unmapped", workflow.unmapped.clone()),
    ] {
        records.sort_unstable();
        records.dedup();
        let mut body = records.join("\n");
        if !body.is_empty() {
            body.push('\n');
        }
        fs::write(output.join(format!("{name}.tsv")), body)?;
    }
    Ok(())
}

pub(super) fn root_entry_evidence(ledger: &str) -> RootEntryEvidence<'_> {
    let mut entries = RootEntryEvidence::new();
    let mut lines = ledger.lines();
    if let Some(header) = lines.next() {
        let [file, operation, regime, action, callers, reason] = columns(header);
        assert_eq!(
            [file, operation, regime, action, reason],
            ["file", "operation", "window regime", "action", "reason"]
        );
        assert!(callers.starts_with("production callers at "));
    }
    for line in lines {
        let [file, operation, regime, action, _, reason] = columns(line);
        if regime == "both or lifecycle" && action == "restore one production entry" {
            assert!(
                file.starts_with("root/") && !operation.is_empty() && !reason.is_empty(),
                "invalid root entry evidence: {line}"
            );
            assert!(
                entries.insert((file, operation), reason).is_none(),
                "duplicate root entry evidence: {file} {operation}"
            );
        }
    }
    entries
}

fn columns<const N: usize>(line: &str) -> [&str; N] {
    line.split('\t')
        .collect::<Vec<_>>()
        .try_into()
        .unwrap_or_else(|_| panic!("expected {N} tab-separated columns in {line:?}"))
}

fn read_tree(
    root: &Path,
    prefix: &str,
    owner: &str,
    production: bool,
) -> std::io::Result<Vec<Source>> {
    let mut files = Vec::new();
    sources(root, &mut files);
    files.sort();
    files
        .into_iter()
        .filter_map(|path| {
            let file = file_name(root, &path);
            if production && (file.ends_with("/tests.rs") || file.ends_with("_tests.rs")) {
                return None;
            }
            Some(
                fs::read_to_string(&path)
                    .map(|raw| Source::parse(&format!("{prefix}{file}"), owner, &raw)),
            )
        })
        .collect()
}
