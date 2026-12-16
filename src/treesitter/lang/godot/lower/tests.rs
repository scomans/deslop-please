//! What GDScript's lowering writes of a script: its class and members, its
//! imports, the IR of its code and what asks to be bound.

use std::path::PathBuf;

use super::*;
use crate::tree::Tree;
use crate::treesitter::lang::godot::Script;

const PATH: &str = "game/queue/run_queue.gd";

fn scripts() -> Scripts {
    let script = |class: &str, named: bool| Script {
        class: class.to_owned(),
        named,
        project: "game".to_owned(),
    };
    Scripts::from([
        (PATH.to_owned(), script("RunQueue", true)),
        ("game/queue/ring.gd".to_owned(), script("Ring", false)),
    ])
}

fn lowered(source: &str) -> Lowered {
    let module = Tree::new().root();
    let file = DiscoveredFile {
        abs_path: PathBuf::from("/workspace").join(PATH),
        rel_path: PATH.to_owned(),
        module_id: module,
        package_id: module,
        language: Language::GDScript,
        is_test: false,
    };
    lower(&file, source, &scripts())
}

fn decl<'a>(lowered: &'a Lowered, name: &str) -> &'a Decl {
    lowered
        .decls
        .iter()
        .find(|decl| decl.name == name)
        .unwrap_or_else(|| {
            let names: Vec<&str> = lowered.decls.iter().map(|d| d.name.as_str()).collect();
            panic!("no decl `{name}` among {names:?}")
        })
}

/// The body of `name`, a line for each node, its kind and its name,
/// indented by how deep it is.
fn body(lowered: &Lowered, name: &str) -> String {
    fn write(out: &mut String, node: &ir::Node, depth: usize) {
        out.push_str(&"  ".repeat(depth));
        out.push_str(node.kind.name());
        if let Some(name) = &node.name {
            out.push(' ');
            out.push_str(name);
        }
        out.push('\n');
        for child in &node.children {
            write(out, child, depth + 1);
        }
    }
    let mut out = String::new();
    write(
        &mut out,
        decl(lowered, name).def.body.as_ref().expect("a body"),
        0,
    );
    out
}

#[test]
fn the_script_is_a_type_that_holds_what_it_declares() {
    let lowered = lowered(
        "@tool\n\
         class_name RunQueue extends Node\n\
         \n\
         signal drained(count: int)\n\
         const LIMIT := 4\n\
         enum { LOW, HIGH }\n\
         @export var items: Array[int] = []\n\
         var _head := 0\n\
         \n\
         func push(item: int) -> void:\n\
         \tpass\n\
         \n\
         static func make() -> RunQueue:\n\
         \treturn null\n",
    );
    let class = decl(&lowered, "RunQueue");
    assert_eq!(class.def.kind, DefKind::Type);
    assert!(
        class.package_visible,
        "a class_name is known across the project"
    );
    assert_eq!(class.supertypes[0].name, "Node");
    assert_eq!(class.def.annotations[0].name(), "@tool");
    let owner = lowered
        .decls
        .iter()
        .position(|decl| decl.name == "RunQueue");
    for (name, kind) in [
        ("drained", DefKind::Function),
        ("LIMIT", DefKind::Constant),
        ("LOW", DefKind::Constant),
        ("items", DefKind::Field),
        ("_head", DefKind::Field),
        ("push", DefKind::Function),
        ("make", DefKind::Function),
    ] {
        let member = decl(&lowered, name);
        assert_eq!(member.def.kind, kind, "{name}");
        assert_eq!(member.parent, owner, "{name} is the class's");
    }
    let items = decl(&lowered, "items");
    assert_eq!(items.def.ty.as_ref().map(|ty| ty.args.len()), Some(1));
    assert_eq!(items.def.annotations[0].name(), "@export");
    assert!(items.def.exported);
    assert!(!decl(&lowered, "_head").def.exported);
    assert_eq!(decl(&lowered, "_head").def.ty.as_ref().unwrap().name, "int");

    let push = decl(&lowered, "push");
    assert!(push.def.params[0].receiver, "a method takes self");
    assert_eq!(push.def.params[1].name, "item");
    let make = decl(&lowered, "make");
    assert!(make.def.params.is_empty(), "a static func takes no self");
}

#[test]
fn a_preload_of_a_script_imports_its_class() {
    let lowered = lowered(
        "extends Node\n\
         const RingScript = preload(\"res://queue/ring.gd\")\n\
         const Ring = preload(\"ring.gd\")\n\
         const Scene = preload(\"res://main.tscn\")\n",
    );
    let imports: Vec<(&str, &ImportKind)> = lowered
        .imports
        .iter()
        .map(|import| (import.specifier.as_deref().unwrap(), &import.kind))
        .collect();
    assert_eq!(
        imports,
        [
            (
                "res://queue/ring.gd",
                &ImportKind::Named {
                    name: "Ring".into(),
                    alias: Some("RingScript".into())
                }
            ),
            (
                "ring.gd",
                &ImportKind::Named {
                    name: "Ring".into(),
                    alias: None
                }
            ),
        ]
    );
    assert_eq!(decl(&lowered, "Scene").def.kind, DefKind::Constant);
    assert!(lowered.decls.iter().all(|decl| decl.name != "RingScript"));
}

#[test]
fn code_reads_locals_members_constructors_and_lambdas() {
    let lowered = lowered(
        "extends Node\n\
         var items := []\n\
         \n\
         func push(item) -> void:\n\
         \tvar ring := Ring.new(item)\n\
         \titems.append(ring)\n\
         \tself.items[0] += 1\n\
         \tvar f = func(x): return x * item\n\
         \tawait get_tree().process_frame\n",
    );
    let push = body(&lowered, "push");
    for expected in [
        // `Ring.new(item)` calls the class.
        "let ring\n    call\n      name Ring",
        // A member written bare asks what it is.
        "call\n    field append\n      name items",
        // `self` is the receiver, a local.
        "field items\n        local self",
        "op +=",
        "closure",
        "local item",
        "await await\n    field process_frame\n      call\n        name get_tree",
    ] {
        assert!(push.contains(expected), "no {expected:?} in\n{push}");
    }
    let push = decl(&lowered, "push");
    let bound: Vec<&str> = push.bindings.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(bound, ["ring", "f"]);
}

#[test]
fn match_and_branches_keep_their_parts() {
    let lowered = lowered(
        "extends Node\n\
         func pick(x):\n\
         \tmatch x:\n\
         \t\t1, 2:\n\
         \t\t\treturn 0\n\
         \t\tvar y when y > 3:\n\
         \t\t\treturn y\n\
         \tif x:\n\
         \t\tpass\n\
         \telif x == 2:\n\
         \t\tpass\n\
         \telse:\n\
         \t\tpass\n\
         \treturn x if x else 0\n",
    );
    let pick = body(&lowered, "pick");
    for expected in ["other case", "let y", "other when", "other elif", "local y"] {
        assert!(pick.contains(expected), "no {expected:?} in\n{pick}");
    }
}
