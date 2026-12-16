use super::*;

pub(super) fn struct_fields(source: &str, header: &str) -> BTreeSet<String> {
    let (_, definition) = source
        .split_once(header)
        .unwrap_or_else(|| panic!("missing `{header}`"));
    if definition.trim_start().starts_with('}') {
        return BTreeSet::new();
    }
    let (body, _) = definition
        .split_once("\n}")
        .unwrap_or_else(|| panic!("unterminated `{header}`"));
    let tokens = rust_tokens(body);
    let mut fields = BTreeSet::new();
    let mut i = 0usize;
    let mut depth = 0usize;
    while i < tokens.len() {
        if depth == 0 && tokens[i] == "#" && tokens.get(i + 1) == Some(&"[") {
            i += 2;
            let mut attr = 1usize;
            while i < tokens.len() && attr > 0 {
                match tokens[i] {
                    "[" => attr += 1,
                    "]" => attr -= 1,
                    _ => {}
                }
                i += 1;
            }
            continue;
        }
        if depth == 0 && tokens[i] == "pub" {
            i += 1;
            if tokens.get(i) == Some(&"(") {
                let mut vis = 1usize;
                i += 1;
                while i < tokens.len() && vis > 0 {
                    match tokens[i] {
                        "(" => vis += 1,
                        ")" => vis -= 1,
                        _ => {}
                    }
                    i += 1;
                }
            }
            continue;
        }
        if depth == 0
            && tokens[i].chars().next().is_some_and(is_word)
            && tokens.get(i + 1) == Some(&":")
        {
            fields.insert(tokens[i].to_owned());
            i += 2;
            // Advance past the field type to the top-level `,` separating fields.
            while i < tokens.len() {
                match tokens[i] {
                    "<" | "(" | "{" | "[" => depth += 1,
                    ">" if tokens.get(i.saturating_sub(1)) != Some(&"-") => {
                        depth = depth.saturating_sub(1);
                    }
                    ")" | "}" | "]" => depth = depth.saturating_sub(1),
                    "," if depth == 0 => {
                        i += 1;
                        break;
                    }
                    _ => {}
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }
    fields
}

#[test]
fn legacy_ui_handles_are_removed() {
    let (root, files) = app_sources();
    for file in &files {
        let name = file_name(&root, file);
        let source = code(file);
        let tokens = rust_tokens(&source);
        for pair in tokens.windows(2) {
            if pair[0] == "struct" && REMOVED_UI_STRUCTS.contains(&pair[1]) {
                panic!(
                    "{name} must not reintroduce `struct {}`; window state belongs in feature stores",
                    pair[1]
                );
            }
        }
    }
}

pub(super) fn ui_parameter_functions(source: &str) -> usize {
    parameter_type_functions(source, "Ui", false)
}

/// Trees where a reported count must stay at zero. The other trees' counts
/// are reported by the coupling report and not limited.
const ABSENT: &[(&str, &[&str])] = &[
    (
        AMBIENT_SERVICE_CALLS,
        &["host", "library_ui", "screens", "stores"],
    ),
    (
        OWNER_PARAMETERS,
        &["crate", "host", "kit", "library_ui", "screens"],
    ),
    (
        ROOT_CALL_SITES,
        &["crate", "host", "kit", "library_ui", "screens", "stores"],
    ),
    (VIEW_RUNTIME_SETTINGS_REFS, &["library_ui", "screens"]),
];

#[test]
fn reported_counts_stay_absent_from_their_zero_trees() {
    let (root, files) = app_sources();
    let mut found = Vec::new();
    for file in &files {
        let name = file_name(&root, file);
        let raw = std::fs::read_to_string(file).unwrap();
        for (measure, scope, count) in file_counts(&name, &raw) {
            if count > 0
                && ABSENT
                    .iter()
                    .any(|(absent, trees)| *absent == measure && trees.contains(&scope.as_str()))
            {
                found.push(format!("{name}: {count} {measure}"));
            }
        }
    }
    assert!(
        found.is_empty(),
        "these trees stay free of the counted construct: {found:#?}"
    );
}

#[test]
fn file_counts_scope_by_tree_and_by_root_file() {
    let view = "
        fn draw(owner: Owner) -> impl IntoElement {
            let _ = crate::root::player::playing(owner);
            let _ = runtime();
            let _ = Settings::default();
        }
    ";
    assert_eq!(
        file_counts("guide/rail.rs", view),
        [
            (OWNER_PARAMETERS, "guide".to_owned(), 1),
            (ROOT_CALL_SITES, "guide".to_owned(), 1),
            (AMBIENT_SERVICE_CALLS, "guide".to_owned(), 1),
            (VIEW_RUNTIME_SETTINGS_REFS, "guide".to_owned(), 2),
        ]
    );
    let root = "
        pub(crate) fn pause(owner: Owner) { crate::root::live_tune::stop(owner); }
        pub(crate) fn resume(owner: Owner) { crate::root::player::play(owner); }
    ";
    assert_eq!(
        file_counts("root/player.rs", root),
        [
            (OWNER_PARAMETERS, "root".to_owned(), 2),
            (ROOT_CALL_SITES, "root".to_owned(), 1),
            (AMBIENT_SERVICE_CALLS, "root".to_owned(), 0),
            (ROOT_PUBLIC_FUNCTIONS, "root/player.rs".to_owned(), 2),
            (ROOT_FORWARDERS, "root/player.rs".to_owned(), 0),
        ]
    );
    assert!(file_counts("guide/tests.rs", view).is_empty());
}

#[test]
fn no_shipped_function_takes_the_whole_ui() {
    let (root, files) = app_sources();
    let found: Vec<_> = files
        .iter()
        .map(|file| file_name(&root, file))
        .zip(&files)
        .filter(|(name, _)| !name.ends_with("/tests.rs"))
        .filter(|(_, file)| ui_parameter_functions(&shipped(&code(file))) > 0)
        .map(|(name, _)| name)
        .collect();
    assert!(
        found.is_empty(),
        "shipped functions take the whole `Ui` in {found:?}; take an `Owner` or a feature store"
    );
}

#[test]
fn root_to_root_and_ambient_service_counters_handle_edge_cases() {
    let root_source = "
        fn helper() {
            crate::root::player::playing(owner);
            crate::root::live_tune::tune(owner, 1, Playback::Live);
            crate::root::self::local(owner);
        }
        #[cfg(test)]
        mod tests {
            fn ignored() {
                crate::root::chrome::mode(owner);
            }
        }
    ";
    assert_eq!(
        root_call_sites_excluding(&shipped(root_source), Some("live_tune")),
        1
    );
    let ambient_source = "
        fn runtime() {}
        fn schedule() {}
        fn f(obj: Foo) {
            let _ = runtime();
            let _ = obj.runtime();
            let _ = crate::wiring::runtime_owner::schedule();
            let _ = obj.schedule();
            let _ = crate::wiring::settings::flag(keys::AUTOPLAY);
            let _ = crate::wiring::settings_wiring::read(owner);
        }
    ";
    assert_eq!(
        ambient_runtime_schedule_settings_calls(&shipped(ambient_source)),
        4
    );
}

#[test]
fn ui_parameter_counter_handles_refs_paths_generics_and_tests() {
    let source = "
        fn takes_value(ui: Ui) {}
        fn takes_ref(ui: &Ui, other: usize) {}
        fn takes_crate_path<T: Fn(Ui)>(ui: crate::Ui, cb: T) {}
        fn takes_sub_handle(screens: ScreensUi) {}
        fn takes_fn_ptr(cb: fn(Ui)) {}
        #[cfg(test)]
        mod tests {
            fn test_helper(ui: Ui) {}
        }
    ";
    assert_eq!(ui_parameter_functions(&shipped(source)), 3);
}

/// Functions of `guide/lists.rs` that drop an owed groups-column preview and
/// then take a tap step themselves, other than `tap_list` which owns the order.
fn taps_that_order_themselves(source: &str) -> Vec<String> {
    let shipped = shipped(source);
    let tokens = rust_tokens(&shipped);
    fn_items(&tokens)
        .into_iter()
        .filter(|function| function.name != "tap_list")
        .filter(|function| {
            let body = &tokens[function.body.0..function.body.1];
            body.windows(2).any(|pair| pair == ["forgo_preview", "("])
                && body.windows(3).any(|triple| {
                    triple[0] == "FocusStep" && triple[1] == "::" && triple[2].starts_with("Tap")
                })
        })
        .map(|function| function.name.to_owned())
        .collect()
}

/// A tap in the guide drops a step's owed preview and takes its step through
/// `guide::lists::tap_list`; callers do not order the two themselves.
#[test]
fn guide_taps_order_forgo_and_step_in_one_place() {
    let (root, files) = app_sources();
    let lists = files
        .iter()
        .find(|file| file_name(&root, file) == "guide/lists.rs")
        .unwrap();
    let source = std::fs::read_to_string(lists).unwrap();
    let problems = taps_that_order_themselves(&source);
    assert!(
        problems.is_empty(),
        "forgo_preview and a tap step together outside `tap_list`: {problems:?}"
    );
    assert!(
        source.contains("fn tap_list("),
        "guide::lists::tap_list is gone"
    );
}

#[test]
fn tap_order_check_finds_a_caller_that_orders_itself() {
    let own = "fn tap_rail(ui: Owner, i: usize) {\n    forgo_preview(ui);\n    step(ui, FocusStep::TapRail(i));\n}\n";
    assert_eq!(taps_that_order_themselves(own), ["tap_rail"]);
    let owner = "fn tap_list(ui: Owner, s: FocusStep) {\n    forgo_preview(ui);\n    step(ui, FocusStep::TapRail(0));\n}\n";
    assert!(taps_that_order_themselves(owner).is_empty());
    let method = "impl Lists {\n    fn tap_row(&self, ui: Owner) {\n        forgo_preview(ui);\n        \
        step(ui, FocusStep::TapEntry(1));\n    }\n}\nfn other(ui: Owner) { log(ui); }\n";
    assert_eq!(taps_that_order_themselves(method), ["tap_row"]);
    let wrapped = "fn tap_wrapped(ui: Owner) {\n    forgo_preview(\n        ui,\n    );\n    step(\n        ui,\n        \
        FocusStep::\n            TapRail(2),\n    );\n}\n";
    assert_eq!(taps_that_order_themselves(wrapped), ["tap_wrapped"]);
    let apart = "fn drop_it(ui: Owner) { forgo_preview(ui); }\nfn tap_only(ui: Owner) { step(ui, FocusStep::TapRail(0)); }\n";
    assert!(taps_that_order_themselves(apart).is_empty());
    let words = "fn note() { log(\"forgo_preview( FocusStep::TapRail\"); /* forgo_preview(ui); FocusStep::TapRail */ }";
    assert!(taps_that_order_themselves(words).is_empty());
    let test_only = "#[cfg(test)]\nmod tests { fn t(ui: Owner) { forgo_preview(ui); step(ui, FocusStep::TapRail(0)); } }";
    assert!(taps_that_order_themselves(test_only).is_empty());
}

/// Files other than the game guide's own route and Sports that start a
/// game from a guide listing.
fn game_listing_routes(file: &str, source: &str) -> bool {
    if file.starts_with("root/sports") || file == "guide/lists.rs" {
        return false;
    }
    source.contains("watch_guide_listing")
        && rust_tokens(&shipped(source)).contains(&"watch_guide_listing")
}

/// A selection in game-guide mode has one route,
/// `guide::lists::select_game_listing`. Entry points pass what they hand
/// over instead of calling Sports themselves.
#[test]
fn game_guide_selections_take_one_route() {
    let (root, files) = app_sources();
    let problems: Vec<String> = files
        .iter()
        .map(|file| {
            (
                file_name(&root, file),
                std::fs::read_to_string(file).unwrap(),
            )
        })
        .filter(|(name, source)| game_listing_routes(name, source))
        .map(|(name, _)| format!("{name} calls watch_guide_listing, use select_game_listing"))
        .collect();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn game_listing_route_check_finds_direct_callers() {
    let call =
        "fn pick(ui: Owner) { crate::root::sports_watch::watch_guide_listing(ui, o, 1, None); }";
    assert!(game_listing_routes("root/menu.rs", call));
    assert!(!game_listing_routes("guide/lists.rs", call));
    assert!(!game_listing_routes("root/sports.rs", call));
    let test_only = "#[cfg(test)]\nmod tests { fn t() { watch_guide_listing(ui, o, 1, None); } }";
    assert!(!game_listing_routes("root/menu.rs", test_only));
}

/// Files other than the input owner and Sports that read whether the
/// "Is this…?" card is asking, by path or through an imported name.
fn reads_game_check_from_sports(file: &str, source: &str) -> bool {
    if file.starts_with("root/sports") || file == "shell/input.rs" || !source.contains("asking") {
        return false;
    }
    let shipped = shipped(source);
    let tokens = rust_tokens(&shipped);
    tokens.contains(&"sports_watch")
        && tokens.iter().enumerate().any(|(i, &token)| {
            token == "asking"
                && (i.checked_sub(1).and_then(|j| tokens.get(j)) == Some(&"::")
                    || tokens.get(i + 1) == Some(&"("))
        })
}

/// The Game Check input owner has one reader of Sports' card state:
/// `InputOwner::game_check`. Other code asks the input owner.
#[test]
fn game_check_input_has_one_sports_reader() {
    let (root, files) = app_sources();
    let problems: Vec<String> = files
        .iter()
        .map(|file| {
            (
                file_name(&root, file),
                std::fs::read_to_string(file).unwrap(),
            )
        })
        .filter(|(name, source)| reads_game_check_from_sports(name, source))
        .map(|(name, _)| format!("{name} reads sports_watch::asking, use InputOwner::game_check"))
        .collect();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn game_check_reader_check_finds_paths_and_imports() {
    let path = "fn shows(ui: Owner) -> bool { crate::root::sports_watch::asking(ui) }";
    assert!(reads_game_check_from_sports("root/play_bar.rs", path));
    let imported =
        "use crate::root::sports_watch::{asking, key};\nfn shows(ui: Owner) -> bool { asking(ui) }";
    assert!(reads_game_check_from_sports("shell/app.rs", imported));
    assert!(!reads_game_check_from_sports("shell/input.rs", path));
    assert!(!reads_game_check_from_sports("root/sports.rs", path));
    let delegated = "fn shows(ui: Owner) -> bool { InputOwner::game_check(ui) }";
    assert!(!reads_game_check_from_sports("root/play_bar.rs", delegated));
    let words = "fn note() { log(\"asking\"); crate::root::sports_watch::key(ui, a); }";
    assert!(!reads_game_check_from_sports("shell/app.rs", words));
}

/// Functions that clear what plays and return to browsing by hand:
/// `SetPlaying(None)` (or `stop_surface(_, 0)`, which clears it, or the
/// player's own `stop`) and `ReturnToBrowse` in one body.
fn hand_run_stop_to_guide(file: &str, source: &str) -> Vec<String> {
    if file == "playback/player_keys.rs" {
        return Vec::new();
    }
    let shipped = shipped(source);
    let tokens = rust_tokens(&shipped);
    fn_items(&tokens)
        .into_iter()
        .filter(|function| {
            let body = &tokens[function.body.0..function.body.1];
            body.contains(&"ReturnToBrowse")
                && (body.windows(4).any(|window| {
                    window[..3] == ["SetPlaying", "(", "None"] && matches!(window[3], ")" | ",")
                }) || body.windows(4).any(|window| {
                    matches!(window[0], "super" | "player") && window[1..] == ["::", "stop", "("]
                }) || body.iter().enumerate().any(|(i, &token)| {
                    token == "stop_surface" && body.get(i + 1) == Some(&"(") && {
                        let args = call_arguments(body, i + 1);
                        args.len() == 2 && body[args[1].0..args[1].1] == ["0"]
                    }
                }))
        })
        .map(|function| format!("{file}: {}", function.name))
        .collect()
}

/// Stop-and-return-to-the-Guide runs through one owner operation
/// (`playback::player_keys::stop_to_guide`): no other function clears what
/// plays and returns to browsing by hand, where a copy can drop a step
/// (multiview close, `7d44c5ae6`).
#[test]
fn stop_to_guide_steps_run_only_in_their_owner() {
    let (root, files) = app_sources();
    let found: Vec<String> = files
        .iter()
        .flat_map(|file| {
            hand_run_stop_to_guide(
                &file_name(&root, file),
                &std::fs::read_to_string(file).unwrap(),
            )
        })
        .collect();
    assert!(
        found.is_empty(),
        "call playback::player_keys::stop_to_guide instead: {found:#?}"
    );
}

/// Functions in `shell/` that run two of the steps of leaving playback when
/// the main window hides (the compact window's exit, the viewer's Stop, the
/// autoplay hold) by hand: `DesktopClose::hide_main` did, with a second Stop
/// beside the compact window's exit. One step alone is a caller, not a copy.
fn shell_hand_runs_leave_steps(file: &str, source: &str) -> Vec<String> {
    if !file.starts_with("shell/") {
        return Vec::new();
    }
    let shipped = shipped(source);
    let tokens = rust_tokens(&shipped);
    fn_items(&tokens)
        .into_iter()
        .filter(|function| {
            let body = &tokens[function.body.0..function.body.1];
            let path_call = |module: &str, name: &str| {
                body.windows(3).any(|window| window == [module, "::", name])
            };
            [
                body.windows(2)
                    .any(|window| window == ["stop_playback", "("]),
                path_call("pip", "exit"),
                path_call("browse_playback", "hold"),
            ]
            .into_iter()
            .filter(|step| *step)
            .count()
                >= 2
        })
        .map(|function| format!("{file}: {}", function.name))
        .collect()
}

/// Leaving playback when the main window hides runs through one owner
/// operation (`playback::player_keys::leave_for_background`): no `shell/`
/// function orders its steps.
#[test]
fn shell_leaves_playback_to_its_owner() {
    let (root, files) = app_sources();
    let found: Vec<String> = files
        .iter()
        .flat_map(|file| {
            shell_hand_runs_leave_steps(
                &file_name(&root, file),
                &std::fs::read_to_string(file).unwrap(),
            )
        })
        .collect();
    assert!(
        found.is_empty(),
        "call playback::player_keys::leave_for_background instead: {found:#?}"
    );
}

#[test]
fn shell_leave_check_finds_hand_ordered_steps() {
    let copy = "fn hide(ui: Owner) { crate::playback::pip::exit(ui, Exit::Close); \
        crate::playback::player_keys::stop_playback(ui); \
        crate::playback::browse_playback::hold(ui); }";
    assert_eq!(
        shell_hand_runs_leave_steps("shell/desktop.rs", copy),
        ["shell/desktop.rs: hide"]
    );
    let pair = "fn hide(ui: Owner) { pip::exit(ui, Exit::Close); stop_playback(ui); }";
    assert_eq!(
        shell_hand_runs_leave_steps("shell/back.rs", pair),
        ["shell/back.rs: hide"]
    );
    assert!(shell_hand_runs_leave_steps("playback/player_keys.rs", copy).is_empty());
    assert!(shell_hand_runs_leave_steps("root/pip.rs", copy).is_empty());
    let alone = "fn back(ui: Owner) { crate::playback::pip::exit(ui, Exit::BackToApp); }\n\
        fn stop(ui: Owner) { stop_playback(ui); }";
    assert!(shell_hand_runs_leave_steps("shell/back.rs", alone).is_empty());
    let owner = "fn hide(ui: Owner) { crate::playback::player_keys::leave_for_background(ui); }";
    assert!(shell_hand_runs_leave_steps("shell/desktop.rs", owner).is_empty());
    let words = "fn n() { log(\"stop_playback pip::exit\"); /* browse_playback::hold */ }";
    assert!(shell_hand_runs_leave_steps("shell/desktop.rs", words).is_empty());
    let test_only = "#[cfg(test)]\nmod tests { fn t() { stop_playback(ui); pip::exit(ui, a); } }";
    assert!(shell_hand_runs_leave_steps("shell/desktop.rs", test_only).is_empty());
}

/// Functions that end a player window's stream by hand: unpausing and
/// returning to browsing in one body, outside the owner.
fn hand_run_window_stream_end(file: &str, source: &str) -> Vec<String> {
    if file == "playback/player_keys.rs" {
        return Vec::new();
    }
    let shipped = shipped(source);
    let tokens = rust_tokens(&shipped);
    fn_items(&tokens)
        .into_iter()
        .filter(|function| {
            let body = &tokens[function.body.0..function.body.1];
            body.contains(&"ReturnToBrowse")
                && body.windows(4).any(|window| {
                    window[..3] == ["SetPaused", "(", "false"] && matches!(window[3], ")" | ",")
                })
        })
        .map(|function| format!("{file}: {}", function.name))
        .collect()
}

/// A player window whose stream ended returns to its guide through one owner
/// operation (`playback::player_keys::window_stream_ended`): no other
/// function unpauses and returns to browsing by hand.
#[test]
fn window_stream_end_steps_run_only_in_their_owner() {
    let (root, files) = app_sources();
    let found: Vec<String> = files
        .iter()
        .flat_map(|file| {
            hand_run_window_stream_end(
                &file_name(&root, file),
                &std::fs::read_to_string(file).unwrap(),
            )
        })
        .collect();
    assert!(
        found.is_empty(),
        "call playback::player_keys::window_stream_ended instead: {found:#?}"
    );
}

#[test]
fn window_stream_end_check_finds_hand_run_copies() {
    let copy = "fn ended(local: Owner) { command(local, PlayerCommand::SetPaused(false)); \
        controls.apply_mode(Action::ReturnToBrowse); }";
    assert_eq!(
        hand_run_window_stream_end("playback/player_windows.rs", copy),
        ["playback/player_windows.rs: ended"]
    );
    assert!(hand_run_window_stream_end("playback/player_keys.rs", copy).is_empty());
    let paused = "fn pause(local: Owner) { command(local, PlayerCommand::SetPaused(true)); \
        apply(Action::ReturnToBrowse); }";
    assert!(hand_run_window_stream_end("a.rs", paused).is_empty());
    let apart = "fn resume(local: Owner) { command(local, PlayerCommand::SetPaused(false)); }\n\
        fn back() { apply(Action::ReturnToBrowse); }";
    assert!(hand_run_window_stream_end("a.rs", apart).is_empty());
    let words = "fn n() { log(\"SetPaused(false) ReturnToBrowse\"); }";
    assert!(hand_run_window_stream_end("a.rs", words).is_empty());
}

/// Functions that close the player windows by hand, as a playlist leaves
/// playback: only `replaced`, the Replaced branch of `source_left` (in
/// `playback/player.rs`), does.
fn hand_run_source_leave(file: &str, source: &str) -> Vec<String> {
    let shipped = shipped(source);
    let tokens = rust_tokens(&shipped);
    fn_items(&tokens)
        .into_iter()
        .filter(|function| {
            let owner = file == "playback/player.rs" && function.name == "replaced";
            let body = &tokens[function.body.0..function.body.1];
            !owner && body.windows(2).any(|window| window == ["close_all", "("])
        })
        .map(|function| format!("{file}: {}", function.name))
        .collect()
}

/// A playlist replaced or removed under playback goes through one owner
/// operation (`playback::player::source_left`): no other function closes all
/// player windows by hand.
#[test]
fn source_leave_steps_run_only_in_their_owner() {
    let (root, files) = app_sources();
    let found: Vec<String> = files
        .iter()
        .flat_map(|file| {
            hand_run_source_leave(
                &file_name(&root, file),
                &std::fs::read_to_string(file).unwrap(),
            )
        })
        .collect();
    assert!(
        found.is_empty(),
        "call playback::player::source_left instead: {found:#?}"
    );
}

#[test]
fn source_leave_check_finds_hand_run_copies() {
    let copy = "fn gone(ui: Owner) { player_windows::close_all(ui); multiview::close(ui); }";
    assert_eq!(
        hand_run_source_leave("wiring/runtime_events.rs", copy),
        ["wiring/runtime_events.rs: gone"]
    );
    let owner = "fn replaced(ui: Owner) { player_windows::close_all(ui); }";
    assert!(hand_run_source_leave("playback/player.rs", owner).is_empty());
    assert_eq!(
        hand_run_source_leave("playback/player.rs", copy),
        ["playback/player.rs: gone"]
    );
    let single = "fn close(ui: Owner) { multiview::close(ui); }";
    assert!(hand_run_source_leave("a.rs", single).is_empty());
    let definition = "pub fn close_all(ui: Owner) { windows.clear(); }";
    assert!(hand_run_source_leave("playback/player_windows.rs", definition).is_empty());
    let words = "fn n() { log(\"close_all(ui)\"); /* close_all(ui) */ }";
    assert!(hand_run_source_leave("a.rs", words).is_empty());
}

#[test]
fn stop_to_guide_check_finds_hand_run_copies() {
    let copy = "fn gone(ui: Owner) { command(ui, PlayerCommand::SetPlaying(None)); stop(ui); \
        apply(ui, ChromeCommand::ApplyMode(Action::ReturnToBrowse)); }";
    assert_eq!(
        hand_run_stop_to_guide("playback/player.rs", copy),
        ["playback/player.rs: gone"]
    );
    assert!(hand_run_stop_to_guide("playback/player_keys.rs", copy).is_empty());
    let wrapped = "impl Player {\n    pub(super) async fn leave(&self) {\n        command(\n            ui,\n            \
        PlayerCommand::SetPlaying(\n                None,\n            ),\n        );\n        \
        apply(ReturnToBrowse);\n    }\n}";
    assert_eq!(hand_run_stop_to_guide("a.rs", wrapped), ["a.rs: leave"]);
    let through_stop_surface = "fn leave(ui: Owner) { stop_surface(ui, 0); \
        apply(ui, ApplyMode(Action::ReturnToBrowse)); }";
    assert_eq!(
        hand_run_stop_to_guide("playback/player.rs", through_stop_surface),
        ["playback/player.rs: leave"]
    );
    let wrapped_stop_surface = "fn leave(ui: Owner) {\n    stop_surface(\n        ui,\n        0,\n    );\n    \
        apply(ReturnToBrowse);\n}";
    assert_eq!(
        hand_run_stop_to_guide("playback/player.rs", wrapped_stop_surface),
        ["playback/player.rs: leave"]
    );
    let long_owner = "fn leave(&self) { stop_surface(Owner::current(), 0); \
        apply(ReturnToBrowse); }";
    assert_eq!(
        hand_run_stop_to_guide("playback/player.rs", long_owner),
        ["playback/player.rs: leave"]
    );
    let through_player_stop = "fn gone(ui: Owner) { super::stop(ui); \
        apply(ui, ApplyMode(Action::ReturnToBrowse)); }";
    assert_eq!(
        hand_run_stop_to_guide("playback/player/resume.rs", through_player_stop),
        ["playback/player/resume.rs: gone"]
    );
    let other_surface = "fn leave(ui: Owner) { stop_surface(ui, surface); \
        apply(ui, ApplyMode(Action::ReturnToBrowse)); }";
    assert!(hand_run_stop_to_guide("playback/player.rs", other_surface).is_empty());
    let apart = "fn clear(ui: Owner) { command(ui, SetPlaying(None)); }\n\
        pub(crate) fn back(ui: Owner) { apply(ReturnToBrowse); }";
    assert!(hand_run_stop_to_guide("a.rs", apart).is_empty());
    let words = "fn note() { log(\"SetPlaying(None) ReturnToBrowse\"); /* SetPlaying(None) ReturnToBrowse */ }";
    assert!(hand_run_stop_to_guide("a.rs", words).is_empty());
    let test_only = "#[cfg(test)]\nmod tests { fn t() { SetPlaying(None); ReturnToBrowse; } }";
    assert!(hand_run_stop_to_guide("a.rs", test_only).is_empty());
}

/// Live tune's generations, parked session and staged work live in one
/// place: `TuneState`. The handle around it declares no counters, Sports
/// keeps only an inspection control per slot, and the old per-fact methods
/// stay deleted.
const TUNE_STATE_REPLACED: [&str; 7] = [
    "deferred_reauthorization",
    "park_resume",
    "stage_owns_resume",
    "release_stage",
    "resume_deferred",
    "install_stage",
    "StageRelease",
];

fn tune_state_problems(
    live_tune: &str,
    sports_tune: &str,
    others: &[(String, String)],
) -> Vec<String> {
    let mut problems = Vec::new();
    let handle = struct_fields(&shipped(live_tune), "pub(crate) struct LiveTuneEpoch {");
    let allowed: BTreeSet<String> = ["owner", "store", "surface"].map(String::from).into();
    if handle != allowed {
        problems.push(format!(
            "LiveTuneEpoch must hold only owner, store and surface; it declares {handle:?}"
        ));
    }
    let pending = struct_fields(&shipped(sports_tune), "struct PendingWork {");
    let allowed: BTreeSet<String> = ["control"].map(String::from).into();
    if pending != allowed {
        problems.push(format!(
            "PendingWork must hold only its control (the state owns the work); it declares {pending:?}"
        ));
    }
    for (name, source) in others {
        let code = shipped(source);
        let tokens = rust_tokens(&code);
        for removed in TUNE_STATE_REPLACED {
            if tokens.contains(&removed) {
                problems.push(format!("{name} names {removed}, which TuneState replaced"));
            }
        }
    }
    problems
}

#[test]
fn live_tune_facts_exist_once_in_the_tune_state() {
    let (root, files) = app_sources();
    let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
    let others: Vec<(String, String)> = files
        .iter()
        .map(|file| {
            (
                file_name(&root, file),
                std::fs::read_to_string(file).unwrap(),
            )
        })
        .collect();
    let problems = tune_state_problems(
        &read("root/live_tune.rs"),
        &read("root/sports_tune.rs"),
        &others,
    );
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn tune_state_check_finds_a_counter_a_stage_field_and_a_revived_name() {
    let handle = "pub(crate) struct LiveTuneEpoch {\n    owner: Owner,\n    store: TuneStore,\n    surface: usize,\n}\n";
    let pending = "struct PendingWork {\n    control: InspectionControl,\n}\n";
    assert!(tune_state_problems(handle, pending, &[]).is_empty());
    let counted = "pub(crate) struct LiveTuneEpoch {\n    owner: Owner,\n    store: TuneStore,\n    epoch: Stored<u64>,\n    surface: usize,\n}\n";
    assert_eq!(tune_state_problems(counted, pending, &[]).len(), 1);
    let staged =
        "struct PendingWork {\n    control: InspectionControl,\n    stage: Option<Stage>,\n}\n";
    assert_eq!(tune_state_problems(handle, staged, &[]).len(), 1);
    let revived = [(
        "root/menu.rs".to_owned(),
        "fn go(e: E) { e.park_resume(1); }".to_owned(),
    )];
    assert_eq!(tune_state_problems(handle, pending, &revived).len(), 1);
    let in_test = [(
        "root/menu.rs".to_owned(),
        "#[cfg(test)]\nmod tests { fn t(e: E) { e.park_resume(1); } }".to_owned(),
    )];
    assert!(tune_state_problems(handle, pending, &in_test).is_empty());
}

/// The machine is pure: no owner, runtime, store or window, so its policy is
/// testable without NSH or a clock. Three things keep it so, each with a
/// positive control (`the_purity_checks_find_what_they_guard`):
///
/// * the crate's manifest lists no dependency on the runtime or app crates or
///   on any `nsh*` crate, in the inline, dotted and `[dependencies.name]`
///   forms and under a `package = ".."` rename (Cargo then refuses the
///   import, so this is where an edge would first appear);
/// * the machine's `use` items start only at `crate`, `super`, `std`, `core`
///   or `alloc`;
/// * its code names none of the owner-world types, and no clock type: its
///   time comes in as an event.
const TUNE_MACHINE_FORBIDDEN_DEPENDENCIES: [&str; 2] = ["iptv-runtime", "iptv-app"];
const TUNE_MACHINE_FORBIDDEN_DEPENDENCY_PREFIX: &str = "nsh";
const TUNE_MACHINE_ALLOWED_ROOTS: [&str; 6] = ["crate", "super", "self", "std", "core", "alloc"];
const TUNE_MACHINE_FORBIDDEN_NAMES: [&str; 8] = [
    "Owner",
    "Stored",
    "nsh_core",
    "iptv_app",
    "iptv_runtime",
    "Runtime",
    "Instant",
    "SystemTime",
];

fn forbidden_tune_dependency(name: &str) -> bool {
    TUNE_MACHINE_FORBIDDEN_DEPENDENCIES.contains(&name)
        || name.starts_with(TUNE_MACHINE_FORBIDDEN_DEPENDENCY_PREFIX)
}

/// The crate a manifest line renames with `package = "name"`, if it does.
fn renamed_package(line: &str) -> Option<&str> {
    let after = line
        .split_once("package")?
        .1
        .trim_start()
        .strip_prefix('=')?;
    let quoted = after.trim_start().strip_prefix('"')?;
    quoted.split('"').next()
}

fn tune_machine_purity_problems(source: &str, manifest: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let mut in_dependencies = false;
    for line in manifest.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            let table = line.trim_start_matches('[').trim_end_matches(']').trim();
            // `[dependencies]`, `[target.x.dependencies]` and the table form
            // `[dependencies.name]`; the dev- and build- kinds are not the
            // machine's own.
            let named = table
                .strip_prefix("dependencies.")
                .or_else(|| table.split_once(".dependencies.").map(|(_, name)| name));
            in_dependencies =
                table == "dependencies" || table.ends_with(".dependencies") || named.is_some();
            if let Some(name) = named.map(|name| name.trim_matches('"'))
                && forbidden_tune_dependency(name)
            {
                problems.push(format!("the manifest depends on {name}"));
            }
            continue;
        }
        if !in_dependencies {
            continue;
        }
        let name = line
            .split(['=', '.'])
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"');
        if forbidden_tune_dependency(name) {
            problems.push(format!("the manifest depends on {name}"));
        }
        if let Some(package) = renamed_package(line)
            && forbidden_tune_dependency(package)
        {
            problems.push(format!("the manifest depends on {package} (renamed)"));
        }
    }
    let code = shipped(source);
    let tokens = rust_tokens(&code);
    for (i, token) in tokens.iter().enumerate() {
        if *token == "use"
            // `use ::name` starts at `name`.
            && let Some(root) = tokens
                .get(i + 1)
                .filter(|root| **root != "::")
                .or_else(|| tokens.get(i + 2))
            && !TUNE_MACHINE_ALLOWED_ROOTS.contains(root)
        {
            problems.push(format!("a `use` starts at {root}"));
        }
        if TUNE_MACHINE_FORBIDDEN_NAMES.contains(token) {
            problems.push(format!("the machine names {token}"));
        }
    }
    problems
}

#[test]
fn the_tune_machine_depends_on_and_names_no_owner_store_or_runtime() {
    let machine =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../iptv-presentation/src/playback/tune.rs");
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../iptv-presentation/Cargo.toml");
    let source = std::fs::read_to_string(&machine).unwrap();
    let manifest = std::fs::read_to_string(&manifest).unwrap();
    // The scan reads what it should: the machine's own code, and a manifest
    // with dependencies in it.
    assert!(source.contains("pub fn step("), "not the tune machine");
    assert!(
        manifest.contains("iptv-core"),
        "not the presentation manifest"
    );
    let problems = tune_machine_purity_problems(&source, &manifest);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn the_purity_checks_find_what_they_guard() {
    let manifest = "[package]\nname = \"p\"\n\n[dependencies]\niptv-core.workspace = true\n";
    let clean = "use super::Stage;\nuse std::collections::VecDeque;\nfn step() {}\n";
    assert!(tune_machine_purity_problems(clean, manifest).is_empty());

    let edge = format!("{manifest}nsh-core.workspace = true\n");
    assert_eq!(tune_machine_purity_problems(clean, &edge).len(), 1);
    let dotted = format!("{manifest}iptv-runtime = {{ path = \"../r\" }}\n");
    assert_eq!(tune_machine_purity_problems(clean, &dotted).len(), 1);
    let dev = format!("{manifest}\n[dev-dependencies]\nnsh-core.workspace = true\n");
    assert!(
        tune_machine_purity_problems(clean, &dev).is_empty(),
        "dev-dependencies are tests, not the machine"
    );

    // The other spellings of a manifest edge: a dependency table, a rename,
    // any `nsh*` crate, and a comment on the header.
    for edit in [
        "\n[dependencies.iptv-runtime]\npath = \"../r\"\n",
        "\n[dependencies] # the machine's\nnsh-base.workspace = true\n",
        "\n[target.'cfg(unix)'.dependencies]\nrt = { package = \"iptv-app\", path = \"../a\" }\n",
        "\n[dependencies.rt]\npackage = \"iptv-runtime\"\n",
        "\n[dependencies]\n\"iptv-app\" = { path = \"../a\" }\n",
    ] {
        let edited = format!("{manifest}{edit}");
        assert_eq!(
            tune_machine_purity_problems(clean, &edited).len(),
            1,
            "{edit}"
        );
    }
    let build = format!("{manifest}\n[build-dependencies.nsh-core]\npath = \"../n\"\n");
    assert!(tune_machine_purity_problems(clean, &build).is_empty());
    // A clock, and a `use` that starts with `::`.
    let clock = "fn step() { let _ = std::time::Instant::now(); }\n";
    assert_eq!(tune_machine_purity_problems(clock, manifest).len(), 1);
    let rooted = "use ::iptv_providers::X;\nfn step() {}\n";
    assert_eq!(tune_machine_purity_problems(rooted, manifest).len(), 1);

    let imported = "use nsh_core::prelude::untracked;\nfn step() {}\n";
    let problems = tune_machine_purity_problems(imported, manifest);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("`use` starts at nsh_core"))
    );
    assert!(problems.iter().any(|p| p.contains("names nsh_core")));
    let local = "struct Owner;\nfn step(_: Owner) {}\n";
    assert_eq!(tune_machine_purity_problems(local, manifest).len(), 2);

    let words = "// Owner, Stored\nfn step() { log(\"use iptv_app::X; Runtime\"); }\n";
    assert!(tune_machine_purity_problems(words, manifest).is_empty());
    let in_test = "fn step() {}\n#[cfg(test)]\nmod tests { use nsh_core::Owner; }\n";
    assert!(tune_machine_purity_problems(in_test, manifest).is_empty());
}

/// The only files that may name the tune machine's module, and the events
/// each one sends to it. Nearly every event can park, drop or resume the
/// session a choice displaced (`TuneState::parked`); `Hold`, `Forget`,
/// `Continue`, `NextAuxiliary` and `PriorChannelTried` are the ones that
/// never do. So the list is the whole vocabulary, by sender:
///
/// * `root/live_tune.rs`: the interpreter and the handle's methods (the
///   viewer's actions, the playback and surface facts, the runtime's and
///   the interpreter's answers);
/// * `root/live_tune/selection.rs`: Back on a tune;
/// * `root/sports_tune.rs`: Sports' own work (held, staged, forgotten,
///   rejected, ended, a deferred reauthorization).
///
/// A new sender is an edit here, reviewed as a new way to move the parked
/// session. The player and every other feature report through the handle's
/// methods (`LiveTuneEpoch::leave`, `choose_live`, ...), never by event.
const TUNE_EVENT_SENDERS: [(&str, &[&str]); 4] = [
    (
        "root/live_tune.rs",
        &[
            "Continue",
            "DeferReauthorization",
            "NextAuxiliary",
            "OnDemandStarted",
            "PendingEnded",
            "PriorChannelTried",
            "Reopen",
            "Request",
            "RequestTile",
            "ReturnedToCurrent",
            "StageReleased",
            "SurfaceOwned",
            "Watch",
        ],
    ),
    ("root/live_tune/selection.rs", &["Back"]),
    // The store holds the machine's state and steps it for the owners; it
    // decides no event itself.
    ("stores/tune.rs", &[]),
    (
        "root/sports_tune.rs",
        &["Forget", "Hold", "PendingEnded", "Rejected", "Staged"],
    ),
];

/// Whether `tokens` name the tune machine's module: the path
/// `playback::tune`, written out, or as an item of a `playback::{..}` group;
/// the module reached through a glob or an alias of `playback`
/// (`playback::*`, `playback as pb`), which is `tune::Event` or `tune::{..}`
/// with another prefix.
fn names_tune_machine(tokens: &[&str]) -> bool {
    for (i, token) in tokens.iter().enumerate() {
        if *token == "tune"
            && tokens.get(i + 1) == Some(&"::")
            && matches!(tokens.get(i + 2), Some(&"Event" | &"{" | &"*"))
        {
            return true;
        }
        if *token != "playback" {
            continue;
        }
        if tokens.get(i + 1) == Some(&"as") || tokens.get(i + 1..i + 3) == Some(&["::", "*"]) {
            return true;
        }
        if tokens.get(i + 1) != Some(&"::") {
            continue;
        }
        match tokens.get(i + 2) {
            Some(&"tune") => return true,
            Some(&"{") => {
                let end = skip_balanced(tokens, i + 2, "{", "}");
                let mut depth = 0usize;
                for token in &tokens[i + 2..end] {
                    match *token {
                        "{" => depth += 1,
                        "}" => depth -= 1,
                        "tune" if depth == 1 => return true,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    false
}

/// For each shipped file naming the tune machine, the events it names.
fn tune_event_senders(files: &[(String, String)]) -> BTreeMap<String, BTreeSet<String>> {
    let mut senders = BTreeMap::new();
    for (name, source) in files {
        let code = shipped(source);
        let tokens = rust_tokens(&code);
        if !names_tune_machine(&tokens) {
            continue;
        }
        let events = tokens
            .windows(3)
            .filter(|w| w[0] == "Event" && w[1] == "::")
            .map(|w| w[2].to_owned())
            .collect::<BTreeSet<_>>();
        senders.insert(name.clone(), events);
    }
    senders
}

/// Whether a `use` item hands on the module itself (`..::tune;`, `{tune, ..}`,
/// `tune as t`, `tune::*`), not just a type from it (`tune::Stage`).
fn reexports_tune_module(item: &[&str]) -> bool {
    item.iter().enumerate().any(|(i, token)| {
        *token == "tune"
            && match item.get(i + 1) {
                None => true,
                Some(next) => [",", "}", "as"].contains(next) || item.get(i + 2) == Some(&"*"),
            }
    })
}

fn tune_event_problems(files: &[(String, String)], allowed: &[(&str, &[&str])]) -> Vec<String> {
    let found = tune_event_senders(files);
    let mut problems = Vec::new();
    for (name, events) in &found {
        let Some((_, listed)) = allowed.iter().find(|(file, _)| file == name) else {
            problems.push(format!(
                "{name} names the tune machine; only its owners may send it events"
            ));
            continue;
        };
        let listed: BTreeSet<String> = listed.iter().map(|e| (*e).to_owned()).collect();
        for extra in events.difference(&listed) {
            problems.push(format!(
                "{name} sends Event::{extra}, which it is not listed for"
            ));
        }
        for gone in listed.difference(events) {
            problems.push(format!(
                "{name} no longer sends Event::{gone}; update the list"
            ));
        }
    }
    // An alias hides the variants the list is about.
    for (name, source) in files {
        let code = shipped(source);
        let tokens = rust_tokens(&code);
        if names_tune_machine(&tokens) && tokens.windows(2).any(|w| w[0] == "Event" && w[1] == "as")
        {
            problems.push(format!("{name} renames the tune machine's Event"));
        }
    }
    for (file, _) in allowed {
        if !found.contains_key(*file) {
            problems.push(format!(
                "{file} no longer names the tune machine; update the list"
            ));
        }
    }
    // A module under an owner sees the owner's private imports (`use
    // super::*;`, `use super::Event;`), so it can send events without ever
    // naming the machine's path. Its own events are a listed edit too.
    for (name, source) in files {
        let under_an_owner = allowed.iter().any(|(owner, _)| {
            name.strip_prefix(owner.trim_end_matches(".rs"))
                .is_some_and(|rest| rest.starts_with('/'))
        });
        let test_file = name.ends_with("/tests.rs") || name.ends_with("_tests.rs");
        let listed = allowed.iter().any(|(file, _)| file == name);
        if !under_an_owner || test_file || listed {
            continue;
        }
        let code = shipped(source);
        let tokens = rust_tokens(&code);
        if let Some(event) = tokens
            .windows(3)
            .find(|w| w[0] == "Event" && w[1] == "::")
            .map(|w| w[2])
        {
            problems.push(format!(
                "{name} sits under an owner and sends Event::{event}; list it or send through the owner"
            ));
        }
    }
    // Re-exporting the event type, the module or a type alias of the event
    // would let any module send it unseen.
    for (name, source) in files {
        let code = shipped(source);
        let tokens = rust_tokens(&code);
        for (i, token) in tokens.iter().enumerate() {
            if *token != "pub" {
                continue;
            }
            // `pub use`, `pub(crate) use`, `pub(in path) use`, `pub type`.
            let after = skip_balanced(&tokens, i + 1, "(", ")");
            let item = tokens
                .get(after..)
                .unwrap_or(&[])
                .split(|token| *token == ";")
                .next()
                .unwrap_or(&[]);
            match tokens.get(after) {
                Some(&"use") if item.contains(&"Event") || reexports_tune_module(item) => {
                    problems.push(format!(
                        "{name} re-exports the tune machine's Event or module"
                    ));
                }
                Some(&"type")
                    if item
                        .split(|token| *token == "=")
                        .nth(1)
                        .is_some_and(|aliased| aliased.contains(&"Event")) =>
                {
                    problems.push(format!("{name} aliases the tune machine's Event"));
                }
                _ => {}
            }
        }
    }
    problems
}

#[test]
fn only_the_tune_owners_send_events_to_the_tune_machine() {
    let (root, files) = app_sources();
    let sources: Vec<(String, String)> = files
        .iter()
        .map(|file| {
            (
                file_name(&root, file),
                std::fs::read_to_string(file).unwrap(),
            )
        })
        .collect();
    let problems = tune_event_problems(&sources, &TUNE_EVENT_SENDERS);
    assert!(problems.is_empty(), "{}", problems.join("\n"));

    // Every listed event is the machine's own.
    let machine =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../iptv-presentation/src/playback/tune.rs");
    let machine = std::fs::read_to_string(machine).unwrap();
    let machine = rust_tokens(&machine);
    for (file, events) in TUNE_EVENT_SENDERS {
        for event in events {
            assert!(
                machine.windows(3).any(|w| w == ["Event", "::", *event]),
                "{file} is listed for Event::{event}, which the machine does not handle"
            );
        }
    }
}

#[test]
fn the_event_check_finds_a_new_sender_a_new_event_and_a_reexport() {
    let allowed: [(&str, &[&str]); 1] = [("root/live_tune.rs", &["Watch"])];
    let owner = |source: &str| vec![("root/live_tune.rs".to_owned(), source.to_owned())];
    let watch = "use iptv_presentation::playback::tune::Event;\nfn f() { send(Event::Watch); }\n";
    assert!(tune_event_problems(&owner(watch), &allowed).is_empty());

    // A listed event the owner stopped sending, and a new one.
    let other =
        "use iptv_presentation::playback::tune::Event;\nfn f() { send(Event::SurfaceOwned); }\n";
    assert_eq!(tune_event_problems(&owner(other), &allowed).len(), 2);

    // An owner that no longer names the machine.
    assert_eq!(tune_event_problems(&[], &allowed).len(), 1);

    // Another file, however it names the module.
    let direct = "use iptv_presentation::playback::tune::Event;\nfn f() { Event::SurfaceOwned; }";
    let grouped = "use iptv_presentation::playback::{LiveHistoryTiming, tune::{Event, Why}};";
    let qualified = "fn f() { iptv_presentation::playback::tune::Event::Back; }";
    let module = "use iptv_presentation::playback;\nfn f() { playback::tune::Event::Back; }";
    for source in [direct, grouped, qualified, module] {
        let mut files = owner(watch);
        files.push(("root/menu.rs".to_owned(), source.to_owned()));
        let problems = tune_event_problems(&files, &allowed);
        assert_eq!(problems.len(), 1, "{source}: {problems:?}");
        assert!(problems[0].starts_with("root/menu.rs names the tune machine"));
    }

    // A glob or an alias of `playback` still reaches the module; an alias of
    // the event hides its variants from the list.
    let globbed = "use iptv_presentation::playback::*;\nfn f() { tune::Event::Back; }";
    let aliased = "use iptv_presentation::playback as pb;\nfn f() { pb::tune::Event::Back; }";
    for source in [globbed, aliased] {
        let mut files = owner(watch);
        files.push(("root/menu.rs".to_owned(), source.to_owned()));
        let problems = tune_event_problems(&files, &allowed);
        assert_eq!(problems.len(), 1, "{source}: {problems:?}");
        assert!(problems[0].starts_with("root/menu.rs names the tune machine"));
    }
    let renamed = "use iptv_presentation::playback::tune::Event as E;\nfn f() { send(E::Watch); send(Event::Watch); }\n";
    let problems = tune_event_problems(&owner(renamed), &allowed);
    assert!(
        problems.iter().any(|p| p.contains("renames")),
        "{problems:?}"
    );

    // Words, other `tune` paths and test-only code are not the machine.
    let mut files = owner(watch);
    files.push((
        "root/menu.rs".to_owned(),
        "// playback::tune::Event\nfn f() { log(\"playback::tune\"); super::live_tune::tune(); }\n#[cfg(test)]\nmod tests { use iptv_presentation::playback::tune::Event; }\n".to_owned(),
    ));
    assert!(tune_event_problems(&files, &allowed).is_empty());

    // A module under an owner reaches the owner's private import without
    // naming the machine; a test file and a listed file do not count.
    let child = "use super::*;\nfn f() { send(Event::Hold); }\n";
    let mut files = owner(watch);
    files.push(("root/live_tune/helper.rs".to_owned(), child.to_owned()));
    let problems = tune_event_problems(&files, &allowed);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with("root/live_tune/helper.rs sits under an owner"));
    for exempt in ["root/live_tune/tests.rs", "root/live_tune/helper_tests.rs"] {
        let mut files = owner(watch);
        files.push((exempt.to_owned(), child.to_owned()));
        assert!(tune_event_problems(&files, &allowed).is_empty(), "{exempt}");
    }
    let mut files = owner(watch);
    files.push((
        "root/live_tune/helper.rs".to_owned(),
        "use super::*;\nfn f() { let e = Other::Hold; }\n".to_owned(),
    ));
    assert!(tune_event_problems(&files, &allowed).is_empty());

    // The module and an alias of the event re-exported from an owner.
    for source in [
        "pub(super) use iptv_presentation::playback::tune;\nfn f() { send(Event::Watch); }\n",
        "pub(super) use iptv_presentation::playback::{tune, Stage};\nfn f() { send(Event::Watch); }\n",
        "pub(super) use iptv_presentation::playback::tune::*;\nfn f() { send(Event::Watch); }\n",
        "use iptv_presentation::playback::tune::Event;\npub(crate) type E = Event;\nfn f() { send(Event::Watch); }\n",
    ] {
        let problems = tune_event_problems(&owner(source), &allowed);
        assert_eq!(problems.len(), 1, "{source}: {problems:?}");
    }
    // A type from the module is not the module.
    let stage = "pub(super) use iptv_presentation::playback::tune::Stage;\nfn f() { send(Event::Watch); }\n";
    assert!(tune_event_problems(&owner(stage), &allowed).is_empty());
    // An unrelated public type named Event is not the machine's.
    let unrelated = "pub type Event = u8;\nfn f() { send(Event::Watch); }\n";
    let own = "use iptv_presentation::playback::tune::Event;\n";
    assert!(tune_event_problems(&owner(&format!("{own}{unrelated}")), &allowed).is_empty());

    // A public re-export.
    let reexport = "pub(super) use iptv_presentation::playback::tune::Event;\nfn f() { send(Event::Watch); }\n";
    let problems = tune_event_problems(&owner(reexport), &allowed);
    assert_eq!(problems.len(), 1);
    assert!(problems[0].contains("re-exports"));
}

/// The steps that leave the playing content for an on-demand start run in
/// `Player::depart_for_on_demand`, in one order. Other files start playback
/// through `play_recording` and `play_vod` instead of repeating them.
#[test]
fn leaving_content_for_on_demand_stays_inside_the_player() {
    const OWNER: &str = "playback/player.rs";
    const STEPS: &[&str] = &[
        "close_recording_playback(",
        "leave_live_for_on_demand(",
        "depart_for_on_demand(",
    ];
    let (root, files) = app_sources();
    let mut found = Vec::new();
    for file in &files {
        let name = file_name(&root, file);
        if name == OWNER || name.ends_with("/tests.rs") {
            continue;
        }
        let code = shipped(&code(file));
        for step in STEPS {
            if code.contains(step) {
                found.push(format!("{name}: {step}"));
            }
        }
    }
    assert!(
        found.is_empty(),
        "departure steps run outside `{OWNER}`; start through play_recording or play_vod: {found:#?}"
    );
}
