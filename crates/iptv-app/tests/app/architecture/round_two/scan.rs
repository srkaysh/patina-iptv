//! Resolve the scanner's source observations to stable crossing identities.

use std::collections::{BTreeMap, BTreeSet};

use super::model::{Crossings, Operation, Route};
use super::source::{Index, Source, is_coordinator};
use super::walk::{Call, Function, Hook, Target, functions};

type OwnerLabels = BTreeMap<(String, String), String>;
pub(super) type RootEntryEvidence<'a> = BTreeMap<(&'a str, &'a str), &'a str>;

pub(super) struct Scan<'a> {
    pub sources: &'a [Source],
    pub index: Index,
    pub functions: Vec<Vec<Function>>,
    roots: BTreeMap<String, (usize, usize)>,
}

impl<'a> Scan<'a> {
    pub fn new(sources: &'a [Source]) -> Self {
        let index = Index::new(sources);
        let functions: Vec<_> = sources
            .iter()
            .map(|source| functions(source, &index))
            .collect();
        let mut roots = BTreeMap::new();
        for (source_id, (source, functions)) in sources.iter().zip(&functions).enumerate() {
            if !is_coordinator(&source.file) {
                continue;
            }
            let module = source.module();
            for (function_id, function) in functions.iter().enumerate() {
                roots.insert(
                    format!("{module}::{}", function.name),
                    (source_id, function_id),
                );
            }
        }
        Self {
            sources,
            index,
            functions,
            roots,
        }
    }

    pub fn crossings(&self, labels: &OwnerLabels) -> Crossings {
        let mut crossings = Crossings::default();
        let variants = self.consumer_variants();
        let mut observed_hooks = BTreeSet::new();
        let mut triggers = BTreeSet::new();
        for (source, functions) in self.sources.iter().zip(&self.functions) {
            for function in functions {
                let observations = &function.observations;
                if (!is_coordinator(&source.file) && !source.file.starts_with("shell/ports/"))
                    || function.name.starts_with("event::")
                {
                    let consumer = if function.name.starts_with("event::") {
                        &function.name
                    } else {
                        &source.owner
                    };
                    for call in &observations.calls {
                        for (operation, route) in self.resolve(call) {
                            crossings.add(consumer, operation, route);
                        }
                    }
                }
                for hook in &observations.hooks {
                    observed_hooks.insert((hook.consumer.clone(), hook.field.clone()));
                    self.record_hook(&mut crossings, labels, hook, &variants);
                }
                for effect in &observations.effect_calls {
                    let inputs: BTreeSet<_> = effect
                        .tracked
                        .iter()
                        .flat_map(|call| self.resolve(call))
                        .map(|(operation, _)| operation)
                        .filter(is_tracked_input)
                        .collect();
                    let consumers: BTreeSet<_> = effect
                        .reached
                        .iter()
                        .flat_map(|call| self.resolve(call))
                        .map(|(operation, _)| operation)
                        .filter(is_effect_action)
                        .map(|operation| operation.owner)
                        .collect();
                    for consumer in consumers {
                        for input in &inputs {
                            triggers.insert((consumer.clone(), input.clone()));
                        }
                    }
                }
                for transfer in &observations.transfers {
                    for call in &transfer.calls {
                        for (operation, _) in self.resolve(call) {
                            crossings.add(&transfer.consumer, operation, transfer.route);
                        }
                    }
                }
            }
        }
        for (name, declaration) in &self.index.hooks {
            for field in declaration.fields.keys() {
                let key = (declaration.owner.clone(), format!("{name}::{field}"));
                if !observed_hooks.contains(&key) {
                    add_labeled(&mut crossings, labels, &key, &key.1, Route::Callback);
                }
            }
        }
        for (consumer, operation) in triggers {
            let normalized =
                trigger_signal(&operation).filter(|signal| crossings.contains(&consumer, signal));
            crossings.add(&consumer, normalized.unwrap_or(operation), Route::Trigger);
        }
        crossings
    }

    fn consumer_variants(&self) -> BTreeMap<&str, BTreeSet<(&str, &str)>> {
        let mut variants = BTreeMap::<_, BTreeSet<_>>::new();
        for (source, functions) in self.sources.iter().zip(&self.functions) {
            if source.file.starts_with("root/") {
                continue;
            }
            for function in functions {
                variants.entry(source.owner.as_str()).or_default().extend(
                    function
                        .observations
                        .variant_refs
                        .iter()
                        .map(|(ty, variant)| (ty.as_str(), variant.as_str())),
                );
            }
        }
        variants
    }

    fn record_hook(
        &self,
        crossings: &mut Crossings,
        labels: &OwnerLabels,
        hook: &Hook,
        variants: &BTreeMap<&str, BTreeSet<(&str, &str)>>,
    ) {
        let key = (hook.consumer.clone(), hook.field.clone());
        let calls = self.foreign_targets(&hook.consumer, &hook.calls);
        if !hook.dispatch.is_empty() {
            let mut by_operation = BTreeMap::<Operation, BTreeSet<String>>::new();
            let mut covered = BTreeSet::new();
            for (ty, variant, arm) in &hook.dispatch {
                let operations = self.foreign_targets(&hook.consumer, arm);
                if variants
                    .get(hook.consumer.as_str())
                    .is_some_and(|used| used.contains(&(ty, variant)))
                {
                    let identity = format!("{ty}::{variant}");
                    for operation in &operations {
                        by_operation
                            .entry(operation.clone())
                            .or_default()
                            .insert(identity.clone());
                    }
                }
                covered.extend(operations);
            }
            for (operation, variants) in by_operation {
                if variants.len() == 1 {
                    crossings.add(&hook.consumer, operation, Route::EnumVariant);
                } else {
                    for variant in variants {
                        let symbol = format!("{}::{variant}", operation.symbol);
                        crossings.add(
                            &hook.consumer,
                            Operation::new(&operation.owner, symbol),
                            Route::EnumVariant,
                        );
                    }
                }
            }
            for operation in calls.difference(&covered) {
                crossings.add(&hook.consumer, operation.clone(), Route::ClosureBody);
            }
            return;
        }
        let named_variants: Vec<_> = variants
            .get(hook.consumer.as_str())
            .into_iter()
            .flat_map(|variants| variants.iter())
            .filter(|(ty, _)| hook.enum_params.contains(*ty))
            .collect();
        if !named_variants.is_empty() {
            for (ty, variant) in named_variants {
                let variant = format!("{}::{variant}", hook.field);
                if calls.len() == 1 {
                    for operation in &calls {
                        crossings.add(
                            &hook.consumer,
                            Operation::new(&operation.owner, &variant),
                            Route::EnumVariant,
                        );
                    }
                } else {
                    let variant_key = (hook.consumer.clone(), variant.clone());
                    if labels.contains_key(&variant_key) {
                        add_labeled(
                            crossings,
                            labels,
                            &variant_key,
                            &variant,
                            Route::EnumVariant,
                        );
                    } else {
                        add_labeled(
                            crossings,
                            labels,
                            &key,
                            &format!("{variant} ({ty})"),
                            Route::EnumVariant,
                        );
                    }
                }
            }
        } else if !hook.returns.is_empty() {
            let mut projected = BTreeSet::new();
            for (part, calls) in &hook.returns {
                for operation in self.foreign_targets(&hook.consumer, calls) {
                    crossings.record_return(&hook.consumer, &operation, &hook.field, part);
                    projected.insert(operation);
                }
            }
            for operation in &projected {
                crossings.add(&hook.consumer, operation.clone(), Route::ReturnValue);
            }
            // A foreign read used only during computation can still carry
            // the output, even when the tail returns a local value.
            for operation in calls.difference(&projected) {
                crossings.add(&hook.consumer, operation.clone(), Route::ClosureBody);
            }
            return;
        } else if calls.len() == 1 {
            for operation in &calls {
                crossings.add(&hook.consumer, operation.clone(), Route::Callback);
            }
        } else if calls.is_empty() {
            add_labeled(crossings, labels, &key, &hook.field, Route::Callback);
        }
        if calls.len() > 1 {
            for operation in calls {
                crossings.add(&hook.consumer, operation, Route::ClosureBody);
            }
        }
    }

    fn foreign_targets(&self, consumer: &str, calls: &[Call]) -> BTreeSet<Operation> {
        calls
            .iter()
            .flat_map(|call| self.resolve(call))
            .map(|(operation, _)| operation)
            .filter(|operation| operation.owner != consumer)
            .collect()
    }

    fn resolve(&self, call: &Call) -> BTreeSet<(Operation, Route)> {
        let mut result = BTreeSet::new();
        self.expand(call, call.route, None, &mut BTreeSet::new(), &mut result);
        result
    }

    fn expand(
        &self,
        call: &Call,
        route: Route,
        inherited_variant: Option<&str>,
        active: &mut BTreeSet<String>,
        result: &mut BTreeSet<(Operation, Route)>,
    ) {
        let variant = call.variant.as_deref().or(inherited_variant);
        match &call.target {
            Target::Operation(operation)
                if !matches!(
                    operation.symbol.as_str(),
                    "new" | "new_secondary" | "new_main"
                ) =>
            {
                let (symbol, route) = match variant {
                    Some(variant)
                        if matches!(
                            operation.symbol.as_str(),
                            "apply" | "command" | "dispatch"
                        ) =>
                    {
                        (
                            format!("{}::{variant}", operation.symbol),
                            Route::EnumVariant,
                        )
                    }
                    _ => (operation.symbol.clone(), route),
                };
                result.insert((Operation::new(&operation.owner, symbol), route));
            }
            Target::Operation(_) => {}
            Target::Root(root) => {
                let Some(&(source_id, function_id)) = self.roots.get(root) else {
                    return;
                };
                let function = &self.functions[source_id][function_id];
                if !active.insert(root.clone()) {
                    return;
                }
                let calls = Self::forwarded_calls(&function.observations.calls);
                let source = &self.sources[source_id];
                let (_, symbol) = root.rsplit_once("::").expect("qualified root function");
                if calls.len() > 1 || function.observations.calls_parameter {
                    result.insert((Operation::new(&source.owner, symbol), Route::Workflow));
                } else if calls.is_empty() && function.visible {
                    result.insert((Operation::new(&source.owner, symbol), route));
                } else {
                    for call in calls {
                        self.expand(call, route, variant, active, result);
                    }
                }
                active.remove(root);
            }
        }
    }

    fn forwarded_calls(calls: &[Call]) -> BTreeSet<&Call> {
        calls
            .iter()
            .filter(|call| {
                // The window-store lookup itself is infrastructure.
                !matches!(&call.target, Target::Root(root) if root.ends_with("::store"))
            })
            .collect()
    }

    /// Direct chooser calls from the playback tree and from root modules
    /// owned by those same features. Keep caller files for review and let
    /// the report deduplicate the operations across both parts.
    pub fn playback_chooser_rows(&self) -> Vec<String> {
        let playback_owners: BTreeSet<_> = self
            .sources
            .iter()
            .filter(|source| source.file.starts_with("playback/"))
            .map(|source| source.owner.as_str())
            .collect();
        let mut rows = BTreeSet::new();
        for (source, functions) in self.sources.iter().zip(&self.functions) {
            let part = if source.file.starts_with("playback/") {
                "playback"
            } else if source.file.starts_with("root/")
                && playback_owners.contains(source.owner.as_str())
            {
                "playback-root"
            } else {
                continue;
            };
            for call in functions
                .iter()
                .flat_map(|function| &function.observations.calls)
            {
                for (operation, _) in self.resolve(call) {
                    if operation.owner == "chooser" {
                        rows.insert(format!("{part}\t{}\t{}", operation.symbol, source.file));
                    }
                }
            }
        }
        rows.into_iter().collect()
    }

    pub fn root_rows(&self, entries: &RootEntryEvidence<'_>) -> Vec<String> {
        let mut callers = BTreeMap::<&str, BTreeSet<&str>>::new();
        for (source, functions) in self.sources.iter().zip(&self.functions) {
            for function in functions {
                for call in &function.observations.calls {
                    if let Target::Root(root) = &call.target {
                        callers.entry(root).or_default().insert(&source.file);
                    }
                }
            }
        }
        let mut result = Vec::new();
        for (root, &(source_id, function_id)) in &self.roots {
            let source = &self.sources[source_id];
            let function = &self.functions[source_id][function_id];
            if !function.visible || !source.file.starts_with("root/") {
                continue;
            }
            let calls = Self::forwarded_calls(&function.observations.calls);
            let outside_root = callers.get(root.as_str()).into_iter().flatten();
            let called_by_feature = outside_root.clone().any(|file| {
                ["playback/", "guide/", "screens/", "library_ui/"]
                    .iter()
                    .any(|prefix| file.starts_with(prefix))
            });
            let both_windows = outside_root.clone().any(|file| {
                matches!(
                    *file,
                    "shell/back.rs" | "shell/input.rs" | "shell/overlays.rs"
                ) || file.starts_with("shell/input/")
            });
            let evidence = entries.get(&(source.file.as_str(), function.name.as_str()));
            let kind = if evidence.is_some() {
                "entry-point"
            } else if function.observations.builds_store
                || function.name.starts_with("build_")
                || calls.len() > 1
                || function.observations.calls_parameter
            {
                "builder-or-workflow"
            } else if both_windows
                && (!function.observations.absent.is_empty() || function.name == "open")
            {
                "entry-point"
            } else if called_by_feature
                || outside_root.clone().any(|file| file.starts_with("wiring/"))
            {
                function.role
            } else if calls.len() == 1 {
                "forwarder"
            } else {
                "builder-or-workflow"
            };
            result.push(format!(
                "{}\t{}\t{kind}\t{}",
                source.file,
                function.name,
                evidence.copied().unwrap_or("-")
            ));
        }
        result.sort_unstable();
        result
    }
}

fn is_effect_action(operation: &Operation) -> bool {
    let first = operation.symbol.split("::").next().unwrap_or_default();
    let last = operation.symbol.rsplit("::").next().unwrap_or_default();
    [first, last].into_iter().any(|name| {
        [
            "set_", "sync_", "on_", "close", "reset", "cancel", "command", "apply", "restore",
            "start", "bump_", "update_", "replace_",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
            || name.ends_with("_action")
            || matches!(name, "reload" | "playlists_changed")
    })
}

fn is_tracked_input(operation: &Operation) -> bool {
    !is_effect_action(operation)
        && !operation.symbol.ends_with("_untracked")
        && !(operation.owner == "runtime" && operation.symbol == "schedule")
}

fn trigger_signal(operation: &Operation) -> Option<Operation> {
    let symbol = match (operation.owner.as_str(), operation.symbol.as_str()) {
        // These forwarding methods read the same signals as the projected
        // value used by callers of the hook. Count one signal identity.
        ("player", "playing") => "PlaybackFacts::playing_channel",
        ("guide", "focus_now") => "focus.now",
        ("shared", "with_favorites") => "favorites_contains",
        _ => return None,
    };
    Some(Operation::new(&operation.owner, symbol))
}

fn add_labeled(
    crossings: &mut Crossings,
    labels: &OwnerLabels,
    key: &(String, String),
    symbol: &str,
    route: Route,
) {
    let owner = labels.get(key).map_or("unresolved", String::as_str);
    crossings.record(&key.0, Operation::new(owner, symbol), route, Some(&key.1));
}
