//! GDScript's lowering: one script's syntax to the defs it writes, each with
//! its IR, its imports, and what each function binds its locals to, with no
//! name bound.
//!
//! The script is a type, named as discovery found it; every member written
//! at its top level is that type's, and every member of a `class` written in
//! it is that class's. A `var` is a field, a `func` a method, which takes
//! `self` as its receiver unless it is `static`, a `signal` a method with no
//! body, a `const` a constant and a named `enum` a type of variants. A
//! `const` that `preload`s or `load`s a script of the workspace is no
//! constant but an import of that script's class, and so is an `extends`
//! that names a script by its path.
//!
//! A field's type is what it is annotated with; failing that, the type its
//! value is a literal of or a constructor of. Such a type asks for no
//! symbol, since the code that writes it names it already.

mod expr;
mod scope;
mod types;

use std::cell::RefCell;

use tree_sitter::Node;

use crate::ir::{self, DefKind, Kind};
use crate::language::Language;
use crate::treesitter::lang::DiscoveredFile;
use crate::treesitter::line_count;
use crate::treesitter::lowered::{Binding, Decl, Import, ImportKind, Init, Lowered, Scope, ask};

use self::scope::Scopes;
use super::{Scripts, imports};

thread_local! {
    static PARSER: RefCell<tree_sitter::Parser> = RefCell::new({
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_gdscript::LANGUAGE.into())
            .expect("tree-sitter-gdscript is a linked language");
        parser
    });
}

/// `file`, whose text is `source`, lowered.
pub(super) fn lower(file: &DiscoveredFile, source: &str, scripts: &Scripts) -> Lowered {
    let lowered = Lowered::new(
        &file.rel_path,
        file.module_id,
        Language::GDScript,
        file.is_test,
        line_count(source),
    );
    let Some(tree) = PARSER.with(|parser| parser.borrow_mut().parse(source, None)) else {
        return lowered;
    };
    let mut lowerer = Lowerer {
        source,
        scripts,
        scopes: Scopes::new(source),
        out: lowered,
    };
    lowerer.file(tree.root_node());
    lowerer.out
}

struct Lowerer<'s> {
    source: &'s str,
    scripts: &'s Scripts,
    scopes: Scopes<'s>,
    out: Lowered,
}

/// The named children of `node` that are code, comments left out.
fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| !matches!(child.kind(), "comment" | "line_continuation"))
        .collect()
}

/// The first named child of `node` of `kind`.
fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node)
        .into_iter()
        .find(|child| child.kind() == kind)
}

/// Every node under `node` of one of `kinds`, in the order they are written,
/// not looking into a lambda written in it.
fn all_of<'t>(node: Node<'t>, kinds: &[&str]) -> Vec<Node<'t>> {
    let mut found = Vec::new();
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if kinds.contains(&current.kind()) {
            found.push(current);
        }
        if current.kind() == "lambda" && current.id() != node.id() {
            continue;
        }
        let mut next = children(current);
        next.reverse();
        stack.extend(next);
    }
    found
}

/// Whether a member's name is one only its class is meant to use: Godot's
/// style marks it with a leading underscore.
fn private(name: &str) -> bool {
    name.starts_with('_')
}

impl<'s> Lowerer<'s> {
    fn text(&self, node: Node<'_>) -> &'s str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    fn line(&self, node: Node<'_>) -> u32 {
        (node.start_position().row as u32).saturating_add(1)
    }

    fn file(&mut self, root: Node<'_>) {
        let script = self.scripts.get(&self.out.path);
        let class = script.map_or_else(String::new, |script| script.class.clone());
        let named = script.is_some_and(|script| script.named);
        let statements = children(root);
        let class_name = statements
            .iter()
            .copied()
            .find(|node| node.kind() == "class_name_statement");
        let line = class_name.map_or(1, |node| self.line(node));
        let index = self.push(&class, DefKind::Type, line, None);
        let annotations = statements
            .iter()
            .filter(|node| node.kind() == "annotation")
            .map(|node| self.annotation(*node))
            .collect();
        let decl = &mut self.out.decls[index];
        decl.package_visible = named;
        decl.def.exported = true;
        decl.def.annotations = annotations;
        let extends = statements
            .iter()
            .copied()
            .find(|node| node.kind() == "extends_statement")
            .or_else(|| class_name.and_then(|node| node.child_by_field_name("extends")));
        if let Some(extends) = extends {
            self.extends(index, extends);
        }
        self.members(index, &statements);
        self.out
            .bodies
            .push((Scope::File, ir::Node::new(Kind::Block, 1)));
    }

    fn push(&mut self, name: &str, kind: DefKind, line: u32, parent: Option<usize>) -> usize {
        let mut def = ir::Def::new(String::new(), kind, name);
        def.file = Some(self.out.path.clone());
        def.line = line;
        def.test = self.out.test;
        self.out.decls.push(Decl {
            scope: Scope::File,
            parent,
            name: name.to_owned(),
            signature: None,
            default_export: false,
            package_visible: false,
            trait_impl: false,
            def,
            bindings: Vec::new(),
            supertypes: Vec::new(),
            variadic: false,
        });
        self.out.decls.len() - 1
    }

    /// What a class `extends`: an engine or a named class, or a script by
    /// its path, which imports that script's class.
    fn extends(&mut self, class: usize, node: Node<'_>) {
        for base in children(node) {
            let ty = match base.kind() {
                "type" => self.type_of(base),
                "string" => {
                    let Some(name) = self.import_script(base, None) else {
                        continue;
                    };
                    ir::Type {
                        symbol: ask(),
                        ..ir::Type::new(name, self.line(base)).shared(ir::Sharing::Object)
                    }
                }
                _ => continue,
            };
            let decl = &mut self.out.decls[class];
            decl.def.bounds.push(ty.clone());
            decl.supertypes.push(ty);
        }
    }

    /// The members a class's body or a script writes, as members of `class`.
    fn members(&mut self, class: usize, statements: &[Node<'_>]) {
        for &statement in statements {
            match statement.kind() {
                "variable_statement"
                | "export_variable_statement"
                | "onready_variable_statement" => {
                    self.field(class, statement);
                }
                "const_statement" => self.constant(class, statement),
                "signal_statement" => self.signal(class, statement),
                "enum_definition" => self.enumeration(class, statement),
                "function_definition" | "constructor_definition" => {
                    self.function(class, statement);
                }
                "class_definition" => self.class(class, statement),
                _ => {}
            }
        }
    }

    /// A `class` written in a script or in another class.
    fn class(&mut self, parent: usize, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name).to_owned();
        let index = self.push(&name, DefKind::Type, self.line(node), Some(parent));
        let annotations = self.annotations(node);
        let decl = &mut self.out.decls[index];
        decl.def.exported = !private(&name);
        decl.def.annotations = annotations;
        if let Some(extends) = node.child_by_field_name("extends") {
            self.extends(index, extends);
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.members(index, &children(body));
        }
    }

    /// A `var` of a class: a field, its type annotated or what its value
    /// makes, its value its body, and its getter and setter code of it.
    fn field(&mut self, class: usize, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name).to_owned();
        let value = node.child_by_field_name("value");
        let ty = match node.child_by_field_name("type") {
            Some(ty) if ty.kind() == "type" => Some(self.type_of(ty)),
            _ => value.and_then(|value| self.value_type(value)),
        };
        let mut body = value.map(|value| self.expr(value));
        if let Some(setget) = node.child_by_field_name("setget") {
            let line = self.line(setget);
            let mut parts: Vec<ir::Node> = body.take().into_iter().collect();
            parts.extend(self.accessors(setget));
            body = Some(ir::Node::named(Kind::Other, line, "setget").with(parts));
        }
        let annotations = self.annotations(node);
        let index = self.push(&name, DefKind::Field, self.line(node), Some(class));
        let def = &mut self.out.decls[index].def;
        def.exported = !private(&name);
        def.ty = ty;
        def.body = body;
        def.annotations = annotations;
    }

    /// The code of a property's `get:` and `set(value):`, each a closure,
    /// and the functions it names to get and set it with.
    fn accessors(&mut self, setget: Node<'_>) -> Vec<ir::Node> {
        let mut parts = Vec::new();
        for part in children(setget) {
            let line = self.line(part);
            match part.kind() {
                "get_body" => {
                    let body = part
                        .child_by_field_name("body")
                        .map_or_else(|| ir::Node::new(Kind::Block, line), |b| self.block(b));
                    parts.push(ir::Node::named(Kind::Closure, line, "get").with(vec![body]));
                }
                "set_body" => {
                    let mut inner = child_of_kind(part, "parameters")
                        .map(|parameters| self.closure_parameters(parameters))
                        .unwrap_or_default();
                    inner.push(
                        part.child_by_field_name("body")
                            .map_or_else(|| ir::Node::new(Kind::Block, line), |b| self.block(b)),
                    );
                    parts.push(ir::Node::named(Kind::Closure, line, "set").with(inner));
                }
                // `get = get_limit`, `set = set_limit`: a method of the class.
                "getter" | "setter" => {
                    let mut method = ir::Node::named(Kind::Name, line, self.text(part));
                    method.symbol = ask();
                    parts.push(method);
                }
                _ => {}
            }
        }
        parts
    }

    /// A `const` of a class, or the import of the script it `preload`s.
    fn constant(&mut self, class: usize, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name).to_owned();
        let value = node.child_by_field_name("value");
        if let Some(path) = value.and_then(|value| self.loaded(value))
            && self.import_script(path, Some(&name)).is_some()
        {
            return;
        }
        let ty = match node.child_by_field_name("type") {
            Some(ty) if ty.kind() == "type" => Some(self.type_of(ty)),
            _ => value.and_then(|value| self.value_type(value)),
        };
        let body = value.map(|value| self.expr(value));
        let index = self.push(&name, DefKind::Constant, self.line(node), Some(class));
        let def = &mut self.out.decls[index].def;
        def.exported = !private(&name);
        def.ty = ty;
        def.body = body;
    }

    /// The string a `preload("...")` or `load("...")` is given.
    fn loaded<'t>(&self, value: Node<'t>) -> Option<Node<'t>> {
        if value.kind() != "call" {
            return None;
        }
        let callee = children(value).into_iter().next()?;
        if callee.kind() != "identifier" || !matches!(self.text(callee), "preload" | "load") {
            return None;
        }
        let arguments = value.child_by_field_name("arguments")?;
        match children(arguments).as_slice() {
            [path] if path.kind() == "string" => Some(*path),
            _ => None,
        }
    }

    /// Import the class of the script the string `path` names, as `alias`
    /// when it is given: the class's name, when the script is one of the
    /// workspace's.
    fn import_script(&mut self, path: Node<'_>, alias: Option<&str>) -> Option<String> {
        let specifier = self.text(path).trim_matches(['"', '\'']).to_owned();
        let target = imports::script_path(self.scripts, &self.out.path, &specifier)?;
        let class = self.scripts.get(&target)?.class.clone();
        self.out.imports.push(Import {
            scope: Scope::File,
            path: Vec::new(),
            specifier: Some(specifier),
            kind: ImportKind::Named {
                name: class.clone(),
                alias: alias.filter(|alias| *alias != class).map(str::to_owned),
            },
            reexport: false,
        });
        Some(class)
    }

    /// A `signal`: a method of its class with no body, which code connects
    /// to and emits.
    fn signal(&mut self, class: usize, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name).to_owned();
        let params = node
            .child_by_field_name("parameters")
            .map(|parameters| self.parameters(parameters))
            .unwrap_or_default();
        let line = self.line(node);
        let index = self.push(&name, DefKind::Function, line, Some(class));
        let def = &mut self.out.decls[index].def;
        def.exported = !private(&name);
        def.params = params;
        def.annotations = vec![ir::Node::named(Kind::Other, line, "signal")];
    }

    /// An `enum`: a type of variants when it is named, and constants of the
    /// class when it is not.
    fn enumeration(&mut self, class: usize, node: Node<'_>) {
        let owner = match node.child_by_field_name("name") {
            Some(name) => {
                let name = self.text(name).to_owned();
                let index = self.push(&name, DefKind::Type, self.line(node), Some(class));
                self.out.decls[index].def.exported = !private(&name);
                Some(index)
            }
            None => None,
        };
        let Some(list) = node.child_by_field_name("body") else {
            return;
        };
        for enumerator in children(list) {
            let Some(left) = enumerator.child_by_field_name("left") else {
                continue;
            };
            let name = self.text(left).to_owned();
            let (kind, parent) = match owner {
                Some(owner) => (DefKind::Variant, owner),
                None => (DefKind::Constant, class),
            };
            let body = enumerator
                .child_by_field_name("right")
                .map(|value| self.expr(value));
            let index = self.push(&name, kind, self.line(enumerator), Some(parent));
            let def = &mut self.out.decls[index].def;
            def.exported = !private(&name);
            def.body = body;
            if owner.is_none() {
                def.ty = Some(ir::Type::new("int", def.line));
            }
        }
    }

    /// A `func` of a class: a method, which takes `self` unless it is
    /// `static`.
    fn function(&mut self, class: usize, node: Node<'_>) {
        let name = match node.child_by_field_name("name") {
            Some(name) => self.text(name).to_owned(),
            None if node.kind() == "constructor_definition" => "_init".to_owned(),
            None => return,
        };
        let line = self.line(node);
        let is_static = child_of_kind(node, "static_keyword").is_some();
        let mut params = Vec::new();
        if !is_static {
            params.push(ir::Param {
                name: "self".to_owned(),
                ty: None,
                receiver: true,
                passing: Some(ir::Passing::Object),
                default: None,
            });
        }
        if let Some(parameters) = node.child_by_field_name("parameters") {
            params.extend(self.parameters(parameters));
        }
        let ty = node
            .child_by_field_name("return_type")
            .map(|ty| self.type_of(ty));
        let annotations = self.annotations(node);
        let mut body = node
            .child_by_field_name("body")
            .map_or_else(|| ir::Node::new(Kind::Block, line), |body| self.block(body));
        // A Godot 3 constructor passes arguments to its base's:
        // `func _init(a).(a):`.
        if node.kind() == "constructor_definition"
            && let Some(arguments) = node.child_by_field_name("arguments")
        {
            let mut call = vec![ir::Node::named(Kind::Name, line, "super")];
            call.extend(self.arguments(arguments));
            body.children
                .insert(0, ir::Node::new(Kind::Call, line).with(call));
        }
        let bindings = self.bindings(node);
        let index = self.push(&name, DefKind::Function, line, Some(class));
        let decl = &mut self.out.decls[index];
        decl.def.exported = !private(&name);
        decl.def.params = params;
        decl.def.ty = ty;
        decl.def.annotations = annotations;
        decl.def.body = Some(body);
        decl.bindings = bindings;
    }

    /// A function's parameters, each with its annotation and default.
    fn parameters(&mut self, node: Node<'_>) -> Vec<ir::Param> {
        let mut params = Vec::new();
        for parameter in children(node) {
            let parameter = match parameter.kind() {
                "variadic_parameter" => match children(parameter).into_iter().next() {
                    Some(inner) => inner,
                    None => continue,
                },
                _ => parameter,
            };
            let name = match parameter.kind() {
                "identifier" => Some(parameter),
                _ => child_of_kind(parameter, "identifier"),
            };
            let Some(name) = name else { continue };
            let ty = parameter
                .child_by_field_name("type")
                .filter(|ty| ty.kind() == "type")
                .map(|ty| self.type_of(ty));
            let default = parameter
                .child_by_field_name("value")
                .map(|value| self.expr(value));
            params.push(ir::Param {
                name: self.text(name).to_owned(),
                ty,
                receiver: false,
                passing: None,
                default,
            });
        }
        params
    }

    /// The annotations written on a member: `@export`, `@onready`, `@rpc`.
    fn annotations(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        child_of_kind(node, "annotations")
            .map(children)
            .unwrap_or_default()
            .into_iter()
            .map(|annotation| self.annotation(annotation))
            .collect()
    }

    /// An annotation, as an `other` named by it, holding its arguments.
    fn annotation(&mut self, node: Node<'_>) -> ir::Node {
        let name = child_of_kind(node, "identifier").map_or("", |name| self.text(name));
        let arguments = node
            .child_by_field_name("arguments")
            .map(|arguments| self.arguments(arguments))
            .unwrap_or_default();
        ir::Node::named(Kind::Other, self.line(node), format!("@{name}")).with(arguments)
    }

    // ------------------------------------------------------------- bindings

    /// What a function binds its locals to: each `var` and `const` in it and
    /// each typed `for`, in the order written, with its type and its value.
    fn bindings(&mut self, function: Node<'_>) -> Vec<Binding> {
        let Some(body) = function.child_by_field_name("body") else {
            return Vec::new();
        };
        let mut bindings = Vec::new();
        for node in all_of(
            body,
            &["variable_statement", "const_statement", "for_statement"],
        ) {
            let name = match node.kind() {
                "for_statement" => node.child_by_field_name("left"),
                _ => node.child_by_field_name("name"),
            };
            let Some(name) = name else { continue };
            let declared = node
                .child_by_field_name("type")
                .filter(|ty| ty.kind() == "type")
                .map(|ty| types::unasked(self.type_of(ty)));
            let init = match node.kind() {
                "for_statement" => None,
                _ => node
                    .child_by_field_name("value")
                    .map(|value| Init::Value(self.expr(value))),
            };
            if declared.is_none() && init.is_none() {
                continue;
            }
            bindings.push(Binding {
                name: self.text(name).to_owned(),
                declared,
                init,
            });
        }
        bindings
    }
}

#[cfg(test)]
mod tests;
