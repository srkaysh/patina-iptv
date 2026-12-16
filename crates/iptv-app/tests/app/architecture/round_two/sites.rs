//! Workflow sites: functions in feature code that command two or more other
//! features on one path. The coupling report lists the new ones so that a PR
//! can say which workflow owner runs the sequence, or why it stays.
//!
//! The rule (`docs/architecture.md`, "Workflow sites"): a feature commands
//! another feature only by calling a workflow's owner, or from a registered
//! leave. This scan finds the functions the rule is about. It does not block.
//!
//! What counts, and what does not:
//! - A command is a call to a function whose role is `command`
//!   ([`super::categories`]) in another feature. Questions are not counted.
//! - A path is one execution path: both arms of an `if` or `match` are
//!   alternatives. A function that picks one command per arm (a router) has
//!   a path of one feature.
//! - A closure that is not run on the spot is its own unit, named by the
//!   struct field or call it is given to. A hook belongs to the feature that
//!   builds it, and a builder is not charged for its hooks.
//! - A call to a registered owner is not a command to its feature.
//! - A file that is not mapped to a feature is an error, never skipped.

use std::collections::{BTreeMap, BTreeSet};

use syn::visit::{self, Visit};
use syn::{Expr, ExprCall, ExprClosure, ExprMethodCall, FieldValue, ImplItem, Item};

use super::categories::{ACTIONS, function_role, role};
use super::source::{Imports, Source, test_only, type_name};

/// The files of this checkout map their features here. A scan of an older
/// revision uses the same map, so both sides of a diff agree.
const FEATURE_MAP: &str = include_str!("../../architecture-data/feature-map.tsv");
/// Registered owners and leaves, by file and function.
pub(super) const OWNERS: &str = include_str!("../../architecture-data/operation-owners.tsv");

/// Trees that are not feature code: composition, platform and test support.
const COMPOSITION: &[&str] = &["shell", "wiring", "kit", "host", "stores", "test_support"];
/// Trees whose files need a row in the feature map.
const MAPPED: &[&str] = &["playback", "guide", "screens", "library_ui"];
/// The row value for a file that is not feature code.
pub(super) const NOT_A_FEATURE: &str = "-";

/// Closures handed to these run on the spot, in the caller's path.
const IMMEDIATE: &[&str] = &[
    "untracked",
    "with_untracked",
    "with",
    "update",
    "map",
    "map_or",
    "map_or_else",
    "and_then",
    "or_else",
    "unwrap_or_else",
    "ok_or_else",
    "filter",
    "filter_map",
    "find",
    "any",
    "all",
    "for_each",
    "retain",
    "then",
    "is_some_and",
    "is_ok_and",
    "position",
    "sort_by",
    "sort_by_key",
];

/// Where a source file stands in the feature map.
#[derive(Debug, Eq, PartialEq)]
pub(super) enum Place {
    Feature(String),
    NotFeatureCode,
    Unmapped,
}

pub(super) struct Features {
    rows: Vec<(String, String)>,
}

impl Features {
    pub fn parse(text: &str) -> Self {
        let rows: Vec<_> = text
            .lines()
            .map(|line| {
                let (key, feature) = line
                    .split_once('\t')
                    .unwrap_or_else(|| panic!("feature-map.tsv needs two columns: {line:?}"));
                (key.to_owned(), feature.to_owned())
            })
            .collect();
        assert!(
            rows.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "feature-map.tsv must be strictly sorted"
        );
        Self { rows }
    }

    pub fn builtin() -> Self {
        Self::parse(FEATURE_MAP)
    }

    /// The feature of a path under `src/`, by the longest matching row.
    pub fn place(&self, file: &str) -> Place {
        let Some((tree, rest)) = file.split_once('/') else {
            return Place::NotFeatureCode;
        };
        if tree == "root" {
            let stem = rest.split(['/', '.']).next().unwrap_or(rest);
            return Place::Feature(stem.to_owned());
        }
        if COMPOSITION.contains(&tree) {
            return Place::NotFeatureCode;
        }
        if !MAPPED.contains(&tree) {
            return Place::Unmapped;
        }
        let found = self
            .rows
            .iter()
            .filter(|(key, _)| {
                file.strip_prefix(key.as_str())
                    .is_some_and(|tail| tail.is_empty() || tail.starts_with(['/', '.']))
            })
            .max_by_key(|(key, _)| key.len());
        match found {
            Some((_, feature)) if feature == NOT_A_FEATURE => Place::NotFeatureCode,
            Some((_, feature)) => Place::Feature(feature.clone()),
            None => Place::Unmapped,
        }
    }

    #[cfg(test)]
    pub fn names(&self) -> BTreeSet<&str> {
        self.rows
            .iter()
            .map(|(_, feature)| feature.as_str())
            .filter(|feature| *feature != NOT_A_FEATURE)
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Kind {
    Owner,
    Leave,
}

pub(super) struct Entry {
    pub file: String,
    pub function: String,
    pub kind: Kind,
}

/// Hand-edited rows: `file, function, owner|leave, workflow, reason`. The
/// workflow and the reason are for the reader: the scan checks they exist.
pub(super) struct Registry {
    pub rows: Vec<Entry>,
}

impl Registry {
    pub fn parse(text: &str) -> Self {
        let lines: Vec<_> = text.lines().collect();
        assert!(
            lines.windows(2).all(|pair| pair[0] < pair[1]),
            "operation-owners.tsv must be strictly sorted"
        );
        let mut keys = BTreeSet::new();
        let rows = lines
            .into_iter()
            .map(|line| {
                let columns: Vec<_> = line.split('\t').collect();
                let [file, function, kind, workflow, reason] = columns[..] else {
                    panic!("operation-owners.tsv needs five columns: {line:?}");
                };
                let kind = match kind {
                    "owner" => Kind::Owner,
                    "leave" => Kind::Leave,
                    _ => panic!("operation-owners.tsv kind is owner or leave: {line:?}"),
                };
                assert!(
                    !workflow.trim().is_empty() && !reason.trim().is_empty(),
                    "operation-owners.tsv needs a workflow and a reason: {line:?}"
                );
                assert!(
                    keys.insert((file, function)),
                    "operation-owners.tsv has {file} {function} twice"
                );
                Entry {
                    file: file.to_owned(),
                    function: function.to_owned(),
                    kind,
                }
            })
            .collect();
        Self { rows }
    }

    pub fn builtin() -> Self {
        Self::parse(OWNERS)
    }

    fn owners(&self) -> BTreeSet<(&str, &str)> {
        self.rows
            .iter()
            .filter(|entry| entry.kind == Kind::Owner)
            .map(|entry| (entry.file.as_str(), entry.function.as_str()))
            .collect()
    }
}

/// The function names a file declares, as the registry spells them:
/// `name`, `Type::name`, and a closure unit as `name::label`.
#[cfg(test)]
pub(super) fn declared_functions(source: &Source) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for item in &source.syntax.items {
        match item {
            Item::Fn(function) if !test_only(&function.attrs) => {
                names.insert(function.sig.ident.to_string());
            }
            Item::Impl(item) if !test_only(&item.attrs) => {
                let owner = type_name(&item.self_ty).unwrap_or_default();
                for method in &item.items {
                    if let ImplItem::Fn(method) = method
                        && !test_only(&method.attrs)
                    {
                        names.insert(format!("{owner}::{}", method.sig.ident));
                    }
                }
            }
            _ => {}
        }
    }
    names
}

struct Callee {
    feature: String,
    file: String,
    function: String,
    role: &'static str,
}

/// Every function of feature code by its absolute path, with the paths a
/// parent module re-exports it under.
fn callees(app: &[Source], features: &Features) -> BTreeMap<String, Callee> {
    let mut table = BTreeMap::new();
    let mut aliases = Vec::new();
    for source in app {
        let Place::Feature(feature) = features.place(&source.file) else {
            continue;
        };
        let module = source.module();
        let exports = Imports::from_items(source.syntax.items.iter().filter(|item| {
            matches!(item, Item::Use(entry) if !matches!(entry.vis, syn::Visibility::Inherited))
        }));
        for (alias, path) in exports.into_paths() {
            let target = match path.first().map(String::as_str) {
                Some("crate" | "self" | "super") => Imports::absolute(path, &module),
                _ => path,
            };
            aliases.push((format!("{module}::{alias}"), target.join("::")));
        }
        for item in &source.syntax.items {
            match item {
                Item::Fn(function) if !test_only(&function.attrs) => {
                    table.insert(
                        format!("{module}::{}", function.sig.ident),
                        Callee {
                            feature: feature.clone(),
                            file: source.file.clone(),
                            function: function.sig.ident.to_string(),
                            role: function_role(source, function),
                        },
                    );
                }
                Item::Impl(item) if !test_only(&item.attrs) => {
                    let owner = type_name(&item.self_ty).unwrap_or_default();
                    for method in &item.items {
                        if let ImplItem::Fn(method) = method
                            && !test_only(&method.attrs)
                        {
                            table.insert(
                                format!("{module}::{owner}::{}", method.sig.ident),
                                Callee {
                                    feature: feature.clone(),
                                    file: source.file.clone(),
                                    function: format!("{owner}::{}", method.sig.ident),
                                    role: role(&method.sig),
                                },
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }
    for (alias, target) in aliases {
        if let Some(callee) = table.get(&target) {
            let copy = Callee {
                feature: callee.feature.clone(),
                file: callee.file.clone(),
                function: callee.function.clone(),
                role: callee.role,
            };
            table.entry(alias).or_insert(copy);
        }
    }
    table
}

/// One execution path: the features commanded so far and the steps, in order.
#[derive(Clone, Default)]
struct Path {
    features: BTreeSet<String>,
    steps: Vec<String>,
    /// The path returned: later code is not on it.
    done: bool,
}

struct Walker<'a> {
    callees: &'a BTreeMap<String, Callee>,
    owners: &'a BTreeSet<(&'a str, &'a str)>,
    imports: &'a Imports,
    module: &'a str,
    feature: &'a str,
    /// Alternatives: each is one possible path to the current point.
    paths: Vec<Path>,
    /// The struct field the next closure is given to.
    field: Option<String>,
    /// Locals that hold another feature's state, and whose feature it is.
    bindings: BTreeMap<String, String>,
    units: Vec<(String, Path)>,
}

impl<'a> Walker<'a> {
    fn new(parent: &Walker<'a>) -> Self {
        Self {
            callees: parent.callees,
            owners: parent.owners,
            imports: parent.imports,
            module: parent.module,
            feature: parent.feature,
            paths: vec![Path::default()],
            field: None,
            bindings: parent.bindings.clone(),
            units: Vec::new(),
        }
    }

    fn best(&self) -> Path {
        self.paths
            .iter()
            .max_by_key(|path| (path.features.len(), path.steps.len()))
            .cloned()
            .unwrap_or_default()
    }

    fn command(&mut self, callee: &Callee) {
        self.add(
            &callee.feature,
            format!("{}::{}", callee.feature, callee.function),
        );
    }

    fn add(&mut self, feature: &str, step: String) {
        for path in self.paths.iter_mut().filter(|path| !path.done) {
            path.features.insert(feature.to_owned());
            path.steps.push(step.clone());
        }
    }

    /// The feature whose state `expr` reaches through a foreign call or a
    /// binding of one, as in `root::player::player(ui).main().key`.
    fn reaches(&self, expr: &Expr) -> Option<String> {
        match expr {
            Expr::Call(call) => {
                let Expr::Path(path) = call.func.as_ref() else {
                    return None;
                };
                let parts = self.imports.resolve(&path.path, self.module);
                let direct = parts.join("::");
                let callee = self
                    .callees
                    .get(&direct)
                    .or_else(|| self.callees.get(&format!("{}::{direct}", self.module)))?;
                (callee.feature != self.feature
                    && !self
                        .owners
                        .contains(&(callee.file.as_str(), callee.function.as_str())))
                .then(|| callee.feature.clone())
            }
            Expr::MethodCall(call) => self.reaches(&call.receiver),
            Expr::Field(field) => self.reaches(&field.base),
            Expr::Path(path) => path
                .path
                .get_ident()
                .and_then(|name| self.bindings.get(&name.to_string()).cloned()),
            Expr::Paren(inner) => self.reaches(&inner.expr),
            Expr::Reference(inner) => self.reaches(&inner.expr),
            Expr::Try(inner) => self.reaches(&inner.expr),
            Expr::Unary(inner) => self.reaches(&inner.expr),
            _ => None,
        }
    }

    fn bind(&mut self, pattern: &syn::Pat, init: &Expr) {
        let Some(feature) = self.reaches(init) else {
            return;
        };
        struct Names(Vec<String>);
        impl<'ast> Visit<'ast> for Names {
            fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
                self.0.push(pat.ident.to_string());
            }
        }
        let mut names = Names(Vec::new());
        names.visit_pat(pattern);
        for name in names.0 {
            self.bindings.insert(name, feature.clone());
        }
    }

    fn call_target(&self, path: &syn::Path) -> Option<&'a Callee> {
        let parts = self.imports.resolve(path, self.module);
        let direct = parts.join("::");
        let relative = format!("{}::{direct}", self.module);
        let callee = self
            .callees
            .get(&direct)
            .or_else(|| self.callees.get(&relative))?;
        (callee.role == "command"
            && callee.feature != self.feature
            && !self
                .owners
                .contains(&(callee.file.as_str(), callee.function.as_str())))
        .then_some(callee)
    }

    /// Walk `expr` as alternatives, from the paths as they are now.
    fn branch(&mut self, expr: impl FnOnce(&mut Self)) -> Vec<Path> {
        let before = self.paths.clone();
        expr(self);
        std::mem::replace(&mut self.paths, before)
    }

    fn join(&mut self, branches: Vec<Vec<Path>>) {
        // Two paths with the same features and the same end are one alternative.
        // Paths that returned never take later steps, so they are kept apart
        // from the ones that continue and cannot push those out.
        let mut seen = BTreeSet::new();
        let mut paths: Vec<Path> = branches
            .into_iter()
            .flatten()
            .filter(|path| seen.insert((path.features.clone(), path.done)))
            .collect();
        paths.sort_by_key(|path| (path.done, std::cmp::Reverse(path.features.len())));
        paths.truncate(64);
        self.paths = paths;
    }

    fn unit(&mut self, label: String, closure: &ExprClosure) {
        let mut inner = Walker::new(self);
        inner.visit_expr(&closure.body);
        self.units.push((label.clone(), inner.best()));
        self.units.extend(
            inner
                .units
                .into_iter()
                .map(|(name, path)| (format!("{label}::{name}"), path)),
        );
    }

    /// Handle the argument of a call: a closure that runs on the spot stays in
    /// this path, any other is a unit of its own.
    fn argument(&mut self, callee: &str, argument: &Expr) {
        if let Expr::Closure(closure) = argument {
            if IMMEDIATE.contains(&callee) {
                visit::visit_expr_closure(self, closure);
            } else {
                let label = self.field.take().unwrap_or_else(|| callee.to_owned());
                self.unit(label, closure);
            }
        } else {
            self.visit_expr(argument);
        }
    }
}

impl<'ast> Visit<'ast> for Walker<'_> {
    fn visit_item(&mut self, _: &'ast Item) {}

    fn visit_field_value(&mut self, value: &'ast FieldValue) {
        let label = match &value.member {
            syn::Member::Named(name) => Some(name.to_string()),
            syn::Member::Unnamed(_) => None,
        };
        let outer = std::mem::replace(&mut self.field, label);
        self.visit_expr(&value.expr);
        self.field = outer;
    }

    fn visit_expr_closure(&mut self, closure: &'ast ExprClosure) {
        let label = self.field.take().unwrap_or_else(|| "closure".to_owned());
        self.unit(label, closure);
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        let name = match call.func.as_ref() {
            Expr::Path(path) => path
                .path
                .segments
                .last()
                .map(|segment| segment.ident.to_string())
                .unwrap_or_default(),
            _ => String::new(),
        };
        // A field's closure is wrapped in Rc::new and the like: the field names it.
        let wrapper = matches!(name.as_str(), "new" | "from") && call.args.len() == 1;
        if !matches!(call.func.as_ref(), Expr::Path(_)) {
            self.visit_expr(&call.func);
        }
        for argument in &call.args {
            if wrapper && matches!(argument, Expr::Closure(_)) {
                let label = self.field.take().unwrap_or_else(|| "closure".to_owned());
                if let Expr::Closure(closure) = argument {
                    self.unit(label, closure);
                }
            } else {
                self.argument(&name, argument);
            }
        }
        if let Expr::Path(path) = call.func.as_ref()
            && let Some(callee) = self.call_target(&path.path)
        {
            self.command(callee);
        }
    }

    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        self.visit_expr(&call.receiver);
        let name = call.method.to_string();
        for argument in &call.args {
            self.argument(&name, argument);
        }
        // A write through a handle to another feature's state is a command.
        let verb = name.split('_').next().unwrap_or_default();
        if ACTIONS.contains(&verb)
            && let Some(feature) = self.reaches(&call.receiver)
        {
            self.add(&feature, format!("{feature}::.{name}"));
        }
    }

    fn visit_expr_return(&mut self, expr: &'ast syn::ExprReturn) {
        visit::visit_expr_return(self, expr);
        for path in &mut self.paths {
            path.done = true;
        }
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        let Some(init) = &local.init else {
            return;
        };
        self.visit_expr(&init.expr);
        self.bind(&local.pat, &init.expr);
        if let Some((_, diverges)) = &init.diverge {
            // `let ... else { ... }`: the else block ends the path.
            let mut ended = self.branch(|walk| walk.visit_expr(diverges));
            for path in &mut ended {
                path.done = true;
            }
            let kept = std::mem::take(&mut self.paths);
            self.join(vec![kept, ended]);
        }
    }

    fn visit_expr_let(&mut self, expr: &'ast syn::ExprLet) {
        self.visit_expr(&expr.expr);
        self.bind(&expr.pat, &expr.expr);
    }

    fn visit_expr_if(&mut self, branch: &'ast syn::ExprIf) {
        self.visit_expr(&branch.cond);
        let then = self.branch(|walk| walk.visit_block(&branch.then_branch));
        let other = self.branch(|walk| {
            if let Some((_, other)) = &branch.else_branch {
                walk.visit_expr(other);
            }
        });
        self.join(vec![then, other]);
    }

    fn visit_expr_match(&mut self, branch: &'ast syn::ExprMatch) {
        self.visit_expr(&branch.expr);
        let arms = branch
            .arms
            .iter()
            .map(|arm| {
                self.branch(|walk| {
                    if let Some((_, guard)) = &arm.guard {
                        walk.visit_expr(guard);
                    }
                    walk.visit_expr(&arm.body);
                })
            })
            .collect();
        self.join(arms);
    }
}

pub(super) struct Site {
    pub file: String,
    pub function: String,
    pub features: BTreeSet<String>,
    pub steps: Vec<String>,
}

pub(super) struct Analysis {
    pub sites: Vec<Site>,
    /// Files that no row of the feature map covers. Never dropped silently.
    pub unmapped: Vec<String>,
}

impl Analysis {
    pub fn site_rows(&self) -> Vec<String> {
        self.sites
            .iter()
            .map(|site| {
                format!(
                    "{}\t{}\t{}\t{}",
                    site.file,
                    site.function,
                    site.features.iter().cloned().collect::<Vec<_>>().join(","),
                    site.steps.join(";")
                )
            })
            .collect()
    }
}

pub(super) fn analyze(app: &[Source]) -> Analysis {
    analyze_with(app, &Features::builtin(), &Registry::builtin())
}

pub(super) fn analyze_with(app: &[Source], features: &Features, registry: &Registry) -> Analysis {
    let callees = callees(app, features);
    let owners = registry.owners();
    let mut sites = Vec::new();
    let mut unmapped = Vec::new();
    for source in app {
        let feature = match features.place(&source.file) {
            Place::Feature(feature) => feature,
            Place::NotFeatureCode => continue,
            Place::Unmapped => {
                unmapped.push(source.file.clone());
                continue;
            }
        };
        let imports = Imports::from_items(&source.syntax.items);
        let module = source.module();
        let context = Walker {
            callees: &callees,
            owners: &owners,
            imports: &imports,
            module: &module,
            feature: &feature,
            paths: Vec::new(),
            field: None,
            bindings: BTreeMap::new(),
            units: Vec::new(),
        };
        let mut found = Vec::new();
        let mut unit = |name: String, block: &syn::Block| {
            let mut walk = Walker::new(&context);
            walk.visit_block(block);
            found.push((name.clone(), walk.best()));
            found.extend(
                walk.units
                    .into_iter()
                    .map(|(label, path)| (format!("{name}::{label}"), path)),
            );
        };
        for item in &source.syntax.items {
            match item {
                Item::Fn(function) if !test_only(&function.attrs) => {
                    unit(function.sig.ident.to_string(), &function.block)
                }
                Item::Impl(item) if !test_only(&item.attrs) => {
                    let owner = type_name(&item.self_ty).unwrap_or_default();
                    for method in &item.items {
                        if let ImplItem::Fn(method) = method
                            && !test_only(&method.attrs)
                        {
                            unit(format!("{owner}::{}", method.sig.ident), &method.block)
                        }
                    }
                }
                _ => {}
            }
        }
        let mut names = BTreeMap::<String, usize>::new();
        for (name, path) in found {
            let count = names.entry(name.clone()).or_default();
            *count += 1;
            let function = if *count == 1 {
                name
            } else {
                format!("{name}#{count}")
            };
            if path.features.len() >= 2 {
                sites.push(Site {
                    file: source.file.clone(),
                    function,
                    features: path.features,
                    steps: path.steps,
                });
            }
        }
    }
    unmapped.sort_unstable();
    Analysis { sites, unmapped }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAP: &str = "guide\tguide\nplayback/mod\t-\nplayback/player\tplayer\n";

    /// Two features to command, one that only answers, and the caller.
    fn tree(caller: &str, registry: &str) -> Analysis {
        let files = [
            (
                "root/b.rs",
                "pub fn open(ui: Owner) {}
                 pub fn close(ui: Owner) {}
                 pub fn is_open(ui: Owner) -> bool { true }
                 pub fn store_of(ui: Owner) -> Handle { Handle }
                 pub fn run_all(ui: Owner) { crate::root::c::show(ui); crate::root::d::hide(ui); }",
            ),
            ("root/c.rs", "pub fn show(ui: Owner) {}"),
            ("root/d.rs", "pub fn hide(ui: Owner) {}"),
            ("root/a.rs", caller),
        ];
        let app: Vec<_> = files
            .iter()
            .map(|(file, code)| Source::parse(file, "a", code))
            .collect();
        analyze_with(&app, &Features::parse(MAP), &Registry::parse(registry))
    }

    fn sites(caller: &str) -> Vec<String> {
        tree(caller, "")
            .site_rows()
            .into_iter()
            .filter(|row| row.starts_with("root/a.rs"))
            .collect()
    }

    #[test]
    fn an_unowned_two_feature_sequence_is_listed_in_order() {
        // The positive control: the report must be able to show this.
        assert_eq!(
            sites("fn go(ui: Owner) { crate::root::b::open(ui); crate::root::c::show(ui); }"),
            ["root/a.rs\tgo\tb,c\tb::open;c::show"]
        );
    }

    #[test]
    fn one_command_is_not_a_workflow_site() {
        assert!(
            sites("fn go(ui: Owner) { crate::root::b::open(ui); crate::root::b::close(ui); }")
                .is_empty()
        );
    }

    #[test]
    fn a_question_is_not_a_command() {
        assert!(
            sites(
                "fn go(ui: Owner) { if crate::root::b::is_open(ui) { crate::root::c::show(ui); } }"
            )
            .is_empty()
        );
    }

    #[test]
    fn a_match_that_sends_each_arm_to_one_feature_is_a_router() {
        let router = "fn go(ui: Owner, pick: u8) {
            match pick {
                0 => crate::root::b::open(ui),
                1 => crate::root::c::show(ui),
                _ => crate::root::d::hide(ui),
            }
        }";
        assert!(sites(router).is_empty());
        // The same arms, with a step every arm runs after, are one workflow.
        let sequence = "fn go(ui: Owner, pick: u8) {
            match pick {
                0 => crate::root::b::open(ui),
                _ => crate::root::c::show(ui),
            }
            crate::root::d::hide(ui);
        }";
        assert_eq!(sites(sequence).len(), 1);
    }

    #[test]
    fn a_step_after_an_early_return_is_on_another_path() {
        let early = "fn go(ui: Owner, quick: bool) {
            if quick { crate::root::b::open(ui); return; }
            crate::root::c::show(ui);
        }";
        assert!(sites(early).is_empty());
        let guarded = "fn go(ui: Owner) {
            let Some(x) = pick() else { crate::root::b::open(ui); return; };
            crate::root::c::show(ui);
        }";
        assert!(sites(guarded).is_empty());
        let both = "fn go(ui: Owner, quick: bool) {
            if quick { crate::root::b::open(ui); }
            crate::root::c::show(ui);
        }";
        assert_eq!(sites(both).len(), 1);
    }

    #[test]
    fn a_hook_is_its_own_site_and_its_builder_is_not_charged() {
        let builder = "fn build(ui: Owner) -> Hooks {
            Hooks {
                first: Rc::new(move || crate::root::b::open(ui)),
                second: Rc::new(move || crate::root::c::show(ui)),
                both: Rc::new(move || { crate::root::b::close(ui); crate::root::d::hide(ui); }),
            }
        }";
        assert_eq!(
            sites(builder),
            ["root/a.rs\tbuild::both\tb,d\tb::close;d::hide"]
        );
        // A closure given to a call is a unit named by the call.
        let effect = "fn bind(ui: Owner) {
            effect(move || { crate::root::b::open(ui); crate::root::c::show(ui); });
        }";
        assert_eq!(
            sites(effect),
            ["root/a.rs\tbind::effect\tb,c\tb::open;c::show"]
        );
        // One that runs on the spot is part of the function.
        let now = "fn go(ui: Owner) {
            untracked(|| crate::root::b::open(ui));
            crate::root::c::show(ui);
        }";
        assert_eq!(sites(now), ["root/a.rs\tgo\tb,c\tb::open;c::show"]);
    }

    #[test]
    fn a_write_through_a_handle_to_another_feature_is_a_command() {
        let write = "fn go(ui: Owner) {
            let handle = crate::root::b::store_of(ui);
            handle.main().resume_ms.set(1);
            crate::root::c::show(ui);
        }";
        assert_eq!(sites(write), ["root/a.rs\tgo\tb,c\tb::.set;c::show"]);
        // A read through the same handle is not.
        let read = "fn go(ui: Owner) {
            let handle = crate::root::b::store_of(ui);
            let _ = handle.main().resume_ms.get();
            crate::root::c::show(ui);
        }";
        assert!(sites(read).is_empty());
    }

    #[test]
    fn calling_an_owner_is_not_a_command_to_its_feature() {
        let caller = "fn go(ui: Owner) { crate::root::b::run_all(ui); crate::root::d::hide(ui); }";
        assert_eq!(
            tree(caller, "")
                .site_rows()
                .iter()
                .filter(|row| row.starts_with("root/a.rs"))
                .count(),
            1
        );
        let registry = "root/b.rs\trun_all\towner\tRun all\tRuns both in one order.\n";
        let analysis = tree(caller, registry);
        assert!(
            analysis
                .site_rows()
                .iter()
                .all(|row| !row.starts_with("root/a.rs"))
        );
        // The owner itself is still found: the report exempts it by its row.
        assert!(
            analysis
                .site_rows()
                .iter()
                .any(|row| row.starts_with("root/b.rs\trun_all\t"))
        );
    }

    #[test]
    fn a_file_with_no_feature_is_reported_and_composition_is_ignored() {
        let features = Features::parse(MAP);
        assert_eq!(
            features.place("root/live_tune/selection.rs"),
            Place::Feature("live_tune".into())
        );
        assert_eq!(
            features.place("guide/header.rs"),
            Place::Feature("guide".into())
        );
        assert_eq!(
            features.place("playback/player/resume.rs"),
            Place::Feature("player".into())
        );
        assert_eq!(features.place("playback/mod.rs"), Place::NotFeatureCode);
        assert_eq!(features.place("shell/app.rs"), Place::NotFeatureCode);
        assert_eq!(features.place("lib.rs"), Place::NotFeatureCode);
        // A neighbour of a mapped name is not mapped by it.
        assert_eq!(features.place("playback/player_keys.rs"), Place::Unmapped);
        assert_eq!(features.place("playback/new_feature.rs"), Place::Unmapped);
        assert_eq!(features.place("brand_new_tree/x.rs"), Place::Unmapped);
        let app = [Source::parse("playback/new_feature.rs", "x", "fn go() {}")];
        let analysis = analyze_with(&app, &features, &Registry::parse(""));
        assert_eq!(analysis.unmapped, ["playback/new_feature.rs"]);
    }

    fn app() -> Vec<Source> {
        let (root, files) = super::super::super::source::app_sources();
        files
            .iter()
            .map(|path| {
                let file = super::super::super::files::file_name(&root, path);
                Source::parse(&file, "x", &std::fs::read_to_string(path).unwrap())
            })
            .collect()
    }

    #[test]
    fn every_source_file_has_a_feature_or_is_not_feature_code() {
        let analysis = analyze(&app());
        assert!(
            analysis.unmapped.is_empty(),
            "add these files to architecture-data/feature-map.tsv (use - for a file that is \
             not feature code): {:?}",
            analysis.unmapped
        );
    }

    #[test]
    fn the_feature_map_names_modules_of_root() {
        let (root, files) = super::super::super::source::app_sources();
        let modules: BTreeSet<_> = files
            .iter()
            .map(|path| super::super::super::files::file_name(&root, path))
            .filter_map(|file| file.strip_prefix("root/").map(str::to_owned))
            .map(|file| file.split(['/', '.']).next().unwrap().to_owned())
            .collect();
        for feature in Features::builtin().names() {
            assert!(
                modules.contains(feature),
                "{feature} is not a module of root/"
            );
        }
    }

    #[test]
    fn every_registered_function_exists_in_its_file() {
        let sources = app();
        for entry in &Registry::builtin().rows {
            let source = sources
                .iter()
                .find(|source| source.file == entry.file)
                .unwrap_or_else(|| panic!("{} is not a source file", entry.file));
            let declared = declared_functions(source);
            assert!(
                declared.iter().any(|name| {
                    entry.function == *name || entry.function.starts_with(&format!("{name}::"))
                }),
                "{} has no function {}: remove or rename its row in operation-owners.tsv",
                entry.file,
                entry.function
            );
        }
    }
}
