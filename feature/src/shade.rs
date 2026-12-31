//! The live particles as sprites in drawing order: shaded
//! (`shaders/particle_shade.wgsl`), lit (`shaders/particle_light.wgsl`) and
//! sorted back to front, all of them together, so effects that overlap blend
//! as they stand in the scene, those that portals show among them.

use bytemuck::{Pod, Zeroable};
use helio_core::cmd::CommandRecorder;
use helio_core::radix_sort::{RadixSort, RadixSortBinds, RADIX_SORT_BLOCK};
use helio_frame_api::lighting::sky;
use helio_mesh_api::{OccluderAlpha, RayOccluders};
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

/// The shading's snippets.
pub(crate) const SHADE_SNIPPETS: [helio_core::shader::ShaderSnippet; 5] = [
    helio_portal_api::PORTAL_CHAIN_SNIPPET,
    crate::PARTICLE_TYPES_SNIPPET,
    helio_frame_api::wind::SNIPPET,
    helio_frame_api::shelter::SNIPPET,
    helio_core::wgsl_snippet!("//!use particle_fall", "../shaders/particle_fall.wgsl"),
];

/// What falls in a frame ([`crate::fall`]), and what it is blown and stopped
/// by.
pub(crate) struct FallInputs<'a> {
    pub step: crate::fall::FallStep,
    pub wind: &'a wgpu::Buffer,
    pub shelter: &'a wgpu::Buffer,
    pub shelter_map: &'a wgpu::TextureView,
}

/// The live portal chains the particles show through: what each can show
/// (`helio_portal_api::PORTAL_CHAIN_VOLUMES`), and how many. The frame's
/// cameras are then the chains' too (`helio_portal_api::PORTAL_VIEWS`).
pub(crate) struct Through<'a> {
    pub volumes: &'a wgpu::Buffer,
    pub chains: u32,
}

/// Begins (`true`) or ends a named GPU timing scope, outside any pass.
pub(crate) type Scope<'a> = dyn FnMut(&mut CommandRecorder<'_>, &'static str, bool) + 'a;

/// The frame's lights and surroundings.
pub(crate) struct LightInputs<'a> {
    pub lights: &'a wgpu::Buffer,
    pub zbins: &'a wgpu::Buffer,
    pub sky_frame: &'a wgpu::Buffer,
    pub sky_table: &'a wgpu::Buffer,
    pub gi_frame: &'a wgpu::Buffer,
    pub gi_probes: &'a wgpu::Buffer,
    pub shadows: Shadows<'a>,
}

/// What cuts the lights: the one of the two the [`Shading`] was made for.
pub(crate) enum Shadows<'a> {
    /// The frame's shadow maps ([`Shading::new`]).
    Maps {
        matrices: &'a wgpu::Buffer,
        atlas: &'a wgpu::TextureView,
        static_atlas: &'a wgpu::TextureView,
    },
    /// Its meshes ([`Shading::traced`]): [`RayOccluders::bind_group`].
    Rays(&'a wgpu::BindGroup),
}

/// The bind group of what the lights' rays meet.
const OCCLUDERS_GROUP: u32 = 1;

/// `reaches` from the shadow maps, and by rays.
const MAPS_SNIPPET: helio_core::shader::ShaderSnippet = helio_core::wgsl_snippet!(
    "//!use particle_light_reach",
    "../shaders/particle_light_maps.wgsl"
);
const RAYS_SNIPPET: helio_core::shader::ShaderSnippet = helio_core::wgsl_snippet!(
    "//!use particle_light_reach",
    "../shaders/particle_light_rays.wgsl"
);

/// The lighting with its shadows traced ([`Shading::traced_light_snippets`]):
/// the one lighting shader, declaring what the rays meet, on a device whose
/// material textures are bound as `binding`.
pub(crate) fn traced_light_source(binding: helio_mats::MaterialBindingConfig) -> String {
    format!(
        "enable wgpu_ray_query;\n{}//!use light_rays\n{}\n{}",
        helio_mats::vg_alpha::module_header(binding),
        RayOccluders::bindings_wgsl(binding, OccluderAlpha::OwnTable, OCCLUDERS_GROUP),
        include_str!("../shaders/particle_light.wgsl"),
    )
}

/// What stands in for the lights' and the surroundings' inputs a frame does
/// not have.
pub(crate) struct NoLight {
    pub zbins: wgpu::Buffer,
    pub sky_frame: wgpu::Buffer,
    pub sky_table: wgpu::Buffer,
    pub gi_frame: wgpu::Buffer,
    pub gi_probes: wgpu::Buffer,
}

impl NoLight {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let zeros = |label, bytes, usage| gpu_buffer(device, label, bytes, usage);
        Self {
            zbins: helio_light_api::zbin_stand_in(device),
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
    /// `cs_shade_through`.
    through: wgpu::ComputePipeline,
    chain_count: wgpu::Buffer,
    no_volumes: wgpu::Buffer,
    finish: wgpu::ComputePipeline,
    fall_layout: wgpu::BindGroupLayout,
    /// `cs_fall` and `cs_splash`.
    fall: [wgpu::ComputePipeline; 2],
    fall_group: Group,
    fall_frame: wgpu::Buffer,
    light_layout: wgpu::BindGroupLayout,
    light: wgpu::ComputePipeline,
    sort: RadixSort,
    /// What the lights' rays meet, where they are traced ([`Self::traced`]);
    /// without, the shadow maps cut them.
    pub occluders: Option<Box<RayOccluders>>,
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
    /// The lighting's snippets, its lights cut by the shadow maps.
    pub(crate) fn light_snippets() -> Vec<helio_core::shader::ShaderSnippet> {
        let mut snippets = Self::unshadowed_snippets();
        snippets.extend([
            helio_light_api::SHADOW_ATLAS_SNIPPET,
            helio_light_api::SHADOW_LOOKUP_SNIPPET,
            helio_light_api::SHADOW_VISIBILITY_SNIPPET,
            MAPS_SNIPPET,
        ]);
        snippets
    }

    /// The snippets of [`traced_light_source`].
    pub(crate) fn traced_light_snippets() -> Vec<helio_core::shader::ShaderSnippet> {
        let mut snippets = Self::unshadowed_snippets();
        snippets.extend(helio_mesh_api::RAY_OCCLUDER_SNIPPETS);
        snippets.extend([
            helio_frame_api::rays::stream::SNIPPET,
            helio_light_api::LIGHT_RAY_SNIPPET,
            RAYS_SNIPPET,
        ]);
        snippets
    }

    fn unshadowed_snippets() -> Vec<helio_core::shader::ShaderSnippet> {
        vec![
            helio_light_api::LIGHT_LIST_SNIPPET,
            helio_light_api::LIGHT_ZBINS_SNIPPET,
            sky::SKY_SNIPPET,
            sky::SKY_TABLE_SNIPPET,
            sky::SURFACE_AMBIENT_SNIPPET,
            helio_gi_api::GI_COMMON_SNIPPET,
            helio_gi_api::GI_SAMPLE_SNIPPET,
            crate::PARTICLE_TYPES_SNIPPET,
        ]
    }

    /// Its lights are cut by the shadow maps the frame publishes.
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        Self::build(device, None)
    }

    /// Its lights are cut by rays against the frame's meshes, for a graph that
    /// draws no shadow maps (`helio_light_api::shadows_traced`). The device has
    /// ray queries.
    pub(crate) fn traced(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let occluders = RayOccluders::new(
            device,
            queue,
            ShaderStages::COMPUTE,
            OccluderAlpha::OwnTable,
        );
        Self::build(device, Some(Box::new(occluders)))
    }

    fn build(device: &wgpu::Device, occluders: Option<Box<RayOccluders>>) -> Self {
        let compute = |ty| (ShaderStages::COMPUTE, ty);
        let (read, write) = (storage(true), storage(false));
        let shade_layout = layout(
            device,
            "Particle Shading",
            &[
                read,
                read,
                read,
                read,
                read,
                read,
                read,
                read,
                write,
                write,
                write,
                write,
                write,
                write,
                read,
                uniform(),
            ]
            .map(compute),
        );
        let module = helio_core::shader::module_with(
            device,
            "Particle Shading",
            helio_core::include_wgsl!("../shaders/particle_shade.wgsl"),
            &SHADE_SNIPPETS,
        );
        let [begin, shade, through, finish] = kernels(
            device,
            "Particles",
            &[&shade_layout],
            &module,
            [
                "cs_shade_begin",
                "cs_shade",
                "cs_shade_through",
                "cs_shade_args",
            ],
        );
        let heights = texture(
            wgpu::TextureSampleType::Float { filterable: false },
            wgpu::TextureViewDimension::D2,
        );
        let fall_layout = layout(
            device,
            "Particle Fall",
            &[uniform(), uniform(), uniform(), heights].map(compute),
        );
        let fall = kernels(
            device,
            "Particles",
            &[&shade_layout, &fall_layout],
            &module,
            ["cs_fall", "cs_splash"],
        );
        let depth_array = texture(
            wgpu::TextureSampleType::Depth,
            wgpu::TextureViewDimension::D2Array,
        );
        let mut light_types = vec![
            read,
            uniform(),
            read,
            write,
            read,
            read,
            uniform(),
            uniform(),
            uniform(),
            read,
        ];
        if occluders.is_none() {
            light_types.extend([
                read,
                depth_array,
                depth_array,
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
            ]);
        }
        let light_types: Vec<_> = light_types.into_iter().map(compute).collect();
        let light_layout = layout(device, "Particle Lighting", &light_types);
        let label = "Particle Lighting";
        let module = match &occluders {
            None => helio_core::shader::module_with(
                device,
                label,
                helio_core::include_wgsl!("../shaders/particle_light.wgsl"),
                &Self::light_snippets(),
            ),
            Some(_) => helio_core::shader::module_with(
                device,
                label,
                &traced_light_source(helio_mats::MaterialBindingConfig::for_device(device)),
                &Self::traced_light_snippets(),
            ),
        };
        let mut light_layouts = vec![&light_layout];
        light_layouts.extend(occluders.as_ref().map(|rays| rays.layout()));
        let [light] = kernels(device, "Particles", &light_layouts, &module, ["cs_light"]);
        let sort = RadixSort::new(device);
        let sort_frame = gpu_buffer(device, "Particles Sort Count", 8, BufferUsages::STORAGE);
        let sprites = Sprites::new(device, &sort, &sort_frame, 1);
        Self {
            layout: shade_layout,
            begin,
            shade,
            through,
            chain_count: gpu_buffer(
                device,
                "Particles Portal Chains",
                16,
                BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            ),
            no_volumes: gpu_buffer(
                device,
                "Particles No Portals",
                std::mem::size_of::<helio_portal_api::GpuPortalVolume>() as u64,
                BufferUsages::STORAGE,
            ),
            finish,
            fall_layout,
            fall,
            fall_group: Group::default(),
            fall_frame: gpu_buffer(
                device,
                "Particles Fall",
                std::mem::size_of::<crate::fall::FallFrame>() as u64,
                BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            ),
            light_layout,
            light,
            sort,
            occluders,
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

    /// Shades the live particles and what falls, and lights and orders those in
    /// view.
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn record(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cmds: &mut CommandRecorder<'_>,
        camera: &wgpu::Buffer,
        rows: &SimInputs<'_>,
        particles: Simulated<'_>,
        fall: Option<FallInputs<'_>>,
        through: Option<Through<'_>>,
        lights: LightInputs<'_>,
        light_frame: LightFrame,
        scope: &mut Scope<'_>,
    ) {
        queue.write_buffer(&self.light_frame, 0, bytemuck::bytes_of(&light_frame));
        let sprites = &self.sprites;
        let through = through.filter(|through| through.chains > 0);
        if let Some(through) = &through {
            let count = [through.chains, 0, 0, 0];
            queue.write_buffer(&self.chain_count, 0, bytemuck::bytes_of(&count));
        }
        let volumes = through
            .as_ref()
            .map_or(&self.no_volumes, |through| through.volumes);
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
                volumes.into(),
                (&self.chain_count).into(),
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
            if !particles.is_empty {
                pass.set_pipeline(&self.shade);
                pass.dispatch_workgroups_indirect(particles.args, LIVE_ARGS_AT);
            }
            if let Some(fall) = fall {
                let frame = bytemuck::bytes_of(&fall.step.frame);
                queue.write_buffer(&self.fall_frame, 0, frame);
                let group = self.fall_group.of(
                    device,
                    "Particle Fall",
                    &self.fall_layout,
                    &[
                        Bound::from(&self.fall_frame),
                        fall.wind.into(),
                        fall.shelter.into(),
                        fall.shelter_map.into(),
                    ],
                );
                pass.set_bind_group(1, group, &[]);
                for (kernel, groups) in self.fall.iter().zip(fall.step.groups) {
                    pass.set_pipeline(kernel);
                    pass.dispatch_workgroups(groups, 1, 1);
                }
            }
            // Last: where there is no room for all, those are left out.
            if through.is_some() && !particles.is_empty {
                pass.set_pipeline(&self.through);
                pass.dispatch_workgroups_indirect(particles.args, LIVE_ARGS_AT);
            }
            pass.set_pipeline(&self.finish);
            pass.dispatch_workgroups(1, 1, 1);
        }
        cmds.copy_buffer_to_buffer(&self.seen, SEEN_ARGS_AT, &self.args, 0, ARGS_BYTES);
        scope(cmds, "Particles: shade", false);
        let mut bound = vec![
            Bound::from(camera),
            (&self.light_frame).into(),
            (&self.seen).into(),
            (&sprites.sprites).into(),
            lights.lights.into(),
            lights.zbins.into(),
            lights.sky_frame.into(),
            lights.sky_table.into(),
            lights.gi_frame.into(),
            lights.gi_probes.into(),
        ];
        if let Shadows::Maps {
            matrices,
            atlas,
            static_atlas,
        } = lights.shadows
        {
            bound.extend([
                matrices.into(),
                atlas.into(),
                static_atlas.into(),
                (&self.shadow_sampler).into(),
            ]);
        }
        let group = self
            .light_group
            .of(device, "Particle Lighting", &self.light_layout, &bound);
        scope(cmds, "Particles: light", true);
        {
            let mut pass = cmds.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Particles Light"),
                timestamp_writes: None,
            });
            pass.set_bind_group(0, group, &[]);
            if let Shadows::Rays(occluders) = lights.shadows {
                pass.set_bind_group(OCCLUDERS_GROUP, occluders, &[]);
            }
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

    /// The sprites and their order, back to front, as `cameras` (what they
    /// were recorded with) see them.
    pub(crate) fn sprites(&self, cameras: &wgpu::Buffer) -> DrawnSprites {
        DrawnSprites {
            cameras: cameras.clone(),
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
    pub cameras: wgpu::Buffer,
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
