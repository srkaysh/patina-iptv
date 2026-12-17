//! Protect decisions whose callers previously had to assemble the policy.
//! Keep exceptions local to the function with a different responsibility.

use super::*;

fn violations(file: &str, source: &str) -> Vec<String> {
    if file.ends_with("/tests.rs") || file.ends_with("_tests.rs") {
        return Vec::new();
    }
    let browse = file == "playback/browse_playback.rs";
    let remote_map = file == "shell/keymap.rs";
    let vod = file == "root/vod.rs";
    if !browse
        && !remote_map
        && !vod
        && !source.contains("channel_block")
        && !source.contains("local_playback_restriction")
    {
        return Vec::new();
    }
    let production = shipped(source);
    let tokens = rust_tokens(&production);
    let functions = fn_items(&tokens);
    let mut seen = BTreeSet::new();
    let mut problems = Vec::new();
    for (i, &name) in tokens.iter().enumerate() {
        let previous = i.checked_sub(1).and_then(|j| tokens.get(j)).copied();
        let advice = match (name, previous) {
            ("movies_failed" | "series_failed" | "has_movies" | "has_series", Some(".")) if vod => {
                "read the catalog from runtime"
            }
            ("SourceKind" | "ImportErrorKind" | "ImportProblem" | "Activity", _)
                if vod && tokens.get(i + 1) == Some(&"::") =>
            {
                "leave VOD catalog and failure decisions to runtime and presentation"
            }
            ("AUTOPLAY" | "SWITCH_DELAY" | "FULLSCREEN_TIMEOUT" | "GUIDE_AFTER_CHOOSING", _)
            | ("autoplay_supported", Some("fn"))
                if browse =>
            {
                "leave the base Guide policy to presentation"
            }
            ("ShowRecent" | "Record" | "PlayPause", Some("::"))
                if remote_map && tokens[..i].ends_with(&["Action", "::"]) =>
            {
                "delegate binding eligibility to iptv-nav"
            }
            ("channel_block", Some("." | "::")) => "use Schedule::playback_eligibility",
            // The presentation function takes receiver flags. A one-argument
            // root query or a store method already delegates the decision.
            ("local_playback_restriction", Some("fn" | ".")) => continue,
            // Count the call in its owning function, not the plain import.
            // Renamed imports are checked separately below.
            ("local_playback_restriction", _)
                if tokens[..i].ends_with(&["CastStore", "::"])
                    || tokens[..i].ends_with(&["use", "iptv_presentation", "::", "cast", "::"]) =>
            {
                continue;
            }
            ("local_playback_restriction", _)
                if tokens[..i].ends_with(&["iptv_presentation", "::", "cast", "::"])
                    || (tokens.get(i + 1) == Some(&"(")
                        && call_arguments(&tokens, i + 1).len() >= 2) =>
            {
                "delegate to CastStore or CastPlayback"
            }
            _ => continue,
        };
        let caller = functions
            .iter()
            .rev()
            .find(|f| (f.body.0..f.body.1).contains(&i))
            .map_or("<module>", |f| f.name);
        let allowed = matches!(
            (name, file, caller),
            // Editing a block needs its precise cause, even for hidden rows.
            ("channel_block", "stores/menu.rs", "block_reading")
                | (
                    "local_playback_restriction",
                    "stores/cast.rs",
                    "restriction_now"
                )
        );
        if !allowed || !seen.insert((name, caller)) {
            problems.push(format!("{file}::{caller} uses {name} directly, {advice}"));
        }
    }
    // A renamed import hides the operation name at the call site.
    if tokens
        .windows(2)
        .any(|w| w == ["local_playback_restriction", "as"])
        && paths_from(&tokens.join(" "), "iptv_presentation")
            .contains(&vec!["cast", "local_playback_restriction"])
    {
        problems.push(format!(
            "{file} aliases the Cast presentation decision, delegate to CastStore"
        ));
    }
    problems
}

#[test]
fn playback_decisions_stay_with_their_owners() {
    let (root, files) = app_sources();
    let mut problems = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        problems.extend(violations(&file_name(&root, &file), &source));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn decision_checks_distinguish_delegation_from_raw_reads() {
    let vod = "root/vod.rs";
    assert!(
        violations(
            vod,
            "fn source() { Runtime::vod_source_import(p, k, enabled, activity).into() }"
        )
        .is_empty()
    );
    assert_eq!(
        violations(vod, "fn source() { p.movies_failed.or(p.series_failed) }").len(),
        2
    );
    assert_eq!(
        violations(vod, "fn source() { p.kind != SourceKind::M3u }").len(),
        1
    );
    let browse = "playback/browse_playback.rs";
    assert!(
        violations(
            browse,
            "fn policy() { Policy::for_surface(s, host, surface) }"
        )
        .is_empty()
    );
    assert_eq!(
        violations(
            browse,
            "fn delay() { s.duration_ms(keys::SWITCH_DELAY, at) }"
        )
        .len(),
        1
    );
    assert_eq!(
        violations(browse, "fn autoplay_supported(host: Host) -> bool { true }").len(),
        1
    );
    let remote_map = "shell/keymap.rs";
    assert!(
        violations(
            remote_map,
            "fn action() { remap::has_play_pause_override(bindings, context, key, press) }"
        )
        .is_empty()
    );
    let raw_remote_rule =
        "fn effective() { bindings.filter(|b| strip || b.action != Action::ShowRecent) }";
    assert_eq!(violations(remote_map, raw_remote_rule).len(), 1);
    assert!(violations("stores/remote_editor.rs", raw_remote_rule).is_empty());
    let menu = "stores/menu.rs";
    let cast = "stores/cast.rs";
    let consumer = "playback/example.rs";
    let read = "fn block_reading() { schedule.channel_block(row); }";
    assert!(violations(menu, read).is_empty());
    assert!(violations("stores/sports/tests.rs", read).is_empty());
    assert!(violations("playback/example_tests.rs", read).is_empty());
    assert_eq!(violations(consumer, read).len(), 1);
    let qualified = "fn play() { Schedule::channel_block(schedule, row); }";
    assert_eq!(violations(consumer, qualified).len(), 1);
    assert_eq!(
        violations(menu, &read.replace("block_reading", "play")).len(),
        1
    );
    assert_eq!(
        violations(
            menu,
            "fn block_reading() { s.channel_block(a); s.channel_block(b); }"
        )
        .len(),
        1
    );
    let raw = "fn restriction_now() { iptv_presentation::cast::local_playback_restriction(r, b) }";
    assert!(violations(cast, raw).is_empty());
    let imported = "use iptv_presentation::cast::local_playback_restriction;
        fn restriction_now() { local_playback_restriction(r, b) }";
    assert!(violations(cast, imported).is_empty());
    assert_eq!(violations(consumer, imported).len(), 1);
    let alias = "use iptv_presentation::cast::local_playback_restriction as check;";
    assert_eq!(violations(consumer, alias).len(), 1);
    assert_eq!(violations(consumer, raw).len(), 1);
    assert_eq!(
        violations(
            consumer,
            "use iptv_presentation::cast::{local_playback_restriction as check};"
        )
        .len(),
        1
    );
    let pointer =
        "fn use_rule() { let rule = iptv_presentation::cast::local_playback_restriction; }";
    assert_eq!(violations(consumer, pointer).len(), 1);
    let delegated = r#"
        // s.channel_block(row)
        fn allowed() { s.playback_eligibility(row); store.local_playback_restriction(false); }
        fn via_type() { CastStore::local_playback_restriction(store, false); }
        fn query() { crate::root::cast::local_playback_restriction(ui); }
        const LABEL: &str = "channel_block";
        #[cfg(test)]
        mod tests { fn raw() { s.channel_block(row); } }
    "#;
    assert!(violations(consumer, delegated).is_empty());
}

/// Files that read what is playing through the player store's
/// `PlayingKind` (`stores/player.rs`) and must not rebuild it.
const PLAYING_KIND_CONSUMERS: &[&str] = &[
    "stores/play_bar.rs",
    "stores/panels.rs",
    "playback/play_bar.rs",
    "playback/play_bar/",
    "playback/player_panels.rs",
    "playback/player_panels/",
    "playback/player_keys.rs",
];

fn playing_kind_violations(file: &str, source: &str) -> Vec<String> {
    if !PLAYING_KIND_CONSUMERS
        .iter()
        .any(|scope| file == *scope || (scope.ends_with('/') && file.starts_with(scope)))
    {
        return Vec::new();
    }
    let production = shipped(source);
    let tokens = rust_tokens(&production);
    let functions = fn_items(&tokens);
    let mut problems = Vec::new();
    for (i, &name) in tokens.iter().enumerate() {
        let previous = i.checked_sub(1).and_then(|j| tokens.get(j)).copied();
        let before_previous = i.checked_sub(2).and_then(|j| tokens.get(j)).copied();
        let raw = match (name, previous, before_previous) {
            // The removed hooks and the raw on-demand signals.
            ("on_demand_active" | "vod_active", _, _) => true,
            ("vod" | "recorded", Some("."), _) => true,
            ("active", Some("::"), Some("on_demand")) => true,
            // Classifying by the guide position instead of the kind.
            ("Live" | "CatchUp", Some("::"), Some("Playback")) => true,
            _ => false,
        };
        if !raw {
            continue;
        }
        let caller = functions
            .iter()
            .rev()
            .find(|f| (f.body.0..f.body.1).contains(&i))
            .map_or("<module>", |f| f.name);
        // Which program is on screen while a zap waits to tune is the next
        // step (`on_screen`), not yet owned by the player store.
        let allowed = matches!(
            (file, caller, name),
            ("playback/play_bar/progress.rs", "program", "Live")
                | ("playback/player_panels/card.rs", "current_listing", "Live")
        );
        if !allowed {
            problems.push(format!(
                "{file}::{caller} reads {name} directly, ask the player store's PlayingKind"
            ));
        }
    }
    problems
}

#[test]
fn playback_consumers_read_the_player_classification() {
    let (root, files) = app_sources();
    let mut problems = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        problems.extend(playing_kind_violations(&file_name(&root, &file), &source));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn playing_kind_check_distinguishes_the_owner_from_raw_reads() {
    let bar = "playback/play_bar/info.rs";
    let elsewhere = "root/live_tune.rs";
    for raw in [
        "fn f() { (hooks.on_demand_active)(); }",
        "fn f() { player.vod.with(Option::is_some); }",
        "fn f() { p.recorded.get(); }",
        "fn f() { crate::playback::on_demand::active(owner); }",
        "fn f() { playback == Playback::Live; }",
        "fn f() { matches!(p, Playback::CatchUp { .. }); }",
    ] {
        assert_eq!(playing_kind_violations(bar, raw).len(), 1, "{raw}");
        assert!(playing_kind_violations(elsewhere, raw).is_empty(), "{raw}");
    }
    let owned = r#"
        fn f() { (hooks.playing_kind)().is_replay(); kind == PlayingKind::CatchUp; }
        #[cfg(test)]
        mod tests { fn raw() { playback_kind.set(Playback::Live); } }
    "#;
    assert!(playing_kind_violations(bar, owned).is_empty());
    let on_screen = "fn program() { if (hooks.playback_kind)() == Playback::Live {} }";
    assert!(playing_kind_violations("playback/play_bar/progress.rs", on_screen).is_empty());
    assert_eq!(playing_kind_violations(bar, on_screen).len(), 1);
}

/// Score privacy is one decision, `root::sports_watch::score_privacy`, and its
/// label projections in `kit::listing_labels`. Callers pass the decision on;
/// they do not test its parts or re-ask its replay half.
fn score_privacy_violations(file: &str, source: &str) -> Vec<String> {
    if file.ends_with("/tests.rs")
        || file.ends_with("_tests.rs")
        || matches!(file, "kit/listing_labels.rs" | "root/sports_watch.rs")
    {
        return Vec::new();
    }
    let production = shipped(source);
    let tokens = rust_tokens(&production);
    let functions = fn_items(&tokens);
    let mut problems = Vec::new();
    for (i, &name) in tokens.iter().enumerate() {
        let previous = i.checked_sub(1).and_then(|j| tokens.get(j)).copied();
        let advice = match (name, previous) {
            (_, Some("fn")) => continue,
            ("hides_playback" | "hides_history" | "playback_title_visible", Some(".")) => {
                "use a kit::listing_labels projection"
            }
            ("replay_protects_scores" | "live_score_privacy" | "score_safe_listing", _) => {
                "ask root::sports_watch for the whole decision"
            }
            // The hub's facts: read once, in `SportsStore::hub_facts` and
            // `event_facts`, and passed to the table in
            // `iptv_presentation::sports::score_privacy`.
            ("hide_playback_results" | "replay_event" | "replay_shields", _) => {
                "read the hub's facts through SportsStore::hub_facts or event_facts"
            }
            _ => continue,
        };
        let caller = functions
            .iter()
            .rev()
            .find(|f| (f.body.0..f.body.1).contains(&i))
            .map_or("<module>", |f| f.name);
        // Details is an action-time recheck of the replay half alone: a
        // protected replay opens no programme details whatever the session
        // shows.
        let allowed = matches!(
            (name, file, caller),
            ("replay_protects_scores", "root/play_bar.rs", "details")
        ) || (matches!(name, "hide_playback_results" | "replay_event")
            && match file {
                // The hooks' declaration, their defaults and the two readers.
                "stores/sports.rs" => {
                    matches!(caller, "hub_facts" | "event_facts" | "default" | "<module>")
                }
                // The hooks' wiring in the window.
                "root/sports.rs" => true,
                _ => false,
            });
        if !allowed {
            problems.push(format!("{file}::{caller} uses {name} directly, {advice}"));
        }
    }
    problems
}

#[test]
fn score_privacy_stays_with_its_owner() {
    let (root, files) = app_sources();
    let mut problems = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        problems.extend(score_privacy_violations(&file_name(&root, &file), &source));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn score_privacy_check_distinguishes_delegation_from_assembly() {
    let consumer = "playback/example.rs";
    let assembled = "fn title() { if privacy.hides_playback() && looks_scored(&n) {} }";
    assert_eq!(score_privacy_violations(consumer, assembled).len(), 1);
    let history = "fn rows() { if privacy.hides_history() { x } }";
    assert_eq!(score_privacy_violations(consumer, history).len(), 1);
    let replay = "fn hook() { !visible(ui) && super::sports_watch::replay_protects_scores(ui) }";
    assert_eq!(score_privacy_violations("root/sports.rs", replay).len(), 1);
    let live = "fn title() { crate::root::sports_watch::live_score_privacy(ui) }";
    assert_eq!(score_privacy_violations(consumer, live).len(), 1);
    let details = "fn details() { crate::root::sports_watch::replay_protects_scores(ui) }";
    assert!(score_privacy_violations("root/play_bar.rs", details).is_empty());
    assert_eq!(
        score_privacy_violations("root/play_bar.rs", &details.replace("details", "show")).len(),
        1
    );
    let hub = "fn feed_label() { if (hooks.hide_playback_results)() && (hooks.replay_event)().is_none() {} }";
    assert_eq!(
        score_privacy_violations("stores/sports/options/panel.rs", hub).len(),
        2
    );
    assert_eq!(
        score_privacy_violations("screens/sports_view.rs", hub).len(),
        2
    );
    let reader = "fn hub_facts() { ((hooks.hide_playback_results)(), (hooks.replay_event)()) }";
    assert!(score_privacy_violations("stores/sports.rs", reader).is_empty());
    assert_eq!(
        score_privacy_violations(
            "stores/sports.rs",
            &reader.replace("hub_facts", "scores_for")
        )
        .len(),
        2
    );
    let delegated = r#"
        // privacy.hides_playback()
        fn name() { listing_labels::compact_channel_name(n, privacy) }
        fn hook() { sports_watch::game_panel_hides_results(ui) }
        const LABEL: &str = "hides_history";
        #[cfg(test)]
        mod tests { fn raw() { privacy.hides_playback(); } }
    "#;
    assert!(score_privacy_violations(consumer, delegated).is_empty());
    for owner in ["kit/listing_labels.rs", "root/sports_watch.rs"] {
        assert!(score_privacy_violations(owner, assembled).is_empty());
    }
}

/// The score-privacy answer is sealed in `iptv_presentation::sports::score_privacy`
/// (no public constructor, no `From`): shipped app code gets one only by asking
/// the decision. This is the app's half of that lock (the compiler holds the
/// struct's field; the module's own test holds the one construction site).
fn score_privacy_constructions(file: &str, source: &str) -> Vec<String> {
    if file.ends_with("/tests.rs") || file.ends_with("_tests.rs") {
        return Vec::new();
    }
    let production = shipped(source);
    let mut problems = Vec::new();
    for pattern in [
        "ScorePrivacy::default",
        "ScorePrivacy::from",
        "Privacy::default",
        "Privacy::from",
        "Default::default() as",
        // Spelled as a trait path, or through an alias or a derived default.
        "Privacy as Default",
        "Privacy as From",
        "Privacy>::default",
        "Privacy>::from",
    ] {
        for (at, _) in production.match_indices(pattern) {
            // `Privacy::default` also matches inside `ScorePrivacy::default`.
            if pattern.starts_with("Privacy::") && production[..at].ends_with("Score") {
                continue;
            }
            problems.push(format!(
                "{file} makes a score-privacy answer with {pattern}"
            ));
        }
    }
    // The test-only visible answer is for the stores' fakes and tests.
    if production.contains("visible_privacy_for_tests")
        && file != "root/sports_watch.rs"
        && !file.contains("stores/fakes/")
    {
        problems.push(format!("{file} uses the test-only visible privacy"));
    }
    // Only the window's decision asks the table, and only the kit's label
    // projection asks for the no-context answer.
    for (pattern, owner) in [
        ("window_privacy(", "root/sports_watch.rs"),
        ("without_sports_context(", "kit/listing_labels.rs"),
    ] {
        let called = production
            .match_indices(pattern)
            .any(|(at, _)| !production[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_'));
        if file != owner && called {
            problems.push(format!("{file} asks {pattern} outside {owner}"));
        }
    }
    problems
}

#[test]
fn score_privacy_answers_come_only_from_the_decision() {
    let (root, files) = app_sources();
    let mut problems = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        problems.extend(score_privacy_constructions(
            &file_name(&root, &file),
            &source,
        ));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn score_privacy_construction_check_catches_a_new_site() {
    let other = "playback/example.rs";
    for made_up in [
        "fn f() -> ScorePrivacy { ScorePrivacy::default() }",
        "fn f() -> Privacy { Privacy::default() }",
        "fn f() -> ScorePrivacy { ScorePrivacy::from(p) }",
        "fn f() { let p = window_privacy(&facts); }",
        "fn f() { let p = without_sports_context(); }",
        // p1E's sites: a trait-path default, and a test-only helper in shipped code.
        "fn f() -> ScorePrivacy { <ScorePrivacy as Default>::default() }",
        "fn f() -> ScorePrivacy { <Privacy as From<u8>>::from(1) }",
        "fn f() { let p = visible_privacy_for_tests(); }",
    ] {
        assert_eq!(
            score_privacy_constructions(other, made_up).len(),
            1,
            "{made_up}"
        );
    }
    assert!(
        score_privacy_constructions(
            "root/sports_watch.rs",
            "fn score_privacy() { window_privacy(&facts) }"
        )
        .is_empty()
    );
    assert!(
        score_privacy_constructions(
            "kit/listing_labels.rs",
            "fn f() { without_sports_context() }"
        )
        .is_empty()
    );
    assert!(
        score_privacy_constructions(other, "fn provide_window_privacy(f: F) {}").is_empty(),
        "a longer name that ends the same is not the decision"
    );
    let tests_only = r#"
        #[cfg(test)]
        mod tests { fn f() { ScorePrivacy::default(); } }
    "#;
    assert!(score_privacy_constructions(other, tests_only).is_empty());
}

/// How a channel's or group's block reads (blocked, unblocked, "blocked by
/// group") and what toggling it does are `iptv_core::organization::
/// BlockReading`. A file reads the raw `Block` only where it hands the
/// block to that function: the menu's `block_reading` and the editor's
/// `block_state`.
fn block_reading_violations(file: &str, source: &str) -> Vec<String> {
    if file.ends_with("/tests.rs") || file.ends_with("_tests.rs") {
        return Vec::new();
    }
    let production = shipped(source);
    let tokens = rust_tokens(&production);
    let functions = fn_items(&tokens);
    let mut problems = Vec::new();
    // A glob import would let `Group` be read without the spelled `Block::`.
    if tokens.windows(3).any(|w| w == ["Block", "::", "*"]) {
        problems.push(format!(
            "{file} imports Block::*, ask iptv_core::organization::BlockReading"
        ));
    }
    for (i, &name) in tokens.iter().enumerate() {
        if !matches!(name, "None" | "Channel" | "Group")
            || i < 2
            || tokens[i - 1] != "::"
            || tokens[i - 2] != "Block"
        {
            continue;
        }
        let caller = functions
            .iter()
            .rev()
            .find(|f| (f.body.0..f.body.1).contains(&i))
            .map_or("<module>", |f| f.name);
        let allowed = matches!(
            (file, caller),
            ("stores/menu.rs", "block_reading") | ("stores/organization.rs", "block_state")
        );
        if !allowed {
            problems.push(format!(
                "{file}::{caller} reads Block::{name} directly, ask iptv_core::organization::BlockReading"
            ));
        }
    }
    problems
}

#[test]
fn a_block_is_read_through_block_reading() {
    let (root, files) = app_sources();
    let mut problems = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        problems.extend(block_reading_violations(&file_name(&root, &file), &source));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn block_reading_check_distinguishes_the_readers_from_a_copy() {
    let copy = "fn status(b: Block) { if b == Block::Group { x } }";
    assert_eq!(
        block_reading_violations("library_ui/organization_view.rs", copy).len(),
        1
    );
    let channel = "fn f(b: Block) { match b { Block::None => 1, Block::Channel => 2, _ => 3 } }";
    assert_eq!(
        block_reading_violations("stores/play_bar.rs", channel).len(),
        2
    );
    let reader = "fn block_reading() { schedule.channel_block(ch) == Block::Group }";
    assert!(block_reading_violations("stores/menu.rs", reader).is_empty());
    assert_eq!(
        block_reading_violations("stores/menu.rs", &reader.replace("block_reading", "labels"))
            .len(),
        1
    );
    let glob = "use iptv_core::organization::Block::*;";
    assert_eq!(
        block_reading_violations("library_ui/organization_view.rs", glob).len(),
        1
    );
    let state = "fn block_state() { Block::None }";
    assert!(block_reading_violations("stores/organization.rs", state).is_empty());
    assert_eq!(block_reading_violations("stores/menu.rs", state).len(), 1);
    let shipped_only = r#"
        fn f() { BlockReading::of(kind, state).toggle() }
        // Block::Group
        const LABEL: &str = "Block::Group";
        #[cfg(test)]
        mod tests { fn raw() { Block::Group; } }
    "#;
    assert!(block_reading_violations("stores/organization.rs", shipped_only).is_empty());
}

/// Cast's raw facts a file must not read: Cast answers through
/// `CastStore::destination` (the play bar's Cast and AirPlay buttons) and
/// `CastStore::transport_owner` (who answers the transport keys).
fn raw_cast_reads(file: &str, source: &str) -> Vec<String> {
    // Names the play bar once used for its five Cast hooks. Each is unique to
    // Cast, so any use is flagged: a field declaration, an initializer or a
    // read through `hooks.`.
    const REMOVED_HOOKS: &[&str] = &[
        "cast_airplay_beside_cast",
        "cast_airplay_in_use",
        "cast_is_remote",
        "cast_picker_open",
        "chooser_is_cast",
    ];
    let (raw, hooks): (&[&str], &[&str]) = if file == "shell/input/player_actions.rs" {
        (&["is_remote", "is_busy"], &[])
    } else if file == "playback/play_bar.rs"
        || file.starts_with("playback/play_bar/")
        || file == "stores/play_bar.rs"
    {
        (
            &[
                "airplay_beside_cast",
                "airplay_in_use",
                "is_remote",
                "picker_open",
            ],
            REMOVED_HOOKS,
        )
    } else if file == "root/play_bar.rs" {
        // Root still asks `is_remote` for which controls are offered and their
        // ranking, and `picker_open` to hold the bar under a popup.
        (&["airplay_beside_cast", "airplay_in_use"], REMOVED_HOOKS)
    } else {
        return Vec::new();
    };
    let production = shipped(source);
    let tokens = rust_tokens(&production);
    tokens
        .iter()
        .enumerate()
        .filter(|(i, name)| {
            hooks.contains(name)
                || (raw.contains(name)
                    && i.checked_sub(1)
                        .is_some_and(|j| matches!(tokens[j], "." | "::")))
        })
        .map(|(_, name)| format!("{file} reads Cast's {name}, ask CastStore instead"))
        .collect()
}

#[test]
fn cast_answers_its_button_and_transport_questions() {
    let (root, files) = app_sources();
    let mut problems = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        problems.extend(raw_cast_reads(&file_name(&root, &file), &source));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn raw_cast_reads_flag_the_facts_and_pass_the_decision() {
    let raw = "fn lit(store: CastStore) -> bool { store.is_remote() && !store.airplay_in_use() }";
    assert_eq!(raw_cast_reads("playback/play_bar.rs", raw).len(), 2);
    assert_eq!(
        raw_cast_reads(
            "shell/input/player_actions.rs",
            "fn s(c: CastStore) -> bool { c.is_busy() }"
        )
        .len(),
        1
    );
    let asked = "fn lit(store: CastStore) -> bool { store.destination(CastButton::Cast).active }";
    assert!(raw_cast_reads("playback/play_bar.rs", asked).is_empty());
    assert!(raw_cast_reads("stores/cast.rs", raw).is_empty());
    // The hook shapes the play bar had before Cast answered: a read through
    // `hooks.`, a field declaration and an initializer.
    let hook_read = "fn lit(hooks: &PlayBarHooks) -> bool { (hooks.cast_is_remote)() }";
    assert_eq!(raw_cast_reads("playback/play_bar.rs", hook_read).len(), 1);
    let declared =
        "pub(crate) struct PlayBarHooks { pub(crate) cast_picker_open: Rc<dyn Fn() -> bool> }";
    assert_eq!(raw_cast_reads("stores/play_bar.rs", declared).len(), 1);
    let initialized = "fn hooks() { PlayBarHooks { chooser_is_cast: Rc::new(|| false) } }";
    assert_eq!(raw_cast_reads("root/play_bar.rs", initialized).len(), 1);
    // Root may still ask which controls are offered.
    let offered = "fn offered(owner: Owner) -> bool { crate::root::cast::is_remote(owner) }";
    assert!(raw_cast_reads("root/play_bar.rs", offered).is_empty());
}

/// The function that may take a new cast intent and cancel the native cast
/// itself: `play_here`. The fake port repeats the runtime's operation, but
/// `stores/fakes` is not scanned.
///
/// `play_here` is a different operation: it hands playback back to this
/// device while a cast is connecting. It cancels the Cast resolution first
/// and, on a remote receiver, keeps the current ticket (`cast_intent()`)
/// instead of taking a new one, because the local start must wait for the
/// remote session's stop; only on a local receiver does it take a new ticket
/// and cancel the native cast. Its effects on both branches are pinned by
/// `play_here_on_a_remote_receiver_keeps_the_ticket_and_skips_the_native_cast`
/// and `play_here_on_a_local_receiver_takes_a_new_ticket_and_cancels_the_native_cast`
/// (`stores/cast.rs`).
fn pending_cast_steps_allowed(file: &str, caller: &str) -> bool {
    matches!((file, caller), ("stores/cast.rs", "play_here"))
}

fn pending_cast_violations(file: &str, source: &str) -> Vec<String> {
    if !source.contains("next_cast_intent") || !source.contains("cancel_pending_native_cast") {
        return Vec::new();
    }
    let production = shipped(source);
    let tokens = rust_tokens(&production);
    fn_items(&tokens)
        .into_iter()
        .filter(|f| {
            let body = &tokens[f.body.0..f.body.1];
            body.contains(&"next_cast_intent") && body.contains(&"cancel_pending_native_cast")
        })
        .filter(|f| !pending_cast_steps_allowed(file, f.name))
        .map(|f| {
            format!(
                "{file}::{} retires a pending cast request step by step, call cancel_pending_cast",
                f.name
            )
        })
        .collect()
}

#[test]
fn a_pending_cast_request_is_retired_by_one_operation() {
    let (root, files) = app_sources();
    let mut problems = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        problems.extend(pending_cast_violations(&file_name(&root, &file), &source));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn pending_cast_check_distinguishes_the_operation_from_its_steps() {
    let steps = "fn stop() { r.next_cast_intent(); r.cancel_stream_resolution(c); r.cancel_pending_native_cast(); }";
    assert_eq!(
        pending_cast_violations("playback/example.rs", steps).len(),
        1
    );
    assert!(
        pending_cast_violations("stores/cast.rs", &steps.replace("stop", "play_here")).is_empty()
    );
    assert_eq!(pending_cast_violations("stores/cast.rs", steps).len(), 1);
    let operation = "fn stop() { r.cancel_pending_cast(); }
        fn admit() { let t = r.next_cast_intent(); }
        fn flush() { r.cancel_pending_native_cast(); }
        #[cfg(test)]
        mod tests { fn raw() { r.next_cast_intent(); r.cancel_pending_native_cast(); } }";
    assert!(pending_cast_violations("playback/example.rs", operation).is_empty());
}
