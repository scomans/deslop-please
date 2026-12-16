//! Which identifiers are locals, as GDScript scopes them: a name is local to
//! a function, a lambda or a setter when it is one of its parameters, or a
//! `var` or `const` in its body declares it, or a `for` or a pattern's
//! `var` binds it. A lambda sees the locals of what it is written in. A
//! name that is no local names a member of the class, a class, or what the
//! engine gives every script.

use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use super::children;

/// The kinds that make a scope of their own.
const SCOPES: [&str; 4] = [
    "function_definition",
    "constructor_definition",
    "lambda",
    "set_body",
];

/// What each scope of a file binds, worked out as it is asked for.
pub(super) struct Scopes<'s> {
    source: &'s str,
    bound: HashMap<usize, HashSet<String>>,
}

impl<'s> Scopes<'s> {
    pub fn new(source: &'s str) -> Scopes<'s> {
        Scopes {
            source,
            bound: HashMap::new(),
        }
    }

    fn text(&self, node: Node<'_>) -> &'s str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    /// Whether the identifier `node` names a local of a scope around it.
    pub fn is_local(&mut self, node: Node<'_>) -> bool {
        let name = self.text(node);
        let mut current = node;
        while let Some(parent) = current.parent() {
            if SCOPES.contains(&parent.kind()) && self.bound(parent).contains(name) {
                return true;
            }
            current = parent;
        }
        false
    }

    fn bound(&mut self, scope: Node<'_>) -> &HashSet<String> {
        let key = scope.id();
        if !self.bound.contains_key(&key) {
            let mut bound = HashSet::new();
            let parameters = scope.child_by_field_name("parameters").or_else(|| {
                children(scope)
                    .into_iter()
                    .find(|child| child.kind() == "parameters")
            });
            if let Some(parameters) = parameters {
                for parameter in children(parameters) {
                    self.parameter(parameter, &mut bound);
                }
            }
            if let Some(body) = scope.child_by_field_name("body") {
                self.collect(body, &mut bound);
            }
            self.bound.insert(key, bound);
        }
        &self.bound[&key]
    }

    fn parameter(&self, parameter: Node<'_>, bound: &mut HashSet<String>) {
        match parameter.kind() {
            "identifier" => {
                bound.insert(self.text(parameter).to_owned());
            }
            _ => {
                for child in children(parameter) {
                    if matches!(child.kind(), "identifier" | "variadic_parameter") {
                        self.parameter(child, bound);
                    }
                }
            }
        }
    }

    /// The names `node` binds, without looking into the lambdas written in it.
    fn collect(&self, node: Node<'_>, bound: &mut HashSet<String>) {
        match node.kind() {
            "lambda" => return,
            "variable_statement" | "const_statement" => {
                if let Some(name) = node.child_by_field_name("name") {
                    bound.insert(self.text(name).to_owned());
                }
            }
            "for_statement" => {
                if let Some(left) = node.child_by_field_name("left") {
                    bound.insert(self.text(left).to_owned());
                }
            }
            "pattern_binding" => {
                for name in children(node) {
                    bound.insert(self.text(name).to_owned());
                }
            }
            _ => {}
        }
        for child in children(node) {
            self.collect(child, bound);
        }
    }
}
