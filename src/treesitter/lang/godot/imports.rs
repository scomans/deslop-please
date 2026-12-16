//! What a GDScript import names: the script a `preload`, a `load` or an
//! `extends` gives the path of, by `res://` from its project's directory or
//! relative to the importing script's, and the class that script is.

use crate::treesitter::lang::{DiscoveredFile, ResolvedImport, WorkspaceLayout};
use crate::treesitter::lowered::{Import, ImportKind};

use super::Scripts;

/// The module of the script `import`, written in `from_file`, names, and
/// the class it takes from it.
pub(super) fn bind_import(
    layout: &WorkspaceLayout,
    scripts: &Scripts,
    from_file: &DiscoveredFile,
    import: &Import,
) -> Option<ResolvedImport> {
    let specifier = import.specifier.as_deref()?;
    let target = script_path(scripts, &from_file.rel_path, specifier)?;
    let module = *layout.file_to_module.get(&target)?;
    let item_name = match &import.kind {
        ImportKind::Named { name, .. } => Some(name.clone()),
        _ => None,
    };
    Some(ResolvedImport::Module {
        module,
        item_name,
        is_default: false,
        is_glob: false,
    })
}

/// The workspace-relative path of the script `specifier` names from the
/// script at `from`: `res://queue/ring.gd`, `ring.gd`, `../ring.gd`.
pub(super) fn script_path(scripts: &Scripts, from: &str, specifier: &str) -> Option<String> {
    let (base, rest) = match specifier.strip_prefix("res://") {
        Some(rest) => (scripts.get(from)?.project.clone(), rest),
        None => (
            from.rsplit_once('/')
                .map_or(String::new(), |(directory, _)| directory.to_owned()),
            specifier,
        ),
    };
    let mut parts: Vec<&str> = base.split('/').filter(|part| !part.is_empty()).collect();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    let path = parts.join("/");
    scripts.contains_key(&path).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::treesitter::lang::godot::Script;

    fn scripts() -> Scripts {
        let script = |class: &str| Script {
            class: class.to_owned(),
            named: false,
            project: "game".to_owned(),
        };
        Scripts::from([
            ("game/queue/ring.gd".to_owned(), script("Ring")),
            ("game/queue/run_queue.gd".to_owned(), script("RunQueue")),
            ("game/main.gd".to_owned(), script("Main")),
        ])
    }

    #[test]
    fn res_paths_start_at_the_project_and_others_at_the_script() {
        let scripts = scripts();
        let from = "game/queue/run_queue.gd";
        assert_eq!(
            script_path(&scripts, from, "res://queue/ring.gd").as_deref(),
            Some("game/queue/ring.gd")
        );
        assert_eq!(
            script_path(&scripts, from, "ring.gd").as_deref(),
            Some("game/queue/ring.gd")
        );
        assert_eq!(
            script_path(&scripts, from, "./../main.gd").as_deref(),
            Some("game/main.gd")
        );
        assert_eq!(script_path(&scripts, from, "res://enemy.tscn"), None);
        assert_eq!(script_path(&scripts, from, "../../../x.gd"), None);
    }
}
