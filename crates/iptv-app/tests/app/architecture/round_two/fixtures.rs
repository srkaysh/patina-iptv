use std::collections::BTreeMap;

use super::{measure, scan::Scan, source::Source};

fn fixture(rows: &[(&str, &str, &str)]) -> Vec<Source> {
    let mut found = vec![
        Source::parse(
            "stores/player.rs",
            "player",
            "struct PlayerStore; struct PlayerFacts { playing: Fact<bool> }",
        ),
        Source::parse("stores/guide.rs", "guide", "struct GuideStore;"),
        Source::parse(
            "stores/window.rs",
            "window",
            "struct WindowStores { player: Option<PlayerStore>, guide: Option<GuideStore> }
             struct MainStores { player: PlayerStore, guide: GuideStore }
             enum WindowSet { Main(MainStores) }",
        ),
        Source::parse(
            "root/player.rs",
            "player",
            r#"
                fn store(owner: Owner) -> Option<PlayerStore> {
                    WindowStores::of(owner).player
                }
                pub fn pause(owner: Owner) {
                    if let Some(store) = store(owner) { store.pause(); }
                }
                pub fn playing(owner: Owner) -> bool {
                    store(owner).is_some_and(|store| store.playing())
                }
            "#,
        ),
    ];
    found.extend(
        rows.iter()
            .map(|(file, owner, code)| Source::parse(file, owner, code)),
    );
    found
}

fn crossings(rows: &[(&str, &str, &str)]) -> Vec<String> {
    Scan::new(&fixture(rows)).crossings(&BTreeMap::new()).rows()
}

#[test]
fn a_forwarder_and_a_direct_call_have_the_same_record() {
    let routed = crossings(&[(
        "screens/pilot.rs",
        "pilot",
        "use crate::root::player as commands; fn next(ui: Owner) { commands::pause(ui); }",
    )]);
    assert_eq!(routed, ["pilot\tplayer\tpause\tmethod"]);
    let direct = crossings(&[(
        "screens/pilot.rs",
        "pilot",
        r#"
            use crate::stores::window::WindowStores as Set;
            fn next(ui: Owner) {
                let windows = Set::of(ui);
                let Some(player) = windows.player else { return };
                let transit = &player;
                transit.pause();
                { let transit = unrelated(); transit.incorrect(); }
                transit.pause();
            }
        "#,
    )]);
    assert_eq!(direct, routed);
    let typed = crossings(&[(
        "screens/pilot.rs",
        "pilot",
        r#"
            use crate::stores::window::WindowSet as Set;
            fn next(ui: Owner) {
                if let Some(player) = ui.run(Set::lookup).player() {
                    player.pause();
                }
            }
        "#,
    )]);
    assert_eq!(typed, routed);
}

#[test]
fn typed_parameters_option_closures_and_simple_bindings_resolve_methods() {
    let result = crossings(&[(
        "screens/pilot.rs",
        "pilot",
        r#"
            use crate::stores::player::PlayerStore as Playback;
            fn next(known: &Playback, maybe: Option<Playback>, other: Foreign) {
                Playback::pause(known);
                maybe.map(|store| store.playing());
                let known: &Foreign = &other;
                known.ignored();
            }
        "#,
    )]);
    assert_eq!(
        result,
        [
            "pilot\tplayer\tpause\tmethod",
            "pilot\tplayer\tplaying\tmethod"
        ]
    );
}

#[test]
fn a_callback_has_the_identity_of_its_foreign_operation() {
    let result = crossings(&[
        (
            "stores/pilot.rs",
            "pilot",
            "struct PilotHooks { paused: Rc<dyn Fn() -> bool> }",
        ),
        (
            "root/pilot.rs",
            "pilot",
            "fn build(owner: Owner) { PilotHooks { paused: Rc::new(move || crate::root::player::playing(owner)) }; }",
        ),
        (
            "screens/pilot.rs",
            "pilot",
            "fn next(store: PlayerStore) { store.playing(); }",
        ),
    ]);
    assert_eq!(result, ["pilot\tplayer\tplaying\tcallback"]);
}

#[test]
fn callback_tuple_and_local_struct_fields_are_separate_records() {
    for shape in [
        "(player.playing(), guide.focus())",
        "Pair { playing: player.playing(), focus: guide.focus() }",
    ] {
        let build = format!(
            "fn build(player: PlayerStore, guide: GuideStore) {{ PilotHooks {{ snapshot: Rc::new(move || {shape}) }}; }}"
        );
        let result = crossings(&[
            (
                "stores/pilot.rs",
                "pilot",
                "struct PilotHooks { snapshot: Rc<dyn Fn() -> Pair> } struct Pair { playing: bool, focus: usize }",
            ),
            ("root/pilot.rs", "pilot", &build),
        ]);
        assert_eq!(
            result,
            [
                "pilot\tguide\tfocus\treturn-value",
                "pilot\tplayer\tplaying\treturn-value"
            ],
            "{shape}"
        );
    }
}

#[test]
fn callback_closure_body_and_foreign_return_type_keep_actual_operations() {
    let result = crossings(&[
        (
            "stores/pilot.rs",
            "pilot",
            "struct PilotHooks { allowed: Rc<dyn Fn() -> iptv_core::Tracks> }",
        ),
        (
            "root/pilot.rs",
            "pilot",
            r#"
                fn build(player: PlayerStore, guide: GuideStore) {
                    PilotHooks { allowed: Rc::new(move || {
                        let focus = guide.focus();
                        player.tracks(focus)
                    }) };
                }
            "#,
        ),
    ]);
    assert_eq!(
        result,
        [
            "pilot\tguide\tfocus\tclosure-body",
            "pilot\tplayer\ttracks\tclosure-body"
        ]
    );
}

#[test]
fn callback_enum_counts_only_variants_named_by_the_consumer() {
    let build = r#"
        fn build(player: PlayerStore) {
            PilotHooks { prompt: Rc::new(move |action| player.dispatch(action)) };
        }
    "#;
    let result = crossings(&[
        (
            "stores/pilot.rs",
            "pilot",
            r#"
            type Dispatch = Rc<dyn Fn(Action)>;
            enum Action { Open, Close, Unused }
            struct PilotHooks { prompt: Dispatch }
            fn open(hooks: PilotHooks) { (hooks.prompt)(Action::Open); }
            fn close(hooks: PilotHooks) { (hooks.prompt)(Action::Close); }
        "#,
        ),
        ("root/pilot.rs", "pilot", build),
    ]);
    assert_eq!(
        result,
        [
            "pilot\tplayer\tPilotHooks::prompt::Close\tenum-variant",
            "pilot\tplayer\tPilotHooks::prompt::Open\tenum-variant",
        ]
    );
    let opaque = crossings(&[
        (
            "stores/pilot.rs",
            "pilot",
            r#"
            enum Action { Open, Close }
            struct PilotHooks { prompt: Rc<dyn Fn(Action)> }
            fn pass(hooks: PilotHooks, value: Action) { (hooks.prompt)(value); }
        "#,
        ),
        ("root/pilot.rs", "pilot", build),
    ]);
    assert_eq!(opaque, ["pilot\tplayer\tdispatch\tcallback"]);
}

#[test]
fn closures_and_foreign_values_passed_as_store_arguments_are_charged_to_the_store() {
    let result = crossings(&[(
        "root/pilot.rs",
        "pilot",
        r#"
            fn build(player: PlayerStore, guide: GuideStore) {
                guide.enforce(|channel| player.allowed(channel));
                GuideStore::configure(guide, player.playing());
            }
        "#,
    )]);
    assert_eq!(
        result,
        [
            "guide\tplayer\tallowed\targument",
            "guide\tplayer\tplaying\targument"
        ]
    );
}

#[test]
fn an_effect_and_a_fact_keep_their_input_owners() {
    let result = crossings(&[(
        "root/pilot.rs",
        "pilot",
        r#"
            fn wire(player: PlayerStore, facts: PlayerFacts, guide: GuideStore) {
                effect(move || {
                    let current = player.playing();
                    guide.set_playing(current);
                });
                guide.set_available(facts.playing.get_untracked());
            }
        "#,
    )]);
    // The direct argument supplies the same value as the effect. The
    // closest applicable route follows the numbered evidence order.
    assert_eq!(result, ["guide\tplayer\tplaying\targument"]);
    let result = crossings(&[(
        "stores/guide/new_page.rs",
        "guide",
        "fn draw(facts: PlayerFacts) { let _ = facts.playing.get_untracked(); }",
    )]);
    assert_eq!(result, ["guide\tplayer\tplaying\tfact"]);
    let result = crossings(&[(
        "root/pilot.rs",
        "pilot",
        "fn wire(player: PlayerStore, guide: GuideStore) { effect(move || { let value = player.playing(); guide.set_playing(value); }); }",
    )]);
    assert_eq!(result, ["guide\tplayer\tplaying\teffect"]);
}

#[test]
fn workflows_stay_as_one_dependency_of_the_caller() {
    let result = crossings(&[
        (
            "root/pilot.rs",
            "pilot",
            r#"
            pub fn play(player: PlayerStore, guide: GuideStore) {
                player.start();
                guide.focus();
            }
        "#,
        ),
        (
            "shell/input.rs",
            "shell",
            r#"
            fn next(player: PlayerStore, guide: GuideStore) {
                crate::root::pilot::play(player, guide);
            }
        "#,
        ),
    ]);
    assert_eq!(result, ["shell\tpilot\tplay\tworkflow"]);
}

#[test]
fn reexports_preserve_the_identity_of_a_forwarded_operation() {
    let result = crossings(&[
        (
            "lib.rs",
            "crate",
            "pub use crate::wiring::navigation::stop_preview;",
        ),
        (
            "wiring/navigation.rs",
            "navigation",
            "pub(crate) use crate::root::player::{pause as stop_preview, playing};",
        ),
        (
            "playback/controls.rs",
            "playback",
            "fn press(owner: Owner) { use crate::stop_preview; stop_preview(owner); crate::wiring::navigation::playing(owner); }",
        ),
    ]);
    assert_eq!(
        result,
        [
            "playback\tplayer\tpause\tmethod",
            "playback\tplayer\tplaying\tmethod"
        ]
    );
}

#[test]
fn ingress_arms_are_distinct_consumers() {
    let result = crossings(&[(
        "wiring/runtime_events.rs",
        "wiring",
        r#"
            fn apply(owner: Owner, player: PlayerStore, event: RuntimeEvent) {
                trace(owner);
                let player = player;
                match event {
                    RuntimeEvent::Ready => player.pause(),
                    RuntimeEvent::Busy(_) => projected(owner),
                }
            }
            fn projected(owner: Owner) {
                let _ = crate::root::player::playing(owner);
            }
        "#,
    )]);
    assert_eq!(
        result,
        [
            "event::Busy\tplayer\tplaying\tmethod",
            "event::Ready\tplayer\tpause\tmethod"
        ]
    );
}

#[test]
fn unknown_owner_evidence_remains_visible() {
    let result = crossings(&[(
        "stores/pilot.rs",
        "pilot",
        "struct PilotHooks { prompt: Rc<dyn Fn()> }",
    )]);
    assert_eq!(result, ["pilot\tunresolved\tPilotHooks::prompt\tcallback"]);
}

#[test]
fn metrics_count_source_sites_and_distinguish_test_tiers() {
    let sources = fixture(&[
        (
            "shell/app.rs",
            "shell",
            r#"
            use crate::screens::pilot as page;
            fn layout() {
                effect(|| { page::screen(); });
                register_view();
                view().on_press(|| {});
                let _ = Overlay::Pilot;
                let _ = Overlay::Pilot;
            }
        "#,
        ),
        (
            "kit/overlay.rs",
            "kit",
            "fn default() { let _ = Overlay::Pilot; }",
        ),
        (
            "stores/pilot.rs",
            "pilot",
            r#"
            trait PilotPort { fn read(&self); fn write(&self); }
            #[cfg(test)] mod tests { struct FakePort; #[test] fn store_case() {} }
        "#,
        ),
        ("root/other.rs", "other", "#[test] fn root_case() {}"),
    ]);
    let tests = [
        Source::parse(
            "tests/app/pilot.rs",
            "test",
            "fn open() { mount_page_state(value); } fn through_helper() { open(); } #[test] fn page_case() { through_helper(); }",
        ),
        Source::parse(
            "tests/app/journey.rs",
            "test",
            "#[test] fn real_app() { let app = isolated!(); }",
        ),
    ];
    let scan = Scan::new(&sources);
    assert_eq!(
        measure::screen_rows(&scan),
        [
            "Overlay::Pilot\tshell/app.rs\t2",
            "screens::pilot\tshell/app.rs\t1",
        ]
    );
    assert_eq!(
        measure::port_rows(&sources),
        ["pilot\tread", "pilot\twrite"]
    );
    assert_eq!(
        measure::wiring_rows(&scan),
        [
            "effect\tshell/app.rs\tlayout\t1",
            "registration\tshell/app.rs\tlayout\t2",
        ]
    );
    assert_eq!(
        measure::test_rows(&sources, &tests),
        [
            "fake-store\tstores/pilot.rs\ttests::store_case",
            "page\ttests/app/pilot.rs\tpage_case",
            "scenario\ttests/app/journey.rs\treal_app",
            "workflow\troot/other.rs\troot_case",
        ]
    );
}

#[test]
fn registering_a_disposer_counts_once_and_independent_cleanup_counts() {
    let sources = fixture(&[(
        "shell/app.rs",
        "shell",
        r#"
            fn register_root() {
                cleanup(host::register_host_stop(owner));
                cleanup(|| cancel_root_work());
                mount_cleanup(host.register_shell_sink());
                mount_cleanup(move || host.unregister_other_sink());
            }
        "#,
    )]);
    assert_eq!(
        measure::wiring_rows(&Scan::new(&sources)),
        ["registration\tshell/app.rs\tregister_root\t4"]
    );
}

#[test]
fn dispatched_enum_variants_share_their_implemented_crossing() {
    let result = crossings(&[
        (
            "stores/pilot.rs",
            "pilot",
            r#"
            enum PilotAction { OpenFirst, OpenSecond, Pause, Unused }
            struct PilotHooks { act: Rc<dyn Fn(PilotAction)> }
            fn controls(h: PilotHooks) {
                (h.act)(PilotAction::OpenFirst);
                (h.act)(PilotAction::OpenSecond);
                (h.act)(PilotAction::Pause);
            }
        "#,
        ),
        (
            "root/pilot.rs",
            "pilot",
            r#"
            fn hooks(player: PlayerStore) {
                PilotHooks { act: Rc::new(move |action| match action {
                    PilotAction::OpenFirst => player.open(ViewKind::First),
                    PilotAction::OpenSecond => player.open(ViewKind::Second),
                    PilotAction::Pause => player.pause(),
                    PilotAction::Unused => player.stop(),
                }) };
            }
        "#,
        ),
    ]);
    assert_eq!(
        result,
        [
            "pilot\tplayer\topen::PilotAction::OpenFirst\tenum-variant",
            "pilot\tplayer\topen::PilotAction::OpenSecond\tenum-variant",
            "pilot\tplayer\tpause\tenum-variant",
        ]
    );
}

#[test]
fn unrelated_calls_beside_a_store_write_are_not_effect_inputs() {
    let result = crossings(&[(
        "root/pilot.rs",
        "pilot",
        r#"
        fn wire(player: PlayerStore, guide: GuideStore) {
            effect(move || {
                let playing = player.playing();
                guide.set_playing(playing);
                untracked(|| {
                    guide.focus();
                    player.close();
                });
            });
        }
    "#,
    )]);
    assert_eq!(result, ["guide\tplayer\tplaying\teffect"]);
}

#[test]
fn owned_payloads_through_root_calls_keep_their_producer_and_identity() {
    let result = crossings(&[
        (
            "root/guide.rs",
            "guide",
            "pub fn set_search(owner: Owner, heading: String, rows: Vec<String>, channel: usize) {}",
        ),
        (
            "screens/pilot.rs",
            "pilot",
            "fn open(owner: Owner, heading: String, rows: Vec<String>, channel: usize) { crate::root::guide::set_search(owner, heading, rows, channel); }",
        ),
    ]);
    assert_eq!(
        result,
        [
            "guide\tpilot\tset_search::heading\targument",
            "guide\tpilot\tset_search::rows\targument",
            "pilot\tguide\tset_search\tmethod"
        ]
    );
}

#[test]
fn direct_window_methods_keep_the_forwarded_payload_identity() {
    let routed = crossings(&[
        (
            "root/guide.rs",
            "guide",
            "pub fn set_search(owner: Owner, rows: Vec<String>) {}",
        ),
        (
            "root/pilot.rs",
            "pilot",
            "fn send(owner: Owner, rows: Vec<String>) { crate::root::guide::set_search(owner, rows); }",
        ),
    ]);
    let direct = crossings(&[
        (
            "stores/guide/mod.rs",
            "guide",
            "impl GuideStore { fn set_search(&self, rows: Vec<String>) {} }",
        ),
        (
            "root/pilot.rs",
            "pilot",
            "fn send(owner: Owner, rows: Vec<String>) {
                if let Some(store) = owner.run(WindowSet::lookup).guide() {
                    store.set_search(rows);
                }
            }",
        ),
    ]);
    assert_eq!(routed, ["guide\tpilot\tset_search::rows\targument"]);
    assert_eq!(direct, routed);
}

#[test]
fn page_closures_count_touch_and_predicates_without_counting_the_kit() {
    let result = crossings(&[
        (
            "screens/pilot.rs",
            "pilot",
            "pub fn layer(store: PilotStore, _: Kit, _: TouchHook, hide: impl Fn() -> bool) -> View { todo!() }",
        ),
        (
            "shell/app.rs",
            "shell",
            "fn mount(store: PilotStore, kit: Kit, touch: TouchHook) { crate::screens::pilot::layer(store, kit, touch, move || Overlay::Pilot.accessibility_hidden(owner)); }",
        ),
    ]);
    assert_eq!(
        result,
        [
            "pilot\tchrome\ttouched\targument",
            "pilot\tshell\tOverlay::Pilot.accessibility_hidden\targument"
        ]
    );
}

#[test]
fn absence_reports_a_whole_window_invariant() {
    let sources = fixture(&[(
        "shell/app.rs",
        "shell",
        r#"
            fn guide_layer(ui: Owner) {
                let _ = WindowSet::of(ui).expect("window stores provided before guide_layer");
            }
            fn deferred_layer(ui: Owner) {
                let Some(set) = WindowSet::of(ui) else { return };
            }
            fn unrelated() {
                let _ = sample().expect("unrelated precondition");
            }
        "#,
    )]);
    let scan = Scan::new(&sources);
    let app_rows = measure::absent_rows(&scan)
        .into_iter()
        .filter(|row| row.contains("\tshell/app.rs\t"))
        .collect::<Vec<_>>();
    assert_eq!(app_rows, ["window-set\tshell/app.rs\tguide_layer#1\tpanic"]);
}

#[test]
fn runtime_cross_module_accesses_use_the_owner_type_and_ignore_shadowed_receivers() {
    let sources = [
        Source::parse(
            "lib.rs",
            "runtime",
            "struct Runtime { catalog: Rc<catalog::State>, store: Arc<store_service::Service> }",
        ),
        Source::parse(
            "catalog.rs",
            "catalog",
            r#"
                impl Runtime {
                    fn own(&self) { let _ = self.catalog; }
                    fn foreign(&self) { let _ = self.store; let _ = self.store; }
                }
                fn observe(runtime: &Runtime) {
                    let alias = runtime;
                    let _ = alias.store;
                    { let alias = unrelated(); let _ = alias.store; }
                }
            "#,
        ),
    ];
    assert_eq!(
        measure::runtime_rows(&sources),
        [
            "catalog\tstore_service\tstore\tcatalog.rs::foreign\t2",
            "catalog\tstore_service\tstore\tcatalog.rs::observe\t1",
        ]
    );
}

#[test]
fn root_classification_covers_builders_entries_features_and_forwarders() {
    let sources = fixture(&[
        (
            "root/pilot.rs",
            "pilot",
            r#"
            pub fn build_pilot(player: PlayerStore, guide: GuideStore) { player.start(); guide.focus(); }
            pub fn conditional(owner: Owner) { WindowStores::of(owner).guide.map_or(0, |store| store.focus()); }
            pub fn title(player: PlayerStore) -> String { player.title() }
            pub fn default(player: PlayerStore) { player.default(); }
        "#,
        ),
        (
            "screens/pilot.rs",
            "pilot",
            "fn open() { crate::root::pilot::title(player); }",
        ),
        (
            "shell/back.rs",
            "shell",
            "fn back() { crate::root::pilot::conditional(owner); }",
        ),
    ]);
    let scan = Scan::new(&sources);
    let mut expected = [
        "root/pilot.rs\tbuild_pilot\tbuilder-or-workflow\t-",
        "root/pilot.rs\tconditional\tentry-point\t-",
        "root/pilot.rs\tdefault\tforwarder\t-",
        "root/pilot.rs\ttitle\tfact\t-",
        "root/player.rs\tpause\tforwarder\t-",
        "root/player.rs\tplaying\tforwarder\t-",
    ];
    assert_eq!(
        scan.root_rows(&super::report::root_entry_evidence("")),
        expected
    );
    let reviewed = super::report::root_entry_evidence(concat!(
        "file\toperation\twindow regime\taction\tproduction callers at revision\treason\n",
        "root/other.rs\ttitle\tboth or lifecycle\trestore one production entry\tcallers\tother window\n",
        "root/pilot.rs\tconditional\tboth or lifecycle\tkeep existing central entry or private helper\tcallers\tcentral route\n",
        "root/pilot.rs\tdefault\tboth or lifecycle\trestore one production entry\tcallers\tlate callback\n",
        "root/pilot.rs\ttitle\tmain\thold the prepared main handles\tcallers\tmain setup\n",
    ));
    expected[2] = "root/pilot.rs\tdefault\tentry-point\tlate callback";
    assert_eq!(scan.root_rows(&reviewed), expected);
    assert!(
        measure::absent_rows(&scan).contains(&"guide\troot/pilot.rs\tconditional#1\t0".to_owned())
    );
}

#[test]
fn tuple_bindings_let_chains_and_own_ports_are_distinct() {
    let result = crossings(&[
        (
            "root/factory.rs",
            "factory",
            r#"
            pub fn build() -> (Option<PlayerStore>, GuideStore) { unreachable!() }
        "#,
        ),
        (
            "shell/app.rs",
            "shell",
            r#"
            fn compose() {
                let (player, guide) = crate::root::factory::build();
                if let Some(player) = player && player.playing() {
                    guide.configure(crate::shell::ports::guide::LiveGuidePort::new());
                    player.pause();
                }
            }
        "#,
        ),
    ]);
    assert_eq!(
        result,
        [
            "shell\tfactory\tbuild\tmethod",
            "shell\tguide\tconfigure\tmethod",
            "shell\tplayer\tpause\tmethod",
            "shell\tplayer\tplaying\tmethod",
        ]
    );
}

#[test]
fn direct_and_forwarded_command_dispatch_keep_each_named_variant() {
    let common = [
        (
            "stores/staged.rs",
            "staged",
            "struct StagedStore; enum Change { Setup(u8), Finish }",
        ),
        (
            "root/staged.rs",
            "staged",
            "pub fn apply(store: StagedStore, change: Change) { store.apply(change); }",
        ),
    ];
    let direct = crossings(&[
        common[0],
        common[1],
        (
            "screens/test.rs",
            "test",
            "fn action(store: StagedStore) { store.apply(Change::Setup(1)); store.apply(Change::Finish); }",
        ),
    ]);
    let forwarded = crossings(&[
        common[0],
        common[1],
        (
            "screens/test.rs",
            "test",
            "fn action(store: StagedStore) { crate::root::staged::apply(store, Change::Setup(1)); crate::root::staged::apply(store, Change::Finish); }",
        ),
    ]);
    assert_eq!(
        direct,
        [
            "test\tstaged\tapply::Change::Finish\tenum-variant",
            "test\tstaged\tapply::Change::Setup\tenum-variant",
        ]
    );
    assert_eq!(direct, forwarded);
}

#[test]
fn hand_labelled_owners_lead_back_to_the_round_one_record() {
    let sources = fixture(&[(
        "stores/pilot.rs",
        "pilot",
        "struct PilotHooks { prompt: Rc<dyn Fn()> }",
    )]);
    let scan = Scan::new(&sources);
    let hand_label = BTreeMap::from([(
        ("pilot".to_owned(), "PilotHooks::prompt".to_owned()),
        "shell".to_owned(),
    )]);
    let found = scan.crossings(&hand_label);
    assert_eq!(found.rows(), ["pilot\tshell\tPilotHooks::prompt\tcallback"]);
    assert_eq!(
        found.owner_evidence_rows(),
        ["pilot\tshell\tPilotHooks::prompt\tPilotHooks::prompt"]
    );
}

#[test]
fn repeated_return_slots_preserve_evidence_without_inflating_identities() {
    let sources = fixture(&[
        (
            "stores/pilot.rs",
            "pilot",
            "struct PilotHooks { flags: Rc<dyn Fn() -> (bool, bool, bool)> }",
        ),
        (
            "root/pilot.rs",
            "pilot",
            r#"
            fn build(outer: PlayerStore) {
                PilotHooks { flags: Rc::new(move || {
                    let player = outer;
                    (player.playing(), false, player.playing())
                }) };
            }
        "#,
        ),
        (
            "screens/pilot.rs",
            "pilot",
            "fn draw(player: PlayerStore) { player.playing(); }",
        ),
    ]);
    let result = Scan::new(&sources).crossings(&BTreeMap::new());
    assert_eq!(result.rows(), ["pilot\tplayer\tplaying\treturn-value"]);
    assert_eq!(
        result.return_rows(),
        [
            "pilot\tPilotHooks::flags\t0\tplayer\tplaying",
            "pilot\tPilotHooks::flags\t2\tplayer\tplaying",
        ]
    );
}

#[test]
fn test_only_declarations_cannot_override_production_ownership() {
    let result = crossings(&[
        (
            "stores/local.rs",
            "local",
            r#"
            #[cfg(all(test, unix))] struct PlayerStore;
            #[cfg(any(test, feature = "test-support"))] struct LocalHooks { result: Rc<dyn Fn()> }
            #[cfg(test)] type Alias = PlayerStore;
        "#,
        ),
        (
            "screens/pilot.rs",
            "pilot",
            "fn draw(player: PlayerStore) { player.playing(); }",
        ),
    ]);
    assert_eq!(result, ["pilot\tplayer\tplaying\tmethod"]);
}

#[test]
fn native_track_hook_and_effect_share_the_same_signal_record() {
    let playback = (
        "playback/player.rs",
        "playback",
        r#"
            struct Player;
            struct Stream { tracks: Signal<Tracks> }
            impl Player { fn main(&self) -> Stream { todo!() } }
        "#,
    );
    let store = ("stores/chooser.rs", "chooser", "struct ChooserStore;");
    let effect = (
        "shell/app.rs",
        "shell",
        r#"
            fn bind(player: Player, chooser: ChooserStore) {
                effect(move || {
                    let tracks = player.main().tracks.get();
                    untracked(|| chooser.sync_tracks(tracks));
                });
            }
        "#,
    );
    let pushed = crossings(&[playback, store, effect]);
    assert!(pushed.contains(&"chooser\tplayback\tStream::tracks\teffect".into()));
    let with_read = crossings(&[
        playback,
        store,
        effect,
        (
            "root/player.rs",
            "player",
            "pub fn try_player(owner: Owner) -> Option<Player> { todo!() }",
        ),
        (
            "stores/chooser/hooks.rs",
            "chooser",
            "struct ChooserHooks { tracks: Rc<dyn Fn() -> Tracks> }",
        ),
        (
            "root/chooser.rs",
            "chooser",
            r#"
                fn build(owner: Owner) {
                    ChooserHooks { tracks: Rc::new(move || {
                        crate::root::player::try_player(owner)
                            .map(|player| player.main().tracks.get_untracked())
                            .unwrap_or_default()
                    }) };
                }
            "#,
        ),
    ]);
    let needs: Vec<_> = with_read
        .iter()
        .filter(|row| row.starts_with("chooser\t"))
        .collect();
    assert_eq!(needs, ["chooser\tplayback\tStream::tracks\tcallback"]);
}

#[test]
fn returned_guide_views_charge_only_the_individual_members_read() {
    let result = crossings(&[
        (
            "root/guide.rs",
            "guide",
            r#"
                pub fn focus(owner: Owner) -> Focus { todo!() }
                pub fn list_rc(owner: Owner) -> Rc<ChannelList> { todo!() }
            "#,
        ),
        (
            "stores/pilot.rs",
            "pilot",
            "struct PilotHooks { context: Rc<dyn Fn() -> (i32, i32, usize, bool)> }",
        ),
        (
            "root/pilot.rs",
            "pilot",
            r#"
                fn build(owner: Owner) {
                    PilotHooks { context: Rc::new(move || {
                        let focus = crate::root::guide::focus(owner);
                        let (now, cursor) = (focus.now, focus.cursor);
                        let list = crate::root::guide::list_rc(owner);
                        let (entry, empty) = (list.entry(), list.is_empty());
                        (now, cursor, entry, empty)
                    }) };
                }
            "#,
        ),
    ]);
    assert_eq!(
        result,
        [
            "pilot\tguide\tfocus.cursor\treturn-value",
            "pilot\tguide\tfocus.now\treturn-value",
            "pilot\tguide\tlist_rc.entry\treturn-value",
            "pilot\tguide\tlist_rc.is_empty\treturn-value",
        ]
    );
}

#[test]
fn a_guard_that_also_invokes_its_callback_stays_a_workflow() {
    let result = crossings(&[
        (
            "wiring/navigation.rs",
            "navigation",
            r#"
            pub fn gated(guide: GuideStore, done: impl FnOnce()) {
                if required() { guide.request(done); } else { done(); }
            }
        "#,
        ),
        (
            "screens/pilot.rs",
            "pilot",
            "fn open(guide: GuideStore) { crate::wiring::navigation::gated(guide, || {}); }",
        ),
    ]);
    assert_eq!(result, ["pilot\tnavigation\tgated\tworkflow"]);
}

#[test]
fn tracked_wakes_count_even_without_a_value_argument() {
    let result = crossings(&[(
        "root/guide.rs",
        "guide",
        r#"
            fn bind(player: PlayerStore, guide: GuideStore) {
                effect(move || {
                    player.data_version();
                    player.list_version();
                    untracked(|| {
                        player.keep_in();
                        player.restore();
                        guide.close_silent();
                        player.favorites_changed();
                    });
                });
            }
        "#,
    )]);
    assert_eq!(
        result,
        [
            "guide\tplayer\tdata_version\ttrigger",
            "guide\tplayer\tlist_version\ttrigger",
        ]
    );
}

#[test]
fn a_signal_waking_a_store_and_returned_by_a_hook_is_one_crossing() {
    let result = crossings(&[
        (
            "stores/pilot.rs",
            "pilot",
            "struct PilotStore; struct PilotHooks { channel: Rc<dyn Fn() -> Option<usize>> }",
        ),
        (
            "stores/player/facts.rs",
            "player",
            "struct PlaybackFacts { playing: Signal<Option<usize>> }",
        ),
        (
            "root/pilot.rs",
            "pilot",
            r#"
                fn bind(player: PlayerStore, store: PilotStore, facts: PlaybackFacts) {
                    PilotHooks { channel: Rc::new(move || facts.playing_channel()) };
                    effect(move || {
                        if player.playing().is_none() {
                            store.sync_rows();
                        }
                    });
                }
            "#,
        ),
    ]);
    assert_eq!(
        result,
        ["pilot\tplayer\tPlaybackFacts::playing_channel\tcallback"]
    );
}

#[test]
fn playback_hooks_keep_callback_and_forwarded_window_argument_identities() {
    let result = crossings(&[
        (
            "playback/picker.rs",
            "playback",
            r#"
                struct MoreHooks {
                    select: Rc<dyn Fn(Control, Option<WindowRef>)>,
                    focus: Rc<dyn Fn(Control)>,
                }
            "#,
        ),
        (
            "root/play_bar.rs",
            "play_bar",
            r#"
                pub fn activate(owner: Owner, control: Control, target_window: Option<WindowRef>) {}
                pub fn focus(owner: Owner, control: Control, existing_window: Option<WindowRef>) {}
                fn compose(owner: Owner, current: Option<WindowRef>) {
                    MoreHooks {
                        select: Rc::new(move |control, window| activate(owner, control, window)),
                        focus: Rc::new(move |control| focus(owner, control, current.clone())),
                    };
                }
            "#,
        ),
    ]);
    assert_eq!(
        result,
        [
            "play_bar\tplayback\tactivate::target_window\targument",
            "playback\tplay_bar\tactivate\tcallback",
            "playback\tplay_bar\tfocus\tcallback",
        ]
    );
}

#[test]
fn more_controls_share_the_overflow_record_before_and_after_the_controller_move() {
    let chooser_store = (
        "stores/chooser.rs",
        "chooser",
        r#"
        struct ChooserHooks { more: Rc<dyn Fn(f32) -> Vec<Control>> }
    "#,
    );
    let before = crossings(&[
        chooser_store,
        (
            "root/chooser.rs",
            "chooser",
            r#"
            pub fn open_more(owner: Owner, controls: Vec<Control>, window: Option<WindowRef>) {}
            fn build(owner: Owner) {
                ChooserHooks { more: Rc::new(move |width| crate::playback::play_bar::overflow(owner, width)) };
            }
        "#,
        ),
        (
            "playback/play_bar.rs",
            "playback",
            r#"
            pub fn overflow(owner: Owner, width: f32) -> Vec<Control> { layout_for_width(owner, width).more }
            fn activate(owner: Owner, window: Option<WindowRef>) {
                crate::root::chooser::open_more(owner, layout(owner).more.into_iter().collect(), window);
            }
        "#,
        ),
    ]);
    let after = crossings(&[
        chooser_store,
        (
            "root/chooser.rs",
            "chooser",
            r#"
            pub fn open_more(owner: Owner, controls: Vec<Control>, window: Option<WindowRef>) {}
            fn build(owner: Owner) {
                ChooserHooks { more: Rc::new(move |width| crate::root::play_bar::overflow(owner, width)) };
            }
        "#,
        ),
        (
            "root/play_bar.rs",
            "play_bar",
            r#"
            pub fn overflow(owner: Owner, width: f32) -> Vec<Control> { Coord(owner).layout_for_width(width).more }
            fn activate(owner: Owner, window: Option<WindowRef>) {
                let coord = Coord(owner);
                crate::root::chooser::open_more(owner, coord.layout().more.into_iter().collect(), window);
            }
        "#,
        ),
    ]);
    assert_eq!(
        before
            .iter()
            .filter(|row| row.starts_with("chooser\t"))
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "chooser\tplayback\topen_more::window\targument",
            "chooser\tplayback\tplay_bar::overflow\tcallback",
        ]
    );
    assert_eq!(
        after
            .iter()
            .filter(|row| row.starts_with("chooser\t"))
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "chooser\tplay_bar\topen_more::window\targument",
            "chooser\tplay_bar\toverflow\tcallback",
        ]
    );
}

#[test]
fn reverse_picker_report_keeps_playback_and_its_root_call_sites_separate() {
    let sources = fixture(&[
        ("stores/chooser.rs", "chooser", "struct ChooserStore;"),
        (
            "root/chooser.rs",
            "chooser",
            r#"
                pub fn close(chooser: ChooserStore) { chooser.close(); }
                pub fn open_more(chooser: ChooserStore) { chooser.open_more(); }
            "#,
        ),
        (
            "wiring/navigation.rs",
            "navigation",
            "pub(crate) use crate::root::chooser::close as close_chooser;",
        ),
        (
            "playback/player_keys.rs",
            "playback",
            r#"
                fn back(chooser: ChooserStore) {
                    crate::wiring::navigation::close_chooser(chooser);
                    crate::wiring::navigation::close_chooser(chooser);
                }
            "#,
        ),
        ("playback/play_bar.rs", "play_bar", "fn layer() {}"),
        (
            "root/play_bar.rs",
            "play_bar",
            r#"
                pub fn more(chooser: ChooserStore) {
                    crate::root::chooser::close(chooser);
                    crate::root::chooser::open_more(chooser);
                }
            "#,
        ),
        (
            "root/cast.rs",
            "cast",
            "fn cast_popup(chooser: ChooserStore) { chooser.close(); }",
        ),
    ]);
    assert_eq!(
        Scan::new(&sources).playback_chooser_rows(),
        [
            "playback\tclose\tplayback/player_keys.rs",
            "playback-root\tclose\troot/play_bar.rs",
            "playback-root\topen_more\troot/play_bar.rs",
        ]
    );
}

#[test]
fn direct_and_reexported_schedule_hook_functions_share_one_identity() {
    let result = crossings(&[
        (
            "lib.rs",
            "crate",
            "pub use wiring::runtime_owner::schedule;",
        ),
        (
            "stores/pilot.rs",
            "pilot",
            r#"
                struct PilotHooks {
                    direct: Rc<dyn Fn() -> Schedule>,
                    reexport: Rc<dyn Fn() -> Schedule>,
                }
            "#,
        ),
        (
            "root/pilot.rs",
            "pilot",
            r#"
                fn hooks() {
                    PilotHooks {
                        direct: Rc::new(crate::wiring::runtime_owner::schedule),
                        reexport: Rc::new(crate::schedule),
                    };
                }
            "#,
        ),
    ]);
    assert_eq!(result, ["pilot\truntime\tschedule\tcallback"]);
}

#[test]
fn library_version_wakes_store_reload_and_queued_playlist_refresh() {
    let result = crossings(&[
        ("stores/shared.rs", "shared", "struct SharedStore;"),
        (
            "stores/organization.rs",
            "organization",
            "struct OrganizationStore;",
        ),
        ("stores/settings.rs", "settings", "struct SettingsStore;"),
        (
            "root/settings.rs",
            "settings",
            r#"
                fn bind(shared: SharedStore, organization: OrganizationStore, settings: SettingsStore) {
                    effect(move || {
                        shared.library_version();
                        untracked(|| organization.reload());
                        set_timeout(Duration::ZERO, move || settings.playlists_changed());
                    });
                }
            "#,
        ),
    ]);
    assert_eq!(
        result,
        [
            "organization\tshared\tlibrary_version\ttrigger",
            "settings\tshared\tlibrary_version\ttrigger",
        ],
    );
}

#[test]
fn a_registered_back_callback_is_not_an_effect_input() {
    let result = crossings(&[
        ("stores/shared.rs", "shared", "struct SharedStore;"),
        (
            "root/guide.rs",
            "guide",
            r#"
                fn bind(shared: SharedStore, guide: GuideStore, player: PlayerStore) {
                    effect(move || {
                        shared.data_version();
                        guide.reload();
                        on_back_press(move || player.playing());
                    });
                }
            "#,
        ),
    ]);
    assert_eq!(result, ["guide\tshared\tdata_version\ttrigger"]);
}

#[test]
fn protocol_candidates_respect_branches_and_handler_boundaries() {
    let source = Source::parse(
        "root/view.rs",
        "view",
        r#"
        use crate::root::media as output;
        fn request() {
            if output::can_open() {
                output::notify_action();
            } else {
                output::play();
            }
        }
        fn bind() {
            register(|| output::first());
            register(|| output::second());
            match action {
                A => output::open(),
                B => output::close(),
            }
        }
        #[cfg(test)]
        fn fake() { output::start(); output::stop(); }
    "#,
    );
    let runtime = Source::parse(
        "jobs.rs",
        "runtime",
        r#"
        fn accepted() { svc.track_import_cancel(token); svc.submit_import(job); }
        fn separate() { a.track_import_cancel(token); b.submit_import(job); }
        fn reversed() { svc.submit_import(job); svc.track_import_cancel(token); }
    "#,
    );
    let rows = super::categories::candidates(&[source], &[runtime]);
    assert_eq!(
        rows,
        [
            "root/view.rs\trequest\troot::media::can_open\troot::media::notify_action",
            "root/view.rs\trequest\troot::media::can_open\troot::media::play",
            "runtime/jobs.rs\taccepted\tsvc.track_import_cancel\tsvc.submit_import",
        ]
    );
}

#[test]
fn root_call_detail_includes_same_feature_without_changing_historical_totals() {
    let src = r#"
        fn open() {
            crate::root::view::lookup();
            crate::root::other::show::<Option<T>>();
            crate::root::other::show();
        }
        #[cfg(test)]
        mod tests {
            fn test() { crate::root::other::show(); }
        }
    "#;
    let file = "root/view/details.rs";
    let detail = super::super::counts::root_call_rows(file, src);
    assert_eq!(
        detail,
        [
            "root/view/details.rs\troot::other::show\tlateral\t2",
            "root/view/details.rs\troot::view::lookup\tsame\t1"
        ]
    );
    assert!(super::super::counts::file_counts(file, src).contains(&(
        "root-call-sites",
        "root".into(),
        2
    )));
}

#[test]
fn role_evidence_distinguishes_a_silent_predicate_and_a_notification() {
    let app = [
        Source::parse(
            "stores/example.rs",
            "example",
            r#"
            impl Example {
                fn entry_blocked(&self) -> bool { self.notices().notify(Warning); true }
                fn exit_blocked(&self) -> bool { false }
            }
        "#,
        ),
        Source::parse(
            "root/example.rs",
            "example",
            r#"
            pub fn entry_blocked() -> bool { store().entry_blocked() }
            pub fn exit_blocked() -> bool { store().exit_blocked() }
            pub use actions::start as go;
            // Outside the role inventory. Do not inherit the local actions::start role.
            pub use crate::actions::start as external;
            pub use crate::root::example::actions::start as via_crate;
            pub use super::example::actions::start as via_parent;
            pub use self::actions::start as via_self;
            pub fn effective() -> bool { first() || fallback() }
            pub fn effective_now() -> bool { untracked(|| effective()) }
            #[cfg(test)]
            fn fake() {}
        "#,
        ),
        Source::parse("root/example/actions.rs", "example", "pub fn start() {}"),
    ];
    assert_eq!(
        super::categories::roles(&app),
        [
            "root::example::actions::start\tcommand",
            "root::example::effective\tdecision",
            "root::example::effective_now\tdecision",
            "root::example::entry_blocked\tguard",
            "root::example::exit_blocked\tdecision",
            "root::example::go\tcommand",
            "root::example::via_crate\tcommand",
            "root::example::via_parent\tcommand",
            "root::example::via_self\tcommand",
        ]
    );
}

#[test]
fn synchronous_untracked_callbacks_and_value_returning_actions_keep_their_meaning() {
    let sources = [
        Source::parse(
            "root/provider.rs",
            "provider",
            r#"
            pub fn focus_preview() -> bool { store().focus_preview() }
            pub fn browse_tick() -> Option<Effect> { store().browse_tick() }
            pub fn perform_action() -> bool { store().perform_action() }
            pub fn pick_from() -> Option<usize> { store().pick_from() }
            pub fn open_kind() -> Option<Kind> { store().open_kind() }
        "#,
        ),
        Source::parse(
            "playback/keys.rs",
            "playback",
            r#"
            use nsh_core::prelude::untracked as sample;
            fn check() {
                if sample(|| crate::root::provider::is_busy()) { crate::root::provider::stop(); }
                register(|| crate::root::provider::other());
            }
        "#,
        ),
    ];
    assert_eq!(
        super::categories::roles(&sources),
        [
            "root::provider::browse_tick\tcommand",
            "root::provider::focus_preview\tcommand",
            "root::provider::open_kind\tfact",
            "root::provider::perform_action\tcommand",
            "root::provider::pick_from\tfact",
        ]
    );
    assert_eq!(
        super::categories::candidates(&sources, &[]),
        ["playback/keys.rs\tcheck\troot::provider::is_busy\troot::provider::stop",]
    );
}
