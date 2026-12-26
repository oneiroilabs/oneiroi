//! What pins say of themselves, as every editor shows it.

use std::collections::HashSet;

use oneiroi_core::node::Items;
use oneiroi_graph::Member;
use oneiroi_nodes::meta::Kind;

use crate::{Host, PinInfo, PinType};

use super::Document;

/// How many a pin carries, in words.
fn count(items: Items) -> &'static str {
    match items {
        Items::One => "one",
        Items::Many => "a list",
        Items::Nested => "a list of lists",
    }
}

impl<H: Host> Document<H> {
    /// How many items a pin carries: a whole shape is one, however many
    /// elements it is made of, see [`Cardinality::items`]. Points spread over a
    /// surface are many, though all that is kept is how to make them.
    pub fn items(&self, port: &PinInfo) -> Items {
        let member = |member: &Member| match self.type_meta(&member.ty) {
            Some(meta) if meta.many => Items::Many,
            _ => member.items(),
        };
        match (&port.members[..], port.ty) {
            ([one], _) => member(one),
            // Parts of their own are a list of shapes.
            ([_, ..], _) => Items::Many,
            ([], PinType::Exact(ty)) => port.cardinality.items(&ty),
            ([], PinType::Trait(_)) => {
                let kinds = self.kinds(port);
                let shapes = kinds
                    .iter()
                    .any(|kind| matches!(kind, Kind::Curve | Kind::Surface));
                port.cardinality.items_of(shapes)
            }
            ([], PinType::Unknown) => port.cardinality.items_of(false),
        }
    }

    /// [`Document::port_tip`] of an input, and what happens while nothing is linked to it.
    pub fn input_tip(&self, port: &PinInfo) -> String {
        let mut tip = self.port_tip(port);
        if port.required {
            tip += "\n\n*Required:* something has to be linked.";
        } else if let Some(input) = port.unlinked() {
            tip += &format!("\n\n*Optional:* without a link it is the {input}.");
        } else if port.optional() {
            tip += "\n\n*Optional:* without a link the node does without it.";
        }
        tip
    }

    /// What the exact types are which an output carries, for whoever wants to know
    /// how a shape is made: `Sphere`, or `Tube, Disk`.
    pub fn exact(&self, port: &PinInfo) -> String {
        let mut labels: Vec<&str> = Vec::new();
        for member in &port.members {
            let label = self
                .type_meta(&member.ty)
                .map_or(member.ty.name, |meta| meta.label);
            if !labels.contains(&label) {
                labels.push(label);
            }
        }
        labels.join(", ")
    }

    /// What a pin carries in a few words, like `Curve, one`, `Number, one, per
    /// pixel` or `Surface, 7 members, 3 materials`.
    fn carries(&self, port: &PinInfo) -> String {
        let mut words = vec![self.kind_text(port).label.to_string()];
        match port.members.len() {
            0 | 1 => words.push(count(self.items(port)).into()),
            members => words.push(format!("{members} members")),
        }
        let note = |ty| self.type_meta(ty).map(|meta| meta.note);
        let note = match (&port.members[..], port.ty) {
            ([one], _) => note(&one.ty),
            ([], PinType::Exact(ty)) => note(&ty),
            _ => None,
        };
        words.extend(note.filter(|note| !note.is_empty()).map(str::to_string));
        let materials: HashSet<_> = port
            .members
            .iter()
            .flat_map(|member| &member.materials)
            .collect();
        match materials.len() {
            0 | 1 => {}
            materials => words.push(format!("{materials} materials")),
        }
        words.join(", ")
    }

    /// What the tooltip of a pin says, as markdown: what it is called, what it
    /// carries, how the node uses it, and what what it carries is.
    pub fn port_tip(&self, port: &PinInfo) -> String {
        let kind = self.kind_text(port);
        let mut tip = format!("**{}** · {}", port.label, self.carries(port));
        if !port.doc.trim().is_empty() {
            tip += "\n\n";
            tip += port.doc.trim();
        }
        if !port.choices.is_empty() {
            let choices: Vec<_> = port
                .choices
                .iter()
                .map(|choice| format!("`{choice}`"))
                .collect();
            tip += &format!("\n\nOne of {}.", choices.join(", "));
        }
        if !kind.doc.is_empty() {
            tip += &format!("\n\n*{}:* {}", kind.label, kind.doc);
        }
        tip
    }
}
