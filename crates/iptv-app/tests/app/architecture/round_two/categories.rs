//! Review hints for the coupling report. A signature suggests a role, while
//! the caller determines whether it participates in an ordered protocol.

use std::collections::{BTreeMap, BTreeSet};

use syn::visit::{self, Visit};
use syn::{Expr, Item, Signature};

use super::source::{Imports, Source, return_type, test_only, type_name};

/// Use the same semantics for feature operations and for entry points which
/// retain their historical classification and window evidence in root-functions.
pub(super) fn role(signature: &Signature) -> &'static str {
    let name = signature.ident.to_string();
    let noun = name.strip_suffix("_untracked").unwrap_or(&name);
    let verb = noun.split('_').next().unwrap_or_default();
    let Some(result) = return_type(&signature.output) else {
        return "command";
    };
    // The report does not infer effects across crate boundaries. Use the API's
    // naming conventions for value-returning actions (e.g. set_paused -> bool).
    const ACTIONS: &[&str] = &[
        "accept",
        "activate",
        "admit",
        "apply",
        "back",
        "begin",
        "bind",
        "bump",
        "cancel",
        "change",
        "choose",
        "clear",
        "close",
        "command",
        "commit",
        "configure",
        "defer",
        "dispatch",
        "expire",
        "handle",
        "hide",
        "invalidate",
        "key",
        "load",
        "mark",
        "notify",
        "offer",
        "open",
        "perform",
        "pick",
        "prompt",
        "probe",
        "refresh",
        "refuse",
        "remove",
        "replace",
        "report",
        "request",
        "reset",
        "restore",
        "reuse",
        "retain",
        "run",
        "save",
        "select",
        "set",
        "settle",
        "show",
        "start",
        "step",
        "stop",
        "submit",
        "supersede",
        "take",
        "toggle",
        "tune",
        "update",
    ];
    if matches!(result, syn::Type::Tuple(tuple) if tuple.elems.is_empty()) {
        "command"
    } else if matches!(
        verb,
        "can" | "may" | "should" | "supports" | "allowed" | "available" | "supported"
    ) || [
        "_restriction",
        "_reason",
        "_blocked",
        "_allowed",
        "_offered",
        "_matches",
    ]
    .iter()
    .any(|suffix| noun.ends_with(suffix))
    {
        "decision"
    } else if name.ends_with("_untracked")
        || matches!(noun, "open_kind" | "pick_from" | "show_channel_logos")
    {
        // These getter names look imperative but read the current selection or a setting.
        "fact"
    } else if ACTIONS.contains(&verb)
        || noun.starts_with("try_reserve_")
        || matches!(noun, "browse_tick" | "focus_preview")
    {
        // Tick and focus_preview update state and return the resulting effect or movement.
        "command"
    } else {
        "fact"
    }
}

/// A composed boolean answer and an immediate, untracked read of that answer
/// are both decisions. Plain boolean getters remain facts.
pub(super) fn function_role(source: &Source, f: &syn::ItemFn) -> &'static str {
    let kind = role(&f.sig);
    if kind != "fact" || return_type(&f.sig.output).and_then(type_name).as_deref() != Some("bool") {
        return kind;
    }
    if composed(f) {
        return "decision";
    }
    if let [syn::Stmt::Expr(Expr::Call(call), None)] = f.block.stmts.as_slice()
        && let Expr::Path(path) = call.func.as_ref()
        && path
            .path
            .segments
            .last()
            .is_some_and(|s| s.ident == "untracked")
        && let Some(Expr::Closure(read)) = call.args.first()
        && let Expr::Call(query) = read.body.as_ref()
        && let Expr::Path(target) = query.func.as_ref()
        && let Some(name) = target.path.get_ident()
        && source.syntax.items.iter().any(|item| {
            matches!(item, Item::Fn(inner) if inner.sig.ident == *name && !test_only(&inner.attrs)
                && (composed(inner) || role(&inner.sig) == "decision"))
        })
    {
        return "decision";
    }
    kind
}

fn composed(f: &syn::ItemFn) -> bool {
    matches!(f.block.stmts.last(), Some(syn::Stmt::Expr(Expr::Binary(test), None))
        if matches!(test.op, syn::BinOp::Or(_) | syn::BinOp::And(_)))
}

#[derive(Default)]
struct Notice(bool);

impl<'ast> Visit<'ast> for Notice {
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        self.0 |= call.method == "notify";
        visit::visit_expr_method_call(self, call);
    }
}

/// Match an effectful boolean guard to a same-named predicate in its feature
/// root. An action with an explicit imperative name stays a command.
pub(super) fn roles(sources: &[Source]) -> Vec<String> {
    let mut guards = BTreeSet::new();
    let mut roles = BTreeMap::new();
    let mut aliases = Vec::new();
    for source in sources {
        let module = source.module();
        if !module.starts_with("root::") && !module.starts_with("stores::") {
            continue;
        }
        let exports = Imports::from_items(source.syntax.items.iter().filter(|item| {
            matches!(item, Item::Use(entry) if !matches!(entry.vis, syn::Visibility::Inherited))
        }));
        for (alias, path) in exports.into_paths() {
            // Preserve the anchor before absolute() removes a leading crate.
            let target = match path.first().map(String::as_str) {
                Some("crate" | "self" | "super" | "root" | "stores") => {
                    Imports::absolute(path, &module).join("::")
                }
                _ => format!("{module}::{}", path.join("::")),
            };
            aliases.push((format!("{module}::{alias}"), target));
        }
        for item in &source.syntax.items {
            match item {
                Item::Fn(f) if !test_only(&f.attrs) => {
                    let symbol = format!("{module}::{}", f.sig.ident);
                    let name = f.sig.ident.to_string();
                    let kind = if name.starts_with("build_")
                        || matches!(name.as_str(), "hooks" | "ports")
                        || return_type(&f.sig.output).and_then(type_name).as_deref() == Some("View")
                    {
                        "wiring"
                    } else {
                        function_role(source, f)
                    };
                    roles.insert(symbol, kind);
                }
                Item::Impl(i) if !test_only(&i.attrs) && module.starts_with("stores::") => {
                    for method in &i.items {
                        if let syn::ImplItem::Fn(m) = method
                            && !test_only(&m.attrs)
                            && return_type(&m.sig.output).and_then(type_name).as_deref()
                                == Some("bool")
                            && role(&m.sig) == "decision"
                        {
                            let mut notice = Notice::default();
                            notice.visit_block(&m.block);
                            if notice.0 {
                                guards.insert(format!(
                                    "{}::{}",
                                    module.replacen("stores::", "root::", 1),
                                    m.sig.ident
                                ));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    for symbol in guards {
        if roles.get(&symbol) == Some(&"decision") {
            roles.insert(symbol, "guard");
        }
    }
    for (alias, target) in aliases {
        if let Some(&kind) = roles.get(&target) {
            roles.entry(alias).or_insert(kind);
        }
    }
    roles
        .into_iter()
        .map(|(symbol, kind)| format!("{symbol}\t{kind}"))
        .collect()
}

/// Candidate pairs share a lexical path. Separate sibling branches and
/// callbacks so a builder wiring independent handlers does not pair them.
/// This is not a control flow graph. Macros and interprocedural paths are opaque.
pub(super) fn candidates(app: &[Source], runtime: &[Source]) -> Vec<String> {
    let mut rows = BTreeSet::new();
    for (sources, prefix) in [(app, ""), (runtime, "runtime/")] {
        for source in sources {
            let mut paths = Paths {
                file: format!("{prefix}{}", source.file),
                module: source.module(),
                imports: Imports::from_items(&source.syntax.items),
                caller: String::new(),
                seen: BTreeMap::new(),
                rows: &mut rows,
            };
            for item in &source.syntax.items {
                match item {
                    Item::Fn(f) if !test_only(&f.attrs) => {
                        paths.function(f.sig.ident.to_string(), &f.block)
                    }
                    Item::Impl(i) if !test_only(&i.attrs) => {
                        let owner = type_name(&i.self_ty).unwrap_or_default();
                        for method in &i.items {
                            if let syn::ImplItem::Fn(m) = method
                                && !test_only(&m.attrs)
                            {
                                paths.function(format!("{owner}::{}", m.sig.ident), &m.block);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    rows.into_iter().collect()
}

struct Paths<'a> {
    file: String,
    module: String,
    imports: Imports,
    caller: String,
    seen: BTreeMap<String, BTreeSet<String>>,
    rows: &'a mut BTreeSet<String>,
}

impl Paths<'_> {
    fn function(&mut self, caller: String, block: &syn::Block) {
        self.caller = caller;
        self.seen.clear();
        self.visit_block(block);
    }

    fn observe(&mut self, feature: String, name: String) {
        let seen = self.seen.entry(feature).or_default();
        for prev in seen.iter().filter(|prev| **prev != name) {
            self.rows
                .insert(format!("{}\t{}\t{prev}\t{name}", self.file, self.caller));
        }
        seen.insert(name);
    }
}

impl<'ast> Visit<'ast> for Paths<'_> {
    fn visit_item(&mut self, _: &'ast Item) {}

    fn visit_expr(&mut self, expr: &'ast Expr) {
        match expr {
            Expr::If(branch) => {
                self.visit_expr(&branch.cond);
                let before = self.seen.clone();
                self.visit_block(&branch.then_branch);
                let then = std::mem::replace(&mut self.seen, before);
                if let Some((_, other)) = &branch.else_branch {
                    self.visit_expr(other);
                }
                for (feature, names) in then {
                    self.seen.entry(feature).or_default().extend(names);
                }
            }
            Expr::Match(branch) => {
                self.visit_expr(&branch.expr);
                let before = self.seen.clone();
                let mut after = before.clone();
                for arm in &branch.arms {
                    self.seen.clone_from(&before);
                    self.visit_arm(arm);
                    for (feature, names) in std::mem::take(&mut self.seen) {
                        after.entry(feature).or_default().extend(names);
                    }
                }
                self.seen = after;
            }
            Expr::Closure(_) | Expr::Async(_) => {
                let parent = std::mem::take(&mut self.seen);
                visit::visit_expr(self, expr);
                self.seen = parent;
            }
            Expr::Call(call) => {
                if let Expr::Path(path) = call.func.as_ref() {
                    let parts = self.imports.resolve(&path.path, &self.module);
                    // NSH's untracked executes the closure immediately in the current action.
                    if parts.last().is_some_and(|name| name == "untracked")
                        && let Some(Expr::Closure(body)) = call.args.first()
                        && call.args.len() == 1
                    {
                        self.visit_expr(&body.body);
                        return;
                    }
                    visit::visit_expr_call(self, call);
                    if let [root, feature, name] = parts.as_slice()
                        && root == "root"
                        && name.starts_with(char::is_lowercase)
                    {
                        self.observe(feature.clone(), parts.join("::"));
                    }
                } else {
                    visit::visit_expr_call(self, call);
                }
            }
            Expr::MethodCall(call) => {
                visit::visit_expr_method_call(self, call);
                if (call.method == "track_import_cancel" || call.method == "submit_import")
                    && let Expr::Path(receiver) = call.receiver.as_ref()
                {
                    let receiver = self
                        .imports
                        .resolve(&receiver.path, &self.module)
                        .join("::");
                    let key = format!("method:{receiver}");
                    let name = format!("{receiver}.{}", call.method);
                    if call.method == "track_import_cancel" {
                        self.seen.entry(key).or_default().insert(name);
                    } else if self.seen.contains_key(&key) {
                        self.observe(key, name);
                    }
                }
            }
            _ => visit::visit_expr(self, expr),
        }
    }
}
