//! What is typed into inputs and parameters.

use oneiroi_core::{
    material::IMAGE,
    node::Cardinality,
    types::{Scalar, TypeInfo},
};
use oneiroi_graph::{Input, NodeId, Value};
use oneiroi_nodes::meta::Quantity;

use crate::{
    Fields, Host, PinType, Target, components, format_value, parse_value, parse_word,
    values::{limited, value_words, words_to_value},
};

use super::Document;

impl<H: Host> Document<H> {
    /// What an input holds as text, and whether that text can be edited: not for a
    /// linked input, nor for a type which has no text form.
    pub fn input_text(&self, node: NodeId, input: &str) -> Option<(String, bool)> {
        let view = self.view(node)?;
        let port = view.inputs.iter().find(|port| port.name == input)?;
        let stored = self.graph().node(node)?.inputs.get(input);
        match stored {
            Some(Input::Link { each: true, .. }) => return Some(("each element".into(), false)),
            Some(Input::Link { .. }) => {
                return Some(match self.graph().exposed_as(node, input) {
                    Some(name) => (format!("parameter `{name}`"), false),
                    None => ("linked".into(), false),
                });
            }
            Some(Input::Inline(inline)) => {
                let label = self
                    .meta
                    .node(&inline.node)
                    .map_or(inline.node.as_str(), |meta| meta.label);
                return Some((format!("{label}, drawn here"), false));
            }
            _ => {}
        }
        let Some(ty) = port.typed() else {
            return Some(("needs a link".into(), false));
        };
        // An image is named by the path of its file.
        if ty == IMAGE {
            return Some(match stored {
                Some(Input::Value(Value::Text(path))) => (path.clone(), true),
                _ => (String::new(), true),
            });
        }
        if components(&ty).is_none() {
            // Nothing can be typed in, so it is linked or it is nothing.
            let unset = match port.required || !port.default.is_empty() {
                true => "needs a link",
                false => port.unlinked().unwrap_or("none"),
            };
            return Some((unset.into(), false));
        }
        Some(match stored {
            Some(Input::Value(value)) => (format_value(value), true),
            _ => (
                format_value(&words_to_value(&port.default, ty.scalar)),
                true,
            ),
        })
    }

    /// What parameter `name` of the open graph starts at, as text.
    pub fn param_text(&self, name: &str) -> Option<String> {
        let param = self.graph().param(name)?;
        let view = self.param_view(param);
        let scalar = match view.ty {
            PinType::Exact(ty) => ty.scalar,
            _ => return param.default.as_ref().map(format_value),
        };
        Some(format_value(&words_to_value(&view.default, scalar)))
    }

    /// Sets what parameter `name` of the open graph starts at from text.
    /// Returns whether the text was a value of its type.
    pub fn set_param(&mut self, name: &str, text: &str) -> bool {
        let Some(param) = self.graph().param(name) else {
            return false;
        };
        let view = self.param_view(param);
        let PinType::Exact(ty) = view.ty else {
            return false;
        };
        match parse_value(text, ty.scalar) {
            Some(value) => self.store(
                &Target::Param(name.into()),
                ty,
                view.cardinality,
                &value_words(&value),
            ),
            None => false,
        }
    }

    /// The type, cardinality and words of what `target` holds, if numbers can be
    /// typed into it: nothing is linked to it and its type is known.
    pub(super) fn typed(&self, target: &Target) -> Option<(TypeInfo, Cardinality, Vec<u32>)> {
        match target {
            Target::Input(node, input) => {
                let view = self.view(*node)?;
                let port = view.inputs.iter().find(|port| port.name == *input)?;
                let ty = port.typed()?;
                // An image is a path, typed in as text, no number.
                if ty == IMAGE {
                    return None;
                }
                let words = match self.graph().node(*node)?.inputs.get(input) {
                    Some(Input::Link { .. } | Input::Inline(_)) => return None,
                    Some(Input::Value(value)) => value_words(value),
                    None => port.default.clone(),
                };
                Some((ty, port.cardinality, words))
            }
            Target::Param(name) => {
                let view = self.param_view(self.graph().param(name)?);
                let PinType::Exact(ty) = view.ty else {
                    return None;
                };
                Some((ty, view.cardinality, view.default))
            }
        }
    }

    /// The numbers `target` holds as they are, also of an input to pick from, if numbers
    /// can be typed into it.
    pub fn words(&self, target: &Target) -> Option<Vec<u32>> {
        self.typed(target).map(|(.., words)| words)
    }

    /// Makes `target` hold `words`, for an editor with fields of its own. Returns
    /// whether they are elements of its type, and as many as it takes.
    pub fn set_words(&mut self, target: &Target, words: &[u32]) -> bool {
        match self.typed(target) {
            Some((ty, cardinality, _)) => self.store(target, ty, cardinality, words),
            None => false,
        }
    }

    /// Makes `target` hold `words`. Returns whether they are elements of its
    /// type, and as many as it takes.
    fn store(
        &mut self,
        target: &Target,
        ty: TypeInfo,
        cardinality: Cardinality,
        words: &[u32],
    ) -> bool {
        let stored = self.put(target, ty, cardinality, words);
        if stored {
            self.refresh();
        }
        stored
    }

    /// [`Document::store`] without showing it yet, for an edit of several values.
    pub(super) fn put(
        &mut self,
        target: &Target,
        ty: TypeInfo,
        cardinality: Cardinality,
        words: &[u32],
    ) -> bool {
        if !words.len().is_multiple_of(ty.words as usize)
            || (cardinality == Cardinality::One && words.len() != ty.words as usize)
        {
            return false;
        }
        let value = words_to_value(words, ty.scalar);
        match target {
            Target::Input(node, input) => {
                let before = self.typed(target).map(|(.., words)| words.len());
                let graph = self.graph_for_value(*node, input);
                if graph.set(*node, input, value).is_err() {
                    return false;
                }
                // A list of numbers makes a list of what comes of it.
                if before != Some(words.len()) {
                    self.forget_views();
                }
            }
            Target::Param(name) => {
                let Some(param) = self.graph_unshown_mut().param_mut(name) else {
                    return false;
                };
                let alike = param.default.as_ref().is_some_and(|before| {
                    std::mem::discriminant(before) == std::mem::discriminant(&value)
                        && value_words(before).len() == words.len()
                });
                param.default = Some(value);
                match alike {
                    // Other numbers in the same places change what the pins
                    // of the input show, and nothing which comes of them.
                    true => self.remake_input_views(),
                    false => self.forget_views(),
                }
            }
        }
        true
    }

    /// What `target` holds, number by number, if it can be typed into.
    /// An input to pick from is picked from instead.
    pub fn fields(&self, target: &Target) -> Option<Fields> {
        let (ty, cardinality, words) = self.typed(target)?;
        if let Target::Input(node, input) = target
            && self.input_choice(*node, input).is_some()
        {
            return None;
        }
        let mut components = components(&ty)?;
        let quantity = self.quantity(target);
        if matches!(quantity, Quantity::Color | Quantity::Light) {
            for (component, label) in components.iter_mut().zip(["r", "g", "b"]) {
                component.label = label.into();
                component.axis = None;
            }
        }
        Some(Fields {
            components,
            words,
            cardinality,
            quantity,
        })
    }

    /// What the numbers of `target` are.
    fn quantity(&self, target: &Target) -> Quantity {
        match target {
            Target::Input(node, input) => self
                .view(*node)
                .and_then(|view| view.inputs.iter().find(|port| port.name == *input))
                .map_or(Quantity::Number, |port| port.quantity),
            Target::Param(name) => self.param_quantity(self.graph(), name, 0),
        }
    }

    /// Whether anything is set on an input, or linked to it.
    pub fn is_set(&self, node: NodeId, input: &str) -> bool {
        self.graph()
            .node(node)
            .is_some_and(|node| node.inputs.contains_key(input))
    }

    /// Sets one number of one element of `target` from text, or the closest one its
    /// [`Quantity`] allows. Returns whether the text is a number of its kind.
    pub fn set_component(
        &mut self,
        target: &Target,
        element: usize,
        component: usize,
        text: &str,
    ) -> bool {
        let Some((ty, cardinality, mut words)) = self.typed(target) else {
            return false;
        };
        let Some(components) = components(&ty) else {
            return false;
        };
        let (Some(c), Some(word)) = (
            components.get(component),
            words.get_mut(element * components.len() + component),
        ) else {
            return false;
        };
        let parsed = parse_word(text, c.scalar);
        match parsed.map(|word| limited(word, c.scalar, self.quantity(target))) {
            Some(parsed) if parsed == *word => true,
            Some(parsed) => {
                *word = parsed;
                self.store(target, ty, cardinality, &words)
            }
            None => false,
        }
    }

    /// Sets all numbers of one element of `target` at once, like a color, or the closest
    /// ones its [`Quantity`] allows. Returns whether it has as many.
    pub fn set_element(&mut self, target: &Target, element: usize, numbers: &[f32]) -> bool {
        let Some((ty, cardinality, mut words)) = self.typed(target) else {
            return false;
        };
        let quantity = self.quantity(target);
        let words_of = words.chunks_exact_mut(ty.words as usize).nth(element);
        let Some(of) = words_of.filter(|words| words.len() == numbers.len()) else {
            return false;
        };
        if ty.scalar != Scalar::F32 || numbers.iter().any(|number| !number.is_finite()) {
            return false;
        }
        for (word, number) in of.iter_mut().zip(numbers) {
            *word = limited(number.to_bits(), Scalar::F32, quantity);
        }
        self.store(target, ty, cardinality, &words)
    }

    /// Adds an element to the end of a list: a copy of the last one, or of
    /// the first of its default, or zeros.
    pub fn add_element(&mut self, target: &Target) -> bool {
        let Some((ty, cardinality, mut words)) = self.typed(target) else {
            return false;
        };
        let size = ty.words as usize;
        if cardinality == Cardinality::One {
            return false;
        }
        let default = match target {
            Target::Input(node, input) => self
                .view(*node)
                .and_then(|view| view.inputs.iter().find(|port| port.name == *input))
                .map(|port| port.default.clone())
                .unwrap_or_default(),
            Target::Param(_) => Vec::new(),
        };
        let element = match (words.len() >= size, default.len() >= size) {
            (true, _) => words[words.len() - size..].to_vec(),
            (false, true) => default[..size].to_vec(),
            (false, false) => vec![0; size],
        };
        words.extend(element);
        self.store(target, ty, cardinality, &words)
    }

    /// Takes element `element` out of a list.
    pub fn remove_element(&mut self, target: &Target, element: usize) -> bool {
        let Some((ty, cardinality, mut words)) = self.typed(target) else {
            return false;
        };
        let size = ty.words as usize;
        if cardinality == Cardinality::One || (element + 1) * size > words.len() {
            return false;
        }
        words.drain(element * size..(element + 1) * size);
        self.store(target, ty, cardinality, &words)
    }

    /// What an input to pick from can say, and which of it is picked, if
    /// it is one and nothing is linked to it.
    pub fn input_choice(&self, node: NodeId, input: &str) -> Option<(Vec<String>, usize)> {
        let view = self.view(node)?;
        let port = view.inputs.iter().find(|port| port.name == input)?;
        if port.choices.is_empty() {
            return None;
        }
        let picked = match self.graph().node(node)?.inputs.get(input) {
            Some(Input::Link { .. }) => return None,
            Some(Input::Value(Value::U32(value))) => value.first().copied(),
            _ => port.default.first().copied(),
        };
        let last = port.choices.len() - 1;
        Some((
            port.choices.clone(),
            (picked.unwrap_or(0) as usize).min(last),
        ))
    }

    /// Picks `choice` for an input to pick from. Returns whether it is one
    /// of its choices.
    pub fn choose(&mut self, node: NodeId, input: &str, choice: &str) -> bool {
        let Some((choices, _)) = self.input_choice(node, input) else {
            return false;
        };
        match choices.iter().position(|known| known == choice) {
            Some(index) => self.set_input(node, input, &index.to_string()),
            None => false,
        }
    }

    /// Sets an input from text. Returns whether the text was a value of
    /// the type of the input.
    pub fn set_input(&mut self, node: NodeId, input: &str, text: &str) -> bool {
        let port = self.view(node).and_then(|view| {
            let port = view.inputs.iter().find(|port| port.name == input)?;
            Some((port.typed()?, port.cardinality))
        });
        let Some((ty, cardinality)) = port else {
            return false;
        };
        if ty == IMAGE {
            let path = Value::Text(text.trim().to_string());
            if self
                .graph_for_value(node, input)
                .set(node, input, path)
                .is_err()
            {
                return false;
            }
            self.refresh();
            return true;
        }
        match parse_value(text, ty.scalar) {
            Some(value) => self.store(
                &Target::Input(node, input.into()),
                ty,
                cardinality,
                &value_words(&value),
            ),
            None => false,
        }
    }
}
