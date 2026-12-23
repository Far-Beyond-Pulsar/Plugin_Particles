//! Corona: the particles of every effect in the scene, simulated, lit, sorted
//! and drawn on the GPU.
//!
//! A frame, all of it recorded once by [`CoronaPass`]:
//! 1. **simulate** (`sim.rs`): live particles age, move and collide; each
//!    emitter spawns what its rate, its bursts and its component's scripts
//!    ask for. A step costs what is alive.
//! 2. **shade** (`shade.rs`): each live particle in view becomes a sprite
//!    (size, colour, picture at its age), takes the scene's light, and all of
//!    them are sorted back to front together.
//! 3. **draw** (`draw.rs`): one indirect draw over the scene colour, soft
//!    where it meets the scene, seen through the medium in front of it.
//!
//! # What it reads
//!
//! The placed components ([`CORONA_EMITTERS`], packed by the plugin's row
//! join), each with the emitters of its effect ([`PARTICLE_EMITTERS_BUFFER`]:
//! interned, so a hundred torches share their rows). The CPU knows neither
//! how many are placed nor how many particles live.
//!
//! # One pool
//!
//! Every emitter spawns from one pool of particles ([`ParticleSettings`])
//! through a list of the free ones, so nothing is divided up front and an
//! emitter's limit costs nothing until it is reached. A particle names its
//! component's row and generation; when that component is gone, disabled or
//! hidden, its particles return to the pool.
//!
//! What a component leaves behind (its clocks, its position a step ago, how
//! many of its scripts' bursts have been played) is kept by its scene row and
//! outlives the pass's idle spells: showing an emitter again, or editing it,
//! never plays an old burst a second time.

#[cfg(feature = "gpu")]
pub mod atlas;
#[cfg(feature = "gpu")]
mod bindings;
#[cfg(feature = "gpu")]
mod draw;
#[cfg(feature = "gpu")]
pub mod feature;
#[cfg(feature = "gpu")]
mod feedback;
mod gpu_types;
#[cfg(feature = "gpu")]
pub mod scene_rows;
#[cfg(feature = "gpu")]
mod settings;
#[cfg(feature = "gpu")]
mod shade;
#[cfg(test)]
mod shader_tests;
mod sheet;
#[cfg(feature = "gpu")]
mod sim;
#[cfg(test)]
mod sim_tests;

#[cfg(feature = "gpu")]
pub use feature::CoronaFeature;
#[cfg(feature = "gpu")]
pub use feedback::ParticleFeedbackPass;
pub use gpu_types::*;
#[cfg(feature = "gpu")]
pub use settings::{ParticleSettings, PARTICLES};
pub use sheet::{SHEET_COLUMNS, SHEET_ROWS, SPRITES};

#[cfg(feature = "gpu")]
use helio_core::graph::{ResourceBuilder, ResourceSize};
#[cfg(feature = "gpu")]
use helio_core::{PassContext, PrepareContext, RenderPass, ResourceKey, Result as HelioResult};
#[cfg(feature = "gpu")]
use helio_frame_api::lighting::sky;
#[cfg(feature = "gpu")]
use helio_frame_api::{color, gbuffer, media};
#[cfg(feature = "gpu")]
use pulsar_scenedb::gpu::BufferKey;

#[cfg(feature = "gpu")]
use bindings::gpu_buffer;
#[cfg(feature = "gpu")]
use draw::{DrawInputs, DrawTarget, SpriteDraw};
#[cfg(feature = "gpu")]
use feedback::SharedSprites;
#[cfg(feature = "gpu")]
use shade::{LightFrame, LightInputs, Shading, Shadows};
#[cfg(feature = "gpu")]
use sim::{SimFrame, SimInputs, Simulation};

/// The particle rows and helpers the pass's programs share.
#[cfg(feature = "gpu")]
pub(crate) const PARTICLE_TYPES_SNIPPET: helio_core::shader::ShaderSnippet =
    helio_core::wgsl_snippet!("//!use particle_types", "../shaders/particle_types.wgsl");

/// `color::REACTIVE_MASK`'s format.
#[cfg(feature = "gpu")]
pub(crate) const REACTIVE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// The scene's rows the pass reads.
#[cfg(feature = "gpu")]
pub(crate) const SCENE_BUFFERS: &[&str] = &[
    CORONA_EMITTERS.name(),
    PARTICLE_COLLIDERS.name(),
    PARTICLE_EMITTERS_BUFFER,
    PARTICLE_EMITTERS_HANDLES,
    helio_light_api::LIGHT_LIST,
];

/// Where a build of the pass stands with the script bursts already asked for.
#[cfg(feature = "gpu")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Joining {
    /// No scene asked it yet.
    Unasked,
    /// Its first frame.
    First,
    Joined,
}

/// The particles (see the module).
#[cfg(feature = "gpu")]
pub struct CoronaPass {
    settings: ParticleSettings,
    simulation: Simulation,
    shading: Shading,
    draw: SpriteDraw,
    /// The scene colour the sprites are drawn over, and what it aliases.
    color: &'static str,
    alias: Option<&'static str>,
    media: Option<media::MediaResources>,
    /// The frame resolves temporally: sprites raise the reactive mask.
    reactive: bool,
    /// This frame's first writer of the mask: allocates and clears it.
    mask_first: bool,
    /// What the texture feedback pass draws.
    shared: SharedSprites,
    textures: helio_mats::MaterialStandIn,
    no_colliders: wgpu::Buffer,
    joining: Joining,
    /// Seconds of the frame, and in all.
    dt: f32,
    time: f32,
    /// The world origin the live particles' positions are relative to, and
    /// how far the frame's moved from it that no step has applied yet. Moves
    /// gather while the pass is idle, so a particle never misses one.
    origin: glam::DVec3,
    pending_shift: glam::DVec3,
}

/// What a frame graph gives the pass when it is built.
#[cfg(feature = "gpu")]
pub(crate) struct CoronaBuild {
    pub format: wgpu::TextureFormat,
    pub color: &'static str,
    pub alias: Option<&'static str>,
    pub media: Option<media::MediaResources>,
    pub reactive: bool,
    /// Whether the graph draws no shadow maps and has rays instead
    /// (`helio_light_api::shadows_traced`).
    pub traced: bool,
    pub settings: ParticleSettings,
    pub shared: SharedSprites,
}

#[cfg(feature = "gpu")]
impl CoronaPass {
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue, build: CoronaBuild) -> Self {
        Self {
            settings: build.settings,
            simulation: Simulation::new(device),
            shading: if build.traced {
                Shading::traced(device, queue)
            } else {
                Shading::new(device)
            },
            draw: SpriteDraw::new(
                device,
                queue,
                DrawTarget::Scene {
                    format: build.format,
                    reactive: build.reactive,
                },
            ),
            color: build.color,
            alias: build.alias,
            media: build.media,
            reactive: build.reactive,
            mask_first: true,
            shared: build.shared,
            textures: helio_mats::MaterialStandIn::new(device, queue),
            no_colliders: gpu_buffer(
                device,
                "Particles No Colliders",
                u64::from(helio_frame_api::collision::PLACED_WORDS) * 4,
                wgpu::BufferUsages::STORAGE,
            ),
            joining: Joining::Unasked,
            dt: 0.0,
            time: 0.0,
            origin: glam::DVec3::ZERO,
            pending_shift: glam::DVec3::ZERO,
        }
    }

    fn set_capacity(&mut self, device: &wgpu::Device, capacity: u32) {
        self.simulation.set_capacity(device, capacity);
        self.shading.set_capacity(device, capacity);
    }

    /// Records the step, the sprites and their draw.
    fn record(&mut self, ctx: &mut PassContext, rows: &SimInputs<'_>) {
        let (device, queue, registry) = (ctx.device, ctx.queue, ctx.registry);
        let camera = ctx.camera;
        let step = SimFrame {
            dt: self.dt,
            origin_shift: self.pending_shift.as_vec3().to_array(),
            time: self.time,
            ..bytemuck::Zeroable::zeroed()
        };
        let mut cmds = ctx.graphics_cmds();
        ctx.begin_gpu_scope(&mut cmds, "Particles: simulate");
        self.simulation.step(device, queue, &mut cmds, rows, step);
        ctx.end_gpu_scope(&mut cmds, "Particles: simulate");
        self.pending_shift = glam::DVec3::ZERO;

        let none = &self.shading.none;
        let lights = ctx
            .scene_buffers
            .get(helio_light_api::SCENE_LIGHTS.key())
            .map(|handle| &handle.buffer);
        let zbins = registry.get::<helio_light_api::LightZBinGrid<'_>>(ResourceKey::new(
            helio_light_api::LIGHT_ZBINS,
        ));
        let atlas = |name| {
            registry
                .get::<&wgpu::TextureView>(ResourceKey::new(name))
                .cloned()
                .unwrap_or_else(|| none.shadow_atlas.clone())
        };
        let buffer = |name, absent: &wgpu::Buffer| {
            registry
                .get::<&wgpu::Buffer>(ResourceKey::new(name))
                .unwrap_or(absent)
                .clone()
        };
        let probes = registry
            .buffer_binding(helio_gi_api::GI_FRAME)
            .zip(registry.buffer_binding(helio_gi_api::GI_PROBES));
        let (gi_frame, gi_probes) = probes.unwrap_or((&none.gi_frame, &none.gi_probes));
        let ambient = registry
            .get::<helio_core::RenderEnvironment<'_>>(
                helio_core::resource_keys::render_environment(),
            )
            .map_or([0.0; 3], |e| {
                e.ambient_color.map(|c| c * e.ambient_intensity)
            });
        let light_frame = LightFrame {
            ambient: [ambient[0], ambient[1], ambient[2], 0.0],
            size: [ctx.width as f32, ctx.height as f32],
            lights: lights.map_or(0, |buffer| {
                (buffer.size() / std::mem::size_of::<helio_light_api::GpuLight>() as u64) as u32
            }),
            has_probes: u32::from(probes.is_some()),
        };
        let (lights, zbins) = (
            lights.unwrap_or(&none.lights).clone(),
            zbins.map_or(&none.zbins, |z| z.data).clone(),
        );
        let shadow_matrices = registry
            .get::<helio_light_api::ShadowMatricesFrameData<'_>>(helio_light_api::shadow_matrices())
            .map_or(&none.shadow_matrices, |s| s.shadow_matrices)
            .clone();
        let (sky_frame, sky_table) = (
            buffer(sky::SKY_FRAME, &none.sky_frame),
            buffer(sky::SKY_TABLE, &none.sky_table),
        );
        let (shadow_atlas, static_shadow_atlas) = (
            atlas(helio_light_api::SHADOW_ATLAS),
            atlas(helio_light_api::STATIC_SHADOW_ATLAS),
        );
        let (gi_frame, gi_probes) = (gi_frame.clone(), gi_probes.clone());
        let occluders = self
            .shading
            .occluders
            .as_ref()
            .map(|rays| rays.bind_group(ctx));
        self.shading.record(
            device,
            queue,
            &mut cmds,
            camera,
            rows,
            self.simulation.result(),
            LightInputs {
                lights: &lights,
                zbins: &zbins,
                sky_frame: &sky_frame,
                sky_table: &sky_table,
                gi_frame: &gi_frame,
                gi_probes: &gi_probes,
                shadows: match &occluders {
                    Some(meshes) => Shadows::Rays(meshes),
                    None => Shadows::Maps {
                        matrices: &shadow_matrices,
                        atlas: &shadow_atlas,
                        static_atlas: &static_shadow_atlas,
                    },
                },
            },
            light_frame,
            &mut |cmds, name, begins| {
                if begins {
                    ctx.begin_gpu_scope(cmds, name);
                } else {
                    ctx.end_gpu_scope(cmds, name);
                }
            },
        );

        let sprites = self.shading.sprites();
        let view = |name| registry.get::<&wgpu::TextureView>(ResourceKey::new(name));
        let target = view(self.color).unwrap_or(ctx.target);
        let mask = self
            .reactive
            .then(|| view(color::REACTIVE_MASK).expect("the graph gives the mask it declares"));
        let attachment = |view, load| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })
        };
        let mask_load = if self.mask_first {
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
        } else {
            wgpu::LoadOp::Load
        };
        let attachments = [
            attachment(target, wgpu::LoadOp::Load),
            mask.and_then(|mask| attachment(mask, mask_load)),
        ];
        ctx.begin_gpu_scope(&mut cmds, "Particles: draw");
        let mut pass = cmds.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Particles"),
            color_attachments: &attachments[..1 + usize::from(mask.is_some())],
            // Read-only: the sprites are softened against it too.
            depth_stencil_attachment: Some(helio_mats::feedback::depth_attachment(ctx.depth)),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        self.draw.record(
            device,
            &mut pass,
            &sprites,
            &DrawInputs {
                camera,
                depth: ctx.depth,
                medium: self.media.and_then(|m| {
                    Some((
                        view(m.grid)?,
                        registry.get::<&wgpu::Buffer>(ResourceKey::new(m.parameters))?,
                    ))
                }),
                textures: registry
                    .get::<helio_mats::MaterialTextureBindings<'_>>(helio_mats::material_textures())
                    .unwrap_or_else(|| self.textures.textures()),
            },
        );
        drop(pass);
        ctx.end_gpu_scope(&mut cmds, "Particles: draw");
        self.shared.publish(Some(sprites));
    }
}

#[cfg(feature = "gpu")]
impl RenderPass for CoronaPass {
    fn name(&self) -> &'static str {
        "Corona"
    }

    fn scene_buffers(&self) -> &'static [&'static str] {
        if self.shading.occluders.is_none() {
            return SCENE_BUFFERS;
        }
        let pools = helio_mesh_api::RayOccluders::SCENE_BUFFERS;
        helio_frame_api::static_names(&[SCENE_BUFFERS, &pools].concat())
    }

    /// A member while a component is placed. A pass built while its scene was
    /// already playing (the graph was made again) also joins the first frame
    /// it is asked for: the rows' counts of script bursts are then history,
    /// which it takes note of instead of playing it.
    fn is_member(&mut self, scene: &mut helio_core::SceneContent<'_>) -> bool {
        let holds = scene.holds_rows(CORONA_EMITTERS.name());
        let Some(buffers) = scene.scene_buffers() else {
            return holds;
        };
        self.joining = match self.joining {
            Joining::Unasked if buffers.get(CORONA_EMITTERS.key()).is_some() => Joining::First,
            Joining::First => Joining::First,
            _ => Joining::Joined,
        };
        holds || self.joining == Joining::First
    }

    fn on_leave(&mut self, device: &wgpu::Device) {
        // The pool comes back, empty, when components do.
        self.set_capacity(device, 1);
        self.shared.publish(None);
    }

    fn on_schedule(&mut self, written_before: &dyn Fn(&str) -> bool) {
        self.mask_first = !written_before(color::REACTIVE_MASK);
    }

    fn reads(&self) -> &'static [&'static str] {
        let mut reads = vec![self.color, gbuffer::DEPTH];
        if self.shading.occluders.is_none() {
            reads.extend([
                helio_light_api::SHADOW_ATLAS,
                helio_light_api::STATIC_SHADOW_ATLAS,
                helio_light_api::SHADOW_MATRICES,
            ]);
        }
        reads.extend(self.alias);
        reads.extend(self.media.map(|m| m.grid));
        reads.extend((self.reactive && !self.mask_first).then_some(color::REACTIVE_MASK));
        helio_frame_api::static_names(&reads)
    }

    fn writes(&self) -> &'static [&'static str] {
        let mut writes = vec![self.color];
        writes.extend(self.reactive.then_some(color::REACTIVE_MASK));
        helio_frame_api::static_names(&writes)
    }

    fn declare_resources(&self, builder: &mut ResourceBuilder) {
        if self.shading.occluders.is_some() {
            helio_mesh_api::RayOccluders::declare(builder);
        }
        builder.read(self.color);
        if let Some(alias) = self.alias {
            builder.read(alias);
        }
        builder.read(helio_mats::MATERIAL_TEXTURES);
        if !self.reactive {
        } else if self.mask_first {
            builder.write_color_raw(
                color::REACTIVE_MASK,
                REACTIVE_FORMAT,
                ResourceSize::MatchSurface,
            );
        } else {
            builder.read(color::REACTIVE_MASK);
        }
    }

    fn declare_frame_demands(
        &mut self,
        _ctx: &PrepareContext,
        demands: &mut helio_core::FrameDemands,
    ) {
        if self.shading.occluders.is_none() {
            demands.demand(helio_light_api::SUN_SHADOW_MAPS);
        }
    }

    fn prepare(&mut self, ctx: &PrepareContext) -> HelioResult<()> {
        let capacity = self.settings.pool_on(ctx.device);
        self.set_capacity(ctx.device, capacity);
        // The host-driven frame clock: particles freeze with it.
        self.dt = ctx.time_delta;
        self.time += ctx.time_delta;
        self.pending_shift += ctx.world_origin - self.origin;
        self.origin = ctx.world_origin;
        Ok(())
    }

    fn render_pass_descriptor<'a>(
        &'a self,
        _target: &'a wgpu::TextureView,
        _depth: &'a wgpu::TextureView,
        _resources: &'a helio_core::ResourceRegistry<'a>,
    ) -> Option<wgpu::RenderPassDescriptor<'a>> {
        // The step reads the frame's shadow maps, so all of it is recorded on
        // the graphics stream, its render pass between its compute passes.
        None
    }

    fn execute(&mut self, ctx: &mut PassContext) -> HelioResult<()> {
        let rows = |key| {
            ctx.scene_buffers
                .get(key)
                .map(|handle| handle.buffer.clone())
        };
        let (Some(instances), Some(effects), Some(emitters)) = (
            rows(CORONA_EMITTERS.key()),
            rows(BufferKey::of(PARTICLE_EMITTERS_HANDLES)),
            rows(BufferKey::of(PARTICLE_EMITTERS_BUFFER)),
        ) else {
            self.clear_mask(ctx);
            return Ok(());
        };
        let colliders = rows(PARTICLE_COLLIDERS.key()).unwrap_or_else(|| self.no_colliders.clone());
        let inputs = SimInputs {
            instances: &instances,
            effects: &effects,
            emitters: &emitters,
            colliders: &colliders,
        };
        let first = self.joining == Joining::First;
        self.joining = Joining::Joined;
        if first && ctx.frame_num > 0 {
            let mut cmds = ctx.graphics_cmds();
            self.simulation
                .adopt(ctx.device, ctx.queue, &mut cmds, &inputs);
            drop(cmds);
            self.clear_mask(ctx);
            return Ok(());
        }
        self.record(ctx, &inputs);
        Ok(())
    }
}

#[cfg(feature = "gpu")]
impl CoronaPass {
    /// In a frame that draws no sprites, the mask this pass gives the frame.
    fn clear_mask(&self, ctx: &mut PassContext) {
        if !(self.reactive && self.mask_first) {
            return;
        }
        let Some(mask) = ctx
            .registry
            .get::<&wgpu::TextureView>(ResourceKey::new(color::REACTIVE_MASK))
        else {
            return;
        };
        ctx.graphics_cmds()
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Particles Mask"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: mask,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
    }
}
