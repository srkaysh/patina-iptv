use super::*;

/// The input actions NSH's `Headless` takes a selector for, and that Patina's
/// `Headless` wrapper therefore waits for (docs/test-stability.md category 1:
/// acting before the container mounts). NSH's own methods fail at once on a
/// missing target; the wrapper's methods of the same names wait first, and a
/// method call on the wrapper finds them before it reaches NSH's through
/// `Deref`/`DerefMut`.
const INPUT_ACTIONS: &[&str] = &[
    "press",
    "press_at",
    "long_press",
    "long_press_at",
    "drag",
    "drag_and_hold",
    "type_text",
    "clear",
    "paste",
    "submit",
    "compose",
    "scroll",
    "wheel",
    "hover",
    "right_click",
    "drop_files",
    "drop_text",
    "set_sheet_detent",
];

/// Selector-taking methods of NSH's `Headless` that are waits, not input.
const NSH_SELECTOR_WAITS: &[&str] = &["wait_for", "wait_for_within", "wait_for_gone"];

/// The `&mut self` methods of NSH's `Headless` whose first argument is a
/// selector: every action a test can aim at a view.
fn nsh_selector_methods(source: &str) -> BTreeSet<String> {
    let tokens = rust_tokens(source);
    let mut names = BTreeSet::new();
    for i in 0..tokens.len().saturating_sub(8) {
        if tokens[i] == "pub"
            && tokens[i + 1] == "fn"
            && tokens[i + 3] == "("
            && tokens[i + 4] == "&"
            && tokens[i + 5] == "mut"
            && tokens[i + 6] == "self"
            && tokens[i + 7] == ","
            && tokens[i + 8] == "selector"
        {
            names.insert(tokens[i + 2].to_owned());
        }
    }
    names
}

/// The body of `pub fn <name>` in `source`: from its name to the next
/// function of the same `impl`.
fn wrapper_body<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    let start = source.find(&format!("    pub fn {name}("))?;
    let rest = &source[start + 1..];
    let end = rest
        .find("\n    pub fn ")
        .or_else(|| rest.find("\n    fn "))
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

/// Whether the wrapper `body` waits for its target (any `wait_for_*_target`
/// helper) before it sends the input.
fn waits_before_input(body: &str) -> bool {
    let wait = body.find("self.wait_for_");
    let send = body.find("self.input(");
    matches!((wait, send), (Some(w), Some(s)) if w < s)
}

/// The sites in `source` that call a raw NSH input action around the wrapper:
/// `DerefMut::deref_mut(&mut app).type_text(…)`, `(*app).type_text(…)`, or a
/// `deref_mut` or `&mut *` whose result is kept and so can be aimed at anything later.
fn raw_input_calls(source: &str) -> Vec<String> {
    let tokens = rust_tokens(source);
    let mut hits = Vec::new();
    for i in 0..tokens.len() {
        // `deref_mut( … ).action(`; any other `deref_mut` keeps a raw handle.
        if tokens[i] == "deref_mut" && tokens.get(i + 1) == Some(&"(") {
            let end = skip_balanced(&tokens, i + 1, "(", ")");
            let method = (tokens.get(end) == Some(&".")).then(|| tokens.get(end + 1).copied());
            match method.flatten() {
                Some(name) if !INPUT_ACTIONS.contains(&name) => {}
                Some(name) => hits.push(format!("deref_mut(…).{name}(…)")),
                None => hits.push("deref_mut(…) kept as a raw handle".to_owned()),
            }
        }
        // `&mut *app` and `&mut **app` take a raw handle that can be aimed at
        // anything later (`let raw = &mut *app; raw.type_text(..)`). No test
        // reborrows through a deref, so any such form is rejected.
        if tokens[i] == "&" && tokens.get(i + 1) == Some(&"mut") && tokens.get(i + 2) == Some(&"*")
        {
            hits.push("`&mut *` reborrow kept as a raw handle".to_owned());
        }
        // `(*app).action(` and `(**app).action(`.
        if tokens[i] == "(" {
            let mut j = i + 1;
            while tokens.get(j) == Some(&"*") {
                j += 1;
            }
            if j > i + 1
                && tokens.get(j + 1) == Some(&")")
                && tokens.get(j + 2) == Some(&".")
                && let Some(&name) = tokens.get(j + 3)
                && INPUT_ACTIONS.contains(&name)
            {
                hits.push(format!("(*{})…{name}(…)", tokens[j]));
            }
        }
    }
    hits
}

/// Test code reaches NSH's `Headless` through `Deref`/`DerefMut`. A method
/// call finds the wrapper's own methods first, so `app.type_text(…)` waits
/// for its target. This rejects the forms that skip them: an explicit
/// `deref_mut`, or a `(*app)` deref, that names an input action. Only the
/// kit's own contract tests, which check what NSH does, may.
#[test]
fn tests_never_call_a_raw_nsh_input_action_around_the_wrapper() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/app");
    let mut files = Vec::new();
    sources(&root, &mut files);
    files.sort();
    let mut violations = Vec::new();
    for file in files {
        let name = file_name(&root, &file);
        if name == "headless_contract.rs"
            || name == "headless.rs"
            || name.starts_with("architecture")
        {
            continue;
        }
        let source = std::fs::read_to_string(&file).unwrap();
        for hit in raw_input_calls(&source) {
            violations.push(format!("tests/app/{name}: {hit}"));
        }
    }
    assert!(
        violations.is_empty(),
        "raw NSH input actions skip the wrapper's wait for the target; call the \
         `Headless` method (`app.type_text(…)`) instead:\n{}",
        violations.join("\n")
    );
}

#[test]
fn raw_input_detector_catches_deref_forms_and_kept_handles() {
    let source = "
        std::ops::DerefMut::deref_mut(&mut app).type_text(\"id:f\", \"x\").unwrap();
        (*app).press(\"id:b\").unwrap();
        (**app).submit(\"id:f\").unwrap();
        let raw = app.deref_mut();
        let raw = &mut *app;
        let raw = &mut **app;
    ";
    assert_eq!(raw_input_calls(source).len(), 6);

    let allowed = "
        std::ops::DerefMut::deref_mut(&mut app)
            .wait_until(\"pick\", WAIT, |screen| ready(screen))
            .unwrap();
        let text = (*node.text).clone();
        // (*app).press(\"id:commented\")
        app.type_text(\"id:f\", \"x\").unwrap();
    ";
    assert!(raw_input_calls(allowed).is_empty());
}

/// Every selector-taking action NSH's `Headless` has needs a wrapper that
/// waits for its target. Read from NSH's source (a path dependency), so an
/// action added there fails here until the wrapper waits for it too.
#[test]
fn every_nsh_selector_action_has_a_waiting_wrapper() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = std::fs::read_to_string(manifest.join("../../Cargo.toml")).unwrap();
    let nsh = workspace
        .lines()
        .find_map(|line| {
            line.strip_prefix("nsh-testing = { path = \"")
                .and_then(|rest| rest.split('"').next())
        })
        .expect("workspace Cargo.toml names the nsh-testing path");
    let headless = manifest.join("../..").join(nsh).join("src/headless");
    let mut nsh_actions = BTreeSet::new();
    for entry in std::fs::read_dir(&headless).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "rs") {
            nsh_actions.extend(nsh_selector_methods(
                &std::fs::read_to_string(path).unwrap(),
            ));
        }
    }
    for wait in NSH_SELECTOR_WAITS {
        nsh_actions.remove(*wait);
    }
    let wrapper =
        std::fs::read_to_string(manifest.join("../iptv-test-headless/src/lib.rs")).unwrap();
    let mut problems = Vec::new();
    for action in &nsh_actions {
        if !INPUT_ACTIONS.contains(&action.as_str()) {
            problems.push(format!(
                "NSH `Headless::{action}` takes a selector: add a waiting wrapper and list it in INPUT_ACTIONS"
            ));
        }
    }
    for action in INPUT_ACTIONS {
        match wrapper_body(&wrapper, action) {
            None => problems.push(format!("iptv-test-headless has no `{action}` wrapper")),
            Some(body) if !waits_before_input(body) => problems.push(format!(
                "the `{action}` wrapper does not wait for its target before it sends the input"
            )),
            Some(_) => {}
        }
    }
    assert!(
        problems.is_empty(),
        "input actions must wait for their target like `press` does:\n{}",
        problems.join("\n")
    );
}

#[test]
fn waiting_wrapper_detector_needs_the_wait_before_the_input() {
    assert!(waits_before_input(
        "fn type_text() { self.ready_for_input()?; self.wait_for_view_target(s)?; self.input(\"t\", f) }"
    ));
    assert!(!waits_before_input(
        "fn type_text() { self.ready_for_input()?; self.input(\"t\", f) }"
    ));
    assert!(!waits_before_input(
        "fn type_text() { self.input(\"t\", f)?; self.wait_for_view_target(s) }"
    ));
}
