//! The particles' texture feedback (`helio_mats::feedback`): the sprites of
//! the frame before that have an image of the project's, drawn again at a
//! fraction of the resolution and into no target, noting which images they
//! read and at what detail. The drawing itself records nothing, so a shader
//! with side effects does not slow it.

use std::sync::{Arc, Mutex};

use helio_core::graph::ports::{Contract, Io, Opt, Port, PortDecl, Ports, Texture, Value};
use helio_core::{
    DescriptorContext, PassContext, PortReads, RenderPass, Result as HelioResult,
};
use helio_frame_api::gbuffer;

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

/// Offered by [`crate::CoronaPass`]; empty without it.
pub(crate) const PARTICLE_SPRITES: Contract<Value<SharedSprites>> =
    Contract::<Value<SharedSprites>>::value("particle_sprites", "helio.corona.sprites")
        .with_blank();

/// What [`ParticleFeedbackPass`] reads.
#[derive(Clone, Copy)]
pub(crate) struct FeedbackPorts {
    material_table: Opt<Value<helio_mats::MaterialTable>>,
    depth: Port<Texture>,
    sprites: Port<Value<SharedSprites>>,
}

impl Ports for FeedbackPorts {
    fn declare(io: &mut Io) -> Self {
        Self {
            material_table: io.maybe("material_table", helio_mats::MATERIAL_TABLE),
            depth: io.read("depth", gbuffer::DEPTH),
            // The particles draw later in the frame: the sprites of the last.
            sprites: io.previous("sprites", PARTICLE_SPRITES),
        }
    }
}

/// See the module.
pub struct ParticleFeedbackPass {
    decls: Vec<PortDecl>,
    io: FeedbackPorts,
    layout: helio_mats::FeedbackLayout,
    draw: SpriteDraw,
}

impl ParticleFeedbackPass {
    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: helio_mats::FeedbackLayout,
    ) -> Self {
        let (decls, io) = FeedbackPorts::declared(Vec::new());
        Self {
            decls,
            io,
            layout,
            draw: SpriteDraw::new(device, queue, DrawTarget::Feedback(layout)),
        }
    }
}

impl RenderPass for ParticleFeedbackPass {
    fn name(&self) -> &'static str {
        "ParticleFeedback"
    }

    fn ports(&self) -> &[PortDecl] {
        &self.decls
    }

    fn is_member(&mut self, scene: &mut helio_core::SceneContent<'_>) -> bool {
        scene.holds_rows(crate::CORONA_EMITTERS.name())
    }

    fn render_pass_descriptor<'a>(
        &'a self,
        ctx: &DescriptorContext<'a>,
        _storage: &'a mut helio_core::RenderFrameStorage,
    ) -> Option<wgpu::RenderPassDescriptor<'a>> {
        // A render the feedback does not run in opens no render pass at all.
        let table = ctx.try_value(self.io.material_table);
        if helio_mats::feedback::skips(ctx.ports.texture(self.io.depth), table.as_deref()) {
            return None;
        }
        Some(wgpu::RenderPassDescriptor {
            label: Some("Particle Feedback"),
            color_attachments: &[],
            depth_stencil_attachment: Some(helio_mats::feedback::depth_attachment(
                ctx.ports.view(self.io.depth),
            )),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        })
    }

    fn execute(&mut self, ctx: &mut PassContext) -> HelioResult<()> {
        let table = ctx.try_value(self.io.material_table);
        if helio_mats::feedback::skips(ctx.texture(self.io.depth).as_ref(), table.as_deref()) {
            return Ok(());
        }
        let (Some(sprites), Some(table)) = (ctx.value(self.io.sprites).get(), table) else {
            return Ok(());
        };
        let depth = ctx.view(self.io.depth);
        let Some(mut pass) = ctx.render_cmds() else {
            return Ok(());
        };
        let views = table.view_refs();
        let textures = table.bindings(&views);
        let [x, y, width, height] = helio_mats::feedback::viewport_for(
            self.layout,
            ctx.width,
            ctx.height,
            textures.feedback_origin,
        );
        pass.set_viewport(x, y, width, height, 0.0, 1.0);
        helio_mats::feedback::note_drawn_at(Some(&*table), self.layout.divisor);
        self.draw.record(
            ctx.device,
            &mut pass,
            &sprites,
            &DrawInputs {
                camera: ctx.camera,
                depth: &depth,
                medium: None,
                textures,
            },
        );
        Ok(())
    }
}
