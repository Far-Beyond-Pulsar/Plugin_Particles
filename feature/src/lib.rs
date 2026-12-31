//! Corona: the particles of every effect in the scene, simulated, lit, sorted
//! and drawn on the GPU.
//!
//! A frame, all of it recorded once by [`CoronaPass`]:
//! 1. **simulate** (`sim.rs`): live particles age, move and collide; each
//!    emitter spawns what its rate, its bursts and its component's scripts
//!    ask for. A step costs what is alive.
//! 2. **shade** (`shade.rs`): each live particle in view becomes a sprite
//!    (size, colour, picture at its age), and so does the rain and the snow
//!    round the eye (`fall.rs`); what portals show of the particles becomes
//!    more of them (`helio_portal_api`); they take the scene's light, and all of them
//!    are sorted back to front together.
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
pub mod fall;
#[cfg(feature = "gpu")]
pub mod feature;
#[cfg(feature = "gpu")]
mod feedback;
mod gpu_types;
mod pool_use;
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
pub use pool_use::{latest as pool_use, report as report_pool_use, PoolUse};
#[cfg(feature = "gpu")]
pub use settings::{ParticleSettings, PARTICLES};
pub use sheet::{SHEET_COLUMNS, SHEET_ROWS, SPRITES};

#[cfg(feature = "gpu")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "gpu")]
use std::sync::Arc;

#[cfg(feature = "gpu")]
use helio_core::graph::ports::{Access, Buffer, Io, Opt, Port, PortDecl, Ports, Texture, Value};
#[cfg(feature = "gpu")]
use helio_core::render_environment::ENVIRONMENT;
#[cfg(feature = "gpu")]
use helio_core::{
    PassContext, PassIo, PortReads, PrepareContext, RenderEnvironment, RenderPass,
    Result as HelioResult,
};
#[cfg(feature = "gpu")]
use helio_frame_api::lighting::sky;
#[cfg(feature = "gpu")]
use helio_frame_api::{color, gbuffer, media, shelter, wind};
#[cfg(feature = "gpu")]
use helio_mesh_api::{OccluderScene, RayOccluderPorts};

#[cfg(feature = "gpu")]
use draw::{DrawInputs, DrawTarget, Portals, SpriteDraw};
#[cfg(feature = "gpu")]
use feedback::{SharedSprites, PARTICLE_SPRITES};
#[cfg(feature = "gpu")]
use shade::{FallInputs, LightFrame, LightInputs, Shading, Shadows, Through};
#[cfg(feature = "gpu")]
use sim::{SimFrame, SimInputs, Simulation};

/// The particle rows and helpers the pass's programs share.
#[cfg(feature = "gpu")]
pub(crate) const PARTICLE_TYPES_SNIPPET: helio_core::shader::ShaderSnippet =
    helio_core::wgsl_snippet!("//!use particle_types", "../shaders/particle_types.wgsl");

/// `color::REACTIVE_MASK`'s format.
#[cfg(feature = "gpu")]
pub(crate) const REACTIVE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// The shadow maps the lights are cut by, where none are traced.
#[cfg(feature = "gpu")]
#[derive(Clone, Copy)]
struct MapPorts {
    matrices: Port<Buffer>,
    atlas: Port<Texture>,
    static_atlas: Port<Texture>,
    sun_maps: Port<Value<()>>,
}

/// What [`CoronaPass`] reads and draws over.
#[cfg(feature = "gpu")]
#[derive(Clone, Copy)]
pub(crate) struct CoronaPorts {
    instances: Port<Buffer>,
    effects: Port<Buffer>,
    emitters: Port<Buffer>,
    colliders: Port<Buffer>,
    wind: Port<Buffer>,
    falling: Opt<Value<fall::Falling>>,
    shelter: Port<Buffer>,
    shelter_map: Port<Texture>,
    lights: Port<Buffer>,
    zbins: Opt<Buffer>,
    sky_frame: Opt<Buffer>,
    sky_table: Opt<Buffer>,
    gi_frame: Opt<Buffer>,
    gi_probes: Opt<Buffer>,
    environment: Opt<Value<RenderEnvironment>>,
    material_table: Opt<Value<helio_mats::MaterialTable>>,
    medium: Opt<Value<media::MediaGrid>>,
    depth: Port<Texture>,
    color: Port<Texture>,
    /// Declared where the frame resolves temporally.
    mask: Option<Port<Texture>>,
    /// Declared where the lights' shadows are read from maps.
    maps: Option<MapPorts>,
    /// Declared where they are traced.
    rays: Option<RayOccluderPorts>,
    portals: PortalPorts,
    sprites: Port<Value<SharedSprites>>,
}

/// The frame's live portal chains (`helio_portal_api`); in a frame without
/// any, only the mask may be there.
#[cfg(feature = "gpu")]
#[derive(Clone, Copy)]
struct PortalPorts {
    count: Opt<Value<u32>>,
    views: Opt<Buffer>,
    chains: Port<Buffer>,
    stages: Port<Buffer>,
    volumes: Port<Buffer>,
    mask: Opt<Texture>,
}

#[cfg(feature = "gpu")]
impl PortalPorts {
    fn declare(io: &mut Io) -> Self {
        Self {
            count: io.maybe("portal_chain_count", helio_portal_api::PORTAL_CHAIN_COUNT),
            views: io.maybe("portal_views", helio_portal_api::PORTAL_VIEWS),
            chains: io.optional("portal_chains", helio_portal_api::PORTAL_CHAINS),
            stages: io.optional("portal_stages", helio_portal_api::PORTAL_STAGES),
            volumes: io.optional(
                "portal_chain_volumes",
                helio_portal_api::PORTAL_CHAIN_VOLUMES,
            ),
            mask: io.maybe("portal_mask", helio_portal_api::PORTAL_MASK),
        }
    }
}

#[cfg(feature = "gpu")]
impl CoronaPorts {
    /// The ports of a pass that raises the reactive mask (`reactive`), reads
    /// shadow `maps` or traces `rays`. The node's pins are all of them.
    fn declare_for(io: &mut Io, reactive: bool, maps: bool, rays: bool) -> Self {
        let instances = io.scene(CORONA_EMITTERS);
        let effects = io.scene(PARTICLE_EMITTERS_HANDLES);
        let emitters = io.scene(PARTICLE_EMITTERS_BUFFER);
        let colliders = io.scene(PARTICLE_COLLIDERS);
        let lights = io.scene(helio_light_api::SCENE_LIGHTS);
        let maps = maps.then(|| MapPorts {
            matrices: io.optional("shadow_matrices", helio_light_api::SHADOW_MATRICES),
            atlas: io.optional("shadow_atlas", helio_light_api::SHADOW_ATLAS),
            static_atlas: io.optional("static_shadow_atlas", helio_light_api::STATIC_SHADOW_ATLAS),
            sun_maps: io.optional("sun_shadow_maps", helio_light_api::SUN_SHADOW_MAPS),
        });
        let occluder_scene = rays.then(|| OccluderScene::declare(io));
        let rays = occluder_scene.map(|scene| RayOccluderPorts::declare(io, scene));
        let material_table = match occluder_scene {
            Some(scene) => scene.material_table,
            None => io.maybe("material_table", helio_mats::MATERIAL_TABLE),
        };
        Self {
            instances,
            effects,
            emitters,
            colliders,
            wind: io.optional(wind::FRAME.name, wind::FRAME),
            falling: io.payload(fall::FALLING),
            shelter: io.optional(shelter::FRAME.name, shelter::FRAME),
            shelter_map: io.optional(shelter::MAP.name, shelter::MAP),
            lights,
            zbins: io.maybe("light_zbin_data", helio_light_api::LIGHT_ZBIN_DATA),
            sky_frame: io.maybe("sky_frame", sky::SKY_FRAME),
            sky_table: io.maybe("sky_table", sky::SKY_TABLE),
            gi_frame: io.maybe("gi_frame", helio_gi_api::GI_FRAME),
            gi_probes: io.maybe("gi_probes", helio_gi_api::GI_PROBES),
            environment: io.host_maybe("render_environment", ENVIRONMENT),
            material_table,
            medium: io.maybe("media_grid", media::GRID),
            depth: io.read("depth", gbuffer::DEPTH),
            color: io.draw("color", color::SCENE_COLOR),
            mask: reactive.then(|| {
                io.contribute(
                    "reactive_mask",
                    color::REACTIVE_MASK,
                    Access::ColorAttachment,
                )
            }),
            maps,
            rays,
            portals: PortalPorts::declare(io),
            sprites: io.offer("sprites", PARTICLE_SPRITES),
        }
    }
}

#[cfg(feature = "gpu")]
impl Ports for CoronaPorts {
    fn declare(io: &mut Io) -> Self {
        Self::declare_for(io, true, true, true)
    }
}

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
    decls: Vec<PortDecl>,
    io: CoronaPorts,
    settings: ParticleSettings,
    simulation: Simulation,
    shading: Shading,
    draw: SpriteDraw,
    /// What the texture feedback pass draws.
    shared: SharedSprites,
    counts: pool_use::PoolReadback,
    textures: helio_mats::MaterialStandIn,
    joining: Joining,
    /// A component is placed.
    holds: bool,
    /// The frame has had live portal chains since the pass joined it.
    through: bool,
    fall: fall::Fall,
    /// What falls in this frame.
    falling: Option<fall::FallStep>,
    /// Whether anything falls, for who makes the frame's shelter.
    falls: Arc<AtomicBool>,
    /// Someone makes it.
    is_sheltered: bool,
    /// Stands in for the components' rows in a scene without the columns.
    no_rows: wgpu::Buffer,
    /// Seconds of the frame, and in all.
    dt: f32,
    time: f32,
    origin: OriginShift,
}

/// The world origin the live particles' positions are relative to, and how far
/// the frame's moved from it that no step has applied yet. Moves gather while
/// the pass is idle, so a particle never misses one.
#[cfg(feature = "gpu")]
#[derive(Default)]
struct OriginShift {
    origin: glam::DVec3,
    pending: glam::DVec3,
}

#[cfg(feature = "gpu")]
impl OriginShift {
    /// The frame's origin is `origin`.
    fn follow(&mut self, origin: glam::DVec3) {
        self.pending += origin - self.origin;
        self.origin = origin;
    }

    /// What the next step takes off every position.
    fn pending(&self) -> [f32; 3] {
        self.pending.as_vec3().to_array()
    }

    /// A step took it off.
    fn applied(&mut self) {
        self.pending = glam::DVec3::ZERO;
    }
}

/// What a frame graph gives the pass when it is built.
#[cfg(feature = "gpu")]
pub(crate) struct CoronaBuild {
    pub format: wgpu::TextureFormat,
    pub reactive: bool,
    /// Whether the graph draws no shadow maps and has rays instead
    /// (`helio_light_api::shadows_traced`).
    pub traced: bool,
    pub settings: ParticleSettings,
    /// Set in the frames in which something falls from the sky.
    pub falls: Arc<AtomicBool>,
    /// Whether someone makes the frame's shelter while it is set.
    pub is_sheltered: bool,
}

/// Bytes of the stand-in for the components' rows: one of each at least.
#[cfg(feature = "gpu")]
const NO_ROWS_BYTES: u64 = 4096;

#[cfg(feature = "gpu")]
impl CoronaPass {
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue, build: CoronaBuild) -> Self {
        let mut io = Io::default();
        let ports = CoronaPorts::declare_for(&mut io, build.reactive, !build.traced, build.traced);
        Self {
            decls: io.into_ports(),
            io: ports,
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
            shared: SharedSprites::default(),
            counts: Default::default(),
            textures: helio_mats::MaterialStandIn::new(device, queue),
            joining: Joining::Unasked,
            holds: false,
            through: false,
            fall: fall::Fall::default(),
            falling: None,
            falls: build.falls,
            is_sheltered: build.is_sheltered,
            no_rows: bindings::gpu_buffer(
                device,
                "Particles No Rows",
                NO_ROWS_BYTES,
                wgpu::BufferUsages::STORAGE,
            ),
            dt: 0.0,
            time: 0.0,
            origin: OriginShift::default(),
        }
    }

    /// Room for `pool` particles, and `falling` sprites of what falls; with
    /// portals, as many again of the particles through them.
    fn set_capacity(&mut self, device: &wgpu::Device, pool: u32, falling: u32) {
        self.simulation.set_capacity(device, pool);
        let through = if self.through { pool } else { 0 };
        self.shading.set_capacity(device, pool + falling + through);
    }

    /// Records the step, the sprites and their draw.
    fn record(&mut self, ctx: &mut PassContext, rows: &SimInputs<'_>) {
        let (device, queue) = (ctx.device, ctx.queue);
        // The frame's camera and, after it, the live portal chains'.
        let portals = self.io.portals;
        let views = ctx.try_buffer(portals.views);
        let volumes = ctx.buffer(portals.volumes);
        let through = views.as_ref().map(|_| Through {
            volumes: &volumes,
            chains: ctx.try_value(portals.count).map_or(0, |count| *count),
        });
        let camera = views.as_ref().unwrap_or(ctx.camera);
        let step = SimFrame {
            dt: self.dt,
            origin_shift: self.origin.pending(),
            time: self.time,
            catch_up: self.settings.catch_up_steps,
            ..bytemuck::Zeroable::zeroed()
        };
        let mut cmds = ctx.graphics_cmds();
        if self.holds {
            ctx.begin_gpu_scope(&mut cmds, "Particles: simulate");
            self.simulation.step(device, queue, &mut cmds, rows, step);
            ctx.end_gpu_scope(&mut cmds, "Particles: simulate");
            let pool = self.simulation.result().pool;
            self.counts
                .copy(device, &mut cmds, pool, self.simulation.capacity());
            self.origin.applied();
        }

        let shelter = ctx.buffer(self.io.shelter);
        let shelter_map = ctx.view(self.io.shelter_map);
        let none = &self.shading.none;
        let light_count = ctx.rows(self.io.lights).map_or(0, |handle| {
            (handle.buffer.size() / std::mem::size_of::<helio_light_api::GpuLight>() as u64) as u32
        });
        let lights = ctx.buffer(self.io.lights);
        let zbins = ctx
            .try_buffer(self.io.zbins)
            .unwrap_or_else(|| none.zbins.clone());
        let probes = ctx
            .try_buffer(self.io.gi_frame)
            .zip(ctx.try_buffer(self.io.gi_probes));
        let has_probes = probes.is_some();
        let (gi_frame, gi_probes) =
            probes.unwrap_or_else(|| (none.gi_frame.clone(), none.gi_probes.clone()));
        let ambient = ctx.try_value(self.io.environment).map_or([0.0; 3], |e| {
            e.ambient_color.map(|c| c * e.ambient_intensity)
        });
        let light_frame = LightFrame {
            ambient: [ambient[0], ambient[1], ambient[2], 0.0],
            size: [ctx.width as f32, ctx.height as f32],
            lights: light_count,
            has_probes: u32::from(has_probes),
        };
        let sky_frame = ctx
            .try_buffer(self.io.sky_frame)
            .unwrap_or_else(|| none.sky_frame.clone());
        let sky_table = ctx
            .try_buffer(self.io.sky_table)
            .unwrap_or_else(|| none.sky_table.clone());
        let maps = self.io.maps.map(|maps| {
            (
                ctx.buffer(maps.matrices),
                ctx.view(maps.atlas),
                ctx.view(maps.static_atlas),
            )
        });
        let occluders = self
            .shading
            .occluders
            .as_ref()
            .zip(self.io.rays.as_ref())
            .map(|(rays, ports)| rays.bind_group(ctx, ports));
        let shadows = match (&occluders, &maps) {
            (Some(meshes), _) => Shadows::Rays(meshes),
            (None, Some((matrices, atlas, static_atlas))) => Shadows::Maps {
                matrices,
                atlas,
                static_atlas,
            },
            (None, None) => unreachable!("a pass declares maps or rays"),
        };
        self.shading.record(
            device,
            queue,
            &mut cmds,
            camera,
            rows,
            self.simulation.result(),
            self.falling.map(|step| FallInputs {
                step,
                wind: rows.wind,
                shelter: &shelter,
                shelter_map: &shelter_map,
            }),
            through,
            LightInputs {
                lights: &lights,
                zbins: &zbins,
                sky_frame: &sky_frame,
                sky_table: &sky_table,
                gi_frame: &gi_frame,
                gi_probes: &gi_probes,
                shadows,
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

        let sprites = self.shading.sprites(camera);
        let target = ctx.view(self.io.color);
        let depth = ctx.view(self.io.depth);
        let mask = self
            .io
            .mask
            .map(|mask| (ctx.view(mask), ctx.load_op(mask, wgpu::Color::TRANSPARENT)));
        let medium = ctx.try_value(self.io.medium);
        let table = ctx.try_value(self.io.material_table);
        let rows = [portals.chains, portals.stages].map(|port| ctx.buffer(port));
        let portal_mask = ctx.try_view(portals.mask);
        let views = table.as_ref().map(|table| table.view_refs());
        let textures = match (&table, &views) {
            (Some(table), Some(views)) => table.bindings(views),
            _ => self.textures.textures(),
        };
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
        let attachments = [
            attachment(&target, wgpu::LoadOp::Load),
            mask.as_ref()
                .and_then(|(view, load)| attachment(view, *load)),
        ];
        ctx.begin_gpu_scope(&mut cmds, "Particles: draw");
        let mut pass = cmds.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Particles"),
            color_attachments: &attachments[..1 + usize::from(mask.is_some())],
            // Read-only: the sprites are softened against it too.
            depth_stencil_attachment: Some(helio_mats::feedback::depth_attachment(&depth)),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        self.draw.record(
            device,
            &mut pass,
            &sprites,
            &DrawInputs {
                portals: portal_mask.as_ref().map(|mask| Portals {
                    chains: &rows[0],
                    stages: &rows[1],
                    mask,
                }),
                depth: &depth,
                medium: medium.as_ref().map(|m| (&m.grid, &m.parameters)),
                textures,
            },
        );
        drop(pass);
        ctx.end_gpu_scope(&mut cmds, "Particles: draw");
        self.shared.publish(Some(sprites));
    }

    /// In a frame that draws no sprites, the mask this pass gives the frame.
    fn clear_mask(&self, ctx: &mut PassContext) {
        let Some(mask) = self.io.mask else {
            return;
        };
        let load = ctx.load_op(mask, wgpu::Color::TRANSPARENT);
        if !matches!(load, wgpu::LoadOp::Clear(_)) {
            return;
        }
        let view = ctx.view(mask);
        ctx.graphics_cmds()
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Particles Mask"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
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

#[cfg(feature = "gpu")]
impl RenderPass for CoronaPass {
    fn name(&self) -> &'static str {
        "Corona"
    }

    fn ports(&self) -> &[PortDecl] {
        &self.decls
    }

    fn offer(&self, ports: &mut PassIo<'_>) {
        ports.publish(self.io.sprites, self.shared.clone());
    }

    /// A member while a component is placed or something falls. A pass built while its scene was
    /// already playing (the graph was made again) also joins the first frame
    /// it is asked for: the rows' counts of script bursts are then history,
    /// which it takes note of instead of playing it.
    fn is_member(&mut self, scene: &mut helio_core::SceneContent<'_>) -> bool {
        let holds = scene.holds_rows(CORONA_EMITTERS.name());
        self.holds = holds;
        let Some(buffers) = scene.scene_buffers() else {
            return holds;
        };
        let falls = self.settings.falling > 0 && buffers.payload(&fall::FALLING).is_some();
        self.falls.store(falls, Ordering::Relaxed);
        self.joining = match self.joining {
            Joining::Unasked if buffers.get(CORONA_EMITTERS.key()).is_some() => Joining::First,
            Joining::First => Joining::First,
            _ => Joining::Joined,
        };
        holds || falls || self.joining == Joining::First
    }

    fn on_leave(&mut self, device: &wgpu::Device) {
        // The pool comes back, empty, when components do.
        self.through = false;
        self.set_capacity(device, 1, 0);
        self.falling = None;
        self.shared.publish(None);
        self.counts.clear();
    }

    fn declare_frame_demands(
        &mut self,
        _ctx: &PrepareContext,
        demands: &mut helio_core::Demands<'_>,
    ) {
        if let Some(maps) = self.io.maps {
            demands.demand(maps.sun_maps);
        }
    }

    fn prepare(&mut self, ctx: &PrepareContext) -> HelioResult<()> {
        // A host's device is maintained by its own submits.
        if ctx.owns_device {
            ctx.device.poll(wgpu::PollType::Poll).ok();
        }
        self.counts.harvest();
        let falling = ctx.try_value(self.io.falling);
        let eye = glam::Vec4::from(ctx.camera_data.position_near).truncate();
        self.falling = self.fall.step(
            falling.as_deref(),
            ctx.world_origin + eye.as_dvec3(),
            f64::from(ctx.time_delta),
            ctx.height,
            self.settings.falling,
        );
        // Each has only the room that it needs. The portals' stays while the
        // pass does: they come into view and leave it.
        let chains = ctx.try_value(self.io.portals.count);
        self.through |= chains.is_some_and(|chains| *chains > 0);
        let pool = if self.holds {
            self.settings.pool_on(ctx.device)
        } else {
            1
        };
        let room = falling.map_or(0, |_| fall::room(self.settings.falling));
        self.set_capacity(ctx.device, pool, room);
        // The host-driven frame clock: particles freeze with it.
        self.dt = ctx.time_delta;
        self.time += ctx.time_delta;
        self.origin.follow(ctx.world_origin);
        Ok(())
    }

    // No `render_pass_descriptor`: the step reads the frame's shadow maps, so
    // all of it is recorded on the graphics stream, its render pass between
    // its compute passes.

    fn execute(&mut self, ctx: &mut PassContext) -> HelioResult<()> {
        let rows = [self.io.instances, self.io.effects, self.io.emitters]
            .map(|port| ctx.rows(port).map(|rows| rows.buffer));
        let has_rows = rows.iter().all(Option::is_some);
        if self.is_sheltered && !ctx.written(self.io.shelter) {
            // It joins the frame after this pass did (`shelter::request_while`).
            self.falling = None;
        }
        if !has_rows && self.falling.is_none() {
            self.clear_mask(ctx);
            return Ok(());
        }
        self.holds &= has_rows;
        let [instances, effects, emitters] =
            rows.map(|rows| rows.unwrap_or_else(|| self.no_rows.clone()));
        let colliders = ctx.buffer(self.io.colliders);
        let wind = ctx.buffer(self.io.wind);
        let inputs = SimInputs {
            instances: &instances,
            effects: &effects,
            emitters: &emitters,
            colliders: &colliders,
            wind: &wind,
        };
        let first = self.joining == Joining::First;
        self.joining = Joining::Joined;
        if first && has_rows && ctx.frame_num > 0 {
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
