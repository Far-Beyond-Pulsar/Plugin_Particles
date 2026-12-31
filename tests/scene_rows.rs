//! The plugin's rows as its passes read them: particle emitters, authored as
//! component instances, placed at their owners by the join, with the emitters
//! each one plays from its own fields or its effect file. Read back from the
//! GPU. Needs a GPU adapter (lavapipe works); skips without one.

use std::sync::{Arc, Mutex, MutexGuard};

// The plugin as a game links it: its root, with every registration.
use particles_plugin as _;

use engine_backend::scene::{
    SceneWorldExt, SpawnObject, Transform, TransformValue, Visibility, attachments,
};
use helio_core::ENTITY_GENERATIONS_KEY;
use helio_pass_corona::{
    NO_TEXTURE, PENDING_TEXTURE, ParticleEmitterRow, ParticleInstanceRow, instance_flags,
};
use helio_scene_join::{
    BufferHandle, BufferKey, OBJECT_SPACE_KEY, SceneBufferProjection, SceneDerivation,
    SceneDerivationContext,
};
use particles_component::ParticleEmitterComponent;
use pulsar_scenedb::{Entity, SceneDb};

fn device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        ..Default::default()
    }))
    .ok()?;
    Some((Arc::new(device), Arc::new(queue)))
}

struct Join {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    join: Box<dyn SceneDerivation>,
    world_origin: glam::DVec3,
    /// The coordinate space of each object, as the hierarchy's resolve says it. None:
    /// it says nothing.
    spaces: Option<wgpu::Buffer>,
}

impl Join {
    fn run(&mut self, scene: &mut SceneDb) -> SceneBufferProjection {
        // As the renderer does before it flushes (hidden rows).
        engine_backend::scene::shown::publish(&mut scene.world);
        scene.step();
        let mirror = scene.world.gpu_mirror().expect("mirror attached").clone();
        let mut inputs = SceneBufferProjection::from_store_all(mirror.store());
        let mut generations = None;
        mirror
            .generations()
            .with_buffer(&mut |buffer| generations = Some(buffer.clone()));
        inputs.insert(
            ENTITY_GENERATIONS_KEY,
            BufferHandle {
                buffer: generations.unwrap(),
                epoch: mirror.generations().epoch(),
                row_bytes: 4,
                content_generation: 0,
            },
        );
        if let Some(buffer) = &self.spaces {
            let handle = BufferHandle {
                buffer: buffer.clone(),
                epoch: 1,
                row_bytes: 4,
                content_generation: 1,
            };
            inputs.insert(OBJECT_SPACE_KEY, handle);
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let output = self.join.derive(
            &SceneDerivationContext {
                device: &self.device,
                queue: &self.queue,
                inputs: &inputs,
                world_origin: self.world_origin,
            },
            &mut encoder,
        );
        self.queue.submit([encoder.finish()]);
        for (key, handle) in output.buffers {
            inputs.insert(key, handle);
        }
        inputs
    }

    fn read<T: bytemuck::Pod>(&self, out: &SceneBufferProjection, key: &'static str) -> Vec<T> {
        let buffer = &out.get(BufferKey::of(key)).expect("published").buffer;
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
        let out = bytemuck::cast_slice(&staging.slice(..).get_mapped_range().unwrap()).to_vec();
        staging.unmap();
        out
    }
}

fn place(scene: &mut SceneDb, name: &str, transform: Transform) -> Entity {
    let object = scene
        .world
        .spawn_object(SpawnObject::new(name))
        .expect("spawn object");
    *scene.world.get_mut::<Transform>(object).unwrap() = transform;
    object
}

fn at(position: [f64; 3]) -> Transform {
    Transform::new(TransformValue {
        position,
        ..TransformValue::default()
    })
}

/// The placed rows, in their order.
fn placed(join: &Join, out: &SceneBufferProjection) -> Vec<ParticleInstanceRow> {
    let rows: Vec<ParticleInstanceRow> = join.read(out, "corona_emitters");
    let count = rows.iter().take_while(|row| row.flags != 0).count();
    assert!(
        rows[count..].iter().all(|row| row.flags == 0),
        "placed rows are packed into the leading rows"
    );
    rows[..count].to_vec()
}

/// The emitters the component at `row` plays.
fn played(join: &Join, out: &SceneBufferProjection, row: u32) -> (u32, Vec<ParticleEmitterRow>) {
    let handles: Vec<[u32; 2]> =
        join.read(out, helio_pass_corona::PARTICLE_EMITTERS_HANDLES.name());
    let pool: Vec<ParticleEmitterRow> =
        join.read(out, helio_pass_corona::PARTICLE_EMITTERS_BUFFER.name());
    let [first, count] = handles[row as usize];
    (
        first,
        pool[first as usize..(first + count) as usize].to_vec(),
    )
}

/// One test at a time holds a device (Pulsar-Native#1647).
static SERIAL: Mutex<()> = Mutex::new(());

struct Scene {
    db: SceneDb,
    join: Join,
    /// Let go after the device.
    _serial: MutexGuard<'static, ()>,
}

impl Scene {
    fn new() -> Option<Self> {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let Some((device, queue)) = device() else {
            eprintln!("skipping: no GPU adapter available");
            return None;
        };
        let mut db = SceneDb::new();
        engine_backend::scene::ensure_gpu_mirror(&mut db, Arc::clone(&device), Arc::clone(&queue));
        let join = Join {
            join: engine_backend::scene::environment_join(&device),
            world_origin: glam::DVec3::ZERO,
            spaces: None,
            device,
            queue,
        };
        Some(Self {
            db,
            join,
            _serial: serial,
        })
    }

    fn emitter(&mut self, x: f64, emitter: ParticleEmitterComponent) -> (Entity, Entity) {
        let owner = place(&mut self.db, "emitter", at([x, 2.0, -1.0]));
        let instance =
            pulsar_world_registry::attach_value(&mut self.db.world, owner, emitter).unwrap();
        (owner, instance)
    }

    fn placed(&mut self) -> (SceneBufferProjection, Vec<ParticleInstanceRow>) {
        let out = self.join.run(&mut self.db);
        let rows = placed(&self.join, &out);
        (out, rows)
    }
}

/// An enabled component is placed at its owner under an identity that stays
/// its own; a hidden owner's stays placed and says so, so the pass keeps what
/// it knows of it; a disabled one is not placed.
#[test]
fn components_are_placed_at_their_owners_under_their_own_identity() {
    let Some(mut scene) = Scene::new() else {
        return;
    };
    let (a, _) = scene.emitter(1.0, ParticleEmitterComponent::default());
    let (_, b) = scene.emitter(
        2.0,
        ParticleEmitterComponent {
            emitting: false,
            burst_total: 12,
            effect_scale: 3.0,
            ..Default::default()
        },
    );

    let (_, rows) = scene.placed();
    assert_eq!(rows.len(), 2);
    let at = |row: &ParticleInstanceRow| [row.axes[0][3], row.axes[1][3], row.axes[2][3]];
    assert_eq!(at(&rows[0]), [1.0, 2.0, -1.0]);
    assert_eq!(at(&rows[1]), [2.0, 2.0, -1.0]);
    assert_eq!(rows[0].axes.map(|axis| axis[0]), [1.0, 0.0, 0.0]);
    assert_eq!(
        rows[0].flags,
        instance_flags::LIVE | instance_flags::SPAWNING
    );
    assert_eq!(rows[1].flags, instance_flags::LIVE);
    assert_eq!((rows[1].burst_total, rows[1].size_scale), (12, 3.0));
    let who = |row: &ParticleInstanceRow| (row.row, row.generation);
    assert_ne!(who(&rows[0]), who(&rows[1]));
    assert_eq!([rows[0].hidden, rows[1].hidden], [0, 0]);

    // Hidden: still there, still itself.
    scene.db.world.get_mut::<Visibility>(a).unwrap().visible = false;
    let (_, hidden) = scene.placed();
    assert_eq!(hidden.len(), 2);
    assert_ne!(hidden[0].hidden, 0);
    assert_eq!(who(&hidden[0]), who(&rows[0]));

    // Disabled: gone, and itself again when it is back.
    attachments::set_enabled(&mut scene.db.world, b, false);
    assert_eq!(scene.placed().1.len(), 1);
    attachments::set_enabled(&mut scene.db.world, b, true);
    assert_eq!(who(&scene.placed().1[1]), who(&rows[1]));
}

/// A row says which coordinate space its owner is in, so a view of one of them leaves
/// out the others. Nobody saying any, all are in the world.
#[test]
fn a_row_says_the_space_of_its_owner() {
    use wgpu::util::DeviceExt;
    let Some(mut scene) = Scene::new() else {
        return;
    };
    let (_, _) = scene.emitter(1.0, ParticleEmitterComponent::default());
    let (far_side, _) = scene.emitter(2.0, ParticleEmitterComponent::default());
    let spaces = |rows: Vec<ParticleInstanceRow>| rows.iter().map(|r| r.space).collect::<Vec<_>>();
    assert_eq!(spaces(scene.placed().1), [0, 0]);

    let mut of_objects = [0u32; 64];
    of_objects[far_side.index() as usize] = 5;
    let contents = wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(&of_objects),
        usage: wgpu::BufferUsages::STORAGE,
    };
    scene.join.spaces = Some(scene.join.device.create_buffer_init(&contents));
    assert_eq!(spaces(scene.placed().1), [0, 5]);
}

/// The rows are relative to the frame's origin, to the millimetre on a planet
/// too, wherever the origin steps to.
#[test]
fn an_emitter_on_a_planet_is_placed_from_the_frames_origin() {
    let Some(mut scene) = Scene::new() else {
        return;
    };
    let x = 6_371_000.125;
    scene.emitter(x, ParticleEmitterComponent::default());
    for origin in [x - 0.5, x - 1024.0, x + 4096.25] {
        scene.join.world_origin = glam::DVec3::new(origin, 0.0, 0.0);
        let (_, rows) = scene.placed();
        let at = rows[0].axes[0][3];
        let expected = (x - origin) as f32;
        assert!((at - expected).abs() < 1e-3, "{at} and not {expected}");
    }
}

/// Components playing the same emitters share one copy of them on the GPU;
/// what scripts do to one does not split it off, an edit does.
#[test]
fn components_playing_the_same_share_its_emitters() {
    let Some(mut scene) = Scene::new() else {
        return;
    };
    let (_, a) = scene.emitter(1.0, ParticleEmitterComponent::default());
    let (_, b) = scene.emitter(2.0, ParticleEmitterComponent::default());
    let (out, rows) = scene.placed();
    let first = played(&scene.join, &out, rows[0].row);
    assert_eq!(first, played(&scene.join, &out, rows[1].row));
    assert_eq!(
        first.1,
        [ParticleEmitterComponent::default().emitter().to_row()]
    );

    scene
        .db
        .world
        .get_mut::<ParticleEmitterComponent>(a)
        .unwrap()
        .burst_total += 5;
    let (out, rows) = scene.placed();
    assert_eq!(rows[0].burst_total, 5);
    assert_eq!(first, played(&scene.join, &out, rows[0].row));

    scene
        .db
        .world
        .get_mut::<ParticleEmitterComponent>(b)
        .unwrap()
        .emit_rate = 7.0;
    let (out, rows) = scene.placed();
    assert_eq!(first, played(&scene.join, &out, rows[0].row));
    assert_eq!(played(&scene.join, &out, rows[1].row).1[0].rate, 7.0);
}

/// An effect file loads off the frame, plays all its emitters with their
/// images, plays nothing while it is not there, and reloads when it changes.
#[test]
fn an_effect_file_plays_all_its_emitters() {
    let Some(mut scene) = Scene::new() else {
        return;
    };
    let project = tempfile::tempdir().unwrap();
    image::save_buffer(
        project.path().join("puff.png"),
        &[255; 4 * 16],
        4,
        4,
        image::ColorType::Rgba8,
    )
    .unwrap();
    let file = project.path().join("fire.particles");
    engine_fs::virtual_fs::write_file(
        &file,
        br#"{"emitters":[
            {"name":"Flame","rate":30,"additive":1},
            {"name":"Smoke","rate":5,"texture":"puff.png"},
            {"name":"Lost","rate":6,"texture":"nowhere.png"}
        ]}"#,
    )
    .unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());

    let playing = |effect: &str| ParticleEmitterComponent {
        effect: effect.into(),
        ..Default::default()
    };
    scene.emitter(1.0, playing("fire.particles"));
    scene.emitter(2.0, playing("missing.particles"));
    let (out, rows) = scene.placed();
    assert!(
        played(&scene.join, &out, rows[0].row).1.is_empty(),
        "nothing plays before the file is in"
    );

    let resolve = |scene: &mut Scene| {
        assert!(
            scene
                .db
                .world
                .resolve_assets_blocking(std::time::Duration::from_secs(30))
        );
        scene.placed()
    };
    let (out, rows) = resolve(&mut scene);
    let rates = |scene: &Scene, out: &SceneBufferProjection, row: u32| -> Vec<f32> {
        played(&scene.join, out, row)
            .1
            .iter()
            .map(|emitter| emitter.rate)
            .collect()
    };
    assert_eq!(rates(&scene, &out, rows[0].row), [30.0, 5.0, 6.0]);
    assert!(rates(&scene, &out, rows[1].row).is_empty());
    assert_eq!(rows[0].textures[0], NO_TEXTURE);
    assert!(rows[0].textures[1] < PENDING_TEXTURE, "its image is in");
    assert_eq!(rows[0].textures[2], PENDING_TEXTURE, "this one is not");

    engine_fs::virtual_fs::write_file(&file, br#"{"emitters":[{"rate":44}]}"#).unwrap();
    for source in helio_component::asset_component::asset_sources_for_file(
        &ui_types_common::AssetKind::Custom(
            particles_component::effect::PARTICLE_EFFECT_ASSET_KIND.into(),
        ),
        &file,
    ) {
        scene.db.world.asset_source_changed(&source);
    }
    let (out, rows) = resolve(&mut scene);
    assert_eq!(rates(&scene, &out, rows[0].row), [44.0]);
}

/// More components than are drawn at once: the first ones by their rows are
/// placed and none more, and the next in line comes in when one goes.
#[test]
fn components_past_the_limit_wait_for_a_place() {
    const MOST: usize = helio_pass_corona::MAX_PARTICLE_INSTANCES as usize;
    let Some(mut scene) = Scene::new() else {
        return;
    };
    let all: Vec<_> = (0..MOST + 3)
        .map(|i| scene.emitter(i as f64, ParticleEmitterComponent::default()))
        .collect();
    let (out, rows) = scene.placed();
    assert_eq!(rows.len(), MOST);
    let buffer: Vec<ParticleInstanceRow> = scene.join.read(&out, "corona_emitters");
    assert_eq!(buffer.len(), MOST, "no row lies past those");
    let xs = |rows: &[ParticleInstanceRow]| -> Vec<f32> {
        rows.iter().map(|row| row.axes[0][3]).collect()
    };
    let wanted = |from: usize| -> Vec<f32> { (from..from + MOST).map(|i| i as f32).collect() };
    assert_eq!(xs(&rows), wanted(0));

    for (_, instance) in &all[..2] {
        attachments::set_enabled(&mut scene.db.world, *instance, false);
    }
    assert_eq!(xs(&scene.placed().1), wanted(2));
}

/// Another level into the same world: nothing of the old one's stays placed,
/// and its emitters' memory is there for the new one's.
#[test]
fn a_level_change_leaves_no_rows_behind() {
    let Some(mut scene) = Scene::new() else {
        return;
    };
    let with_rate = |rate| ParticleEmitterComponent {
        emit_rate: rate,
        ..Default::default()
    };
    let mut pool = 0;
    let mut before = Vec::new();
    for level in 0..12 {
        let objects: Vec<_> = (0..20)
            .map(|i| {
                scene
                    .emitter(f64::from(i), with_rate((level * 20 + i) as f32))
                    .0
            })
            .collect();
        let (out, rows) = scene.placed();
        assert_eq!(rows.len(), 20, "level {level}");
        for row in &rows {
            let rate = played(&scene.join, &out, row.row).1[0].rate;
            assert_eq!(rate, (level * 20) as f32 + row.axes[0][3], "level {level}");
        }
        let who: Vec<_> = rows.iter().map(|row| (row.row, row.generation)).collect();
        assert!(
            who.iter().all(|one| !before.contains(one)),
            "level {level}: taken for one of the old level's"
        );
        before = who;
        let size = out
            .get(BufferKey::of(
                helio_pass_corona::PARTICLE_EMITTERS_BUFFER.name(),
            ))
            .expect("published")
            .buffer
            .size();
        if level == 2 {
            pool = size;
        }
        assert!(level < 2 || size == pool, "level {level}: {size} bytes");

        for object in objects {
            scene.db.world.despawn_tree(object);
        }
        assert!(scene.placed().1.is_empty(), "level {level}");
    }
}
