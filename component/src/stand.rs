//! Which way is up where each emitter is: with planets in the level it is not
//! the same everywhere, and particles rise and fall by it.

use glam::{DVec3, Vec3};
use pulsar_gravity::Gravity;
use pulsar_scene_model::attachments::ComponentOwner;
use pulsar_scene_model::hierarchy_transform::world_transform_of;
use pulsar_scenedb::{Subsystem, World};

use crate::ParticleEmitterComponent;

/// A smaller turn is not written, radians: a write is an upload.
const LEAST_TURN: f32 = 1.0e-3;

/// Tells every emitter of a scene its up, once a frame.
#[derive(Default)]
pub struct EmittersStand {
    /// A planet has turned some of them.
    turned: bool,
}

impl EmittersStand {
    pub const NAME: &'static str = "particles.stand";

    fn step(&mut self, world: &mut World) {
        let wells = pulsar_gravity::wells(world);
        if wells.is_empty() && !self.turned {
            return;
        }
        profiling::profile_scope!("particles: stand");
        self.turned = !wells.is_empty();
        let gravity = Gravity {
            wells,
            ..Gravity::default()
        };
        let turns: Vec<_> = world
            .query::<(&ParticleEmitterComponent, &ComponentOwner)>()
            .filter_map(|(instance, (emitter, link))| {
                let at = DVec3::from(world_transform_of(world, link.entity())?.position);
                let up = gravity.up(at).unwrap_or(DVec3::Y).as_vec3();
                (Vec3::from(emitter.up).distance(up) > LEAST_TURN).then_some((instance, up))
            })
            .collect();
        for (instance, up) in turns {
            if let Some(mut emitter) = world.get_mut::<ParticleEmitterComponent>(instance) {
                emitter.up = up.to_array();
            }
        }
    }
}

impl Subsystem for EmittersStand {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn simulate_a(&mut self, world: &mut World, _witness: &pulsar_scenedb::phase::SimulateA) {
        self.step(world);
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
