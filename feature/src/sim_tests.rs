//! The simulation run on an adapter, its particles read back. Skips without
//! one (lavapipe works).

use std::sync::{Mutex, MutexGuard};

use bytemuck::Zeroable;
use helio_core::cmd::CommandRecorder;
use helio_frame_api::collision::{shape, PlacedCollider};
use wgpu::util::DeviceExt;

use crate::shade::{FallInputs, LightFrame, LightInputs, NoLight, Shading, Shadows, Through};
use crate::sim::{SimFrame, SimInputs, Simulated, Simulation};
use crate::{
    emitter_flags, emitter_shapes, instance_flags, ParticleEmitterRow, ParticleInstanceRow,
    MAX_PARTICLE_INSTANCES, PARTICLE_EFFECT_EMITTERS,
};

const DT: f32 = 1.0 / 60.0;
const POOL: u32 = 4096;
const WIND_WORDS: usize = helio_frame_api::wind::FRAME_BYTES as usize / 4;

/// WGSL `Particle`.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Particle {
    position: [f32; 3],
    age: f32,
    velocity: [f32; 3],
    lifetime: f32,
    owner: u32,
    tag: u32,
    seed: u32,
    _pad: u32,
}

/// One test at a time holds a device (Pulsar-Native#1647).
static SERIAL: Mutex<()> = Mutex::new(());

struct Player {
    device: wgpu::Device,
    queue: wgpu::Queue,
    sim: Simulation,
    /// Each component's emitters, by its row.
    effects: Vec<[u32; 2]>,
    emitters: Vec<ParticleEmitterRow>,
    colliders: Vec<PlacedCollider>,
    origin_shift: [f32; 3],
    /// A `FrameWind`.
    wind: [f32; WIND_WORDS],
    /// Particle steps a jump may take.
    catch_up: u32,
    /// Seconds the next step takes: the game's clock, which a host pauses,
    /// slows and speeds up.
    dt: f32,
    /// Let go after the device.
    _serial: MutexGuard<'static, ()>,
}

impl Player {
    /// Components by row, each playing its own `emitters`.
    fn new(effects: &[&[ParticleEmitterRow]]) -> Option<Self> {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: particle simulation");
            return None;
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: helio::required_wgpu_limits(adapter.limits()),
            ..Default::default()
        }))
        .expect("a device");
        let mut sim = Simulation::new(&device);
        sim.set_capacity(&device, POOL);
        let mut ranges = Vec::new();
        let mut emitters = Vec::new();
        for effect in effects {
            ranges.push([emitters.len() as u32, effect.len() as u32]);
            emitters.extend_from_slice(effect);
        }
        Some(Self {
            device,
            queue,
            sim,
            effects: ranges,
            emitters,
            colliders: vec![PlacedCollider::zeroed()],
            origin_shift: [0.0; 3],
            wind: [0.0; WIND_WORDS],
            catch_up: 1 << 20,
            dt: DT,
            _serial: serial,
        })
    }

    /// One step with `placed` as the join's packed rows.
    fn step(&mut self, placed: &[ParticleInstanceRow]) {
        self.step_then(placed, |_, _, _, _, _| {});
    }

    /// [`Self::step`], and `then` recorded after it.
    fn step_then(
        &mut self,
        placed: &[ParticleInstanceRow],
        then: impl FnOnce(
            &wgpu::Device,
            &wgpu::Queue,
            &mut CommandRecorder<'_>,
            &SimInputs<'_>,
            Simulated<'_>,
        ),
    ) {
        let buffer = |bytes: &[u8]| {
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: None,
                    contents: bytes,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::UNIFORM,
                })
        };
        let mut rows = vec![ParticleInstanceRow::zeroed(); MAX_PARTICLE_INSTANCES as usize];
        rows[..placed.len()].copy_from_slice(placed);
        let instances = buffer(bytemuck::cast_slice(&rows));
        let effects = buffer(bytemuck::cast_slice(&self.effects));
        let emitters = buffer(bytemuck::cast_slice(&self.emitters));
        let colliders = buffer(bytemuck::cast_slice(&self.colliders));
        let wind = buffer(bytemuck::cast_slice(&self.wind));
        let inputs = SimInputs {
            instances: &instances,
            effects: &effects,
            emitters: &emitters,
            colliders: &colliders,
            wind: &wind,
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut cmds = CommandRecorder::from_encoder(&mut encoder);
        self.sim.step(
            &self.device,
            &self.queue,
            &mut cmds,
            &inputs,
            SimFrame {
                dt: self.dt,
                origin_shift: self.origin_shift,
                catch_up: self.catch_up,
                ..Zeroable::zeroed()
            },
        );
        then(
            &self.device,
            &self.queue,
            &mut cmds,
            &inputs,
            self.sim.result(),
        );
        drop(cmds);
        self.queue.submit([encoder.finish()]);
    }

    fn read(&self, buffer: &wgpu::Buffer) -> Vec<u32> {
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: buffer.size(),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, buffer.size());
        self.queue.submit([encoder.finish()]);
        staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let bytes = staging.slice(..).get_mapped_range().unwrap().to_vec();
        bytemuck::pod_collect_to_vec(&bytes)
    }

    /// The bytes of a texture whose texels have `size` bytes, row by row.
    fn texels(&self, texture: &wgpu::Texture, size: u32) -> Vec<u8> {
        let row = texture.width() * size;
        let padded = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(padded * texture.height()),
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        let words = self.read(&buffer);
        bytemuck::cast_slice::<u32, u8>(&words)
            .chunks(padded as usize)
            .flat_map(|line| &line[..row as usize])
            .copied()
            .collect()
    }

    /// The live particles; the pool's own counts are checked on the way.
    fn alive(&self) -> Vec<Particle> {
        let result = self.sim.result();
        let pool = self.read(result.pool);
        let (live, free) = (pool[1], pool[2]);
        assert_eq!(live + free, POOL, "every slot is live or free");
        let particles = self.read(result.particles);
        let particles: &[Particle] = bytemuck::cast_slice(&particles);
        let mut slots = self.read(result.live);
        slots.truncate(live as usize);
        slots.sort_unstable();
        slots.dedup();
        assert_eq!(slots.len(), live as usize, "no slot is live twice");
        slots
            .into_iter()
            .map(|slot| particles[slot as usize])
            .collect()
    }

    /// Live particles of the component at `row`.
    fn alive_of(&self, row: u32) -> usize {
        self.alive().iter().filter(|p| p.owner == row).count()
    }
}

/// An emitter that spawns nothing by itself and whose particles stay.
fn still() -> ParticleEmitterRow {
    let mut row = ParticleEmitterRow::zeroed();
    row.max_particles = 1000;
    row.burst_scale = 1.0;
    row.lifetime = 100.0;
    row.size = 0.2;
    row.set_size_curve([]);
    row.set_colors([]);
    row
}

/// The component at `row`, placed at `position`.
fn at(row: u32, position: [f32; 3], burst_total: u32) -> ParticleInstanceRow {
    let axis = |i: usize| {
        let mut axis = [0.0; 4];
        axis[i] = 1.0;
        axis[3] = position[i];
        axis
    };
    ParticleInstanceRow {
        flags: instance_flags::LIVE | instance_flags::SPAWNING,
        burst_total,
        size_scale: 1.0,
        tint: [1.0; 4],
        up: [0.0, 1.0, 0.0, 0.0],
        axes: [axis(0), axis(1), axis(2)],
        row,
        generation: 1,
        ..Zeroable::zeroed()
    }
}

/// A script's burst plays once, whatever happens to the component's packed
/// row afterwards: another before it goes away, it is hidden and shown, it
/// leaves and comes back. Another component taking its row starts afresh.
#[test]
fn a_burst_plays_once() {
    let Some(mut player) = Player::new(&[&[still()], &[still()]]) else {
        return;
    };
    let (a, b) = (at(0, [0.0; 3], 0), at(1, [5.0, 0.0, 0.0], 40));
    player.step(&[a, b]);
    assert_eq!(player.alive_of(1), 40);
    // The first component leaves: the second packs into its place.
    player.step(&[b]);
    player.step(&[a, b]);
    assert_eq!(player.alive_of(1), 40, "moving to another packed row");

    let hidden = ParticleInstanceRow { hidden: 1, ..b };
    player.step(&[a, hidden]);
    assert_eq!(player.alive_of(1), 0, "a hidden one shows nothing");
    // Asked for while hidden: not kept for later.
    let asked = ParticleInstanceRow {
        burst_total: 50,
        ..hidden
    };
    player.step(&[a, asked]);
    let shown = at(1, [5.0, 0.0, 0.0], 50);
    player.step(&[a, shown]);
    assert_eq!(player.alive_of(1), 0, "shown again");
    player.step(&[a]);
    player.step(&[a, shown]);
    assert_eq!(player.alive_of(1), 0, "enabled again");
    player.step(&[a, at(1, [5.0, 0.0, 0.0], 57)]);
    assert_eq!(player.alive_of(1), 7, "and only what is new after that");

    let another = ParticleInstanceRow {
        generation: 2,
        ..at(1, [0.0; 3], 3)
    };
    player.step(&[a, another]);
    assert_eq!(player.alive_of(1), 3, "another component on that row");
}

/// The rate holds over time, an emitter never has more than it may, and the
/// pool gives out no more than it has and takes back what died.
#[test]
fn emitters_share_the_pool() {
    let mut rate = still();
    rate.rate = 250.0;
    rate.lifetime = 0.5;
    let mut few = still();
    few.rate = 100_000.0;
    few.max_particles = 100;
    let mut all = still();
    all.max_particles = POOL * 2;
    let Some(mut player) = Player::new(&[&[rate, few], &[all]]) else {
        return;
    };
    let playing = at(0, [0.0; 3], 0);
    for _ in 0..24 {
        player.step(&[playing]);
    }
    let of = |player: &Player, emitter: u32| {
        player
            .alive()
            .iter()
            .filter(|p| p.owner == 0 && p.tag % PARTICLE_EFFECT_EMITTERS as u32 == emitter)
            .count()
    };
    assert_eq!(of(&player, 0), 100, "250 a second for 0.4 seconds");
    assert_eq!(of(&player, 1), 100, "at most its own");
    for _ in 0..36 {
        player.step(&[playing]);
    }
    let steady = of(&player, 0);
    assert!(
        (121..=126).contains(&steady),
        "half a second of 250 a second: {steady}"
    );

    let counts = |player: &Player| {
        let header = player.read(player.sim.result().pool);
        crate::pool_use::counts(&header)
    };
    assert!(!counts(&player).1, "room to spare");

    // More than there is: it gets what is free.
    player.step(&[playing, at(1, [0.0; 3], POOL * 2)]);
    assert_eq!(counts(&player), (POOL, true), "the pool ran out");
    let taken = player.alive();
    assert_eq!(taken.len(), POOL as usize);
    // Gone, its slots are free again (`alive` checks the counts).
    player.step(&[playing]);
    assert!(player.alive().len() < 300);
}

/// An emitter's births follow the game's clock: however the time is cut into
/// steps, slowed or stopped, as many are born in as much of it, and a paused
/// one neither ages nor spawns.
#[test]
fn births_and_ages_follow_the_clock() {
    let mut rate = still();
    rate.rate = 300.0;
    let playing = at(0, [0.0; 3], 0);
    let play = |steps: &[f32]| {
        let mut player = Player::new(&[&[rate]])?;
        for &dt in steps {
            player.dt = dt;
            player.step(&[playing]);
        }
        Some(player)
    };
    let uneven: Vec<f32> = [1.0 / 30.0, 1.0 / 144.0, 1.0 / 20.0, 1.0 / 90.0]
        .iter()
        .copied()
        .cycle()
        .scan(0.0f32, |seconds, dt| {
            let left = 1.0 - *seconds;
            *seconds += dt;
            (left > 0.0).then(|| dt.min(left))
        })
        .collect();
    for (name, steps) in [
        ("even", vec![DT; 60]),
        ("long", vec![1.0 / 15.0; 15]),
        ("uneven", uneven),
        ("slowed", vec![DT * 0.25; 240]),
        ("quickened", vec![DT * 2.0; 30]),
    ] {
        let Some(player) = play(&steps) else {
            return;
        };
        let born = player.alive().len();
        assert!((298..=302).contains(&born), "{name}: {born} in one second");
    }

    let Some(mut player) = play(&[DT; 30]) else {
        return;
    };
    let ages = |player: &Player| {
        let mut ages: Vec<u32> = player.alive().iter().map(|p| p.age.to_bits()).collect();
        ages.sort_unstable();
        ages
    };
    let before = ages(&player);
    player.dt = 0.0;
    for _ in 0..30 {
        player.step(&[playing]);
    }
    assert!(ages(&player) == before, "paused");

    // Started again: none of the old ones, and the new ones from the start.
    player.dt = DT;
    let restarted = ParticleInstanceRow {
        generation: 2,
        ..playing
    };
    player.step(&[restarted]);
    let young = player.alive();
    assert!(
        (1..=6).contains(&young.len()),
        "{} after a restart",
        young.len()
    );
    assert!(young.iter().all(|p| p.age <= DT));
}

/// A lifetime of nothing or less, from a row nobody clamped, makes no particle
/// with a value that is not a number, and none that stays.
#[test]
fn a_lifetime_of_nothing_is_a_short_one() {
    for (lifetime, variation) in [(0.0, 0.0), (-1.0, 0.0), (0.0, 1.0)] {
        let mut row = still();
        row.lifetime = lifetime;
        row.lifetime_variation = variation;
        row.rate = 600.0;
        let Some(mut player) = Player::new(&[&[row]]) else {
            return;
        };
        for _ in 0..4 {
            player.step(&[at(0, [0.0; 3], 20)]);
        }
        for p in player.alive() {
            let values = [p.age, p.lifetime].into_iter();
            assert!(
                values
                    .chain(p.position)
                    .chain(p.velocity)
                    .all(f32::is_finite),
                "{lifetime} +- {variation}: {p:?}"
            );
            assert!(p.lifetime >= 0.01 && p.age <= p.lifetime, "{p:?}");
        }
        for _ in 0..90 {
            player.step(&[]);
        }
        assert_eq!(player.alive().len(), 0, "{lifetime} +- {variation} stayed");
    }
}

/// Every component the pass has room for, each with every emitter an effect may
/// have, and none at all: the dispatches cover them all.
#[test]
fn as_many_emitters_as_there_may_be() {
    let mut one = still();
    one.max_particles = 1;
    let effect = [one; PARTICLE_EFFECT_EMITTERS];
    let effects = vec![&effect[..]; MAX_PARTICLE_INSTANCES as usize];
    let Some(mut player) = Player::new(&effects) else {
        return;
    };
    player.step(&[]);
    assert_eq!(player.alive().len(), 0);
    let placed = |burst| {
        (0..MAX_PARTICLE_INSTANCES)
            .map(|row| at(row, [0.0; 3], burst))
            .collect::<Vec<_>>()
    };
    player.step(&placed(0));
    player.step(&placed(1));
    // More emitters than the pool has slots: it gives what it has.
    let asked = MAX_PARTICLE_INSTANCES as usize * PARTICLE_EFFECT_EMITTERS;
    assert!(asked > POOL as usize);
    assert_eq!(player.alive().len(), POOL as usize);
}

/// A pool whose size is no multiple of the workgroup's gives every slot and no
/// more, and every size the settings offer is one a device can dispatch.
#[test]
fn a_pool_of_any_size_is_dispatched_whole() {
    let groups = wgpu::Limits::default().max_compute_workgroups_per_dimension;
    let helio_settings::Kind::Choice(choices) = crate::settings::PARTICLES.settings[0].kind else {
        panic!("a choice");
    };
    for choice in choices {
        let pool: u32 = choice.value.parse().unwrap();
        assert!(pool.div_ceil(64) <= groups, "{pool}");
    }

    let mut all = still();
    all.max_particles = 1000;
    for size in [1, 63, 65, 200] {
        let Some(mut player) = Player::new(&[&[all]]) else {
            return;
        };
        player.sim.set_capacity(&player.device, size);
        player.step(&[at(0, [0.0; 3], 0)]);
        player.step(&[at(0, [0.0; 3], 500)]);
        let header = player.read(player.sim.result().pool);
        assert_eq!((header[1], header[2]), (size, 0), "a pool of {size}");
    }
}

/// An effect plays the same whichever slots of the pool its particles take:
/// the order slots come back in is the GPU's, and differs from run to run.
#[test]
fn an_effect_plays_the_same_in_any_slots() {
    let mut smoke = still();
    smoke.rate = 300.0;
    smoke.lifetime = 0.3;
    smoke.lifetime_variation = 0.1;
    smoke.velocity_variation = [1.0; 4];
    let mut sparks = still();
    sparks.rate = 700.0;
    sparks.lifetime = 0.05;
    let play = |beside: bool| {
        let mut player = Player::new(&[&[smoke], &[sparks]])?;
        for _ in 0..40 {
            let both = [at(0, [0.0; 3], 0), at(1, [9.0, 0.0, 0.0], 0)];
            player.step(if beside { &both } else { &both[..1] });
        }
        let mut played: Vec<[u32; 5]> = player
            .alive()
            .iter()
            .filter(|p| p.owner == 0)
            .map(|p| {
                let [x, y, z] = p.position.map(f32::to_bits);
                [p.seed, p.age.to_bits(), x, y, z]
            })
            .collect();
        played.sort_unstable();
        Some(played)
    };
    let (Some(alone), Some(beside)) = (play(false), play(true)) else {
        return;
    };
    assert!(alone.len() > 50, "{} particles", alone.len());
    assert!(alone == beside, "another effect's slots changed this one");
}

/// The shading in a scene without lights or shadow maps.
struct Unlit {
    shading: Shading,
    none: NoLight,
    lights: wgpu::Buffer,
    shadow_matrices: wgpu::Buffer,
    shadow_atlas: wgpu::TextureView,
    /// What the live portal chains can show, and how many there are.
    portals: Option<(wgpu::Buffer, u32)>,
}

impl Unlit {
    fn new(device: &wgpu::Device, capacity: u32) -> Self {
        let mut shading = Shading::new(device);
        shading.set_capacity(device, capacity);
        // What the graph binds in place of absent lights and shadow maps.
        let zeros = |label, bytes| {
            crate::bindings::gpu_buffer(device, label, bytes, wgpu::BufferUsages::STORAGE)
        };
        let light = std::mem::size_of::<helio_light_api::GpuLight>() as u64;
        let shadow_atlas = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("No Shadow Atlas"),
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
                texture_binding_view_dimension: None,
            })
            .create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            });
        Self {
            shading,
            none: NoLight::new(device),
            lights: zeros("No Lights", light),
            shadow_matrices: zeros("No Shadows", 256),
            shadow_atlas,
            portals: None,
        }
    }

    #[expect(clippy::too_many_arguments)]
    fn record(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cmds: &mut CommandRecorder<'_>,
        camera: &wgpu::Buffer,
        rows: &SimInputs<'_>,
        particles: Simulated<'_>,
        fall: Option<FallInputs<'_>>,
    ) {
        let none = &self.none;
        self.shading.record(
            device,
            queue,
            cmds,
            camera,
            rows,
            particles,
            fall,
            self.portals.as_ref().map(|(volumes, chains)| Through {
                volumes,
                chains: *chains,
            }),
            LightInputs {
                lights: &self.lights,
                zbins: &none.zbins,
                sky_frame: &none.sky_frame,
                sky_table: &none.sky_table,
                gi_frame: &none.gi_frame,
                gi_probes: &none.gi_probes,
                shadows: Shadows::Maps {
                    matrices: &self.shadow_matrices,
                    atlas: &self.shadow_atlas,
                    static_atlas: &self.shadow_atlas,
                },
            },
            LightFrame::zeroed(),
            &mut |_, _, _| {},
        );
    }
}

/// A square view of `fov` radians from `eye` toward -Z.
fn camera_at(device: &wgpu::Device, eye: glam::Vec3, fov: f32) -> wgpu::Buffer {
    camera_in(device, eye, fov, 0)
}

/// [`camera_at`] that sees one coordinate space: its slot plus one, 0 for all.
fn camera_in(device: &wgpu::Device, eye: glam::Vec3, fov: f32, space: u32) -> wgpu::Buffer {
    let view = glam::Mat4::from_translation(-eye);
    let proj = helio_core::depth::perspective(fov, 1.0, 0.1);
    let camera = helio_core::GpuCameraUniforms {
        view: view.to_cols_array(),
        proj: proj.to_cols_array(),
        view_proj: (proj * view).to_cols_array(),
        position_near: eye.extend(0.1).to_array(),
        forward_far: [0.0, 0.0, -1.0, 100.0],
        view_info: [0, 0, 0, space],
        ..Zeroable::zeroed()
    };
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(&[camera; 2]),
        usage: wgpu::BufferUsages::STORAGE,
    })
}

/// The texture feedback draws the particles in view that have an image of the
/// project's, and no other: not those of the built-in sprites, not those whose
/// image is still loading (they are not drawn at all).
#[test]
fn the_feedback_draws_what_has_an_image() {
    const IMAGE: u32 = 3;
    let still = still();
    let Some(mut player) = Player::new(&[&[still], &[still], &[still]]) else {
        return;
    };
    let mut unlit = Unlit::new(&player.device, POOL);
    let camera = camera_at(&player.device, glam::Vec3::Z * 10.0, 1.0);
    let with = |row, count, texture| {
        let mut placed = at(row, [0.0; 3], count);
        placed.textures = [texture; PARTICLE_EFFECT_EMITTERS];
        placed
    };
    let placed = |bursts: [u32; 3]| {
        [
            with(0, bursts[0], IMAGE),
            with(1, bursts[1], crate::NO_TEXTURE),
            with(2, bursts[2], crate::PENDING_TEXTURE),
        ]
    };
    // The components are met first; what they are asked for after that plays.
    player.step(&placed([0; 3]));
    player.step_then(
        &placed([40, 25, 10]),
        |device, queue, cmds, rows, particles| {
            unlit.record(device, queue, cmds, &camera, rows, particles, None);
        },
    );
    let shading = &unlit.shading;
    assert_eq!(player.alive().len(), 75);
    let seen = player.read(&shading.seen);
    let args = &seen[4..];
    assert_eq!(&args[6..10], &[6, 65, 0, 0], "drawn: all but the loading");
    assert_eq!(&args[10..14], &[6, 40, 0, 0], "fed back: those with one");
    let drawn = shading.sprites(&camera);
    let sprites = player.read(&drawn.sprites);
    let words = crate::shade::SPRITE_BYTES as usize / 4;
    let mut listed = player.read(&drawn.textured);
    listed.truncate(40);
    // WGSL `ParticleSprite::texture`.
    let textures = listed
        .iter()
        .map(|&slot| sprites[slot as usize * words + 8]);
    assert!(textures.eq([IMAGE; 40]));
    listed.sort_unstable();
    listed.dedup();
    assert_eq!(listed.len(), 40, "each once");
}

/// A camera that sees one coordinate space, as one behind a portal does, draws the
/// particles of that space alone. One without that limit draws all of them.
#[test]
fn a_camera_draws_the_particles_of_its_space() {
    let Some(mut player) = Player::new(&[&[still()], &[still()]]) else {
        return;
    };
    let placed = |bursts: [u32; 2]| {
        let mut far_side = at(1, [0.0; 3], bursts[1]);
        far_side.space = 3;
        [at(0, [0.0; 3], bursts[0]), far_side]
    };
    player.step(&placed([0; 2]));
    for (slot_plus_one, drawn) in [(0, 65), (1, 40), (4, 25), (2, 0)] {
        let mut unlit = Unlit::new(&player.device, POOL);
        let camera = camera_in(&player.device, glam::Vec3::Z * 10.0, 1.0, slot_plus_one);
        player.step_then(&placed([40, 25]), |device, queue, cmds, rows, particles| {
            unlit.record(device, queue, cmds, &camera, rows, particles, None);
        });
        assert_eq!(
            player.alive().len(),
            65,
            "they go on where nobody sees them"
        );
        let seen = player.read(&unlit.shading.seen);
        assert_eq!(seen[0], drawn, "a view of {slot_plus_one}");
    }
}

/// Portals show the particles that what they show holds, each as a sprite more,
/// seen from its chain's camera; a chain shows those of the space it leads to alone.
#[test]
fn portals_show_the_particles_beyond_them_as_well() {
    // Chain 1 leads to space 0, chain 2 to space 1.
    for space in [0, 1] {
        portals_show_particles_of(space);
    }
}

fn portals_show_particles_of(space: u32) {
    let Some(mut player) = Player::new(&[&[still()], &[still()]]) else {
        return;
    };
    let device = player.device.clone();
    let mut unlit = Unlit::new(&device, 2 * POOL);
    // The frame looks along -Z from 10 m; what is 100 m to its side shows
    // through a chain that brings it in front of the eye.
    let eye = glam::Vec3::Z * 10.0;
    let camera = helio_core::GpuCameraUniforms::new(
        glam::Mat4::from_translation(-eye),
        helio_core::depth::perspective(1.0, 1.0, 0.1),
        eye,
        0.1,
        1000.0,
        0,
        [0.0; 2],
        glam::Mat4::IDENTITY,
    );
    let map = glam::DMat4::from_translation(glam::DVec3::X * -100.0);
    let through = |space| helio_portal_api::view_through(&camera, map, map, space);
    let views = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(&[camera, through(0), through(1), through(0)]),
        usage: wgpu::BufferUsages::STORAGE,
    });
    // All of space, but for the third chain, which starts beyond them.
    let volume = |plane_count| helio_portal_api::GpuPortalVolume {
        planes: [[0.0, 0.0, -1.0, -5.0]; helio_portal_api::PORTAL_VOLUME_PLANES],
        plane_count,
        ..Zeroable::zeroed()
    };
    let volumes = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(&[volume(0), volume(0), volume(1)]),
        usage: wgpu::BufferUsages::STORAGE,
    });
    unlit.portals = Some((volumes, 3));
    let placed = |here, there| {
        let mut beyond = at(1, [100.0, 0.0, 0.0], there);
        beyond.space = space;
        [at(0, [0.0; 3], here), beyond]
    };
    player.step(&placed(0, 0));
    player.step_then(&placed(7, 12), |device, queue, cmds, rows, particles| {
        unlit.record(device, queue, cmds, &views, rows, particles, None);
    });
    let count = player.read(&unlit.shading.seen)[0] as usize;
    assert_eq!(count, 7 + 12, "each where it is seen, once");
    let words = crate::shade::SPRITE_BYTES as usize / 4;
    let sprites = player.read(&unlit.shading.sprites(&views).sprites);
    for sprite in sprites.chunks(words).take(count) {
        // WGSL `ParticleSprite::view`.
        let is_there = f32::from_bits(sprite[0]) > 50.0;
        let view = if is_there { space + 1 } else { 0 };
        assert_eq!(sprite[15], view, "the view it is seen in");
    }
}

/// What falls in one frame, seen from 1.7 m over the ground at the origin.
struct Fallen {
    position: glam::Vec3,
    /// Metres across and along, and how much it hides of what is behind it.
    size: [f32; 2],
    alpha: f32,
}

const EYE: glam::Vec3 = glam::Vec3::new(0.0, 1.7, 0.0);

/// `roof` metres over the ground, over all of the world's +X; without one
/// nobody knows what is over anything.
fn falls(
    falling: crate::fall::Falling,
    roof: Option<f32>,
    only_splashes: bool,
) -> Option<Vec<Fallen>> {
    use helio_frame_api::shelter::{Level, Place, ShelterFrame, FORMAT, SIDE};
    const MOST: u32 = 98_304;
    let mut player = Player::new(&[&[still()]])?;
    let mut unlit = Unlit::new(&player.device, POOL + crate::fall::room(MOST));
    let camera = camera_at(&player.device, EYE, 1.2);
    let place = Place::round(EYE.as_dvec3(), glam::DVec3::Y, Level::Near);
    let (first, ways) = place.columns(glam::DVec3::ZERO);
    let heights: Vec<f32> = (0..SIDE * SIDE)
        .map(|i| first + ways[0] * (i % SIDE) as f32 + ways[1] * (i / SIDE) as f32)
        .map(|column| if column.x > 0.0 { roof.unwrap_or(0.0) } else { 0.0 } - EYE.y)
        .collect();
    let map = player.device.create_texture_with_data(
        &player.queue,
        &wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIDE,
                height: SIDE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        bytemuck::cast_slice(&heights),
    );
    let map = map.create_view(&Default::default());
    let frame = match roof {
        Some(_) => place.frame(glam::DVec3::ZERO),
        None => ShelterFrame::default(),
    };
    let init = wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::bytes_of(&frame),
        usage: wgpu::BufferUsages::UNIFORM,
    };
    let shelter = player.device.create_buffer_init(&init);
    let mut fall = crate::fall::Fall::default();
    let mut step = fall.step(Some(&falling), EYE.as_dvec3(), 0.01, 1080, MOST)?;
    if only_splashes {
        step.groups[0] = 0;
    }
    player.step_then(&[], |device, queue, cmds, rows, particles| {
        let fall = FallInputs {
            step,
            wind: rows.wind,
            shelter: &shelter,
            shelter_map: &map,
        };
        unlit.record(device, queue, cmds, &camera, rows, particles, Some(fall));
    });
    let count = player.read(&unlit.shading.seen)[0] as usize;
    let sprites = player.read(&unlit.shading.sprites(&camera).sprites);
    let words = crate::shade::SPRITE_BYTES as usize / 4;
    let half = |bits: u32| {
        let [a, b] = [bits & 0xffff, bits >> 16].map(|bits| half_to_f32(bits as u16));
        [a, b]
    };
    let fallen = sprites.chunks(words).take(count).map(|s| Fallen {
        position: glam::Vec3::from_array([s[0], s[1], s[2]].map(f32::from_bits)),
        size: half(s[4]).map(|m| 2.0 * m),
        alpha: half(s[7])[1],
    });
    Some(fallen.collect())
}

/// A half float that is not below the smallest normal one.
fn half_to_f32(bits: u16) -> f32 {
    let (exponent, part) = (i32::from(bits >> 10) & 31, f32::from(bits & 1023));
    if exponent == 0 {
        return 0.0;
    }
    (1.0 + part / 1024.0) * 2f32.powi(exponent - 15)
}

fn shower() -> crate::fall::Falling {
    crate::fall::Falling {
        up: glam::Vec3::Y,
        gravity: 9.81,
        wind: glam::Vec3::ZERO,
        rain: 10.0,
        rain_takes: 1.07e-3,
        snow: 0.0,
        snow_takes: 0.0,
        drop_colour: glam::Vec3::ONE,
        drop_size: 1.0,
        drop_speed: 1.0,
        liquid: None,
    }
}

/// What the drops within some metres hide is what the rain there does. The
/// calm between two gusts has three quarters of the mean.
#[test]
fn the_drops_in_view_hide_what_the_rain_does() {
    let Some(drops) = falls(shower(), None, false) else {
        return;
    };
    let (from, to) = (1.0f32, 4.0f32);
    let hides: f32 = drops
        .iter()
        .filter(|drop| (from..to).contains(&drop.position.distance(EYE)))
        .map(|drop| drop.alpha * drop.size[0] * drop.size[1] * 0.47)
        .sum();
    let solid = 4.0 * (0.6f32.sin().powi(2)).asin();
    let volume = solid * (to.powi(3) - from.powi(3)) / 3.0;
    let is = 0.75 * 0.5 * shower().rain_takes * volume;
    assert!((hides / is - 1.0).abs() < 0.15, "{hides} m² of {is}");
}

/// Over one half of the ground is a roof, 3 m up.
#[test]
fn it_rains_on_a_roof_and_not_under_it() {
    let Some(drops) = falls(shower(), Some(3.0), false) else {
        return;
    };
    let mut open = 0;
    for Fallen { position: p, .. } in &drops {
        assert!(p.y > -0.1, "under the ground: {p}");
        assert!(p.x < 0.01 || p.y > 2.9, "under the roof: {p}");
        open += usize::from(p.x < 0.0 && p.y < 2.9);
    }
    assert!(open > 200, "{open} of {} beside it", drops.len());

    let splashes = falls(shower(), Some(3.0), true).unwrap();
    assert!(splashes.len() > 100, "{} splashes", splashes.len());
    for Fallen { position: p, .. } in &splashes {
        let on = if p.x > 0.0 { 3.0 } else { 0.0 };
        assert!((p.y - on).abs() < 0.08, "a splash in the air: {p}");
    }
}

/// Drops end at the sea, and splash there and not on its ground.
#[test]
fn it_rains_on_the_sea_and_not_in_it() {
    let sea = crate::fall::Falling {
        drop_colour: glam::Vec3::ONE,
        drop_size: 1.0,
        drop_speed: 1.0,
        liquid: Some(-0.7),
        ..shower()
    };
    let Some(drops) = falls(sea, Some(0.0), false) else {
        return;
    };
    assert!(drops.iter().all(|drop| drop.position.y > 0.9));
    let splashes = falls(sea, Some(0.0), true).unwrap();
    assert!(!splashes.is_empty());
    assert!(splashes.iter().all(|s| (s.position.y - 1.0).abs() < 0.08));
}

/// Flakes are wider than drops and leave shorter lines.
#[test]
fn snow_falls_in_flakes() {
    let snow = crate::fall::Falling {
        rain: 0.0,
        rain_takes: 0.0,
        snow: 1.0,
        snow_takes: 2.5e-3,
        ..shower()
    };
    let (Some(drops), Some(flakes)) = (falls(shower(), None, false), falls(snow, None, false))
    else {
        return;
    };
    let near = |all: &[Fallen]| -> [f32; 2] {
        let near: Vec<_> = all
            .iter()
            .filter(|one| one.position.distance(EYE) < 3.0)
            .map(|one| one.size)
            .collect();
        assert!(near.len() > 20, "{} near", near.len());
        [0, 1].map(|i| near.iter().map(|size| size[i]).sum::<f32>() / near.len() as f32)
    };
    let ([thin, long], [wide, short]) = (near(&drops), near(&flakes));
    assert!(wide > 1.5 * thin && long > 3.0 * short);
    assert!(long > 20.0 * thin && short < 6.0 * wide);
}

/// Timed bursts play at their times, once a run, for as many runs as there
/// are; a restart plays them again.
#[test]
fn timed_bursts_follow_the_run() {
    let mut e = still();
    e.duration = 0.5;
    e.loops = 2;
    e.delay = 0.1;
    e.set_bursts([(0.0, 10.0, 0.0), (0.25, 5.0, 0.0)]);
    let Some(mut player) = Player::new(&[&[e]]) else {
        return;
    };
    let playing = at(0, [0.0; 3], 0);
    let after = |player: &mut Player, row: ParticleInstanceRow, steps: u32| {
        for _ in 0..steps {
            player.step(&[row]);
        }
        player.alive().len()
    };
    // Delay 6 steps, run 30 steps.
    assert_eq!(after(&mut player, playing, 5), 0);
    assert_eq!(after(&mut player, playing, 10), 10, "the first burst");
    assert_eq!(after(&mut player, playing, 10), 15, "the second");
    assert_eq!(after(&mut player, playing, 60), 30, "both runs, no third");
    let again = ParticleInstanceRow {
        restarts: 1,
        ..playing
    };
    assert_eq!(after(&mut player, again, 60), 60, "restarted");
}

/// An axis-aligned box collider.
fn slab(centre: [f32; 3], half: [f32; 3]) -> PlacedCollider {
    let row = |i: usize| {
        let mut row = [0.0; 4];
        row[i] = 1.0;
        row[3] = -centre[i];
        row
    };
    PlacedCollider {
        inv: [row(0), row(1), row(2)],
        centre: [centre[0], centre[1], centre[2], 0.0],
        kind: shape::BOX,
        dims: [half[0], half[1], half[2], 0.0],
        ..Zeroable::zeroed()
    }
}

/// On a planet's side, and below it, they rise and fall by the up there: the
/// same flight, turned.
#[test]
fn particles_fall_toward_the_ground_they_are_over() {
    let mut e = still();
    e.shape = emitter_shapes::BOX;
    e.velocity = [2.0, 10.0, -1.0, 0.0];
    e.acceleration = [0.0, -9.8, 0.0, 0.1];
    let Some(mut player) = Player::new(&[&[e], &[e], &[e], &[e]]) else {
        return;
    };
    let ups = [
        [0.0, 1.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, -1.0, 0.0],
        [0.6, 0.0, -0.8],
    ];
    let rows = ups.map(|[x, y, z]| [x, y, z, 0.0]);
    let rows: Vec<_> = (0..4)
        .map(|row| ParticleInstanceRow {
            up: rows[row],
            ..at(row as u32, [0.0; 3], 1)
        })
        .collect();
    for _ in 0..60 {
        player.step(&rows);
    }
    let alive = player.alive();
    let end = |row: u32| {
        let p = alive.iter().find(|p| p.owner == row).expect("it flies");
        // Its birth within the first step is its own chance.
        (
            glam::Vec3::from(p.position),
            p.age,
            glam::Vec3::from(p.velocity),
        )
    };
    let (_, age, level) = end(0);
    for (row, up) in ups.into_iter().enumerate() {
        let up = glam::Vec3::from(up);
        let (position, own_age, velocity) = end(row as u32);
        let turn = glam::Quat::from_rotation_arc(glam::Vec3::Y, up);
        let later = (own_age - age).abs() * 12.0 + 1e-3;
        let away = velocity.distance(turn * level);
        // Upside down there is more than one least turn.
        let away = if up.y < -0.9 {
            (velocity.dot(up) - level.y).abs()
        } else {
            away
        };
        assert!(away < later, "{up}: {velocity} against {}", turn * level);
        // Ten up and half of 9.8 down, less what the air takes.
        let height = position.dot(up);
        assert!((4.0..5.5).contains(&height), "{up}: {height} m up");
    }
}

/// The air takes along what it slows, as far as the emitter is open to the
/// wind; what it does not slow flies on.
#[test]
fn the_wind_takes_along_what_the_air_slows() {
    let slowed = |drag: f32, wind: f32| {
        let mut e = still();
        e.velocity = [0.0, 0.0, 4.0, 0.0];
        e.acceleration[3] = drag;
        e.wind = wind;
        e
    };
    let emitters = [
        slowed(2.0, 1.0),
        slowed(2.0, 0.5),
        slowed(2.0, 0.0),
        slowed(0.0, 1.0),
    ];
    let Some(mut player) = Player::new(&emitters.each_ref().map(std::slice::from_ref)) else {
        return;
    };
    player.wind[0] = 6.0;
    let rows: Vec<_> = (0..4).map(|row| at(row, [0.0; 3], 1)).collect();
    for _ in 0..60 {
        player.step(&rows);
    }
    let left = |age: f32, drag: f32| (-drag * age).exp();
    for (row, (drag, wind)) in [(2.0, 6.0), (2.0, 3.0), (2.0, 0.0), (0.0, 6.0)]
        .into_iter()
        .enumerate()
    {
        let alive = player.alive();
        let p = alive
            .iter()
            .find(|p| p.owner == row as u32)
            .expect("it flies");
        // It is slowed from the step it is born in, so a step more or less.
        let kept = left(p.age, drag);
        let close = |is: f32, should: f32| (is - should).abs() < 6.0 * drag * DT + 1e-3;
        assert!(close(p.velocity[0], wind * (1.0 - kept)), "{row}: {p:?}");
        assert!(close(p.velocity[2], 4.0 * kept), "{row}: {p:?}");
    }
}

/// Fast particles fall onto a thin floor and none gets through, among more
/// colliders than a component can meet; they bounce and come to rest on it.
#[test]
fn particles_meet_the_colliders_in_their_reach() {
    let mut e = still();
    e.flags = emitter_flags::COLLIDES;
    e.shape = emitter_shapes::SPHERE;
    e.shape_size = [0.5, 0.0, 0.0, 0.0];
    e.velocity = [0.0, -30.0, 0.0, 0.0];
    e.acceleration = [0.0, -9.8, 0.0, 0.0];
    e.collision_radius = 1.0;
    e.bounce = 0.2;
    e.friction = 0.2;
    let mut ghost = e;
    ghost.flags = 0;
    let Some(mut player) = Player::new(&[&[e], &[ghost]]) else {
        return;
    };
    // The floor's top is at 0; the others are far away and come first.
    player.colliders = (0..500)
        .map(|i| slab([1000.0 + i as f32 * 3.0, 0.0, 0.0], [1.0; 3]))
        .chain([slab([0.0, -0.05, 0.0], [50.0, 0.05, 50.0])])
        .collect();
    let rows = [at(0, [0.0, 5.0, 0.0], 300), at(1, [0.0, 5.0, 0.0], 50)];
    let mut highest = 0.0f32;
    for step in 0..240 {
        player.step(&rows);
        if step % 8 == 0 || step == 239 {
            for p in player.alive().iter().filter(|p| p.owner == 0) {
                assert!(
                    p.position[1] > 0.1 - 1e-3,
                    "step {step}: through the floor: {p:?}"
                );
                if step > 20 {
                    highest = highest.max(p.position[1]);
                }
            }
        }
    }
    assert!(highest > 1.0, "they bounced: {highest}");
    let (resting, falling): (Vec<_>, Vec<_>) =
        player.alive().into_iter().partition(|p| p.owner == 0);
    assert_eq!(resting.len(), 300);
    for p in &resting {
        assert!(p.position[1] < 0.35, "come to rest: {p:?}");
    }
    assert!(
        falling.iter().all(|p| p.position[1] < -10.0),
        "those that do not collide fall on"
    );
}

/// Particles stay where they were when the frame's origin moves, and those
/// that follow move with their owner.
#[test]
fn particles_hold_their_place_in_the_world() {
    let mut follows = still();
    follows.flags = emitter_flags::FOLLOWS;
    let Some(mut player) = Player::new(&[&[still()], &[follows]]) else {
        return;
    };
    let place = |x: f32| [at(0, [x, 0.0, 0.0], 10), at(1, [x, 0.0, 0.0], 10)];
    player.step(&place(2.0));
    let xs = |player: &Player, row: u32| -> Vec<f32> {
        player
            .alive()
            .iter()
            .filter(|p| p.owner == row)
            .map(|p| p.position[0])
            .collect()
    };
    let close = |xs: Vec<f32>, to: f32| {
        assert_eq!(xs.len(), 10);
        assert!(xs.iter().all(|x| (x - to).abs() < 1e-4), "{xs:?} at {to}");
    };
    // The owner goes 3 on: one is left behind, one goes along.
    player.step(&place(5.0));
    close(xs(&player, 0), 2.0);
    close(xs(&player, 1), 5.0);
    // The origin moves by 100: everything reads 100 less.
    player.origin_shift = [100.0, 0.0, 0.0];
    player.step(&place(-95.0));
    close(xs(&player, 0), -98.0);
    close(xs(&player, 1), -95.0);
}

/// On a planet the frame's origin follows the camera. Whatever it did since the
/// last step, also while nothing was drawn, a particle is where it was born.
#[test]
fn particles_far_from_the_middle_of_the_world_hold_their_place() {
    use glam::DVec3;
    let Some(mut player) = Player::new(&[&[still()]]) else {
        return;
    };
    let home = DVec3::new(6_371_000.25, -1_200.5, 3_000_000.75);
    let mut shift = crate::OriginShift::default();
    // Each list: where the origin was in the frames up to a step.
    let frames: [&[DVec3]; 4] = [
        &[home],
        &[home + DVec3::new(1024.0, 0.0, 0.0)],
        &[
            home + DVec3::new(2048.0, -512.0, 0.0),
            DVec3::ZERO,
            home + DVec3::new(-1024.0, 256.0, 4096.0),
        ],
        &[home],
    ];
    for origins in frames {
        for origin in origins {
            shift.follow(*origin);
        }
        let origin = *origins.last().unwrap();
        player.origin_shift = shift.pending();
        shift.applied();
        let relative = (home - origin).as_vec3().to_array();
        player.step(&[at(0, relative, 10)]);
        let alive = player.alive();
        assert_eq!(alive.len(), 10);
        for particle in alive {
            let there = DVec3::from(particle.position.map(f64::from)) + origin;
            assert!(
                there.distance(home) < 1e-3,
                "{there} and not {home}, seen from {origin}"
            );
        }
    }
    assert_eq!(shift.pending(), [0.0; 3]);
}

/// A particle that follows its owner keeps its place beside it for life, so it
/// is born where the owner is, not along the way the owner flew in the step;
/// one that stays in the world is born along that way.
#[test]
fn a_fast_owners_followers_are_born_at_it() {
    let mut follows = still();
    follows.flags = emitter_flags::FOLLOWS;
    let Some(mut player) = Player::new(&[&[still()], &[follows]]) else {
        return;
    };
    let place = |x: f32, burst: u32| [at(0, [x, 0.0, 0.0], burst), at(1, [x, 0.0, 0.0], burst)];
    player.step(&place(0.0, 0));
    // Born in a step the owner flies 10 m in, then one more step of flight.
    player.step(&place(10.0, 100));
    player.step(&place(20.0, 100));
    let alive = player.alive();
    let xs = |row: u32| -> Vec<f32> {
        let xs: Vec<f32> = alive
            .iter()
            .filter(|p| p.owner == row)
            .map(|p| p.position[0])
            .collect();
        assert_eq!(xs.len(), 100);
        xs
    };
    let followers = xs(1);
    assert!(
        followers.iter().all(|x| (x - 20.0).abs() < 1e-3),
        "at the owner: {followers:?}"
    );
    let left = xs(0);
    let (lo, hi) = left
        .iter()
        .fold((f32::MAX, f32::MIN), |(lo, hi), &x| (lo.min(x), hi.max(x)));
    assert!(
        (0.0..1.0).contains(&lo) && hi > 9.0 && hi <= 10.0,
        "along the way: {lo} to {hi}"
    );
}

/// The component at row 0 as a timeline has it, at `time`.
fn timed(time: f32, stop: f32) -> ParticleInstanceRow {
    ParticleInstanceRow {
        flags: instance_flags::LIVE | instance_flags::SPAWNING | instance_flags::TIMED,
        play: [time, stop, 0.0, 0.0],
        ..at(0, [0.0; 3], 0)
    }
}

/// Two seconds of life going up at a metre a second, 30 a second, and a burst
/// of 16 half a second in.
fn rising() -> ParticleEmitterRow {
    let mut row = still();
    row.rate = 30.0;
    row.lifetime = 2.0;
    row.velocity = [0.0, 1.0, 0.0, 0.0];
    row.set_bursts([(0.5, 16.0, 0.0)]);
    row
}

/// The particles still within their life, by their randomness: it, age and
/// height.
fn shown(player: &Player) -> Vec<(u32, f32, f32)> {
    let mut shown: Vec<_> = player
        .alive()
        .iter()
        .filter(|p| p.age < p.lifetime)
        .map(|p| (p.seed, p.age, p.position[1]))
        .collect();
    shown.sort_by_key(|p| p.0);
    shown
}

fn same_particles(a: &[(u32, f32, f32)], b: &[(u32, f32, f32)]) {
    assert_eq!(a.len(), b.len(), "as many");
    for (a, b) in a.iter().zip(b) {
        assert_eq!(a.0, b.0, "the same ones");
        assert!((a.1 - b.1).abs() < 1e-3, "age {} and {}", a.1, b.1);
        assert!((a.2 - b.2).abs() < 1e-3, "height {} and {}", a.2, b.2);
    }
}

/// What a timed component shows at a time is the same whether it played
/// there, jumped there or came back to it, and each particle's age is the time
/// since its moment of birth.
#[test]
fn a_timed_effect_is_a_function_of_its_time() {
    let Some(mut player) = Player::new(&[&[rising()]]) else {
        return;
    };
    // Played there, a sixtieth of a second at a time.
    for step in 0..=180 {
        player.step(&[timed(step as f32 / 60.0, crate::NO_STOP)]);
    }
    let played = shown(&player);
    // The last two seconds of 30 a second; the burst has died.
    assert!((59..=61).contains(&played.len()), "{}", played.len());
    assert!(
        played.iter().all(|p| (p.1 - p.2).abs() < 1e-3),
        "a metre a second of age"
    );

    player.step(&[timed(10.0, crate::NO_STOP)]);
    player.step(&[timed(3.0, crate::NO_STOP)]);
    same_particles(&played, &shown(&player));
    player.step(&[timed(3.0, crate::NO_STOP)]);
    same_particles(&played, &shown(&player));

    // Back to where the burst lives.
    player.step(&[timed(1.0, crate::NO_STOP)]);
    let early = shown(&player);
    assert!((45..=47).contains(&early.len()), "{}", early.len());
    let of_the_burst = early.iter().filter(|p| (p.1 - 0.5).abs() < 1e-3).count();
    assert!((16..=17).contains(&of_the_burst), "{of_the_burst}");

    player.step(&[timed(-1.0, crate::NO_STOP)]);
    assert!(shown(&player).is_empty(), "before its start");
    player.step(&[timed(0.0, crate::NO_STOP)]);
    assert!(shown(&player).is_empty());
}

/// Nothing is born from the stop on, a hidden one comes back as it was, and a
/// component let go of spawns on its own clock again.
#[test]
fn a_timed_effect_stops_hides_and_is_let_go() {
    let Some(mut player) = Player::new(&[&[rising()]]) else {
        return;
    };
    player.step(&[timed(2.0, 1.0)]);
    let stopped = shown(&player);
    // A second of 30, and the burst, from a jump straight past the stop.
    assert!((45..=47).contains(&stopped.len()), "{}", stopped.len());
    assert!(stopped.iter().all(|p| p.1 >= 1.0 - 1e-3));
    player.step(&[timed(2.1, 1.0)]);
    assert!(shown(&player).len() < stopped.len() + 1, "no more are born");

    let hidden = ParticleInstanceRow {
        hidden: 1,
        ..timed(2.0, 1.0)
    };
    player.step(&[hidden]);
    assert!(player.alive().is_empty());
    player.step(&[timed(2.0, 1.0)]);
    same_particles(&stopped, &shown(&player));

    // The stop taken away, at the same time: what it cut off is back.
    player.step(&[timed(2.0, crate::NO_STOP)]);
    assert!(shown(&player).len() > stopped.len());

    let before = player.alive().len();
    for _ in 0..30 {
        player.step(&[at(0, [0.0; 3], 0)]);
    }
    let after = player.alive();
    assert!(
        after.iter().any(|p| p.age < 0.1),
        "it spawns by itself: {} then {}",
        before,
        after.len()
    );
}

/// A jump that may take only one step per particle still spawns them all, at
/// the right ages.
#[test]
fn a_jump_keeps_its_particles_when_the_budget_is_small() {
    let Some(mut player) = Player::new(&[&[rising()]]) else {
        return;
    };
    player.catch_up = 0;
    player.step(&[timed(1.9, crate::NO_STOP)]);
    let jumped = shown(&player);
    assert!((72..=74).contains(&jumped.len()), "{}", jumped.len());
    assert!(jumped.iter().all(|p| (p.1 - p.2).abs() < 1e-3));
}

/// Another level takes the rows of the one before: its particles are gone with
/// it, all at once, the new ones start afresh, and with no level the pool is
/// whole again.
#[test]
fn a_level_change_takes_its_particles_along() {
    let mut steady = still();
    steady.rate = 600.0;
    let Some(mut player) = Player::new(&[&[steady], &[still()]]) else {
        return;
    };
    let before = [at(0, [0.0; 3], 0), at(1, [3.0, 0.0, 0.0], 200)];
    for _ in 0..30 {
        player.step(&before);
    }
    assert!(player.alive().len() > 450, "{}", player.alive().len());

    // The new level's components came by the same rows, after the old ones.
    let next = |row, x, burst| ParticleInstanceRow {
        generation: 2,
        ..at(row, [x, 0.0, 0.0], burst)
    };
    player.step(&[next(0, 50.0, 0), next(1, 60.0, 30)]);
    let alive = player.alive();
    assert!(
        alive.iter().all(|p| p.position[0] >= 50.0 && p.age <= DT),
        "one of the old level's is left"
    );
    assert_eq!(player.alive_of(1), 30, "its own burst");
    assert!((9..=11).contains(&player.alive_of(0)), "its rate afresh");

    // No level at all (`alive` checks that every slot is free).
    player.step(&[]);
    assert!(player.alive().is_empty());
}

/// With the last component the pass gives the pool's memory back, and has it
/// whole again when one comes.
#[test]
fn a_level_without_particles_holds_no_pool() {
    let Some(player) = Player::new(&[&[still()]]) else {
        return;
    };
    let (device, queue) = (&player.device, &player.queue);
    let mut pass = crate::CoronaPass::new(
        device,
        queue,
        crate::CoronaBuild {
            format: wgpu::TextureFormat::Rgba16Float,
            reactive: true,
            traced: false,
            settings: Default::default(),
            falls: Default::default(),
            is_sheltered: false,
        },
    );
    let held = |pass: &crate::CoronaPass| {
        let simulated = pass.simulation.result();
        let sprites = pass.shading.sprites(&pass.no_rows);
        simulated.particles.size() + simulated.live.size() + sprites.sprites.size()
    };
    pass.set_capacity(device, POOL, 0);
    let playing = held(&pass);
    assert!(playing > u64::from(POOL) * crate::sim::PARTICLE_BYTES);
    helio_core::RenderPass::on_leave(&mut pass, device);
    let left = held(&pass);
    assert!(left < 1024, "{left} bytes are left of {playing}");
    pass.set_capacity(device, POOL, 0);
    assert_eq!(held(&pass), playing);
}

/// Components with emitters of every sort in one place, each starting,
/// stopping, hiding, restarting, leaving and coming back as another all the
/// time, in a pool too small for them: no slot is lost or used twice, nobody
/// has more than it may, and no particle outlives who made it.
#[test]
fn effects_that_start_and_stop_all_the_time_lose_no_slot() {
    const COMPONENTS: u32 = 48;
    let mut sparks = still();
    sparks.rate = 4000.0;
    sparks.lifetime = 0.2;
    sparks.lifetime_variation = 0.1;
    sparks.flags = emitter_flags::COLLIDES;
    sparks.velocity_variation = [6.0; 4];
    sparks.additive = 1.0;
    sparks.max_particles = 120;
    let mut smoke = still();
    smoke.rate = 300.0;
    smoke.lifetime = 1.5;
    smoke.lighting = 1.0;
    smoke.flags = emitter_flags::FOLLOWS | emitter_flags::ORIENTED;
    smoke.max_particles = 200;
    let mut burst = still();
    burst.lifetime = 0.4;
    burst.duration = 0.1;
    burst.set_bursts([(0.0, 90.0, 20.0), (0.05, 40.0, 0.0)]);
    let kinds: [&[ParticleEmitterRow]; 4] = [
        &[sparks, smoke, burst],
        &[smoke],
        &[burst, sparks],
        &[sparks],
    ];
    let effects: Vec<_> = (0..COMPONENTS).map(|i| kinds[i as usize % 4]).collect();
    let Some(mut player) = Player::new(&effects) else {
        return;
    };
    player.colliders = vec![slab([0.0, -1.0, 0.0], [20.0, 0.5, 20.0])];
    let mut unlit = Unlit::new(&player.device, POOL);
    let camera = camera_at(&player.device, glam::Vec3::Z * 10.0, 1.0);
    let mut chance = 0x2545_f491u32;
    let mut one_in = |n: u32| {
        chance ^= chance << 13;
        chance ^= chance >> 17;
        chance ^= chance << 5;
        chance.is_multiple_of(n)
    };
    let mut components: Vec<_> = (0..COMPONENTS)
        .map(|row| {
            let mut component = at(row, [0.1 * (row % 7) as f32, 0.0, 0.0], 0);
            component.textures = [7, crate::NO_TEXTURE, crate::PENDING_TEXTURE, 9, 0, 0, 0, 0];
            component
        })
        .collect();
    let mut fullest = 0;
    for step in 0..200 {
        for component in &mut components {
            if one_in(5) {
                component.flags ^= instance_flags::SPAWNING;
            }
            if one_in(7) {
                component.flags ^= instance_flags::LIVE;
            }
            if one_in(9) {
                component.hidden ^= 1;
            }
            component.restarts += u32::from(one_in(6));
            component.generation += u32::from(one_in(20));
            component.burst_total += 25 * u32::from(one_in(8));
        }
        // The join leaves out the disabled ones and closes the gaps.
        let placed: Vec<_> = components
            .iter()
            .filter(|component| component.flags & instance_flags::LIVE != 0)
            .copied()
            .collect();
        player.step_then(&placed, |device, queue, cmds, rows, particles| {
            unlit.record(device, queue, cmds, &camera, rows, particles, None);
        });
        if step % 5 != 0 {
            continue;
        }
        let alive = player.alive();
        fullest = fullest.max(alive.len());
        let mut of = std::collections::HashMap::<_, u32>::new();
        for p in &alive {
            let who = &components[p.owner as usize];
            assert!(
                who.flags & instance_flags::LIVE != 0 && who.hidden == 0,
                "step {step}: a particle of one that is gone"
            );
            assert_eq!(p.tag >> 3, who.generation, "step {step}: another's");
            *of.entry((p.owner, p.tag % 8)).or_default() += 1;
        }
        for ((owner, emitter), count) in of {
            let most = effects[owner as usize][emitter as usize].max_particles;
            assert!(count <= most, "step {step}: {count} of at most {most}");
        }
        let seen = player.read(&unlit.shading.seen);
        assert!(seen[0] as usize <= alive.len() && seen[1] <= seen[0]);
    }
    assert_eq!(fullest, POOL as usize, "the pool was never full");
    player.step(&[]);
    assert!(player.alive().is_empty());
}

/// Sprites are behind what is nearer in the scene's depth, whatever wrote it
/// there: opaque meshes and voxels alike. They write no depth, and mark the
/// temporal mask where they show only.
#[test]
fn what_is_nearer_hides_the_particles_behind_it() {
    use crate::draw::{DrawInputs, DrawTarget, SpriteDraw};
    const SIDE: u32 = 64;
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
    let mut dense = still();
    dense.shape = emitter_shapes::BOX;
    dense.shape_size = [4.0, 4.0, 0.0, 0.0];
    dense.size = 1.5;
    dense.brightness = 1.0;
    let mut only_light = dense;
    only_light.additive = 1.0;
    for (emitter, covers) in [(dense, true), (only_light, false)] {
        let Some(mut player) = Player::new(&[&[emitter]]) else {
            return;
        };
        let device = player.device.clone();
        let queue = player.queue.clone();
        let camera = camera_at(&device, glam::Vec3::Z * 10.0, 0.6);
        let mut unlit = Unlit::new(&device, POOL);
        let mut draw = SpriteDraw::new(
            &device,
            &queue,
            DrawTarget::Scene {
                format: FORMAT,
                reactive: true,
            },
        );
        let target = |format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: SIDE,
                    height: SIDE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: usage | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let copied = wgpu::TextureUsages::COPY_SRC;
        let color = target(FORMAT, copied);
        let mask = target(crate::REACTIVE_FORMAT, copied);
        let depth = target(
            wgpu::TextureFormat::Depth32Float,
            copied | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let [color_view, mask_view, depth_view] =
            [&color, &mask, &depth].map(|texture| texture.create_view(&Default::default()));

        // A wall 5 m from the eye over the left half, one 15 m from it over
        // the right; the particles are at 10 m.
        let proj = helio_core::depth::perspective(0.6, 1.0, 0.1);
        let at_depth = |metres: f32| {
            let clip = proj * glam::Vec4::new(0.0, 0.0, -metres, 1.0);
            clip.z / clip.w
        };
        let (near, far) = (at_depth(5.0), at_depth(15.0));
        let walls = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    "@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
                        let p = vec2<f32>(f32(i % 2u) * 4.0 - 1.0, f32(i / 2u) * 4.0 - 1.0);
                        return vec4<f32>(p, 0.0, 1.0);
                    }}
                    @fragment fn fs(@builtin(position) p: vec4<f32>) -> @builtin(frag_depth) f32 {{
                        return select({far:?}, {near:?}, p.x < {}.0);
                    }}",
                    SIDE / 2
                )
                .into(),
            ),
        });
        let walls = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &walls,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &walls,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let stand_in = helio_mats::MaterialStandIn::new(&device, &queue);

        player.step(&[at(0, [0.0; 3], 0)]);
        player.step_then(
            &[at(0, [0.0; 3], 400)],
            |device, queue, cmds, rows, particles| {
                unlit.record(device, queue, cmds, &camera, rows, particles, None);
                let mut pass = cmds.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&walls);
                pass.draw(0..3, 0..1);
                drop(pass);
                let cleared = |view| {
                    Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })
                };
                let mut pass = cmds.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[cleared(&color_view), cleared(&mask_view)],
                    depth_stencil_attachment: Some(helio_mats::feedback::depth_attachment(
                        &depth_view,
                    )),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                draw.record(
                    device,
                    &mut pass,
                    &unlit.shading.sprites(&camera),
                    &DrawInputs {
                        portals: None,
                        depth: &depth_view,
                        medium: None,
                        textures: stand_in.textures(),
                    },
                );
            },
        );
        let color = player.texels(&color, 8);
        let mask = player.texels(&mask, 1);
        let depth = player.texels(&depth, 4);
        let half = |texel: &[u8], i: usize| {
            half_to_f32(u16::from_le_bytes([texel[2 * i], texel[2 * i + 1]]))
        };
        let (mut shown, mut masked) = (0, 0);
        for (i, texel) in color.chunks(8).enumerate() {
            let behind = (i as u32 % SIDE) < SIDE / 2;
            let (light, alpha) = (half(texel, 0), half(texel, 3));
            if behind {
                assert_eq!((light, alpha, mask[i]), (0.0, 0.0, 0), "pixel {i}");
            } else {
                shown += u32::from(light > 0.05);
                masked += u32::from(mask[i] > 10);
                assert!(covers || alpha == 0.0, "what only lights hides {alpha}");
            }
            let wall = if behind { near } else { far };
            let at = f32::from_le_bytes(depth[4 * i..4 * i + 4].try_into().unwrap());
            assert!((at - wall).abs() < 1e-6, "pixel {i}: a sprite wrote depth");
        }
        let half_the_frame = SIDE * SIDE / 2;
        assert!(shown > half_the_frame * 9 / 10, "{shown} pixels show them");
        assert!(masked > half_the_frame * 9 / 10, "{masked} pixels masked");
    }
}
