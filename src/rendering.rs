//! What the particles plugin registers for a game that draws (and the editor). A
//! dedicated server is built without it.

use engine_backend::scene::helio_bridge::SceneRowsRegistration;
use engine_backend::subsystems::render::{AnimatedContentRegistration, RenderFeatureRegistration};
use helio_component::asset_component::{
    AssetCompose, AssetLoaderRegistration, AssetReloadRegistration,
};
use particles_component::effect;
use pulsar_world_registry::ScenePayloadRegistration;
use ui_types_common::AssetKind;

/// The effect files' kind for hot reload.
const EFFECT_FILES: &str = effect::PARTICLE_EFFECT_ASSET_KIND;

/// The pass's pool from the project's `particles` settings.
fn configure_renderer(config: helio::RendererConfig) -> helio::RendererConfig {
    use engine_backend::subsystems::render::helio_renderer::project_settings;
    config.with_feature(helio_pass_corona::ParticleSettings::from_settings(
        &project_settings::resolved(&helio_pass_corona::PARTICLES),
    ))
}

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // Effect files load on a SceneDB worker with their emitters' images; the
    // bindings hand them, and a component's own image, to the components.
    particles_component::register_bindings();
    p.add(AssetLoaderRegistration {
        origin: p.origin(),
        kind: effect::PARTICLE_EFFECT_ASSET_KIND,
        load: effect::load,
        size: Some(effect::payload_size),
        compose: Some(AssetCompose {
            dependencies: effect::dependencies,
            compose: effect::compose,
        }),
    });

    // A saved effect reloads in every scene playing it.
    p.add(engine_fs::watchers::AssetChangeKind {
        origin: p.origin(),
        id: "particles.effect_files",
        kind_of: |path| {
            effect::is_effect_file(path).then(|| AssetKind::Custom(EFFECT_FILES.into()))
        },
    });

    p.add(AssetReloadRegistration {
        origin: p.origin(),
        name: "particles.effects.reload",
        kind: AssetKind::Custom(String::from(EFFECT_FILES)),
        sources_for_file: effect::sources_for_file,
    });

    // Corona's simulation and its draw.
    p.add(RenderFeatureRegistration {
        origin: p.origin(),
        features: particles_component::render_features,
        configure: configure_renderer,
    });

    // The rain and the snow of the weather.
    p.add(ScenePayloadRegistration {
        origin: p.origin(),
        key: helio_pass_corona::fall::FALLING.key(),
        publish: particles_component::falling::publish_falling,
        settling: |_| false,
    });

    // The project's `particles` settings group.
    p.add(
        pulsar_settings::project::rendering::SettingsGroupRegistration {
            origin: p.origin(),
            group: &helio_pass_corona::PARTICLES,
        },
    );

    // The components' source rows and what they play, and the join that places
    // them at their owners.
    p.add(SceneRowsRegistration {
        origin: p.origin(),
        name: "particles.rows",
        register_columns: particles_component::register_columns,
        derivation: Some(particles_component::emitter_rows),
    });

    // Particles move on their own: a realtime viewport keeps drawing while an
    // enabled emitter is in the world.
    p.add(AnimatedContentRegistration {
        origin: p.origin(),
        name: "particles.live_emitters",
        watch: particles_component::watch_particles,
        animated: particles_component::particles_live,
    });
}
