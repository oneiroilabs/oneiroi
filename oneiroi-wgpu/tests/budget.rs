//! Holds a budget on a device, see `HeldBudget`. Without a graphics adapter nothing is
//! checked, unless `ONEIROI_REQUIRE_GPU=1`, as on CI.

mod common;

use std::time::{Duration, Instant};

use oneiroi_wgpu::HeldBudget;

/// Takes a device much longer than handing over an empty frame does.
const WORK: &str = "
@group(0) @binding(0) var<storage, read_write> out: array<u32, 4>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    var x = id.x;
    for (var i = 0u; i < 3000u; i++) { x = x * 1664525u + 1013904223u; }
    out[id.x % 4u] = x;
}";

struct Work {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
}

impl Work {
    fn new() -> Option<Self> {
        let instance = common::instance();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()));
        let adapter = adapter
            .ok()
            .filter(|adapter| adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY));
        let Some(adapter) = adapter else {
            common::unchecked("no graphics adapter with timestamps, nothing was checked");
            return None;
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::TIMESTAMP_QUERY,
            ..Default::default()
        }))
        .expect("a device");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(WORK.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: None,
            compilation_options: Default::default(),
            cache: None,
        });
        let out = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: out.as_entire_binding(),
            }],
        });
        Some(Self {
            device,
            queue,
            pipeline,
            group,
        })
    }

    /// A frame with the work, measured or not, and how long it took to come back.
    fn frame(&self, held: Option<&mut HeldBudget>) -> Duration {
        let start = Instant::now();
        // As in Bevy: several encoders which are handed over together.
        let mut encoders: [_; 3] =
            std::array::from_fn(|_| self.device.create_command_encoder(&Default::default()));
        let mut pass = encoders[1].begin_compute_pass(&Default::default());
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.dispatch_workgroups(1024, 1, 1);
        drop(pass);
        if let Some(held) = held {
            held.begin(&mut encoders[0]);
            held.end(&mut encoders[2]);
        }
        self.queue.submit(encoders.map(|encoder| encoder.finish()));
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        start.elapsed()
    }

    /// The strain after two seconds of frames with `budget`.
    fn strain(&self, held: &mut HeldBudget, budget: Option<Duration>) -> f32 {
        let start = Instant::now();
        let mut strain = 1.0;
        while start.elapsed() < Duration::from_secs(2) {
            strain = held.update(&self.device, &self.queue, budget);
            self.frame(Some(held));
        }
        strain
    }
}

/// What the device does between the two timestamps counts, also in other encoders, and
/// in the unit the budget is in.
#[test]
fn work_is_measured_against_the_budget() {
    let Some(work) = Work::new() else { return };
    work.frame(None);
    let took = (0..5).map(|_| work.frame(None)).min().unwrap();
    let mut held = HeldBudget::default();
    assert_eq!(work.strain(&mut held, None), 1.0);
    assert_eq!(work.strain(&mut held, Some(took / 4)), 2.0, "{took:?}");
    assert_eq!(work.strain(&mut held, Some(took * 20)), 1.0, "{took:?}");
}
