//! In a level with a planet every emitter knows which way is up where it is
//! (`particles_component::stand`), and without one nothing is written.

// The plugin as a game links it: its root, with every registration.
use particles_plugin as _;

use glam::{DVec3, Vec3};
use particles_component::ParticleEmitterComponent;
use pulsar_gravity::{GravityRegistration, Well};
use pulsar_scene_model::{Transform, TransformValue};
use pulsar_scenedb::{Entity, SceneDb, World};

/// On the object that is the test's planet.
struct Planet;

fn planets(world: &World, wells: &mut Vec<Well>) {
    wells.extend(world.query::<&Planet>().map(|(object, _)| Well {
        object,
        centre: DVec3::ZERO,
        radius: 1.0e6,
        pull: 9.81,
        reach: 2.0e6,
    }));
}

pulsar_plugins::inventory::submit! {
    GravityRegistration { origin: "test", name: "test.planets", wells: planets }
}

fn emitter(scene: &mut SceneDb, position: [f64; 3]) -> Entity {
    let world = &mut scene.world;
    let owner = world.spawn();
    let at = TransformValue {
        position,
        ..TransformValue::default()
    };
    world.insert(owner, Transform::new(at));
    pulsar_world_registry::attach_value(world, owner, ParticleEmitterComponent::default()).unwrap()
}

#[test]
fn emitters_stand_away_from_the_planet_they_are_on() {
    let mut scene = engine_backend::scene::new_scene();
    pulsar_world_registry::install_scene_subsystems(&mut scene);
    let ups = [Vec3::X, Vec3::NEG_Y, Vec3::Z];
    let on = ups.map(|up| emitter(&mut scene, (up.as_dvec3() * 1.0e6).to_array()));
    let far = emitter(&mut scene, [5.0e6, 0.0, 0.0]);
    let up = |scene: &SceneDb, at: Entity| {
        Vec3::from(scene.world.get::<ParticleEmitterComponent>(at).unwrap().up)
    };

    scene.simulate();
    assert!(on.iter().all(|&at| up(&scene, at) == Vec3::Y));
    let planet = scene.world.spawn();
    scene.world.insert(planet, Planet);
    scene.simulate();
    for (at, wanted) in on.into_iter().zip(ups) {
        assert!(up(&scene, at).distance(wanted) < 1e-5, "{wanted}");
    }
    assert_eq!(up(&scene, far), Vec3::Y, "out of its reach");

    // They stay as they are while nothing moves, and level without it.
    let mut changes = scene.world.open_change_cursor::<ParticleEmitterComponent>();
    scene.simulate();
    let mut seen = Vec::new();
    let read = scene.world.read_changes(&mut changes, &mut seen);
    assert_eq!(read, pulsar_scenedb::ChangeRead::Complete);
    assert!(seen.is_empty(), "{} writes", seen.len());
    scene.world.despawn(planet);
    scene.simulate();
    assert!(on.iter().all(|&at| up(&scene, at) == Vec3::Y));
}
