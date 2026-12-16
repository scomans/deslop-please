//! Type annotations, as types. A name or a dotted path is a type of that
//! name, and `Array[T]` or `Dictionary[K, V]` is that collection applied to
//! what it holds. Every part of an annotation is at the line it starts on.

use tree_sitter::Node;

use crate::ir::{self, Sharing};
use crate::treesitter::lowered::ask;

use super::{Lowerer, children};

/// `ty` asking for no symbol anywhere in it.
pub(super) fn unasked(mut ty: ir::Type) -> ir::Type {
    ty.symbol = None;
    ty.args = ty.args.into_iter().map(unasked).collect();
    ty
}

impl Lowerer<'_> {
    /// The annotation `node` as a type, each name in it asking for a symbol.
    pub(super) fn type_of(&self, node: Node<'_>) -> ir::Type {
        self.ty(node, self.line(node))
    }

    fn ty(&self, node: Node<'_>, line: u32) -> ir::Type {
        let path = |name: String| ir::Type {
            symbol: ask(),
            ..ir::Type::new(name, line).shared(Sharing::Object)
        };
        match node.kind() {
            "type" => match children(node).as_slice() {
                [one] => self.ty(*one, line),
                _ => ir::Type::new(self.text(node), line),
            },
            "identifier" => path(self.text(node).to_owned()),
            "attribute" => path(self.dotted(node)),
            "subscript" => {
                let parts = children(node);
                let Some((base, rest)) = parts.split_first() else {
                    return ir::Type::new(self.text(node), line);
                };
                let mut ty = self.ty(*base, line);
                ty.args = rest
                    .iter()
                    .filter(|part| part.kind() == "subscript_arguments")
                    .flat_map(|part| children(*part))
                    .map(|argument| self.ty(argument, line))
                    .collect();
                ty
            }
            _ => ir::Type::new(self.text(node), line),
        }
    }

    /// `a.b.c`, with what is written between the parts left out.
    pub(super) fn dotted(&self, node: Node<'_>) -> String {
        self.text(node)
            .split('.')
            .map(str::trim)
            .filter(|segment| !segment.is_empty())
            .collect::<Vec<_>>()
            .join(".")
    }

    /// The type a field or a constant holds when only its value says: a
    /// literal's, or what a constructor makes: `Ring.new()`, `Vector2(1, 2)`.
    pub(super) fn value_type(&self, value: Node<'_>) -> Option<ir::Type> {
        let line = self.line(value);
        let simple = |name: &str| Some(ir::Type::new(name, line).shared(Sharing::Object));
        match value.kind() {
            "array" => simple("Array"),
            "dictionary" => simple("Dictionary"),
            "integer" => simple("int"),
            "float" => simple("float"),
            "string" => simple("String"),
            "string_name" => simple("StringName"),
            "node_path" => simple("NodePath"),
            "true" | "false" => simple("bool"),
            "attribute" => {
                // `A.B.new()`: what the parts before `new` name.
                let parts = children(value);
                let (last, before) = parts.split_last()?;
                let called = last.kind() == "attribute_call"
                    && children(*last)
                        .first()
                        .is_some_and(|name| self.text(*name) == "new");
                let path: Option<Vec<&str>> = before
                    .iter()
                    .map(|part| (part.kind() == "identifier").then(|| self.text(*part)))
                    .collect();
                called
                    .then_some(path)
                    .flatten()
                    .filter(|path| !path.is_empty())
                    .map(|path| ir::Type::new(path.join("."), line).shared(Sharing::Object))
            }
            "call" => {
                let callee = children(value).into_iter().next()?;
                let name = self.text(callee);
                (callee.kind() == "identifier"
                    && name.chars().next().is_some_and(char::is_uppercase))
                .then(|| ir::Type::new(name, line).shared(Sharing::Object))
            }
            _ => None,
        }
    }
}
