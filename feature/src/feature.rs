//! The particles as a feature: one drawer over the lit scene, and its texture
//! feedback pass.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use helio_feature_api::{pass_node, Feature, FeatureRegistrar};
use helio_frame_api::{color, shelter, wind, FrameNode, Phase, Slot};

use crate::feedback::FeedbackPorts;
use crate::{CoronaBuild, CoronaPass, CoronaPorts, ParticleFeedbackPass};

/// The scene's particles ([`crate`]).
pub struct CoronaFeature;

impl Feature for CoronaFeature {
    fn id(&self) -> &'static str {
        "helio.corona"
    }

    fn register(&self, registrar: &mut FeatureRegistrar<'_>) {
        // What shader hot reload may swap without rebuilding the graph.
        registrar.swappable::<CoronaPass>();
        registrar.consumes(crate::CORONA_EMITTERS);
        registrar.consumes(crate::PARTICLE_COLLIDERS);
        registrar.consumes(helio_light_api::SCENE_LIGHTS);
        registrar.node(
            pass_node(
                "corona",
                "Particles",
                "Passes: Post",
                "Simulates every particle effect of the scene on the GPU and draws it, with the rain and the snow of the weather: lit, sorted back to front, soft where it meets the scene and seen through the fog in front of it.",
                |build| {
                    wind::request(build)?;
                    // What stops the rain is asked only while some falls.
                    let falls = Arc::new(AtomicBool::new(false));
                    let is_sheltered = shelter::request_while(build, falls.clone())?;
                    let env = &mut *build.env;
                    let setup = CoronaBuild {
                        format: env.scene_format(),
                        reactive: env.setting::<color::TemporalResolve>().is_some(),
                        traced: helio_light_api::shadows_traced(env),
                        settings: env
                            .setting::<crate::ParticleSettings>()
                            .copied()
                            .unwrap_or_default(),
                        falls,
                        is_sheltered,
                    };
                    let pass = CoronaPass::new(env.device, env.queue, setup);
                    build.graph.add_pass(Box::new(pass));
                    Ok(())
                },
            )
            .with_ports::<CoronaPorts>()
            .with_marker_after()
            // Over the transparent meshes' composite and the water's surface.
            .drawer(Phase::Transparent, 60),
        );
        registrar.node(
            pass_node(
                "corona_feedback",
                "Feedback: Particle Textures",
                "Passes: Feedback",
                "The particles again at a fraction of the resolution, noting which images they read and at what detail (texture streaming's demand). Draws no pixels; draws the sprites of the frame before.",
                |build| {
                    let env = &mut *build.env;
                    let layout = env
                        .setting::<helio_mats::FeedbackLayout>()
                        .copied()
                        .unwrap_or_default();
                    if !layout.enabled {
                        return Ok(());
                    }
                    let pass = ParticleFeedbackPass::new(env.device, env.queue, layout);
                    build.graph.add_pass(Box::new(pass));
                    Ok(())
                },
            )
            .with_ports::<FeedbackPorts>()
            // It draws what the particles drew, which only the main view does.
            .main_only()
            .in_slot(Slot::Feedback, 60),
        );
    }
}
