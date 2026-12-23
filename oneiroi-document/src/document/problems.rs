//! Why a graph does not run, in the words its nodes are shown in.

use oneiroi_core::program::BuildError;
use oneiroi_graph::{Graph, LibraryError, LowerError, LowerErrorKind, NodeId, NodeKind};
use oneiroi_nodes::meta::{Kind, label_of};

use crate::{Host, Side};

use super::Document;

impl<H: Host> Document<H> {
    pub fn error(&self) -> Option<&LowerError> {
        self.error.as_ref()
    }

    /// What is wrong with `graph` in the words its nodes are shown in: which
    /// socket of which node, what it takes and what it got.
    fn explain(&self, graph: &Graph, error: &LowerError) -> String {
        let kind = |name: &str| Kind::text_of(&self.kinds_named(name));
        let exact = |name: &str| {
            let meta = self.meta.ty(name);
            meta.map_or(name.to_string(), |meta| meta.label.to_lowercase())
        };
        let port = match (&error.port, &error.kind) {
            (Some(port), _) => Some(port),
            (
                None,
                LowerErrorKind::Build(
                    BuildError::Type { port, .. }
                    | BuildError::Trait { port, .. }
                    | BuildError::Cardinality { port, .. },
                ),
            ) => Some(port),
            _ => None,
        };
        let title = |id: NodeId| {
            let node = graph.node(id)?;
            Some(match (&node.meta.name, &node.kind) {
                (Some(name), _) => name.clone(),
                (None, NodeKind::Node(id)) => self.label(id),
                (None, NodeKind::Graph(name)) => name.clone(),
                (None, NodeKind::Input) => "Input".into(),
                (None, NodeKind::Output) => "Output".into(),
                (None, NodeKind::Join) => "Join".into(),
            })
        };
        let label = port.map(|port| match error.node {
            Some(id) => self.port_text(graph, id, Side::Input, port, 0).0,
            None => label_of(port),
        });
        let at = match (label, error.node.and_then(title)) {
            (Some(label), Some(title)) => format!("{label} of {title}"),
            (Some(one), None) | (None, Some(one)) => one,
            (None, None) => String::new(),
        };
        let mismatch = |expected: &str, found: &str| {
            let (takes, got) = (kind(expected), kind(found));
            let note = |name| self.meta.ty(name).map_or("", |meta| meta.note);
            match takes.label == got.label {
                false => format!("takes {}, and this is {}", takes.noun, got.noun),
                // Of the same kind, so only what sets them apart helps.
                true if note(expected) != note(found) && !note(found).is_empty() => {
                    format!("does not take {} {}", got.plural, note(found))
                }
                true => format!(
                    "takes a {}, and this is a {}",
                    exact(expected),
                    exact(found)
                ),
            }
        };
        let says = match &error.kind {
            LowerErrorKind::NeedsLink => "needs something linked to it".into(),
            LowerErrorKind::NotOne | LowerErrorKind::Build(BuildError::Cardinality { .. }) => {
                "takes only one, and this is a list".into()
            }
            LowerErrorKind::Value { expected } => match self.meta.ty(expected) {
                Some(_) => format!("can not read this as {}", kind(expected).plural),
                None => "needs a known type".into(),
            },
            LowerErrorKind::Build(
                BuildError::Type {
                    expected, found, ..
                }
                | BuildError::Trait {
                    expected, found, ..
                },
            ) => mismatch(expected, found),
            LowerErrorKind::Build(BuildError::Unresolved { .. }) => {
                "can not take these together".into()
            }
            LowerErrorKind::Build(BuildError::JoinNothing) => "has nothing to join".into(),
            LowerErrorKind::Build(BuildError::JoinTypes {
                expected, found, ..
            }) => format!(
                "can not join {} and {}",
                kind(expected).plural,
                kind(found).plural
            ),
            LowerErrorKind::UnknownOutput { node, output } => {
                let from = title(*node).unwrap_or_else(|| "its node".into());
                format!("is linked to `{output}`, which {from} does not have")
            }
            _ => {
                let said = LowerError {
                    node: None,
                    port: None,
                    kind: error.kind.clone(),
                }
                .to_string();
                return match at.is_empty() {
                    true => said,
                    false => format!("{at}: {said}"),
                };
            }
        };
        match at.is_empty() {
            true => says,
            false => format!("{at} {says}"),
        }
    }

    /// Why the open graph does not run, if it does not.
    pub fn problem(&self) -> Option<String> {
        let error = self.error.as_ref()?;
        // A graph which is used here and broken itself says more
        // than that it could not be found.
        if let LowerErrorKind::UnknownGraph(name) = &error.kind
            && let Some(inner) = self
                .library_errors
                .iter()
                .find(|inner| matches!(inner, LibraryError::Lower { graph, .. } if graph == name))
        {
            return Some(match inner {
                LibraryError::Lower { graph, error } => match self.library.get(graph) {
                    Some(inner) => format!("in `{graph}`, {}", self.explain(inner, error)),
                    None => inner.to_string(),
                },
                LibraryError::Unknown(_) | LibraryError::Cycle(_) => inner.to_string(),
            });
        }
        Some(self.explain(self.graph(), error))
    }
}
