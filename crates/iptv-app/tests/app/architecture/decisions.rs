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
            (
                "channel_block",
                "stores/menu.rs",
                "directly_blocked" | "dispatch"
            ) | (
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
    let read = "fn dispatch() { schedule.channel_block(row); }";
    assert!(violations(menu, read).is_empty());
    assert!(violations("stores/sports/tests.rs", read).is_empty());
    assert!(violations("playback/example_tests.rs", read).is_empty());
    assert_eq!(violations(consumer, read).len(), 1);
    let qualified = "fn play() { Schedule::channel_block(schedule, row); }";
    assert_eq!(violations(consumer, qualified).len(), 1);
    assert_eq!(violations(menu, &read.replace("dispatch", "play")).len(), 1);
    assert_eq!(
        violations(
            menu,
            "fn dispatch() { s.channel_block(a); s.channel_block(b); }"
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
