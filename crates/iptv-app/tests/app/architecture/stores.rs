use super::*;

/// Maximum public functions on a converted store before it requires a
/// shrink-only exact-match exception in `CONVERTED_STORE_PUBLIC_FN_EXCEPTIONS`.
const STORE_PUBLIC_FN_BUDGET: usize = 35;

fn visible_signal_fields(source: &str) -> Vec<String> {
    const REACTIVE: &[&str] = &["Signal", "ReadSignal", "Memo", "Stored", "RequestUi"];
    let tokens = rust_tokens(source);
    let mut violations = Vec::new();
    let mut i = 0usize;
    while i < tokens.len() {
        if tokens[i] != "pub" {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        if tokens.get(j) == Some(&"(") {
            let mut vis = 1usize;
            j += 1;
            while j < tokens.len() && vis > 0 {
                match tokens[j] {
                    "(" => vis += 1,
                    ")" => vis -= 1,
                    _ => {}
                }
                j += 1;
            }
        }
        match tokens.get(j).copied() {
            // Public/crate-visible getter returning a writable reactive handle directly.
            Some("fn") => {
                let mut k = j + 1;
                while k < tokens.len() && !matches!(tokens[k], "{" | ";") {
                    if tokens[k] == "-" && tokens.get(k + 1) == Some(&">") {
                        k += 2;
                        while k < tokens.len() && !matches!(tokens[k], "{" | ";" | "where") {
                            if REACTIVE.contains(&tokens[k]) && tokens.get(k + 1) == Some(&"<") {
                                violations.push(format!("pub fn -> {}<...>", tokens[k]));
                                break;
                            }
                            k += 1;
                        }
                        break;
                    }
                    k += 1;
                }
            }
            Some("struct" | "enum" | "trait" | "type" | "const" | "static" | "mod" | "use") => {}
            // Tuple struct field: `pub(crate) Signal<...>`
            Some(kind) if REACTIVE.contains(&kind) && tokens.get(j + 1) == Some(&"<") => {
                violations.push(format!("pub {kind}<...>"));
            }
            // Named struct field (single-line or multi-line): `pub(crate) name: Signal<...>`
            Some(field) if tokens.get(j + 1) == Some(&":") => {
                let mut k = j + 2;
                let mut depth = 0usize;
                while k < tokens.len() {
                    if REACTIVE.contains(&tokens[k]) && tokens.get(k + 1) == Some(&"<") {
                        violations.push(format!("pub {field}: {}<...>", tokens[k]));
                        break;
                    }
                    match tokens[k] {
                        "<" | "(" | "{" | "[" => depth += 1,
                        ">" if tokens.get(k.saturating_sub(1)) != Some(&"-") => {
                            depth = depth.saturating_sub(1);
                        }
                        ")" | "}" | "]" => depth = depth.saturating_sub(1),
                        "," | ";" if depth == 0 => break,
                        _ => {}
                    }
                    k += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    violations
}

fn generic_mutators(source: &str, check_page_updates: bool) -> Vec<String> {
    let tokens = rust_tokens(source);
    let mut violations = Vec::new();
    let mut i = 0usize;
    while i < tokens.len() {
        // Check public / pub(...) function signatures for Fn/FnMut/FnOnce taking &mut.
        if tokens[i] == "pub" {
            let mut j = i + 1;
            if tokens.get(j) == Some(&"(") {
                let mut vis = 1usize;
                j += 1;
                while j < tokens.len() && vis > 0 {
                    match tokens[j] {
                        "(" => vis += 1,
                        ")" => vis -= 1,
                        _ => {}
                    }
                    j += 1;
                }
            }
            if tokens.get(j) == Some(&"fn") {
                let mut k = j + 1;
                while k < tokens.len() && !matches!(tokens[k], "{" | ";") {
                    if matches!(tokens[k], "Fn" | "FnMut" | "FnOnce")
                        && tokens.get(k + 1) == Some(&"(")
                    {
                        let mut p = k + 2;
                        let mut paren = 1usize;
                        while p < tokens.len() && paren > 0 {
                            match tokens[p] {
                                "(" => paren += 1,
                                ")" => paren -= 1,
                                "&" => {
                                    let next = tokens.get(p + 1).copied();
                                    let after_lt = if next == Some("'") {
                                        tokens.get(p + 3).copied()
                                    } else {
                                        next
                                    };
                                    if after_lt == Some("mut") {
                                        violations.push(format!("{}(&mut ...)", tokens[k]));
                                        break;
                                    }
                                }
                                _ => {}
                            }
                            p += 1;
                        }
                    }
                    k += 1;
                }
            }
        }
        if tokens[i] == "RequestUi"
            && tokens.get(i + 1) == Some(&"::")
            && tokens.get(i + 2) == Some(&"update")
        {
            violations.push("RequestUi::update".to_owned());
        }
        if check_page_updates
            && tokens[i] == "."
            && tokens.get(i + 1) == Some(&"update")
            && tokens.get(i + 2) == Some(&"(")
            && tokens.get(i + 3) == Some(&"|")
        {
            violations.push(".update(|...|)".to_owned());
        }
        i += 1;
    }
    violations
}

fn sibling_feature_imports(
    root: &Path,
    store_name: &str,
    own_files: &BTreeSet<String>,
    file: &str,
    source: &str,
) -> Vec<String> {
    let mut violations = Vec::new();
    for path in resolved_paths(source, file) {
        let Some(first) = path.first().map(String::as_str) else {
            continue;
        };
        let (tree, target_module) = if FEATURE_TREES.contains(&first) || first == "stores" {
            let Some(second) = path.get(1).map(String::as_str) else {
                violations.push(path.join("::"));
                continue;
            };
            (first, second)
        } else if let Some(tree) = FEATURE_TREES
            .into_iter()
            .find(|tree| is_module_in(root, tree, first))
        {
            (tree, first)
        } else {
            continue;
        };
        if matches!(target_module, "*" | "self") {
            violations.push(path.join("::"));
            continue;
        }
        let exact_file = format!("{tree}/{target_module}.rs");
        let dir_prefix = format!("{tree}/{target_module}/");
        let is_self = (tree == "stores"
            && (target_module == store_name
                || target_module == "ports"
                || target_module == "surfaces"))
            || own_files
                .iter()
                .any(|own| own == &exact_file || own.starts_with(&dir_prefix));
        if !is_self {
            violations.push(path.join("::"));
        }
    }
    violations
}

fn names_window_set(source: &str) -> bool {
    rust_tokens(source).iter().any(|token| {
        matches!(
            *token,
            "WindowSet" | "WindowLookup" | "MainStores" | "SecondaryStores"
        )
    })
}

fn store_and_root_edges(source: &str, raw_source: &str, file: &str) -> BTreeSet<(String, String)> {
    let caller_stem = file
        .strip_suffix("/mod.rs")
        .or_else(|| file.strip_suffix(".rs"))
        .unwrap_or(file);
    let mut edges = BTreeSet::new();
    for path in resolved_paths(source, file) {
        let Some(area) = path.first().map(String::as_str) else {
            continue;
        };
        if !matches!(area, "stores" | "root") {
            continue;
        }
        let module = path.get(1).map(String::as_str).unwrap_or("");
        let op = path.get(2).map(String::as_str).unwrap_or("");
        // Exclude intra-module self-references inside the same store/root module.
        let own_prefix = format!("{area}/{module}");
        if !module.is_empty()
            && (caller_stem == own_prefix || caller_stem.starts_with(&format!("{own_prefix}/")))
        {
            continue;
        }
        assert!(
            path.len() >= 3 && !matches!(module, "*" | "self") && !matches!(op, "*" | "self"),
            "{file} imports `{}` at module/glob granularity; import individual operations so STORE_ROOT_OPERATION_EDGES tracks every edge",
            path.join("::")
        );
        edges.insert((file.to_owned(), format!("{area}::{module}::{op}")));
    }
    // Keep per-store edges when a caller uses a typed window projection.
    let tokens = rust_tokens(raw_source);
    for call in tokens.windows(7) {
        if let ["WindowSet", "::", "lookup", ")", ".", field, "("] = call
            && *field != "main"
        {
            edges.insert((
                file.to_owned(),
                format!("stores::window::WindowSet.{field}"),
            ));
        }
    }
    for call in tokens.windows(13) {
        let [
            "WindowSet",
            "::",
            "lookup",
            ")",
            ".",
            "main" | "both",
            "(",
            "|",
            binding,
            "|",
            value,
            ".",
            field,
        ] = call
        else {
            continue;
        };
        if binding != value {
            continue;
        }
        edges.insert((
            file.to_owned(),
            format!("stores::window::WindowSet.{field}"),
        ));
    }
    edges
}

fn external_signal_writes(source: &str) -> usize {
    const HANDLES: &[&str] = &[
        "app", "guide", "playback", "screens", "chrome", "cast", "player", "media", "library",
    ];
    let tokens = rust_tokens(source);
    let mut count = 0usize;
    for (i, &tok) in tokens.iter().enumerate() {
        if !matches!(tok, "set" | "update" | "try_set")
            || tokens.get(i + 1) != Some(&"(")
            || tokens.get(i.saturating_sub(1)) != Some(&".")
        {
            continue;
        }
        let mut cursor = i.saturating_sub(2);
        let mut segments = Vec::new();
        while let Some(&seg) = tokens.get(cursor) {
            if seg.chars().next().is_some_and(is_word) {
                segments.push(seg);
                if cursor >= 2 && tokens[cursor - 1] == "." {
                    cursor -= 2;
                    continue;
                }
            }
            break;
        }
        if segments.len() >= 2
            && segments.last() != Some(&"self")
            && segments[1..].iter().any(|seg| HANDLES.contains(seg))
        {
            count += 1;
        }
    }
    count
}

#[test]
fn converted_stores_stay_at_zero() {
    let (root, files) = app_sources();
    let reviewed = include_str!("../architecture-data/converted-stores.tsv");
    let stores = store_file_sets(&root, &files, reviewed);
    let mut exceptions = BTreeMap::new();
    for (name, files) in &stores {
        let store_files = &files.store;
        let own_files: BTreeSet<String> = store_files.union(&files.pages).cloned().collect();
        let mut public_fns = 0usize;
        for file in store_files {
            let raw = shipped(&std::fs::read_to_string(root.join(file)).unwrap());
            let source = shipped(&code(&root.join(file)));
            assert!(
                !names_window_set(&raw),
                "converted store `{}` ({file}) names `WindowSet`",
                name
            );
            assert!(
                !resolved_paths(&source, file)
                    .iter()
                    .any(|p| p.first().map(String::as_str) == Some("root") && p.len() >= 3),
                "converted store `{}` ({file}) reaches root; inject a hook at composition",
                name
            );
            public_fns += store_public_functions(&raw);
            assert_eq!(
                ui_parameter_functions(&source),
                0,
                "converted store `{}` ({file}) still takes whole `Ui`",
                name
            );
            assert!(
                !resolved_paths(&source, file)
                    .iter()
                    .any(|p| p == &["Ui"] || p == &["ui", "Ui"]),
                "converted store `{}` ({file}) names whole `Ui`",
                name
            );
            assert!(
                visible_signal_fields(&source).is_empty(),
                "converted store `{}` ({file}) exposes signal fields: {:?}",
                name,
                visible_signal_fields(&source)
            );
            assert!(
                generic_mutators(&source, false).is_empty(),
                "converted store `{}` ({file}) exposes generic mutators: {:?}",
                name,
                generic_mutators(&source, false)
            );
            assert!(
                store_ambient_service_calls(&source, file).is_empty()
                    && !resolved_paths(&source, file)
                        .iter()
                        .any(|p| p.first().map(String::as_str) == Some("wiring")
                            && p.get(1).map(String::as_str) == Some("tasks")),
                "converted store `{}` ({file}) calls ambient services: {:?}",
                name,
                store_ambient_service_calls(&source, file)
            );
        }
        if public_fns > STORE_PUBLIC_FN_BUDGET {
            exceptions.insert(name.as_str(), public_fns);
        }
        if is_blessing() {
            // The batch update below still refuses increases or new exceptions.
        } else if let Some(&(_, limit)) = CONVERTED_STORE_PUBLIC_FN_EXCEPTIONS
            .iter()
            .find(|(entry, _)| *entry == name)
        {
            assert!(
                limit > STORE_PUBLIC_FN_BUDGET,
                "converted store `{}` exception ({limit}) is at or below budget ({STORE_PUBLIC_FN_BUDGET}); remove it from CONVERTED_STORE_PUBLIC_FN_EXCEPTIONS",
                name
            );
            assert_eq!(
                public_fns, limit,
                "converted store `{}` public function count changed (actual={public_fns}, limit={limit}); lower CONVERTED_STORE_PUBLIC_FN_EXCEPTIONS or remove it once <= {STORE_PUBLIC_FN_BUDGET}",
                name
            );
        } else {
            assert!(
                public_fns <= STORE_PUBLIC_FN_BUDGET,
                "converted store `{}` has {public_fns} public functions (budget={STORE_PUBLIC_FN_BUDGET}); replace single-value getters with view structs",
                name
            );
        }
        for file in &files.pages {
            let raw = shipped(&std::fs::read_to_string(root.join(file)).unwrap());
            let source = shipped(&code(&root.join(file)));
            assert!(
                !names_window_set(&raw),
                "converted store `{}` page ({file}) names `WindowSet`",
                name
            );
            assert_eq!(
                ui_parameter_functions(&source),
                0,
                "converted store `{}` page ({file}) still takes whole `Ui`",
                name
            );
            assert!(
                !resolved_paths(&source, file)
                    .iter()
                    .any(|p| p == &["Ui"] || p == &["ui", "Ui"]),
                "converted store `{}` page ({file}) names whole `Ui`",
                name
            );
            assert!(
                generic_mutators(&source, true).is_empty(),
                "converted store `{}` page ({file}) uses generic mutators: {:?}",
                name,
                generic_mutators(&source, true)
            );
            assert!(
                page_runtime_or_settings_refs(&source, file).is_empty(),
                "converted store `{}` page ({file}) references runtime or settings: {:?}",
                name,
                page_runtime_or_settings_refs(&source, file)
            );
        }
        for file in &files.ports {
            let source = shipped(&code(&root.join(file)));
            assert_eq!(
                ui_parameter_functions(&source),
                0,
                "converted store `{}` port ({file}) still takes whole `Ui`",
                name
            );
            assert!(
                !resolved_paths(&source, file).iter().any(|p| p == &["Ui"]
                    || p == &["ui", "Ui"]
                    || p == &["ui", "*"]
                    || p == &["*"]),
                "converted store `{}` port ({file}) names whole `Ui`",
                name
            );
            assert!(
                visible_signal_fields(&source).is_empty(),
                "converted store `{}` port ({file}) exposes signal fields: {:?}",
                name,
                visible_signal_fields(&source)
            );
            assert!(
                generic_mutators(&source, false).is_empty(),
                "converted store `{}` port ({file}) exposes generic mutators: {:?}",
                name,
                generic_mutators(&source, false)
            );
            assert!(
                store_ambient_service_calls(&source, file).is_empty()
                    && !resolved_paths(&source, file)
                        .iter()
                        .any(|p| p.first().map(String::as_str) == Some("wiring")
                            && p.get(1).map(String::as_str) == Some("tasks")),
                "converted store `{}` port ({file}) calls ambient services: {:?}",
                name,
                store_ambient_service_calls(&source, file)
            );
            assert!(
                sibling_feature_imports(&root, name, store_files, file, &source).is_empty(),
                "converted store `{}` port ({file}) imports feature pages or sibling stores: {:?}",
                name,
                sibling_feature_imports(&root, name, store_files, file, &source)
            );
        }
        for file in &own_files {
            let source = shipped(&code(&root.join(file)));
            let siblings = sibling_feature_imports(&root, name, &own_files, file, &source);
            assert!(
                siblings.is_empty(),
                "converted store `{}` ({file}) imports sibling features: {siblings:?}",
                name,
            );
        }
    }
    let expected = CONVERTED_STORE_PUBLIC_FN_EXCEPTIONS
        .iter()
        .copied()
        .collect();
    if bless_counts(
        "converted-store-public-fn-exceptions",
        &expected,
        &exceptions,
        true,
    ) {
        return;
    }
    for &(name, _) in CONVERTED_STORE_PUBLIC_FN_EXCEPTIONS.iter() {
        assert!(
            stores.contains_key(name),
            "unknown store `{name}` in CONVERTED_STORE_PUBLIC_FN_EXCEPTIONS"
        );
    }
}

#[test]
fn root_rs_only_declares_submodules() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/root.rs");
    let raw = shipped(&std::fs::read_to_string(&file).unwrap());
    let source = shipped(&code(&file));
    assert_eq!(
        (
            store_public_functions(&raw),
            ui_parameter_functions(&source),
            root_forwarder_functions(&raw),
        ),
        (0, 0, 0),
        "root.rs should only declare submodules; put coordinator functions in src/root/<feature>.rs"
    );
}

#[test]
fn window_set_stays_in_shell_and_root() {
    let (root, files) = app_sources();
    let mut found = BTreeSet::new();
    for file in files {
        let name = file_name(&root, &file);
        if name.ends_with("/tests.rs")
            || name == "shell.rs"
            || name.starts_with("shell/")
            || name == "root.rs"
            || name.starts_with("root/")
            || name == "stores/window.rs"
            || name == "playback/player_windows.rs"
        {
            continue;
        }
        let raw = shipped(&std::fs::read_to_string(&file).unwrap());
        if names_window_set(&raw) {
            found.insert(name);
        }
    }
    let expected: BTreeSet<String> = WINDOW_STORES_OUTSIDE_SHELL_AND_ROOT
        .iter()
        .map(|file| (*file).to_owned())
        .collect();
    if bless_rows(
        "window-stores-outside-shell-and-root",
        &expected,
        &found,
        String::clone,
    ) {
        return;
    }
    assert_eq!(
        found, expected,
        "files outside the window wiring naming WindowSet changed; route cross-feature calls through root::*"
    );
}

#[test]
fn store_and_root_operation_edges_match_checked_in_list() {
    let (root, files) = app_sources();
    let mut found = BTreeSet::new();
    for file in files {
        let name = file_name(&root, &file);
        if name.ends_with("/tests.rs") {
            continue;
        }
        let raw = shipped(&std::fs::read_to_string(&file).unwrap());
        let source = shipped(&code(&file));
        found.extend(store_and_root_edges(&source, &raw, &name));
    }
    let expected: BTreeSet<_> = STORE_ROOT_OPERATION_EDGES
        .iter()
        .map(|(caller, op)| ((*caller).to_owned(), (*op).to_owned()))
        .collect();
    if bless_inventory(
        "store-root-operation-edges",
        &expected,
        &found,
        |(caller, operation)| format!("{caller}\t{operation}"),
    ) {
        return;
    }
    assert_eq!(
        found, expected,
        "store/root operation edges changed; run IPTV_ARCHITECTURE_BLESS=1 with architecture:: and review the diff"
    );
}

#[test]
fn no_external_signal_writes() {
    let (root, files) = app_sources();
    let found: Vec<_> = files
        .iter()
        .map(|file| file_name(&root, file))
        .zip(&files)
        .filter(|(name, _)| !name.ends_with("/tests.rs"))
        .filter(|(_, file)| external_signal_writes(&shipped(&code(file))) > 0)
        .map(|(name, _)| name)
        .collect();
    assert!(
        found.is_empty(),
        "{found:?} write a signal through a UI handle; call the owning store instead"
    );
}

#[test]
fn converted_store_detectors_catch_each_escape_hatch() {
    let (root, _) = app_sources();
    // struct_fields handles restricted visibility, multi-line types, and `->`.
    let fields = struct_fields(
        "pub(crate) struct S {\n\
            pub(in crate::ui) extra: bool,\n\
            pub multiline:\n\
                Signal<foo::Bar<fn() -> ()>>,\n\
            private: u32,\n\
        }\n",
        "pub(crate) struct S {",
    );
    assert_eq!(
        fields,
        BTreeSet::from([
            "extra".to_owned(),
            "multiline".to_owned(),
            "private".to_owned()
        ])
    );
    assert!(struct_fields("pub(crate) struct Empty {}", "pub(crate) struct Empty {").is_empty());
    // store_public_functions counts each variant of a local command-enum parameter.
    let cmd_store = "pub(crate) enum DemoCmd { Alpha, Beta(u32), Gamma { x: bool } }\n\
                     impl DemoStore {\n\
                         pub(crate) fn apply(&self, cmd: DemoCmd) {}\n\
                         pub(crate) fn open(&self) -> bool { false }\n\
                     }";
    assert_eq!(store_public_functions(cmd_store), 4);
    // owner_parameter_functions handles multi-line signatures, refs, and qualified paths.
    let owner_sample = "fn a(owner: Owner) {}\n\
                        fn b(\n    ui: &nsh_core::prelude::Owner,\n) {}\n\
                        fn c(f: fn(Owner)) {}\n\
                        fn d(x: usize) {}";
    assert_eq!(owner_parameter_functions(owner_sample), 2);
    // root_call_sites counts root::...(...) calls including multi-line and turbofish calls.
    let root_calls = "crate::root::chrome::mode(ui);\n\
                      root::shared::with_favorites::<bool>(\n    ui,\n    |_| true,\n);\n\
                      let _ = crate::root::chrome::ChromeCommand::ApplyLastPress;";
    assert_eq!(root_call_sites(root_calls), 2);
    // root_forwarder_functions counts store-lookup forwarders but not multi-store workflows.
    let root_sample = "pub(crate) fn fwd(owner: Owner) { if let Some(s) = store(owner) { s.open(); } }\n\
                       pub(crate) fn workflow(ui: Ui) { if let Some(s) = store(ui.owner) { crate::root::other::go(ui); s.open(); } }";
    assert_eq!(root_forwarder_functions(root_sample), 1);
    // visible_signal_fields catches multi-line fields, Memo, tuple structs, and getters.
    assert_eq!(
        visible_signal_fields(
            "pub(crate) open:\n    Signal<bool>,\n\
             pub(crate) count: Memo<usize>,\n\
             pub struct Wrap(pub(crate) Stored<u64>);\n\
             pub(crate) fn raw(&self) -> Signal<bool> { todo!() }\n\
             private: Signal<bool>,"
        )
        .len(),
        4
    );
    // generic_mutators catches Fn/FnMut/FnOnce with lifetimes, allows private helpers,
    // and catches page `.update(|...|)` and `RequestUi::update`.
    assert_eq!(
        generic_mutators(
            "fn private_helper(f: impl FnOnce(&mut State)) {}\n\
             pub(crate) fn edit<'a>(f: impl Fn(&'a mut State)) { RequestUi::update(x, f); }",
            false
        ),
        vec!["Fn(&mut ...)", "RequestUi::update"]
    );
    assert_eq!(
        generic_mutators("req.update(|s| s.open = true);", true),
        vec![".update(|...|)"]
    );
    // ambient_service_calls and page_runtime_or_settings_refs catch relative paths,
    // settings_wiring, iptv_settings, and ignore string literals.
    assert!(
        !ambient_service_calls("use super::wiring::settings_wiring::read;", "stores/vod.rs")
            .is_empty()
    );
    assert!(!ambient_service_calls("let _ = settings::flag(key);", "stores/vod.rs").is_empty());
    // The schedule-reading clock is an ambient service too: a converted store or port
    // must receive the time, not read it.
    assert!(
        !store_ambient_service_calls(
            "use crate::wiring::schedule_clock::now_minute;",
            "stores/vod.rs"
        )
        .is_empty()
    );
    assert!(
        !store_ambient_service_calls(
            "let now = crate::wiring::schedule_clock::now_minute();",
            "shell/ports/vod.rs"
        )
        .is_empty()
    );
    // Pages may still read the clock.
    assert!(
        ambient_service_calls(
            "use crate::wiring::schedule_clock::clock;",
            "playback/multiview_picker.rs"
        )
        .is_empty()
    );
    assert!(
        page_runtime_or_settings_refs("let label = \"Runtime Settings\";", "screens/p.rs")
            .is_empty()
    );
    assert!(
        !page_runtime_or_settings_refs("use iptv_settings::Settings;", "screens/p.rs").is_empty()
    );
    assert!(
        page_runtime_or_settings_refs("let _ = RailItem::Settings;", "guide/rail.rs").is_empty()
    );
    // sibling_feature_imports catches `super::` siblings, prefix collisions, and bare trees.
    let own = BTreeSet::from(["stores/vod_details.rs".to_owned()]);
    assert!(
        !sibling_feature_imports(
            &root,
            "vod_details",
            &own,
            "stores/vod_details.rs",
            "use super::vod::open;"
        )
        .is_empty()
    );
    assert!(
        !sibling_feature_imports(
            &root,
            "vod_details",
            &own,
            "stores/vod_details.rs",
            "use crate::stores::vod::open;"
        )
        .is_empty()
    );
    assert!(
        !sibling_feature_imports(
            &root,
            "vod_details",
            &own,
            "stores/vod_details.rs",
            "use crate::screens;"
        )
        .is_empty()
    );
    assert!(
        sibling_feature_imports(
            &root,
            "vod_details",
            &own,
            "stores/vod_details.rs",
            "use crate::stores::vod_details::helper;"
        )
        .is_empty()
    );
    // store_and_root_edges tracks operations through turbofish, records
    // Typed window projections are counted after a URL string literal, and self-edges are excluded.
    assert_eq!(
        store_and_root_edges(
            "use crate::root::playback::tune; crate::stores::vod::load::<u32>();",
            "const URL: &str = \"https://example.test/\"; \
             let _ = owner.run(crate::stores::window::WindowSet::lookup).parental();",
            "screens/vod_view.rs"
        ),
        BTreeSet::from([
            (
                "screens/vod_view.rs".to_owned(),
                "root::playback::tune".to_owned()
            ),
            (
                "screens/vod_view.rs".to_owned(),
                "stores::vod::load".to_owned()
            ),
            (
                "screens/vod_view.rs".to_owned(),
                "stores::window::WindowSet.parental".to_owned()
            ),
        ])
    );
    assert!(
        store_and_root_edges(
            "use super::State;",
            "use super::State;",
            "stores/vod/sub.rs"
        )
        .is_empty()
    );
    // Check (7): names_window_set catches WindowSet references and ignores comments/strings.
    assert!(!names_window_set(
        "// WindowSet::of(owner)\nlet label = \"WindowSet\";"
    ));
    assert!(names_window_set("use crate::stores::window::WindowSet;"));
    assert!(names_window_set(
        "let s = owner.run(WindowSet::lookup).parental();"
    ));
    assert!(names_window_set("fn take(s: WindowSet) {}"));
    // Check (8): store_public_functions counts pub / pub(...) functions with qualifiers
    // and ignores private functions, fn-pointer fields, comments, and strings.
    assert_eq!(
        store_public_functions(
            "pub(crate) struct S { pub(crate) cb: fn() -> bool }\n\
             // pub fn commented() {}\n\
             const DOC: &str = \"pub(crate) fn in_string() {}\";\n\
             impl S {\n\
                 pub fn one(&self) {}\n\
                 pub(crate) fn two(&self) {}\n\
                 pub(in crate::stores) async fn three(&self) {}\n\
                 pub(crate) const unsafe fn four() {}\n\
                 fn private(&self) {}\n\
             }"
        ),
        4
    );
    // is_drawing_file does not misclassify `settings::text(...)`.
    assert!(!is_drawing_file("let v = settings::text(key);"));
    assert!(is_drawing_file("let el = text(\"hello\");"));
    assert_eq!(
        external_signal_writes(
            "ui.screens.vod.update(|s| {}); self.open.set(true); screens.menu.set(None);"
        ),
        2
    );
    assert_eq!(top_level_tree("library_ui/custom_groups.rs"), "library_ui");
    assert_eq!(top_level_tree("root.rs"), "root");
    assert_eq!(top_level_tree("ui.rs"), "crate");
}

#[test]
fn recordings_cannot_reconstruct_a_guide_selection() {
    let (root, _) = app_sources();
    for file in [
        "root/recordings.rs",
        "stores/recordings.rs",
        "shell/ports/recordings.rs",
    ] {
        let source = shipped(&code(&root.join(file)));
        let tokens = rust_tokens(&source);
        for forbidden in ["focused_channel", "focus_untracked", "focused_guide_origin"] {
            assert!(
                !tokens.contains(&forbidden),
                "{file} reads {forbidden} instead of receiving the captured airing"
            );
        }
    }
}

#[test]
fn sports_absence_checks_leave_coverage_and_suppressed_evidence_to_runtime() {
    let (root, _) = app_sources();
    for file in ["stores/sports.rs", "stores/sports/options/panel.rs"] {
        let source = shipped(&code(&root.join(file)));
        let tokens = rust_tokens(&source);
        assert!(
            !tokens.contains(&"absence_evidence")
                && !tokens
                    .windows(3)
                    .any(|part| part == ["complete_fixture_windows", ".", "get"]),
            "{file} must ask runtime to interpret league coverage and conflicting fixtures"
        );
    }
}

#[test]
fn sports_recording_leaves_guide_cell_matching_to_runtime() {
    let (root, _) = app_sources();
    let source = shipped(&code(&root.join("root/recordings.rs")));
    let tokens = rust_tokens(&source);
    assert!(tokens.contains(&"sports_recording_occurrence"));
    assert!(
        !tokens.contains(&"sports_option_current_row"),
        "Sports recording must resolve the channel and cell together"
    );
}

#[test]
fn recording_views_leave_command_policy_to_presentation() {
    let (root, _) = app_sources();
    for file in [
        "screens/recordings_view.rs",
        "screens/recordings_view/rows.rs",
    ] {
        let source = shipped(&code(&root.join(file)));
        let tokens = rust_tokens(&source);
        // Icons and colors may match status. Decisions about playback,
        // pending operations and row eligibility belong to the model.
        for name in [
            "resume_ms",
            "pending_change",
            "pending_play",
            "PendingChange",
        ] {
            assert!(!tokens.contains(&name), "{file} interprets {name}");
        }
        for status in ["Scheduled", "Recording"] {
            let selection = ["Status", "::", status, "=", ">", "RecordingAction"];
            assert!(
                !tokens.windows(selection.len()).any(|w| w == selection),
                "{file} chooses the {status} action"
            );
        }
        for condition in [
            ["status", "=", "="],
            ["status", ".", "active"],
            ["bytes", ">", "0"],
            ["bytes", "=", "="],
        ] {
            assert!(
                !tokens.windows(3).any(|w| w == condition),
                "{file} tests {condition:?}"
            );
        }
    }
}

/// The PIN reply flow has one reader (`stores/parental.rs`), which runs the
/// effects the machine names; no other tree builds a request, a reply or a
/// prompt. The dialog beneath it and the machine's fields are private
/// (the compiler's half of this lock); this is the other half, for a copy
/// that would reach the machine's types from outside its store.
#[test]
fn the_parental_reply_flow_has_one_reader() {
    const MACHINE: &str = "iptv_presentation::parental::";
    let names: Vec<(String, &[&str])> = [
        "Effect",
        "Reply",
        "RequestId",
        "Outcome",
        "FailureKind",
        "Handoff",
        "PromptState",
    ]
    .iter()
    .map(|name| (format!("{MACHINE}{name}"), &["stores/parental.rs"][..]))
    .collect();
    let named: Vec<seams::Named> = names
        .iter()
        .map(|(api, expected_in)| seams::Named { api, expected_in })
        .collect();
    // Every store but the reader itself.
    let mut stores = seams::shipped_files("stores/");
    stores.retain(|file| file != "stores/parental.rs");
    let mut scope: Vec<&str> = stores.iter().map(String::as_str).collect();
    scope.extend([
        "guide/**",
        "host/**",
        "kit/**",
        "library_ui/**",
        "playback/**",
        "root/**",
        "screens/**",
        "shell/**",
        "wiring/**",
    ]);
    seams::assert_zero(&seams::Zero {
        label: "the parental reply flow",
        scope: &scope,
        names: &named,
    });
}

/// Which feed of a live game leads is `iptv_presentation::sports::lead`, read
/// through `SportsStore::live_choice`: nothing else in the app ranks feeds by
/// the saved mapping rules.
#[test]
fn only_the_sports_store_reads_the_mapping_rules_that_order_feeds() {
    // Every shipped file but the owner. A `.rs` entry names exactly one file,
    // so a new file anywhere in the app is covered.
    let others: Vec<String> = seams::shipped_names()
        .into_iter()
        .filter(|name| name != "stores/sports.rs")
        .collect();
    let scope: Vec<&str> = others.iter().map(String::as_str).collect();
    seams::assert_zero(&seams::Zero {
        label: "the live-game lineup",
        scope: &scope,
        names: &[seams::Named {
            api: "iptv_core::sports::mappings::priority",
            expected_in: &["stores/sports.rs"],
        }],
    });
}

/// "A new start may use this row" is one question, `Schedule::channel_usable`.
/// The root and the stores ask it; reading the hidden flag there again is how
/// a copy would forget the guide block.
#[test]
fn the_root_and_stores_ask_whether_a_row_is_usable() {
    seams::assert_zero(&seams::Zero {
        label: "the usable-row rule",
        scope: &["root/**", "stores/**"],
        names: &[seams::Named {
            api: ".channel_hidden",
            expected_in: &["guide/lists.rs", "shell/input/number.rs"],
        }],
    });
}

/// Play again is one question, `on_demand::can_replay`: neither the bar nor
/// the toggle may read the publication itself.
#[test]
fn the_play_bar_asks_whether_replay_is_offered() {
    seams::assert_zero(&seams::Zero {
        label: "the replay-again rule",
        scope: &["root/play_bar.rs"],
        names: &[seams::Named {
            api: ".native_published",
            expected_in: &["playback/on_demand.rs"],
        }],
    });
}

/// Logic plan wave 2, lane "alias": the keys of one game are read through
/// `EventLinks::{game_of, aliases_of, aliases_by_game, keys_of}`, never rebuilt
/// from the raw redirect tables in a store or the window root.
///
/// `projected` and `projection_redirects` are still public (the runtime reads
/// them), so the check is a Zero over the whole of `stores` and `root`. No
/// shipped file outside that scope names them, so the positive control is a
/// synthetic file in `screens/`: it proves the matcher sees both spellings.
#[test]
fn game_aliases_are_read_through_event_links() {
    let (root, files) = app_sources();
    let mut sources: Vec<seams::Source> = files
        .iter()
        .map(|file| seams::Source {
            name: file_name(&root, file),
            text: std::fs::read_to_string(file).unwrap(),
        })
        .collect();
    sources.push(seams::Source {
        name: "screens/alias_control.rs".to_owned(),
        text: "fn control(links: &EventLinks, key: &EventKey) { \
               let _ = links.projected(key); \
               let _ = links.projection_redirects(); }"
            .to_owned(),
    });
    let named = [".projected", ".projection_redirects"].map(|api| seams::Named {
        api,
        expected_in: &["screens/alias_control.rs"],
    });
    let result = seams::zero_references(
        &sources,
        &seams::Zero {
            label: "the game alias reads",
            scope: &["stores/**", "root/**"],
            names: &named,
        },
    );
    assert_eq!(result, Ok(()));
}
