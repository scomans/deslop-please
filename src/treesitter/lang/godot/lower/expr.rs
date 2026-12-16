//! GDScript code, lowered to the kinds in `docs/ir.md`. A name that is no
//! local asks for a symbol, so binding can find the member of `self` it is,
//! the class it names, or what the engine gives every script. A member
//! reached through a chain is a `field` of what it is read from; `X.new()`
//! calls `X`, as a constructor is called.

use tree_sitter::Node;

use crate::ir::{self, Kind};
use crate::treesitter::lowered::ask;

use super::{Lowerer, children};

impl Lowerer<'_> {
    /// A block of statements.
    pub(super) fn block(&mut self, block: Node<'_>) -> ir::Node {
        let mut parts = Vec::new();
        for statement in children(block) {
            self.statement(statement, &mut parts);
        }
        ir::Node::new(Kind::Block, self.line(block)).with(parts)
    }

    /// A block, or an empty one where there is none.
    fn body_of(&mut self, node: Node<'_>) -> ir::Node {
        match node.child_by_field_name("body") {
            Some(body) => self.block(body),
            None => ir::Node::new(Kind::Block, self.line(node)),
        }
    }

    /// A statement, added to `out`.
    fn statement(&mut self, node: Node<'_>, out: &mut Vec<ir::Node>) {
        let line = self.line(node);
        let lowered = match node.kind() {
            "expression_statement" => {
                for part in children(node) {
                    out.push(self.value(part));
                }
                return;
            }
            "variable_statement" | "const_statement" => {
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |name| self.text(name));
                let value = node
                    .child_by_field_name("value")
                    .map(|value| self.expr(value));
                let mut binding = node_at(Kind::Let, line, name, value.into_iter().collect());
                binding.ty = node
                    .child_by_field_name("type")
                    .filter(|ty| ty.kind() == "type")
                    .map(|ty| super::types::unasked(self.type_of(ty)));
                binding
            }
            "return_statement" => ir::Node::new(Kind::Return, line).with(
                children(node)
                    .into_iter()
                    .take(1)
                    .map(|v| self.expr(v))
                    .collect(),
            ),
            "if_statement" => {
                let mut parts = Vec::new();
                parts.extend(node.child_by_field_name("condition").map(|c| self.expr(c)));
                parts.push(self.body_of(node));
                let mut cursor = node.walk();
                let alternatives: Vec<Node<'_>> = node
                    .children_by_field_name("alternative", &mut cursor)
                    .collect();
                for alternative in alternatives {
                    let mut inner = Vec::new();
                    if alternative.kind() == "elif_clause" {
                        inner.extend(
                            alternative
                                .child_by_field_name("condition")
                                .map(|c| self.expr(c)),
                        );
                        inner.push(self.body_of(alternative));
                        parts.push(node_at(Kind::Other, self.line(alternative), "elif", inner));
                    } else {
                        parts.push(self.body_of(alternative));
                    }
                }
                ir::Node::new(Kind::Branch, line).with(parts)
            }
            "for_statement" => {
                let mut parts = Vec::new();
                parts.extend(
                    node.child_by_field_name("right")
                        .map(|right| self.expr(right)),
                );
                if let Some(left) = node.child_by_field_name("left") {
                    let target = ir::Node::named(Kind::Local, self.line(left), self.text(left));
                    parts.push(ir::Node::new(Kind::Assign, self.line(left)).with(vec![target]));
                }
                parts.push(self.body_of(node));
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "while_statement" => {
                let mut parts = Vec::new();
                parts.extend(node.child_by_field_name("condition").map(|c| self.expr(c)));
                parts.push(self.body_of(node));
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "match_statement" => {
                let mut parts = Vec::new();
                parts.extend(node.child_by_field_name("value").map(|v| self.expr(v)));
                if let Some(body) = node.child_by_field_name("body") {
                    for section in children(body) {
                        if section.kind() != "pattern_section" {
                            continue;
                        }
                        let body = section.child_by_field_name("body").map(|b| b.id());
                        let mut inner = Vec::new();
                        for part in children(section) {
                            if Some(part.id()) == body {
                                inner.push(self.block(part));
                            } else if part.kind() == "pattern_guard" {
                                let guard_line = self.line(part);
                                let guard = children(part).into_iter().map(|g| self.expr(g));
                                inner.push(node_at(
                                    Kind::Other,
                                    guard_line,
                                    "when",
                                    guard.collect(),
                                ));
                            } else {
                                inner.push(self.pattern(part));
                            }
                        }
                        parts.push(node_at(Kind::Other, self.line(section), "case", inner));
                    }
                }
                ir::Node::new(Kind::Branch, line).with(parts)
            }
            "pass_statement"
            | "break_statement"
            | "continue_statement"
            | "breakpoint_statement" => {
                let name = node.kind().trim_end_matches("_statement");
                node_at(Kind::Other, line, name, Vec::new())
            }
            "annotation" | "region_start" | "region_end" => return,
            _ => self.value(node),
        };
        out.push(lowered);
    }

    /// A pattern of a `match`: a value it compares with, or a name it binds.
    fn pattern(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        match node.kind() {
            "pattern_binding" => {
                let name = children(node)
                    .into_iter()
                    .next()
                    .map_or("", |name| self.text(name));
                ir::Node::named(Kind::Let, line, name)
            }
            "pattern_open_ending" => node_at(Kind::Other, line, "..", Vec::new()),
            "array" => {
                let parts = children(node)
                    .into_iter()
                    .map(|p| self.pattern(p))
                    .collect();
                node_at(Kind::Other, line, "list", parts)
            }
            "dictionary" => {
                let parts = children(node)
                    .into_iter()
                    .map(|p| self.pattern(p))
                    .collect();
                node_at(Kind::Other, line, "dict", parts)
            }
            "pair" => {
                let mut parts = Vec::new();
                parts.extend(node.child_by_field_name("left").map(|key| self.expr(key)));
                parts.extend(
                    node.child_by_field_name("value")
                        .map(|value| self.pattern(value)),
                );
                node_at(Kind::Other, line, ":", parts)
            }
            _ => self.expr(node),
        }
    }

    /// A value, or an assignment written where one is.
    pub(super) fn value(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        match node.kind() {
            "assignment" => {
                let mut parts = Vec::new();
                parts.extend(node.child_by_field_name("left").map(|left| self.expr(left)));
                parts.extend(
                    node.child_by_field_name("right")
                        .map(|right| self.expr(right)),
                );
                ir::Node::new(Kind::Assign, line).with(parts)
            }
            "augmented_assignment" => {
                let target = node.child_by_field_name("left").map(|left| self.expr(left));
                let operator = node
                    .child_by_field_name("op")
                    .map_or("=", |operator| self.text(operator))
                    .to_owned();
                let value: Vec<ir::Node> = node
                    .child_by_field_name("right")
                    .map(|right| self.expr(right))
                    .into_iter()
                    .collect();
                let op = node_at(Kind::Op, line, &operator, value);
                match target {
                    Some(target) => ir::Node::new(Kind::Assign, line).with(vec![target, op]),
                    None => op,
                }
            }
            _ => self.expr(node),
        }
    }

    /// An identifier: `self`, a local, or a name that asks what it is.
    fn identifier(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let name = self.text(node);
        if name == "self" || self.scopes.is_local(node) {
            return ir::Node::named(Kind::Local, line, name);
        }
        let mut lowered = ir::Node::named(Kind::Name, line, name);
        if name != "super" {
            lowered.symbol = ask();
        }
        lowered
    }

    /// What GDScript writes and the IR has no kind for: an `other` named by
    /// its syntax, holding its parts.
    fn other(&mut self, node: Node<'_>) -> ir::Node {
        let parts = children(node)
            .into_iter()
            .map(|child| self.value(child))
            .collect();
        node_at(Kind::Other, self.line(node), node.kind(), parts)
    }

    /// The arguments of a call or an annotation.
    pub(super) fn arguments(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        children(node)
            .into_iter()
            .map(|argument| self.expr(argument))
            .collect()
    }

    /// A `let` for each parameter of a lambda or a setter, holding its
    /// default; its annotation asks for nothing.
    pub(super) fn closure_parameters(&mut self, parameters: Node<'_>) -> Vec<ir::Node> {
        self.parameters(parameters)
            .into_iter()
            .map(|param| {
                let mut binding = node_at(
                    Kind::Let,
                    self.line(parameters),
                    &param.name,
                    param.default.into_iter().collect(),
                );
                binding.ty = param.ty.map(super::types::unasked);
                binding
            })
            .collect()
    }

    /// `callee(arguments)`: a call, or, when `callee` reads `new` of a
    /// class, a call of the class.
    fn call(&mut self, callee: ir::Node, arguments: Option<Node<'_>>, line: u32) -> ir::Node {
        let callee = if callee.kind == Kind::Field && callee.name() == "new" {
            callee
                .children
                .into_iter()
                .next()
                .unwrap_or(callee_placeholder(line))
        } else {
            callee
        };
        let mut parts = vec![callee];
        if let Some(arguments) = arguments {
            parts.extend(self.arguments(arguments));
        }
        ir::Node::new(Kind::Call, line).with(parts)
    }

    pub(super) fn expr(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        match node.kind() {
            "identifier" => self.identifier(node),
            "attribute" => {
                let parts = children(node);
                let Some((base, rest)) = parts.split_first() else {
                    return self.other(node);
                };
                let mut current = self.expr(*base);
                for part in rest {
                    let line = self.line(*part);
                    current = match part.kind() {
                        "identifier" => field(line, self.text(*part), current),
                        "attribute_call" | "attribute_subscript" => {
                            let name = children(*part)
                                .into_iter()
                                .find(|child| child.kind() == "identifier")
                                .map_or("", |name| self.text(name));
                            let member = field(line, name, current);
                            let arguments = part.child_by_field_name("arguments");
                            if part.kind() == "attribute_call" {
                                self.call(member, arguments, line)
                            } else {
                                let index = self.index(arguments, line);
                                ir::Node::new(Kind::Index, line).with(vec![member, index])
                            }
                        }
                        _ => {
                            let other = self.expr(*part);
                            node_at(Kind::Other, line, ".", vec![current, other])
                        }
                    };
                }
                current
            }
            "call" => {
                let callee = children(node)
                    .into_iter()
                    .find(|child| child.kind() != "arguments")
                    .map_or_else(|| callee_placeholder(line), |callee| self.expr(callee));
                self.call(callee, node.child_by_field_name("arguments"), line)
            }
            // Godot 3's `.method()`: the method of the class it extends.
            "base_call" => {
                let name = super::child_of_kind(node, "identifier")
                    .map_or("", |name| self.text(name))
                    .to_owned();
                let member = field(line, &name, ir::Node::named(Kind::Name, line, "super"));
                self.call(member, node.child_by_field_name("arguments"), line)
            }
            "subscript" => {
                let value = children(node)
                    .into_iter()
                    .find(|child| child.kind() != "subscript_arguments")
                    .map_or_else(|| callee_placeholder(line), |value| self.expr(value));
                let index = self.index(node.child_by_field_name("arguments"), line);
                ir::Node::new(Kind::Index, line).with(vec![value, index])
            }
            "binary_operator" => {
                let operator = node
                    .child_by_field_name("op")
                    .map_or("", |operator| self.text(operator))
                    .to_owned();
                let mut parts = Vec::new();
                parts.extend(node.child_by_field_name("left").map(|left| self.expr(left)));
                parts.extend(
                    node.child_by_field_name("right")
                        .map(|right| self.expr(right)),
                );
                node_at(Kind::Op, line, &operator, parts)
            }
            "unary_operator" => {
                let operator = node.child(0).map_or("", |operator| self.text(operator));
                let operator = operator.to_owned();
                let parts = children(node).into_iter().map(|v| self.expr(v)).collect();
                node_at(Kind::Op, line, &operator, parts)
            }
            "conditional_expression" => {
                let mut parts = Vec::new();
                for name in ["condition", "left", "right"] {
                    parts.extend(node.child_by_field_name(name).map(|part| self.expr(part)));
                }
                ir::Node::new(Kind::Branch, line).with(parts)
            }
            "await_expression" => {
                let parts: Vec<ir::Node> = children(node)
                    .into_iter()
                    .take(1)
                    .map(|v| self.expr(v))
                    .collect();
                if parts.is_empty() {
                    return node_at(Kind::Other, line, "await", parts);
                }
                node_at(Kind::Await, line, "await", parts)
            }
            "lambda" => {
                let mut parts = node
                    .child_by_field_name("parameters")
                    .map(|parameters| self.closure_parameters(parameters))
                    .unwrap_or_default();
                parts.push(self.body_of(node));
                let mut closure = ir::Node::new(Kind::Closure, line).with(parts);
                if let Some(name) = node.child_by_field_name("name") {
                    closure.name = Some(self.text(name).to_owned());
                }
                closure
            }
            "array" => {
                let parts = children(node).into_iter().map(|v| self.expr(v)).collect();
                node_at(Kind::Other, line, "list", parts)
            }
            "dictionary" => {
                let parts = children(node).into_iter().map(|v| self.expr(v)).collect();
                node_at(Kind::Other, line, "dict", parts)
            }
            "pair" => {
                let mut parts = Vec::new();
                // `{key = value}`: the key is the string `"key"`.
                if let Some(key) = node.child_by_field_name("left") {
                    parts.push(if key.kind() == "identifier" {
                        ir::Node::named(Kind::Lit, self.line(key), self.text(key))
                    } else {
                        self.expr(key)
                    });
                }
                parts.extend(
                    node.child_by_field_name("value")
                        .map(|value| self.expr(value)),
                );
                node_at(Kind::Other, line, ":", parts)
            }
            "parenthesized_expression" => {
                let parts = children(node).into_iter().map(|v| self.expr(v)).collect();
                ir::Node::ungroup(line, parts)
            }
            "pattern_binding" => self.pattern(node),
            "string" | "string_name" | "node_path" | "get_node" | "integer" | "float" | "true"
            | "false" | "null" => ir::Node::named(Kind::Lit, line, self.text(node)),
            "assignment" | "augmented_assignment" => self.value(node),
            _ => self.other(node),
        }
    }

    /// What a subscript's brackets hold, as one index.
    fn index(&mut self, arguments: Option<Node<'_>>, line: u32) -> ir::Node {
        let mut indices = arguments
            .map(|arguments| self.arguments(arguments))
            .unwrap_or_default();
        match indices.len() {
            1 => indices.remove(0),
            _ => node_at(Kind::Other, line, ",", indices),
        }
    }
}

fn node_at(kind: Kind, line: u32, name: &str, children: Vec<ir::Node>) -> ir::Node {
    ir::Node::named(kind, line, name).with(children)
}

/// `value.name`, asking what member it is.
fn field(line: u32, name: &str, value: ir::Node) -> ir::Node {
    let mut field = node_at(Kind::Field, line, name, vec![value]);
    field.symbol = ask();
    field
}

/// What a call calls when the syntax is broken and says nothing.
fn callee_placeholder(line: u32) -> ir::Node {
    ir::Node::new(Kind::Other, line)
}
