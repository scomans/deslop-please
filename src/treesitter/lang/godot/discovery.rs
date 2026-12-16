//! Godot project discovery: each `project.godot` is a package, the
//! directories below it are its modules, and each `.gd` script is a module
//! of its own, as `res://` paths name them. A directory holding a
//! `.gdignore` is one Godot itself does not import, and `addons/` holds
//! plugins written elsewhere; neither is read.

use std::path::{Path, PathBuf};

use ignore::WalkBuilder;

use crate::Error;
use crate::tree::NodeKind;
use crate::treesitter::lang::{DiscoveredFile, Language, WorkspaceLayout, relative_path};

use super::{Script, Scripts};

/// Directories never descended into, whatever `.gitignore` says.
const SKIP_DIRECTORIES: &[&str] = &[".godot", ".import", ".git", "addons", "node_modules"];

/// The base classes of GUT's and gdUnit4's tests.
const TEST_BASES: &[&str] = &["GutTest", "GdUnitTestSuite"];

/// Discover every Godot project and script under `root`, filling `layout`
/// and `scripts`.
pub(super) fn discover(
    root: &Path,
    layout: &mut WorkspaceLayout,
    scripts: &mut Scripts,
) -> Result<(), Error> {
    let (projects, files) = walk(root)?;
    for path in files {
        // The deepest project whose directory holds the script.
        let Some(project) = projects
            .iter()
            .filter(|project| path.starts_with(project))
            .max_by_key(|project| project.components().count())
        else {
            continue;
        };
        add_file(root, project, &path, layout, scripts);
    }
    Ok(())
}

/// Whether `root` holds a Godot project: its own `project.godot`, or one in
/// a directory right below it, as a repository that holds a game and more
/// keeps it. One deeper, such as a test's fixture, makes no project of the
/// workspace.
pub(super) fn detect(root: &Path) -> bool {
    if root.join("project.godot").is_file() {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        path.is_dir()
            && !is_skipped_directory(&path)
            && !path.join(".gdignore").is_file()
            && path.join("project.godot").is_file()
    })
}

/// The directory of every `project.godot` under `root`, and every `.gd`
/// file, both sorted by path.
fn walk(root: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>), Error> {
    let mut walk = WalkBuilder::new(root);
    walk.standard_filters(true);
    walk.follow_links(false);
    walk.sort_by_file_path(|a, b| a.cmp(b));
    walk.filter_entry(|entry| {
        let path = entry.path();
        !(entry.file_type().is_some_and(|kind| kind.is_dir())
            && (is_skipped_directory(path) || path.join(".gdignore").is_file()))
    });
    let mut projects = Vec::new();
    let mut files = Vec::new();
    for entry in walk.build() {
        let entry =
            entry.map_err(|e| Error::new(format!("cannot walk `{}`: {e}", root.display())))?;
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if name == "project.godot" {
            if let Some(parent) = entry.path().parent() {
                projects.push(parent.to_path_buf());
            }
        } else if name.ends_with(".gd") {
            files.push(entry.path().to_path_buf());
        }
    }
    Ok((projects, files))
}

/// Register one script: its project's package, the module nodes on the way
/// down, and its `DiscoveredFile`; and what its first lines say of it.
fn add_file(
    root: &Path,
    project: &Path,
    path: &Path,
    layout: &mut WorkspaceLayout,
    scripts: &mut Scripts,
) {
    let relative = relative_path(root, path);
    let inside = relative_path(project, path);
    let components: Vec<&str> = inside
        .split('/')
        .filter(|component| !component.is_empty())
        .collect();
    let Some((file_name, directories)) = components.split_last() else {
        return;
    };
    let source = std::fs::read(path).unwrap_or_default();
    let header = header(&String::from_utf8_lossy(&source));
    let package_name = package_name(root, project);
    let package = layout.tree.child_with_lang(
        layout.tree.root(),
        NodeKind::Package,
        &package_name,
        Some(Language::GDScript),
    );
    layout.package_names.entry(package_name).or_insert(package);
    let mut parent = package;
    let mut in_test_directory = false;
    for directory in directories {
        parent = layout.tree.child(parent, NodeKind::Module, directory);
        if is_test_directory(directory) {
            layout.tree.node_mut(parent).test = true;
            in_test_directory = true;
        }
    }
    let stem = file_name.strip_suffix(".gd").unwrap_or(file_name);
    let module = layout.tree.child(parent, NodeKind::Module, stem);
    let is_test = in_test_directory
        || stem.starts_with("test_")
        || stem.ends_with("_test")
        || header
            .extends
            .as_deref()
            .is_some_and(|base| TEST_BASES.contains(&base) || base.contains("addons/gut/"));
    if is_test {
        layout.tree.node_mut(module).test = true;
    }
    let project_dir = relative_path(root, project);
    scripts.insert(
        relative.clone(),
        Script {
            class: header.class_name.unwrap_or_else(|| class_of_stem(stem)),
            named: header.named,
            project: project_dir,
        },
    );
    layout.files.push(DiscoveredFile {
        abs_path: path.to_path_buf(),
        rel_path: relative.clone(),
        module_id: module,
        package_id: package,
        language: Language::GDScript,
        is_test,
    });
    layout.file_to_module.insert(relative, module);
}

/// The package a project is: the `config/name` its `project.godot` gives
/// it, with what is not a letter, a digit, `-` or `_` written as `_`, or
/// the name of its directory when it gives none.
fn package_name(root: &Path, project: &Path) -> String {
    let manifest = std::fs::read_to_string(project.join("project.godot")).unwrap_or_default();
    if let Some(name) = configured_name(&manifest) {
        return name;
    }
    let directory = if project == root {
        root.canonicalize().unwrap_or_else(|_| root.to_path_buf())
    } else {
        project.to_path_buf()
    };
    directory
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("game")
        .to_owned()
}

/// The `config/name` of a `project.godot`'s `[application]` section.
fn configured_name(manifest: &str) -> Option<String> {
    let mut section = "";
    for line in manifest.lines() {
        let line = line.trim();
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            section = name;
            continue;
        }
        let Some(value) = line.strip_prefix("config/name") else {
            continue;
        };
        let Some(value) = value.trim_start().strip_prefix('=') else {
            continue;
        };
        if section != "application" {
            continue;
        }
        let name: String = value
            .trim()
            .trim_matches('"')
            .trim()
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        return (!name.is_empty()).then_some(name);
    }
    None
}

/// What a script's header says: its `class_name` and what it `extends`.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Header {
    pub class_name: Option<String>,
    pub named: bool,
    pub extends: Option<String>,
}

/// The `class_name` and `extends` written before a script's first member,
/// in either order and on one line or two: `class_name Queue extends Node`.
pub(super) fn header(source: &str) -> Header {
    let mut header = Header::default();
    for line in source.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() || line.starts_with('@') && !line.contains(' ') {
            continue;
        }
        let mut words = line.split_whitespace().peekable();
        let mut said = false;
        while let Some(word) = words.next() {
            match word {
                "class_name" => {
                    let Some(name) = words.next() else { break };
                    let name = name.trim_end_matches(',');
                    if !name.is_empty() {
                        header.class_name = Some(name.to_owned());
                        header.named = true;
                    }
                    said = true;
                }
                "extends" => {
                    let Some(base) = words.next() else { break };
                    header.extends = Some(base.trim_matches(['"', '\'']).to_owned());
                    said = true;
                }
                // `@tool` and other annotations on the same line.
                _ if word.starts_with('@') => {}
                _ => break,
            }
        }
        if !said {
            break;
        }
    }
    header
}

/// The class a script with no `class_name` is: its file's name in
/// PascalCase, as Godot's style guide names the class the file holds.
pub(super) fn class_of_stem(stem: &str) -> String {
    stem.split(['_', '-', ' ', '.'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        })
        .collect()
}

fn is_test_directory(name: &str) -> bool {
    matches!(name, "test" | "tests")
}

fn is_skipped_directory(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| SKIP_DIRECTORIES.contains(&name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_names_the_class_and_what_it_extends() {
        assert_eq!(
            header("@tool\nclass_name RunQueue\nextends Node\n\nvar x = 1\n"),
            Header {
                class_name: Some("RunQueue".into()),
                named: true,
                extends: Some("Node".into()),
            }
        );
        assert_eq!(
            header("class_name Foo extends Bar # a class\n"),
            Header {
                class_name: Some("Foo".into()),
                named: true,
                extends: Some("Bar".into()),
            }
        );
        assert_eq!(
            header("# A test.\nextends \"res://addons/gut/test.gd\"\n"),
            Header {
                class_name: None,
                named: false,
                extends: Some("res://addons/gut/test.gd".into()),
            }
        );
        assert_eq!(header("var x\nclass_name Late\n"), Header::default());
    }

    #[test]
    fn a_project_is_named_by_its_configuration() {
        let manifest = "config_version=5\n\n[application]\n\nconfig/name=\"Run Queue\"\nrun/main_scene=\"res://main.tscn\"\n";
        assert_eq!(configured_name(manifest).as_deref(), Some("Run_Queue"));
        assert_eq!(configured_name("[other]\nconfig/name=\"x\"\n"), None);
        assert_eq!(configured_name(""), None);
    }

    #[test]
    fn a_script_without_a_class_name_is_named_by_its_file() {
        assert_eq!(class_of_stem("run_queue"), "RunQueue");
        assert_eq!(class_of_stem("player"), "Player");
        assert_eq!(class_of_stem("HUD"), "HUD");
    }
}
