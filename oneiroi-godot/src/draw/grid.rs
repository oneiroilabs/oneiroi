//! The mesh every surface is drawn with: grids of nothing but numbers.

use godot::{
    classes::{ArrayMesh, mesh},
    prelude::*,
};
use oneiroi::shaders::PIECE_SIZES;

/// Makes a surface for each of the [`PIECE_SIZES`], a grid of `1 << size` cells of
/// four vertices. Where they go is up to the shader, see
/// [`spatial`](super::shader::spatial), so a grid may be as long as it is wide or
/// any other way.
pub(super) fn grids() -> Gd<ArrayMesh> {
    let mut grids = ArrayMesh::new_gd();
    for size in 0..PIECE_SIZES {
        let cells = 1u32 << size;
        let points = (0..cells * 4)
            .map(|vertex| Vector3::new((vertex / 4) as f32, (vertex % 4) as f32, size as f32));
        // Godot takes for the front what goes around with the clock.
        let indices =
            (0..cells).flat_map(|cell| [0, 2, 1, 1, 2, 3].map(|corner| (cell * 4 + corner) as i32));
        let mut arrays = VarArray::new();
        arrays.resize(mesh::ArrayType::MAX.ord() as usize, &Variant::nil());
        let points: PackedVector3Array = points.collect();
        let indices: PackedInt32Array = indices.collect();
        arrays.set(mesh::ArrayType::VERTEX.ord() as usize, &points.to_variant());
        arrays.set(mesh::ArrayType::INDEX.ord() as usize, &indices.to_variant());
        grids.add_surface_from_arrays(mesh::PrimitiveType::TRIANGLES, &arrays);
    }
    grids
}
