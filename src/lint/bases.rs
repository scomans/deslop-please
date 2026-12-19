//! `wide-base`: a type whose subclasses work directly on more of its fields
//! than a reader holds in mind. Each such field is one a change to the type
//! has to keep working for every subclass that uses it: a fragile base. What
//! `field-leak` lets pass as a subclass's own use, through its receiver, of a
//! field of a type it extends, this counts. A type is reported when two or
//! more of its subclasses take part and they use more than
//! [`HELD_IN_MIND`] of its fields between them.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    Diagnostic, HELD_IN_MIND, Lint, Location, Picture, counted, full_name, in_scope,
    leaks::subclass_use, listed, separator, without_generics,
};
use crate::analysis::{ItemId, NodeId, Program};
use crate::graph::Graph;

/// Below this many subclasses, a type's fields are one subclass's design.
const FEWEST_SUBCLASSES: usize = 2;

/// What the subclasses of one type use of its fields.
#[derive(Default)]
struct Base {
    /// By field: the places each subclass uses it at.
    fields: BTreeMap<ItemId, BTreeMap<ItemId, BTreeSet<Location>>>,
    /// The modules its subclasses' code is written in.
    modules: BTreeSet<NodeId>,
}

pub fn check(program: &Program, graph: &Graph, scope: Option<NodeId>) -> Vec<Diagnostic> {
    let mut bases: BTreeMap<ItemId, Base> = BTreeMap::new();
    for usage in &graph.uses {
        let Some(subclass) = subclass_use(program, usage) else {
            continue;
        };
        let field = &program.items[usage.item.index()];
        if field.holds_nothing {
            continue;
        }
        let Some(base) = field.parent else { continue };
        let reference = &program.references[usage.reference];
        let at = Location {
            file: program.files[reference.file.index()].path.clone(),
            line: reference.line,
        };
        let entry = bases.entry(base).or_default();
        entry
            .fields
            .entry(usage.item)
            .or_default()
            .entry(subclass)
            .or_default()
            .insert(at);
        entry.modules.insert(reference.from);
    }
    let mut diagnostics = Vec::new();
    for (base, uses) in bases {
        let subclasses: BTreeSet<ItemId> = uses
            .fields
            .values()
            .flat_map(|by_subclass| by_subclass.keys().copied())
            .collect();
        if uses.fields.len() <= HELD_IN_MIND || subclasses.len() < FEWEST_SUBCLASSES {
            continue;
        }
        let Some(thing) = graph.thing_of[base.index()] else {
            continue;
        };
        let home = graph.things[thing.index()].home;
        let concerned = in_scope(&program.tree, scope, home)
            || uses
                .modules
                .iter()
                .any(|&module| in_scope(&program.tree, scope, module));
        if concerned {
            diagnostics.push(diagnostic(program, graph, base, &uses, &subclasses));
        }
    }
    diagnostics
}

fn diagnostic(
    program: &Program,
    graph: &Graph,
    base: ItemId,
    uses: &Base,
    subclasses: &BTreeSet<ItemId>,
) -> Diagnostic {
    let tree = &program.tree;
    let item = &program.items[base.index()];
    let type_name = without_generics(&item.name);
    let bare = |field: ItemId| {
        let name = &program.items[field.index()].name;
        name.rsplit("::").next().unwrap_or(name).to_owned()
    };
    // Each field with its places and how many subclasses use it, most first.
    let mut fields: Vec<(usize, usize, String, &BTreeSet<Location>)> = uses
        .fields
        .iter()
        .map(|(&field, by_subclass)| {
            let places: usize = by_subclass.values().map(BTreeSet::len).sum();
            let first = by_subclass
                .values()
                .min_by_key(|places| places.first())
                .expect("a field used has a subclass that uses it");
            (places, by_subclass.len(), bare(field), first)
        })
        .collect();
    fields.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
    let total: usize = fields.iter().map(|(places, ..)| places).sum();
    let mut notes: Vec<String> = fields
        .iter()
        .take(HELD_IN_MIND)
        .map(|(places, by, name, _)| {
            format!(
                "`{name}`: {} in {}",
                counted(*places, "place"),
                plural(*by, "subclass", "subclasses")
            )
        })
        .collect();
    if fields.len() > HELD_IN_MIND {
        notes.push(format!(
            "and {}",
            counted(fields.len() - HELD_IN_MIND, "more field")
        ));
    }
    // Each subclass with how many places it uses the base's fields at.
    let mut users: Vec<(usize, String)> = subclasses
        .iter()
        .map(|&subclass| {
            let places = uses
                .fields
                .values()
                .filter_map(|by_subclass| by_subclass.get(&subclass))
                .map(BTreeSet::len)
                .sum();
            let name = graph.thing_of[subclass.index()].map_or_else(
                || without_generics(&program.items[subclass.index()].name),
                |thing| full_name(program, graph, thing),
            );
            (places, name)
        })
        .collect();
    users.sort_by(|(a, name_a), (b, name_b)| b.cmp(a).then_with(|| name_a.cmp(name_b)));
    if users.len() > HELD_IN_MIND {
        let more = users.split_off(HELD_IN_MIND);
        let count = more.iter().map(|(places, _)| places).sum();
        users.push((
            count,
            format!(
                "in {}",
                plural(more.len(), "more subclass", "more subclasses")
            ),
        ));
    }
    let names: Vec<String> = fields.iter().map(|(.., name, _)| name.clone()).collect();
    let (home, separator) = match graph.thing_of[base.index()] {
        Some(thing) => {
            let home = graph.things[thing.index()].home;
            (tree.display(home), separator(tree, home))
        }
        None => (tree.display(item.owner), separator(tree, item.owner)),
    };
    Diagnostic {
        lint: Lint::WideBase,
        key: format!("{home}{separator}{type_name}"),
        message: format!(
            "`{type_name}` is a wide base: {} use {} of its fields directly ({})",
            plural(subclasses.len(), "subclass", "subclasses"),
            fields.len(),
            counted(total, "place")
        ),
        location: fields
            .iter()
            .filter_map(|(.., places)| places.first())
            .min()
            .cloned(),
        notes,
        picture: Picture::Spread {
            owner: format!("{home}{separator}{type_name}"),
            field: counted(fields.len(), "field"),
            modules: users,
            others: vec![format!("used: {}", listed(&names))],
        },
    }
}

/// `1 subclass`, `2 subclasses`: [`counted`] for a noun that takes `-es`.
fn plural(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::ItemKind;
    use crate::analysis::tests::Sample;

    /// `Base` in `base` with `fields` fields and a method of its own that
    /// works on each, and `subclasses` types in `kids`, each extending it.
    fn family(fields: usize, subclasses: usize) -> (Sample, Vec<ItemId>, Vec<ItemId>) {
        let mut sample = Sample::new();
        let (home, kids) = (sample.module("base"), sample.module("kids"));
        let base = sample.item(home, "Base", ItemKind::Type);
        let fields: Vec<ItemId> = (0..fields)
            .map(|at| sample.member(base, home, &format!("Base::f{at}"), ItemKind::Field))
            .collect();
        let work = sample.member(base, home, "Base::work", ItemKind::Function);
        sample.program.items[work.index()].takes_self = true;
        for &field in &fields {
            sample.refer(work, field);
        }
        let methods = (0..subclasses)
            .map(|at| {
                let kid = sample.item(kids, &format!("Kid{at}"), ItemKind::Type);
                sample.program.items[kid.index()].supertypes = vec![base];
                let method = sample.member(kid, kids, &format!("Kid{at}::run"), ItemKind::Function);
                sample.program.items[method.index()].takes_self = true;
                method
            })
            .collect();
        (sample, fields, methods)
    }

    fn on_self(sample: &mut Sample, holder: ItemId, item: ItemId) {
        sample.refer(holder, item);
        sample.program.references.last_mut().expect("added").on_self = true;
    }

    fn report(sample: &Sample, lint: Lint) -> Vec<Diagnostic> {
        let graph = Graph::new(&sample.program);
        let mut all = check(&sample.program, &graph, None);
        all.extend(super::super::leaks::check(&sample.program, &graph, None));
        all.into_iter().filter(|d| d.lint == lint).collect()
    }

    #[test]
    fn subclasses_that_work_on_more_fields_than_fit_in_mind_make_a_wide_base() {
        let (mut sample, fields, kids) = family(9, 2);
        for (at, &field) in fields.iter().enumerate() {
            on_self(&mut sample, kids[at % 2], field);
        }
        let reports = report(&sample, Lint::WideBase);
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert_eq!(reports[0].key, "p::base::Base");
        assert_eq!(
            reports[0].message,
            "`Base` is a wide base: 2 subclasses use 9 of its fields directly (9 places)"
        );
        // A subclass's own use is no leak.
        assert!(report(&sample, Lint::FieldLeak).is_empty());
    }

    #[test]
    fn few_fields_or_one_subclass_make_no_wide_base() {
        let (mut sample, fields, kids) = family(7, 2);
        for &field in &fields {
            on_self(&mut sample, kids[0], field);
            on_self(&mut sample, kids[1], field);
        }
        assert!(report(&sample, Lint::WideBase).is_empty());
        let (mut sample, fields, kids) = family(9, 1);
        for &field in &fields {
            on_self(&mut sample, kids[0], field);
        }
        assert!(report(&sample, Lint::WideBase).is_empty());
    }

    #[test]
    fn a_subclass_that_reaches_into_another_instance_leaks() {
        let (mut sample, fields, kids) = family(3, 1);
        // `self.f0`: its own; `other.f1`: another `Base`'s.
        on_self(&mut sample, kids[0], fields[0]);
        sample.refer(kids[0], fields[1]);
        let leaks: Vec<String> = report(&sample, Lint::FieldLeak)
            .into_iter()
            .map(|d| d.key)
            .collect();
        assert_eq!(leaks, ["p::base::Base::f1"]);
    }

    #[test]
    fn a_type_that_does_not_extend_the_field_s_type_leaks_through_its_receiver_too() {
        let (mut sample, fields, kids) = family(3, 1);
        let kid = sample.program.items[kids[0].index()].parent.unwrap();
        sample.program.items[kid.index()].supertypes.clear();
        on_self(&mut sample, kids[0], fields[0]);
        let leaks: Vec<String> = report(&sample, Lint::FieldLeak)
            .into_iter()
            .map(|d| d.key)
            .collect();
        assert_eq!(leaks, ["p::base::Base::f0"]);
    }

    #[test]
    fn a_subclass_of_a_subclass_extends_the_base_too() {
        let (mut sample, fields, kids) = family(3, 1);
        let kids_module = sample.program.items[kids[0].index()].owner;
        let kid = sample.program.items[kids[0].index()].parent.unwrap();
        let grandkid = sample.item(kids_module, "Grandkid", ItemKind::Type);
        sample.program.items[grandkid.index()].supertypes = vec![kid];
        let method = sample.member(grandkid, kids_module, "Grandkid::run", ItemKind::Function);
        on_self(&mut sample, method, fields[0]);
        assert!(report(&sample, Lint::FieldLeak).is_empty());
    }
}
