//! Which machine the numbers come from. Times are only compared with times
//! of the same machine.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Gpu {
    pub name: String,
    pub backend: String,
    pub driver: String,
    pub driver_info: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub os: String,
    pub cpu: String,
    pub threads: usize,
    pub gpu: Option<Gpu>,
}

impl Machine {
    pub fn new(adapter: Option<&wgpu::AdapterInfo>) -> Machine {
        Machine {
            os: std::env::consts::OS.to_string(),
            cpu: cpu_name(),
            threads: std::thread::available_parallelism().map_or(1, |threads| threads.get()),
            gpu: adapter.map(|info| Gpu {
                name: info.name.clone(),
                backend: format!("{:?}", info.backend).to_lowercase(),
                driver: info.driver.clone(),
                driver_info: info.driver_info.clone(),
            }),
        }
    }

    /// A name for the files of this machine: operating system, CPU, GPU
    /// and its backend. The driver is left out, so that its results can be
    /// compared with the ones from before an update.
    pub fn id(&self) -> String {
        let gpu = self.gpu.as_ref().map_or("no-gpu".to_string(), |gpu| {
            format!("{} {}", gpu.name, gpu.backend)
        });
        slug(&format!("{} {} {}", self.os, self.cpu, gpu))
    }
}

fn slug(text: &str) -> String {
    let mut slug = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_matches('-').to_string()
}

fn cpu_name() -> String {
    if let Ok(info) = std::fs::read_to_string("/proc/cpuinfo")
        && let Some(line) = info.lines().find(|line| line.starts_with("model name"))
        && let Some((_, name)) = line.split_once(':')
    {
        return name.trim().to_string();
    }
    if let Ok(name) = std::env::var("PROCESSOR_IDENTIFIER") {
        return name;
    }
    std::env::consts::ARCH.to_string()
}

/// A device to measure on, as the tests make it: `WGPU_BACKEND` picks the
/// backend, and shaders are compiled with optimizations unless
/// `WGPU_DEBUG=1`. With a pipeline cache where the device has one.
pub fn gpu_device() -> Option<(wgpu::Device, wgpu::Queue, wgpu::AdapterInfo)> {
    gpu_device_or_why().ok()
}

/// [`gpu_device`], or why there is none.
pub fn gpu_device_or_why() -> Result<(wgpu::Device, wgpu::Queue, wgpu::AdapterInfo), String> {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = oneiroi_wgpu::instance_backends();
    descriptor.flags = oneiroi_wgpu::instance_flags();
    let backends = descriptor.backends;
    let instance = wgpu::Instance::new(descriptor);
    let adapter = match std::env::var("WGPU_ADAPTER_NAME") {
        Ok(name) => pollster::block_on(instance.enumerate_adapters(backends))
            .into_iter()
            .find(|adapter| {
                let found = adapter.get_info().name.to_lowercase();
                found.contains(&name.to_lowercase())
            })
            .ok_or_else(|| format!("no adapter is called {name}"))?,
        Err(_) => {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .map_err(|error| format!("no adapter: {error}"))?
        }
    };
    let info = adapter.get_info();
    let wanted = oneiroi_wgpu::FEATURES
        | oneiroi_wgpu::images::IMAGE_FEATURES
        | wgpu::Features::TIMESTAMP_QUERY
        | wgpu::Features::PIPELINE_CACHE;
    let descriptor = wgpu::DeviceDescriptor {
        label: Some("Oneiroi Benchmarks"),
        required_features: adapter.features() & wanted,
        required_limits: adapter.limits(),
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&descriptor))
        .map_err(|error| format!("{} refused a device: {error}", info.name))?;
    if !oneiroi_wgpu::GpuExecutor::supports(&device) {
        return Err(format!(
            "{} on {:?} can not run graphs: it lacks {:?}, and binds up to {} buffers in an array",
            info.name,
            info.backend,
            oneiroi_wgpu::FEATURES - device.features(),
            device.limits().max_binding_array_elements_per_shader_stage
        ));
    }
    Ok((device, queue, info))
}
