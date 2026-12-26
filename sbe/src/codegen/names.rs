//! The generated module's names, read from its emitted items.
//!
//! Rules (one place, so no emitter keeps its own list):
//!
//! - A name the release before 0.1.47 emitted, or a schema name, never moves.
//! - A name 0.1.47 added (a message holder) is allocated against
//!   [`type_names`] of the finished module, so every item another emitter or
//!   a hook declares is in the way, and steps aside by
//!   [`super::conversion_helpers::free_name`] when taken.
//! - A group's types carry the message's name when
//!   [`groups_carry_message_name`] says so.
//! - [`check`] refuses clashes among generated items (including generated
//!   re-exports): one name twice in one namespace (E0428) or one
//!   enum variant twice, a local item capturing a schema type a shared
//!   module supplies. Associated items are checked by
//!   [`super::extension_consts::check_duplicate_assoc_items`] (E0592).
//! - rustc resolves hook imports and prelude names. Items under `#[cfg(any())]` define nothing.

use std::collections::{HashMap, HashSet};

use syn::ext::IdentExt as _;

use super::GenerateError;
use super::runtime::to_pascal_case;
use crate::structured_ir::{MessageGroup, MessageStructure};

/// The type declarations and explicit bindings at this scope.
pub(crate) fn type_names<'a>(items: impl IntoIterator<Item = &'a syn::Item>) -> HashSet<String> {
    items.into_iter().flat_map(|i| defined(i).types).collect()
}

/// Whether every group's type names start with the message's name: beside a
/// second message, and in a lone message one of whose groups would otherwise
/// define the message's own `{Name}Decoder` and `{Name}Encoder`.
pub(crate) fn groups_carry_message_name(messages: &[MessageStructure]) -> bool {
    fn takes(groups: &[MessageGroup], scope: &str, message: &str) -> bool {
        groups.iter().any(|g| {
            let scoped = format!("{scope}{}", to_pascal_case(&g.name));
            message == scoped
                || message == format!("{scoped}Entry")
                || takes(&g.groups, &scoped, message)
        })
    }
    messages.len() > 1
        || messages
            .iter()
            .any(|m| takes(&m.groups, "", &to_pascal_case(&m.name)))
}

/// Names one generated item defines, per namespace.
#[derive(Default)]
struct Defined {
    types: Vec<String>,
    values: Vec<String>,
}

fn defined(item: &syn::Item) -> Defined {
    let mut d = Defined::default();
    if disabled(item) {
        return d;
    }
    match item {
        // The generator emits type re-exports in the prelude and can name
        // an external runtime module as `sbe_rt`.
        syn::Item::Use(u) => use_bindings(&u.tree, None, &mut d.types),
        syn::Item::Struct(s) => {
            d.types.push(s.ident.unraw().to_string());
            if !matches!(s.fields, syn::Fields::Named(_)) {
                d.values.push(s.ident.to_string());
            }
        }
        syn::Item::Enum(e) => d.types.push(e.ident.unraw().to_string()),
        syn::Item::Union(u) => d.types.push(u.ident.unraw().to_string()),
        syn::Item::Trait(t) => d.types.push(t.ident.unraw().to_string()),
        syn::Item::TraitAlias(t) => d.types.push(t.ident.unraw().to_string()),
        syn::Item::Type(t) => d.types.push(t.ident.unraw().to_string()),
        syn::Item::Mod(m) => d.types.push(m.ident.unraw().to_string()),
        syn::Item::Fn(f) => d.values.push(f.sig.ident.to_string()),
        // `const _` is anonymous: any number may coexist.
        syn::Item::Const(c) if c.ident != "_" => d.values.push(c.ident.to_string()),
        syn::Item::Static(s) => d.values.push(s.ident.to_string()),
        _ => {}
    }
    d
}

fn use_bindings(tree: &syn::UseTree, parent: Option<&syn::Ident>, out: &mut Vec<String>) {
    match tree {
        syn::UseTree::Path(p) => use_bindings(&p.tree, Some(&p.ident), out),
        syn::UseTree::Name(n) if n.ident == "self" => {
            out.extend(parent.map(|p| p.unraw().to_string()));
        }
        syn::UseTree::Name(n) => out.push(n.ident.unraw().to_string()),
        syn::UseTree::Rename(r) if r.rename != "_" => {
            out.push(r.rename.unraw().to_string());
        }
        syn::UseTree::Group(g) => g.items.iter().for_each(|t| use_bindings(t, parent, out)),
        _ => {}
    }
}

/// An item under `#[cfg(any())]`, which never holds.
fn disabled(item: &syn::Item) -> bool {
    never(item_attrs(item))
}

/// Whether `attrs` hold `#[cfg(any())]`, which never holds.
pub(super) fn never(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("cfg")
            && a.parse_args::<syn::Meta>().is_ok_and(|m| {
                matches!(&m, syn::Meta::List(l) if l.path.is_ident("any") && l.tokens.is_empty())
            })
    })
}

const TWICE: &str = "the generated module defines this name twice: two schema names map to it \
                     (a schema type spelling a name the generator derives from another, such as \
                     message `Book` and type `BookEncoder`, or valid values `buySide` and \
                     `BuySide`); rename one";

/// Check for duplicate names and local items hiding imported schema types.
/// Items with distinct `cfg`s are left to rustc.
///
/// # Errors
///
/// [`GenerateError::NameClash`] naming the first such name, in item order.
pub(crate) fn check(items: &[syn::Item], imported: &HashSet<String>) -> Result<(), GenerateError> {
    let clash = |name: String, reason: &str| GenerateError::NameClash {
        name,
        reason: reason.into(),
    };
    let overlaps = |prev: &[Vec<String>], cfgs: &[String]| {
        prev.iter()
            .any(|p| p.is_empty() || cfgs.is_empty() || p == cfgs)
    };
    let mut types: HashMap<String, Vec<Vec<String>>> = imported
        .iter()
        .map(|n| (n.clone(), vec![Vec::new()]))
        .collect();
    let mut values: HashMap<String, Vec<Vec<String>>> = HashMap::new();
    for item in items {
        let cfgs = item_cfgs(item);
        let d = defined(item);
        for (seen, names) in [(&mut types, d.types), (&mut values, d.values)] {
            for name in names {
                let prev = seen.entry(name.clone()).or_default();
                if overlaps(prev, &cfgs) {
                    return Err(if imported.contains(&name) {
                        let reason = "the schema type comes from the shared module, and this \
                                      module emits an item of its name that would capture the \
                                      generated code's references to it; rename one";
                        clash(name, reason)
                    } else {
                        clash(name, TWICE)
                    });
                }
                prev.push(cfgs.clone());
            }
        }
        match item {
            syn::Item::Mod(syn::ItemMod {
                content: Some((_, inner)),
                ..
            }) if !disabled(item) => check(inner, &HashSet::new())?,
            syn::Item::Enum(e) if !disabled(item) => {
                let mut seen = HashSet::new();
                let plain = e
                    .variants
                    .iter()
                    .filter(|v| v.attrs.iter().all(|a| !a.path().is_ident("cfg")));
                if let Some(v) = plain
                    .map(|v| v.ident.to_string())
                    .find(|v| !seen.insert(v.clone()))
                {
                    return Err(clash(format!("{}::{v}", e.ident), TWICE));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn item_cfgs(item: &syn::Item) -> Vec<String> {
    let mut cfgs: Vec<String> = item_attrs(item)
        .iter()
        .filter(|a| a.path().is_ident("cfg"))
        .map(|a| quote::ToTokens::to_token_stream(a).to_string())
        .collect();
    cfgs.sort_unstable();
    cfgs
}

fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Struct(i) => &i.attrs,
        syn::Item::Enum(i) => &i.attrs,
        syn::Item::Union(i) => &i.attrs,
        syn::Item::Trait(i) => &i.attrs,
        syn::Item::Type(i) => &i.attrs,
        syn::Item::Mod(i) => &i.attrs,
        syn::Item::Fn(i) => &i.attrs,
        syn::Item::Const(i) => &i.attrs,
        syn::Item::Static(i) => &i.attrs,
        syn::Item::Use(i) => &i.attrs,
        syn::Item::Impl(i) => &i.attrs,
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(src: &str) -> Vec<syn::Item> {
        syn::parse_str::<syn::File>(src).map_or_else(|_| Vec::new(), |f| f.items)
    }

    fn clash(src: &str) -> Option<String> {
        let imported = HashSet::from(["Shared".to_owned()]);
        match check(&items(src), &imported) {
            Err(GenerateError::NameClash { name, .. }) => Some(name),
            _ => None,
        }
    }

    #[test]
    fn duplicate_in_one_namespace_is_refused() {
        assert_eq!(clash("struct A; struct A;").as_deref(), Some("A"));
        assert_eq!(clash("struct A {} enum A {}").as_deref(), Some("A"));
        assert_eq!(clash("fn a() {} const a: u8 = 0;").as_deref(), Some("a"));
        assert_eq!(clash("mod m { struct B; struct B; }").as_deref(), Some("B"));
    }

    #[test]
    fn distinct_namespaces_scopes_and_cfgs_pass() {
        assert_eq!(clash("struct A {} fn A() {}"), None);
        assert_eq!(clash("const _: () = (); const _: () = ();"), None);
        assert_eq!(clash("struct A; mod m { struct A; }"), None);
        assert_eq!(
            clash("#[cfg(test)] struct A; #[cfg(not(test))] struct A;"),
            None
        );
    }

    #[test]
    fn generated_reexports_can_clash() {
        let nested = "struct A; mod p { pub use super::{A, A}; }";
        assert_eq!(clash(nested).as_deref(), Some("A"));
        assert_eq!(
            clash("struct X; mod p { pub use super::X; pub use q::X; }").as_deref(),
            Some("X")
        );
        assert_eq!(
            clash("#[cfg(test)] use a::X; #[cfg(not(test))] use b::X;"),
            None
        );
    }

    #[test]
    fn enum_variant_twice_is_refused() {
        assert_eq!(clash("enum E { A, B, A }").as_deref(), Some("E::A"));
        assert_eq!(
            clash("enum E { #[cfg(test)] A, #[cfg(not(test))] A }"),
            None
        );
    }

    #[test]
    fn disabled_items_define_nothing() {
        assert_eq!(clash("struct A; #[cfg(any())] struct A;"), None);
        assert!(type_names(&items("#[cfg(any())] struct A;")).is_empty());
        assert_eq!(
            clash("struct A; #[cfg(any(test))] struct A;").as_deref(),
            Some("A")
        );
    }

    #[test]
    fn a_local_item_over_an_imported_schema_type_is_refused() {
        assert_eq!(
            clash("struct Shared<'a>(&'a u8);").as_deref(),
            Some("Shared")
        );
        assert_eq!(clash("fn Shared() {}"), None);
    }

    #[test]
    fn type_names_lists_the_type_namespace() {
        let names = type_names(&items("struct A; fn b() {} trait C {} use x::{D, e as E};"));
        let mut sorted: Vec<_> = names.into_iter().collect();
        sorted.sort();
        assert_eq!(sorted, ["A", "C", "D", "E"]);
    }
}
