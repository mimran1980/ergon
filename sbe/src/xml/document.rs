//! The schema document being read: its name and text, and the warnings
//! already printed. Each included file gets its own, so every error, warning
//! and token span names the file it is about.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use miette::NamedSource;
use roxmltree::Node;

use crate::ir::TokenSpan;

/// One document of a parse. The documents of one parse share their list of
/// printed warnings, so concurrent parses never suppress each other's.
#[derive(Clone)]
pub(crate) struct SchemaDoc {
    pub(crate) source: Arc<NamedSource<String>>,
    printed: Rc<RefCell<HashSet<String>>>,
}

impl SchemaDoc {
    /// The root document: `name` is its file path, or `<xml>` for inline input.
    pub(crate) fn root(name: &str, text: impl Into<String>) -> Self {
        Self {
            source: Arc::new(NamedSource::new(name, text.into())),
            printed: Rc::default(),
        }
    }

    /// A document this one includes.
    pub(crate) fn included(&self, name: &str, text: String) -> Self {
        Self {
            source: Arc::new(NamedSource::new(name, text)),
            printed: Rc::clone(&self.printed),
        }
    }

    pub(crate) fn text(&self) -> &str {
        self.source.inner()
    }

    /// The opening tag of `node`, an element of this document.
    pub(crate) fn span(&self, node: Node<'_, '_>) -> TokenSpan {
        TokenSpan {
            document: Arc::clone(&self.source),
            range: opening_tag(node),
        }
    }

    /// Print `message` about `node`, an element of this document, with its
    /// file, line and column. The same warning is printed once per parse.
    pub(crate) fn warn(&self, message: &str, node: Node<'_, '_>) {
        let start = node.range().start;
        let text = self.text();
        let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
        let line_end = text[start..].find('\n').map_or(text.len(), |i| start + i);
        let warning = format!(
            "{}: {message}\n  |\n  | {}\n  |",
            place(&self.source, start),
            text[line_start..line_end].trim(),
        );
        if self.printed.borrow_mut().insert(warning.clone()) {
            eprintln!("{warning}");
        }
    }
}

/// The bytes of `node` up to its content.
pub(crate) fn opening_tag(node: Node<'_, '_>) -> Range<usize> {
    let range = node.range();
    let end = node.first_child().map_or(range.end, |c| c.range().start);
    range.start..end
}

/// `file:line:column` of the byte `offset` in `source`; a column is a character.
pub(crate) fn place(source: &NamedSource<String>, offset: usize) -> String {
    let before = source.inner().get(..offset).unwrap_or_default();
    let line = before.matches('\n').count() + 1;
    let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
    format!("{}:{line}:{column}", source.name())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document keeps its own name when another is read.
    #[test]
    fn a_document_remembers_the_file_it_was_built_with() {
        let root = SchemaDoc::root("orderbook-schema.xml", "<a>\n  <b/></a>");
        let included = root.included("market-data.xml", String::new());
        assert_eq!(place(&included.source, 0), "market-data.xml:1:1");
        assert_eq!(place(&root.source, 6), "orderbook-schema.xml:2:3");
    }
}
