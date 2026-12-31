//! The particles' simulation (`shaders/particle_sim.wgsl`): one pool every
//! emitter spawns from, with a list of its free particles and one of the live
//! ones, all kept on the GPU.

use bytemuck::{Pod, Zeroable};
use helio_core::cmd::CommandRecorder;
use wgpu::{BufferUsages, ShaderStages};

use crate::bindings::{gpu_buffer, kernels, layout, storage, uniform, Bound, Group};
use crate::{MAX_PARTICLE_INSTANCES, PARTICLE_EFFECT_EMITTERS};

pub(crate) const PARTICLE_BYTES: u64 = 48;
pub(crate) const LINK_BYTES: u64 = 32;
pub(crate) const STATE_BYTES: u64 = 8;
const JOB_BYTES: u64 = 32;
/// WGSL `EMITTER_SPANS`: most jobs one emitter gets besides its full ones.
const EMITTER_SPANS: u64 = 12;
/// A component's colliders in reach (WGSL `Reach`).
pub(crate) const REACH_BYTES: u64 = 320;
/// `Pool`'s bytes before its arguments, and before its counts by emitter.
const POOL_ARGS_AT: u64 = 32;
const POOL_HEADER_BYTES: u64 = 64;
/// The arguments' bytes: the spawn dispatch, the live particles' dispatch.
const ARGS_BYTES: u64 = 24;
const SPAWN_ARGS_AT: u64 = 0;
pub(crate) const LIVE_ARGS_AT: u64 = 12;

const EMITTERS: u64 = MAX_PARTICLE_INSTANCES as u64 * PARTICLE_EFFECT_EMITTERS as u64;
const INSTANCE_GROUPS: u32 = MAX_PARTICLE_INSTANCES.div_ceil(64);

/// `SimFrame`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct SimFrame {
    pub dt: f32,
    pub step: u32,
    pub pool: u32,
    pub instances: u32,
    pub origin_shift: [f32; 3],
    pub time: f32,
    /// Particle steps a timed component's jump may take in one step.
    pub catch_up: u32,
    pub _pad: [u32; 3],
}

/// The scene's rows a step reads.
pub(crate) struct SimInputs<'a> {
    pub instances: &'a wgpu::Buffer,
    pub effects: &'a wgpu::Buffer,
    pub emitters: &'a wgpu::Buffer,
    pub colliders: &'a wgpu::Buffer,
    /// The frame's (`helio_frame_api::wind`); zeros: still air.
    pub wind: &'a wgpu::Buffer,
}

/// The buffers sized by the pool.
struct Particles {
    capacity: u32,
    particles: wgpu::Buffer,
    /// The live particles, before and after a step in turn.
    live: [wgpu::Buffer; 2],
    free: wgpu::Buffer,
    jobs: wgpu::Buffer,
}

impl Particles {
    fn new(device: &wgpu::Device, capacity: u32) -> Self {
        let of = |label, bytes: u64| {
            gpu_buffer(
                device,
                label,
                u64::from(capacity) * bytes,
                BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            )
        };
        Self {
            capacity,
            particles: of("Particles", PARTICLE_BYTES),
            live: [of("Particles Live A", 4), of("Particles Live B", 4)],
            free: of("Particles Free", 4),
            // A job is 64 particles, or the last few of an emitter's span.
            jobs: gpu_buffer(
                device,
                "Particles Spawn Jobs",
                (u64::from(capacity.div_ceil(64)) + EMITTERS * EMITTER_SPANS) * JOB_BYTES,
                BufferUsages::STORAGE,
            ),
        }
    }
}

struct Kernels {
    reset: wgpu::ComputePipeline,
    adopt: wgpu::ComputePipeline,
    begin: wgpu::ComputePipeline,
    link: wgpu::ComputePipeline,
    near: wgpu::ComputePipeline,
    simulate: wgpu::ComputePipeline,
    plan: wgpu::ComputePipeline,
    args: wgpu::ComputePipeline,
    spawn: wgpu::ComputePipeline,
    settle: wgpu::ComputePipeline,
}

/// The pool and its kernels.
pub(crate) struct Simulation {
    layout: wgpu::BindGroupLayout,
    kernels: Kernels,
    groups: [Group; 2],
    frame: wgpu::Buffer,
    /// What each component left behind, by its row; grows with the scene.
    links: wgpu::Buffer,
    states: [wgpu::Buffer; 2],
    /// What each component's particles can touch.
    reaches: wgpu::Buffer,
    pool: wgpu::Buffer,
    /// The dispatch arguments the pool's kernels wrote, copied where a
    /// dispatch may read them while the pool is written.
    args: wgpu::Buffer,
    particles: Particles,
    /// Steps taken, from 2: a link never stamped (0) is not the step before.
    step: u32,
    /// The pool is new: its free list is not written yet.
    empty: bool,
}

/// What the shading reads of a step.
pub(crate) struct Simulated<'a> {
    /// Which of the two buffers `live` is: they take turns.
    pub turn: usize,
    pub links: &'a wgpu::Buffer,
    pub pool: &'a wgpu::Buffer,
    pub particles: &'a wgpu::Buffer,
    pub live: &'a wgpu::Buffer,
    pub args: &'a wgpu::Buffer,
    /// The pool is new and no step was taken since: there are none.
    pub is_empty: bool,
}

impl Simulation {
    pub(crate) fn snippets() -> [helio_core::shader::ShaderSnippet; 3] {
        [
            crate::PARTICLE_TYPES_SNIPPET,
            helio_frame_api::collision::SNIPPET,
            helio_frame_api::wind::SNIPPET,
        ]
    }

    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let module = helio_core::shader::module_with(
            device,
            "Particle Simulation",
            helio_core::include_wgsl!("../shaders/particle_sim.wgsl"),
            &Self::snippets(),
        );
        let (read, write) = (storage(true), storage(false));
        let types = [
            uniform(),
            read,
            read,
            read,
            write,
            read,
            write,
            write,
            write,
            read,
            write,
            write,
            write,
            read,
            write,
            uniform(),
        ]
        .map(|ty| (ShaderStages::COMPUTE, ty));
        let layout = layout(device, "Particle Simulation", &types);
        let [reset, adopt, begin, link, near, simulate, plan, args, spawn, settle] = kernels(
            device,
            "Particles",
            &[&layout],
            &module,
            [
                "cs_reset",
                "cs_adopt",
                "cs_begin",
                "cs_link",
                "cs_near",
                "cs_simulate",
                "cs_plan",
                "cs_args",
                "cs_spawn",
                "cs_settle",
            ],
        );
        let state =
            |label| gpu_buffer(device, label, EMITTERS * STATE_BYTES, BufferUsages::STORAGE);
        Self {
            layout,
            kernels: Kernels {
                reset,
                adopt,
                begin,
                link,
                near,
                simulate,
                plan,
                args,
                spawn,
                settle,
            },
            groups: Default::default(),
            frame: gpu_buffer(
                device,
                "Particles Frame",
                std::mem::size_of::<SimFrame>() as u64,
                BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            ),
            links: Self::links_for(device, 1),
            states: [state("Particle Emitters A"), state("Particle Emitters B")],
            reaches: gpu_buffer(
                device,
                "Particle Reaches",
                u64::from(MAX_PARTICLE_INSTANCES) * REACH_BYTES,
                BufferUsages::STORAGE,
            ),
            pool: gpu_buffer(
                device,
                "Particle Pool",
                POOL_HEADER_BYTES + EMITTERS * 4,
                BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            ),
            args: gpu_buffer(
                device,
                "Particle Pool Arguments",
                ARGS_BYTES,
                BufferUsages::INDIRECT | BufferUsages::COPY_DST,
            ),
            particles: Particles::new(device, 1),
            step: 1,
            empty: true,
        }
    }

    fn links_for(device: &wgpu::Device, rows: u64) -> wgpu::Buffer {
        gpu_buffer(
            device,
            "Particle Links",
            rows * LINK_BYTES,
            BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
        )
    }

    /// Particles the pool holds.
    pub(crate) fn capacity(&self) -> u32 {
        self.particles.capacity
    }

    /// A pool of `capacity` particles, empty when that is another size.
    pub(crate) fn set_capacity(&mut self, device: &wgpu::Device, capacity: u32) {
        if self.particles.capacity != capacity {
            self.particles = Particles::new(device, capacity);
            self.empty = true;
            for group in &mut self.groups {
                group.clear();
            }
        }
    }

    /// Room for every component row the effects' table has.
    fn grow_links(
        &mut self,
        device: &wgpu::Device,
        cmds: &mut CommandRecorder<'_>,
        effects: &wgpu::Buffer,
    ) {
        let rows = (effects.size() / 8).max(1);
        if rows * LINK_BYTES > self.links.size() {
            let links = Self::links_for(device, rows.next_power_of_two());
            cmds.copy_buffer_to_buffer(&self.links, 0, &links, 0, self.links.size());
            self.links = links;
        }
    }

    fn bind(&mut self, device: &wgpu::Device, inputs: &SimInputs<'_>) -> wgpu::BindGroup {
        // The buffers written this step: the other pair was the last one's.
        let now = (self.step & 1) as usize;
        let before = 1 - now;
        self.groups[now]
            .of(
                device,
                "Particle Simulation",
                &self.layout,
                &[
                    Bound::from(&self.frame),
                    inputs.instances.into(),
                    inputs.effects.into(),
                    inputs.emitters.into(),
                    (&self.links).into(),
                    (&self.states[before]).into(),
                    (&self.states[now]).into(),
                    (&self.pool).into(),
                    (&self.particles.particles).into(),
                    (&self.particles.live[before]).into(),
                    (&self.particles.live[now]).into(),
                    (&self.particles.free).into(),
                    (&self.particles.jobs).into(),
                    inputs.colliders.into(),
                    (&self.reaches).into(),
                    inputs.wind.into(),
                ],
            )
            .clone()
    }

    /// Takes the components' script bursts as fired, for a pass that did not
    /// see them asked for.
    pub(crate) fn adopt(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cmds: &mut CommandRecorder<'_>,
        inputs: &SimInputs<'_>,
    ) {
        self.grow_links(device, cmds, inputs.effects);
        let frame = SimFrame {
            instances: MAX_PARTICLE_INSTANCES,
            ..Zeroable::zeroed()
        };
        queue.write_buffer(&self.frame, 0, bytemuck::bytes_of(&frame));
        let group = self.bind(device, inputs);
        let mut pass = cmds.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Particles Adopt"),
            timestamp_writes: None,
        });
        pass.set_bind_group(0, &group, &[]);
        pass.set_pipeline(&self.kernels.adopt);
        pass.dispatch_workgroups(INSTANCE_GROUPS, 1, 1);
    }

    /// One step of `frame.dt` seconds (`step`, `pool` and `instances` are
    /// filled in here).
    pub(crate) fn step(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cmds: &mut CommandRecorder<'_>,
        inputs: &SimInputs<'_>,
        frame: SimFrame,
    ) {
        self.step = self.step.wrapping_add(1).max(2);
        self.grow_links(device, cmds, inputs.effects);
        let frame = SimFrame {
            step: self.step,
            pool: self.particles.capacity,
            instances: MAX_PARTICLE_INSTANCES,
            ..frame
        };
        queue.write_buffer(&self.frame, 0, bytemuck::bytes_of(&frame));
        let group = self.bind(device, inputs);
        if std::mem::take(&mut self.empty) {
            cmds.clear_buffer(&self.args, 0, None);
            let mut pass = cmds.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Particles Reset"),
                timestamp_writes: None,
            });
            pass.set_bind_group(0, &group, &[]);
            pass.set_pipeline(&self.kernels.reset);
            pass.dispatch_workgroups(self.particles.capacity.div_ceil(64), 1, 1);
        }
        {
            let mut pass = cmds.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Particles Simulate"),
                timestamp_writes: None,
            });
            pass.set_bind_group(0, &group, &[]);
            pass.set_pipeline(&self.kernels.begin);
            pass.dispatch_workgroups(1, 1, 1);
            pass.set_pipeline(&self.kernels.link);
            pass.dispatch_workgroups(INSTANCE_GROUPS, 1, 1);
            pass.set_pipeline(&self.kernels.near);
            pass.dispatch_workgroups(INSTANCE_GROUPS, 1, 1);
            pass.set_pipeline(&self.kernels.simulate);
            // The last step's live particles: the arguments it left.
            pass.dispatch_workgroups_indirect(&self.args, LIVE_ARGS_AT);
            pass.set_pipeline(&self.kernels.plan);
            pass.dispatch_workgroups(INSTANCE_GROUPS, 1, 1);
            pass.set_pipeline(&self.kernels.args);
            pass.dispatch_workgroups(1, 1, 1);
        }
        cmds.copy_buffer_to_buffer(&self.pool, POOL_ARGS_AT, &self.args, 0, ARGS_BYTES);
        let mut pass = cmds.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Particles Spawn"),
            timestamp_writes: None,
        });
        pass.set_bind_group(0, &group, &[]);
        pass.set_pipeline(&self.kernels.spawn);
        pass.dispatch_workgroups_indirect(&self.args, SPAWN_ARGS_AT);
        pass.set_pipeline(&self.kernels.settle);
        pass.dispatch_workgroups(INSTANCE_GROUPS, 1, 1);
    }

    /// What the last step left.
    pub(crate) fn result(&self) -> Simulated<'_> {
        let turn = (self.step & 1) as usize;
        Simulated {
            turn,
            links: &self.links,
            pool: &self.pool,
            particles: &self.particles.particles,
            live: &self.particles.live[turn],
            args: &self.args,
            is_empty: self.empty,
        }
    }
}
