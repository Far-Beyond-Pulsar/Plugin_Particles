//! What the particles plugin registers for a game (and the editor): every
//! runtime contribution, grouped by the engine seam it plugs into.

use engine_backend::scene::{ClassSpec, ComponentsBuilder};
use particles_component::{
    EmitterLimit, EmittersStand, PARTICLE_DRIVER, PARTICLE_DRIVER_EXTENSIONS, PARTICLE_DRIVER_NAME,
    ParticleEmitterComponent,
};
use pulsar_timeline::DriverRegistration;
use pulsar_world_registry::SceneSubsystemRegistration;

/// Everything the plugin registers for a game (and the editor).
pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // ── Component classes ───────────────────────────────────────────────────

    p.components()
        .class::<ParticleEmitterComponent>(ClassSpec::default());

    // Effects as clips on a timeline.
    p.add(DriverRegistration {
        origin: p.origin(),
        name: PARTICLE_DRIVER_NAME,
        label: "Particles",
        extensions: PARTICLE_DRIVER_EXTENSIONS,
        driver: &PARTICLE_DRIVER,
    });

    // On a planet, particles rise and fall by the up there.
    p.add(SceneSubsystemRegistration {
        origin: p.origin(),
        name: EmittersStand::NAME,
        install: |scene| scene.register_subsystem(EmittersStand::default()),
    });

    // More emitters than are played are named in the Problems panel.
    p.add(SceneSubsystemRegistration {
        origin: p.origin(),
        name: EmitterLimit::NAME,
        install: |scene| scene.register_subsystem(EmitterLimit::default()),
    });

    #[cfg(feature = "gpu")]
    crate::rendering::build(p);
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "gpu")]
    use engine_backend::subsystems::render::helio_renderer::render_features;

    #[cfg(feature = "gpu")]
    #[test]
    fn registers_its_feature() {
        let features = render_features::plugin_features();
        assert!(
            features.ids().contains(&"helio.corona"),
            "features: {:?}",
            features.ids()
        );
    }

    #[test]
    fn registers_its_timeline_driver() {
        let driver = pulsar_timeline::driver_for("fx/fire.particles").expect("a driver");
        assert_eq!(driver.name, "particles");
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
