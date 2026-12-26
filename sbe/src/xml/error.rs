//! Parse errors and internal fault staging.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use roxmltree::Node;

use crate::ir::Token;

use super::document::{SchemaDoc, opening_tag, place};

/// Why an `xi:include` failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum IncludeCause {
    /// The include graph contains a cycle.
    #[error("cyclic include: {}", cycle_display(chain))]
    Cycle {
        /// Canonical paths in visit order, ending at the repeated file.
        chain: Vec<PathBuf>,
    },
    /// A candidate path existed but could not be read.
    #[error("cannot read {}: {source}", path.display())]
    Io {
        /// Path that failed to read.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// No file at the path the include names.
    #[error("include file not found")]
    NotFound,
    /// Inline XML names an include by a relative path, which has no folder to
    /// start from.
    #[error(
        "inline XML has no folder to look in; \
         parse the file with `SchemaSource::file`, or use an absolute href"
    )]
    NoFolder,
}

/// ` (file:line:column)` when the place is known: a log line has no snippet.
fn at(source: &miette::NamedSource<String>, span: Option<&miette::SourceSpan>) -> String {
    span.map_or_else(String::new, |s| format!(" ({})", place(source, s.offset())))
}

/// The path of a missing include; the other causes name theirs.
fn looked_for(attempted: &[PathBuf], cause: &IncludeCause) -> String {
    match (attempted, cause) {
        ([path], IncludeCause::NotFound) => format!(", looked for {}", path.display()),
        _ => String::new(),
    }
}

fn cycle_display(chain: &[PathBuf]) -> String {
    chain
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(" -> ")
}

/// Errors raised while parsing an SBE schema. Carries a [`miette`] source span
/// so the offending XML element is highlighted in the rendered diagnostic.
#[derive(Debug, thiserror::Error, miette::Diagnostic)]
#[non_exhaustive]
pub enum ParseError {
    /// The XML document itself was malformed.
    #[error("malformed XML: {message}{}", at(source_code, span.as_ref()))]
    #[diagnostic(code(ergo_sbe::schema_parse::malformed_xml))]
    MalformedXml {
        /// What went wrong.
        message: String,
        /// The source document, for span rendering.
        #[source_code]
        source_code: miette::NamedSource<String>,
        /// The offending location, when available.
        #[label("here")]
        span: Option<miette::SourceSpan>,
    },
    /// A required attribute or element was missing.
    #[error("missing {what}{}", at(source_code, span.as_ref()))]
    #[diagnostic(code(ergo_sbe::schema_parse::missing))]
    Missing {
        /// What was missing (element/attribute context).
        what: String,
        /// The source document, for span rendering.
        #[source_code]
        source_code: miette::NamedSource<String>,
        /// The offending location, when a node was available.
        #[label("missing here")]
        span: Option<miette::SourceSpan>,
    },
    /// An attribute value was invalid.
    #[error("invalid {what}: {value}{}", at(source_code, span.as_ref()))]
    #[diagnostic(code(ergo_sbe::schema_parse::invalid))]
    Invalid {
        /// What was invalid.
        what: String,
        /// The offending value.
        value: String,
        /// The source document, for span rendering.
        #[source_code]
        source_code: miette::NamedSource<String>,
        /// The offending location.
        #[label("invalid here")]
        span: Option<miette::SourceSpan>,
    },
    /// A schema resolution or validation error occurred.
    #[error("resolution error: {error}{}", at(source_code, span.as_ref()))]
    #[diagnostic(code(ergo_sbe::schema_parse::resolve))]
    Resolve {
        /// The source document, for span rendering.
        #[source_code]
        source_code: miette::NamedSource<String>,
        /// The primary offending location.
        #[label("here")]
        span: Option<miette::SourceSpan>,
        /// Secondary label (e.g. for duplicate definitions).
        #[label("related")]
        second_label: Option<miette::SourceSpan>,
        /// The underlying resolution error.
        #[source]
        error: Box<crate::resolve::ResolveError>,
    },
    /// Root schema file could not be read.
    #[error("cannot read {}: {source}", path.display())]
    #[diagnostic(code(ergo_sbe::schema_parse::io))]
    Io {
        /// Path that failed to read.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// An include (`xi:include`) resolution error occurred.
    #[error(
        "include error for '{href}': {cause}{}{}",
        looked_for(attempted, cause),
        at(source_code, span.as_ref())
    )]
    #[diagnostic(code(ergo_sbe::schema_parse::include))]
    Include {
        /// The `href` attribute from the include element.
        href: String,
        /// The path that was looked for: `href` next to the file that names
        /// it. Empty for [`IncludeCause::NoFolder`].
        attempted: Vec<PathBuf>,
        /// Machine-readable failure kind.
        #[source]
        cause: IncludeCause,
        /// The source document, for span rendering.
        #[source_code]
        source_code: miette::NamedSource<String>,
        /// The offending include element, when available.
        #[label("include error here")]
        span: Option<miette::SourceSpan>,
    },
}

impl ParseError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }

    /// Lift an internal [`Fault`] into a span-bearing [`ParseError`], attaching
    /// the text of its document, else of `root`, for the highlight.
    pub(crate) fn from_fault(root: &SchemaDoc, fault: Fault) -> Self {
        let source_code = fault.document.as_ref().unwrap_or(&root.source);
        let source_code = miette::NamedSource::clone(source_code);
        let span = fault.span.map(miette::SourceSpan::from);
        match fault.kind {
            FaultKind::MalformedXml { message } => Self::MalformedXml {
                message,
                source_code,
                span,
            },
            FaultKind::Missing { what } => Self::Missing {
                what,
                source_code,
                span,
            },
            FaultKind::Invalid { what, value } => Self::Invalid {
                what,
                value,
                source_code,
                span,
            },
            FaultKind::Include {
                href,
                attempted,
                cause,
            } => Self::Include {
                href,
                attempted,
                cause,
                source_code,
                span,
            },
        }
    }
}

impl From<crate::resolve::ResolveError> for ParseError {
    fn from(mut e: crate::resolve::ResolveError) -> Self {
        let source_code = e
            .take_source_code()
            .unwrap_or_else(|| miette::NamedSource::new("schema.xml", String::new()));
        let (span, second_label) = e.take_spans();
        Self::Resolve {
            source_code,
            span,
            second_label,
            error: Box::new(e),
        }
    }
}

/// Internal error without the source text, converted to [`ParseError`] at the
/// boundary where that text is known, so the recursive helpers never clone
/// the source.
#[derive(Debug)]
pub(crate) struct Fault {
    pub(crate) kind: FaultKind,
    pub(crate) span: Option<Range<usize>>,
    /// The document `span` points into, set where the walk leaves it
    /// ([`Fault::in_document`]); `None` for the root document.
    pub(crate) document: Option<Arc<miette::NamedSource<String>>>,
}

#[derive(Debug)]
pub(crate) enum FaultKind {
    MalformedXml {
        message: String,
    },
    Missing {
        what: String,
    },
    Invalid {
        what: String,
        value: String,
    },
    Include {
        href: String,
        attempted: Vec<PathBuf>,
        cause: IncludeCause,
    },
}

impl Fault {
    const fn new(kind: FaultKind, span: Option<Range<usize>>) -> Self {
        Self {
            kind,
            span,
            document: None,
        }
    }

    /// What to mark for a fault in `node`: not the elements inside it, because a
    /// report prints every line it marks.
    fn mark(node: Node<'_, '_>) -> Range<usize> {
        if node.first_element_child().is_some() {
            opening_tag(node)
        } else {
            node.range()
        }
    }

    pub(crate) fn missing(node: Node<'_, '_>, what: impl Into<String>) -> Self {
        let kind = FaultKind::Missing { what: what.into() };
        Self::new(kind, Some(Self::mark(node)))
    }

    pub(crate) fn missing_no_node(what: impl Into<String>) -> Self {
        Self::new(FaultKind::Missing { what: what.into() }, None)
    }

    pub(crate) fn invalid(
        node: Node<'_, '_>,
        what: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        Self {
            span: Some(Self::mark(node)),
            ..Self::invalid_no_node(what, value)
        }
    }

    pub(crate) fn invalid_no_node(what: impl Into<String>, value: impl Into<String>) -> Self {
        let kind = FaultKind::Invalid {
            what: what.into(),
            value: value.into(),
        };
        Self::new(kind, None)
    }

    pub(crate) fn include(
        href: impl Into<String>,
        attempted: Vec<PathBuf>,
        cause: IncludeCause,
    ) -> Self {
        let kind = FaultKind::Include {
            href: href.into(),
            attempted,
            cause,
        };
        Self::new(kind, None)
    }

    /// `text` is not XML; the parser gives a line and a column in characters.
    pub(crate) fn malformed(text: &str, error: &roxmltree::Error) -> Self {
        let pos = error.pos();
        let line_start: usize = text
            .split_inclusive('\n')
            .take(pos.row.saturating_sub(1) as usize)
            .map(str::len)
            .sum();
        let line = &text[line_start..];
        let column = line
            .char_indices()
            .nth(pos.col.saturating_sub(1) as usize)
            .map_or(line.len(), |(i, _)| i);
        let at = line_start + column;
        let message = error.to_string();
        Self::new(FaultKind::MalformedXml { message }, Some(at..at))
    }

    /// Say which document the fault is in, unless an inner one already did.
    pub(crate) fn in_document(mut self, doc: &SchemaDoc) -> Self {
        self.document.get_or_insert_with(|| Arc::clone(&doc.source));
        self
    }

    /// Point at a type that was read before, in whichever document.
    pub(crate) fn at(mut self, token: &Token) -> Self {
        if let Some(place) = &token.span {
            self.span = Some(place.range.clone());
            self.document = Some(Arc::clone(&place.document));
        }
        self
    }
}
