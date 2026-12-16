//! Godot frontend: GDScript projects, `preload`ed and `class_name`d scripts,
//! and lowering by Tree-sitter into the IR.
//!
//! A script is a class: its file is a module, and the class it declares is
//! a type in that module, named by its `class_name` or, without one, by its
//! file's name in PascalCase. What the script declares at its top level is
//! that type's: `var`s are its fields, `func`s its methods, `signal`s
//! methods with no body, `const`s and `enum`s its constants and types, and
//! `class`es the types written inside it. A class with a `class_name` is
//! known across its project without an import, as Godot makes it; a
//! `preload` or `load` of a script into a constant imports its class.

mod discovery;
mod imports;
mod lower;

use std::collections::HashMap;
use std::path::Path;
use std::sync::RwLock;

use crate::Error;
use crate::configuration::Configuration;
use crate::tree::NodeId;
use crate::treesitter::lang::{
    DiscoveredFile, Language, LanguageFrontend, ResolvedImport, WorkspaceLayout,
};
use crate::treesitter::lowered::{Import, Lowered};

/// What discovery reads of a script, before it is lowered.
#[derive(Debug, Clone)]
struct Script {
    /// The class the script is.
    class: String,
    /// It declares a `class_name`, which names its class across the project.
    named: bool,
    /// The workspace-relative directory of its project, what `res://` names.
    project: String,
}

/// Every script, by its workspace-relative path.
type Scripts = HashMap<String, Script>;

/// Godot projects: `project.godot`, its scripts, and its tests.
#[derive(Default)]
pub struct GodotFrontend {
    scripts: RwLock<Scripts>,
}

impl GodotFrontend {
    pub fn new() -> GodotFrontend {
        GodotFrontend::default()
    }
}

impl LanguageFrontend for GodotFrontend {
    fn language(&self) -> Language {
        Language::GDScript
    }

    fn detect(&self, root: &Path) -> bool {
        discovery::detect(root)
    }

    fn discover(
        &self,
        root: &Path,
        _configuration: &Configuration,
        layout: &mut WorkspaceLayout,
    ) -> Result<(), Error> {
        let mut scripts = self
            .scripts
            .write()
            .expect("no thread panics holding scripts");
        discovery::discover(root, layout, &mut scripts)
    }

    fn lower_file(
        &self,
        file: &DiscoveredFile,
        source: &str,
        _configuration: &Configuration,
    ) -> Lowered {
        let scripts = self
            .scripts
            .read()
            .expect("no thread panics holding scripts");
        lower::lower(file, source, &scripts)
    }

    fn bind_import(
        &self,
        layout: &WorkspaceLayout,
        from_file: &DiscoveredFile,
        _from_module: NodeId,
        import: &Import,
    ) -> Option<ResolvedImport> {
        let scripts = self
            .scripts
            .read()
            .expect("no thread panics holding scripts");
        imports::bind_import(layout, &scripts, from_file, import)
    }
}

#[cfg(test)]
mod tests;
