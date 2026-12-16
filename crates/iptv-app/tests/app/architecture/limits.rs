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
/// testable without NSH or a clock.
///
/// A backstop, not the enforcement: `iptv-presentation` does not depend on
/// `nsh_core`, `iptv_runtime` or `iptv_app`, so Cargo already refuses an
/// import of them and this check cannot fail for that reason. It fails only
/// if someone adds such a dependency edge or defines a local type with one of
/// these names (found by the tests review of #1080).
#[test]
fn the_tune_machine_names_no_owner_store_or_runtime() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../iptv-presentation/src/playback/tune.rs");
    let tokens_source = shipped(&std::fs::read_to_string(&path).unwrap());
    let tokens = rust_tokens(&tokens_source);
    let named: Vec<&str> = [
        "Owner",
        "Stored",
        "nsh_core",
        "iptv_app",
        "iptv_runtime",
        "Runtime",
    ]
    .into_iter()
    .filter(|name| tokens.contains(name))
    .collect();
    assert!(named.is_empty(), "the tune machine names {named:?}");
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
