//! The node which shows a graph.

use std::{collections::BTreeMap, sync::Arc};

use godot::{
    classes::{notify::Node3DNotification, object::ConnectFlags},
    prelude::*,
    register::info::{PropertyHint, PropertyHintInfo, PropertyInfo, PropertyUsageFlags},
};

use crate::{
    library::{Face, OneiroiLibrary},
    runtime::{Placed, Runtime},
};

/// What parameters are under as properties, so none is mistaken for one of the node.
const PREFIX: &str = "parameters/";

/// Shows a graph of a library where it is. The parameters of the graph are properties:
/// `parameters/height` in the inspector, in animations and in scripts.
#[derive(GodotClass)]
#[class(tool, init, base=Node3D)]
pub struct OneiroiInstance {
    base: Base<Node3D>,
    /// The file the graph is in.
    #[export]
    #[var(set = set_library)]
    library: Option<Gd<OneiroiLibrary>>,
    /// The name of the graph. Without one it is the first which no other graph uses.
    #[export]
    #[var(set = set_graph)]
    graph: GString,
    /// The parameters which were set. One the graph does not have stays, in case it
    /// has it again.
    set: BTreeMap<String, Variant>,
    face: Option<Arc<Face>>,
    /// Why the graph is not shown, or the one from before still is.
    problem: Option<String>,
}

#[godot_api]
impl INode3D for OneiroiInstance {
    fn enter_tree(&mut self) {
        self.base_mut().set_notify_transform(true);
        self.show();
    }

    fn exit_tree(&mut self) {
        let node = self.base().instance_id();
        Runtime::running(|runtime| runtime.remove(node));
    }

    fn on_notification(&mut self, what: Node3DNotification) {
        if matches!(
            what,
            Node3DNotification::TRANSFORM_CHANGED | Node3DNotification::VISIBILITY_CHANGED
        ) && self.base().is_inside_tree()
            && let Some(placed) = self.placed()
        {
            let node = self.base().instance_id();
            Runtime::running(|runtime| runtime.place(node, placed));
        }
    }

    fn on_get_property_list(&mut self) -> Vec<PropertyInfo> {
        let params = self.face.iter().flat_map(|face| &face.params);
        let known = params.map(|param| {
            let set = self.set.contains_key(&param.name);
            param.info(&format!("{PREFIX}{}", param.name), set)
        });
        let lost = self.set.iter().filter(|(name, _)| !self.has(name));
        let lost = lost.map(|(name, value)| PropertyInfo {
            variant_type: value.get_type(),
            class_name: StringName::default(),
            property_name: StringName::from(&format!("{PREFIX}{name}")),
            hint_info: PropertyHintInfo::none(),
            usage: PropertyUsageFlags::STORAGE,
        });
        known.chain(lost).collect()
    }

    /// The graphs to pick from.
    fn on_validate_property(&self, property: &mut PropertyInfo) {
        if property.property_name == "graph"
            && let Some(library) = &self.library
        {
            let names = library.bind();
            let names: Vec<_> = names.library().iter().map(|graph| &*graph.name).collect();
            property.hint_info = PropertyHintInfo {
                hint: PropertyHint::ENUM_SUGGESTION,
                hint_string: GString::from(&names.join(",")),
            };
        }
    }

    fn on_get(&self, property: StringName) -> Option<Variant> {
        let property = property.to_string();
        let name = property.strip_prefix(PREFIX)?;
        let set = self.set.get(name).cloned();
        set.or_else(|| self.default_of(name))
    }

    fn on_set(&mut self, property: StringName, value: Variant) -> bool {
        let property = property.to_string();
        match property.strip_prefix(PREFIX) {
            Some(name) => self.set_param(name, value),
            None => false,
        }
    }

    fn on_property_get_revert(&self, property: StringName) -> Option<Variant> {
        self.default_of(property.to_string().strip_prefix(PREFIX)?)
    }

    fn get_configuration_warnings(&self) -> PackedStringArray {
        let missing = self
            .library
            .is_none()
            .then_some("It shows nothing until it has a library, a file of the Oneiroi editor.");
        let warnings = missing.into_iter().chain(self.problem.as_deref());
        warnings.map(GString::from).collect()
    }
}

#[godot_api]
impl OneiroiInstance {
    #[func]
    fn set_library(&mut self, library: Option<Gd<OneiroiLibrary>>) {
        let refresh = self.base().callable("refresh");
        if let Some(before) = &mut self.library {
            before.disconnect("changed", &refresh);
        }
        self.library = library;
        if let Some(library) = &mut self.library {
            // Later, as the library is still being changed when it says so.
            library.connect_flags("changed", &refresh, ConnectFlags::DEFERRED);
        }
        self.refresh();
    }

    #[func]
    fn set_graph(&mut self, graph: GString) {
        self.graph = graph;
        self.refresh();
    }

    /// Follows its library and the name of its graph.
    #[func]
    fn refresh(&mut self) {
        let name = self.graph.to_string();
        let library = self.library.as_ref();
        let face = library.and_then(|library| library.bind().face(&name));
        let changed = self.face != face;
        self.face = face;
        if self.base().is_inside_tree() {
            self.show();
        }
        // The inspector is made again for it, which no frame of a drag should do.
        if changed {
            self.base_mut().notify_property_list_changed();
        }
    }

    /// How many pieces and triangles of it the camera sees, and then both for the
    /// shadows. Waits for the device.
    #[cfg(feature = "check")]
    #[func]
    fn drawn(&self) -> Vector4i {
        let node = self.base().instance_id();
        let drawn = Runtime::running(|runtime| runtime.drawn(node)).unwrap_or_default();
        Vector4i::from_array(drawn.map(|count| count as i32))
    }
}

impl OneiroiInstance {
    /// The library and the name of the graph it shows.
    pub fn shown(&self) -> Option<(Gd<OneiroiLibrary>, String)> {
        let (library, face) = self.library.as_ref().zip(self.face.as_ref())?;
        Some((library.clone(), face.graph.clone()))
    }

    /// The graph `from` of `library` is called `to` now. Returns whether this names it.
    pub fn follow_graph(
        &mut self,
        library: &Gd<OneiroiLibrary>,
        from: &GString,
        to: &GString,
    ) -> bool {
        let names = self.library.as_ref() == Some(library) && self.graph == *from;
        if names {
            self.set_graph(to.clone());
        }
        names
    }

    /// The parameter `from` of `graph` is called `to` now. Returns whether it is set here.
    pub fn follow_param(
        &mut self,
        library: &Gd<OneiroiLibrary>,
        graph: &GString,
        from: &GString,
        to: &GString,
    ) -> bool {
        let shown = self.shown();
        if !shown.is_some_and(|(own, name)| own == *library && name == graph.to_string()) {
            return false;
        }
        let Some(value) = self.set.remove(&from.to_string()) else {
            return false;
        };
        // The library says so later, and this shows it with the new name then.
        self.set.insert(to.to_string(), value);
        true
    }

    /// The property for the parameter `name`.
    pub fn property(name: &str) -> String {
        format!("{PREFIX}{name}")
    }

    /// The parameters which are set here.
    pub fn set_params(&self) -> &BTreeMap<String, Variant> {
        &self.set
    }

    /// [`OneiroiInstance::set_params`] which the graph has, as words.
    pub fn set_words(&self) -> BTreeMap<String, Vec<u32>> {
        let params = self.face.iter().flat_map(|face| &face.params);
        params
            .filter_map(|param| {
                Some((param.name.clone(), param.words(self.set.get(&param.name)?)?))
            })
            .collect()
    }

    /// Sets the parameter `name`, if the graph has it.
    pub fn put_words(&mut self, name: &str, words: &[u32]) {
        let mut params = self.face.iter().flat_map(|face| &face.params);
        let param = params.find(|param| param.name == name);
        if let Some(value) = param.map(|param| param.variant(words)) {
            self.set_param(name, value);
        }
    }

    fn has(&self, name: &str) -> bool {
        let mut params = self.face.iter().flat_map(|face| &face.params);
        params.any(|param| param.name == name)
    }

    pub fn default_of(&self, name: &str) -> Option<Variant> {
        let mut params = self.face.iter().flat_map(|face| &face.params);
        let param = params.find(|param| param.name == name)?;
        Some(param.default())
    }

    /// Whether `value` is something the parameter can be. Of one the graph does not
    /// have nobody knows, as its library may not be there yet.
    fn set_param(&mut self, name: &str, value: Variant) -> bool {
        let mut params = self.face.iter().flat_map(|face| &face.params);
        let Some(param) = params.find(|param| param.name == name) else {
            self.set.insert(name.into(), value);
            return true;
        };
        let Some(words) = param.words(&value) else {
            return false;
        };
        // What is set to the default follows the graph.
        match words == param.default {
            true => self.set.remove(name),
            false => self.set.insert(name.into(), param.variant(&words)),
        };
        let node = self.base().instance_id();
        Runtime::running(|runtime| runtime.set_param(node, name, &words));
        true
    }

    fn placed(&self) -> Option<Placed> {
        let base = self.base();
        Some(Placed {
            scenario: base.get_world_3d()?.get_scenario(),
            world: base.get_global_transform(),
            visible: base.is_visible_in_tree(),
        })
    }

    fn show(&mut self) {
        let shown = self.try_show();
        let problem = shown.err();
        if problem != self.problem {
            if let Some(problem) = &problem {
                godot_error!("oneiroi: {}: {problem}", self.base().get_name());
            }
            self.problem = problem;
        }
        self.base_mut().update_configuration_warnings();
    }

    fn try_show(&self) -> Result<(), String> {
        let node = self.base().instance_id();
        let Some(library) = &self.library else {
            Runtime::running(|runtime| runtime.remove(node));
            return Ok(());
        };
        let Some(face) = &self.face else {
            Runtime::running(|runtime| runtime.remove(node));
            return Err(match self.graph.is_empty() {
                true => "the library is empty".into(),
                false => format!("there is no graph `{}`", self.graph),
            });
        };
        let Some(placed) = self.placed() else {
            return Ok(());
        };
        let set = face.params.iter().filter_map(|param| {
            let words = param.words(self.set.get(&param.name)?)?;
            Some((&*param.name, words))
        });
        // Where nothing can be drawn, the runtime said so.
        Runtime::with(|runtime| runtime.show(node, library, &face.graph, set, placed))
            .unwrap_or(Ok(()))
    }
}
