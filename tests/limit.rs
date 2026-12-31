//! A level with more emitters than are played at once says so
//! (`particles_component::limit`), and no longer when it has fewer.

// The plugin as a game links it: its root, with every registration.
use particles_plugin as _;

use particles_component::{ParticleEmitterComponent, limit};
use pulsar_scene_model::{Transform, TransformValue, attachments};
use pulsar_scenedb::{Entity, SceneDb};

fn emitter(scene: &mut SceneDb) -> Entity {
    let world = &mut scene.world;
    let owner = world.spawn();
    world.insert(owner, Transform::new(TransformValue::default()));
    pulsar_world_registry::attach_value(world, owner, ParticleEmitterComponent::default()).unwrap()
}

/// How many findings of the panel are of too many emitters.
fn listed() -> usize {
    pulsar_findings::snapshot()
        .values()
        .flat_map(|found| found.iter())
        .filter(|item| item.key == "too many emitters")
        .count()
}

#[test]
fn a_level_with_too_many_emitters_says_so() {
    let mut scene = engine_backend::scene::new_scene();
    pulsar_world_registry::install_scene_subsystems(&mut scene);
    let most = helio_pass_corona::MAX_PARTICLE_INSTANCES;
    for _ in 0..most {
        emitter(&mut scene);
    }
    scene.simulate();
    assert!(limit::findings(&scene.world).is_empty(), "as many as fit");
    assert_eq!(listed(), 0);

    let last = emitter(&mut scene);
    scene.simulate();
    let found = limit::findings(&scene.world);
    assert!(found[0].detail.contains("1025"), "{found:?}");
    assert_eq!(listed(), 1);

    attachments::set_enabled(&mut scene.world, last, false);
    scene.simulate();
    assert_eq!(listed(), 0, "a disabled one does not count");
}
