//! The mesh every surface is drawn with: grids of nothing but numbers.

use godot::{
    classes::{ArrayMesh, mesh},
    prelude::*,
};
use oneiroi::shaders::{PIECE_DRAWS, PIECE_SIZES, copy_mesh};

/// Makes a surface for each of the [`PIECE_SIZES`], a grid of `1 << size` cells of
/// four vertices. Where they go is up to the shader, see
/// [`spatial`](super::shader::spatial), so a grid may be as long as it is wide or
/// any other way. Behind them is one for each draw of whole copies, see [`copy_mesh`].
pub(super) fn grids() -> Gd<ArrayMesh> {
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
    let (corners, indices) = copy_mesh();
    for draw in PIECE_SIZES..PIECE_DRAWS {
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
