//! Zero-checks over a named API list.
//!
//! A refactor that removes a call path from a tree locks it with one
//! [`Zero`]: the names that may no longer be referenced, the trees where that
//! holds, and where each name is still expected, so a renamed API cannot make
//! the check pass for nothing. References are found in shipped code only
//! (test modules and test files are stripped), through `use` aliases, groups,
//! globs, module aliases, `self`/`super` paths and re-exports, so moving a
//! call to a sibling file or renaming it on import does not hide it.
//!
//! Name forms:
//! - `crate::root::sports_tune::retry`: a path (a function, a type, a method
//!   as `Type::method`, or a whole module). It matches that path and anything
//!   below it, however it is spelled in the file.
//! - `LiveTuneEpoch`: an identifier (a type or function name), matched
//!   wherever it appears as a token, imports included.
//! - `.release_stage`: a method name, matched as `.release_stage(` or
//!   `.release_stage::<..>(`. Receiver types are not known, so name a method
//!   that is unique enough.
//!
//! What it cannot see: a path built by a macro, a path in a string, glob
//! re-exports of something below a banned path, and a method call whose name
//! was not listed. A glob import of a banned module's parent counts only when
//! the banned name is then used bare.

use super::*;

/// One shipped file: its path under `src/` and its text.
pub(super) struct Source {
    pub(super) name: String,
    pub(super) text: String,
}

/// A banned name and the trees where it is still expected to be referenced.
pub(super) struct Named<'a> {
    pub(super) api: &'a str,
    /// Trees or files (relative to `src/`, `dir/**` or `dir/file.rs`) where
    /// this name must still match at least once: the positive control.
    pub(super) expected_in: &'a [&'a str],
}

/// No reference to any of `names` in `scope`.
pub(super) struct Zero<'a> {
    /// What this locks, for the failure message.
    pub(super) label: &'a str,
    /// Trees or files (relative to `src/`) where the names must not appear.
    pub(super) scope: &'a [&'a str],
    pub(super) names: &'a [Named<'a>],
}

/// Runs the check over the shipped tree and panics with every violation.
/// The owner PRs call this from their own `#[test]`.
#[allow(dead_code)] // first used by the owner PRs that lock a removed path
pub(super) fn assert_zero(zero: &Zero) {
    let (root, files) = app_sources();
    let sources: Vec<Source> = files
        .iter()
        .map(|file| Source {
            name: file_name(&root, file),
            text: std::fs::read_to_string(file).unwrap(),
        })
        .collect();
    if let Err(message) = zero_references(&sources, zero) {
        panic!("{message}");
    }
}

/// `Ok` when no name is referenced in scope and every positive control holds.
pub(super) fn zero_references(sources: &[Source], zero: &Zero) -> Result<(), String> {
    let files: Vec<File> = sources
        .iter()
        .filter(|source| !is_test_source(&source.name))
        .map(File::parse)
        .collect();
    let modules: BTreeSet<Vec<String>> = files.iter().map(|file| file.module.clone()).collect();
    let mut problems = Vec::new();
    for named in zero.names {
        if named.expected_in.is_empty() {
            problems.push(format!(
                "`{}` has no positive control: say where it is still referenced (`expected_in`)",
                named.api
            ));
            continue;
        }
        if named
            .expected_in
            .iter()
            .any(|tree| zero.scope.iter().any(|scope| overlaps(tree, scope)))
        {
            problems.push(format!(
                "`{}`: the positive control trees overlap the zero scope of {}",
                named.api, zero.label
            ));
            continue;
        }
        let matcher = Matcher::new(named.api, &files, &modules);
        let mut seen = BTreeSet::new();
        for file in &files {
            if !zero.scope.iter().any(|tree| in_tree(&file.name, tree)) {
                continue;
            }
            for hit in matcher.hits(file) {
                if seen.insert((file.name.clone(), hit.line, hit.how)) {
                    problems.push(format!(
                        "{}:{}: `{}` is referenced ({}), but {} allows no reference here",
                        file.name, hit.line, named.api, hit.how, zero.label
                    ));
                }
            }
        }
        let control = files
            .iter()
            .filter(|file| {
                named
                    .expected_in
                    .iter()
                    .any(|tree| in_tree(&file.name, tree))
            })
            .map(|file| matcher.hits(file).len())
            .sum::<usize>();
        if control == 0 {
            problems.push(format!(
                "`{}`: positive control failed, no reference in {:?}; was it renamed or moved? \
                 Update the name or `expected_in`, or the zero-check proves nothing",
                named.api, named.expected_in
            ));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

fn is_test_source(name: &str) -> bool {
    name.split('/')
        .any(|part| matches!(part, "tests" | "fakes" | "test_support"))
        || name.ends_with("/tests.rs")
        || name.ends_with("_tests.rs")
        || name == "tests.rs"
}

fn in_tree(name: &str, tree: &str) -> bool {
    let tree = tree
        .strip_suffix("/**")
        .unwrap_or(tree)
        .trim_end_matches('/');
    tree == "**"
        || tree.is_empty()
        || name == tree
        || name.strip_suffix(".rs") == Some(tree)
        || name.starts_with(&format!("{tree}/"))
}

fn overlaps(left: &str, right: &str) -> bool {
    let strip = |tree: &str| {
        tree.strip_suffix("/**")
            .unwrap_or(tree)
            .trim_end_matches('/')
            .trim_end_matches(".rs")
            .to_owned()
    };
    let (left, right) = (strip(left), strip(right));
    left == "**"
        || right == "**"
        || left == right
        || left.starts_with(&format!("{right}/"))
        || right.starts_with(&format!("{left}/"))
}

struct Tok {
    text: String,
    line: usize,
}

/// One `use` leaf: the name it binds and the path it names.
struct Leaf {
    /// Absolute when the first segment resolved, else as written.
    path: Vec<String>,
    /// The bound name; `None` for a glob.
    bind: Option<String>,
    public: bool,
    line: usize,
}

struct File {
    name: String,
    module: Vec<String>,
    toks: Vec<Tok>,
    /// Token ranges of `use` statements.
    use_spans: Vec<(usize, usize)>,
    /// Raw (unabsolutized) leaves; resolved against the module set later.
    raw_leaves: Vec<RawLeaf>,
}

struct RawLeaf {
    path: Vec<String>,
    bind: Option<String>,
    public: bool,
    line: usize,
}

fn module_of(name: &str) -> Vec<String> {
    let stem = name.strip_suffix(".rs").unwrap_or(name);
    let mut parts: Vec<String> = vec!["crate".to_owned()];
    for part in stem.split('/') {
        if part != "mod" {
            parts.push(part.to_owned());
        }
    }
    if matches!(stem, "lib" | "main") {
        parts.truncate(1);
    }
    parts
}

fn is_ident(token: &str) -> bool {
    token
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
}

impl File {
    fn parse(source: &Source) -> File {
        let text = shipped(&source.text);
        let raw = rust_tokens(&text);
        let base = text.as_ptr() as usize;
        let mut toks = Vec::with_capacity(raw.len());
        let mut at = 0usize;
        for token in raw {
            let start = token.as_ptr() as usize;
            if start >= base && start <= base + text.len() {
                at = start - base;
            }
            toks.push(Tok {
                text: token.to_owned(),
                line: text[..at].matches('\n').count() + 1,
            });
        }
        let mut use_spans = Vec::new();
        let mut raw_leaves = Vec::new();
        let mut i = 0;
        while i < toks.len() {
            let after_item = i == 0
                || matches!(
                    toks[i - 1].text.as_str(),
                    ";" | "{" | "}" | "]" | ")" | "pub"
                );
            if toks[i].text == "use" && after_item {
                let public = i > 0
                    && (toks[i - 1].text == "pub"
                        || (toks[i - 1].text == ")"
                            && toks[..i].iter().rev().take(6).any(|t| t.text == "pub")));
                let start = i;
                i += 1;
                let mut leaves = Vec::new();
                use_tree(&toks, &mut i, &[], &mut leaves);
                while i < toks.len() && toks[i].text != ";" {
                    i += 1;
                }
                for (path, bind, line) in leaves {
                    raw_leaves.push(RawLeaf {
                        path,
                        bind,
                        public,
                        line,
                    });
                }
                use_spans.push((start, i));
            }
            i += 1;
        }
        File {
            name: source.name.clone(),
            module: module_of(&source.name),
            toks,
            use_spans,
            raw_leaves,
        }
    }

    fn in_use(&self, index: usize) -> bool {
        self.use_spans
            .iter()
            .any(|(start, end)| *start <= index && index <= *end)
    }
}

/// Expands a use tree into `(path, bound name, line)` leaves. A glob is a
/// leaf whose bound name is `None`.
fn use_tree(
    toks: &[Tok],
    i: &mut usize,
    prefix: &[String],
    out: &mut Vec<(Vec<String>, Option<String>, usize)>,
) {
    let mut path = prefix.to_vec();
    loop {
        let Some(token) = toks.get(*i) else { return };
        let line = token.line;
        match token.text.as_str() {
            "::" => *i += 1,
            "{" => {
                *i += 1;
                loop {
                    use_tree(toks, i, &path, out);
                    match toks.get(*i).map(|t| t.text.as_str()) {
                        Some(",") => *i += 1,
                        Some("}") => {
                            *i += 1;
                            return;
                        }
                        _ => return,
                    }
                    if toks.get(*i).is_some_and(|t| t.text == "}") {
                        *i += 1;
                        return;
                    }
                }
            }
            "*" => {
                *i += 1;
                out.push((path, None, line));
                return;
            }
            word if is_ident(word) => {
                path.push(word.to_owned());
                *i += 1;
                match toks.get(*i).map(|t| t.text.as_str()) {
                    Some("as") => {
                        let alias = toks.get(*i + 1).map(|t| t.text.clone());
                        *i += 2;
                        let bind = alias.filter(|alias| alias != "_");
                        // `use a::b as c`: `c` names `a::b`; `{self as c}` names `a`.
                        if word == "self" {
                            path.pop();
                        }
                        out.push((path, bind, line));
                        return;
                    }
                    Some("::") => {}
                    _ => {
                        let bind = if word == "self" {
                            path.pop();
                            path.last().cloned()
                        } else {
                            Some(word.to_owned())
                        };
                        out.push((path, bind, line));
                        return;
                    }
                }
            }
            _ => return,
        }
    }
}

/// One way a file references a banned name.
struct Hit {
    line: usize,
    how: &'static str,
}

enum Kind {
    /// An absolute path set: the name and its re-exports.
    Path(Vec<Vec<String>>),
    Ident(String),
    Method(String),
}

struct Matcher<'a> {
    kind: Kind,
    modules: &'a BTreeSet<Vec<String>>,
}

impl<'a> Matcher<'a> {
    fn new(api: &str, files: &[File], modules: &'a BTreeSet<Vec<String>>) -> Self {
        if let Some(method) = api.strip_prefix('.') {
            return Matcher {
                kind: Kind::Method(method.to_owned()),
                modules,
            };
        }
        if !api.contains("::") {
            return Matcher {
                kind: Kind::Ident(api.to_owned()),
                modules,
            };
        }
        let mut banned = vec![api.split("::").map(str::to_owned).collect::<Vec<String>>()];
        // Re-exports make the same API reachable under another path: add that
        // path until nothing new appears.
        for _ in 0..8 {
            let mut added = Vec::new();
            for file in files {
                for leaf in file.resolved(modules) {
                    if !leaf.public {
                        continue;
                    }
                    for banned_path in &banned {
                        let exported = match &leaf.bind {
                            Some(bind) => {
                                let mut at = file.module.clone();
                                at.push(bind.clone());
                                if leaf.path.starts_with(banned_path) {
                                    Some(at)
                                } else if banned_path.starts_with(&leaf.path) {
                                    at.extend(banned_path[leaf.path.len()..].iter().cloned());
                                    Some(at)
                                } else {
                                    None
                                }
                            }
                            None => {
                                // `pub use module::*` re-exports what is under it.
                                if banned_path.len() > leaf.path.len()
                                    && banned_path.starts_with(&leaf.path)
                                {
                                    let mut at = file.module.clone();
                                    at.extend(banned_path[leaf.path.len()..].iter().cloned());
                                    Some(at)
                                } else {
                                    None
                                }
                            }
                        };
                        if let Some(path) = exported
                            && !banned.contains(&path)
                            && !added.contains(&path)
                        {
                            added.push(path);
                        }
                    }
                }
            }
            if added.is_empty() {
                break;
            }
            banned.extend(added);
        }
        Matcher {
            kind: Kind::Path(banned),
            modules,
        }
    }

    fn hits(&self, file: &File) -> Vec<Hit> {
        match &self.kind {
            Kind::Ident(name) => file
                .toks
                .iter()
                .filter(|token| token.text == *name)
                .map(|token| Hit {
                    line: token.line,
                    how: "named",
                })
                .collect(),
            Kind::Method(name) => file
                .toks
                .windows(3)
                .filter(|window| {
                    window[0].text == "."
                        && window[1].text == *name
                        && matches!(window[2].text.as_str(), "(" | "::")
                })
                .map(|window| Hit {
                    line: window[1].line,
                    how: "method call",
                })
                .collect(),
            Kind::Path(banned) => self.path_hits(file, banned),
        }
    }

    fn path_hits(&self, file: &File, banned: &[Vec<String>]) -> Vec<Hit> {
        let leaves = file.resolved(self.modules);
        let is_banned = |candidate: &[String], exact_root: bool| {
            banned.iter().any(|banned| {
                candidate.starts_with(banned)
                    // A path whose first segment did not resolve is matched
                    // by its tail: `sports_tune::retry` for
                    // `crate::root::sports_tune::retry`.
                    || (!exact_root
                        && candidate.len() >= 2
                        && banned.ends_with(candidate)
                        && candidate.first().is_some_and(|first| first != "crate"))
            })
        };
        let mut hits = Vec::new();
        // The imports themselves.
        for leaf in &leaves {
            if leaf.bind.is_some()
                && is_banned(&leaf.path, leaf.path.first().is_some_and(|f| f == "crate"))
            {
                hits.push(Hit {
                    line: leaf.line,
                    how: if leaf.public {
                        "re-exported"
                    } else {
                        "imported"
                    },
                });
            }
        }
        let binds: BTreeMap<&str, &Vec<String>> = leaves
            .iter()
            .filter_map(|leaf| Some((leaf.bind.as_deref()?, &leaf.path)))
            .collect();
        let globs: Vec<&Vec<String>> = leaves
            .iter()
            .filter(|leaf| leaf.bind.is_none())
            .map(|leaf| &leaf.path)
            .collect();
        let toks = &file.toks;
        let mut i = 0;
        while i < toks.len() {
            let token = &toks[i];
            let starts_path = is_ident(&token.text)
                && !file.in_use(i)
                && (i == 0
                    || !matches!(
                        toks[i - 1].text.as_str(),
                        "::" | "."
                            | "fn"
                            | "struct"
                            | "enum"
                            | "trait"
                            | "mod"
                            | "type"
                            | "const"
                            | "static"
                    ))
                && !matches!(token.text.as_str(), "as");
            if !starts_path {
                i += 1;
                continue;
            }
            let mut segs = vec![token.text.clone()];
            let mut j = i + 1;
            while toks.get(j).is_some_and(|t| t.text == "::")
                && toks.get(j + 1).is_some_and(|t| is_ident(&t.text))
            {
                segs.push(toks[j + 1].text.clone());
                j += 2;
            }
            let mut candidates: Vec<(Vec<String>, bool)> = Vec::new();
            let first = segs[0].as_str();
            match first {
                "crate" | "self" | "super" => {
                    if let Some(path) = absolute(&segs, &file.module) {
                        candidates.push((path, true));
                    }
                }
                _ => {
                    if let Some(path) = binds.get(first) {
                        let mut full = (*path).clone();
                        full.extend(segs[1..].iter().cloned());
                        candidates.push((full, path.first().is_some_and(|f| f == "crate")));
                    } else if self.modules.contains(&child(&file.module, first)) {
                        let mut full = file.module.clone();
                        full.extend(segs.iter().cloned());
                        candidates.push((full, true));
                    } else {
                        candidates.push((segs.clone(), false));
                    }
                    for glob in &globs {
                        let mut full = (*glob).clone();
                        full.extend(segs.iter().cloned());
                        candidates.push((full, true));
                    }
                }
            }
            if candidates
                .iter()
                .any(|(candidate, exact)| is_banned(candidate, *exact))
            {
                hits.push(Hit {
                    line: token.line,
                    how: "path",
                });
            }
            i = j;
        }
        hits
    }
}

fn child(module: &[String], name: &str) -> Vec<String> {
    let mut path = module.to_vec();
    path.push(name.to_owned());
    path
}

/// `crate::`, `self::` and `super::` paths made absolute.
fn absolute(segs: &[String], module: &[String]) -> Option<Vec<String>> {
    match segs.first()?.as_str() {
        "crate" => Some(segs.to_vec()),
        "self" => Some(
            module
                .iter()
                .cloned()
                .chain(segs[1..].iter().cloned())
                .collect(),
        ),
        "super" => {
            let mut at = module.to_vec();
            let mut k = 0;
            while segs.get(k).is_some_and(|s| s == "super") {
                at.pop()?;
                k += 1;
            }
            at.extend(segs[k..].iter().cloned());
            Some(at)
        }
        _ => None,
    }
}

impl File {
    /// The file's `use` leaves with `crate`/`self`/`super` and child-module
    /// paths made absolute.
    fn resolved(&self, modules: &BTreeSet<Vec<String>>) -> Vec<Leaf> {
        self.raw_leaves
            .iter()
            .map(|leaf| {
                let path = match leaf.path.first().map(String::as_str) {
                    Some("crate" | "self" | "super") => {
                        absolute(&leaf.path, &self.module).unwrap_or_else(|| leaf.path.clone())
                    }
                    Some(first) if modules.contains(&child(&self.module, first)) => self
                        .module
                        .iter()
                        .cloned()
                        .chain(leaf.path.iter().cloned())
                        .collect(),
                    _ => leaf.path.clone(),
                };
                Leaf {
                    path,
                    bind: leaf.bind.clone(),
                    public: leaf.public,
                    line: leaf.line,
                }
            })
            .collect()
    }
}

fn src(name: &str, text: &str) -> Source {
    Source {
        name: name.to_owned(),
        text: text.to_owned(),
    }
}

fn check(files: &[Source], scope: &[&str], api: &str, expected_in: &[&str]) -> Result<(), String> {
    zero_references(
        files,
        &Zero {
            label: "the demo",
            scope,
            names: &[Named { api, expected_in }],
        },
    )
}

const RETRY: &str = "crate::root::sports_tune::retry";

/// The owner file, a user outside the scope for the positive control, and
/// `variant` as the file inside the scope.
fn tree(variant: &str) -> Vec<Source> {
    vec![
        src("root/sports_tune.rs", "pub(crate) fn retry(ui: Owner) {}"),
        src(
            "root/sports_watch.rs",
            "fn again(ui: Owner) { crate::root::sports_tune::retry(ui); }",
        ),
        src("playback/player.rs", variant),
    ]
}

#[test]
fn a_tree_with_no_reference_passes_and_the_control_holds() {
    let files = tree("fn stop(ui: Owner) { other(ui); }");
    assert_eq!(check(&files, &["playback/**"], RETRY, &["root/**"]), Ok(()));
}

#[test]
fn a_direct_path_call_is_found_with_its_file_and_line() {
    let files = tree("fn stop(ui: Owner) {\n    crate::root::sports_tune::retry(ui);\n}");
    let message = check(&files, &["playback/**"], RETRY, &["root/**"]).unwrap_err();
    assert!(message.contains("playback/player.rs:2:"), "{message}");
    assert!(
        message.contains("`crate::root::sports_tune::retry`"),
        "{message}"
    );
}

#[test]
fn every_spelling_of_an_import_is_found() {
    let spellings = [
        "use crate::root::sports_tune::retry;\nfn f() { retry(); }",
        "use crate::root::sports_tune::{retry as r};\nfn f() { r(); }",
        "use crate::root::sports_tune::{other, retry};\nfn f() {}",
        "use crate::root::{sports_tune::{retry as again}};\nfn f() { again(); }",
        "use crate::root::sports_tune;\nfn f() { sports_tune::retry(); }",
        "use crate::root::sports_tune as st;\nfn f() { st::retry(); }",
        "use crate::root::sports_tune::{self as st};\nfn f() { st::retry(); }",
        "use crate::root::sports_tune::{self};\nfn f() { sports_tune::retry(); }",
        "use crate::root::sports_tune::*;\nfn f() { retry(); }",
        "use crate::root::*;\nfn f() { sports_tune::retry(); }",
        "use super::super::root::sports_tune::retry;\nfn f() {}",
        "use crate::root;\nfn f() { root::sports_tune::retry(); }",
        "fn f() { super::super::root::sports_tune::retry(); }",
        "fn f() { sports_tune::retry::<u8>(); }",
        "fn f() { let go = crate::root::sports_tune::retry; go(); }",
    ];
    for variant in spellings {
        let files = tree(variant);
        let result = check(&files, &["playback/**"], RETRY, &["root/**"]);
        assert!(
            result
                .as_ref()
                .is_err_and(|m| m.contains("playback/player.rs")),
            "not found in {variant:?}: {result:?}"
        );
    }
}

#[test]
fn the_glob_of_a_module_counts_only_when_the_name_is_used() {
    let unused = tree("use crate::root::sports_tune::*;\nfn f() { other(); }");
    assert_eq!(
        check(&unused, &["playback/**"], RETRY, &["root/**"]),
        Ok(())
    );
}

#[test]
fn a_banned_module_bans_everything_under_it() {
    let files = tree("use crate::root::sports_tune::Other;\nfn f() {}");
    let result = check(
        &files,
        &["playback/**"],
        "crate::root::sports_tune",
        &["root/**"],
    );
    assert!(result.is_err_and(|m| m.contains("imported")));
}

#[test]
fn a_re_export_in_a_module_file_is_followed_to_its_users() {
    let mut files = tree("use crate::root::forwarded;\nfn f() { forwarded(); }");
    files.push(src(
        "root.rs",
        "pub(crate) use sports_tune::retry as forwarded;\npub(crate) mod sports_tune;",
    ));
    files.push(src(
        "root/mod_like.rs",
        "pub(crate) use crate::root::sports_tune::retry;",
    ));
    let message = check(&files, &["playback/**"], RETRY, &["root/**"]).unwrap_err();
    assert!(message.contains("playback/player.rs:1:"), "{message}");
    // The re-export is outside the scope, so it is not itself a violation.
    assert!(!message.contains("root.rs"), "{message}");
}

#[test]
fn a_glob_re_export_and_a_mod_rs_re_export_are_followed() {
    let mut files = tree("use crate::root::retry;\nfn f() { retry(); }");
    files.push(src("root/mod.rs", "pub(crate) use sports_tune::*;"));
    let result = check(&files, &["playback/**"], RETRY, &["root/sports_watch.rs"]);
    assert!(result.is_err_and(|m| m.contains("playback/player.rs")));
}

#[test]
fn a_reference_moved_to_a_sibling_file_in_scope_is_still_found() {
    let mut files = tree("fn stop(ui: Owner) { other(ui); }");
    files.push(src(
        "playback/player/recover.rs",
        "use crate::root::sports_tune::retry;\nfn again(ui: Owner) { retry(ui); }",
    ));
    let message = check(&files, &["playback/**"], RETRY, &["root/**"]).unwrap_err();
    assert!(
        message.contains("playback/player/recover.rs:1:"),
        "{message}"
    );
    assert!(
        message.contains("playback/player/recover.rs:2:"),
        "{message}"
    );
}

#[test]
fn a_reference_outside_the_scope_is_not_a_violation() {
    let files = tree("fn stop(ui: Owner) {}");
    assert_eq!(check(&files, &["playback/**"], RETRY, &["root/**"]), Ok(()));
    assert_eq!(
        check(&files, &["playback/player.rs"], RETRY, &["root/**"]),
        Ok(())
    );
}

#[test]
fn tests_comments_and_strings_do_not_count() {
    let variant = "// crate::root::sports_tune::retry(ui);\n\
                   /* use crate::root::sports_tune::retry; */\n\
                   fn note() { log(\"crate::root::sports_tune::retry\"); }\n\
                   #[cfg(test)]\nmod tests {\n    use crate::root::sports_tune::retry;\n    fn t() { retry(); }\n}\n";
    let mut files = tree(variant);
    files.push(src(
        "playback/tests.rs",
        "use crate::root::sports_tune::retry;\nfn t() { retry(); }",
    ));
    files.push(src(
        "playback/player_tests.rs",
        "fn t() { crate::root::sports_tune::retry(); }",
    ));
    files.push(src(
        "playback/tests/journey.rs",
        "fn t() { crate::root::sports_tune::retry(); }",
    ));
    assert_eq!(check(&files, &["playback/**"], RETRY, &["root/**"]), Ok(()));
}

#[test]
fn a_renamed_api_fails_the_positive_control_instead_of_passing() {
    let mut files = tree("fn stop(ui: Owner) {}");
    files[0] = src(
        "root/sports_tune.rs",
        "pub(crate) fn retry_now(ui: Owner) {}",
    );
    files[1] = src(
        "root/sports_watch.rs",
        "fn again(ui: Owner) { crate::root::sports_tune::retry_now(ui); }",
    );
    let message = check(&files, &["playback/**"], RETRY, &["root/**"]).unwrap_err();
    assert!(message.contains("positive control failed"), "{message}");
}

#[test]
fn a_name_without_a_control_or_with_an_overlapping_one_is_refused() {
    let files = tree("fn stop(ui: Owner) {}");
    let none = check(&files, &["playback/**"], RETRY, &[]).unwrap_err();
    assert!(none.contains("no positive control"), "{none}");
    let overlap = check(&files, &["root/**"], RETRY, &["root/sports_watch.rs"]).unwrap_err();
    assert!(overlap.contains("overlap"), "{overlap}");
}

#[test]
fn identifiers_and_methods_are_matched_by_name() {
    let files = vec![
        src(
            "root/live_tune.rs",
            "pub(crate) struct LiveTuneEpoch;\nimpl LiveTuneEpoch { pub fn release_stage(&self) {} }",
        ),
        src(
            "root/sports_tune.rs",
            "fn f(e: LiveTuneEpoch) { e.release_stage(); }",
        ),
        src(
            "playback/player.rs",
            "use crate::root::live_tune::LiveTuneEpoch as Epoch;\nfn g(e: &Epoch) { e.release_stage(); }",
        ),
        src(
            "playback/pip.rs",
            "fn h() { let release_stage = 1; let _ = release_stage; }",
        ),
    ];
    let ident = check(
        &files,
        &["playback/**"],
        "LiveTuneEpoch",
        &["root/sports_tune.rs"],
    )
    .unwrap_err();
    assert!(ident.contains("playback/player.rs:1:"), "{ident}");
    let method = check(
        &files,
        &["playback/**"],
        ".release_stage",
        &["root/sports_tune.rs"],
    )
    .unwrap_err();
    assert!(method.contains("playback/player.rs:2:"), "{method}");
    assert!(!method.contains("playback/pip.rs"), "{method}");
}

#[test]
fn a_type_method_path_is_matched_through_the_imported_type() {
    let files = vec![
        src(
            "root/sports_tune.rs",
            "fn f() { crate::root::live_tune::LiveTuneEpoch::release_stage(); }",
        ),
        src(
            "playback/player.rs",
            "use crate::root::live_tune::LiveTuneEpoch;\nfn g() { LiveTuneEpoch::release_stage(); LiveTuneEpoch::new(); }",
        ),
    ];
    let result = check(
        &files,
        &["playback/**"],
        "crate::root::live_tune::LiveTuneEpoch::release_stage",
        &["root/**"],
    );
    let message = result.unwrap_err();
    assert!(message.contains("playback/player.rs:2:"), "{message}");
    assert_eq!(
        message
            .lines()
            .filter(|l| l.contains("playback/player.rs"))
            .count(),
        1,
        "{message}"
    );
}

#[test]
fn a_local_item_with_the_same_last_name_is_not_a_reference() {
    let files = tree("fn retry(ui: Owner) {}\nfn f(ui: Owner) { retry(ui); }");
    assert_eq!(check(&files, &["playback/**"], RETRY, &["root/**"]), Ok(()));
    let other_module = tree("use crate::root::player::retry;\nfn f() { retry(); }");
    assert_eq!(
        check(&other_module, &["playback/**"], RETRY, &["root/**"]),
        Ok(())
    );
}
