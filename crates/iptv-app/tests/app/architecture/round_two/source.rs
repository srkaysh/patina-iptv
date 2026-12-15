//! Syntax and declaration index. Type inference stays limited to the source
//! shapes in the architecture plan.

use std::collections::{BTreeMap, BTreeSet};

use syn::{
    Attribute, Expr, Fields, File, FnArg, GenericArgument, Item, Member, Pat, PathArguments,
    ReturnType, Type, UseTree, Visibility,
};

pub(super) struct Source {
    pub file: String,
    pub owner: String,
    pub syntax: File,
}

impl Source {
    pub fn parse(file: &str, owner: &str, code: &str) -> Self {
        Self {
            file: file.to_owned(),
            owner: if file == "wiring/navigation.rs" {
                "navigation"
            } else {
                owner
            }
            .to_owned(),
            syntax: syn::parse_file(code).unwrap_or_else(|error| panic!("{file}: {error}")),
        }
    }

    pub fn module(&self) -> String {
        let file = self.file.strip_suffix(".rs").unwrap_or(&self.file);
        file.strip_suffix("/mod").unwrap_or(file).replace('/', "::")
    }
}

pub(super) fn is_coordinator(file: &str) -> bool {
    file.starts_with("root/") || matches!(file, "wiring/runtime_events.rs" | "wiring/navigation.rs")
}

pub(in super::super) fn test_only(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("test")
            || (attr.path().is_ident("cfg")
                && attr
                    .parse_args::<syn::Meta>()
                    .is_ok_and(|meta| requires_tests(&meta)))
    })
}

fn requires_tests(meta: &syn::Meta) -> bool {
    match meta {
        syn::Meta::Path(path) => path.is_ident("test"),
        syn::Meta::NameValue(value) => {
            value.path.is_ident("feature")
                && matches!(&value.value, Expr::Lit(expr) if matches!(&expr.lit, syn::Lit::Str(value) if value.value() == "test-support"))
        }
        syn::Meta::List(list) if list.path.is_ident("all") || list.path.is_ident("any") => list
            .parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )
            .is_ok_and(|conditions| {
                if list.path.is_ident("all") {
                    conditions.iter().any(requires_tests)
                } else {
                    !conditions.is_empty() && conditions.iter().all(requires_tests)
                }
            }),
        _ => false,
    }
}

pub(super) fn path_parts(path: &syn::Path) -> Vec<String> {
    path.segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect()
}

#[derive(Clone, Default)]
pub(super) struct Imports(BTreeMap<String, Vec<String>>);

impl Imports {
    pub fn from_items<'a>(items: impl IntoIterator<Item = &'a Item>) -> Self {
        let mut imports = Self::default();
        for item in items {
            if let Item::Use(item) = item
                && !test_only(&item.attrs)
            {
                imports.add(&item.tree, &[]);
            }
        }
        imports
    }

    pub fn into_paths(self) -> impl Iterator<Item = (String, Vec<String>)> {
        self.0.into_iter()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    pub fn resolve(&self, path: &syn::Path, module: &str) -> Vec<String> {
        let mut parts = path_parts(path);
        if let Some(import) = parts.first().and_then(|name| self.0.get(name)) {
            let mut import = import.clone();
            import.extend(parts.into_iter().skip(1));
            parts = import;
        }
        Self::absolute(parts, module)
    }

    pub(super) fn absolute(parts: Vec<String>, module: &str) -> Vec<String> {
        match parts.first().map(String::as_str) {
            Some("crate") => parts[1..].to_vec(),
            Some("super" | "self") => {
                let mut parent: Vec<_> = module.split("::").map(str::to_owned).collect();
                let mut index = 0;
                while let Some(part) = parts.get(index) {
                    match part.as_str() {
                        "self" => {}
                        "super" => {
                            parent.pop();
                        }
                        _ => break,
                    }
                    index += 1;
                }
                parent.extend(parts.into_iter().skip(index));
                parent
            }
            _ => parts,
        }
    }

    fn add(&mut self, tree: &UseTree, parent: &[String]) {
        match tree {
            UseTree::Path(path) => {
                let mut parent = parent.to_vec();
                parent.push(path.ident.to_string());
                self.add(&path.tree, &parent);
            }
            UseTree::Name(name) if name.ident == "self" => {
                if let Some(tail) = parent.last() {
                    self.0.insert(tail.clone(), parent.to_vec());
                }
            }
            UseTree::Name(name) => {
                let name = name.ident.to_string();
                let mut path = parent.to_vec();
                path.push(name.clone());
                self.0.insert(name, path);
            }
            UseTree::Rename(rename) => {
                let mut path = parent.to_vec();
                if rename.ident != "self" {
                    path.push(rename.ident.to_string());
                }
                self.0.insert(rename.rename.to_string(), path);
            }
            UseTree::Group(group) => {
                for tree in &group.items {
                    self.add(tree, parent);
                }
            }
            UseTree::Glob(_) => {}
        }
    }
}

pub(super) fn type_name(ty: &Type) -> Option<String> {
    match ty {
        Type::Path(path) => Some(path.path.segments.last()?.ident.to_string()),
        Type::Reference(reference) => type_name(&reference.elem),
        Type::Paren(paren) => type_name(&paren.elem),
        Type::Group(group) => type_name(&group.elem),
        _ => None,
    }
}

pub(super) fn type_argument(ty: &Type) -> Option<&Type> {
    let Type::Path(path) = ty else { return None };
    let PathArguments::AngleBracketed(arguments) = &path.path.segments.last()?.arguments else {
        return None;
    };
    arguments.args.iter().find_map(|argument| match argument {
        GenericArgument::Type(ty) => Some(ty),
        _ => None,
    })
}

pub(super) fn return_type(output: &ReturnType) -> Option<&Type> {
    match output {
        ReturnType::Default => None,
        ReturnType::Type(_, ty) => Some(ty),
    }
}

pub(super) fn binding(pattern: &Pat) -> Option<String> {
    match pattern {
        Pat::Ident(ident) => Some(ident.ident.to_string()),
        Pat::Reference(reference) => binding(&reference.pat),
        Pat::Type(typed) => binding(&typed.pat),
        _ => None,
    }
}

pub(super) fn parameter_name(arg: &FnArg) -> Option<String> {
    match arg {
        FnArg::Receiver(_) => Some("self".to_owned()),
        FnArg::Typed(typed) => binding(&typed.pat),
    }
}

pub(super) fn member_name(member: &Member) -> String {
    match member {
        Member::Named(name) => name.to_string(),
        Member::Unnamed(index) => index.index.to_string(),
    }
}

pub(super) fn tail_expr(block: &syn::Block) -> Option<&Expr> {
    match block.stmts.last()? {
        syn::Stmt::Expr(expr, None) => Some(expr),
        _ => None,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Value {
    Store(String),
    Window,
    Kit,
    Fact(String, String),
    Projection(String, String),
    Facts(String),
    Tuple(Vec<Option<Value>>),
}

pub(super) struct FieldsInfo {
    pub owner: String,
    pub fields: BTreeMap<String, Type>,
}

pub(super) struct HookInfo {
    pub owner: String,
    pub fields: BTreeMap<String, Type>,
}

pub(super) struct RootArguments {
    pub owner: String,
    pub data: Vec<Option<String>>,
}

fn pushed_argument(name: &str, ty: &Type) -> bool {
    if let Some(inner) = type_argument(ty) {
        return type_name(ty).as_deref() == Some("Vec") || pushed_argument(name, inner);
    }
    match ty {
        Type::TraitObject(ty) => ty.bounds.iter().any(|bound| {
            matches!(bound, syn::TypeParamBound::Trait(bound) if bound.path.is_ident("Schedule"))
        }),
        Type::Reference(ty) => pushed_argument(name, &ty.elem),
        _ => match type_name(ty).as_deref() {
            Some("WindowRef") => true,
            Some("String") => matches!(name, "heading" | "title" | "label"),
            _ => false,
        },
    }
}

fn pushed_parameter(arg: &FnArg) -> Option<String> {
    let FnArg::Typed(arg) = arg else { return None };
    let name = binding(&arg.pat)?;
    pushed_argument(&name, &arg.ty).then_some(name)
}

#[derive(Default)]
pub(super) struct Index {
    pub stores: BTreeMap<String, String>,
    pub window: BTreeMap<String, String>,
    pub structs: BTreeMap<String, FieldsInfo>,
    pub hooks: BTreeMap<String, HookInfo>,
    pub aliases: BTreeMap<String, Type>,
    pub variants: BTreeMap<String, BTreeSet<String>>,
    reexports: BTreeMap<Vec<String>, Vec<String>>,
    pub root_returns: BTreeMap<String, Value>,
    pub root_arguments: BTreeMap<String, RootArguments>,
    pub root_functions: BTreeSet<String>,
    pub feature_functions: BTreeMap<String, String>,
    pub page_functions: BTreeMap<String, String>,
    pub store_returns: BTreeMap<(String, String), Value>,
    pub store_arguments: BTreeMap<(String, String), Vec<Option<String>>>,
    pub facts_returns: BTreeMap<(String, String), Value>,
}

impl Index {
    pub fn new(sources: &[Source]) -> Self {
        let mut index = Self::default();
        for source in sources {
            let module = if source.file == "lib.rs" {
                String::new()
            } else {
                source.module()
            };
            index.record_exports(&module, &source.syntax.items);
            for item in &source.syntax.items {
                index.record_item(source, item);
            }
        }
        for source in sources {
            let imports = Imports::from_items(&source.syntax.items);
            let module = source.module();
            for item in &source.syntax.items {
                match item {
                    Item::Fn(function)
                        if is_coordinator(&source.file) && !test_only(&function.attrs) =>
                    {
                        if let Some(value) = return_type(&function.sig.output).and_then(|ty| {
                            index.value(ty, &imports, &module).or_else(|| {
                                projected_view(&source.owner, &function.sig.ident.to_string(), ty)
                            })
                        }) {
                            index
                                .root_returns
                                .insert(format!("{module}::{}", function.sig.ident), value);
                        }
                    }
                    Item::Impl(item) if !test_only(&item.attrs) => {
                        let (owner, facts) = match index.value(&item.self_ty, &imports, &module) {
                            Some(Value::Store(owner)) => (owner, false),
                            Some(Value::Facts(ty)) => (ty, true),
                            _ => continue,
                        };
                        for item in &item.items {
                            let syn::ImplItem::Fn(method) = item else {
                                continue;
                            };
                            if test_only(&method.attrs) {
                                continue;
                            }
                            let name = method.sig.ident.to_string();
                            if !facts {
                                let data: Vec<_> = method
                                    .sig
                                    .inputs
                                    .iter()
                                    .filter(|arg| matches!(arg, FnArg::Typed(_)))
                                    .map(pushed_parameter)
                                    .collect();
                                if data.iter().any(Option::is_some) {
                                    index
                                        .store_arguments
                                        .insert((owner.clone(), name.clone()), data);
                                }
                            }
                            if let Some(value) = return_type(&method.sig.output).and_then(|ty| {
                                index
                                    .value(ty, &imports, &module)
                                    .or_else(|| projected_view(&owner, &name, ty))
                            }) {
                                let returns = if facts {
                                    &mut index.facts_returns
                                } else {
                                    &mut index.store_returns
                                };
                                returns.insert((owner.clone(), name.clone()), value);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        index
    }

    /// Resolve explicit `pub use` paths without requiring the caller to know
    /// which intermediate module exports the item's name.
    pub fn canonical_path(&self, mut path: Vec<String>) -> Vec<String> {
        let mut seen = BTreeSet::new();
        loop {
            let redirect = (1..=path.len())
                .rev()
                .find_map(|count| self.reexports.get_key_value(&path[..count]));
            let Some((alias, target)) = redirect.filter(|(alias, _)| seen.insert(*alias)) else {
                break;
            };
            let count = alias.len();
            path = target
                .iter()
                .cloned()
                .chain(path.into_iter().skip(count))
                .collect();
        }
        path
    }

    pub fn value(&self, ty: &Type, imports: &Imports, module: &str) -> Option<Value> {
        if let Type::Reference(reference) = ty {
            return self.value(&reference.elem, imports, module);
        }
        if let Type::Tuple(tuple) = ty {
            return Some(Value::Tuple(
                tuple
                    .elems
                    .iter()
                    .map(|part| self.value(part, imports, module))
                    .collect(),
            ));
        }
        let Type::Path(path) = ty else { return None };
        let parts = self.canonical_path(imports.resolve(&path.path, module));
        let name = parts.last()?;
        if matches!(name.as_str(), "Option" | "Result" | "Rc" | "Arc" | "Box") {
            return self.value(type_argument(ty)?, imports, module);
        }
        self.named_value(name)
    }

    pub fn named_value(&self, name: &str) -> Option<Value> {
        if name == "Kit" {
            return Some(Value::Kit);
        }
        if name == "TouchHook" {
            return Some(Value::Fact("chrome".into(), "touched".into()));
        }
        if let Some(owner) = self.stores.get(name) {
            return Some(Value::Store(owner.clone()));
        }
        if matches!(
            name,
            "WindowStores" | "WindowSet" | "MainStores" | "SecondaryStores"
        ) {
            return Some(Value::Window);
        }
        if (name.ends_with("Facts") || matches!(name, "Player" | "Stream"))
            && self.structs.contains_key(name)
        {
            return Some(Value::Facts(name.to_owned()));
        }
        None
    }

    fn record_exports(&mut self, module: &str, items: &[Item]) {
        let prefix: Vec<_> = module
            .split("::")
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect();
        for item in items {
            match item {
                Item::Use(item)
                    if !matches!(item.vis, Visibility::Inherited) && !test_only(&item.attrs) =>
                {
                    let mut exports = Imports::default();
                    exports.add(&item.tree, &[]);
                    for (alias, target) in exports.0 {
                        let mut exported = prefix.clone();
                        exported.push(alias);
                        self.reexports
                            .insert(exported, Imports::absolute(target, module));
                    }
                }
                Item::Mod(item)
                    if !test_only(&item.attrs)
                        && let Some((_, nested)) = &item.content =>
                {
                    let mut module = prefix.clone();
                    module.push(item.ident.to_string());
                    self.record_exports(&module.join("::"), nested);
                }
                _ => {}
            }
        }
    }

    fn record_item(&mut self, source: &Source, item: &Item) {
        match item {
            Item::Fn(function) if is_coordinator(&source.file) && !test_only(&function.attrs) => {
                let key = format!("{}::{}", source.module(), function.sig.ident);
                self.root_functions.insert(key.clone());
                if source.file.starts_with("root/") {
                    let data = function.sig.inputs.iter().map(pushed_parameter).collect();
                    self.root_arguments.insert(
                        key,
                        RootArguments {
                            owner: source.owner.clone(),
                            data,
                        },
                    );
                }
            }
            Item::Fn(function) if !test_only(&function.attrs) => {
                if source.file.split_once('/').is_some_and(|(tree, _)| {
                    matches!(
                        tree,
                        "guide" | "playback" | "library_ui" | "screens" | "shell"
                    )
                }) {
                    let qualified = format!("{}::{}", source.module(), function.sig.ident);
                    self.feature_functions
                        .insert(qualified.clone(), source.owner.clone());
                    let owned_page = source.file.split_once('/').is_some_and(|(tree, _)| {
                        matches!(tree, "screens" | "library_ui" | "shell") && source.owner != tree
                    });
                    let element = return_type(&function.sig.output).is_some_and(|ty| match ty {
                        Type::Path(_) => type_name(ty).as_deref() == Some("View"),
                        Type::ImplTrait(ty) => ty.bounds.iter().any(|bound| {
                            matches!(bound, syn::TypeParamBound::Trait(bound) if bound.path.is_ident("IntoElement"))
                        }),
                        _ => false,
                    });
                    if owned_page && element && !matches!(function.vis, Visibility::Inherited) {
                        self.page_functions.insert(qualified, source.owner.clone());
                    }
                }
            }
            Item::Type(item)
                if !test_only(&item.attrs)
                    && (source.file.starts_with("stores/") || source.file.starts_with("root/")) =>
            {
                self.aliases
                    .insert(item.ident.to_string(), (*item.ty).clone());
            }
            Item::Enum(item)
                if !test_only(&item.attrs)
                    && (source.file.starts_with("stores/") || source.file.starts_with("root/")) =>
            {
                self.variants.insert(
                    item.ident.to_string(),
                    item.variants
                        .iter()
                        .map(|variant| variant.ident.to_string())
                        .collect(),
                );
            }
            Item::Struct(item)
                if !test_only(&item.attrs)
                    && (source.file.starts_with("stores/")
                        || source.file.starts_with("root/")
                        || source.file == "kit/facts.rs"
                        || source.file.starts_with("playback/")
                            && item.ident.to_string().ends_with("Hooks")
                        || source.file == "playback/player.rs"
                            && matches!(item.ident.to_string().as_str(), "Player" | "Stream")) =>
            {
                let name = item.ident.to_string();
                if name.ends_with("Store") {
                    self.stores.insert(name.clone(), source.owner.clone());
                }
                if matches!(
                    name.as_str(),
                    "WindowStores" | "MainStores" | "SecondaryStores"
                ) {
                    for field in &item.fields {
                        if let Some(name) = &field.ident {
                            let ty = type_argument(&field.ty).unwrap_or(&field.ty);
                            if let Some(ty) = type_name(ty) {
                                self.window.insert(name.to_string(), ty);
                            }
                        }
                    }
                }
                if name.ends_with("Hooks") {
                    self.hooks.insert(
                        name.clone(),
                        HookInfo {
                            owner: source.owner.clone(),
                            fields: named_fields(&item.fields)
                                .map(|(name, ty)| (name, ty.clone()))
                                .collect(),
                        },
                    );
                }
                self.structs.insert(
                    name.clone(),
                    FieldsInfo {
                        owner: match name.as_str() {
                            "ThemeFacts" | "SettingsFacts" | "FavoritesFacts"
                                if source.file == "kit/facts.rs" =>
                            {
                                "shared".to_owned()
                            }
                            "InputFacts" if source.file == "kit/facts.rs" => "chrome".to_owned(),
                            _ => source.owner.clone(),
                        },
                        fields: named_fields(&item.fields)
                            .map(|(name, ty)| (name, ty.clone()))
                            .collect(),
                    },
                );
            }
            _ => {}
        }
    }
}

/// These portable values carry guide-owned state as a whole. Resolve the
/// member projected from that state instead of counting the access handle.
fn projected_view(owner: &str, accessor: &str, ty: &Type) -> Option<Value> {
    let ty = type_argument(ty).unwrap_or(ty);
    let accessor = accessor.trim_end_matches("_untracked");
    match (owner, accessor, type_name(ty).as_deref()) {
        ("guide", "focus", Some("Focus")) | ("guide", "list_rc", Some("ChannelList")) => {
            Some(Value::Projection(owner.into(), accessor.into()))
        }
        _ => None,
    }
}

fn named_fields(fields: &Fields) -> impl Iterator<Item = (String, &Type)> {
    fields.iter().enumerate().map(|(index, field)| {
        let name = field
            .ident
            .as_ref()
            .map_or_else(|| index.to_string(), ToString::to_string);
        (name, &field.ty)
    })
}
