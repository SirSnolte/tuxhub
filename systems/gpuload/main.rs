//! `tuxhub-systems-gpuload <seconds>`: keeps the graphics card busy with a
//! compute shader, for the fan test of "Optimize automatically" (spec
//! §8.6). Loads Vulkan only when it is there; prints `ready <card>` once the
//! work runs and ends after the given time, or when its parent closes
//! standard input.

use ash::vk;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const SHADER: &[u8] = include_bytes!("burn.spv");
/// Floats in the output buffer (16 MiB).
const VALUES: u64 = 4 * 1024 * 1024;
/// Work groups per dispatch; each has 256 threads.
const GROUPS: u32 = 16 * 1024;

static STOP: AtomicBool = AtomicBool::new(false);

fn main() {
    let seconds: u64 = match std::env::args().nth(1).and_then(|s| s.parse().ok()) {
        Some(s) if (1..=900).contains(&s) => s,
        _ => {
            eprintln!("usage: tuxhub-systems-gpuload <seconds 1–900>");
            std::process::exit(2);
        }
    };
    // The parent closing standard input ends the load at once.
    std::thread::spawn(|| {
        let mut buf = [0u8; 64];
        while matches!(std::io::stdin().read(&mut buf), Ok(n) if n > 0) {}
        STOP.store(true, Ordering::SeqCst);
    });
    if let Err(e) = run(Duration::from_secs(seconds)) {
        eprintln!("tuxhub-systems-gpuload: {e}");
        std::process::exit(1);
    }
}

fn run(time: Duration) -> Result<(), String> {
    let err = |e: vk::Result| e.to_string();
    // SAFETY: plain use of the Vulkan API through ash; every object is
    // created from the ones before and destroyed in reverse order.
    unsafe {
        let entry = ash::Entry::load().map_err(|e| format!("no Vulkan: {e}"))?;
        let app = vk::ApplicationInfo::default()
            .application_name(c"tuxhub Systems GPU load")
            .api_version(vk::API_VERSION_1_0);
        let instance = entry
            .create_instance(
                &vk::InstanceCreateInfo::default().application_info(&app),
                None,
            )
            .map_err(err)?;
        let result = (|| {
            // A discrete card first: that is the one with fans.
            let mut devices = instance.enumerate_physical_devices().map_err(err)?;
            devices.sort_by_key(|d| {
                instance.get_physical_device_properties(*d).device_type
                    != vk::PhysicalDeviceType::DISCRETE_GPU
            });
            let (physical, family) = devices
                .iter()
                .find_map(|d| {
                    let f = instance
                        .get_physical_device_queue_family_properties(*d)
                        .iter()
                        .position(|q| q.queue_flags.contains(vk::QueueFlags::COMPUTE))?;
                    Some((*d, f as u32))
                })
                .ok_or("no graphics card with compute")?;
            let props = instance.get_physical_device_properties(physical);
            let name = props
                .device_name_as_c_str()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let priorities = [1.0];
            let queue_info = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&priorities)];
            let device = instance
                .create_device(
                    physical,
                    &vk::DeviceCreateInfo::default().queue_create_infos(&queue_info),
                    None,
                )
                .map_err(err)?;
            let r = work(&instance, &device, physical, family, &name, time);
            device.destroy_device(None);
            r
        })();
        instance.destroy_instance(None);
        result
    }
}

/// # Safety
/// `device` belongs to `physical` of `instance`.
unsafe fn work(
    instance: &ash::Instance,
    device: &ash::Device,
    physical: vk::PhysicalDevice,
    family: u32,
    name: &str,
    time: Duration,
) -> Result<(), String> {
    let err = |e: vk::Result| e.to_string();
    unsafe {
        let size = VALUES * 4;
        let buffer = device
            .create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(size)
                    .usage(vk::BufferUsageFlags::STORAGE_BUFFER),
                None,
            )
            .map_err(err)?;
        let needs = device.get_buffer_memory_requirements(buffer);
        let memory_types = instance.get_physical_device_memory_properties(physical);
        let index = (0..memory_types.memory_type_count)
            .find(|i| needs.memory_type_bits & (1 << i) != 0)
            .ok_or("no memory for the buffer")?;
        let memory = device
            .allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(needs.size)
                    .memory_type_index(index),
                None,
            )
            .map_err(err)?;
        device.bind_buffer_memory(buffer, memory, 0).map_err(err)?;

        let code: Vec<u32> = SHADER
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_le_bytes(*b))
            .collect();
        let shader = device
            .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)
            .map_err(err)?;
        let binding = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::COMPUTE)];
        let set_layout = device
            .create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&binding),
                None,
            )
            .map_err(err)?;
        let layouts = [set_layout];
        let layout = device
            .create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts),
                None,
            )
            .map_err(err)?;
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(shader)
            .name(c"main");
        let pipeline = device
            .create_compute_pipelines(
                vk::PipelineCache::null(),
                &[vk::ComputePipelineCreateInfo::default()
                    .stage(stage)
                    .layout(layout)],
                None,
            )
            .map_err(|(_, e)| e.to_string())?[0];
        let sizes = [vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)];
        let pool = device
            .create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )
            .map_err(err)?;
        let set = device
            .allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&layouts),
            )
            .map_err(err)?[0];
        let info = [vk::DescriptorBufferInfo::default()
            .buffer(buffer)
            .range(size)];
        device.update_descriptor_sets(
            &[vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&info)],
            &[],
        );
        let commands = device
            .create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(family),
                None,
            )
            .map_err(err)?;
        let cmd = device
            .allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(commands)
                    .command_buffer_count(1),
            )
            .map_err(err)?[0];
        device
            .begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())
            .map_err(err)?;
        device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, pipeline);
        device.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::COMPUTE,
            layout,
            0,
            &[set],
            &[],
        );
        device.cmd_dispatch(cmd, GROUPS, 1, 1);
        device.end_command_buffer(cmd).map_err(err)?;
        let queue = device.get_device_queue(family, 0);
        let fence = device
            .create_fence(&vk::FenceCreateInfo::default(), None)
            .map_err(err)?;

        println!("ready {name}");
        let _ = std::io::stdout().flush();
        let end = Instant::now() + time;
        let mut result = Ok(());
        while Instant::now() < end && !STOP.load(Ordering::SeqCst) {
            let cmds = [cmd];
            let submit = [vk::SubmitInfo::default().command_buffers(&cmds)];
            if let Err(e) = device.queue_submit(queue, &submit, fence) {
                result = Err(e.to_string());
                break;
            }
            // One dispatch takes a fraction of a second; never wait forever.
            if let Err(e) = device.wait_for_fences(&[fence], true, 5_000_000_000) {
                result = Err(e.to_string());
                break;
            }
            let _ = device.reset_fences(&[fence]);
        }
        let _ = device.device_wait_idle();
        device.destroy_fence(fence, None);
        device.destroy_command_pool(commands, None);
        device.destroy_descriptor_pool(pool, None);
        device.destroy_pipeline(pipeline, None);
        device.destroy_pipeline_layout(layout, None);
        device.destroy_descriptor_set_layout(set_layout, None);
        device.destroy_shader_module(shader, None);
        device.destroy_buffer(buffer, None);
        device.free_memory(memory, None);
        result
    }
}
