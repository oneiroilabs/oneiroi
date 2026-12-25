//! Picking an instance in the scene by a click on what it shows, which Godot knows nothing of.

use godot::{
    classes::{Camera3D, EditorInterface, GeometryInstance3D, MeshInstance3D, RenderingServer},
    prelude::*,
};

use super::OneiroiGraphEditor;
use crate::{instance::OneiroiInstance, runtime::Runtime};

/// A press which moves further than this many pixels is a drag and no click.
const STILL: f32 = 4.0;

/// An answer takes a few frames. One which did not come after so many never will.
const PATIENCE: u32 = 60;

/// A press over the scene which may become a click.
#[derive(Default)]
pub struct Click {
    began: Option<(InstanceId, Vector2)>,
    /// For how many frames what was under the last one is still waited for.
    frames: u32,
}

/// What a click asked for.
#[derive(Clone, Copy)]
struct Asked {
    from: Vector3,
    towards: Vector3,
    scenario: Rid,
    /// It adds to what is picked, or takes away from it.
    adds: bool,
}

impl OneiroiGraphEditor {
    /// The left button is pressed over the scene at `at`, not over a handle.
    pub(super) fn begin_click(&mut self, view: InstanceId, at: Vector2) {
        self.click.began = Some((view, at));
    }

    /// It is let go. Godot picks what it knows of right after this.
    pub(super) fn end_click(
        &mut self,
        camera: &Gd<Camera3D>,
        (view, size): (InstanceId, Vector2),
        at: Vector2,
        adds: bool,
    ) {
        let still = STILL * self.scale;
        let began = self.click.began.take();
        let clicked = began.is_some_and(|(of, from)| of == view && from.distance_to(at) <= still);
        let Some(world) = camera.get_world_3d().filter(|_| clicked) else {
            return;
        };
        // In pixels of the camera, which can be fewer than those of the view.
        let own = camera
            .get_viewport()
            .map(|view| view.get_visible_rect().size);
        let point = at / size * own.unwrap_or(size);
        let asked = Asked {
            from: camera.project_ray_origin(point),
            towards: camera.project_ray_normal(point),
            scenario: world.get_scenario(),
            adds,
        };
        let mut editor = self.to_gd();
        let found = Callable::from_fn("oneiroi_clicked", move |args| {
            let node = args[0].to::<i64>();
            let mut editor = editor.bind_mut();
            editor.click.frames = 0;
            if let Some(node) = InstanceId::try_from_i64(node) {
                pick(node, args[1].to(), asked);
            }
        });
        if Runtime::running(|runtime| runtime.pick(camera, size, at, found)).is_some() {
            self.click.frames = PATIENCE;
            self.base_mut().set_process(true);
        }
    }

    /// Godot only draws again when something changed, and only then hears from the device:
    /// keeps it drawing while an answer is on its way. Returns whether one is.
    pub(super) fn await_click(&mut self) -> bool {
        self.click.frames = self.click.frames.saturating_sub(1);
        if self.click.frames > 0 {
            self.draw_handles_again();
        }
        self.click.frames > 0
    }
}

/// Picks the node which shows what was hit at `at`, unless something of Godot is before it.
fn pick(node: InstanceId, at: Vector3, asked: Asked) {
    let editor = EditorInterface::singleton();
    let (Ok(node), Some(root), Some(mut selection)) = (
        Gd::<OneiroiInstance>::try_from_instance_id(node),
        editor.get_edited_scene_root(),
        editor.get_selection(),
    ) else {
        return;
    };
    let Some(node) = whole(node.upcast(), &root) else {
        return;
    };
    let meshes = meshes_before(&asked, asked.from.distance_to(at));
    if meshes.iter().any(|(_, closer)| *closer) {
        return;
    }
    let picked = selection.get_selected_nodes();
    // Not a mesh behind it but a light or a camera, whose icon is on top of everything.
    let icon = picked.iter_shared().any(|picked| {
        let mut meshes = meshes.iter();
        !picked.is_class("GeometryInstance3D")
            && !picked.is_class("OneiroiInstance")
            && !meshes.any(|(mesh, _)| picked.is_ancestor_of(mesh))
    });
    match asked.adds {
        true if picked.contains(&node) => selection.remove_node(&node),
        true => selection.add_node(&node),
        false if icon => {}
        false => {
            selection.clear();
            selection.add_node(&node);
        }
    }
}

/// What is picked for a click on `node`, as Godot does it for its own: the root of a scene
/// it comes with, or the outermost group. `None` if it is locked.
fn whole(node: Gd<Node>, root: &Gd<Node>) -> Option<Gd<Node>> {
    let mut picked = node.clone();
    let mut above = Some(node);
    while let Some(node) = above.filter(|node| root.is_ancestor_of(node) || node == root) {
        let inside = node
            .get_owner()
            .is_some_and(|owner| owner != *root && !root.is_editable_instance(&owner));
        if inside && let Some(owner) = node.get_owner() {
            picked = owner.clone();
            above = Some(owner);
            continue;
        }
        if node.has_meta("_edit_group_") {
            picked = node.clone();
        }
        above = node.get_parent();
    }
    (!picked.has_meta("_edit_lock_")).then_some(picked)
}

/// The meshes of Godot on the way of the click, and whether each is hit before `distance`.
fn meshes_before(asked: &Asked, distance: f32) -> Vec<(Gd<Node>, bool)> {
    let far = asked.from + asked.towards * distance;
    let boxes = RenderingServer::singleton()
        .instances_cull_ray_ex(asked.from, asked.from + asked.towards * 1e4)
        .scenario(asked.scenario)
        .done();
    let nodes = boxes.as_slice().iter().filter_map(|id| {
        let id = InstanceId::try_from_i64(*id)?;
        Gd::<GeometryInstance3D>::try_from_instance_id(id).ok()
    });
    nodes
        .map(|node| {
            let closer = node.clone().try_cast::<MeshInstance3D>().is_ok_and(|node| {
                let mesh = node
                    .get_mesh()
                    .and_then(|mesh| mesh.generate_triangle_mesh());
                mesh.is_some_and(|mesh| {
                    let own = node.get_global_transform().affine_inverse();
                    let hit = mesh.intersect_segment(own * asked.from, own * far);
                    !hit.is_empty()
                })
            });
            (node.upcast(), closer)
        })
        .collect()
}
