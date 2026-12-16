//! Source discovery shared by the application checks and coupling reporter.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(super) fn file_name(root: &Path, file: &Path) -> String {
    file.strip_prefix(root)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

/// Test harnesses can instantiate the application to exercise real host
/// adapters. Skip those modules when checking production dependencies.
pub(super) fn shipped(source: &str) -> String {
    strip_test_code(source, false)
}

/// Shipped code with every removed line left blank, so a line number in the
/// result is the line number in the file. It also drops other test-only
/// items (`#[cfg(test)] use`, `fn`, `impl`, ...), not just modules.
pub(super) fn shipped_in_place(source: &str) -> String {
    strip_test_code(source, true)
}

fn strip_test_code(source: &str, in_place: bool) -> String {
    let mut lines = source.lines().peekable();
    let mut result = String::new();
    while let Some(line) = lines.next() {
        let attribute = if in_place {
            code_part(line).trim()
        } else {
            line.trim()
        };
        if attribute.starts_with("#[cfg(") {
            let mut cfg = attribute.to_owned();
            let mut spanned = 0usize;
            while !cfg.ends_with(']') {
                let Some(continuation) = lines.next() else {
                    break;
                };
                spanned += 1;
                cfg.push_str(if in_place {
                    code_part(continuation).trim()
                } else {
                    continuation.trim()
                });
            }
            let test = if in_place {
                requires_test(&cfg)
            } else {
                cfg == "#[cfg(test)]" || cfg.starts_with("#[cfg(all(test,")
            };
            if test {
                if in_place {
                    // Blank lines, comments and further attributes between
                    // the gate and its item.
                    while lines.peek().is_some_and(|next| {
                        let next = next.trim_start();
                        next.is_empty() || next.starts_with("//") || next.starts_with("#[")
                    }) {
                        lines.next();
                        result.push('\n');
                    }
                }
                let item = lines.peek().is_some_and(|next| {
                    if in_place {
                        is_item_start(next.trim_start())
                    } else {
                        next.trim_start().starts_with("mod ")
                    }
                });
                if item {
                    result.push_str(&"\n".repeat(if in_place { spanned + 1 } else { 0 }));
                    let mut depth = 0isize;
                    let mut opened = false;
                    for line in lines.by_ref() {
                        let (open, close) = brace_counts(line, in_place);
                        depth += open as isize - close as isize;
                        opened |= open > 0;
                        if in_place {
                            result.push('\n');
                        }
                        let done = if in_place {
                            depth <= 0 && (opened || code_part(line).trim_end().ends_with(';'))
                        } else {
                            depth <= 0
                        };
                        if done {
                            break;
                        }
                    }
                    continue;
                }
            }
            result.push_str(&cfg);
            result.push('\n');
            if in_place {
                result.push_str(&"\n".repeat(spanned));
            }
            continue;
        }
        result.push_str(line);
        result.push('\n');
    }
    result
}

/// The line without a trailing `//` comment; `//` inside a string or char
/// literal is not one.
pub(super) fn code_part(line: &str) -> &str {
    let bytes = line.as_bytes();
    let (mut at, mut in_string) = (0usize, false);
    while at < bytes.len() {
        match bytes[at] {
            b'\\' if in_string => at += 1,
            b'"' => in_string = !in_string,
            // A quote in a char literal does not open a string.
            b'\'' if !in_string && bytes.get(at + 2) == Some(&b'\'') => at += 2,
            b'\'' if !in_string && bytes.get(at + 1) == Some(&b'\\') => {
                at += 2;
                while at < bytes.len() && bytes[at] != b'\'' {
                    at += 1;
                }
            }
            b'/' if !in_string && bytes.get(at + 1) == Some(&b'/') => return &line[..at],
            _ => {}
        }
        at += 1;
    }
    line
}

/// Whether a `#[cfg(..)]` attribute can only hold in a test build: `test`
/// itself, or an `all(..)` with `test` as one of its arguments.
pub(super) fn requires_test(cfg: &str) -> bool {
    let Some(inner) = cfg
        .strip_prefix("#[cfg(")
        .and_then(|rest| rest.strip_suffix(")]"))
    else {
        return false;
    };
    let inner = inner.trim();
    if inner == "test" {
        return true;
    }
    let Some(arguments) = inner
        .strip_prefix("all(")
        .and_then(|rest| rest.strip_suffix(')'))
    else {
        return false;
    };
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut parts = Vec::new();
    for (at, character) in arguments.char_indices() {
        match character {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&arguments[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&arguments[start..]);
    parts.iter().any(|part| part.trim() == "test")
}

/// Whether a line begins an item a `#[cfg(test)]` attribute can gate.
fn is_item_start(line: &str) -> bool {
    let mut line = line;
    if let Some(rest) = line.strip_prefix("pub") {
        line = match rest.strip_prefix('(') {
            Some(inner) => inner.split_once(')').map_or("", |(_, after)| after),
            None => rest,
        }
        .trim_start();
    }
    [
        "mod ", "use ", "fn ", "async ", "unsafe ", "extern ", "impl", "struct ", "enum ",
        "trait ", "type ", "const ", "static ",
    ]
    .iter()
    .any(|keyword| line.starts_with(keyword))
}

/// Braces on one line. The in-place mode skips braces in strings, chars and
/// comments; the original mode keeps its plain text count.
fn brace_counts(line: &str, tokens_only: bool) -> (usize, usize) {
    if tokens_only {
        let tokens = super::lex::rust_tokens(line);
        (
            tokens.iter().filter(|token| **token == "{").count(),
            tokens.iter().filter(|token| **token == "}").count(),
        )
    } else {
        (line.matches('{').count(), line.matches('}').count())
    }
}

pub(super) fn sources(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, files);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
}

pub(super) fn app_sources_at(crate_root: &Path) -> (PathBuf, Vec<PathBuf>) {
    let root = crate_root.join("src");
    let mut files = Vec::new();
    sources(&root, &mut files);
    // Keep reporting's source set in sync with the production ratchets.
    let test_dirs = [root.join("stores/fakes"), root.join("test_support")];
    files.retain(|path| {
        !test_dirs
            .iter()
            .any(|directory| path.starts_with(directory))
    });
    files.sort_unstable();
    (root, files)
}

pub(super) fn expand_owned_files(root: &Path, roots: &[&str]) -> BTreeSet<String> {
    let mut expanded = BTreeSet::new();
    for &entry in roots {
        expanded.insert(entry.to_owned());
        let stem = entry
            .strip_suffix("/mod.rs")
            .or_else(|| entry.strip_suffix(".rs"))
            .unwrap_or(entry);
        let child_dir = root.join(stem);
        if child_dir.is_dir() {
            let mut children = Vec::new();
            sources(&child_dir, &mut children);
            for child in children {
                let name = file_name(root, &child);
                if !name.ends_with("/tests.rs") {
                    expanded.insert(name);
                }
            }
        }
    }
    expanded
}

/// Files subject to each feature's store, page and live-port boundaries.
pub(super) struct StoreFiles {
    pub(super) store: BTreeSet<String>,
    pub(super) pages: BTreeSet<String>,
    pub(super) ports: BTreeSet<String>,
}

pub(super) fn store_file_sets(
    root: &Path,
    files: &[PathBuf],
    reviewed: &str,
) -> BTreeMap<String, StoreFiles> {
    let mut stores = BTreeMap::new();
    let expand = |paths: &str| {
        let paths: Vec<_> = paths.split(',').filter(|path| *path != "-").collect();
        expand_owned_files(root, &paths)
    };
    let mut previous = "";
    for row in reviewed.lines() {
        let columns: Vec<_> = row.split('\t').collect();
        let [name, store, pages, ports] = columns.as_slice() else {
            panic!("expected a store name, store, pages and ports in {row:?}");
        };
        assert!(
            previous < *name,
            "store rows must be strictly sorted by name"
        );
        previous = name;
        stores.insert(
            (*name).to_owned(),
            StoreFiles {
                store: expand(store),
                pages: expand(pages),
                ports: expand(ports),
            },
        );
    }
    let reviewed_files: BTreeSet<_> = stores
        .values()
        .flat_map(|files| files.store.iter().chain(&files.pages).chain(&files.ports))
        .cloned()
        .collect();
    for file in files {
        let relative = file_name(root, file);
        let Some(module) = relative.strip_prefix("stores/") else {
            continue;
        };
        let name = module
            .strip_suffix("/mod.rs")
            .or_else(|| module.strip_suffix(".rs"))
            .unwrap_or(module);
        if name.contains('/') || matches!(name, "ports" | "window") {
            continue;
        }
        // A reviewed entry can name the store after its feature, not its file.
        if reviewed_files.contains(&relative) {
            continue;
        }
        let conventional_files = |paths: &[String]| {
            let present: Vec<_> = paths
                .iter()
                .map(String::as_str)
                .filter(|path| root.join(path).is_file())
                .collect();
            let mut owned = expand_owned_files(root, &present);
            owned.retain(|path| !reviewed_files.contains(path));
            owned
        };
        let pages = conventional_files(&[
            format!("screens/{name}_view.rs"),
            format!("screens/{name}_view/mod.rs"),
            format!("library_ui/{name}_view.rs"),
            format!("library_ui/{name}_view/mod.rs"),
        ]);
        let ports = conventional_files(&[
            format!("shell/ports/{name}.rs"),
            format!("shell/ports/{name}/mod.rs"),
        ]);
        let previous = stores.insert(
            name.to_owned(),
            StoreFiles {
                store: expand_owned_files(root, &[&relative]),
                pages,
                ports,
            },
        );
        assert!(previous.is_none(), "ambiguous ownership for store {name}");
    }
    stores
}
