//! The live particles as sprites in drawing order: shaded
//! (`shaders/particle_shade.wgsl`), lit (`shaders/particle_light.wgsl`) and
//! sorted back to front, all of them together, so effects that overlap blend
//! as they stand in the scene.

use bytemuck::{Pod, Zeroable};
use helio_core::cmd::CommandRecorder;
use helio_core::radix_sort::{RadixSort, RadixSortBinds, RADIX_SORT_BLOCK};
use helio_frame_api::lighting::sky;
use wgpu::{BufferUsages, ShaderStages};

use crate::bindings::{gpu_buffer, kernels, layout, storage, texture, uniform, Bound, Group};
use crate::sim::{SimInputs, Simulated, LIVE_ARGS_AT};

pub(crate) const SPRITE_BYTES: u64 = 64;
/// `Seen`'s bytes before its arguments.
const SEEN_ARGS_AT: u64 = 16;
/// Its arguments' bytes: the lighting dispatch, the sort's, the draw, the
/// texture feedback's draw.
const ARGS_BYTES: u64 = 64;
const LIGHT_ARGS_AT: u64 = 0;
const SORT_ARGS_AT: u64 = 12;
pub(crate) const DRAW_ARGS_AT: u64 = 24;
pub(crate) const FEEDBACK_ARGS_AT: u64 = 40;

// `particle_shade.wgsl`'s `SORT_BLOCK`.
const _: () = assert!(RADIX_SORT_BLOCK == 256);

/// `LightFrame`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct LightFrame {
    pub ambient: [f32; 4],
    pub size: [f32; 2],
    pub lights: u32,
    pub has_probes: u32,
}

/// Begins (`true`) or ends a named GPU timing scope, outside any pass.
pub(crate) type Scope<'a> = dyn FnMut(&mut CommandRecorder<'_>, &'static str, bool) + 'a;

/// The frame's lights and surroundings.
pub(crate) struct LightInputs<'a> {
    pub lights: &'a wgpu::Buffer,
    pub zbins: &'a wgpu::Buffer,
    pub shadow_matrices: &'a wgpu::Buffer,
    pub shadow_atlas: &'a wgpu::TextureView,
    pub static_shadow_atlas: &'a wgpu::TextureView,
    pub sky_frame: &'a wgpu::Buffer,
    pub sky_table: &'a wgpu::Buffer,
    pub gi_frame: &'a wgpu::Buffer,
    pub gi_probes: &'a wgpu::Buffer,
}

/// What stands in for the lights' and the surroundings' inputs a frame does
/// not have.
pub(crate) struct NoLight {
    pub lights: wgpu::Buffer,
    pub zbins: wgpu::Buffer,
    pub shadow_matrices: wgpu::Buffer,
    pub shadow_atlas: wgpu::TextureView,
    pub sky_frame: wgpu::Buffer,
    pub sky_table: wgpu::Buffer,
    pub gi_frame: wgpu::Buffer,
    pub gi_probes: wgpu::Buffer,
}

impl NoLight {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let zeros = |label, bytes, usage| gpu_buffer(device, label, bytes, usage);
        Self {
            lights: zeros(
                "Particles No Lights",
                std::mem::size_of::<helio_light_api::GpuLight>() as u64,
                BufferUsages::STORAGE,
            ),
            zbins: helio_light_api::zbin_stand_in(device),
            shadow_matrices: zeros("Particles No Shadows", 256, BufferUsages::STORAGE),
            shadow_atlas: device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("Particles No Shadow Atlas"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Depth32Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2Array),
                    ..Default::default()
                }),
            sky_frame: zeros(
                "Particles No Sky",
                sky::SKY_FRAME_BYTES,
                BufferUsages::UNIFORM,
            ),
            sky_table: zeros(
                "Particles No Sky Table",
                sky::SKY_TABLE_BYTES,
                BufferUsages::UNIFORM,
            ),
            gi_frame: zeros(
                "Particles No Probes Frame",
                helio_gi_api::FRAME_BYTES,
                BufferUsages::UNIFORM,
            ),
            gi_probes: zeros("Particles No Probes", 16, BufferUsages::STORAGE),
        }
    }
}

/// The buffers sized by the pool.
struct Sprites {
    capacity: u32,
    sprites: wgpu::Buffer,
    keys: [wgpu::Buffer; 2],
    order: [wgpu::Buffer; 2],
    textured: wgpu::Buffer,
    sort: RadixSortBinds,
}

/// The sprites, their light and their order.
pub(crate) struct Shading {
    layout: wgpu::BindGroupLayout,
    begin: wgpu::ComputePipeline,
    shade: wgpu::ComputePipeline,
    finish: wgpu::ComputePipeline,
    light_layout: wgpu::BindGroupLayout,
    light: wgpu::ComputePipeline,
    sort: RadixSort,
    shadow_sampler: wgpu::Sampler,
    pub none: NoLight,
    groups: [Group; 2],
    light_group: Group,
    light_frame: wgpu::Buffer,
    /// WGSL `Seen`.
    pub seen: wgpu::Buffer,
    sort_frame: wgpu::Buffer,
    args: wgpu::Buffer,
    sprites: Sprites,
}

impl Shading {
    /// The lighting's snippets.
    pub(crate) fn light_snippets() -> Vec<helio_core::shader::ShaderSnippet> {
        vec![
            helio_light_api::LIGHT_LIST_SNIPPET,
            helio_light_api::LIGHT_ZBINS_SNIPPET,
            helio_light_api::SHADOW_ATLAS_SNIPPET,
            helio_light_api::SHADOW_LOOKUP_SNIPPET,
            helio_light_api::SHADOW_VISIBILITY_SNIPPET,
            sky::SKY_SNIPPET,
            sky::SKY_TABLE_SNIPPET,
            sky::SURFACE_AMBIENT_SNIPPET,
            helio_gi_api::GI_COMMON_SNIPPET,
            helio_gi_api::GI_SAMPLE_SNIPPET,
            crate::PARTICLE_TYPES_SNIPPET,
        ]
    }

    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let compute = |ty| (ShaderStages::COMPUTE, ty);
        let (read, write) = (storage(true), storage(false));
        let shade_layout = layout(
            device,
            "Particle Shading",
            &[
                read, read, read, read, read, read, read, read, write, write, write, write, write,
                write,
            ]
            .map(compute),
        );
        let module = helio_core::shader::module_with(
            device,
            "Particle Shading",
            helio_core::include_wgsl!("../shaders/particle_shade.wgsl"),
            &[crate::PARTICLE_TYPES_SNIPPET],
        );
        let [begin, shade, finish] = kernels(
            device,
            "Particles",
            &shade_layout,
            &module,
            ["cs_shade_begin", "cs_shade", "cs_shade_args"],
        );
        let depth_array = texture(
            wgpu::TextureSampleType::Depth,
            wgpu::TextureViewDimension::D2Array,
        );
        let light_layout = layout(
            device,
            "Particle Lighting",
            &[
                read,
                uniform(),
                read,
                write,
                read,
                read,
                read,
                depth_array,
                depth_array,
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                uniform(),
                uniform(),
                uniform(),
                read,
            ]
            .map(compute),
        );
        let module = helio_core::shader::module_with(
            device,
            "Particle Lighting",
            helio_core::include_wgsl!("../shaders/particle_light.wgsl"),
            &Self::light_snippets(),
        );
        let [light] = kernels(device, "Particles", &light_layout, &module, ["cs_light"]);
        let sort = RadixSort::new(device);
        let sort_frame = gpu_buffer(device, "Particles Sort Count", 8, BufferUsages::STORAGE);
        let sprites = Sprites::new(device, &sort, &sort_frame, 1);
        Self {
            layout: shade_layout,
            begin,
            shade,
            finish,
            light_layout,
            light,
            sort,
            shadow_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("Particle Shadows"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                compare: Some(wgpu::CompareFunction::LessEqual),
                ..Default::default()
            }),
            none: NoLight::new(device),
            groups: Default::default(),
            light_group: Group::default(),
            light_frame: gpu_buffer(
                device,
                "Particles Light Frame",
                std::mem::size_of::<LightFrame>() as u64,
                BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            ),
            seen: gpu_buffer(
                device,
                "Particles Seen",
                SEEN_ARGS_AT + ARGS_BYTES,
                BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            ),
            sort_frame,
            args: gpu_buffer(
                device,
                "Particles Seen Arguments",
                ARGS_BYTES,
                BufferUsages::INDIRECT | BufferUsages::COPY_DST,
            ),
            sprites,
        }
    }

    /// Room for `capacity` sprites.
    pub(crate) fn set_capacity(&mut self, device: &wgpu::Device, capacity: u32) {
        if self.sprites.capacity != capacity {
            self.sprites = Sprites::new(device, &self.sort, &self.sort_frame, capacity);
            for group in &mut self.groups {
                group.clear();
            }
            self.light_group.clear();
        }
    }

    /// Shades the live particles, and lights and orders those in view.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cmds: &mut CommandRecorder<'_>,
        camera: &wgpu::Buffer,
        rows: &SimInputs<'_>,
        particles: Simulated<'_>,
        lights: LightInputs<'_>,
        light_frame: LightFrame,
        scope: &mut Scope<'_>,
    ) {
        queue.write_buffer(&self.light_frame, 0, bytemuck::bytes_of(&light_frame));
        let sprites = &self.sprites;
        let group = self.groups[particles.turn].of(
            device,
            "Particle Shading",
            &self.layout,
            &[
                Bound::from(camera),
                rows.instances.into(),
                rows.effects.into(),
                rows.emitters.into(),
                particles.links.into(),
                particles.pool.into(),
                particles.particles.into(),
                particles.live.into(),
                (&sprites.sprites).into(),
                (&sprites.keys[0]).into(),
                (&sprites.order[0]).into(),
                (&self.seen).into(),
                (&self.sort_frame).into(),
                (&sprites.textured).into(),
            ],
        );
        scope(cmds, "Particles: shade", true);
        {
            let mut pass = cmds.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Particles Shade"),
                timestamp_writes: None,
            });
            pass.set_bind_group(0, group, &[]);
            pass.set_pipeline(&self.begin);
            pass.dispatch_workgroups(1, 1, 1);
            pass.set_pipeline(&self.shade);
            pass.dispatch_workgroups_indirect(particles.args, LIVE_ARGS_AT);
            pass.set_pipeline(&self.finish);
            pass.dispatch_workgroups(1, 1, 1);
        }
        cmds.copy_buffer_to_buffer(&self.seen, SEEN_ARGS_AT, &self.args, 0, ARGS_BYTES);
        scope(cmds, "Particles: shade", false);
        let group = self.light_group.of(
            device,
            "Particle Lighting",
            &self.light_layout,
            &[
                Bound::from(camera),
                (&self.light_frame).into(),
                (&self.seen).into(),
                (&sprites.sprites).into(),
                lights.lights.into(),
                lights.zbins.into(),
                lights.shadow_matrices.into(),
                lights.shadow_atlas.into(),
                lights.static_shadow_atlas.into(),
                (&self.shadow_sampler).into(),
                lights.sky_frame.into(),
                lights.sky_table.into(),
                lights.gi_frame.into(),
                lights.gi_probes.into(),
            ],
        );
        scope(cmds, "Particles: light", true);
        {
            let mut pass = cmds.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Particles Light"),
                timestamp_writes: None,
            });
            pass.set_bind_group(0, group, &[]);
            pass.set_pipeline(&self.light);
            pass.dispatch_workgroups_indirect(&self.args, LIGHT_ARGS_AT);
        }
        scope(cmds, "Particles: light", false);
        scope(cmds, "Particles: sort", true);
        {
            let mut pass = cmds.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Particles Sort"),
                timestamp_writes: None,
            });
            self.sort
                .record(&mut pass, &self.sprites.sort, &self.args, SORT_ARGS_AT);
        }
        scope(cmds, "Particles: sort", false);
    }

    /// The sprites and their order, back to front.
    pub(crate) fn sprites(&self) -> DrawnSprites {
        DrawnSprites {
            sprites: self.sprites.sprites.clone(),
            order: self.sprites.order[0].clone(),
            textured: self.sprites.textured.clone(),
            args: self.args.clone(),
        }
    }
}

/// What a frame's sprites are drawn from: all of them back to front with the
/// arguments at [`DRAW_ARGS_AT`] of `args`, those with an image of the
/// project's with the arguments at [`FEEDBACK_ARGS_AT`].
#[derive(Clone, PartialEq)]
pub(crate) struct DrawnSprites {
    pub sprites: wgpu::Buffer,
    pub order: wgpu::Buffer,
    pub textured: wgpu::Buffer,
    pub args: wgpu::Buffer,
}

impl Sprites {
    fn new(
        device: &wgpu::Device,
        sort: &RadixSort,
        sort_frame: &wgpu::Buffer,
        capacity: u32,
    ) -> Self {
        let of = |label, bytes: u64| {
            gpu_buffer(
                device,
                label,
                u64::from(capacity) * bytes,
                BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            )
        };
        let keys = [of("Particle Keys", 4), of("Particle Keys Scratch", 4)];
        let order = [of("Particle Order", 4), of("Particle Order Scratch", 4)];
        let sort = sort.bind(
            device,
            sort_frame,
            [&keys[0], &keys[1]],
            [&order[0], &order[1]],
            capacity,
        );
        Self {
            capacity,
            sprites: of("Particle Sprites", SPRITE_BYTES),
            keys,
            order,
            textured: of("Particle Textured Sprites", 4),
            sort,
        }
    }
}
