//! The particle pool's size in the scene's join: the same project setting
//! (`project.particles`) the renderer's pass sizes its pool from.

use engine_backend::subsystems::render::helio_renderer::project_settings;
use helio_pass_corona::scene_rows::CORONA_EMITTERS_KEY;
use helio_pass_corona::{ParticleSettings, PARTICLES};
use helio_scene_join::{
    RowJoin, RowJoinKeys, SceneDerivation, SceneDerivationContext, SceneDerivationOutput,
};
use pulsar_settings::project::Watch;

/// The emitters' row join, its pool following the project's setting.
struct PooledEmitterRows {
    join: RowJoin,
    settings: Watch,
}

impl SceneDerivation for PooledEmitterRows {
    fn name(&self) -> &'static str {
        self.join.name()
    }

    fn derive(
        &mut self,
        ctx: &SceneDerivationContext<'_>,
        encoder: &mut wgpu::CommandEncoder,
    ) -> SceneDerivationOutput {
        if self.settings.take() {
            let pool = ParticleSettings::from_settings(&project_settings::resolved(&PARTICLES))
                .pool_on(ctx.device);
            self.join.set_pool(CORONA_EMITTERS_KEY, pool);
        }
        self.join.derive(ctx, encoder)
    }

    fn after_submit(&mut self) {
        self.join.after_submit();
    }
}

/// The emitters' scene rows: from source rows to the Corona pass's emitter
/// rows, placed at their owners with their ranges of the project's pool.
pub(crate) fn derivation(device: &wgpu::Device, keys: RowJoinKeys) -> Box<dyn SceneDerivation> {
    Box::new(PooledEmitterRows {
        join: particles_component::emitter_rows(device, keys),
        settings: Watch::new(engine_state::settings::global_config(), PARTICLES.key),
    })
}
