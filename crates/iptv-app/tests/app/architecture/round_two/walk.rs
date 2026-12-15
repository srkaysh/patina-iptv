//! Records source observations with lexical store bindings before resolving
//! root forwarders and assigning crossing routes.

use std::collections::{BTreeMap, BTreeSet};

use syn::visit::{self, Visit};
use syn::{
    Block, Expr, ExprCall, ExprClosure, ExprField, ExprMethodCall, ExprStruct, FnArg, Item, Local,
    Pat, Stmt, Type, Visibility,
};

use super::model::{Operation, Route};
use super::source::{
    Imports, Index, Source, Value, binding, is_coordinator, member_name, parameter_name, tail_expr,
    test_only, type_name,
};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Target {
    Operation(Operation),
    Root(String),
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Call {
    pub target: Target,
    pub route: Route,
    pub variant: Option<String>,
}

#[derive(Debug)]
pub(super) struct Hook {
    pub consumer: String,
    pub field: String,
    pub calls: Vec<Call>,
    pub returns: Vec<(String, Vec<Call>)>,
    pub enum_params: BTreeSet<String>,
    pub dispatch: Vec<(String, String, Vec<Call>)>,
}

#[derive(Debug)]
pub(super) struct Transfer {
    pub consumer: String,
    pub calls: Vec<Call>,
    pub route: Route,
}

#[derive(Default)]
pub(super) struct EffectCalls {
    pub tracked: BTreeSet<Call>,
    pub reached: BTreeSet<Call>,
}

#[derive(Default)]
pub(super) struct Observations {
    pub calls: Vec<Call>,
    pub hooks: Vec<Hook>,
    pub transfers: Vec<Transfer>,
    pub variant_refs: BTreeSet<(String, String)>,
    pub screen_refs: BTreeSet<String>,
    pub overlay_refs: BTreeMap<String, usize>,
    pub absent: Vec<(String, String)>,
    pub effects: usize,
    pub effect_calls: Vec<EffectCalls>,
    pub registrations: usize,
    pub callbacks: usize,
    pub builds_store: bool,
    pub calls_parameter: bool,
}

pub(super) struct Function {
    pub name: String,
    pub visible: bool,
    pub role: &'static str,
    pub observations: Observations,
}

pub(super) fn functions(source: &Source, index: &Index) -> Vec<Function> {
    let imports = Imports::from_items(&source.syntax.items);
    let mut functions = Vec::new();
    for item in &source.syntax.items {
        match item {
            Item::Fn(function) if !test_only(&function.attrs) => {
                let is_ingress =
                    source.file == "wiring/runtime_events.rs" && function.sig.ident == "apply";
                if is_ingress
                    && let Some((dispatch, statements)) =
                        event_dispatch(&function.sig, &function.block)
                {
                    for arm in &dispatch.arms {
                        let Some(event) = variant_pattern_name(&arm.pat) else {
                            continue;
                        };
                        let mut walk = Walk::new(source, index, &imports);
                        walk.bind_parameters(&function.sig, None);
                        // Preceding statements establish bindings for each arm.
                        // Their calls belong to the ingress setup, not to events.
                        for statement in statements {
                            walk.visit_stmt(statement);
                        }
                        walk.observations = Observations::default();
                        walk.visit_arm(arm);
                        functions.push(Function {
                            name: format!("event::{event}"),
                            visible: false,
                            role: "command",
                            observations: walk.observations,
                        });
                    }
                } else {
                    functions.push(Function {
                        name: function.sig.ident.to_string(),
                        visible: !matches!(function.vis, Visibility::Inherited),
                        role: super::categories::function_role(source, function),
                        observations: observe(
                            source,
                            index,
                            &imports,
                            &function.sig,
                            None,
                            &function.block,
                        ),
                    });
                }
            }
            Item::Impl(item) if !test_only(&item.attrs) => {
                let ty = type_name(&item.self_ty).unwrap_or_default();
                for method in &item.items {
                    if let syn::ImplItem::Fn(method) = method
                        && !test_only(&method.attrs)
                    {
                        functions.push(Function {
                            name: format!("{ty}::{}", method.sig.ident),
                            visible: !matches!(method.vis, Visibility::Inherited),
                            role: super::categories::role(&method.sig),
                            observations: observe(
                                source,
                                index,
                                &imports,
                                &method.sig,
                                Some(&item.self_ty),
                                &method.block,
                            ),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    functions
}

fn event_dispatch<'e>(
    signature: &syn::Signature,
    body: &'e Block,
) -> Option<(&'e syn::ExprMatch, &'e [Stmt])> {
    let event = signature.inputs.iter().find_map(|param| {
        let FnArg::Typed(param) = param else {
            return None;
        };
        (type_name(&param.ty).as_deref() == Some("RuntimeEvent"))
            .then(|| binding(&param.pat))
            .flatten()
    })?;
    for (index, statement) in body.stmts.iter().enumerate() {
        if let Stmt::Expr(Expr::Match(dispatch), _) = statement
            && matches!(dispatch.expr.as_ref(), Expr::Path(path) if path.path.is_ident(&event))
        {
            return Some((dispatch, &body.stmts[..index]));
        }
    }
    None
}

fn variant_pattern_name(pattern: &Pat) -> Option<String> {
    let path = match pattern {
        Pat::Path(path) => &path.path,
        Pat::Struct(pattern) => &pattern.path,
        Pat::TupleStruct(pattern) => &pattern.path,
        _ => return None,
    };
    path.segments
        .last()
        .map(|segment| segment.ident.to_string())
}

fn fact_symbol(ty: &str, member: &str) -> String {
    if matches!(ty, "Player" | "Stream") {
        format!("{ty}::{member}")
    } else {
        member.to_owned()
    }
}

fn observe(
    source: &Source,
    index: &Index,
    imports: &Imports,
    sig: &syn::Signature,
    self_ty: Option<&Type>,
    block: &Block,
) -> Observations {
    let mut walk = Walk::new(source, index, imports);
    walk.bind_parameters(sig, self_ty);
    walk.visit_block(block);
    walk.observations
}

#[derive(Clone, Default)]
struct Binding {
    value: Option<Value>,
    inputs: Vec<Call>,
}

struct Walk<'a> {
    source: &'a Source,
    index: &'a Index,
    imports: &'a Imports,
    module: String,
    full: bool,
    effect: Option<EffectCalls>,
    untracked: bool,
    follow_local_inputs: bool,
    scopes: Vec<BTreeMap<String, Binding>>,
    block_imports: Vec<Imports>,
    callable_parameters: BTreeSet<String>,
    observations: Observations,
}

impl<'a> Walk<'a> {
    fn new(source: &'a Source, index: &'a Index, imports: &'a Imports) -> Self {
        Self {
            source,
            index,
            imports,
            module: source.module(),
            full: true,
            effect: None,
            untracked: false,
            follow_local_inputs: true,
            scopes: vec![BTreeMap::new()],
            block_imports: Vec::new(),
            callable_parameters: BTreeSet::new(),
            observations: Observations::default(),
        }
    }

    fn scoped<R>(&mut self, visit: impl FnOnce(&mut Self) -> R) -> R {
        self.scopes.push(BTreeMap::new());
        let result = visit(self);
        self.scopes.pop();
        result
    }

    fn bind_parameters(&mut self, sig: &syn::Signature, self_ty: Option<&Type>) {
        for param in &sig.inputs {
            if let Some(name) = parameter_name(param) {
                let ty = match param {
                    FnArg::Receiver(_) => self_ty,
                    FnArg::Typed(typed) => Some(typed.ty.as_ref()),
                };
                if ty.is_some_and(callable_type) {
                    self.callable_parameters.insert(name.clone());
                }
                let value = ty.and_then(|ty| self.index.value(ty, self.imports, &self.module));
                self.bind(name, value);
            }
        }
    }

    fn bind(&mut self, name: String, value: Option<Value>) {
        self.scopes.last_mut().expect("at least one scope").insert(
            name,
            Binding {
                value,
                ..Binding::default()
            },
        );
    }

    fn local_binding(&self, name: &str) -> Option<&Binding> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name))
    }

    fn local_value(&self, name: &str) -> Option<Value> {
        self.local_binding(name)?.value.clone()
    }

    fn bind_inputs(&mut self, pattern: &Pat, value: &Expr, inputs: Vec<Call>) {
        if let Some(name) = binding(pattern) {
            if let Some(binding) = self
                .scopes
                .last_mut()
                .and_then(|scope| scope.get_mut(&name))
            {
                binding.inputs = inputs;
            }
        } else if let (Pat::Tuple(pattern), Expr::Tuple(values)) = (pattern, value) {
            for (pattern, value) in pattern.elems.iter().zip(&values.elems) {
                let inputs = self.subwalk(|walk| walk.visit_expr(value)).calls;
                self.bind_inputs(pattern, value, inputs);
            }
        }
    }

    fn infer(&self, expr: &Expr) -> Option<Value> {
        match expr {
            Expr::Path(path) if path.path.segments.len() == 1 => {
                self.local_value(&path.path.segments[0].ident.to_string())
            }
            Expr::Reference(reference) => self.infer(&reference.expr),
            Expr::Paren(paren) => self.infer(&paren.expr),
            Expr::Group(group) => self.infer(&group.expr),
            Expr::Try(expr) => self.infer(&expr.expr),
            Expr::Struct(value) => {
                let path = self.imports.resolve(&value.path, &self.module);
                self.index.named_value(path.last()?)
            }
            Expr::Tuple(tuple) => Some(Value::Tuple(
                tuple.elems.iter().map(|part| self.infer(part)).collect(),
            )),
            Expr::Field(field) => {
                let name = member_name(&field.member);
                match self.infer(&field.base)? {
                    Value::Window => self.index.named_value(self.index.window.get(&name)?),
                    Value::Facts(ty) => {
                        let info = self.index.structs.get(&ty)?;
                        let field = info.fields.get(&name)?;
                        self.index
                            .value(field, self.imports, &self.module)
                            .or_else(|| {
                                Some(Value::Fact(info.owner.clone(), fact_symbol(&ty, &name)))
                            })
                    }
                    Value::Projection(owner, symbol) => {
                        Some(Value::Fact(owner, format!("{symbol}.{name}")))
                    }
                    Value::Tuple(parts) => {
                        let syn::Member::Unnamed(index) = &field.member else {
                            return None;
                        };
                        parts.get(index.index as usize)?.clone()
                    }
                    Value::Store(_) | Value::Fact(_, _) | Value::Kit => None,
                }
            }
            Expr::Call(call) => {
                let path = match call.func.as_ref() {
                    Expr::Path(path) => self.absolute_path(&path.path),
                    _ => return None,
                };
                if path.as_slice() == ["Some"] {
                    return self.infer(call.args.first()?);
                }
                if let [.., ty, method] = path.as_slice()
                    && matches!(method.as_str(), "of" | "default" | "new" | "from")
                    && let Some(value) = self.index.named_value(ty)
                {
                    return Some(value);
                }
                self.index.root_returns.get(&self.root_key(&path)?).cloned()
            }
            Expr::MethodCall(call) => {
                let method = call.method.to_string();
                if method == "run"
                    && let Some(Expr::Path(lookup)) = call.args.first()
                    && let [.., ty, member] = self.absolute_path(&lookup.path).as_slice()
                    && ty == "WindowSet"
                    && member == "lookup"
                {
                    return Some(Value::Window);
                }
                let receiver = self.infer(&call.receiver)?;
                if matches!(
                    method.as_str(),
                    "unwrap" | "expect" | "unwrap_or_default" | "as_ref" | "clone" | "copied"
                ) {
                    return Some(receiver);
                }
                match receiver {
                    Value::Window => {
                        let field = if method == "main" {
                            let Expr::Closure(projection) = call.args.first()? else {
                                return None;
                            };
                            let Expr::Field(field) = projection.body.as_ref() else {
                                return None;
                            };
                            member_name(&field.member)
                        } else {
                            method
                        };
                        self.index.named_value(self.index.window.get(&field)?)
                    }
                    Value::Store(owner) => self.index.store_returns.get(&(owner, method)).cloned(),
                    Value::Facts(ty) => self.index.facts_returns.get(&(ty, method)).cloned(),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn absolute_path(&self, path: &syn::Path) -> Vec<String> {
        let imports = path
            .segments
            .first()
            .and_then(|first| {
                let name = first.ident.to_string();
                self.block_imports
                    .iter()
                    .rev()
                    .find(|imports| imports.contains(&name))
            })
            .unwrap_or(self.imports);
        self.index
            .canonical_path(imports.resolve(path, &self.module))
    }

    fn root_key(&self, parts: &[String]) -> Option<String> {
        let key = if parts.first().is_some_and(|part| part == "root")
            || matches!(parts, [tree, module, _] if tree == "wiring" && matches!(module.as_str(), "runtime_events" | "navigation"))
        {
            parts.join("::")
        } else if parts.len() == 1 && is_coordinator(&self.source.file) {
            format!("{}::{}", self.module, parts[0])
        } else {
            return None;
        };
        self.index.root_functions.contains(&key).then_some(key)
    }

    fn call_target(&self, path: &[String]) -> Option<Target> {
        if matches!(path, [tree, module, ..] if tree == "shell" && module == "ports") {
            // A live implementation of a store's own port and the shared
            // task, notice and keyboard ports are already counted in M4.
            return None;
        }
        if runtime_schedule_path(path) {
            return Some(Target::Operation(Operation::new("runtime", "schedule")));
        }
        if let Some(key) = self.root_key(path) {
            if matches!(
                self.index.root_returns.get(&key),
                Some(Value::Facts(_) | Value::Projection(_, _) | Value::Kit)
            ) {
                return None;
            }
            return Some(Target::Root(key));
        }
        if let [.., ty, method] = path
            && let Some(Value::Store(owner)) = self.index.named_value(ty)
        {
            return Some(Target::Operation(Operation::new(owner, method)));
        }
        if let [tree, rest @ ..] = path
            && matches!(
                tree.as_str(),
                "guide" | "playback" | "library_ui" | "screens" | "shell"
            )
            && rest.len() >= 2
        {
            let owner = self
                .index
                .feature_functions
                .get(&path.join("::"))
                .map_or(tree, |owner| owner);
            let symbol = if owner == tree {
                rest.join("::")
            } else {
                rest.last()?.clone()
            };
            return Some(Target::Operation(Operation::new(owner, symbol)));
        }

        None
    }

    fn method_target(&self, call: &ExprMethodCall) -> Option<Operation> {
        let method = call.method.to_string();
        if matches!(
            method.as_str(),
            "accessibility_covered" | "accessibility_hidden"
        ) && let Expr::Path(path) = call.receiver.as_ref()
            && let [.., ty, variant] = self.absolute_path(&path.path).as_slice()
            && ty == "Overlay"
        {
            return Some(Operation::new(
                "shell",
                format!("Overlay::{variant}.{method}"),
            ));
        }
        match self.infer(&call.receiver)? {
            Value::Store(owner)
                if !option_method(&method)
                    && !matches!(
                        self.index
                            .store_returns
                            .get(&(owner.clone(), method.clone())),
                        Some(Value::Facts(_) | Value::Projection(_, _) | Value::Kit)
                    ) =>
            {
                Some(Operation::new(owner, method))
            }
            Value::Projection(owner, symbol) if !option_method(&method) => {
                Some(Operation::new(owner, format!("{symbol}.{method}")))
            }
            Value::Facts(ty)
                if !option_method(&method)
                    && !matches!(
                        self.index.facts_returns.get(&(ty.clone(), method.clone())),
                        Some(Value::Facts(_))
                    ) =>
            {
                self.index
                    .structs
                    .get(&ty)
                    .map(|info| Operation::new(&info.owner, format!("{ty}::{method}")))
            }
            Value::Fact(owner, field)
                if matches!(
                    method.as_str(),
                    "get" | "get_untracked" | "with" | "with_untracked"
                ) =>
            {
                Some(Operation::new(owner, field))
            }
            _ => None,
        }
    }

    fn nested(&self) -> Self {
        let mut walk = Self::new(self.source, self.index, self.imports);
        walk.scopes.clone_from(&self.scopes);
        walk.block_imports.clone_from(&self.block_imports);
        walk.full = false;
        walk
    }

    fn subwalk(&self, visit: impl FnOnce(&mut Self)) -> Observations {
        let mut walk = self.nested();
        visit(&mut walk);
        walk.observations
    }

    fn note_call(&mut self, call: Call) {
        if let Some(effect) = &mut self.effect {
            if !self.untracked {
                effect.tracked.insert(call.clone());
            }
            effect.reached.insert(call.clone());
        }
        self.observations.calls.push(call);
    }

    fn transfer_arguments<'b>(
        &mut self,
        consumer: &str,
        arguments: impl Iterator<Item = &'b Expr>,
    ) {
        if !self.full {
            return;
        }
        for arg in arguments {
            if matches!(arg, Expr::Struct(value) if value.path.segments.last().is_some_and(|segment| segment.ident.to_string().ends_with("Hooks")))
            {
                continue;
            }
            self.observations.callbacks += usize::from(closure(arg).is_some());
            let mut calls = self
                .subwalk(|walk| {
                    walk.follow_local_inputs = self.effect.is_some() || closure(arg).is_some();
                    walk.visit_expr(arg);
                })
                .calls;
            if let Some(Value::Fact(owner, field)) = self.infer(arg) {
                calls.push(Call {
                    target: Target::Operation(Operation::new(&owner, field)),
                    route: Route::Argument,
                    variant: None,
                });
            }
            if !calls.is_empty() {
                self.observations.transfers.push(Transfer {
                    consumer: consumer.to_owned(),
                    calls,
                    route: if self.effect.is_some() {
                        Route::Effect
                    } else {
                        Route::Argument
                    },
                });
            }
        }
    }

    fn transfer_root_arguments(&mut self, root: &str, call: &ExprCall) {
        if !self.full {
            return;
        }
        let Some(parameters) = self.index.root_arguments.get(root) else {
            return;
        };
        if parameters.owner == self.source.owner {
            return;
        }
        if matches!(self.index.root_returns.get(root), Some(Value::Store(_))) {
            self.transfer_arguments(&parameters.owner, call.args.iter());
        }
        let Some((_, function)) = root.rsplit_once("::") else {
            return;
        };
        self.transfer_pushed_data(
            &parameters.owner,
            function,
            &parameters.data,
            call.args.iter(),
        );
    }

    fn transfer_pushed_data<'b>(
        &mut self,
        consumer: &str,
        function: &str,
        parameters: &[Option<String>],
        arguments: impl Iterator<Item = &'b Expr>,
    ) {
        let producer = if self.source.file == "wiring/runtime_events.rs" {
            "runtime"
        } else {
            &self.source.owner
        };
        for (argument, name) in arguments.zip(parameters) {
            let Some(name) = name else { continue };
            // Constants and absent optional values do not supply owned data.
            if matches!(argument, Expr::Lit(_))
                || matches!(argument, Expr::Path(path) if path.path.is_ident("None"))
            {
                continue;
            }
            // Both layouts supply the same More controls as the overflow
            // callback. Use the producer's operation before or after its
            // move into the play-bar coordinator.
            let symbol = match (producer, consumer, function, name.as_str()) {
                ("playback", "chooser", "open_more", "controls") => "play_bar::overflow".into(),
                ("play_bar", "chooser", "open_more", "controls") => "overflow".into(),
                _ => format!("{function}::{name}"),
            };
            self.observations.transfers.push(Transfer {
                consumer: consumer.to_owned(),
                calls: vec![Call {
                    target: Target::Operation(Operation::new(producer, symbol)),
                    route: Route::Argument,
                    variant: None,
                }],
                route: if self.effect.is_some() {
                    Route::Effect
                } else {
                    Route::Argument
                },
            });
        }
    }

    fn observe_hook(&mut self, value: &ExprStruct, ty: &str) {
        let Some(hook) = self.index.hooks.get(ty) else {
            return;
        };
        for field in &value.fields {
            let name = member_name(&field.member);
            let Some(ty_signature) = hook.fields.get(&name) else {
                continue;
            };
            let callback = closure(&field.expr);
            if let Some(callback) = callback {
                self.transfer_hook_arguments(&hook.owner, callback);
            }
            let mut calls = self.subwalk(|walk| walk.visit_expr(&field.expr)).calls;
            if let Some(path) = callback_path(&field.expr)
                && runtime_schedule_path(&self.absolute_path(path))
            {
                calls.push(Call {
                    target: Target::Operation(Operation::new("runtime", "schedule")),
                    route: Route::Method,
                    variant: None,
                });
            }
            let returns = callback.map_or_else(Vec::new, |callback| {
                let mut walk = self.nested();
                walk.scoped(|walk| {
                    walk.bind_closure_inputs(callback, None);
                    walk.return_parts(&callback.body)
                })
            });
            let mut enum_params = BTreeSet::new();
            callback_enum_parameters(
                ty_signature,
                self.index,
                &mut enum_params,
                &mut BTreeSet::new(),
            );
            let dispatch = callback.map_or_else(Vec::new, |callback| {
                let mut walk = self.nested();
                walk.scoped(|walk| {
                    walk.bind_closure_inputs(callback, None);
                    let inputs: BTreeSet<_> = callback.inputs.iter().filter_map(binding).collect();
                    walk.hook_dispatch(&callback.body, &inputs, &enum_params)
                })
            });
            self.observations.hooks.push(Hook {
                consumer: hook.owner.clone(),
                field: format!("{ty}::{name}"),
                calls,
                returns,
                enum_params,
                dispatch,
            });
            self.observations.callbacks +=
                usize::from(!matches!(&field.expr, Expr::Path(path) if path.path.is_ident("None")));
        }
    }

    // A closure parameter comes from the feature invoking the hook. When
    // the closure forwards that value to a root workflow, keep the data
    // crossing in the reverse direction from the supplied operation.
    fn transfer_hook_arguments(&mut self, producer: &str, callback: &ExprClosure) {
        let Expr::Call(call) = last_value(&callback.body) else {
            return;
        };
        let Expr::Path(path) = call.func.as_ref() else {
            return;
        };
        let Some(root) = self.root_key(&self.absolute_path(&path.path)) else {
            return;
        };
        let Some(arguments) = self.index.root_arguments.get(&root) else {
            return;
        };
        if arguments.owner == producer {
            return;
        }
        let Some((_, operation)) = root.rsplit_once("::") else {
            return;
        };
        let inputs: BTreeSet<_> = callback.inputs.iter().filter_map(binding).collect();
        for (value, name) in call.args.iter().zip(&arguments.data) {
            let (Expr::Path(path), Some(name)) = (value, name) else {
                continue;
            };
            if path
                .path
                .get_ident()
                .is_some_and(|id| inputs.contains(&id.to_string()))
            {
                self.observations.transfers.push(Transfer {
                    consumer: arguments.owner.clone(),
                    calls: vec![Call {
                        target: Target::Operation(Operation::new(
                            producer,
                            format!("{operation}::{name}"),
                        )),
                        route: Route::Argument,
                        variant: None,
                    }],
                    route: Route::Argument,
                });
            }
        }
    }

    fn hook_dispatch(
        &mut self,
        expr: &Expr,
        inputs: &BTreeSet<String>,
        enum_params: &BTreeSet<String>,
    ) -> Vec<(String, String, Vec<Call>)> {
        match expr {
            Expr::Block(block) if let Some(tail) = tail_expr(&block.block) => self.scoped(|walk| {
                for statement in &block.block.stmts[..block.block.stmts.len() - 1] {
                    walk.visit_stmt(statement);
                }
                walk.hook_dispatch(tail, inputs, enum_params)
            }),
            Expr::Match(branch) if matches!(branch.expr.as_ref(), Expr::Path(path) if path.path.get_ident().is_some_and(|name| inputs.contains(&name.to_string()))) => {
                branch
                    .arms
                    .iter()
                    .filter_map(|arm| {
                        let path = match &arm.pat {
                            Pat::Path(pattern) => &pattern.path,
                            Pat::TupleStruct(pattern) => &pattern.path,
                            Pat::Struct(pattern) => &pattern.path,
                            _ => return None,
                        };
                        let path = self.absolute_path(path);
                        let [.., ty, variant] = path.as_slice() else {
                            return None;
                        };
                        enum_params.contains(ty).then(|| {
                            let calls = self.subwalk(|walk| walk.visit_expr(&arm.body)).calls;
                            (ty.clone(), variant.clone(), calls)
                        })
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    fn return_parts(&mut self, expr: &Expr) -> Vec<(String, Vec<Call>)> {
        let parts: Vec<_> = match expr {
            Expr::Block(block) if let Some(tail) = tail_expr(&block.block) => {
                return self.scoped(|walk| {
                    for statement in &block.block.stmts[..block.block.stmts.len() - 1] {
                        walk.visit_stmt(statement);
                    }
                    walk.return_parts(tail)
                });
            }
            Expr::Paren(paren) => return self.return_parts(&paren.expr),
            Expr::Call(call)
                if matches!(call.func.as_ref(), Expr::Path(path) if path.path.is_ident("Some") || path.path.is_ident("Ok"))
                    && let Some(value) = call.args.first() =>
            {
                return self.return_parts(value);
            }
            Expr::Tuple(tuple) => tuple
                .elems
                .iter()
                .enumerate()
                .map(|(i, expr)| (i.to_string(), expr))
                .collect(),
            Expr::Struct(value)
                if value.path.segments.last().is_some_and(|segment| {
                    self.index.structs.contains_key(&segment.ident.to_string())
                }) =>
            {
                value
                    .fields
                    .iter()
                    .map(|field| (member_name(&field.member), &field.expr))
                    .collect()
            }
            _ => Vec::new(),
        };
        parts
            .into_iter()
            .map(|(part, expr)| (part, self.subwalk(|walk| walk.visit_expr(expr)).calls))
            .collect()
    }

    fn command_variant<'e>(
        &self,
        method: &str,
        mut args: impl Iterator<Item = &'e Expr>,
    ) -> Option<String> {
        if !matches!(method, "apply" | "command" | "dispatch") {
            return None;
        }
        args.find_map(|arg| {
            let path = match arg {
                Expr::Path(value) => &value.path,
                Expr::Struct(value) => &value.path,
                Expr::Call(value) => {
                    let Expr::Path(value) = value.func.as_ref() else {
                        return None;
                    };
                    &value.path
                }
                _ => return None,
            };
            let path = self.absolute_path(path);
            if let [.., ty, variant] = path.as_slice()
                && self
                    .index
                    .variants
                    .get(ty)
                    .is_some_and(|variants| variants.contains(variant))
            {
                return Some(format!("{ty}::{variant}"));
            }
            None
        })
    }

    fn record_path(&mut self, path: &syn::Path) {
        let path = self.absolute_path(path);
        if let [.., ty, variant] = path.as_slice() {
            if ty == "Overlay" {
                *self
                    .observations
                    .overlay_refs
                    .entry(variant.clone())
                    .or_default() += 1;
            }
            if self
                .index
                .variants
                .get(ty)
                .is_some_and(|variants| variants.contains(variant))
            {
                self.observations
                    .variant_refs
                    .insert((ty.clone(), variant.clone()));
            }
        }
        if let [tree, screen, ..] = path.as_slice()
            && matches!(tree.as_str(), "screens" | "library_ui")
        {
            self.observations
                .screen_refs
                .insert(format!("{tree}::{screen}"));
        }
    }

    fn note_absent(&mut self, expr: &Expr, fallback: &str) {
        let owner = match self.infer(expr) {
            Some(Value::Store(owner)) => owner,
            // A whole-window assertion is an invariant, not a store fallback.
            Some(Value::Window) if fallback == "panic" => "window-set".to_owned(),
            _ => return,
        };
        self.observations.absent.push((owner, fallback.to_owned()));
    }
}

impl<'ast> Visit<'ast> for Walk<'_> {
    fn visit_block(&mut self, block: &'ast Block) {
        let imports = Imports::from_items(block.stmts.iter().filter_map(|stmt| match stmt {
            Stmt::Item(item) => Some(item),
            _ => None,
        }));
        self.block_imports.push(imports);
        self.scoped(|walk| visit::visit_block(walk, block));
        self.block_imports.pop();
    }

    fn visit_local(&mut self, local: &'ast Local) {
        let mut inputs = Vec::new();
        if let Some(init) = &local.init {
            let start = self.observations.calls.len();
            self.visit_expr(&init.expr);
            inputs = self.observations.calls[start..].to_vec();
            if let Some((_, otherwise)) = &init.diverge {
                self.note_absent(&init.expr, &fallback_kind(otherwise));
                self.visit_expr(otherwise);
            }
        }
        let inferred = local.init.as_ref().and_then(|init| self.infer(&init.expr));
        let value = match &local.pat {
            Pat::Type(typed) => self.index.value(&typed.ty, self.imports, &self.module),
            _ => inferred,
        };
        self.bind_pattern(&local.pat, value);
        if let Some(init) = &local.init {
            self.bind_inputs(&local.pat, &init.expr, inputs);
        }
    }

    fn visit_expr_closure(&mut self, callback: &'ast ExprClosure) {
        self.visit_closure(callback, None);
    }

    fn visit_expr_if(&mut self, expr: &'ast syn::ExprIf) {
        self.scoped(|walk| {
            let fallback = expr.else_branch.as_ref().map_or_else(
                || "skip-branch".to_owned(),
                |(_, fallback)| fallback_kind(fallback),
            );
            walk.visit_condition(&expr.cond, &fallback);
            walk.visit_block(&expr.then_branch);
        });
        if let Some((_, otherwise)) = &expr.else_branch {
            self.visit_expr(otherwise);
        }
    }

    fn visit_expr_match(&mut self, expr: &'ast syn::ExprMatch) {
        self.visit_expr(&expr.expr);
        for arm in &expr.arms {
            self.scoped(|walk| {
                if variant_pattern_name(&arm.pat).as_deref() == Some("None") {
                    walk.note_absent(&expr.expr, &fallback_kind(&arm.body));
                }
                let value = walk.infer(&expr.expr);
                walk.bind_pattern(&arm.pat, value);
                visit::visit_arm(walk, arm);
            });
        }
    }

    fn visit_expr_try(&mut self, expression: &'ast syn::ExprTry) {
        self.note_absent(&expression.expr, "propagate-absence");
        visit::visit_expr_try(self, expression);
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        let mut registers_back_callback = false;
        if let Expr::Path(path) = call.func.as_ref() {
            self.observations.calls_parameter |= path
                .path
                .get_ident()
                .is_some_and(|name| self.callable_parameters.contains(&name.to_string()));
            self.record_path(&path.path);
            let path = self.absolute_path(&path.path);
            if let Some(name) = path.last() {
                if name == "effect" {
                    self.observations.effects += 1;
                    let previous_effect = self.effect.replace(EffectCalls::default());
                    let previous_tracking = std::mem::replace(&mut self.untracked, false);
                    for argument in &call.args {
                        self.visit_expr(argument);
                    }
                    self.untracked = previous_tracking;
                    if let Some(effect) = std::mem::replace(&mut self.effect, previous_effect) {
                        self.observations.effect_calls.push(effect);
                    }
                    return;
                } else if name == "untracked" {
                    let previous = std::mem::replace(&mut self.untracked, true);
                    for argument in &call.args {
                        self.visit_expr(argument);
                    }
                    self.untracked = previous;
                    return;
                } else if registration(name, call.args.iter()) {
                    self.observations.registrations += 1;
                    registers_back_callback = name == "on_back_press";
                }
            }
            if let Some(consumer) = self.index.page_functions.get(&path.join("::")) {
                self.transfer_arguments(consumer, call.args.iter());
            } else if let Some(target) = self.call_target(&path) {
                if let Target::Root(root) = &target {
                    self.transfer_root_arguments(root, call);
                }
                if let Target::Operation(operation) = &target
                    && path
                        .get(path.len().saturating_sub(2))
                        .is_some_and(|ty| self.index.stores.contains_key(ty))
                {
                    self.observations.builds_store |= operation.symbol == "new";
                    self.transfer_arguments(&operation.owner, call.args.iter());
                }
                self.note_call(Call {
                    target,
                    route: Route::Method,
                    variant: path
                        .last()
                        .and_then(|method| self.command_variant(method, call.args.iter())),
                });
            }
        }
        // The callee was handled above. Avoid visiting its path as a
        // function passed by value as well.
        if !matches!(call.func.as_ref(), Expr::Path(_)) {
            self.visit_expr(&call.func);
        }
        for argument in &call.args {
            if registers_back_callback && closure(argument).is_some() {
                // The platform calls the handler later, outside this effect.
                let effect = self.effect.take();
                self.visit_expr(argument);
                self.effect = effect;
            } else {
                self.visit_expr(argument);
            }
        }
    }

    fn visit_expr_path(&mut self, expr: &'ast syn::ExprPath) {
        // Preserve data passed through a simple binding, including an effect input.
        if self.follow_local_inputs
            && let Some(name) = expr.path.get_ident()
            && let Some(binding) = self.local_binding(&name.to_string())
        {
            let inputs = binding.inputs.clone();
            self.observations.calls.extend(inputs);
        }
        // A function supplied directly as a callback is still a dependency.
        let path = self.absolute_path(&expr.path);
        if path.len() > 1
            && (self.root_key(&path).is_some()
                || self.index.feature_functions.contains_key(&path.join("::")))
            && let Some(target) = self.call_target(&path)
        {
            self.note_call(Call {
                target,
                route: Route::Method,
                variant: None,
            });
        }
        visit::visit_expr_path(self, expr);
    }

    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        let name = call.method.to_string();
        let previous_tracking = self.untracked;
        self.untracked |= name.ends_with("_untracked");
        if registration(&name, call.args.iter()) {
            self.observations.registrations += 1;
        }
        let receiver = self.infer(&call.receiver);
        if let Some(operation) = self.method_target(call) {
            if matches!(receiver, Some(Value::Store(_))) {
                self.transfer_arguments(&operation.owner, call.args.iter());
                if self.full
                    && self.source.file.starts_with("root/")
                    && operation.owner != self.source.owner
                    && let Some(data) = self
                        .index
                        .store_arguments
                        .get(&(operation.owner.clone(), name.clone()))
                {
                    self.transfer_pushed_data(&operation.owner, &name, data, call.args.iter());
                }
            }
            self.note_call(Call {
                target: Target::Operation(operation),
                variant: self.command_variant(&name, call.args.iter()),
                route: if matches!(
                    receiver,
                    Some(Value::Fact(_, _) | Value::Facts(_) | Value::Projection(_, _))
                ) {
                    Route::Fact
                } else {
                    Route::Method
                },
            });
        } else if option_method(&name) {
            let fallback = match name.as_str() {
                "map_or" | "map_or_else" | "unwrap_or" | "unwrap_or_else" | "or_else" => {
                    call.args.first().map(fallback_kind)
                }
                "unwrap_or_default" => Some("type-default".to_owned()),
                "is_some_and" | "is_some" => Some("false".to_owned()),
                "is_none_or" | "is_none" => Some("true".to_owned()),
                "expect" | "unwrap" => Some("panic".to_owned()),
                _ => None,
            };
            if let Some(fallback) = fallback {
                self.note_absent(&call.receiver, &fallback);
            }
        }
        self.visit_expr(&call.receiver);
        for (index, arg) in call.args.iter().enumerate() {
            if let Expr::Closure(callback) = arg
                && option_closure(&name, index)
            {
                self.visit_closure(callback, receiver.clone());
            } else {
                self.visit_expr(arg);
            }
        }
        self.untracked = previous_tracking;
    }

    fn visit_expr_field(&mut self, field: &'ast ExprField) {
        if let Some(Value::Projection(owner, symbol)) = self.infer(&field.base) {
            let name = member_name(&field.member);
            self.note_call(Call {
                target: Target::Operation(Operation::new(owner, format!("{symbol}.{name}"))),
                route: Route::Fact,
                variant: None,
            });
        }
        if let Some(Value::Facts(ty)) = self.infer(&field.base)
            && let Some(info) = self.index.structs.get(&ty)
        {
            let name = member_name(&field.member);
            if info
                .fields
                .get(&name)
                .is_some_and(|ty| self.index.value(ty, self.imports, &self.module).is_none())
            {
                self.note_call(Call {
                    target: Target::Operation(Operation::new(&info.owner, fact_symbol(&ty, &name))),
                    route: Route::Fact,
                    variant: None,
                });
            }
        }
        visit::visit_expr_field(self, field);
    }

    fn visit_expr_struct(&mut self, value: &'ast ExprStruct) {
        if self.full
            && let Some(ty) = value.path.segments.last()
        {
            self.observe_hook(value, &ty.ident.to_string());
        }
        visit::visit_expr_struct(self, value);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        self.record_path(path);
        visit::visit_path(self, path);
    }
}

impl Walk<'_> {
    fn visit_condition(&mut self, condition: &Expr, fallback: &str) {
        match condition {
            Expr::Let(condition) => {
                self.visit_expr(&condition.expr);
                let value = self.infer(&condition.expr);
                self.bind_pattern(&condition.pat, value);
                self.note_absent(&condition.expr, fallback);
            }
            Expr::Binary(condition) if matches!(condition.op, syn::BinOp::And(_)) => {
                self.visit_condition(&condition.left, fallback);
                self.visit_condition(&condition.right, fallback);
            }
            _ => self.visit_expr(condition),
        }
    }

    fn visit_closure(&mut self, callback: &ExprClosure, first: Option<Value>) {
        self.scoped(|walk| {
            walk.bind_closure_inputs(callback, first);
            walk.visit_expr(&callback.body);
        });
    }

    fn bind_closure_inputs(&mut self, callback: &ExprClosure, first: Option<Value>) {
        for (index, input) in callback.inputs.iter().enumerate() {
            let value = if let Pat::Type(typed) = input {
                self.index.value(&typed.ty, self.imports, &self.module)
            } else if index == 0 {
                first.clone()
            } else {
                None
            };
            self.bind_pattern(input, value);
        }
    }

    fn bind_pattern(&mut self, pattern: &Pat, value: Option<Value>) {
        if let Some(name) = binding(pattern) {
            self.bind(name, value);
        } else if let Pat::TupleStruct(pattern) = pattern {
            for part in &pattern.elems {
                self.bind_pattern(part, value.clone());
            }
        } else if let Pat::Tuple(pattern) = pattern {
            let parts = match value {
                Some(Value::Tuple(parts)) => parts,
                _ => Vec::new(),
            };
            for (index, part) in pattern.elems.iter().enumerate() {
                self.bind_pattern(part, parts.get(index).cloned().flatten());
            }
        }
        self.visit_pat(pattern);
    }
}

fn callable_type(ty: &Type) -> bool {
    let bounds = match ty {
        Type::ImplTrait(ty) => &ty.bounds,
        Type::TraitObject(ty) => &ty.bounds,
        Type::BareFn(_) => return true,
        _ => return false,
    };
    bounds.iter().any(|bound| {
        matches!(bound, syn::TypeParamBound::Trait(bound) if bound.path.segments.last().is_some_and(|part| matches!(part.ident.to_string().as_str(), "Fn" | "FnMut" | "FnOnce")))
    })
}

fn registration<'e>(name: &str, mut args: impl Iterator<Item = &'e Expr>) -> bool {
    if matches!(name, "cleanup" | "mount_cleanup") {
        // A host registration may return its disposer. Attaching that
        // disposer is the teardown half of the same registration.
        return !args.next().is_some_and(registration_result);
    }
    name.starts_with("register_")
        || matches!(name, "provide_context" | "watch")
        || (name.starts_with("on_") || name == "bind")
            && args.into_iter().any(|arg| closure(arg).is_some())
}

fn registration_result(expr: &Expr) -> bool {
    match expr {
        Expr::Call(call) => {
            matches!(call.func.as_ref(), Expr::Path(path) if path.path.segments.last().is_some_and(|part| part.ident.to_string().starts_with("register_")))
        }
        Expr::MethodCall(call) => call.method.to_string().starts_with("register_"),
        Expr::Paren(expr) => registration_result(&expr.expr),
        _ => false,
    }
}

fn option_method(method: &str) -> bool {
    matches!(
        method,
        "unwrap"
            | "expect"
            | "unwrap_or"
            | "unwrap_or_default"
            | "unwrap_or_else"
            | "map"
            | "and_then"
            | "map_or"
            | "map_or_else"
            | "is_some"
            | "is_none"
            | "is_some_and"
            | "is_none_or"
            | "or_else"
            | "as_ref"
            | "clone"
            | "copied"
            | "filter"
    )
}

fn option_closure(method: &str, index: usize) -> bool {
    match method {
        "map" | "and_then" | "is_some_and" | "is_none_or" | "filter" => index == 0,
        "map_or" | "map_or_else" => index == 1,
        _ => false,
    }
}

fn runtime_schedule_path(path: &[String]) -> bool {
    matches!(path, [tree, module, function] if tree == "wiring" && module == "runtime_owner" && function == "schedule")
}

fn callback_path(expr: &Expr) -> Option<&syn::Path> {
    match last_value(expr) {
        Expr::Path(value) => Some(&value.path),
        Expr::Call(wrapper) if wrapper.args.len() == 1 => callback_path(wrapper.args.first()?),
        _ => None,
    }
}

fn closure(expr: &Expr) -> Option<&ExprClosure> {
    match expr {
        Expr::Closure(closure) => Some(closure),
        Expr::Call(wrapper) if wrapper.args.len() == 1 => closure(wrapper.args.first()?),
        Expr::Block(block) => closure(tail_expr(&block.block)?),
        Expr::Paren(paren) => closure(&paren.expr),
        _ => None,
    }
}

fn last_value(expr: &Expr) -> &Expr {
    match expr {
        Expr::Block(block) => tail_expr(&block.block).map_or(expr, last_value),
        Expr::Paren(paren) => last_value(&paren.expr),
        _ => expr,
    }
}

fn fallback_kind(expr: &Expr) -> String {
    match last_value(expr) {
        Expr::Closure(closure) => fallback_kind(&closure.body),
        Expr::Return(returned) => returned
            .expr
            .as_deref()
            .map_or_else(|| "return".to_owned(), fallback_kind),
        Expr::Tuple(tuple) if tuple.elems.is_empty() => "no-op".to_owned(),
        Expr::Path(path) => super::source::path_parts(&path.path).join("::"),
        Expr::Lit(literal) => match &literal.lit {
            syn::Lit::Bool(value) => value.value.to_string(),
            syn::Lit::Int(value) => value.base10_digits().to_owned(),
            _ => "literal".to_owned(),
        },
        Expr::Call(call) => format!("call {}", fallback_kind(&call.func)),
        Expr::MethodCall(call) => format!("call {}", call.method),
        Expr::Block(block) if block.block.stmts.is_empty() => "no-op".to_owned(),
        Expr::Block(block) => {
            // List the meaningful operations in a multi-step fallback,
            // including a return or async task after the commands.
            block
                .block
                .stmts
                .iter()
                .filter_map(|statement| match statement {
                    Stmt::Expr(expr, _) => Some(fallback_kind(expr)),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(", ")
        }
        Expr::Async(_) => "future".to_owned(),
        _ => "fallback-value".to_owned(),
    }
}

fn callback_enum_parameters(
    ty: &Type,
    index: &Index,
    out: &mut BTreeSet<String>,
    seen: &mut BTreeSet<String>,
) {
    struct EnumArguments<'a> {
        index: &'a Index,
        out: &'a mut BTreeSet<String>,
        seen: &'a mut BTreeSet<String>,
    }
    impl<'ast> Visit<'ast> for EnumArguments<'_> {
        fn visit_path_segment(&mut self, segment: &'ast syn::PathSegment) {
            if matches!(
                segment.ident.to_string().as_str(),
                "Fn" | "FnMut" | "FnOnce"
            ) && let syn::PathArguments::Parenthesized(args) = &segment.arguments
            {
                for input in &args.inputs {
                    if let Some(name) = type_name(input)
                        && self.index.variants.contains_key(&name)
                    {
                        self.out.insert(name);
                    }
                }
                return;
            }
            let name = segment.ident.to_string();
            if let Some(alias) = self.index.aliases.get(&name)
                && self.seen.insert(name)
            {
                callback_enum_parameters(alias, self.index, self.out, self.seen);
            }
            visit::visit_path_segment(self, segment);
        }
    }
    EnumArguments { index, out, seen }.visit_type(ty);
}
