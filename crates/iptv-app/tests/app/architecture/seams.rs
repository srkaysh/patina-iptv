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
//! What it cannot see or gets wrong:
//! - A path built by a macro or written in a string.
//! - `self`/`super` inside an inline `mod x { .. }` block: they resolve
//!   against the file's module.
//! - Type aliases (`type A = Banned;`): name the alias too.
//! - Block scopes: `use` in two functions that bind the same name to
//!   different paths are both tried in the whole file, so it can over-report.
//! - A line holding only `}` inside a block comment in a `#[cfg(test)]` item
//!   ends that item early, leaving the rest of its body in the scan.
//! - A method call whose name was not listed, and receiver types: `.name`
//!   matches any receiver.
//! - It can over-report: a path whose first segment resolves to nothing
//!   known is matched by its tail, so a local type with the same name as the
//!   banned one (`Player::stop`) is flagged. Rename or list a longer path.
//! - A glob import of a banned module's parent counts only when the banned
//!   name is then used bare.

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

/// The shipped files under `tree`, for a scope that leaves one file out and
/// still takes in every file added later.
pub(super) fn shipped_files(tree: &str) -> Vec<String> {
    let (root, files) = app_sources();
    let sources: Vec<Source> = files
        .iter()
        .map(|file| Source {
            name: file_name(&root, file),
            text: std::fs::read_to_string(file).unwrap(),
        })
        .collect();
    let gated: BTreeSet<Vec<String>> = sources.iter().flat_map(test_gated_modules).collect();
    sources
        .into_iter()
        .map(|source| source.name)
        .filter(|name| {
            name.starts_with(tree) && !is_test_source(name) && !gated.contains(&module_of(name))
        })
        .collect()
}

/// The names, under `src/`, of the files a [`Zero`] rule reads (every shipped
/// file; the lineup lock scopes by exceptions, not by tree).
pub(super) fn shipped_names() -> Vec<String> {
    shipped_files("")
}

/// `Ok` when no name is referenced in scope and every positive control holds.
pub(super) fn zero_references(sources: &[Source], zero: &Zero) -> Result<(), String> {
    // `#[cfg(test)] mod mock;` keeps `mock.rs` out of the shipped tree too.
    let gated: BTreeSet<Vec<String>> = sources.iter().flat_map(test_gated_modules).collect();
    let files: Vec<File> = sources
        .iter()
        .filter(|source| !is_test_source(&source.name) && !gated.contains(&module_of(&source.name)))
        .map(File::parse)
        .collect();
    let modules: BTreeSet<Vec<String>> = files.iter().map(|file| file.module.clone()).collect();
    let mut files = files;
    for file in &mut files {
        file.leaves = file.resolved(&modules);
    }
    let mut problems = Vec::new();
    if zero.names.is_empty() {
        problems.push(format!("{} lists no names", zero.label));
    }
    if zero.scope.is_empty() {
        problems.push(format!("{} has an empty scope", zero.label));
    }
    for tree in zero
        .scope
        .iter()
        .chain(zero.names.iter().flat_map(|n| n.expected_in))
    {
        if tree.is_empty() || !files.iter().any(|file| in_tree(&file.name, tree)) {
            problems.push(format!(
                "{}: `{tree}` matches no shipped file; was a directory renamed or mistyped?",
                zero.label
            ));
        }
    }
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

/// The module paths a file declares as `#[cfg(test)] mod name;`.
fn test_gated_modules(source: &Source) -> Vec<Vec<String>> {
    let parent = module_of(&source.name);
    let mut found = Vec::new();
    let mut gate = false;
    for line in source.text.lines() {
        let code = code_part(line).trim();
        if code.starts_with("#[cfg(") && code.ends_with(']') {
            gate = requires_test(code);
        } else if code.is_empty() || code.starts_with("#[") {
            // Trivia and other attributes keep the gate.
        } else {
            if gate && let Some(name) = mod_declaration(code) {
                found.push(child(&parent, name));
            }
            gate = false;
        }
    }
    found
}

/// `mod name;` with any visibility: the declared name.
fn mod_declaration(code: &str) -> Option<&str> {
    let mut rest = code;
    if let Some(after) = rest.strip_prefix("pub") {
        rest = match after.strip_prefix('(') {
            Some(inner) => inner.split_once(')').map_or("", |(_, tail)| tail),
            None => after,
        }
        .trim_start();
    }
    rest.strip_prefix("mod ")?.strip_suffix(';').map(str::trim)
}

fn is_test_source(name: &str) -> bool {
    name.split('/')
        .any(|part| matches!(part, "tests" | "fakes" | "test_support"))
        || name.ends_with("/tests.rs")
        || name.ends_with("_tests.rs")
        || name == "tests.rs"
}

/// A tree is `**` (everything), a `.rs` file, or a directory/module stem
/// (optionally `dir/**`): `playback/player` covers `playback/player.rs` and
/// everything under `playback/player/`.
fn in_tree(name: &str, tree: &str) -> bool {
    if tree.ends_with(".rs") {
        return name == tree;
    }
    let tree = tree
        .strip_suffix("/**")
        .unwrap_or(tree)
        .trim_end_matches('/');
    tree == "**" || name.strip_suffix(".rs") == Some(tree) || name.starts_with(&format!("{tree}/"))
}

fn overlaps(left: &str, right: &str) -> bool {
    let stem = |tree: &str| {
        tree.strip_suffix("/**")
            .unwrap_or(tree)
            .trim_end_matches('/')
            .to_owned()
    };
    match (left.ends_with(".rs"), right.ends_with(".rs")) {
        (true, true) => left == right,
        (true, false) => in_tree(left, right),
        (false, true) => in_tree(right, left),
        (false, false) => {
            let (left, right) = (stem(left), stem(right));
            left == "**"
                || right == "**"
                || left == right
                || left.starts_with(&format!("{right}/"))
                || right.starts_with(&format!("{left}/"))
        }
    }
}

struct Tok {
    text: String,
    line: usize,
}

/// What a `use` leaf binds.
#[derive(Clone, PartialEq)]
enum Bind {
    Name(String),
    /// `use path as _`: the trait's methods come into scope, no name does.
    Discard,
    Glob,
}

/// One `use` leaf: the name it binds and the path it names.
struct Leaf {
    /// Absolute when the first segment resolved, else as written.
    path: Vec<String>,
    bind: Bind,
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
    raw_leaves: Vec<Leaf>,
    /// `raw_leaves` made absolute, filled once every file is parsed.
    leaves: Vec<Leaf>,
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
        // Removed test code stays as blank lines, so a line number here is
        // the line in the file.
        let text = shipped_in_place(&source.text);
        let raw = rust_tokens(&text);
        let base = text.as_ptr() as usize;
        let mut toks: Vec<Tok> = Vec::with_capacity(raw.len());
        let mut starts: Vec<usize> = Vec::with_capacity(raw.len());
        let (mut at, mut line) = (0usize, 1usize);
        for token in raw {
            let start = token.as_ptr() as usize;
            // String and char literals come back as shared constants: they
            // keep the position of the token before them.
            let own = start >= base && start <= base + text.len();
            if own {
                line += text[at..start - base].matches('\n').count();
                at = start - base;
            }
            // `r#name` is one raw identifier, the same name as `name`.
            let raw_ident = own
                && toks.len() >= 2
                && toks[toks.len() - 2].text == "r"
                && toks[toks.len() - 1].text == "#"
                && is_ident(token)
                && starts[starts.len() - 2] + 1 == starts[starts.len() - 1]
                && starts[starts.len() - 1] + 1 == at;
            if raw_ident {
                toks.pop();
                let first = toks.last_mut().unwrap();
                first.text = token.to_owned();
                starts.pop();
                continue;
            }
            toks.push(Tok {
                text: token.to_owned(),
                line,
            });
            starts.push(if own { at } else { usize::MAX - 2 });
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
                let public = i > 0 && (toks[i - 1].text == "pub" || ends_visibility(&toks, i));
                let start = i;
                i += 1;
                let mut leaves = Vec::new();
                use_tree(&toks, &mut i, &[], &mut leaves);
                while i < toks.len() && toks[i].text != ";" {
                    i += 1;
                }
                for (path, bind, line) in leaves {
                    raw_leaves.push(Leaf {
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
            leaves: Vec::new(),
        }
    }

    fn in_use(&self, index: usize) -> bool {
        self.use_spans
            .iter()
            .any(|(start, end)| *start <= index && index <= *end)
    }
}

/// Whether the token before `use` closes a `pub(...)` visibility.
fn ends_visibility(toks: &[Tok], use_at: usize) -> bool {
    if toks[use_at - 1].text != ")" {
        return false;
    }
    let mut depth = 0usize;
    for at in (0..use_at).rev() {
        match toks[at].text.as_str() {
            ")" => depth += 1,
            "(" => {
                depth -= 1;
                if depth == 0 {
                    return at > 0 && toks[at - 1].text == "pub";
                }
            }
            _ => {}
        }
    }
    false
}

/// Expands a use tree into `(path, binding, line)` leaves.
fn use_tree(
    toks: &[Tok],
    i: &mut usize,
    prefix: &[String],
    out: &mut Vec<(Vec<String>, Bind, usize)>,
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
                out.push((path, Bind::Glob, line));
                return;
            }
            word if is_ident(word) => {
                path.push(word.to_owned());
                *i += 1;
                match toks.get(*i).map(|t| t.text.as_str()) {
                    Some("as") => {
                        let alias = toks.get(*i + 1).map(|t| t.text.clone());
                        *i += 2;
                        let bind = match alias {
                            Some(alias) if alias != "_" => Bind::Name(alias),
                            _ => Bind::Discard,
                        };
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
                            path.last().cloned().map_or(Bind::Discard, Bind::Name)
                        } else {
                            Bind::Name(word.to_owned())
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

/// The longest chain of re-exports followed; a longer one fails loudly.
const MAX_REEXPORT_CHAIN: usize = 64;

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
        for round in 0..MAX_REEXPORT_CHAIN {
            assert!(
                round + 1 < MAX_REEXPORT_CHAIN,
                "`{api}` is re-exported through more than {MAX_REEXPORT_CHAIN} links"
            );
            let mut added = Vec::new();
            for file in files {
                // Private `use` counts too: the module itself and its
                // children (`super::name`, `use super::*`) can reach it.
                for leaf in &file.leaves {
                    for banned_path in &banned {
                        let exported = match &leaf.bind {
                            Bind::Discard => None,
                            Bind::Name(bind) => {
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
                            Bind::Glob => {
                                // `use module::*` brings in what is under it.
                                // A glob of an ancestor also brings in this module
                                // itself; do not follow that loop.
                                let loops = file.module.starts_with(&leaf.path)
                                    && banned_path.get(leaf.path.len()..).is_some_and(|rest| {
                                        rest.starts_with(&file.module[leaf.path.len()..])
                                    });
                                if banned_path.len() > leaf.path.len()
                                    && banned_path.starts_with(&leaf.path)
                                    && !loops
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
        let leaves = &file.leaves;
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
        for leaf in leaves {
            if is_banned(&leaf.path, leaf.path.first().is_some_and(|f| f == "crate")) {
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
        // A name can be bound in several functions: keep every binding.
        let mut binds: BTreeMap<&str, Vec<&Vec<String>>> = BTreeMap::new();
        for leaf in leaves {
            if let Bind::Name(name) = &leaf.bind {
                binds.entry(name).or_default().push(&leaf.path);
            }
        }
        let globs: Vec<&Vec<String>> = leaves
            .iter()
            .filter(|leaf| leaf.bind == Bind::Glob)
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
            let mut generics = false;
            loop {
                if toks.get(j).is_none_or(|t| t.text != "::") {
                    break;
                }
                match toks.get(j + 1) {
                    Some(next) if is_ident(&next.text) => {
                        segs.push(next.text.clone());
                        j += 2;
                    }
                    // `Type::<T>::method`: step over the generic arguments.
                    Some(next) if next.text == "<" => {
                        j = skip_angles(toks, j + 1);
                        generics = true;
                    }
                    _ => break,
                }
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
                    if let Some(paths) = binds.get(first) {
                        for path in paths {
                            let mut full = (*path).clone();
                            full.extend(segs[1..].iter().cloned());
                            candidates.push((full, path.first().is_some_and(|f| f == "crate")));
                        }
                    } else if self.modules.contains(&child(&file.module, first)) {
                        let mut full = file.module.clone();
                        full.extend(segs.iter().cloned());
                        candidates.push((full, true));
                    } else {
                        // An item of this module, called without a path.
                        let mut here = file.module.clone();
                        here.extend(segs.iter().cloned());
                        candidates.push((here, true));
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
            // Paths inside generic arguments are scanned in their own right.
            i = if generics { i + 1 } else { j };
        }
        hits
    }
}

/// The index after the `<...>` group that starts at `open`.
fn skip_angles(toks: &[Tok], open: usize) -> usize {
    let mut depth = 0usize;
    let mut at = open;
    while let Some(token) = toks.get(at) {
        match token.text.as_str() {
            "<" => depth += 1,
            ">" if at > 0 && toks[at - 1].text != "-" => {
                depth -= 1;
                if depth == 0 {
                    return at + 1;
                }
            }
            ";" | "{" => return at,
            _ => {}
        }
        at += 1;
    }
    at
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
        let mut leaves = self.resolve_once(modules);
        // `use crate::a::b as x; use x::c;`: a later import may start from an
        // earlier one's name. Two rounds cover a chain of aliases.
        for _ in 0..2 {
            let names: BTreeMap<String, Vec<String>> = leaves
                .iter()
                .filter_map(|leaf| match &leaf.bind {
                    Bind::Name(name) if leaf.path.first().is_some_and(|f| f == "crate") => {
                        Some((name.clone(), leaf.path.clone()))
                    }
                    _ => None,
                })
                .collect();
            for leaf in &mut leaves {
                let own = matches!(&leaf.bind, Bind::Name(name) if leaf.path.first() == Some(name));
                if leaf.path.first().is_some_and(|f| f != "crate")
                    && !own
                    && let Some(target) = names.get(&leaf.path[0])
                {
                    let mut full = target.clone();
                    full.extend(leaf.path[1..].iter().cloned());
                    leaf.path = full;
                }
            }
        }
        leaves
    }

    fn resolve_once(&self, modules: &BTreeSet<Vec<String>>) -> Vec<Leaf> {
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

#[test]
fn a_scope_that_matches_no_file_or_is_empty_is_refused() {
    let files = tree("fn stop(ui: Owner) {}");
    let typo = check(&files, &["playbak/**"], RETRY, &["root/**"]).unwrap_err();
    assert!(
        typo.contains("`playbak/**` matches no shipped file"),
        "{typo}"
    );
    let none = check(&files, &[], RETRY, &["root/**"]).unwrap_err();
    assert!(none.contains("empty scope"), "{none}");
    let blank = check(&files, &[""], RETRY, &["root/**"]).unwrap_err();
    assert!(blank.contains("matches no shipped file"), "{blank}");
    let no_names = zero_references(
        &files,
        &Zero {
            label: "the demo",
            scope: &["playback/**"],
            names: &[],
        },
    )
    .unwrap_err();
    assert!(no_names.contains("lists no names"), "{no_names}");
}

#[test]
fn a_discard_import_of_a_banned_trait_is_found() {
    let files = tree("use crate::root::sports_tune::RetryExt as _;\nfn f() {}");
    let result = check(
        &files,
        &["playback/**"],
        "crate::root::sports_tune::RetryExt",
        &["root/**"],
    );
    // The control needs a use of the trait under root/.
    assert!(
        result
            .as_ref()
            .unwrap_err()
            .contains("positive control failed"),
        "{result:?}"
    );
    let mut files = files;
    files.push(src(
        "root/user.rs",
        "use crate::root::sports_tune::RetryExt;\nfn f() {}",
    ));
    let message = check(
        &files,
        &["playback/**"],
        "crate::root::sports_tune::RetryExt",
        &["root/user.rs"],
    )
    .unwrap_err();
    assert!(message.contains("playback/player.rs:1:"), "{message}");
    assert!(message.contains("imported"), "{message}");
}

#[test]
fn a_glob_import_of_a_banned_module_is_found() {
    let files = tree("use crate::root::sports_tune::*;\nfn f() {}");
    let message = check(
        &files,
        &["playback/**"],
        "crate::root::sports_tune",
        &["root/**"],
    )
    .unwrap_err();
    assert!(message.contains("playback/player.rs:1:"), "{message}");
}

#[test]
fn lines_are_the_file_lines_after_removed_test_code() {
    let variant = "#[cfg(test)]\nmod fixtures {\n    fn a() {}\n    fn b() { let _ = \"{\"; }\n}\n\
                   #[cfg(test)]\nuse crate::root::sports_tune::retry;\n\
                   #[cfg(test)]\nfn only_in_tests() { crate::root::sports_tune::retry(); }\n\
                   #[cfg(all(\n    test,\n    unix\n))]\nimpl Foo { fn t() { retry(); } }\n\
                   fn real() {\n    crate::root::sports_tune::retry();\n}\n";
    let files = tree(variant);
    let message = check(&files, &["playback/**"], RETRY, &["root/**"]).unwrap_err();
    assert_eq!(
        message
            .lines()
            .filter(|l| l.contains("playback/player.rs"))
            .collect::<Vec<_>>()
            .len(),
        1,
        "{message}"
    );
    assert!(message.contains("playback/player.rs:16:"), "{message}");
}

#[test]
fn a_private_use_in_a_parent_module_is_followed_into_its_children() {
    let mut files = tree("use super::retry;\nfn f() { retry(); }");
    files.push(src(
        "playback.rs",
        "use crate::root::sports_tune::retry;\nmod player;",
    ));
    let message = check(&files, &["playback/**"], RETRY, &["root/**"]).unwrap_err();
    assert!(message.contains("playback/player.rs:1:"), "{message}");
    let glob = tree("use super::*;\nfn f() { retry(); }");
    let mut glob = glob;
    glob.push(src(
        "playback.rs",
        "use crate::root::sports_tune::retry;\nmod player;",
    ));
    let message = check(&glob, &["playback/**"], RETRY, &["root/**"]).unwrap_err();
    assert!(message.contains("playback/player.rs:2:"), "{message}");
}

#[test]
fn generics_on_the_type_do_not_end_the_path() {
    let files = vec![
        src(
            "root/sports_tune.rs",
            "fn f() { crate::root::live_tune::LiveTuneEpoch::release_stage(); }",
        ),
        src(
            "playback/player.rs",
            "use crate::root::live_tune::LiveTuneEpoch;\n\
             fn g() { LiveTuneEpoch::<u8>::release_stage(); }",
        ),
    ];
    let message = check(
        &files,
        &["playback/**"],
        "crate::root::live_tune::LiveTuneEpoch::release_stage",
        &["root/**"],
    )
    .unwrap_err();
    assert!(message.contains("playback/player.rs:2:"), "{message}");
}

#[test]
fn a_name_bound_twice_in_one_file_keeps_both_bindings() {
    let variant = "fn a() { use crate::root::sports_tune as st; st::retry(); }\n\
                   fn b() { use crate::root::player as st; st::ok(); }\n";
    let files = tree(variant);
    let message = check(&files, &["playback/**"], RETRY, &["root/**"]).unwrap_err();
    assert!(message.contains("playback/player.rs:1:"), "{message}");
}

#[test]
fn trees_name_files_and_directories_consistently() {
    assert!(in_tree("playback/player.rs", "playback/player"));
    assert!(in_tree("playback/player/recover.rs", "playback/player"));
    assert!(in_tree("playback/player.rs", "playback/player.rs"));
    assert!(!in_tree("playback/player/recover.rs", "playback/player.rs"));
    assert!(!overlaps(
        "playback/player.rs",
        "playback/player/recover.rs"
    ));
    assert!(overlaps("playback/player.rs", "playback/**"));
    assert!(overlaps("playback/**", "playback/player/recover.rs"));
    assert!(overlaps("**", "root/x.rs"));
    assert!(!overlaps("root/**", "playback/**"));
}

fn only_in_player(variant: &str) -> Result<(), String> {
    check(&tree(variant), &["playback/**"], RETRY, &["root/**"])
}

#[test]
fn a_comment_after_an_attribute_or_an_import_does_not_swallow_the_next_item() {
    let attribute = "#[cfg(unix)] // native\nfn f() { crate::root::sports_tune::retry(); }";
    let message = only_in_player(attribute).unwrap_err();
    assert!(message.contains("playback/player.rs:2:"), "{message}");
    let import = "#[cfg(test)]\nuse crate::fixtures::helper; // tests only\n\
                  fn f() { crate::root::sports_tune::retry(); }";
    let message = only_in_player(import).unwrap_err();
    assert!(message.contains("playback/player.rs:3:"), "{message}");
}

#[test]
fn a_gate_that_requires_test_hides_its_item_wherever_test_stands() {
    let hidden = "#[cfg(all(unix, test))]\nfn t() { crate::root::sports_tune::retry(); }\n\
                  #[cfg(all(feature = \"x\", any(test, unix), test))]\nfn u() { crate::root::sports_tune::retry(); }";
    assert_eq!(only_in_player(hidden), Ok(()));
    let shipped = "#[cfg(any(unix, test))]\nfn t() { crate::root::sports_tune::retry(); }";
    assert!(only_in_player(shipped).is_err());
}

#[test]
fn blank_lines_and_comments_between_a_gate_and_its_item_are_skipped() {
    let variant = "#[cfg(test)]\n\n// the fixture\n#[allow(dead_code)]\nfn fixture() {\n    crate::root::sports_tune::retry();\n}\n";
    assert_eq!(only_in_player(variant), Ok(()));
}

#[test]
fn a_file_declared_only_under_a_test_gate_is_not_shipped() {
    let mut files = tree("#[cfg(test)]\nmod mock;\nfn f() {}");
    files.push(src(
        "playback/player/mock.rs",
        "fn m() { crate::root::sports_tune::retry(); }",
    ));
    assert_eq!(check(&files, &["playback/**"], RETRY, &["root/**"]), Ok(()));
    files[2] = src("playback/player.rs", "mod mock;\nfn f() {}");
    assert!(check(&files, &["playback/**"], RETRY, &["root/**"]).is_err());
}

#[test]
fn raw_identifiers_name_the_same_item() {
    let message = only_in_player("fn f() { crate::root::sports_tune::r#retry(); }").unwrap_err();
    assert!(message.contains("playback/player.rs:1:"), "{message}");
    let imported = "use crate::root::sports_tune::r#retry;\nfn f() { r#retry(); }";
    assert!(only_in_player(imported).is_err());
}

#[test]
fn a_banned_path_inside_generic_arguments_is_found() {
    let variant = "fn f() { factory::<crate::root::sports_tune::retry>(); }";
    let message = only_in_player(variant).unwrap_err();
    assert!(message.contains("playback/player.rs:1:"), "{message}");
}

#[test]
fn a_bare_call_inside_the_banned_items_own_module_is_found() {
    let mut files = tree("fn stop(ui: Owner) {}");
    files[0] = src(
        "root/sports_tune.rs",
        "pub(crate) fn retry(ui: Owner) {}\nfn again(ui: Owner) { retry(ui); }",
    );
    let message = check(
        &files,
        &["root/sports_tune.rs"],
        RETRY,
        &["root/sports_watch.rs"],
    )
    .unwrap_err();
    assert!(message.contains("root/sports_tune.rs:2:"), "{message}");
}

#[test]
fn a_module_alias_feeds_the_imports_that_follow_it() {
    let mut files = tree("use crate::bridge::go;\nfn f() { go(); }");
    files.push(src(
        "bridge.rs",
        "use crate::root::sports_tune as x;\npub(crate) use x::retry as go;",
    ));
    let message = check(&files, &["playback/**"], RETRY, &["root/**"]).unwrap_err();
    assert!(message.contains("playback/player.rs:1:"), "{message}");
}

#[test]
fn a_long_chain_of_re_exports_is_still_followed() {
    let mut files = tree("use crate::c12::retry;\nfn f() { retry(); }");
    files.push(src(
        "c0.rs",
        "pub(crate) use crate::root::sports_tune::retry;",
    ));
    for k in 1..=12 {
        files.push(src(
            &format!("c{k}.rs"),
            &format!("pub(crate) use crate::c{}::retry;", k - 1),
        ));
    }
    let message = check(&files, &["playback/**"], RETRY, &["root/**"]).unwrap_err();
    assert!(message.contains("playback/player.rs:1:"), "{message}");
}

#[test]
fn slashes_inside_a_string_are_not_a_comment_when_ending_a_gated_item() {
    // `//` in the literal must not hide the `;` that ends the test-only item.
    let variant = "#[cfg(test)]\nconst URL: &str = \"http://x.test\";\n\
                   fn f() { crate::root::sports_tune::retry(); }";
    let message = only_in_player(variant).unwrap_err();
    assert!(message.contains("playback/player.rs:3:"), "{message}");
    let import = "#[cfg(test)]\nuse crate::fixtures::helper; // tests only, see http://x\n\
                  fn f() { crate::root::sports_tune::retry(); }";
    assert!(
        only_in_player(import)
            .unwrap_err()
            .contains("playback/player.rs:3:")
    );
    let character = "#[cfg(test)]\nconst Q: char = '\"'; // quote\nfn f() { crate::root::sports_tune::retry(); }";
    assert!(
        only_in_player(character)
            .unwrap_err()
            .contains("playback/player.rs:3:")
    );
}
