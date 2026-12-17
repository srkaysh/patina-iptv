use super::*;

fn is_architecture_source(name: &str) -> bool {
    name == "architecture.rs" || name.starts_with("architecture/")
}

/// Whether `body` reads `name` (not as a field: `x.name`).
fn reads(body: &[&str], name: &str) -> bool {
    name != "_"
        && body
            .iter()
            .enumerate()
            .any(|(idx, &tok)| tok == name && (idx == 0 || body[idx - 1] != "."))
}

/// For `arg`, a closure (`|s| …`, `move |s: &Screen| …`): its first
/// parameter's name and its body. `None` when `arg` is no closure.
fn closure_parts<'t, 'a>(arg: &'t [&'a str]) -> Option<(&'a str, &'t [&'a str])> {
    let k = usize::from(arg.first() == Some(&"move"));
    if arg.get(k) != Some(&"|") {
        return None;
    }
    let params_start = k + 1;
    let mut angle_depth = 0usize;
    let mut group_depth = 0usize;
    let mut close = None;
    for (p, &token) in arg.iter().enumerate().skip(params_start) {
        match token {
            "<" => angle_depth += 1,
            ">" if angle_depth > 0 => angle_depth -= 1,
            "(" | "[" | "{" => group_depth += 1,
            ")" | "]" | "}" if group_depth > 0 => group_depth -= 1,
            "|" if angle_depth == 0 && group_depth == 0 => {
                close = Some(p);
                break;
            }
            _ => {}
        }
    }
    let close = close?;
    let name = arg[params_start..close]
        .iter()
        .take_while(|&&tok| tok != ":" && tok != ",")
        .copied()
        .find(|&tok| tok != "mut" && tok != "ref" && tok.chars().next().is_some_and(is_word))?;
    Some((name, &arg[close + 1..]))
}

/// For `arg`, a closure: whether it never reads its parameter. `None` when
/// `arg` is no closure.
fn closure_ignores_parameter(arg: &[&str]) -> Option<bool> {
    closure_parts(arg).map(|(name, body)| !reads(body, name))
}

/// The closure a factory's `body` returns: the last closure (`|…|` or
/// `move |…|`) that starts a statement of the body itself, or follows
/// `return` there; closures nested in calls (`iter().filter(|r| …)`) are
/// not it. Its verdict, as [`closure_ignores_parameter`] gives it.
fn returned_closure_ignores_parameter(body: &[&str]) -> Option<bool> {
    let body = match body {
        ["{", .., "}"] if group_end(body, 0) == body.len() - 1 => &body[1..body.len() - 1],
        _ => body,
    };
    let mut depth = 0usize;
    let mut returned = None;
    for (i, &token) in body.iter().enumerate() {
        let statement = i == 0 || matches!(body[i - 1], ";" | "return");
        let starts = token == "move" && body.get(i + 1) == Some(&"|")
            || token == "|" && body.get(i + 1) != Some(&"|");
        if depth == 0 && statement && starts {
            returned = Some(i);
        }
        match token {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    closure_ignores_parameter(&body[returned?..])
}

/// What a predicate handed to a wait is, as far as the scan can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Predicate {
    /// It reads the screen it is given.
    Reads,
    /// It never reads the screen it is given.
    Ignores,
    /// It is the enclosing function's parameter at this index: the
    /// function hands its callers' predicates on.
    Forwards(usize),
    /// Neither a closure nor a name the scan resolves.
    Unknown,
}

/// A test source, tokenized, with its `fn` items.
struct Scanned<'a> {
    name: String,
    tokens: Vec<&'a str>,
    fns: Vec<FnItem<'a>>,
}

impl<'a> Scanned<'a> {
    fn new(name: String, source: &'a str) -> Self {
        let tokens = rust_tokens(source);
        let fns = fn_items(&tokens);
        Self { name, tokens, fns }
    }

    /// The innermost `fn` whose body holds token `at`.
    fn enclosing(&self, at: usize) -> Option<&FnItem<'a>> {
        self.fns
            .iter()
            .filter(|item| item.body.0 <= at && at < item.body.1)
            .min_by_key(|item| item.body.1 - item.body.0)
    }

    /// The initializer span of the last `let <name> = …;` before `at` in
    /// the function that holds `at`.
    fn binding(&self, name: &str, at: usize) -> Option<(usize, usize)> {
        let from = self.enclosing(at).map_or(0, |item| item.body.0);
        let tokens = &self.tokens;
        (from..at).rev().find_map(|i| {
            let named = if tokens.get(i + 1) == Some(&"mut") {
                i + 2
            } else {
                i + 1
            };
            (tokens[i] == "let"
                && tokens.get(named) == Some(&name)
                && tokens.get(named + 1) == Some(&"=")
                && tokens.get(named + 2) != Some(&"="))
            .then(|| {
                let start = named + 2;
                let mut depth = 0usize;
                let mut end = start;
                while end < tokens.len() {
                    match tokens[end] {
                        "(" | "[" | "{" => depth += 1,
                        ")" | "]" | "}" => depth = depth.saturating_sub(1),
                        ";" if depth == 0 => break,
                        _ => {}
                    }
                    end += 1;
                }
                (start, end)
            })
        })
    }
}

/// What the predicate at `span` of `file` is: a closure; a `let` closure in
/// the same function; a `fn` taking the screen; a call of a `let` closure or
/// `fn` that returns one (`open(true)`); or the enclosing function's
/// parameter, handed on.
fn predicate(files: &[Scanned<'_>], file: usize, span: (usize, usize)) -> Predicate {
    let scanned = &files[file];
    let arg = &scanned.tokens[span.0..span.1];
    if let Some(ignores) = closure_ignores_parameter(arg) {
        return if ignores {
            Predicate::Ignores
        } else {
            Predicate::Reads
        };
    }
    // A path (`a::b::name`), or a call of one (`name(true)`).
    let mut n = 0;
    while n < arg.len() && (arg[n] == "::" || arg[n].chars().next().is_some_and(is_word)) {
        n += 1;
    }
    if n == 0 || arg[n - 1] == "::" {
        return Predicate::Unknown;
    }
    let name = arg[n - 1];
    let call = match arg.get(n) {
        None => false,
        Some(&"(") if group_end(arg, n) + 1 == arg.len() => true,
        Some(_) => return Predicate::Unknown,
    };
    let verdict = |ignores: Option<bool>| match ignores {
        Some(true) => Predicate::Ignores,
        Some(false) => Predicate::Reads,
        None => Predicate::Unknown,
    };
    if n == 1 {
        if let Some((start, end)) = scanned.binding(name, span.0) {
            let init = &scanned.tokens[start..end];
            return if call {
                verdict(
                    closure_parts(init)
                        .and_then(|(_, body)| returned_closure_ignores_parameter(body)),
                )
            } else {
                verdict(closure_ignores_parameter(init))
            };
        }
        if !call
            && let Some(index) = scanned
                .enclosing(span.0)
                .and_then(|item| item.params.iter().position(|&param| param == name))
        {
            return Predicate::Forwards(index);
        }
    }
    // A bare name is a `fn` of this file (else it may name anything: a
    // pattern binding, a `let` with a type, an import); a path's last
    // segment, one of any file's.
    let item = files
        .iter()
        .enumerate()
        .filter(|&(at, _)| n > 1 || at == file)
        .flat_map(|(at, scanned)| scanned.fns.iter().map(move |item| (at, item)))
        .filter(|(_, item)| item.name == name)
        .min_by_key(|&(at, _)| at != file);
    let Some((at, item)) = item else {
        return Predicate::Unknown;
    };
    let body = &files[at].tokens[item.body.0..item.body.1];
    if call {
        return verdict(returned_closure_ignores_parameter(body));
    }
    match item.params.iter().find(|&&param| param != "self") {
        Some(param) if reads(body, param) => Predicate::Reads,
        Some(_) => Predicate::Ignores,
        None => Predicate::Unknown,
    }
}

/// The waits in `files` whose screen predicate never reads the screen
/// (`Headless::wait_until` looks again only when a batch comes), and those
/// whose predicate the scan cannot resolve; as `file: what` lines.
///
/// Followed: closures, `let` closures in the same function, `fn` items that
/// take the screen, calls of a `let` closure or `fn` that returns a closure,
/// and helpers that hand a predicate parameter on to `wait_until` (their
/// callers' arguments are checked in turn). Not followed: predicates kept in
/// struct fields or collections, or built by a call whose closure is not
/// the first in its body; those report as unresolved.
fn screen_ignoring_waits(files: &[Scanned<'_>]) -> (Vec<String>, Vec<String>) {
    // Waits: (callee, index of the predicate among its arguments, whether
    // it is called as a method, so `self` is no argument).
    let mut waits: Vec<(String, usize, bool)> = vec![("wait_until".into(), 2, false)];
    let mut ignoring = Vec::new();
    let mut unknown = Vec::new();
    let mut checked = 0;
    while checked < waits.len() {
        let (callee, index, method_self) = waits[checked].clone();
        checked += 1;
        for (file, scanned) in files.iter().enumerate() {
            let tokens = &scanned.tokens;
            for i in 1..tokens.len().saturating_sub(1) {
                if tokens[i] != callee || tokens[i + 1] != "(" || tokens[i - 1] == "fn" {
                    continue;
                }
                let as_method = tokens[i - 1] == ".";
                // `Headless::wait_until` is a method of three arguments;
                // other types' `wait_until`s take more.
                let args = call_arguments(tokens, i + 1);
                let index = if as_method && method_self {
                    index - 1
                } else {
                    index
                };
                if callee == "wait_until" && (!as_method || args.len() != 3) {
                    continue;
                }
                let Some(&span) = args.get(index) else {
                    continue;
                };
                let line = format!("tests/app/{}: {callee}(…) predicate", scanned.name);
                match predicate(files, file, span) {
                    Predicate::Reads => {}
                    Predicate::Ignores => ignoring.push(line),
                    Predicate::Unknown => unknown.push(line),
                    Predicate::Forwards(param) => {
                        let item = scanned.enclosing(span.0).unwrap();
                        let wait = (
                            item.name.to_owned(),
                            param,
                            item.params.first() == Some(&"self"),
                        );
                        if !waits.contains(&wait) {
                            waits.push(wait);
                        }
                    }
                }
            }
        }
    }
    (ignoring, unknown)
}

/// `Headless::wait_until` only re-evaluates its predicate when the UI emits a
/// batch; waiting on external state (fakes, store, native host) with an unused
/// `Screen` parameter hangs on an idle screen. Use `Headless::wait_outside`.
///
/// Closures and named predicates are both followed ([`screen_ignoring_waits`]);
/// a predicate the scan cannot resolve fails too, so a new form cannot hide
/// one that ignores the screen.
#[test]
fn wait_until_never_ignores_screen() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/app");
    let mut paths = Vec::new();
    sources(&root, &mut paths);
    paths.sort();
    let texts: Vec<(String, String)> = paths
        .iter()
        .map(|path| {
            (
                file_name(&root, path),
                std::fs::read_to_string(path).unwrap(),
            )
        })
        .filter(|(name, _)| name != "headless.rs" && !is_architecture_source(name))
        .collect();
    let files: Vec<Scanned<'_>> = texts
        .iter()
        .map(|(name, text)| Scanned::new(name.clone(), text))
        .collect();
    let (ignoring, unknown) = screen_ignoring_waits(&files);
    assert!(
        ignoring.is_empty(),
        "`wait_until` predicates ignoring `Screen`; use `wait_outside` for non-UI state:\n{}",
        ignoring.join("\n")
    );
    assert!(
        unknown.is_empty(),
        "`wait_until` predicates the ratchet cannot follow; pass a closure, a `let` \
         closure, or a `fn` taking the screen:\n{}",
        unknown.join("\n")
    );
}

fn screen_ignoring(source: &str) -> (usize, usize) {
    let files = [Scanned::new("case.rs".into(), source)];
    let (ignoring, unknown) = screen_ignoring_waits(&files);
    (ignoring.len(), unknown.len())
}

#[test]
fn unused_screen_wait_until_detector_catches_external_polls() {
    let source = "
        app.wait_until(\"screen\", WAIT, |s| s.matches(\"id:ok\").unwrap());
        app.wait_until(\"fake\", Duration::from_secs(5), |_| ready());
        fixture.app.wait_until(\"moved\", WAIT, move |_screen| flag.load());
        app.wait_outside(\"ok\", WAIT, || ready());
    ";
    assert_eq!(screen_ignoring(source), (2, 0));
}

#[test]
fn unused_screen_wait_until_detector_handles_named_and_underscore_usage() {
    let source = "
        app.wait_until(\"used underscore\", WAIT, |_screen| _screen.shows(\"ok\"));
        app.wait_until(\"unused named\", WAIT, |screen| ready());
        app.wait_until(\"field access only\", WAIT, |screen| other.screen());
    ";
    assert_eq!(screen_ignoring(source), (2, 0));
}

#[test]
fn unused_screen_wait_until_detector_handles_typed_parameters() {
    let source = "
        app.wait_until(\"typed used\", WAIT, |screen: &Screen| screen.shows(\"ok\"));
        app.wait_until(\"typed unused\", WAIT, |screen: &nsh_testing::Screen| ready());
        app.wait_until(\"typed wildcard\", WAIT, |_: &Screen| ready());
    ";
    assert_eq!(screen_ignoring(source), (2, 0));
}

#[test]
fn unused_screen_wait_until_detector_handles_comments_and_url_strings() {
    let source = r#"
        app.wait_until("http://example.test/a", WAIT, |screen| ready());
        // app.wait_until("commented out", WAIT, |_| ready());
        /* app.wait_until("block /* nested */ comment", WAIT, |_| ready()); */
        app.wait_until("with inline comment", /* ignore */ WAIT, |s /* : &Screen */| s.shows("ok"));
    "#;
    assert_eq!(screen_ignoring(source), (1, 0));
}

#[test]
fn unused_screen_wait_until_detector_follows_named_predicates() {
    // `personalization::loaded_stream` before it waited with `wait_outside`.
    let source = r#"
        pub fn loaded_stream(app: &mut Headless, opened: &Opened, url: &str) {
            let authorized = |_: &nsh_testing::Screen| {
                opened.lock().unwrap().last().is_some_and(|last| last == url)
            };
            step(app.wait_until("authorized synthetic stream", TIMEOUT, authorized));
        }
    "#;
    assert_eq!(screen_ignoring(source), (1, 0));
    let source = r#"
        fn visible(screen: &Screen) -> bool { screen.shows("ok") }
        fn idle(_screen: &Screen) -> bool { ready() }
        fn shown(open: bool) -> impl Fn(&Screen) -> bool { move |s| s.shows("x") == open }
        fn stored(at: usize) -> impl Fn(&Screen) -> bool {
            let rows = all().iter().filter(|r| r.ok).count();
            move |_| rows > at
        }
        fn case(app: &mut Headless) {
            let open = |open: bool| move |s: &Screen| s.shows("y") == open;
            let gone = |_: usize| move |_s: &Screen| ready();
            app.wait_until("a", WAIT, visible);
            app.wait_until("b", WAIT, crate::here::idle);
            app.wait_until("c", WAIT, shown(true));
            app.wait_until("d", WAIT, stored(1));
            app.wait_until("e", WAIT, open(true));
            app.wait_until("f", WAIT, gone(2));
        }
    "#;
    assert_eq!(screen_ignoring(source), (3, 0));
}

#[test]
fn unused_screen_wait_until_detector_follows_helpers_and_reports_unknown_forms() {
    let source = r#"
        fn helper(app: &mut Headless, done: impl Fn(&Screen) -> bool) {
            step(app.wait_until("helper", WAIT, done));
        }
        impl Rig {
            fn wait(&mut self, what: &str, done: impl Fn(&Screen) -> bool) {
                step(self.app.wait_until(what, WAIT, done));
            }
        }
        fn case(app: &mut Headless, rig: &mut Rig) {
            helper(app, |_| ready());
            helper(app, |s| s.shows("ok"));
            rig.wait("fake", |_| ready());
            rig.wait("screen", |s| s.shows("ok"));
            app.wait_until("kept", WAIT, predicates[0]);
            for visible in [true] { app.wait_until("pattern", WAIT, visible); }
            player.wait_until(app, &server, "another type's", |_| ready());
        }
    "#;
    assert_eq!(screen_ignoring(source), (2, 2));
}

/// Keep legacy waits local to the function that needs them. Removing a sleep
/// in one scenario must never buy a sleep in another, even in the same file.
fn stability_counts(file: &Scanned<'_>) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for i in 0..file.tokens.len() {
        let rest = &file.tokens[i..];
        let rule = match rest {
            [
                "Headless",
                "::",
                "start" | "start_with_text_engine",
                "(" | "::",
                ..,
            ] => "system-clock",
            ["sleep", "(", ..] if i == 0 || !matches!(file.tokens[i - 1], "." | "fn") => "sleep",
            [".", "idle", "(", ..] => "idle",
            ["occupy_writer", "(", ..] => "timed-writer",
            [".", "notify_waiters", "(", ..] => "notify-waiters",
            ["Instant", "::", "now", "(", ")", "+", duration @ ..]
                if duration.starts_with(&["Duration", "::"])
                    || duration.starts_with(&["std", "::", "time", "::", "Duration", "::"]) =>
            {
                "unscaled-deadline"
            }
            ["#", "[", "ignore", ..] => "ignore",
            _ => continue,
        };
        let function = if rule == "ignore" {
            file.fns.iter().find(|item| item.body.0 > i)
        } else {
            file.enclosing(i)
        };
        let name = function.map_or("<module>", |item| item.name);
        *counts
            .entry(format!("{}::{name} {rule}", file.name))
            .or_default() += 1;
    }
    counts
}

#[test]
fn stability_exceptions_only_shrink() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/app");
    let mut paths = Vec::new();
    sources(&root, &mut paths);
    let mut actual = BTreeMap::new();
    for path in paths {
        let name = file_name(&root, &path);
        if !is_architecture_source(&name) {
            let source = std::fs::read_to_string(path).unwrap();
            actual.extend(stability_counts(&Scanned::new(name, &source)));
        }
    }
    let expected = TEST_STABILITY
        .iter()
        .map(|&(key, n)| (key.to_owned(), n))
        .collect();
    if bless_counts("test-stability", &expected, &actual, true) {
        return;
    }
    let mut changes = Vec::new();
    for (key, n) in &actual {
        if *n > expected.get(key).copied().unwrap_or_default() {
            changes.push(format!("{key}\t{n}"));
        }
    }
    assert!(
        changes.is_empty(),
        "New stability exceptions in tests/app (docs/test-stability.md):\n{}\n\
         Use start_controlled, wait_for/wait_outside, assert_quiet for quiescence, \
         hold_writer, watch, or scaled_duration. Keep scenarios enabled.",
        changes.join("\n")
    );
    let stale: Vec<_> = expected
        .iter()
        .filter(|(key, n)| actual.get(*key) != Some(n))
        .collect();
    assert!(
        stale.is_empty(),
        "Shrink test-stability.tsv with IPTV_ARCHITECTURE_BLESS=1: {stale:?}"
    );
}

#[test]
fn stability_counts_distinguish_scenarios_and_skip_safe_forms() {
    let source = r#"
        #[ignore = "example"]
        fn old() {
            Headless::start_with_text_engine::<Engine, _>(cfg, f);
            std::thread::sleep(d);
            sleep(d);
            app.idle(d);
            iptv_app::occupy_writer(d);
            latch.notify_waiters();
            let end = std::time::Instant::now() + Duration::from_secs(2);
        }
        fn new() {
            crate::Headless::start(cfg);
            thread::sleep(d);
            let end = Instant::now() + std::time::Duration::from_secs(3);
        }
        fn safe() {
            // Headless::start(cfg);
            let example = "app.idle(d); #[ignore] sleep(d)";
            Headless::start_controlled(cfg);
            app.wait_outside("ready", WAIT, || ready());
            let end = Instant::now() + crate::isolated::scaled_duration(d);
            let gate = iptv_app::hold_writer();
        }
    "#;
    let counts = stability_counts(&Scanned::new("case.rs".into(), source));
    let expected = [
        ("old ignore", 1),
        ("old system-clock", 1),
        ("old sleep", 2),
        ("old idle", 1),
        ("old timed-writer", 1),
        ("old notify-waiters", 1),
        ("old unscaled-deadline", 1),
        ("new system-clock", 1),
        ("new sleep", 1),
        ("new unscaled-deadline", 1),
    ];
    assert_eq!(
        counts,
        expected
            .into_iter()
            .map(|(key, n)| (format!("case.rs::{key}"), n))
            .collect()
    );
}

/// Exact sorted list of `tests/app/` files whose batch observers
/// (`app.observe(…)`) lock state of their own (`.lock()` in the closure),
/// with how many such observers each has.
///
/// What an observer records comes in as the test applies the app's
/// batches, so a test that reads it right after an action, without waiting
/// for what it needs, can read the state from before the action (#792).
/// New observers record into a `recorded::Recorded`, which has no plain
/// read: a test waits for what it needs (`wait`, `run_until`) or checks what
/// never happened (`never`). Shrink-only: lower a file's count, or drop the
/// file, as its observers move to `Recorded`.
const OBSERVERS_LOCKING_STATE: &[(&str, usize)] = &[
    ("archive_external.rs", 1),
    ("casting.rs", 1),
    ("combined_playlists.rs", 3),
    ("combined_resume.rs", 1),
    ("cov_data_player.rs", 1),
    ("desktop_workflows.rs", 1),
    ("foundation_repair.rs", 1),
    ("guide_check_recovery.rs", 1),
    ("guide_player_windows.rs", 1),
    ("guide_scroll_cost.rs", 1),
    ("interface_languages.rs", 1),
    ("ipad_windows.rs", 1),
    ("multiview_menu.rs", 1),
    ("parental.rs", 1),
    ("performance.rs", 1),
    ("personalization_order.rs", 1),
    ("personalization_playback.rs", 1),
    ("personalization_selection.rs", 1),
    ("personalization_zapping.rs", 1),
    ("pip_control.rs", 1),
    ("pointer.rs", 1),
    ("rate_match.rs", 1),
    ("recordings_transport.rs", 1),
    ("sports_playback.rs", 1),
    ("stalker_cancel.rs", 1),
    ("store_latency.rs", 1),
    ("tablet_gestures.rs", 1),
    ("tablet_journey.rs", 1),
    ("touch_zap.rs", 1),
    ("tv_remote_journey.rs", 2),
    ("tv_replay.rs", 1),
    ("vod_library.rs", 2),
];

/// How many `.observe(…)` calls in `source` lock a mutex in their argument.
fn observers_locking_state(source: &str) -> usize {
    let tokens = rust_tokens(source);
    (1..tokens.len().saturating_sub(1))
        .filter(|&i| tokens[i - 1] == "." && tokens[i] == "observe" && tokens[i + 1] == "(")
        .filter(|&i| {
            let end = group_end(&tokens, i + 1);
            tokens[i + 2..end]
                .windows(3)
                .any(|w| w == [".", "lock", "("])
        })
        .count()
}

#[test]
fn observers_record_into_recorded_state() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/app");
    let mut files = Vec::new();
    sources(&root, &mut files);
    files.sort();
    let mut actual = Vec::new();
    for file in files {
        let name = file_name(&root, &file);
        if is_architecture_source(&name) {
            continue;
        }
        let count = observers_locking_state(&std::fs::read_to_string(&file).unwrap());
        if count > 0 {
            actual.push((name, count));
        }
    }
    let expected: Vec<(String, usize)> = OBSERVERS_LOCKING_STATE
        .iter()
        .map(|&(name, count)| (name.to_owned(), count))
        .collect();
    assert_eq!(
        actual, expected,
        "batch observers locking state of their own must only shrink: record into a \
         `recorded::Recorded` (read by waiting) and lower `OBSERVERS_LOCKING_STATE`"
    );
}

#[test]
fn observer_lock_detector_counts_observers_not_locks() {
    let source = r#"
        app.observe(move |_, batch| seen.lock().unwrap().push(batch.items.len()));
        app.observe(move |_, batch| {
            let mut seen = seen.lock().unwrap();
            seen.extend(batch.items.iter().cloned());
            more.lock().unwrap().clear();
        });
        app.observe(move |_, batch| recorded.record(|r| r.push(batch.items.len())));
        // app.observe(move |_, batch| seen.lock().unwrap().clear());
        let held = seen.lock().unwrap();
        journey.observe("key_to_mounted_frame_max_us", maximum);
    "#;
    assert_eq!(observers_locking_state(source), 2);
}

/// Loops in `tests/app/` that move the app clock until something holds:
/// each pass runs `run_for`/`fast_forward`, and the loop ends on a
/// condition (`while` testing a call or a negation, or a `break`/`return`
/// in its body). On a manual clock such a wait moves app time as fast as the
/// loop spins, so every app timer (toasts, the play bar's auto-hide,
/// refresh scheduling) fires mid-scenario. Wait with `wait_outside` (the
/// clock fixed) and advance a known timer explicitly instead.
///
/// Shrink-only; zero remain. Loops that move the clock a fixed number of times
/// (`for _ in 0..3 { run_for(…) }`, `while held < ms`) are not counted:
/// they pass a known amount of time rather than wait.
const CLOCK_MOVING_WAIT_LOOP_LIMIT: usize = 0;

/// The `while`/`loop`/`for` loops in `source` that wait by moving the clock
/// ([`CLOCK_MOVING_WAIT_LOOP_LIMIT`]).
fn clock_moving_wait_loops(source: &str) -> usize {
    let tokens = rust_tokens(source);
    let mut count = 0usize;
    for (i, &token) in tokens.iter().enumerate() {
        if !matches!(token, "while" | "loop" | "for") || (i > 0 && tokens[i - 1] == ".") {
            continue;
        }
        // The body: the first `{` at the loop's own depth.
        let mut open = i + 1;
        let mut depth = 0usize;
        while open < tokens.len() {
            match tokens[open] {
                "{" if depth == 0 => break,
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                ";" if depth == 0 => break,
                _ => {}
            }
            open += 1;
        }
        if tokens.get(open) != Some(&"{") {
            continue;
        }
        let head = &tokens[i + 1..open];
        let body = &tokens[open + 1..group_end(&tokens, open)];
        let moves_clock = body.windows(3).any(|window| {
            window[0] == "." && matches!(window[1], "run_for" | "fast_forward") && window[2] == "("
        });
        let conditional = match token {
            "while" => head.contains(&"(") || head.contains(&"!"),
            _ => false,
        } || body.contains(&"break")
            || body.contains(&"return");
        if moves_clock && conditional {
            count += 1;
        }
    }
    count
}

#[test]
fn clock_moving_wait_loops_only_shrink() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/app");
    let mut files = Vec::new();
    sources(&root, &mut files);
    files.sort();
    let mut found = Vec::new();
    for file in files {
        let name = file_name(&root, &file);
        if is_architecture_source(&name) || matches!(name.as_str(), "headless.rs" | "isolated.rs") {
            continue;
        }
        let count = clock_moving_wait_loops(&std::fs::read_to_string(&file).unwrap());
        if count > 0 {
            found.push(format!("tests/app/{name}: {count}"));
        }
    }
    let total: usize = found
        .iter()
        .map(|line| line.rsplit(' ').next().unwrap().parse::<usize>().unwrap())
        .sum();
    assert_eq!(
        total,
        CLOCK_MOVING_WAIT_LOOP_LIMIT,
        "tests/app has {total} loop(s) that wait by moving the app clock; expected \
         {CLOCK_MOVING_WAIT_LOOP_LIMIT} (wait with `wait_outside`, advance known timers \
         explicitly, or lower the limit):\n{}",
        found.join("\n")
    );
}

#[test]
fn clock_moving_wait_loop_detector_catches_waits_not_fixed_passes() {
    let source = "
        fn until(app: &mut Headless, done: impl Fn(&Headless) -> bool) {
            while !done(app) {
                step(app.run_for(Duration::from_millis(100)));
            }
        }
        fn token(&mut self) -> u64 {
            for _ in 0..100 {
                if let Some(token) = self.token() { return token; }
                step(self.app.run_for(Duration::from_millis(100)));
            }
            panic!();
        }
        fn hold(app: &mut Headless) {
            loop {
                step(app.fast_forward(Duration::from_secs(1)));
                if ready() { break; }
            }
        }
        fn passes(app: &mut Headless) {
            for _ in 0..3 { step(app.run_for(Duration::from_millis(50))); }
            let mut held = 0;
            while held < 500 { step(app.run_for(Duration::from_millis(50))); held += 50; }
            while !ready() { step(app.wait_outside(\"ready\", WAIT, || ready())); }
        }
    ";
    assert_eq!(clock_moving_wait_loops(source), 3);
}

fn imported_nsh_headless_names(tokens: &[&str]) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut type_names = BTreeSet::new();
    let mut crate_aliases = BTreeSet::from(["nsh_testing".to_owned()]);
    let mut i = 0usize;
    while i < tokens.len() {
        if tokens[i] != "use" {
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut end = start;
        while end < tokens.len() && tokens[end] != ";" {
            end += 1;
        }
        let mut stmt = &tokens[start..end];
        if stmt.first() == Some(&"::") {
            stmt = &stmt[1..];
        }
        if stmt.first() == Some(&"nsh_testing") {
            if stmt.get(1) == Some(&"as")
                && let Some(&alias) = stmt.get(2)
            {
                crate_aliases.insert(alias.to_owned());
            } else if stmt.get(1) == Some(&"::") {
                let mut j = 2usize;
                while j < stmt.len() {
                    if stmt[j] == "*" {
                        type_names.insert("Headless".to_owned());
                    } else if stmt[j] == "Headless" {
                        if stmt.get(j + 1) == Some(&"as")
                            && let Some(&alias) = stmt.get(j + 2)
                        {
                            type_names.insert(alias.to_owned());
                            j += 3;
                            continue;
                        }
                        type_names.insert("Headless".to_owned());
                    }
                    j += 1;
                }
            }
        }
        i = end + 1;
    }
    (type_names, crate_aliases)
}

fn direct_nsh_headless_starts(source: &str) -> usize {
    let tokens = rust_tokens(source);
    let (imported, crate_aliases) = imported_nsh_headless_names(&tokens);
    let mut count = 0usize;
    let mut i = 0usize;
    while i < tokens.len() {
        if i + 5 < tokens.len()
            && crate_aliases.contains(tokens[i])
            && tokens[i + 1] == "::"
            && tokens[i + 2] == "Headless"
            && tokens[i + 3] == "::"
            && tokens[i + 4].starts_with("start")
            && tokens[i + 5] == "("
        {
            count += 1;
            i += 6;
            continue;
        }
        if i + 3 < tokens.len()
            && (i == 0 || tokens[i - 1] != "::")
            && imported.contains(tokens[i])
            && tokens[i + 1] == "::"
            && tokens[i + 2].starts_with("start")
            && tokens[i + 3] == "("
        {
            count += 1;
            i += 4;
            continue;
        }
        i += 1;
    }
    count
}

fn direct_nsh_headless_uses(source: &str) -> usize {
    let tokens = rust_tokens(source);
    let (imported, crate_aliases) = imported_nsh_headless_names(&tokens);
    let mut count = imported.len();
    let mut i = 0usize;
    while i + 2 < tokens.len() {
        if crate_aliases.contains(tokens[i])
            && tokens[i + 1] == "::"
            && tokens[i + 2] == "Headless"
            && (i == 0 || tokens[i - 1] != "use")
        {
            count += 1;
            i += 3;
            continue;
        }
        i += 1;
    }
    count
}

const SELECTOR_PREFIXES: &[&str] = &["id:", "text:", "role:", "label:", "view:"];

fn string_literal_body(token: &str) -> Option<&str> {
    if let Some(rest) = token.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return Some(rest);
    }
    let rest = token.strip_prefix('r')?;
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    let rest = &rest[hashes..];
    let rest = rest.strip_prefix('"')?;
    let suffix_len = 1 + hashes;
    (rest.len() >= suffix_len && rest.as_bytes()[rest.len() - suffix_len] == b'"')
        .then(|| &rest[..rest.len() - suffix_len])
}

/// Tokenizes Rust source like [`rust_tokens`], preserving string literal text so
/// selector prefixes passed to `.shows(...)` can be inspected.
fn rust_tokens_with_strings(source: &str) -> Vec<&str> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut depth = 1usize;
            while i + 1 < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        let raw_start = if b == b'r' {
            Some(i + 1)
        } else if b == b'b' && bytes.get(i + 1) == Some(&b'r') {
            Some(i + 2)
        } else {
            None
        };
        if let Some(mut j) = raw_start {
            let mut hashes = 0usize;
            while bytes.get(j) == Some(&b'#') {
                hashes += 1;
                j += 1;
            }
            if bytes.get(j) == Some(&b'"') {
                j += 1;
                while j < bytes.len() {
                    if bytes[j] == b'"' {
                        let mut k = j + 1;
                        let mut matched = 0usize;
                        while matched < hashes && bytes.get(k) == Some(&b'#') {
                            matched += 1;
                            k += 1;
                        }
                        if matched == hashes {
                            j = k;
                            break;
                        }
                    }
                    j += 1;
                }
                out.push(&source[i..j]);
                i = j;
                continue;
            }
        }
        let str_start = if b == b'"' {
            Some(i + 1)
        } else if b == b'b' && bytes.get(i + 1) == Some(&b'"') {
            Some(i + 2)
        } else {
            None
        };
        if let Some(mut j) = str_start {
            while j < bytes.len() {
                if bytes[j] == b'\\' {
                    j += 2;
                } else if bytes[j] == b'"' {
                    j += 1;
                    break;
                } else {
                    j += 1;
                }
            }
            out.push(&source[i..j]);
            i = j;
            continue;
        }
        if b == b'\'' {
            if bytes.get(i + 1) == Some(&b'\\') {
                let mut j = i + 2;
                while j < bytes.len() && bytes[j] != b'\'' {
                    j += 1;
                }
                if j < bytes.len() {
                    j += 1;
                }
                out.push(&source[i..j]);
                i = j;
                continue;
            }
            if bytes.get(i + 2) == Some(&b'\'') {
                out.push(&source[i..i + 3]);
                i += 3;
                continue;
            }
        }
        let ch = source[i..].chars().next().unwrap();
        if is_word(ch) {
            let start = i;
            i += ch.len_utf8();
            while i < bytes.len() {
                let next = source[i..].chars().next().unwrap();
                if is_word(next) {
                    i += next.len_utf8();
                } else {
                    break;
                }
            }
            out.push(&source[start..i]);
            continue;
        }
        if b == b':' && bytes.get(i + 1) == Some(&b':') {
            out.push("::");
            i += 2;
            continue;
        }
        out.push(&source[i..i + ch.len_utf8()]);
        i += ch.len_utf8();
    }
    out
}

fn selector_arg_literal<'a>(tokens: &[&'a str], open_paren: usize) -> Option<&'a str> {
    let args = call_arguments(tokens, open_paren);
    let &(start, end) = args.first()?;
    let mut arg = &tokens[start..end];
    if arg.first() == Some(&"&") {
        arg = &arg[1..];
    }
    let lit = if let Some(first) = arg.first().copied().and_then(string_literal_body) {
        first
    } else if arg.len() >= 4 && arg[0] == "format" && arg[1] == "!" && arg[2] == "(" {
        let fmt_args = call_arguments(arg, 2);
        let &(f_start, f_end) = fmt_args.first()?;
        arg[f_start..f_end]
            .first()
            .copied()
            .and_then(string_literal_body)?
    } else {
        return None;
    };
    SELECTOR_PREFIXES
        .iter()
        .any(|prefix| lit.starts_with(prefix))
        .then_some(lit)
}

fn shows_with_selector_calls(source: &str) -> Vec<String> {
    let tokens = rust_tokens_with_strings(source);
    let defines_local_shows = (0..tokens.len().saturating_sub(4)).any(|i| {
        tokens[i] == "fn"
            && tokens[i + 1] == "shows"
            && tokens[i + 2] == "("
            && (tokens[i + 3] == "self"
                || (tokens[i + 3] == "&"
                    && (tokens[i + 4] == "self"
                        || (tokens[i + 4] == "mut" && tokens.get(i + 5) == Some(&"self")))))
    });
    let uses_support_t = tokens
        .windows(2)
        .any(|window| window[0] == "T" && window[1] == "::")
        || tokens
            .windows(2)
            .any(|window| window[0] == ":" && window[1] == "T")
        || tokens
            .windows(3)
            .any(|window| window[0] == "&" && window[1] == "mut" && window[2] == "T")
        || tokens
            .windows(2)
            .any(|window| window[0] == "&" && window[1] == "T");
    let mut hits = Vec::new();
    for i in 1..tokens.len().saturating_sub(2) {
        if tokens[i] != "." || tokens[i + 1] != "shows" || tokens[i + 2] != "(" {
            continue;
        }
        let Some(lit) = selector_arg_literal(&tokens, i + 2) else {
            continue;
        };
        let receiver = tokens[i - 1];
        let is_screen_or_app =
            (i >= 3 && tokens[i - 3] == "screen" && tokens[i - 2] == "(" && receiver == ")")
                || receiver.contains("screen")
                || receiver == "app";
        let is_support_t = uses_support_t && receiver == "t";
        let is_local_helper = defines_local_shows && matches!(receiver, "s" | "r" | "self");
        if is_screen_or_app || (!is_local_helper && !is_support_t) {
            hits.push(lit.to_owned());
        }
    }
    hits
}

/// Every app scenario and unit test must use `iptv_test_headless::Headless`
/// (never start or reference `nsh_testing::Headless` directly) so
/// `IPTV_TEST_WAIT_SCALE`, late-pick handling, target-waiting presses, `shows`
/// selector guards, panic capture, and wait diagnostics are never bypassed.
#[test]
fn app_tests_start_headless_through_wrapper() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/app");
    let mut files = Vec::new();
    sources(&root, &mut files);
    files.sort();
    for file in files {
        let name = file_name(&root, &file);
        if is_architecture_source(&name) {
            continue;
        }
        let source = std::fs::read_to_string(&file).unwrap();
        let starts = direct_nsh_headless_starts(&source);
        assert_eq!(
            starts, 0,
            "tests/app/{name} starts `nsh_testing::Headless` directly ({starts} call(s)); use `crate::Headless` (`iptv_test_headless::Headless`)"
        );
        let uses = direct_nsh_headless_uses(&source);
        assert_eq!(
            uses, 0,
            "tests/app/{name} references `nsh_testing::Headless` directly ({uses} reference(s)); use `crate::Headless` (`iptv_test_headless::Headless`)"
        );
    }

    let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut src_files = Vec::new();
    sources(&src_root, &mut src_files);
    src_files.sort();
    for file in src_files {
        let name = file_name(&src_root, &file);
        let source = std::fs::read_to_string(&file).unwrap();
        let starts = direct_nsh_headless_starts(&source);
        assert_eq!(
            starts, 0,
            "src/{name} starts `nsh_testing::Headless` directly ({starts} call(s)); use `crate::test_support::headless::Headless` (`iptv_test_headless::Headless`)"
        );
        let uses = direct_nsh_headless_uses(&source);
        assert_eq!(
            uses, 0,
            "src/{name} references `nsh_testing::Headless` directly ({uses} reference(s)); use `crate::test_support::headless::Headless` (`iptv_test_headless::Headless`)"
        );
    }
}

/// `shows(...)` compares exact plain text; passing a selector prefix (`id:`,
/// `text:`, `role:`, `label:`, `view:`) always returns `false`. The wrapper
/// catches `app.shows(...)` at runtime, and this scan rejects direct
/// `screen().shows(...)` / `screen.shows(...)` calls in source.
#[test]
fn shows_never_takes_selector() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/app");
    let mut files = Vec::new();
    sources(&root, &mut files);
    files.sort();
    let mut violations = Vec::new();
    for file in files {
        let name = file_name(&root, &file);
        if name == "headless.rs" || is_architecture_source(&name) {
            continue;
        }
        let source = std::fs::read_to_string(&file).unwrap();
        for lit in shows_with_selector_calls(&source) {
            violations.push(format!("tests/app/{name}: .shows({lit:?})"));
        }
    }
    assert!(
        violations.is_empty(),
        "`shows` compares plain text; use `screen().matches(...)` for selectors:\n{}",
        violations.join("\n")
    );
}

#[test]
fn shows_selector_detector_catches_screen_and_raw_headless_forms() {
    let source = r#"
        // screen.shows("id:commented");
        assert!(!app.screen().shows("id:menu-panel"));
        assert!(!screen.shows("text:Channel 1"));
        assert!(!app.shows(&format!("role:button[{x}]")));
        assert!(screen.shows("Plain exact text"));
    "#;
    assert_eq!(
        shows_with_selector_calls(source),
        vec!["id:menu-panel", "text:Channel 1", "role:button[{x}]"]
    );

    let with_local_helper = r#"
        impl Rig {
            fn shows(&self, selector: &str) -> bool {
                self.app.screen().matches(selector).unwrap()
            }
        }
        fn case(r: &Rig, screen: &Screen) {
            assert!(r.shows("id:allowed-by-local-helper"));
            assert!(!screen.shows("id:still-caught"));
            assert!(!r.app.screen().shows("label:also-caught"));
        }
    "#;
    assert_eq!(
        shows_with_selector_calls(with_local_helper),
        vec!["id:still-caught", "label:also-caught"]
    );

    let raw_headless = r#"
        use nsh_testing::Headless;
        fn helper(app: &nsh_testing::Headless) {
            let _ = app.shows("id:bypassed");
        }
    "#;
    assert!(direct_nsh_headless_uses(raw_headless) >= 2);
}

#[test]
fn stability_ratchet_detectors_handle_comments_and_paths() {
    let source = r#"
        // nsh_testing::Headless::start(cfg);
        use nsh_testing::Headless;
        use nsh_testing::{Headless as RawHeadless};
        nsh_testing::Headless::start(cfg);
        nsh_testing::Headless::start_with_link(cfg, "url");
        Headless::start(cfg);
        RawHeadless::start_with_text_engine(cfg, f);
        crate::headless::Headless::start(cfg);
    "#;
    assert_eq!(direct_nsh_headless_starts(source), 4);

    let nav_source = r#"
        let url = "https://example.test/Instant::now()";
        let _ = Instant::now();
    "#;
    assert_eq!(standard_clock_reads(nav_source), vec!["Instant"]);
}

/// Reads of the app clock's wall time (`.unix_ms()`) in `source`.
fn wall_clock_reads(source: &str) -> usize {
    let tokens = rust_tokens_with_strings(source);
    tokens
        .windows(3)
        .filter(|w| w[0] == "." && w[1] == "unix_ms" && w[2] == "(")
        .count()
}

/// A test that works out a jump in app time from `clock().unix_ms()` by hand
/// (`left_ms as u64`) truncates a fractional millisecond and lands short, and
/// a timer set for the moment can still come due a fraction after it
/// (`sports_final_cutoffs` failed on Windows that way). Reach a wall-clock
/// moment with `Headless::fast_forward_to`, or `Headless::run_until_past`
/// when an app timer set for it must run. Only the kit's own contract tests
/// read the clock's wall time.
#[test]
fn tests_reach_a_wall_clock_moment_through_the_kit() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/app");
    let mut files = Vec::new();
    sources(&root, &mut files);
    files.sort();
    let mut violations = Vec::new();
    for file in files {
        let name = file_name(&root, &file);
        if name == "headless_contract.rs" || is_architecture_source(&name) {
            continue;
        }
        let source = std::fs::read_to_string(&file).unwrap();
        let reads = wall_clock_reads(&source);
        if reads > 0 {
            violations.push(format!("tests/app/{name}: {reads} read(s) of `.unix_ms()`"));
        }
    }
    assert!(
        violations.is_empty(),
        "do not do app-time arithmetic from `clock().unix_ms()` by hand; use \
         `Headless::fast_forward_to` or `Headless::run_until_past`:\n{}",
        violations.join("\n")
    );
}

#[test]
fn wall_clock_read_detector_counts_calls_not_words() {
    let source = r#"
        // let ms = app.clock().unix_ms();
        let left = cutoff as f64 * 1000.0 - app.clock().unix_ms();
        let text = "app.clock().unix_ms()";
        let now = clock . unix_ms ();
        let field = state.unix_ms;
        fn unix_ms() {}
    "#;
    assert_eq!(wall_clock_reads(source), 2);
}
