//! The clusters of copies: spheres around those whose rows are next to each other,
//! which tell the culling what it can leave out without reading a row.

use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, Ordering},
};

use oneiroi_core::key::ContentKey;
use oneiroi_shaders::{CLUSTER_COPIES, CLUSTER_WORDS};

use super::{
    DrawStage, bound::whole, copies::Copied, cull::CullPipelines, prepare::Preparing,
    uniforms::BufferRange, view::ViewClusters,
};

/// Fewer copies than that are culled one by one. With ten thousand or so the culling
/// waits for memory rather than being busy with it, and a cluster has to be read
/// before the first row is.
const CLUSTERED_COPIES: u32 = 1 << 16;

/// What copies are known by: the rows, and the elements and groups of their shape.
/// The same clusters hold for all with the same one, wherever they are.
pub type CopiesKey = (ContentKey, (ContentKey, ContentKey));

/// The clusters of one value, which all of its views share.
pub(super) struct Clusters {
    key: CopiesKey,
    buffer: wgpu::Buffer,
    /// For the shader which culls with them.
    bind_group: wgpu::BindGroup,
    /// Whether finding them was recorded.
    found: AtomicBool,
}

/// The clusters a view culls with.
pub(super) struct UsedClusters {
    clusters: Arc<Clusters>,
    /// What finds them, if nothing did when the view was prepared.
    find: Option<wgpu::BindGroup>,
    copies: u32,
}

impl UsedClusters {
    pub(super) fn bind_group(&self) -> &wgpu::BindGroup {
        &self.clusters.bind_group
    }

    /// The clusters are found by the first view which is recorded, before
    /// anything is culled with them.
    pub(super) fn record(&self, pass: &mut wgpu::ComputePass<'_>, pipelines: &CullPipelines) {
        let Some(find) = &self.find else {
            return;
        };
        if self.clusters.found.swap(true, Ordering::Relaxed) {
            return;
        }
        pass.set_pipeline(&pipelines.find_clusters);
        pass.set_bind_group(0, find, &[]);
        let (x, y) = super::work::wrapped(self.copies, CLUSTER_COPIES);
        pass.dispatch_workgroups(x, y, 1);
    }
}

impl DrawStage {
    /// The clusters of `copied`, from the second time in a row a view shows the same
    /// ones: while they change with every frame, finding them would take longer
    /// than they save. What is drawn is the same with and without.
    pub(super) fn clusters(
        &mut self,
        preparing: &Preparing<'_>,
        copied: &Copied<'_>,
    ) -> Option<Arc<Clusters>> {
        let slot = &mut self.views[preparing.index].clusters;
        let Some(key) = copied.key.filter(|_| copied.count >= CLUSTERED_COPIES) else {
            *slot = None;
            return None;
        };
        let stays = slot.as_ref().is_some_and(|slot| slot.key == key);
        if !stays {
            *slot = Some(ViewClusters {
                key,
                clusters: None,
            });
        }
        let slot = slot.as_mut().expect("set right before");
        if slot.clusters.is_none() {
            self.clusters.retain(|clusters| clusters.strong_count() > 0);
            slot.clusters = self
                .clusters
                .iter()
                .filter_map(Weak::upgrade)
                .find(|clusters| clusters.key == key);
        }
        if slot.clusters.is_none() && stays {
            let clusters = u64::from(copied.count.div_ceil(CLUSTER_COPIES));
            let device = preparing.device;
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Oneiroi Clusters"),
                size: clusters * CLUSTER_WORDS * 4,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            let pipelines = self.cull.as_ref().expect("the view waited for it");
            let made = Arc::new(Clusters {
                key,
                bind_group: device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Oneiroi Clusters"),
                    layout: &pipelines.clusters_layout,
                    entries: &[whole(0, &buffer)],
                }),
                buffer,
                found: AtomicBool::new(false),
            });
            self.clusters.push(Arc::downgrade(&made));
            slot.clusters = Some(made);
        }
        slot.clusters.clone()
    }

    /// What a view needs to cull `copied` with `clusters`: `args` are those of its
    /// culling, and `spheres` the ones of the shape.
    pub(super) fn use_clusters(
        &self,
        device: &wgpu::Device,
        copied: &Copied<'_>,
        clusters: Arc<Clusters>,
        args: &BufferRange,
        spheres: &wgpu::Buffer,
    ) -> UsedClusters {
        let pipelines = self.cull.as_ref().expect("the view waited for it");
        let find = (!clusters.found.load(Ordering::Relaxed)).then(|| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Oneiroi Find Clusters"),
                layout: &pipelines.find_layout,
                entries: &[
                    whole(0, copied.rows.0),
                    args.entry(1),
                    whole(2, spheres),
                    whole(6, &clusters.buffer),
                ],
            })
        });
        UsedClusters {
            clusters,
            find,
            copies: copied.count,
        }
    }
}
