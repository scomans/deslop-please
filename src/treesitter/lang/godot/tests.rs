//! Tests of the Godot frontend, end to end: a project on disk, discovered,
//! lowered, bound, analysed and linted.

use std::fs;
use std::path::Path;

use super::GodotFrontend;
use crate::analysis::{ItemId, ItemKind, Program, Wrapper};
use crate::configuration::Configuration;
use crate::lint::{self, Diagnostic, Lint};
use crate::treesitter::lang::{LanguageFrontend, TempWorkspace, WorkspaceLayout, program_of};

fn write(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent directory");
    }
    fs::write(&path, contents).expect("write fixture file");
}

const PROJECT: &str = "config_version=5\n\n[application]\n\nconfig/name=\"game\"\n";

/// A project of `files`, beside its `project.godot`.
fn project(files: &[(&str, &str)]) -> TempWorkspace {
    let temp = TempWorkspace::new("godot");
    write(temp.path(), "project.godot", PROJECT);
    for (path, contents) in files {
        write(temp.path(), path, contents);
    }
    temp
}

fn analyze(root: &Path) -> (Program, Vec<Diagnostic>) {
    let program = program_of(root, &GodotFrontend::new(), &Configuration::default());
    let diagnostics = lint::check(&program, None);
    (program, diagnostics)
}

fn item(program: &Program, name: &str, kind: ItemKind) -> ItemId {
    program
        .items
        .iter()
        .position(|item| item.name == name && item.kind == kind)
        .map(ItemId::new)
        .unwrap_or_else(|| panic!("no {kind:?} named {name}"))
}

/// The member `member` of the type `owner`, named under it.
fn member(program: &Program, owner: &str, member: &str) -> ItemId {
    let owner_id = item(program, owner, ItemKind::Type);
    let name = format!("{owner}::{member}");
    program
        .items
        .iter()
        .position(|item| item.parent == Some(owner_id) && item.name == name)
        .map(ItemId::new)
        .unwrap_or_else(|| panic!("no {name}"))
}

fn keys(diagnostics: &[Diagnostic], lint: Lint) -> Vec<&str> {
    diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.lint == lint)
        .map(|diagnostic| diagnostic.key.as_str())
        .collect()
}

/// The holders of the references to `target`, by name, sorted.
fn holders(program: &Program, target: ItemId) -> Vec<&str> {
    let mut holders: Vec<&str> = program
        .references
        .iter()
        .filter(|reference| reference.item == target)
        .filter_map(|reference| reference.holder)
        .map(|holder| program.items[holder.index()].name.as_str())
        .collect();
    holders.sort();
    holders.dedup();
    holders
}

#[test]
fn a_script_is_a_class_whose_bare_members_are_its_own() {
    let temp = project(&[
        (
            "queue/ring.gd",
            "class_name Ring\n\
             extends RefCounted\n\
             \n\
             var count := 0\n\
             \n\
             func push(item: int) -> void:\n\
             \tcount += item\n",
        ),
        (
            "queue/run_queue.gd",
            "class_name RunQueue\n\
             extends RefCounted\n\
             \n\
             var items: Array[int] = []\n\
             var ring := Ring.new()\n\
             \n\
             func push(item: int) -> void:\n\
             \tring.push(item)\n\
             \n\
             func contents() -> Array[int]:\n\
             \treturn items\n\
             \n\
             func is_full() -> bool:\n\
             \treturn items.size() > 3\n",
        ),
        (
            "report.gd",
            "extends Node\n\
             \n\
             func drain(queue: RunQueue) -> void:\n\
             \tqueue.items.append(1)\n\
             \n\
             func grow(queue: RunQueue) -> void:\n\
             \tqueue.contents().append(2)\n",
        ),
    ]);
    let (program, diagnostics) = analyze(temp.path());

    let queue = item(&program, "RunQueue", ItemKind::Type);
    let push = member(&program, "RunQueue", "push");
    assert_eq!(program.items[push.index()].parent, Some(queue));
    let items = member(&program, "RunQueue", "items");
    assert_eq!(program.items[items.index()].kind, ItemKind::Field);

    // `ring.push(item)` is `self.ring.push(item)`: a forwarder on the field
    // whose type `Ring.new()` says.
    let ring = member(&program, "RunQueue", "ring");
    match program.wrappers.get(&push) {
        Some(Wrapper::Forwarder { fields, .. }) => assert_eq!(fields, &[ring]),
        other => panic!("RunQueue.push is no forwarder: {other:?}"),
    }
    // `return items` hands the array out.
    let contents = member(&program, "RunQueue", "contents");
    match program.wrappers.get(&contents) {
        Some(Wrapper::Accessor { lent, .. }) => assert_eq!(lent, &[items]),
        other => panic!("RunQueue.contents is no accessor: {other:?}"),
    }
    // The script without a `class_name` is named by its file, and reaches
    // `RunQueue` by its `class_name` alone.
    let report = item(&program, "Report", ItemKind::Type);
    assert!(program.items[report.index()].parent.is_none());
    assert_eq!(
        holders(&program, items),
        ["Report::drain", "RunQueue::contents", "RunQueue::is_full"]
    );

    let leak = diagnostics
        .iter()
        .find(|d| d.lint == Lint::FieldLeak && d.key == "game/queue/run_queue/RunQueue::items")
        .unwrap_or_else(|| panic!("RunQueue::items leaks: {diagnostics:?}"));
    assert!(
        leak.notes.iter().any(|note| note.contains(", through ")),
        "the accessor hands the field out: {:?}",
        leak.notes
    );
    // What only the class itself touches stays in.
    assert!(
        !keys(&diagnostics, Lint::FieldLeak).contains(&"game/queue/ring/Ring::count"),
        "{diagnostics:?}"
    );
}

#[test]
fn preloads_extends_inner_classes_enums_and_properties_are_read() {
    let temp = project(&[
        (
            "base.gd",
            "extends Node\n\
             \n\
             var items := []\n\
             \n\
             func size() -> int:\n\
             \treturn items.size()\n",
        ),
        (
            "child.gd",
            "extends \"res://base.gd\"\n\
             \n\
             const Kind = preload(\"kinds.gd\")\n\
             \n\
             enum State { IDLE, BUSY = 2 }\n\
             \n\
             var state := State.IDLE\n\
             var _limit := 3\n\
             var limit: int:\n\
             \tget:\n\
             \t\treturn _limit\n\
             \tset(value):\n\
             \t\t_limit = value\n\
             \n\
             class Slot extends RefCounted:\n\
             \tvar taken := false\n\
             \n\
             \tfunc take() -> void:\n\
             \t\ttaken = true\n\
             \n\
             func add(item) -> void:\n\
             \titems.append(item)\n\
             \tvar slot := Slot.new()\n\
             \tslot.take()\n\
             \tvar kind = Kind.new()\n\
             \tkind.mark()\n\
             \n\
             static func make() -> int:\n\
             \treturn State.BUSY\n",
        ),
        (
            "kinds.gd",
            "extends RefCounted\n\
             \n\
             func mark() -> void:\n\
             \tpass\n",
        ),
    ]);
    let (program, _) = analyze(temp.path());

    // `extends "res://base.gd"` gives `Child` the fields of `Base`, which
    // a bare name in `Child` reaches.
    let items = member(&program, "Base", "items");
    assert_eq!(holders(&program, items), ["Base::size", "Child::add"]);

    // An inner class is a type in its script's, and its members its own.
    let slot = member(&program, "Child", "Slot");
    assert_eq!(program.items[slot.index()].kind, ItemKind::Type);
    let take = member(&program, "Child::Slot", "take");
    assert_eq!(holders(&program, take), ["Child::add"]);
    let taken = member(&program, "Child::Slot", "taken");
    assert_eq!(holders(&program, taken), ["Child::Slot::take"]);

    // A named enum is a type of variants.
    let state = member(&program, "Child", "State");
    assert_eq!(program.items[state.index()].kind, ItemKind::Type);
    let busy = member(&program, "Child::State", "BUSY");
    assert_eq!(program.items[busy.index()].kind, ItemKind::Variant);
    assert_eq!(holders(&program, busy), ["Child::make"]);

    // A property's getter and setter are code of the field.
    let limit = member(&program, "Child", "_limit");
    assert_eq!(holders(&program, limit), ["Child::limit"]);

    // A `const` that preloads a script imports its class.
    let mark = member(&program, "Kinds", "mark");
    assert_eq!(holders(&program, mark), ["Child::add"]);
    assert!(
        !program.items.iter().any(|item| item.name == "Child::Kind"),
        "a preload is no constant"
    );
}

#[test]
fn scripts_that_import_each_other_by_path_or_class_name_make_a_cycle() {
    let temp = project(&[
        (
            "a.gd",
            "class_name A\n\
             \n\
             func ping(b: B) -> int:\n\
             \treturn b.pong()\n",
        ),
        (
            "b.gd",
            "class_name B\n\
             const Other = preload(\"res://a.gd\")\n\
             \n\
             func pong() -> int:\n\
             \treturn Other.new().ping(self)\n",
        ),
    ]);
    let (_, diagnostics) = analyze(temp.path());
    assert_eq!(keys(&diagnostics, Lint::ModuleCycle), ["game/a,game/b"]);
}

#[test]
fn tests_plugins_and_ignored_directories_are_told_apart() {
    let temp = project(&[
        ("main.gd", "extends Node\n"),
        ("tests/helpers.gd", "extends RefCounted\n"),
        (
            "check/queue_check.gd",
            "extends GutTest\n\nfunc test_x():\n\tpass\n",
        ),
        (
            "check/suite.gd",
            "class_name SuiteTest\nextends GdUnitTestSuite\n",
        ),
        ("check/test_ring.gd", "extends Node\n"),
        ("addons/gut/test.gd", "class_name GutTest\nextends Node\n"),
        ("generated/.gdignore", ""),
        ("generated/skip.gd", "extends Node\n"),
        (".godot/editor/cache.gd", "extends Node\n"),
    ]);
    let frontend = GodotFrontend::new();
    assert!(frontend.detect(temp.path()));
    let mut layout = WorkspaceLayout::new(temp.path().to_path_buf());
    frontend
        .discover(temp.path(), &Configuration::default(), &mut layout)
        .expect("discovery succeeds");
    let files: Vec<(&str, bool)> = layout
        .files
        .iter()
        .map(|file| (file.rel_path.as_str(), file.is_test))
        .collect();
    assert_eq!(
        files,
        [
            ("check/queue_check.gd", true),
            ("check/suite.gd", true),
            ("check/test_ring.gd", true),
            ("main.gd", false),
            ("tests/helpers.gd", true),
        ]
    );
    let main = layout.file_to_module["main.gd"];
    assert_eq!(layout.tree.display(main), "game/main");
}

#[test]
fn a_project_in_a_directory_below_is_found() {
    let temp = TempWorkspace::new("godot-nested");
    write(temp.path(), "README.md", "");
    write(temp.path(), "game/project.godot", "config_version=5\n");
    write(temp.path(), "game/player.gd", "extends Node\n");
    let frontend = GodotFrontend::new();
    assert!(frontend.detect(temp.path()));
    let mut layout = WorkspaceLayout::new(temp.path().to_path_buf());
    frontend
        .discover(temp.path(), &Configuration::default(), &mut layout)
        .expect("discovery succeeds");
    let module = layout.file_to_module["game/player.gd"];
    assert_eq!(
        layout.tree.display(module),
        "game/player",
        "a project without a name is named by its directory"
    );

    let deep = TempWorkspace::new("godot-deep");
    write(deep.path(), "tests/fixtures/game/project.godot", "");
    assert!(
        !frontend.detect(deep.path()),
        "a project deeper down is a fixture, not the workspace's"
    );

    let empty = TempWorkspace::new("godot-none");
    write(empty.path(), "player.gd", "extends Node\n");
    assert!(
        !frontend.detect(empty.path()),
        "scripts without a project.godot are no project"
    );
}

/// `res://actor.gd`, a base of nine fields with a method of its own that
/// works on them, and `kids` scripts that extend it, by class name or by
/// path, and work on its fields through their own receiver.
fn family(kids: usize) -> Vec<(String, String)> {
    let fields: Vec<String> = (0..9).map(|at| format!("f{at}")).collect();
    let mut base = String::from("class_name Actor\nextends Node\n\nvar _world = []\n");
    for field in &fields {
        base.push_str(&format!("var {field} = []\n"));
    }
    base.push_str("\nfunc tick() -> void:\n\t_world.clear()\n");
    for field in &fields {
        base.push_str(&format!("\t{field}.clear()\n"));
    }
    let mut files = vec![("actor.gd".to_owned(), base)];
    for kid in 0..kids {
        let extends = if kid % 2 == 0 {
            "extends Actor".to_owned()
        } else {
            "extends \"res://actor.gd\"".to_owned()
        };
        let mut body = format!("{extends}\n\nfunc act() -> void:\n");
        for field in &fields {
            body.push_str(&format!("\t{field}.append(1)\n"));
        }
        body.push_str("\tself.f0.append(2)\n");
        files.push((format!("kids/kid_{kid}.gd"), body));
    }
    files
}

#[test]
fn a_subclass_working_on_its_base_s_fields_is_no_leak_but_a_wide_base() {
    let files = family(3);
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let temp = project(&files);
    let (_, diagnostics) = analyze(temp.path());
    assert_eq!(keys(&diagnostics, Lint::FieldLeak), Vec::<&str>::new());
    assert_eq!(keys(&diagnostics, Lint::WideBase), ["game/actor/Actor"]);
    let wide = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.lint == Lint::WideBase)
        .expect("a wide base");
    assert_eq!(
        wide.message,
        "`Actor` is a wide base: 3 subclasses use 9 of its fields directly (30 places)"
    );
}

#[test]
fn a_subclass_reaching_into_another_instance_and_outsiders_still_leak() {
    let mut files = family(1);
    files[1]
        .1
        .push_str("\nfunc meet(other: Actor) -> void:\n\tother.f1.append(3)\n");
    files.push((
        "world.gd".to_owned(),
        "extends Node\n\nfunc spawn(actor: Actor) -> void:\n\tactor._world.append(1)\n".to_owned(),
    ));
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let temp = project(&files);
    let (_, diagnostics) = analyze(temp.path());
    assert_eq!(
        keys(&diagnostics, Lint::FieldLeak),
        ["game/actor/Actor::_world", "game/actor/Actor::f1"]
    );
    let world = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.key == "game/actor/Actor::_world")
        .expect("a leak of `_world`");
    assert!(
        world.notes[0].contains("leading `_` marks `_world` internal"),
        "{:?}",
        world.notes
    );
    // One subclass is no wide base.
    assert_eq!(keys(&diagnostics, Lint::WideBase), Vec::<&str>::new());
}
