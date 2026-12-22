//! What the particles plugin registers for a game (and the editor): every
//! runtime contribution, grouped by the engine seam it plugs into.

use engine_backend::scene::helio_bridge::SceneRowsRegistration;
use engine_backend::scene::{ClassSpec, ComponentsBuilder};
use engine_backend::subsystems::render::{AnimatedContentRegistration, RenderFeatureRegistration};
use helio_component::asset_component::{
    AssetCompose, AssetLoaderRegistration, AssetReloadRegistration,
};
use particles_component::ParticleEmitterComponent;
use particles_component::effect;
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

/// Everything the plugin registers for a game (and the editor).
pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // ── Component classes ───────────────────────────────────────────────────

    p.components()
        .class::<ParticleEmitterComponent>(ClassSpec::default());

    // ── Assets ──────────────────────────────────────────────────────────────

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

    // ── Rendering ───────────────────────────────────────────────────────────

    // Corona's simulation and its draw.
    p.add(RenderFeatureRegistration {
        origin: p.origin(),
        features: particles_component::render_features,
        configure: configure_renderer,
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

#[cfg(test)]
mod tests {
    use engine_backend::subsystems::render::helio_renderer::render_features;

    #[test]
    fn registers_its_feature() {
        let features = render_features::plugin_features();
        assert!(
            features.ids().contains(&"helio.corona"),
            "features: {:?}",
            features.ids()
        );
    }

    /// Every registration of the plugin names this root, so it resolves to
    /// the plugin's id.
    #[test]
    fn every_registration_resolves_to_the_plugin() {
        let ours: Vec<_> = pulsar_plugins::contributions()
            .into_iter()
            .filter(|summary| summary.origin == pulsar_plugins::origin!())
            .collect();
        assert!(
            ours.iter()
                .any(|summary| summary.category == "component.class")
        );
        for summary in &ours {
            assert_eq!(
                pulsar_plugins::plugin_of(summary.origin).map(|plugin| plugin.id.as_str()),
                Some("pulsar.particles"),
                "{summary:?}"
            );
        }
    }
}
