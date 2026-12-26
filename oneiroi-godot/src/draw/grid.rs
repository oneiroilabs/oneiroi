//! The mesh every surface is drawn with: grids of nothing but numbers.

use std::cell::OnceCell;

use godot::{
    classes::{ArrayMesh, mesh},
    prelude::*,
};
use oneiroi::shaders::{Grids, PIECE_GRIDS, PIECE_SIZES, reference_mesh};

/// The meshes, each made when something needs it first: Godot draws all of a mesh, and an
/// empty draw takes 0.4 µs with D3D12.
#[derive(Default)]
pub(super) struct Meshes([OnceCell<Gd<ArrayMesh>>; 3]);

impl Meshes {
    /// How many grids for whole references the mesh has for a surface which needs `grids`: none,
    /// one for all that is flat, or all of them. Every mesh has its own corners, up to 10 MB
    /// of them.
    pub fn grids(grids: Option<&Grids>) -> u32 {
        match grids.map_or(0, Grids::count) {
            0 => 0,
            1 => 1,
            _ => PIECE_GRIDS,
        }
    }

    /// The mesh with as many of them as [`Self::grids`] says.
    pub fn with(&self, grids: u32) -> &Gd<ArrayMesh> {
        self.0[grids.min(2) as usize].get_or_init(|| mesh_with(grids))
    }
}

/// Makes a surface for each of the [`PIECE_SIZES`], a grid of `1 << size` cells of
/// four vertices. Where they go is up to the shader, see
/// [`spatial`](super::shader::spatial), so a grid may be as long as it is wide or
/// any other way. Behind them is one for each of the `whole` first draws of whole references, see [`reference_mesh`].
fn mesh_with(whole: u32) -> Gd<ArrayMesh> {
    let mut grids = ArrayMesh::new_gd();
    for size in 0..PIECE_SIZES {
        let cells = 1u32 << size;
        let points = (0..cells * 4)
            .map(|vertex| Vector3::new((vertex / 4) as f32, (vertex % 4) as f32, size as f32));
        // Godot takes for the front what goes around with the clock.
        let indices =
            (0..cells).flat_map(|cell| [0, 2, 1, 1, 2, 3].map(|corner| (cell * 4 + corner) as i32));
        add(&mut grids, points, indices);
    }
    let (corners, indices) = reference_mesh();
    for draw in PIECE_SIZES..PIECE_SIZES + whole {
        let points = corners.iter();
        let points =
            points.map(|&[cell, corner]| Vector3::new(cell as f32, corner as f32, draw as f32));
        add(
            &mut grids,
            points,
            indices.iter().map(|&index| index as i32),
        );
    }
    grids
}

fn add(
    grids: &mut Gd<ArrayMesh>,
    points: impl Iterator<Item = Vector3>,
    indices: impl Iterator<Item = i32>,
) {
    let mut arrays = VarArray::new();
    arrays.resize(mesh::ArrayType::MAX.ord() as usize, &Variant::nil());
    let points: PackedVector3Array = points.collect();
    let indices: PackedInt32Array = indices.collect();
    arrays.set(mesh::ArrayType::VERTEX.ord() as usize, &points.to_variant());
    arrays.set(mesh::ArrayType::INDEX.ord() as usize, &indices.to_variant());
    grids.add_surface_from_arrays(mesh::PrimitiveType::TRIANGLES, &arrays);
}
