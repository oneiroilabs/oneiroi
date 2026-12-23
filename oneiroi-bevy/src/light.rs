//! The light of Bevy for the materials of oneiroi: the shader functions its
//! `StandardMaterial` is lit with, joined into WGSL which goes into the shaders
//! oneiroi generates.

use std::sync::{Arc, Mutex, PoisonError};

use bevy::{
    asset::uuid::Uuid,
    mesh::{MeshVertexBufferLayouts, PrimitiveTopology},
    pbr::{MeshPipeline, MeshPipelineKey, ViewKeyCache},
    platform::collections::HashMap,
    prelude::*,
    render::{
        Extract, ExtractSchedule, RenderApp,
        render_resource::{PipelineCache, SpecializedMeshPipeline},
        renderer::RenderDevice,
        view::ExtractedView,
    },
    shader::{CachedPipelineId, ShaderCache, ShaderCacheError, ShaderCacheSource, ShaderDefVal},
    tasks::{AsyncComputeTaskPool, Task, futures::check_ready},
};
use oneiroi::{
    gpu::HostLight,
    shaders::{HOST_LIGHT_GROUPS, MATERIALS_GROUP},
};

/// `host_eye` and `host_light`, made of the functions of Bevy.
const LIGHT: &str = include_str!("light.wesl");
const LIGHT_ID: AssetId<Shader> = AssetId::Uuid {
    uuid: Uuid::from_u128(0x6f6e_6569_726f_695f_6c69_6768_7400_0001),
};

pub fn build(app: &mut App) {
    let Some(app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    app.init_resource::<BevyLight>()
        .add_systems(ExtractSchedule, extract_shaders);
}

/// The light of Bevy for every way a camera is set up: what its shaders do and
/// bind depends on MSAA, the prepasses, fog and more.
#[derive(Resource)]
pub struct BevyLight {
    /// Joins modules like the cache in Bevy's `PipelineCache`, which keeps the
    /// text it makes to itself. Joining takes a few frames, so only another
    /// thread ever waits for it.
    shaders: Arc<Mutex<ShaderCache<String, ()>>>,
    /// Shaders which are not in there yet.
    changed: Vec<(AssetId<Shader>, Shader)>,
    /// Whether the shaders which were there before the first frame were seen.
    filled: bool,
    lights: HashMap<MeshPipelineKey, Light>,
}

enum Light {
    Joining(Task<Option<HostLight>>),
    /// `None` if a shader of Bevy was missing, or is broken.
    Joined(Option<HostLight>),
}

impl Default for BevyLight {
    fn default() -> Self {
        let text = |(): &(), source: ShaderCacheSource, _: &_| match source {
            ShaderCacheSource::Wgsl(wgsl) => Ok(wgsl),
            ShaderCacheSource::SpirV(_) => Err(ShaderCacheError::CreateShaderModule(
                "SPIR-V has no text to join".into(),
            )),
        };
        let light = Shader::from_wesl(LIGHT, "embedded://oneiroi_bevy/light.wesl");
        Self {
            shaders: Arc::new(Mutex::new(ShaderCache::new((), text))),
            changed: vec![(LIGHT_ID, light)],
            filled: false,
            lights: HashMap::default(),
        }
    }
}

/// Follows the shaders of Bevy, which are assets and can be replaced.
fn extract_shaders(
    mut light: ResMut<BevyLight>,
    assets: Extract<Res<Assets<Shader>>>,
    mut events: Extract<MessageReader<AssetEvent<Shader>>>,
) {
    let light = &mut *light;
    if !light.filled {
        light.filled = true;
        let there = assets.iter().map(|(id, shader)| (id, shader.clone()));
        light.changed.extend(there);
    }
    light
        .changed
        .extend(events.read().filter_map(|event| match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                Some((*id, assets.get(*id)?.clone()))
            }
            AssetEvent::Removed { .. }
            | AssetEvent::Unused { .. }
            | AssetEvent::LoadedWithDependencies { .. } => None,
        }));
    light.take_over_changes();
}

/// What the light for `key` is called in the cache of shaders.
fn name_of(key: MeshPipelineKey) -> CachedPipelineId {
    key.bits() as CachedPipelineId
}

impl BevyLight {
    /// Joins from now on with the shaders which changed.
    fn take_over_changes(&mut self) {
        if self.changed.is_empty() {
            return;
        }
        // Held while a light is joined: then it is the turn of a later frame.
        let Ok(mut shaders) = self.shaders.try_lock() else {
            return;
        };
        let mut stale = Vec::new();
        for (id, shader) in self.changed.drain(..) {
            stale.extend(shaders.set_shader(id, shader));
        }
        // What was missing may be there now. That is also so for one which looks
        // as if it was still joined: it may have ended without what is new.
        self.lights.retain(|key, light| {
            matches!(light, Light::Joined(Some(_))) && !stale.contains(&name_of(*key))
        });
    }

    /// The light in the pictures of the camera of `view`. `None` until the
    /// shaders of Bevy are loaded and joined.
    pub fn of(
        &mut self,
        view: &ExtractedView,
        keys: &ViewKeyCache,
        meshes: &MeshPipeline,
        layouts: &PipelineCache,
        device: &RenderDevice,
    ) -> Option<HostLight> {
        let key = *keys.get(&view.retained_view_entity)?;
        let shaders = &self.shaders;
        let light = self.lights.entry(key).or_insert_with(|| {
            match join(shaders.clone(), key, meshes, layouts, device) {
                Some(task) => Light::Joining(task),
                None => Light::Joined(None),
            }
        });
        if let Light::Joining(task) = light
            && let Some(joined) = check_ready(task)
        {
            *light = Light::Joined(joined);
        }
        match light {
            Light::Joining(_) => None,
            Light::Joined(light) => light.clone(),
        }
    }

    /// Whether a camera still waits for its light.
    #[cfg(test)]
    pub fn joining(&self) -> bool {
        // One the camera has no use for anymore is not asked for again.
        let mut waiting = self.lights.values().filter(|light| match light {
            Light::Joining(task) => !task.is_finished(),
            Light::Joined(light) => light.is_none(),
        });
        !self.changed.is_empty() || waiting.next().is_some()
    }
}

/// Joins the light for cameras with `key` on another thread.
fn join(
    shaders: Arc<Mutex<ShaderCache<String, ()>>>,
    key: MeshPipelineKey,
    meshes: &MeshPipeline,
    layouts: &PipelineCache,
    device: &RenderDevice,
) -> Option<Task<Option<HostLight>>> {
    // Bevy says itself what its shaders are compiled with and bind for such a
    // camera: as for a mesh, here one without any attributes.
    let mesh = Mesh::new(PrimitiveTopology::TriangleList, default());
    let mesh = mesh.get_mesh_vertex_buffer_layout(&mut MeshVertexBufferLayouts::default());
    let pipeline = match meshes.specialize(key, &mesh) {
        Ok(pipeline) => pipeline,
        Err(error) => {
            error!("Bevy has no light for {key:?}: {error}");
            return None;
        }
    };
    let mut defs = global_defs(device);
    defs.extend(pipeline.fragment?.shader_defs);
    let [view, arrays] = pipeline.layout.first_chunk()?;
    let layouts = [view, arrays].map(|layout| (*layouts.get_bind_group_layout(layout)).clone());
    Some(AsyncComputeTaskPool::get().spawn(async move {
        let mut shaders = shaders.lock().unwrap_or_else(PoisonError::into_inner);
        match shaders.get(name_of(key), LIGHT_ID, &defs) {
            Ok(wgsl) => Some(HostLight::new(
                Arc::from(behind_ours(&wgsl)),
                layouts.to_vec(),
            )),
            Err(ShaderCacheError::ShaderImportNotYetAvailable) => None,
            Err(error) => {
                error!("the light of Bevy does not compile: {error}");
                None
            }
        }
    }))
}

/// What `PipelineCache` compiles every shader with, which it keeps to itself.
fn global_defs(device: &RenderDevice) -> Vec<ShaderDefVal> {
    let buffers = device.limits().max_storage_buffers_per_shader_stage;
    vec![
        ShaderDefVal::UInt("AVAILABLE_STORAGE_BUFFER_BINDINGS".into(), buffers),
        ShaderDefVal::Bool(
            "AVAILABLE_STORAGE_BUFFER_BINDINGS__GE_3".into(),
            buffers >= 3,
        ),
        ShaderDefVal::Bool(
            "AVAILABLE_STORAGE_BUFFER_BINDINGS__GE_6".into(),
            buffers >= 6,
        ),
    ]
}

/// `wgsl` with the two groups of Bevy's view moved behind ours. A bind group
/// doesn't know which number it is bound to, so the very ones Bevy's meshes are
/// drawn with fit.
fn behind_ours(wgsl: &str) -> String {
    const { assert!(HOST_LIGHT_GROUPS[0] > MATERIALS_GROUP && MATERIALS_GROUP == 1) };
    let [view, arrays] = HOST_LIGHT_GROUPS;
    wgsl.replace("@group(0)", &format!("@group({view})"))
        .replace("@group(1)", &format!("@group({arrays})"))
}

#[cfg(test)]
mod tests {
    use bevy::tasks::TaskPool;

    use super::*;

    /// The shaders of Bevy load while the first camera is drawn already. A
    /// light which ended without one of them, but was not asked for since, is
    /// joined again once that is there, or nothing would ever be drawn.
    #[test]
    fn a_light_which_missed_a_shader_is_joined_again() {
        let mut light = BevyLight::default();
        let key = MeshPipelineKey::NONE;
        let pool = AsyncComputeTaskPool::get_or_init(TaskPool::new);
        let missed = pool.spawn(async { None });
        while !missed.is_finished() {
            std::thread::yield_now();
        }
        light.lights.insert(key, Light::Joining(missed));
        light.take_over_changes();
        assert!(light.changed.is_empty());
        assert!(!light.lights.contains_key(&key));
    }
}
