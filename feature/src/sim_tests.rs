//! The simulation run on an adapter, its particles read back. Skips without
//! one (lavapipe works).

use std::sync::{Mutex, MutexGuard};

use bytemuck::Zeroable;
use helio_core::cmd::CommandRecorder;
use helio_frame_api::collision::{shape, PlacedCollider};
use wgpu::util::DeviceExt;

use crate::sim::{SimFrame, SimInputs, Simulation};
use crate::{
    emitter_flags, emitter_shapes, instance_flags, ParticleEmitterRow, ParticleInstanceRow,
    MAX_PARTICLE_INSTANCES, PARTICLE_EFFECT_EMITTERS,
};

const DT: f32 = 1.0 / 60.0;
const POOL: u32 = 4096;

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
            _serial: serial,
        })
    }

    /// One step with `placed` as the join's packed rows.
    fn step(&mut self, placed: &[ParticleInstanceRow]) {
        let buffer = |bytes: &[u8]| {
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: None,
                    contents: bytes,
                    usage: wgpu::BufferUsages::STORAGE,
                })
        };
        let mut rows = vec![ParticleInstanceRow::zeroed(); MAX_PARTICLE_INSTANCES as usize];
        rows[..placed.len()].copy_from_slice(placed);
        let instances = buffer(bytemuck::cast_slice(&rows));
        let effects = buffer(bytemuck::cast_slice(&self.effects));
        let emitters = buffer(bytemuck::cast_slice(&self.emitters));
        let colliders = buffer(bytemuck::cast_slice(&self.colliders));
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.sim.step(
            &self.device,
            &self.queue,
            &mut CommandRecorder::from_encoder(&mut encoder),
            &SimInputs {
                instances: &instances,
                effects: &effects,
                emitters: &emitters,
                colliders: &colliders,
            },
            SimFrame {
                dt: DT,
                origin_shift: self.origin_shift,
                ..Zeroable::zeroed()
            },
        );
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

    // More than there is: it gets what is free.
    player.step(&[playing, at(1, [0.0; 3], POOL * 2)]);
    let taken = player.alive();
    assert_eq!(taken.len(), POOL as usize);
    // Gone, its slots are free again (`alive` checks the counts).
    player.step(&[playing]);
    assert!(player.alive().len() < 300);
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
