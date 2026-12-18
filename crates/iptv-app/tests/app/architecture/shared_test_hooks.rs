//! Process-wide test hooks that more than one non-isolated test can install.
//!
//! libtest runs the `#[test]`s of one binary as threads of one process, so a
//! `static` (or a `thread_local!` that a test's helper threads can reach) that
//! test code writes is shared by every test that runs beside it. Two tests
//! that install different values race on it, and which one wins depends on
//! thread scheduling: the filtered or parallel run fails, the full run passes
//! by ordering luck (docs/test-stability.md category 12; `WORKER_GATE` in
//! `headless_contract.rs` was the first, `external_player::TEST_HANDLER` the
//! second).
//!
//! The rule: a mutable `static` or `thread_local!` that test code writes must
//! be one of
//! - declared in a `tests/app` file whose every `#[test]` starts with
//!   `isolated!()` (each runs in a process of its own),
//! - a bare `Mutex<()>`, which is a serialising lock and carries no hook,
//! - a row of `shared-test-hooks.tsv`: file, static, the test or helper
//!   function that owns it (each must be a `fn` in that file), and the reason
//!   it is safe, for example "one installer" or "serialised by `LOCK`".
//!
//! "Written by test code" is found by reading the source: the static is
//! declared in test-only code (a test file, a module declared under a test
//! gate, an item under `#[cfg(test)]` or `#[cfg(feature = "test-support")]`),
//! or is named `*TEST*`, or is named in a `*_for_test` / `install_test_*` /
//! `set_test_*` setter, or in a test-gated item of its own file. A shared
//! hook that none of these reach (a production static that a test in another
//! file writes through a plain setter) is not seen; give such a hook a setter
//! name that ends in `_for_test`.
//!
//! The list can only shrink: a new site fails the test, and a row whose
//! static is gone fails until it is removed (bless mode removes it and cannot
//! add one).

use super::*;

/// The crates whose tests the sweep reads.
const CRATES: &[&str] = &[
    "iptv-app",
    "iptv-runtime",
    "iptv-net",
    "iptv-store-sqlite",
    "iptv-test-headless",
];

/// Types and initializers that make a `static` writable after start.
const MUTABLE: &[&str] = &[
    "Mutex",
    "RwLock",
    "Once",
    "OnceLock",
    "OnceCell",
    "LazyLock",
    "LazyCell",
    "Lazy",
    "Cell",
    "RefCell",
    "UnsafeCell",
    "Condvar",
    "mut",
];

/// A path component or file name that only a test build compiles.
/// Trait methods and std names that every file calls: a `Drop` guard that
/// resets a hook does not make each `drop(..)` call a use of it.
const UBIQUITOUS: &[&str] = &[
    "drop", "new", "default", "fmt", "from", "clone", "next", "poll", "take", "get", "set",
];

fn is_test_path(name: &str) -> bool {
    let last = name.rsplit('/').next().unwrap_or(name);
    name.split('/')
        .any(|part| matches!(part, "tests" | "fakes" | "test_support" | "testing"))
        || last == "tests.rs"
        || last == "testing.rs"
        || last.ends_with("_tests.rs")
}

/// Whether a `cfg` condition holds only in a test build: `test`, the
/// `test-support` feature, an `all(..)` with such an argument, or an
/// `any(..)` of them.
fn cfg_is_test_only(condition: &str) -> bool {
    let condition: String = condition.chars().filter(|c| !c.is_whitespace()).collect();
    test_only(&condition)
}

fn test_only(condition: &str) -> bool {
    if condition == "test" || condition == "feature=\"test-support\"" {
        return true;
    }
    for (name, all) in [("all(", true), ("any(", false)] {
        if let Some(arguments) = condition
            .strip_prefix(name)
            .and_then(|rest| rest.strip_suffix(')'))
        {
            let mut depth = 0usize;
            let mut start = 0usize;
            let mut parts = Vec::new();
            for (at, c) in arguments.char_indices() {
                match c {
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
            return if all {
                parts.iter().any(|part| test_only(part))
            } else {
                parts.iter().all(|part| test_only(part))
            };
        }
    }
    false
}

/// The byte offset of `token` in `source`, when it is a slice of it (the
/// lexer replaces string and char literals with constants).
fn offset(source: &str, token: &str) -> Option<usize> {
    let start = source.as_ptr() as usize;
    let at = token.as_ptr() as usize;
    (at >= start && at + token.len() <= start + source.len()).then(|| at - start)
}

/// The text of an attribute whose `#` is token `hash` and the token index
/// after its closing `]`.
fn attribute<'a>(source: &'a str, tokens: &[&str], hash: usize) -> Option<(&'a str, usize)> {
    let open = if tokens.get(hash + 1) == Some(&"!") {
        hash + 2
    } else {
        hash + 1
    };
    if tokens.get(hash) != Some(&"#") || tokens.get(open) != Some(&"[") {
        return None;
    }
    let after = skip_balanced(tokens, open, "[", "]");
    let start = offset(source, tokens[hash])?;
    let end = offset(source, tokens[after - 1])? + 1;
    Some((&source[start..end], after))
}

/// The `cfg` condition of an attribute `#[cfg(..)]` or `#![cfg(..)]`.
fn cfg_condition(attribute: &str) -> Option<&str> {
    let inner = attribute
        .trim_start_matches('#')
        .trim_start_matches('!')
        .trim()
        .strip_prefix('[')?
        .strip_suffix(']')?
        .trim()
        .strip_prefix("cfg")?
        .trim_start()
        .strip_prefix('(')?
        .strip_suffix(')')?;
    Some(inner)
}

/// The token index just past the item that starts at `first`, and whether it
/// is a `static`, `const`, `use`, `type` or `let` (those end at their `;`,
/// even when the initializer holds braces).
fn item_end(tokens: &[&str], first: usize) -> usize {
    let mut at = first;
    while tokens.get(at) == Some(&"#") {
        match attribute_end(tokens, at) {
            Some(after) => at = after,
            None => break,
        }
    }
    let ends_at_semicolon = {
        let mut probe = at;
        if tokens.get(probe) == Some(&"pub") {
            probe += 1;
            if tokens.get(probe) == Some(&"(") {
                probe = skip_balanced(tokens, probe, "(", ")");
            }
        }
        matches!(
            tokens.get(probe).copied(),
            Some("static" | "const" | "use" | "type" | "let")
        )
    };
    let mut depth = 0usize;
    while at < tokens.len() {
        match tokens[at] {
            "(" | "[" => depth += 1,
            ")" | "]" => depth = depth.saturating_sub(1),
            ";" if depth == 0 => return at + 1,
            "{" if depth == 0 && !ends_at_semicolon => {
                return skip_balanced(tokens, at, "{", "}");
            }
            "{" => at = skip_balanced(tokens, at, "{", "}") - 1,
            _ => {}
        }
        at += 1;
    }
    tokens.len()
}

fn attribute_end(tokens: &[&str], hash: usize) -> Option<usize> {
    let open = if tokens.get(hash + 1) == Some(&"!") {
        hash + 2
    } else {
        hash + 1
    };
    (tokens.get(open) == Some(&"[")).then(|| skip_balanced(tokens, open, "[", "]"))
}

/// The byte ranges of `source` that a test build alone compiles (items under
/// a test-only `cfg`), or `None` for the whole file (`#![cfg(test)]`).
fn gated_ranges(source: &str) -> Option<Vec<(usize, usize)>> {
    let tokens = rust_tokens(source);
    let mut ranges = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        let Some((text, after)) = attribute(source, &tokens, at) else {
            at += 1;
            continue;
        };
        let gated = cfg_condition(text).is_some_and(cfg_is_test_only);
        if gated && tokens[at + 1] == "!" {
            return None;
        }
        if gated {
            let end = item_end(&tokens, after);
            let last = tokens[end - 1];
            let to = offset(source, last).map_or(source.len(), |o| o + last.len());
            ranges.push((offset(source, tokens[at]).unwrap_or(0), to));
            at = end;
        } else {
            at = after;
        }
    }
    Some(ranges)
}

/// `mod name;` declarations under a test-only `cfg`.
fn gated_module_declarations(source: &str) -> Vec<String> {
    let tokens = rust_tokens(source);
    let mut found = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        let Some((text, mut after)) = attribute(source, &tokens, at) else {
            at += 1;
            continue;
        };
        let gated = cfg_condition(text).is_some_and(cfg_is_test_only);
        while tokens.get(after) == Some(&"#") {
            match attribute_end(&tokens, after) {
                Some(next) => after = next,
                None => break,
            }
        }
        if tokens.get(after) == Some(&"pub") {
            after += 1;
            if tokens.get(after) == Some(&"(") {
                after = skip_balanced(&tokens, after, "(", ")");
            }
        }
        if gated
            && tokens.get(after) == Some(&"mod")
            && tokens.get(after + 2) == Some(&";")
            && let Some(name) = tokens.get(after + 1)
        {
            found.push((*name).to_owned());
        }
        at = after.max(at + 1);
    }
    found
}

/// One writable static (or `thread_local!`) found in a source file.
#[derive(Debug, PartialEq, Eq)]
struct Declared {
    name: String,
    line: usize,
    thread_local: bool,
    /// Declared in a test-only item or file.
    in_test_code: bool,
    /// How test code reaches a static declared in shipped code: `TEST` in its
    /// name, a test-facing function that names it, or a test-only item of
    /// its file.
    named_by: Option<&'static str>,
    /// A bare `Mutex<()>`: it serialises and holds no hook.
    lock_only: bool,
    /// Declared `pub` or `pub(..)`, so another file can name it.
    public: bool,
}

/// A function of a file, by name, with its body as a token range.
struct Function {
    name: String,
    /// `#[test]` or `#[tokio::test]`.
    test: bool,
    /// The `fn` token declares it under a test-only `cfg`.
    gated: bool,
    /// Declared `pub` or `pub(..)`, so other files can call it.
    public: bool,
    body: (usize, usize),
}

/// A source file, read once.
struct Parsed<'a> {
    name: &'a str,
    source: &'a str,
    tokens: Vec<&'a str>,
    functions: Vec<Function>,
    /// Every token of the file, to skip files that mention nothing sought.
    identifiers: std::collections::HashSet<&'a str>,
    /// Test-only byte ranges of the file; `None` for all of it.
    gates: Option<Vec<(usize, usize)>>,
    test_file: bool,
}

impl<'a> Parsed<'a> {
    fn new(name: &'a str, source: &'a str, gated_files: &BTreeSet<String>) -> Self {
        let tokens = rust_tokens(source);
        let gates = gated_ranges(source);
        let test_file = is_test_path(name) || gated_files.contains(name);
        let mut parsed = Self {
            name,
            source,
            identifiers: tokens.iter().copied().collect(),
            tokens,
            functions: Vec::new(),
            gates,
            test_file,
        };
        parsed.functions = parsed.parse_functions();
        parsed
    }

    fn whole_file_is_test_code(&self) -> bool {
        self.test_file || self.gates.is_none()
    }

    fn in_gate(&self, at: usize) -> bool {
        self.whole_file_is_test_code()
            || self
                .gates
                .as_ref()
                .is_some_and(|ranges| ranges.iter().any(|&(from, to)| from <= at && at < to))
    }

    fn token_in_gate(&self, token: usize) -> bool {
        offset(self.source, self.tokens[token]).is_some_and(|at| self.in_gate(at))
    }

    fn parse_functions(&self) -> Vec<Function> {
        let tokens = &self.tokens;
        let mut found = Vec::new();
        let mut pending_test = false;
        let mut at = 0;
        while at < tokens.len() {
            if tokens[at] == "#"
                && let Some(end) = attribute_end(tokens, at)
            {
                let inner = &tokens[at + 1..end];
                pending_test |= inner.get(1) == Some(&"test")
                    || (inner.get(1) == Some(&"tokio") && inner.get(3) == Some(&"test"));
                at = end;
                continue;
            }
            if tokens[at] == "fn"
                && let Some(&name) = tokens.get(at + 1)
                && name
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphabetic() || c == '_')
            {
                let mut cursor = at + 2;
                while cursor < tokens.len() && !matches!(tokens[cursor], "{" | ";") {
                    cursor = match tokens[cursor] {
                        "(" => skip_balanced(tokens, cursor, "(", ")"),
                        _ => cursor + 1,
                    };
                }
                if tokens.get(cursor) == Some(&"{") {
                    found.push(Function {
                        name: name.to_owned(),
                        test: pending_test,
                        gated: self.token_in_gate(at),
                        public: {
                            let mut back = at;
                            while back > 0
                                && matches!(tokens[back - 1], "async" | "const" | "unsafe")
                            {
                                back -= 1;
                            }
                            back > 0 && matches!(tokens[back - 1], "pub" | ")")
                        },
                        body: (cursor, skip_balanced(tokens, cursor, "{", "}")),
                    });
                }
                pending_test = false;
            }
            at += 1;
        }
        found
    }

    fn body(&self, function: &Function) -> &[&'a str] {
        &self.tokens[function.body.0..function.body.1]
    }

    /// The names of this file's functions that reach any of `names` through
    /// calls within the file: they mention one, or call a function that does.
    ///
    /// From another file than the owner's, a name after a `.` is not a
    /// mention, nor is one after a type's `::`: `app.start_controlled(..)`
    /// and `Headless::start_controlled(..)` are not the owner's free
    /// function.
    fn reaching(
        &self,
        names: &BTreeSet<&str>,
        owner: Option<(&BTreeSet<&str>, &BTreeSet<&str>)>,
    ) -> BTreeSet<&str> {
        // The owner's types, and every name that reaches the hook in the
        // owner's file (an associated function of an owner's type is the
        // owner's whatever its name).
        let owner_types = owner.map(|(types, _)| types);
        let defined: BTreeSet<&str> = self.functions.iter().map(|f| f.name.as_str()).collect();
        let mentions = |function: &Function, wanted: &dyn Fn(&str) -> bool| {
            let body = self.body(function);
            (0..body.len()).any(|i| {
                let typed = owner.is_some_and(|(types, every)| {
                    i >= 2
                        && body[i - 1] == "::"
                        && types.contains(body[i - 2])
                        && every.contains(body[i])
                });
                typed
                    || wanted(body[i])
                        && owner_types.is_none_or(|types| {
                            i == 0
                                || match body[i - 1] {
                                    "." => false,
                                    // `Type::name` is the owner's only when the owner defines
                                    // `Type`; a module path (maybe a re-export) may be.
                                    "::" => {
                                        i < 2
                                            || types.contains(body[i - 2])
                                            || !body[i - 2]
                                                .chars()
                                                .next()
                                                .is_some_and(char::is_uppercase)
                                    }
                                    _ => true,
                                }
                        })
            })
        };
        let mut reaching: BTreeSet<&str> = self
            .functions
            .iter()
            .filter(|f| mentions(f, &|t| names.contains(t)))
            .map(|f| f.name.as_str())
            .collect();
        loop {
            let before = reaching.len();
            for function in &self.functions {
                if !reaching.contains(function.name.as_str())
                    && mentions(function, &|t| defined.contains(t) && reaching.contains(t))
                {
                    reaching.insert(function.name.as_str());
                }
            }
            if reaching.len() == before {
                return reaching;
            }
        }
    }
}

fn is_setter(name: &str) -> bool {
    name.contains("for_test")
        || name.contains("_test_")
        || name.starts_with("install_test")
        || name.starts_with("set_test")
        || name.starts_with("bind_test")
        || name.starts_with("provide_test")
        || name.starts_with("remove_test")
}

/// Every writable `static` and `thread_local!` of `file`.
fn declared(file: &Parsed) -> Vec<Declared> {
    let tokens = &file.tokens;
    // The names a test-facing function (a setter, or one only a test build
    // compiles) or a test-only item of the file mentions.
    let mut setter_names = BTreeSet::new();
    for function in &file.functions {
        if is_setter(&function.name) || function.gated {
            setter_names.extend(file.body(function).iter().copied());
        }
    }
    let gated_names: BTreeSet<&str> = (0..tokens.len())
        .filter(|&i| !file.whole_file_is_test_code() && file.token_in_gate(i))
        .map(|i| tokens[i])
        .filter(|t| t.chars().next().is_some_and(char::is_alphabetic))
        .collect();
    let mut thread_locals = Vec::new();
    for at in 0..tokens.len().saturating_sub(2) {
        if tokens[at] == "thread_local" && tokens[at + 1] == "!" {
            let open = at + 2;
            let (open_token, close) = match tokens[open] {
                "{" => ("{", "}"),
                _ => ("(", ")"),
            };
            thread_locals.push(open..skip_balanced(tokens, open, open_token, close));
        }
    }
    let mut found = Vec::new();
    for at in 0..tokens.len().saturating_sub(3) {
        if tokens[at] != "static" || (at > 0 && tokens[at - 1] == "'") {
            continue;
        }
        let name_at = if tokens[at + 1] == "mut" {
            at + 2
        } else {
            at + 1
        };
        let (Some(&name), Some(&":")) = (tokens.get(name_at), tokens.get(name_at + 1)) else {
            continue;
        };
        if !name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            continue;
        }
        let mut end = name_at + 2;
        let mut depth = 0usize;
        while end < tokens.len() {
            match tokens[end] {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                ";" if depth == 0 => break,
                _ => {}
            }
            end += 1;
        }
        let declaration = &tokens[name_at + 2..end.min(tokens.len())];
        let thread_local = thread_locals.iter().any(|range| range.contains(&at));
        let mutable = thread_local
            || tokens[at + 1] == "mut"
            || declaration
                .iter()
                .any(|t| MUTABLE.contains(t) || t.starts_with("Atomic"));
        if !mutable {
            continue;
        }
        let ty: Vec<&str> = declaration
            .iter()
            .copied()
            .take_while(|t| *t != "=")
            .filter(|t| !matches!(*t, "std" | "::" | "sync"))
            .collect();
        let at_offset = offset(file.source, tokens[at]).unwrap_or(0);
        found.push(Declared {
            name: name.to_owned(),
            line: file.source[..at_offset].matches('\n').count() + 1,
            thread_local,
            in_test_code: file.in_gate(at_offset),
            named_by: if name.contains("TEST") {
                Some("named TEST")
            } else if setter_names.contains(name) {
                Some("written by a test-facing function")
            } else if gated_names.contains(name) {
                Some("named in a test-only item of its file")
            } else {
                None
            },
            lock_only: ty == ["Mutex", "<", "(", ")", ">"],
            public: at > 0 && matches!(tokens[at - 1], "pub" | ")"),
        });
    }
    found
}

/// The functions and macros of the app tests that start a test in a process
/// of its own: those that call `isolated!`, `isolated::run*`, or another such
/// function or macro. Each is a definition in one file, and a call counts
/// only when it resolves to that definition (see [`Isolators::calls`]).
struct Isolators {
    /// Where each function (`false`) or macro (`true`) of the app tests is
    /// defined, by name.
    defined: BTreeMap<(String, bool), BTreeSet<String>>,
    /// The definitions that isolate: (file, name, is macro).
    known: BTreeSet<(String, String, bool)>,
}

/// The module a file is: `x.rs` and `x/mod.rs` are `x`.
fn module_name(file: &str) -> &str {
    let (dir, name) = file.rsplit_once('/').unwrap_or(("", file));
    if name == "mod.rs" {
        dir.rsplit('/').next().unwrap_or("")
    } else {
        name.trim_end_matches(".rs")
    }
}

fn is_app_test_file(name: &str) -> bool {
    name.contains("/tests/app/") && !name.contains("/tests/app/architecture")
}

/// The functions (`false`) and macros (`true`) a file defines, with the token
/// range of each body.
fn definitions<'a>(file: &'a Parsed) -> Vec<(&'a str, bool, std::ops::Range<usize>)> {
    let mut found: Vec<_> = file
        .functions
        .iter()
        .filter(|function| !function.test)
        .map(|function| {
            (
                function.name.as_str(),
                false,
                function.body.0..function.body.1,
            )
        })
        .collect();
    for at in 0..file.tokens.len().saturating_sub(3) {
        if file.tokens[at] == "macro_rules" && file.tokens[at + 1] == "!" {
            let end = skip_balanced(&file.tokens, at + 3, "{", "}");
            found.push((file.tokens[at + 2], true, at + 3..end));
        }
    }
    found
}

impl Isolators {
    fn new(files: &[Parsed]) -> Self {
        let mut defined: BTreeMap<(String, bool), BTreeSet<String>> = BTreeMap::new();
        for file in files.iter().filter(|f| is_app_test_file(f.name)) {
            for (name, is_macro, _) in definitions(file) {
                defined
                    .entry((name.to_owned(), is_macro))
                    .or_default()
                    .insert(file.name.to_owned());
            }
        }
        let mut isolators = Self {
            defined,
            known: BTreeSet::new(),
        };
        loop {
            let before = isolators.known.len();
            for file in files.iter().filter(|f| is_app_test_file(f.name)) {
                for (name, is_macro, body) in definitions(file) {
                    if isolators.calls(file, &file.tokens[body]) {
                        isolators
                            .known
                            .insert((file.name.to_owned(), name.to_owned(), is_macro));
                    }
                }
            }
            if isolators.known.len() == before {
                return isolators;
            }
        }
    }

    /// Whether `tokens`, written in `file`, start a process of their own:
    /// `isolated!`, `isolated::run*`, or a call that resolves to a function
    /// or macro that does. A name resolves to the definition in the file
    /// that calls it, when there is one (a local `fn launch` is not another
    /// file's `launch`). Otherwise `module::name` resolves to that module's
    /// definition; a bare name resolves to the one definition of the app
    /// tests, or, when several files define it, to those whose module the
    /// file imports it from.
    fn calls(&self, file: &Parsed, tokens: &[&str]) -> bool {
        (0..tokens.len().saturating_sub(1)).any(|at| {
            let w = &tokens[at..];
            if w[0] == "isolated"
                && w.len() > 2
                && (w[1] == "!" || (w[1] == "::" && w[2].starts_with("run")))
            {
                return true;
            }
            let is_macro = w[1] == "!";
            if !(is_macro || w[1] == "(") || (at > 0 && tokens[at - 1] == ".") {
                return false;
            }
            let qualifier = (at >= 2 && tokens[at - 1] == "::")
                .then(|| tokens[at - 2])
                .filter(|q| !matches!(*q, "super" | "self" | "crate"));
            self.resolves(file, w[0], is_macro, qualifier)
        })
    }

    fn resolves(&self, file: &Parsed, name: &str, is_macro: bool, qualifier: Option<&str>) -> bool {
        let Some(files) = self.defined.get(&(name.to_owned(), is_macro)) else {
            return false;
        };
        let isolating = |candidate: &String| {
            same_binary(candidate, file.name)
                && self
                    .known
                    .contains(&(candidate.clone(), name.to_owned(), is_macro))
        };
        if let Some(module) = qualifier {
            return files
                .iter()
                .any(|candidate| module_name(candidate) == module && isolating(candidate));
        }
        if files.contains(file.name) {
            return isolating(&file.name.to_owned());
        }
        if files.len() == 1 {
            return files.iter().all(isolating);
        }
        // Several files define the name: the file must import it from one.
        let tokens = &file.tokens;
        (0..tokens.len()).any(|at| {
            if tokens[at] != "use" {
                return false;
            }
            let end = (at..tokens.len())
                .find(|&i| tokens[i] == ";")
                .unwrap_or(tokens.len());
            let import = &tokens[at..end];
            import.contains(&name)
                && files.iter().any(|candidate| {
                    import.contains(&module_name(candidate)) && isolating(candidate)
                })
        })
    }
}

/// Whether the test `function` of `file` starts in a process of its own.
fn is_isolated(file: &Parsed, function: &Function, isolators: &Isolators) -> bool {
    let head = &file.tokens[function.body.0..function.body.1];
    // Tests of the app scenarios name themselves (`type_name_of_val(&here)`)
    // for the harness that re-runs them in a process of their own.
    head.contains(&"type_name_of_val") || isolators.calls(file, head)
}

/// The workspace-relative names of the files that are only compiled under a
/// test gate, by the `mod` declaration that brings them in (and the files
/// below one).
fn gated_files(sources: &BTreeMap<String, String>) -> BTreeSet<String> {
    let mut gated = BTreeSet::new();
    for (name, source) in sources {
        let (dir, file) = name.rsplit_once('/').unwrap_or(("", name));
        let children = if matches!(file, "mod.rs" | "lib.rs" | "main.rs") {
            dir.to_owned()
        } else {
            format!("{dir}/{}", file.trim_end_matches(".rs"))
        };
        for module in gated_module_declarations(source) {
            gated.insert(format!("{children}/{module}.rs"));
            gated.insert(format!("{children}/{module}/mod.rs"));
        }
    }
    loop {
        let before = gated.len();
        for name in sources.keys() {
            if module_parents(name)
                .iter()
                .any(|parent| gated.contains(parent))
            {
                gated.insert(name.clone());
            }
        }
        if gated.len() == before {
            return gated;
        }
    }
}

/// Where each file's parent module lives: `dir/x.rs` is declared by
/// `dir.rs` or `dir/mod.rs`; `dir/mod.rs` by the parent directory's file.
fn module_parents(name: &str) -> Vec<String> {
    let Some((dir, file)) = name.rsplit_once('/') else {
        return Vec::new();
    };
    if file == "mod.rs" {
        return match dir.rsplit_once('/') {
            Some((up, _)) => vec![format!("{dir}.rs"), format!("{up}/mod.rs")],
            None => Vec::new(),
        };
    }
    vec![format!("{dir}.rs"), format!("{dir}/mod.rs")]
}

/// The crate a workspace-relative file belongs to (`crates/<name>/..`).
fn crate_of(file: &str) -> String {
    file.split('/').nth(1).unwrap_or("").to_owned()
}

/// Whether `file` can name items of `owner`: a file under `tests/` belongs to
/// one test binary (`tests/<name>/..` or `tests/<name>.rs`), whose items no
/// other binary and no `src` file can reach; `tests/common` is shared by the
/// binaries of its crate.
fn same_binary(owner: &str, file: &str) -> bool {
    let binary = |name: &str| {
        let (head, rest) = name.split_once("/tests/")?;
        let first = rest.split('/').next()?.trim_end_matches(".rs");
        Some((head.to_owned(), first.to_owned()))
    };
    match (binary(owner), binary(file)) {
        (None, _) => true,
        (Some((krate, shared)), Some((other, _))) if shared == "common" => krate == other,
        (Some(own), Some(theirs)) => own == theirs,
        (Some(_), None) => false,
    }
}

/// A hook that two or more non-isolated tests of one process can reach.
struct Site {
    file: String,
    name: String,
    line: usize,
    thread_local: bool,
    why: &'static str,
    /// The non-isolated tests that reach it, as `file::test`.
    tests: Vec<String>,
}

fn workspace_sources() -> BTreeMap<String, String> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut all = BTreeMap::new();
    for krate in CRATES {
        for part in ["src", "tests"] {
            let root = workspace.join("crates").join(krate).join(part);
            if !root.is_dir() {
                continue;
            }
            let mut files = Vec::new();
            sources(&root, &mut files);
            for file in files {
                let name = file_name(&workspace, &file);
                all.insert(name, std::fs::read_to_string(&file).unwrap());
            }
        }
    }
    all
}

/// The hooks that need a row.
///
/// A candidate is a writable static that test code writes (see the module
/// documentation). The tests that reach it are the `#[test]` functions that,
/// through calls within their own file, mention it or one of the
/// test-facing functions of its file that name it. Tests that start in a
/// process of their own do not count. One test that installs a hook alone
/// is the "one installer" case and passes; two or more need a row.
fn sites(sources: &BTreeMap<String, String>) -> Vec<Site> {
    let gated = gated_files(sources);
    let files: Vec<Parsed> = sources
        .iter()
        .map(|(name, source)| Parsed::new(name, source, &gated))
        .collect();
    let isolating = Isolators::new(&files);
    // Other files reach a hook by names that are theirs alone: a function
    // defined once in the sweep, not `get` or `new`.
    let mut definitions: BTreeMap<&str, usize> = BTreeMap::new();
    for file in &files {
        for function in &file.functions {
            *definitions.entry(function.name.as_str()).or_default() += 1;
        }
    }
    let distinctive =
        |name: &&str| definitions.get(*name).copied().unwrap_or(0) <= 3 && name.len() >= 7;
    let mut found = Vec::new();
    for owner in &files {
        for item in declared(owner) {
            let reached = item.in_test_code || item.named_by.is_some();
            if !reached || item.lock_only {
                continue;
            }
            // What tests call to get at it: the static itself and the
            // functions of its file that only test builds compile or that
            // are named for tests (or, in a test-only file, every function
            // that names it), and the functions that call those.
            let mut names: BTreeSet<&str> = BTreeSet::from([item.name.as_str()]);
            let test_facing = |function: &Function| {
                owner.whole_file_is_test_code()
                    || item.in_test_code
                    || function.gated
                    || is_setter(&function.name)
            };
            loop {
                let before = names.len();
                for function in &owner.functions {
                    if !function.test
                        && !UBIQUITOUS.contains(&function.name.as_str())
                        && test_facing(function)
                        && owner.body(function).iter().any(|t| names.contains(t))
                    {
                        names.insert(function.name.as_str());
                    }
                }
                if names.len() == before {
                    break;
                }
            }
            let owner_types: BTreeSet<&str> = owner
                .tokens
                .windows(2)
                .filter(|w| matches!(w[0], "struct" | "enum" | "trait" | "type" | "union"))
                .map(|w| w[1])
                .collect();
            let outside: BTreeSet<&str> = names
                .iter()
                .copied()
                .filter(|name| {
                    (*name == item.name && item.public)
                        || (distinctive(name)
                            && owner
                                .functions
                                .iter()
                                .any(|function| function.name == *name && function.public))
                })
                .collect();
            let mut tests = Vec::new();
            for file in &files {
                let sought = if file.name == owner.name {
                    &names
                } else {
                    &outside
                };
                if !same_binary(owner.name, file.name) {
                    continue;
                }
                if crate_of(file.name) != crate_of(owner.name)
                    && !file
                        .identifiers
                        .contains(crate_of(owner.name).replace('-', "_").as_str())
                {
                    continue;
                }
                if !sought
                    .iter()
                    .chain(names.iter().filter(|_| file.name != owner.name))
                    .any(|name| file.identifiers.contains(name))
                {
                    continue;
                }
                let reaching = file.reaching(
                    sought,
                    (file.name != owner.name).then_some((&owner_types, &names)),
                );
                for function in &file.functions {
                    if function.test
                        && reaching.contains(function.name.as_str())
                        && !is_isolated(file, function, &isolating)
                    {
                        tests.push(format!("{}::{}", file.name, function.name));
                    }
                }
            }
            tests.sort();
            tests.dedup();
            if tests.len() < 2 {
                continue;
            }
            found.push(Site {
                file: owner.name.to_owned(),
                name: item.name,
                line: item.line,
                thread_local: item.thread_local,
                why: if item.in_test_code {
                    "declared in test-only code"
                } else {
                    item.named_by.unwrap_or("")
                },
                tests,
            });
        }
    }
    found
}

/// The function names a file defines.
fn defined_functions(source: &str) -> BTreeSet<String> {
    let tokens = rust_tokens(source);
    tokens
        .windows(2)
        .filter(|pair| pair[0] == "fn")
        .map(|pair| pair[1].to_owned())
        .collect()
}

fn row_files() -> BTreeSet<(&'static str, &'static str)> {
    SHARED_TEST_HOOKS
        .iter()
        .map(|&(file, name, _, _)| (file, name))
        .collect()
}

#[test]
fn process_wide_test_hooks_are_isolated_scoped_or_listed_with_a_reason() {
    let sources = workspace_sources();
    let found = sites(&sources);
    let listed = row_files();
    let unlisted: Vec<String> = found
        .iter()
        .filter(|site| !listed.contains(&(site.file.as_str(), site.name.as_str())))
        .map(|site| {
            format!(
                "{}:{}: {} `{}` ({}), reached by {} tests: {}",
                site.file,
                site.line,
                if site.thread_local {
                    "thread_local"
                } else {
                    "static"
                },
                site.name,
                site.why,
                site.tests.len(),
                site.tests.join(", ")
            )
        })
        .collect();
    assert!(
        unlisted.is_empty(),
        "a process-wide test hook is shared by every test of its process \
         (docs/test-stability.md category 12). Scope it per test or per app instance, \
         start the tests that use it with `isolated!()`, or add a row to \
         shared-test-hooks.tsv with its owning function and why it is safe:\n{}",
        unlisted.join("\n")
    );
    let present: BTreeSet<(String, String)> = found
        .iter()
        .map(|site| (site.file.clone(), site.name.clone()))
        .collect();
    let expected: BTreeSet<(String, String)> = listed
        .iter()
        .map(|&(file, name)| (file.to_owned(), name.to_owned()))
        .collect();
    let retained: BTreeSet<(String, String)> = expected.intersection(&present).cloned().collect();
    let row = |(file, name): &(String, String)| {
        let &(_, _, owner, reason) = SHARED_TEST_HOOKS
            .iter()
            .find(|&&(path, symbol, _, _)| path == file && symbol == name)
            .unwrap();
        format!("{file}\t{name}\t{owner}\t{reason}")
    };
    if bless_rows("shared-test-hooks", &expected, &retained, row) {
        return;
    }
    let gone: Vec<_> = expected.difference(&retained).collect();
    assert!(
        gone.is_empty(),
        "shared-test-hooks.tsv lists statics that are gone or that fewer than two \
         non-isolated tests reach now; remove the rows (IPTV_ARCHITECTURE_BLESS=1 does it): \
         {gone:?}"
    );
}

#[test]
fn every_row_names_its_owner_and_says_why_it_is_safe() {
    let sources = workspace_sources();
    for &(file, name, owner, reason) in SHARED_TEST_HOOKS.iter() {
        let source = sources
            .get(file)
            .unwrap_or_else(|| panic!("{file} (row `{name}`) is not a source file of the sweep"));
        assert!(
            reason.split_whitespace().count() >= 3,
            "{file} `{name}`: say why the hook is safe"
        );
        assert!(!owner.trim().is_empty(), "{file} `{name}` needs an owner");
        let functions = defined_functions(source);
        for owning in owner.split(',').map(str::trim) {
            assert!(
                functions.contains(owning),
                "{file} `{name}`: owner `{owning}` is not a function of the file; name the \
                 test, or the helper that every installing test calls, that owns the hook"
            );
        }
    }
}

#[cfg(test)]
mod scanner {
    use super::*;

    fn sources_of(files: &[(&str, &str)]) -> BTreeMap<String, String> {
        files
            .iter()
            .map(|&(name, text)| (name.to_owned(), text.to_owned()))
            .collect()
    }

    /// `(file, static)` of each hook two or more non-isolated tests reach.
    fn shared(files: &[(&str, &str)]) -> Vec<(String, String)> {
        sites(&sources_of(files))
            .into_iter()
            .map(|site| (site.file, site.name))
            .collect()
    }

    fn declared_in(source: &str, name: &str) -> Vec<Declared> {
        let gated = BTreeSet::new();
        declared(&Parsed::new(name, source, &gated))
    }

    #[test]
    fn a_static_in_a_test_file_is_a_candidate_whatever_its_layout() {
        let found = declared_in(
            "static GATE: Mutex<Option<u8>> =\n    Mutex::new(None);\nstatic LABELS: &[&str] = &[\"a\"];\n",
            "crates/a/tests/it/x.rs",
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "GATE");
        assert!(found[0].in_test_code);
        let local = declared_in(
            "thread_local! {\n    static SEEN: Cell<u8> = const { Cell::new(0) };\n}\n",
            "crates/a/tests/it/x.rs",
        );
        assert_eq!(local.len(), 1);
        assert!(local[0].thread_local);
        assert!(
            declared_in(
                "fn f(x: &'static str) {}\nstatic NAME: &str = \"x\";\n",
                "crates/a/tests/it/x.rs"
            )
            .is_empty()
        );
    }

    #[test]
    fn a_static_in_shipped_code_is_a_candidate_only_when_a_test_reaches_it() {
        let shipped = |source: &str| declared_in(source, "crates/a/src/x.rs");
        assert_eq!(
            shipped("static COUNT: AtomicU64 = AtomicU64::new(0);\n")[0].named_by,
            None
        );
        let gated = shipped(
            "static COUNT: AtomicU64 = AtomicU64::new(0);\n#[cfg(test)]\nmod tests {\n    fn t() { COUNT.store(1, Relaxed); }\n}\n",
        );
        assert!(gated[0].named_by.is_some() && !gated[0].in_test_code);
        let setter = shipped(
            "static SLOT: OnceLock<u8> = OnceLock::new();\npub fn install_test_slot(v: u8) { let _ = SLOT.set(v); }\n",
        );
        assert!(setter[0].named_by.is_some());
        let named = shipped("static TEST_HANDLER: AtomicU8 = AtomicU8::new(0);\n");
        assert_eq!(named[0].named_by, Some("named TEST"));
        let gated_fn = shipped(
            "static SLOT: AtomicU8 = AtomicU8::new(0);\n#[cfg(any(test, feature = \"test-support\"))]\npub fn set_slot(v: u8) { SLOT.store(v, Relaxed); }\n",
        );
        assert!(gated_fn[0].named_by.is_some());
    }

    #[test]
    fn every_spelling_of_a_test_gate_counts() {
        for gate in [
            "#[cfg(test)]",
            "#[cfg(all(test, unix))]",
            "#[cfg(feature = \"test-support\")]",
            "#[cfg(any(test, feature = \"test-support\"))]",
            "#[cfg(all(unix,\n    test))]",
        ] {
            let source = format!(
                "{gate}\nstatic G: Mutex<u8> = Mutex::new(0);\nstatic S: Mutex<u8> = Mutex::new(0);\n"
            );
            let found = declared_in(&source, "crates/a/src/x.rs");
            assert!(found[0].in_test_code, "{gate}");
            assert!(!found[1].in_test_code, "{gate}");
        }
        for gate in [
            "#[cfg(not(test))]",
            "#[cfg(any(test, unix))]",
            "#[cfg(unix)]",
        ] {
            let source = format!("{gate}\nstatic G: Mutex<u8> = Mutex::new(0);\n");
            assert!(
                !declared_in(&source, "crates/a/src/x.rs")[0].in_test_code,
                "{gate}"
            );
        }
    }

    #[test]
    fn a_bare_mutex_is_a_lock_and_not_a_hook() {
        let lock = declared_in(
            "static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());\n",
            "crates/a/tests/it/x.rs",
        );
        assert!(lock[0].lock_only);
        let state = declared_in(
            "static LOCK: Mutex<u8> = Mutex::new(0);\n",
            "crates/a/tests/it/x.rs",
        );
        assert!(!state[0].lock_only);
    }

    #[test]
    fn two_non_isolated_tests_that_share_a_static_are_found() {
        // The old `WORKER_GATE`: one slot, two tests that both install it.
        let found = shared(&[(
            "crates/a/tests/it/x.rs",
            "static GATE: Mutex<Option<u8>> = Mutex::new(None);\n\
             fn install() { *GATE.lock().unwrap() = Some(1); }\n\
             #[test]\nfn first() { install(); }\n\
             #[test]\nfn second() { install(); }\n",
        )]);
        assert_eq!(
            found,
            [("crates/a/tests/it/x.rs".to_owned(), "GATE".to_owned())]
        );
    }

    #[test]
    fn one_installer_isolated_tests_and_locks_pass() {
        let one = "static GATE: Mutex<Option<u8>> = Mutex::new(None);\n\
                   #[test]\nfn only() { *GATE.lock().unwrap() = Some(1); }\n\
                   #[test]\nfn other() { }\n";
        assert!(shared(&[("crates/a/tests/it/x.rs", one)]).is_empty());
        let isolated = "static GATE: Mutex<Option<u8>> = Mutex::new(None);\n\
                        #[test]\nfn first() { let Some(h) = isolated!() else { return }; *GATE.lock().unwrap() = Some(1); }\n\
                        #[test]\nfn second() { let Some(h) = isolated!() else { return }; *GATE.lock().unwrap() = Some(2); }\n";
        assert!(shared(&[("crates/a/tests/app/x.rs", isolated)]).is_empty());
        // A macro or function that starts the isolated run counts too.
        let through_helper = "macro_rules! home { () => { isolated::run(name) }; }\n\
                              static GATE: Mutex<Option<u8>> = Mutex::new(None);\n\
                              #[test]\nfn first() { let Some(h) = home!() else { return }; *GATE.lock().unwrap() = Some(1); }\n\
                              #[test]\nfn second() { let Some(h) = home!() else { return }; *GATE.lock().unwrap() = Some(2); }\n";
        assert!(shared(&[("crates/a/tests/app/x.rs", through_helper)]).is_empty());
        let one_isolated_one_not = "static GATE: Mutex<Option<u8>> = Mutex::new(None);\n\
                        #[test]\nfn first() { let Some(h) = isolated!() else { return }; *GATE.lock().unwrap() = Some(1); }\n\
                        #[test]\nfn second() { *GATE.lock().unwrap() = Some(2); }\n";
        assert!(shared(&[("crates/a/tests/app/x.rs", one_isolated_one_not)]).is_empty());
    }

    /// The static under test: two tests of `tests/app/b.rs` store into it
    /// after calling `launch()`.
    fn launching(b_launch: &str, header: &str) -> Vec<(String, String)> {
        let helper = (
            "crates/a/tests/app/a.rs",
            "pub fn launch() { let _ = isolated::run_with_env(\"x\", &[]); }\n",
        );
        let b = format!(
            "{header}static GATE: Mutex<Option<u8>> = Mutex::new(None);\n{b_launch}\
             #[test]\nfn first() {{ launch(); *GATE.lock().unwrap() = Some(1); }}\n\
             #[test]\nfn second() {{ launch(); *GATE.lock().unwrap() = Some(2); }}\n"
        );
        shared(&[helper, ("crates/a/tests/app/b.rs", &b)])
    }

    #[test]
    fn a_call_counts_as_isolated_only_when_it_resolves_to_the_isolating_function() {
        let b = ("crates/a/tests/app/b.rs".to_owned(), "GATE".to_owned());
        // Another file's `launch` is the only definition: the call is to it.
        assert!(launching("", "").is_empty());
        // A local no-op `launch` shadows it: the name collision is not isolation.
        assert_eq!(launching("fn launch() {}\n", ""), std::slice::from_ref(&b));
        // Two files define `launch`; without an import the call is unresolved.
        let other = ("crates/a/tests/app/c.rs", "pub fn launch() {}\n");
        let helper = (
            "crates/a/tests/app/a.rs",
            "pub fn launch() { isolated::run(\"x\"); }\n",
        );
        let body = "static GATE: Mutex<Option<u8>> = Mutex::new(None);\n\
                    #[test]\nfn first() { launch(); *GATE.lock().unwrap() = Some(1); }\n\
                    #[test]\nfn second() { launch(); *GATE.lock().unwrap() = Some(2); }\n";
        let bare = body.to_string();
        assert_eq!(
            shared(&[helper, other, ("crates/a/tests/app/b.rs", &bare)]),
            std::slice::from_ref(&b)
        );
        // The same file importing the isolating one is resolved.
        let imported = format!("use super::a::launch;\n{body}");
        assert!(shared(&[helper, other, ("crates/a/tests/app/b.rs", &imported)]).is_empty());
        // A path call names its module.
        let by_path = body.replace("launch()", "a::launch()");
        assert!(shared(&[helper, other, ("crates/a/tests/app/b.rs", &by_path)]).is_empty());
        let by_wrong_path = body.replace("launch()", "c::launch()");
        assert_eq!(
            shared(&[helper, other, ("crates/a/tests/app/b.rs", &by_wrong_path)]),
            [b]
        );
        // A lib test cannot reach an app test's helper.
        let lib = "static GATE: Mutex<Option<u8>> = Mutex::new(None);\n\
                   #[test]\nfn first() { launch(); *GATE.lock().unwrap() = Some(1); }\n\
                   #[test]\nfn second() { launch(); *GATE.lock().unwrap() = Some(2); }\n";
        assert_eq!(
            shared(&[helper, ("crates/a/src/tests.rs", lib)]).len(),
            1,
            "a lib test is never isolated by an app test's helper"
        );
    }

    #[test]
    fn a_setter_global_used_by_two_lib_tests_is_found_across_files() {
        let hook = (
            "crates/a/src/hook.rs",
            "static SLOT: AtomicU8 = AtomicU8::new(0);\n\
             pub fn set_slot_for_test(v: u8) { SLOT.store(v, Relaxed); }\n\
             pub fn slot() -> u8 { SLOT.load(Relaxed) }\n",
        );
        let users = (
            "crates/a/src/users.rs",
            "#[cfg(test)]\nmod tests {\n\
             #[test]\nfn one() { crate::hook::set_slot_for_test(1); }\n\
             #[test]\nfn two() { crate::hook::set_slot_for_test(2); }\n}\n",
        );
        let found = shared(&[hook, users]);
        assert_eq!(
            found,
            [("crates/a/src/hook.rs".to_owned(), "SLOT".to_owned())]
        );
        // The reader alone is not a writer: tests that only read through the
        // shipped accessor do not reach it.
        let readers = (
            "crates/a/src/users.rs",
            "#[cfg(test)]\nmod tests {\n\
             #[test]\nfn one() { crate::hook::slot(); }\n\
             #[test]\nfn two() { crate::hook::slot(); }\n}\n",
        );
        assert!(shared(&[hook, readers]).is_empty());
    }

    #[test]
    fn a_thread_local_that_two_tests_set_is_found() {
        let found = shared(&[(
            "crates/a/src/x.rs",
            "thread_local! { static CURRENT: Cell<u8> = const { Cell::new(0) }; }\n\
             #[cfg(test)]\nmod tests {\n\
             fn set(v: u8) { CURRENT.set(v); }\n\
             #[test]\nfn one() { set(1); }\n#[test]\nfn two() { set(2); }\n}\n",
        )]);
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn modules_declared_under_a_test_gate_are_test_files() {
        let sources = sources_of(&[
            (
                "crates/a/src/lib.rs",
                "#[cfg(test)]\nmod tests_only;\n#[cfg(feature = \"test-support\")]\npub mod support;\nmod shipped;\n",
            ),
            ("crates/a/src/tests_only.rs", "mod child;\n"),
            ("crates/a/src/tests_only/child.rs", ""),
            ("crates/a/src/support/mod.rs", "mod inner;\n"),
            ("crates/a/src/support/inner.rs", ""),
            ("crates/a/src/shipped.rs", ""),
        ]);
        let gated = gated_files(&sources);
        for name in [
            "crates/a/src/tests_only.rs",
            "crates/a/src/tests_only/child.rs",
            "crates/a/src/support/mod.rs",
            "crates/a/src/support/inner.rs",
        ] {
            assert!(gated.contains(name), "{name}");
        }
        assert!(!gated.contains("crates/a/src/shipped.rs"));
        assert!(!gated.contains("crates/a/src/lib.rs"));
    }
}
