//! Names that affect how GDScript code is read.

use super::types::Types;
use crate::analysis::access::Methods;

/// Godot's scalar Variant types: a method call on one reaches no further
/// than its value.
const SCALARS: [&str; 4] = ["bool", "int", "float", "void"];

/// Godot's other value types, which are copied whenever they are assigned
/// or passed, so a borrow of one only reads it.
const PLAIN: [&str; 24] = [
    "String",
    "StringName",
    "NodePath",
    "Vector2",
    "Vector2i",
    "Vector3",
    "Vector3i",
    "Vector4",
    "Vector4i",
    "Rect2",
    "Rect2i",
    "Transform2D",
    "Transform3D",
    "Plane",
    "Quaternion",
    "AABB",
    "Basis",
    "Projection",
    "Color",
    "RID",
    "Callable",
    "Signal",
    "PackedStringArray",
    "PackedByteArray",
];

pub(super) const TYPES: Types = Types {
    scalars: &SCALARS,
    plain: &PLAIN,
    ..Types::EMPTY
};

/// Methods of `Array`, `Dictionary` and the packed arrays that change what
/// they are called on.
const MUTATING: [&str; 21] = [
    "append",
    "append_array",
    "assign",
    "clear",
    "erase",
    "fill",
    "insert",
    "make_read_only",
    "merge",
    "pop_at",
    "pop_back",
    "pop_front",
    "push_back",
    "push_front",
    "remove_at",
    "resize",
    "reverse",
    "set",
    "shuffle",
    "sort",
    "sort_custom",
];

/// `duplicate()` hands out a copy of the collection.
const COPIES: [&str; 1] = ["duplicate"];

pub(super) const METHODS: Methods = Methods {
    copies: &COPIES,
    mutates: &MUTATING,
    ..Methods::EMPTY
};
