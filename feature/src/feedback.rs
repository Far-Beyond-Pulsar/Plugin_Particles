//! The particles' texture feedback (`helio_mats::feedback`): the sprites of
//! the frame before that have an image of the project's, drawn again at a
//! fraction of the resolution and into no target, noting which images they
//! read and at what detail. The drawing itself records nothing, so a shader
//! with side effects does not slow it.

use std::sync::{Arc, Mutex};

use helio_core::graph::ResourceBuilder;
use helio_core::{PassContext, PrepareContext, RenderPass, Result as HelioResult};

use crate::draw::{DrawInputs, DrawTarget, SpriteDraw};
use crate::shade::DrawnSprites;

/// The sprites [`crate::CoronaPass`] drew last, for the feedback pass of the
/// same frame graph.
#[derive(Clone, Default)]
pub(crate) struct SharedSprites(Arc<Mutex<Option<DrawnSprites>>>);

impl SharedSprites {
    pub(crate) fn publish(&self, sprites: Option<DrawnSprites>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = sprites;
    }

    fn get(&self) -> Option<DrawnSprites> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// See the module.
pub struct ParticleFeedbackPass {
    layout: helio_mats::FeedbackLayout,
    sprites: SharedSprites,
    draw: SpriteDraw,
}

impl ParticleFeedbackPass {
    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: helio_mats::FeedbackLayout,
        sprites: SharedSprites,
    ) -> Self {
        Self {
            layout,
            sprites,
            draw: SpriteDraw::new(device, queue, DrawTarget::Feedback(layout)),
        }
    }
}

impl RenderPass for ParticleFeedbackPass {
    fn name(&self) -> &'static str {
        "ParticleFeedback"
    }

    fn scene_buffers(&self) -> &'static [&'static str] {
        crate::SCENE_BUFFERS
    }

    fn is_member(&mut self, scene: &mut helio_core::SceneContent<'_>) -> bool {
        scene.holds_rows(crate::CORONA_EMITTERS.name())
    }

    fn declare_resources(&self, builder: &mut ResourceBuilder) {
        builder.read(helio_mats::MATERIAL_TEXTURES);
    }

    fn prepare(&mut self, _ctx: &PrepareContext) -> HelioResult<()> {
        Ok(())
    }

    fn render_pass_descriptor<'a>(
        &'a self,
        _target: &'a wgpu::TextureView,
        depth: &'a wgpu::TextureView,
        resources: &'a helio_core::ResourceRegistry<'a>,
    ) -> Option<wgpu::RenderPassDescriptor<'a>> {
        // A render the feedback does not run in opens no render pass at all.
        if helio_mats::feedback::skips(resources) {
            return None;
        }
        Some(wgpu::RenderPassDescriptor {
            label: Some("Particle Feedback"),
            color_attachments: &[],
            depth_stencil_attachment: Some(helio_mats::feedback::depth_attachment(depth)),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        })
    }

    fn execute(&mut self, ctx: &mut PassContext) -> HelioResult<()> {
        if helio_mats::feedback::skips(ctx.registry) {
            return Ok(());
        }
        let (Some(sprites), Some(textures)) = (
            self.sprites.get(),
            ctx.registry
                .get::<helio_mats::MaterialTextureBindings<'_>>(helio_mats::material_textures()),
        ) else {
            return Ok(());
        };
        let Some(mut pass) = ctx.render_cmds() else {
            return Ok(());
        };
        let [x, y, width, height] = helio_mats::feedback::viewport_for(
            self.layout,
            ctx.width,
            ctx.height,
            textures.feedback_origin,
        );
        pass.set_viewport(x, y, width, height, 0.0, 1.0);
        helio_mats::feedback::note_drawn_at(ctx.registry, self.layout.divisor);
        self.draw.record(
            ctx.device,
            &mut pass,
            &sprites,
            &DrawInputs {
                camera: ctx.camera,
                depth: ctx.depth,
                medium: None,
                textures,
            },
        );
        Ok(())
    }
}
