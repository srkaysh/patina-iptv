//! Source counters shared by the application checks and coupling reporter.

//!
//! The per-tree and per-root-file counts are reported, not limited: the
//! coupling scanner writes them to `architecture-counts.tsv` for a PR's head
//! and merge base, and the coupling report shows the change. The architecture
//! tests only keep the trees where a count must stay at zero.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::files::{file_name, shipped};
use super::lex::{is_word, paths_from, rust_tokens, skip_balanced, tokens, without_line_comments};

/// Shipped functions taking an `Owner`, per tree.
pub(super) const OWNER_PARAMETERS: &str = "owner-parameters";
/// Shipped `root::` call sites, per tree. The `root` tree counts calls into
/// another root module.
pub(super) const ROOT_CALL_SITES: &str = "root-call-sites";
/// Shipped ambient `runtime()`, `schedule()` and `settings::` calls, per tree.
pub(super) const AMBIENT_SERVICE_CALLS: &str = "ambient-service-calls";
/// Runtime and settings references in drawing files of the feature trees and
/// the shell, per tree.
pub(super) const VIEW_RUNTIME_SETTINGS_REFS: &str = "view-runtime-settings-refs";
/// Public functions, per file under `root/`.
pub(super) const ROOT_PUBLIC_FUNCTIONS: &str = "root-public-functions";
/// Public functions that only forward to a store, per file under `root/`.
pub(super) const ROOT_FORWARDERS: &str = "root-forwarders";

/// The reported counts for one app source file, as `(measure, scope, count)`.
/// The scope is the file's tree, or the file itself for the root measures.
/// Test modules and `tests.rs` files count nothing.
pub(super) fn file_counts(file: &str, raw: &str) -> Vec<(&'static str, String, usize)> {
    if file.ends_with("/tests.rs") {
        return Vec::new();
    }
    let tree = top_level_tree(file);
    let source = shipped(&without_line_comments(raw));
    let root_calls = if tree == "root" {
        root_call_sites_excluding(&source, root_module_stem(file))
    } else {
        root_call_sites(&source)
    };
    let mut counts = vec![
        (
            OWNER_PARAMETERS,
            tree.to_owned(),
            owner_parameter_functions(&source),
        ),
        (ROOT_CALL_SITES, tree.to_owned(), root_calls),
        (
            AMBIENT_SERVICE_CALLS,
            tree.to_owned(),
            ambient_runtime_schedule_settings_calls(&source),
        ),
    ];
    if is_view_tree_file(file) && is_drawing_file(&source) {
        counts.push((
            VIEW_RUNTIME_SETTINGS_REFS,
            tree.to_owned(),
            page_runtime_or_settings_refs(&source, file).len(),
        ));
    }
    if file.starts_with("root/") {
        let raw = shipped(raw);
        counts.push((
            ROOT_PUBLIC_FUNCTIONS,
            file.to_owned(),
            store_public_functions(&raw),
        ));
        counts.push((
            ROOT_FORWARDERS,
            file.to_owned(),
            root_forwarder_functions(&raw),
        ));
    }
    counts
}

/// A file inside a feature tree's directory or the shell's.
fn is_view_tree_file(file: &str) -> bool {
    file.split_once('/')
        .is_some_and(|(dir, _)| FEATURE_TREES.contains(&dir) || dir == "shell")
}

/// `measure\tscope\tcount` rows for every app source file. Each tree has a
/// row for its measures, zero included, so a change shows against any base.
pub(super) fn count_rows(app_root: &Path, files: &[PathBuf]) -> std::io::Result<Vec<String>> {
    let mut totals = BTreeMap::<(&str, String), usize>::new();
    for &tree in ALL_TREES {
        for measure in [OWNER_PARAMETERS, ROOT_CALL_SITES, AMBIENT_SERVICE_CALLS] {
            totals.insert((measure, tree.to_owned()), 0);
        }
    }
    for tree in FEATURE_TREES.into_iter().chain(["shell"]) {
        totals.insert((VIEW_RUNTIME_SETTINGS_REFS, tree.to_owned()), 0);
    }
    for path in files {
        let file = file_name(app_root, path);
        let raw = std::fs::read_to_string(path)?;
        for (measure, scope, count) in file_counts(&file, &raw) {
            *totals.entry((measure, scope)).or_default() += count;
        }
    }
    Ok(totals
        .into_iter()
        .map(|((measure, scope), count)| format!("{measure}\t{scope}\t{count}"))
        .collect())
}

pub(super) const ALL_TREES: &[&str] = &[
    "crate",
    "guide",
    "host",
    "kit",
    "library_ui",
    "playback",
    "root",
    "screens",
    "shell",
    "stores",
    "wiring",
];

pub(super) fn top_level_tree(file: &str) -> &'static str {
    if let Some((dir, _)) = file.split_once('/') {
        ALL_TREES
            .iter()
            .copied()
            .find(|&tree| tree != "crate" && tree == dir)
            .unwrap_or_else(|| {
                panic!(
                    "unregistered top-level directory `{dir}` for `{file}`; register it in ALL_TREES"
                )
            })
    } else {
        let stem = file.strip_suffix(".rs").unwrap_or(file);
        ALL_TREES
            .iter()
            .copied()
            .find(|&tree| tree != "crate" && tree == stem)
            .unwrap_or("crate")
    }
}

pub(super) const FEATURE_TREES: [&str; 4] = ["guide", "playback", "library_ui", "screens"];

pub(super) fn parameter_type_functions(
    source: &str,
    target_type: &str,
    allow_any_path: bool,
) -> usize {
    let tokens: Vec<_> = tokens(source).collect();
    let mut count = 0usize;
    let mut i = 0usize;
    while i < tokens.len() {
        if tokens[i] != "fn" {
            i += 1;
            continue;
        }
        // Require a function name identifier (excludes `fn(Ui)` pointer types).
        let Some(&name) = tokens.get(i + 1) else {
            break;
        };
        if !name.chars().next().is_some_and(is_word) {
            i += 1;
            continue;
        }
        i += 2;
        if tokens.get(i) == Some(&"<") {
            let mut angle = 0usize;
            while i < tokens.len() {
                match tokens[i] {
                    "<" => angle += 1,
                    ">" if tokens.get(i.saturating_sub(1)) != Some(&"-") => {
                        angle -= 1;
                        if angle == 0 {
                            i += 1;
                            break;
                        }
                    }
                    ";" | "{" => break,
                    _ => {}
                }
                i += 1;
            }
        }
        if tokens.get(i) != Some(&"(") {
            continue;
        }
        let mut paren = 0usize;
        let mut angle = 0usize;
        let mut takes_target = false;
        while i < tokens.len() {
            match tokens[i] {
                "(" => paren += 1,
                ")" => {
                    paren -= 1;
                    if paren == 0 {
                        i += 1;
                        break;
                    }
                }
                "<" if paren == 1 => angle += 1,
                ">" if paren == 1 => angle = angle.saturating_sub(1),
                ":" if paren == 1 && angle == 0 => {
                    let mut j = i + 1;
                    if tokens.get(j) == Some(&"&") {
                        j += 1;
                        if tokens.get(j) == Some(&"'") {
                            j += 2;
                        }
                        if tokens.get(j) == Some(&"mut") {
                            j += 1;
                        }
                    }
                    if allow_any_path {
                        if tokens.get(j) == Some(&"::") {
                            j += 1;
                        }
                        while tokens
                            .get(j)
                            .is_some_and(|t| t.chars().next().is_some_and(is_word))
                            && tokens.get(j + 1) == Some(&"::")
                        {
                            j += 2;
                        }
                    } else {
                        while matches!(tokens.get(j), Some(&"crate" | &"super"))
                            && tokens.get(j + 1) == Some(&"::")
                        {
                            j += 2;
                        }
                    }
                    if tokens.get(j) == Some(&target_type)
                        && matches!(tokens.get(j + 1), Some(&"," | &")"))
                    {
                        takes_target = true;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        if takes_target {
            count += 1;
        }
    }
    count
}

pub(super) fn owner_parameter_functions(source: &str) -> usize {
    parameter_type_functions(source, "Owner", true)
}

pub(super) fn root_call_sites(source: &str) -> usize {
    root_call_sites_excluding(source, None)
}

pub(super) fn root_module_stem(file: &str) -> Option<&str> {
    let rest = file.strip_prefix("root/")?;
    let stem = rest.split('/').next()?;
    let stem = stem.strip_suffix(".rs").unwrap_or(stem);
    (stem != "mod").then_some(stem)
}

pub(super) fn root_call_sites_excluding(source: &str, own_root_module: Option<&str>) -> usize {
    let mut count = 0;
    visit_root_calls(source, own_root_module, |_, same_feature| {
        count += usize::from(!same_feature);
    });
    count
}

// Keep the original token counter's scope, including turbofish calls. Same-feature
// calls are useful for review but do not contribute to the historical totals.
fn visit_root_calls(
    source: &str,
    own_root_module: Option<&str>,
    mut visit: impl FnMut(&[&str], bool),
) {
    let tokens: Vec<_> = tokens(source).collect();
    let mut i = 0usize;
    while i < tokens.len() {
        if tokens[i] == "root" && tokens.get(i + 1) == Some(&"::") {
            let target_module = tokens.get(i + 2).copied();
            let mut j = i + 2;
            let mut end = j;
            while tokens
                .get(j)
                .is_some_and(|t| t.chars().next().is_some_and(is_word))
            {
                j += 1;
                end = j;
                if tokens.get(j) == Some(&"::") {
                    j += 1;
                    if tokens.get(j) == Some(&"<") {
                        let mut angle = 0usize;
                        while j < tokens.len() {
                            match tokens[j] {
                                "<" => angle += 1,
                                ">" if tokens.get(j.saturating_sub(1)) != Some(&"-") => {
                                    angle -= 1;
                                    if angle == 0 {
                                        j += 1;
                                        break;
                                    }
                                }
                                ";" | "{" => break,
                                _ => {}
                            }
                            j += 1;
                        }
                        break;
                    }
                } else {
                    break;
                }
            }
            if tokens.get(j) == Some(&"(") {
                let same_root_file = own_root_module
                    .is_some_and(|own| target_module == Some(own) || target_module == Some("self"));
                visit(&tokens[i..end], same_root_file);
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
}

pub(super) fn root_call_rows(file: &str, raw: &str) -> Vec<String> {
    if file.ends_with("/tests.rs") || !raw.contains("root") {
        return Vec::new();
    }
    let source = shipped(&without_line_comments(raw));
    let mut sites = BTreeMap::new();
    let own = root_module_stem(file);
    visit_root_calls(&source, own, |path, same| {
        let relation = if same {
            "same"
        } else if top_level_tree(file) == "root" {
            "lateral"
        } else {
            "outside"
        };
        *sites.entry((path.concat(), relation)).or_insert(0usize) += 1;
    });
    sites
        .into_iter()
        .map(|((symbol, relation), n)| format!("{file}\t{symbol}\t{relation}\t{n}"))
        .collect()
}

pub(super) fn ambient_runtime_schedule_settings_calls(source: &str) -> usize {
    let tokens = rust_tokens(source);
    let mut count = 0usize;
    for (i, &tok) in tokens.iter().enumerate() {
        if matches!(tok, "runtime" | "schedule")
            && tokens.get(i + 1) == Some(&"(")
            && tokens.get(i + 2) == Some(&")")
            && tokens.get(i.saturating_sub(1)) != Some(&".")
            && tokens.get(i.saturating_sub(1)) != Some(&"fn")
        {
            count += 1;
        }
        if matches!(tok, "settings" | "settings_wiring")
            && tokens.get(i + 1) == Some(&"::")
            && tokens
                .get(i + 2)
                .is_some_and(|member| member.chars().next().is_some_and(is_word))
        {
            count += 1;
        }
    }
    count
}

/// Resolve both `crate::...` and relative `super::...` paths to crate-rooted
/// module paths (including intra-tree `super::sibling` references).
pub(super) fn resolved_paths(source: &str, file: &str) -> BTreeSet<Vec<String>> {
    let mut resolved = BTreeSet::new();
    for path in paths_from(source, "crate") {
        resolved.insert(path.into_iter().map(str::to_owned).collect());
    }
    let module_parts: Vec<&str> = file
        .strip_suffix("/mod.rs")
        .or_else(|| file.strip_suffix(".rs"))
        .unwrap_or(file)
        .split('/')
        .collect();
    for path in paths_from(source, "super") {
        let parents = path.iter().take_while(|part| **part == "super").count() + 1;
        let tail = &path[parents - 1..];
        if tail.is_empty() {
            continue;
        }
        let keep = module_parts.len().saturating_sub(parents);
        let mut full: Vec<String> = module_parts[..keep]
            .iter()
            .map(|part| (*part).to_owned())
            .collect();
        full.extend(tail.iter().map(|part| (*part).to_owned()));
        resolved.insert(full);
    }
    resolved
}

pub(super) fn ambient_service_calls(source: &str, file: &str) -> Vec<String> {
    let mut violations = Vec::new();
    for path in resolved_paths(source, file) {
        let first = path.first().map(String::as_str);
        let second = path.get(1).map(String::as_str);
        if first == Some("wiring")
            && matches!(
                second,
                Some("runtime_owner" | "settings" | "settings_wiring" | "data" | "*") | None
            )
        {
            violations.push(format!("crate::{}", path.join("::")));
        } else if first == Some("schedule") {
            violations.push("crate::schedule".to_owned());
        }
    }
    let tokens = rust_tokens(source);
    for (i, &tok) in tokens.iter().enumerate() {
        if matches!(tok, "runtime" | "schedule")
            && tokens.get(i + 1) == Some(&"(")
            && tokens.get(i + 2) == Some(&")")
            && tokens.get(i.saturating_sub(1)) != Some(&".")
            && tokens.get(i.saturating_sub(1)) != Some(&"fn")
        {
            violations.push(format!("{tok}()"));
        }
        if matches!(tok, "settings" | "settings_wiring")
            && tokens.get(i + 1) == Some(&"::")
            && let Some(&member) = tokens.get(i + 2)
        {
            violations.push(format!("{tok}::{member}"));
        }
    }
    violations
}

/// `ambient_service_calls` plus the schedule-reading clock. A converted store or port is
/// handed the time; a page may still read it (`clock`), so pages use the plain check.
pub(super) fn store_ambient_service_calls(source: &str, file: &str) -> Vec<String> {
    let mut violations = ambient_service_calls(source, file);
    for path in resolved_paths(source, file) {
        if path.first().map(String::as_str) == Some("wiring")
            && path.get(1).map(String::as_str) == Some("schedule_clock")
        {
            violations.push(format!("crate::{}", path.join("::")));
        }
    }
    violations
}

pub(super) fn page_runtime_or_settings_refs(source: &str, file: &str) -> Vec<String> {
    let mut violations = ambient_service_calls(source, file);
    let tokens = rust_tokens(source);
    for (i, &tok) in tokens.iter().enumerate() {
        let is_enum_variant = i >= 2
            && tokens[i - 1] == "::"
            && tokens[i - 2].chars().next().is_some_and(char::is_uppercase);
        if matches!(tok, "iptv_runtime" | "iptv_settings")
            || (matches!(tok, "Runtime" | "Settings")
                && tokens.get(i.saturating_sub(1)) != Some(&"fn")
                && !is_enum_variant)
        {
            violations.push(tok.to_owned());
        }
    }
    violations
}

pub(super) fn is_drawing_file(source: &str) -> bool {
    let tokens = rust_tokens(source);
    for (i, &tok) in tokens.iter().enumerate() {
        if matches!(tok, "IntoElement" | "AnyElement") {
            return true;
        }
        if tok == "View"
            && tokens.get(i.saturating_sub(1)) == Some(&">")
            && tokens.get(i.saturating_sub(2)) == Some(&"-")
        {
            return true;
        }
        if matches!(tok, "view" | "text" | "when")
            && tokens.get(i + 1) == Some(&"(")
            && !matches!(tokens.get(i.saturating_sub(1)), Some(&"::" | &"."))
        {
            return true;
        }
    }
    false
}

fn local_enum_variants<'a>(tokens: &[&'a str]) -> BTreeMap<&'a str, Vec<&'a str>> {
    let mut local_enums: BTreeMap<&'a str, Vec<&'a str>> = BTreeMap::new();
    let mut idx = 0usize;
    while idx + 2 < tokens.len() {
        if tokens[idx] == "enum" && tokens[idx + 1].chars().next().is_some_and(is_word) {
            let enum_name = tokens[idx + 1];
            let mut j = skip_balanced(tokens, idx + 2, "<", ">");
            while j < tokens.len() && !matches!(tokens[j], "{" | ";") {
                j += 1;
            }
            if tokens.get(j) == Some(&"{") {
                let end = skip_balanced(tokens, j, "{", "}");
                let mut variants = Vec::new();
                let mut k = j + 1;
                while k < end.saturating_sub(1) {
                    if tokens[k] == "#" && tokens.get(k + 1) == Some(&"[") {
                        k = skip_balanced(tokens, k + 1, "[", "]");
                        continue;
                    }
                    if tokens[k].chars().next().is_some_and(is_word) {
                        variants.push(tokens[k]);
                        k += 1;
                        let mut d = 0usize;
                        while k < end.saturating_sub(1) {
                            match tokens[k] {
                                "(" | "{" | "[" => d += 1,
                                ")" | "}" | "]" => d = d.saturating_sub(1),
                                "," if d == 0 => {
                                    k += 1;
                                    break;
                                }
                                _ => {}
                            }
                            k += 1;
                        }
                        continue;
                    }
                    k += 1;
                }
                if !variants.is_empty() {
                    local_enums.insert(enum_name, variants);
                }
                idx = end;
                continue;
            }
        }
        idx += 1;
    }
    local_enums
}

pub(super) fn store_public_functions(source: &str) -> usize {
    let tokens = rust_tokens(source);
    let local_enums = local_enum_variants(&tokens);
    let mut count = 0usize;
    let mut i = 0usize;
    while i < tokens.len() {
        if tokens[i] != "pub" {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        if tokens.get(j) == Some(&"(") {
            let mut depth = 1usize;
            j += 1;
            while j < tokens.len() && depth > 0 {
                match tokens[j] {
                    "(" => depth += 1,
                    ")" => depth -= 1,
                    _ => {}
                }
                j += 1;
            }
        }
        while let Some(&qual) = tokens.get(j) {
            if matches!(qual, "const" | "async" | "unsafe") {
                j += 1;
            } else if qual == "extern" {
                j += 1;
                if tokens.get(j) == Some(&"\"\"") {
                    j += 1;
                }
            } else {
                break;
            }
        }
        if tokens.get(j) == Some(&"fn")
            && tokens
                .get(j + 1)
                .is_some_and(|name| name.chars().next().is_some_and(is_word))
        {
            let mut k = skip_balanced(&tokens, j + 2, "<", ">");
            let mut enum_variant_sum = 0usize;
            if tokens.get(k) == Some(&"(") {
                let end = skip_balanced(&tokens, k, "(", ")");
                let mut p = k + 1;
                let mut depth = 0usize;
                let mut seen_enums = BTreeSet::new();
                while p < end.saturating_sub(1) {
                    match tokens[p] {
                        "(" | "<" | "[" | "{" => depth += 1,
                        ")" | "]" | "}" => depth = depth.saturating_sub(1),
                        ">" if tokens.get(p.saturating_sub(1)) != Some(&"-") => {
                            depth = depth.saturating_sub(1);
                        }
                        ":" if depth == 0 => {
                            let mut t = p + 1;
                            if tokens.get(t) == Some(&"&") {
                                t += 1;
                                if tokens.get(t) == Some(&"'") {
                                    t += 2;
                                }
                                if tokens.get(t) == Some(&"mut") {
                                    t += 1;
                                }
                            }
                            while tokens
                                .get(t)
                                .is_some_and(|w| w.chars().next().is_some_and(is_word))
                                && tokens.get(t + 1) == Some(&"::")
                            {
                                t += 2;
                            }
                            if let Some(&ty_name) = tokens.get(t)
                                && matches!(tokens.get(t + 1), Some(&"," | &")"))
                                && let Some(variants) = local_enums.get(ty_name)
                                && seen_enums.insert(ty_name)
                            {
                                enum_variant_sum += variants.len();
                            }
                        }
                        _ => {}
                    }
                    p += 1;
                }
                k = end;
            }
            count += enum_variant_sum.max(1);
            i = k;
            continue;
        }
        i += 1;
    }
    count
}

/// Counts shipped `pub` / `pub(crate)` functions in a `src/root/*.rs` file
/// that only look up the window's store and forward to it (no cross-store
/// coordination, no `crate::` calls, no `effect`, no `match`/`for`).
pub(super) fn root_forwarder_functions(raw_source: &str) -> usize {
    let tokens = rust_tokens(raw_source);
    let mut count = 0usize;
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    while i < tokens.len() {
        match tokens[i] {
            "{" => {
                brace_depth += 1;
                i += 1;
                continue;
            }
            "}" => {
                brace_depth = brace_depth.saturating_sub(1);
                i += 1;
                continue;
            }
            _ => {}
        }
        if brace_depth == 0 && tokens[i] == "pub" {
            let mut j = i + 1;
            if tokens.get(j) == Some(&"(") {
                j = skip_balanced(&tokens, j, "(", ")");
            }
            while matches!(tokens.get(j).copied(), Some("async" | "const" | "unsafe")) {
                j += 1;
            }
            if tokens.get(j) == Some(&"fn") {
                while j < tokens.len() && !matches!(tokens[j], "{" | ";") {
                    j += 1;
                }
                if tokens.get(j) == Some(&"{") {
                    let end = skip_balanced(&tokens, j, "{", "}");
                    let body = &tokens[j + 1..end.saturating_sub(1)];
                    let looks_up_store = body.windows(2).any(|w| {
                        (w[0] == "store" && w[1] == "(") || (w[0] == "WindowSet" && w[1] == "::")
                    });
                    let has_coordination = body.iter().any(|&t| {
                        matches!(t, "crate" | "effect" | "match" | "for" | "while" | "loop")
                            || t.ends_with("Hooks")
                            || t.starts_with("Live")
                    });
                    if looks_up_store && !has_coordination {
                        count += 1;
                    }
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    count
}
