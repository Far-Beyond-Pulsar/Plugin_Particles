//! The sprites over the lit scene (`shaders/particle_draw.wgsl`), in one
//! draw; and the same draw for the texture feedback, which only notes what
//! its images are read at.

use helio_core::cmd::RenderCmds;
use wgpu::ShaderStages;

use crate::bindings::{gpu_buffer, layout, storage, texture, uniform, Bound, Group};
use crate::shade::{DrawnSprites, DRAW_ARGS_AT, FEEDBACK_ARGS_AT};

/// Bytes of `helio_frame_api::media`'s parameters this reads.
const MEDIUM_BYTES: u64 = 32;

/// What a frame's sprites are drawn against.
pub(crate) struct DrawInputs<'a> {
    /// The portals some of them are seen through.
    pub portals: Option<Portals<'a>>,
    pub depth: &'a wgpu::TextureView,
    /// The participating medium in front of them, and its parameters.
    pub medium: Option<(&'a wgpu::TextureView, &'a wgpu::Buffer)>,
    pub textures: helio_mats::MaterialTextureBindings<'a>,
}

/// The frame's live portal chains, their stages, and its aperture mask.
pub(crate) struct Portals<'a> {
    pub chains: &'a wgpu::Buffer,
    pub stages: &'a wgpu::Buffer,
    pub mask: &'a wgpu::TextureView,
}

/// What the program draws into.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DrawTarget {
    /// The scene colour, and with `reactive` the mask of what the temporal
    /// resolve must not accumulate.
    Scene {
        format: wgpu::TextureFormat,
        reactive: bool,
    },
    /// Nothing: the texture feedback pass.
    Feedback(helio_mats::FeedbackLayout),
}

/// The drawing's pipeline and what it binds.
pub(crate) struct SpriteDraw {
    target: DrawTarget,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    group: Group,
    textures_layout: wgpu::BindGroupLayout,
    textures: Option<(u64, wgpu::BindGroup)>,
    table: helio_mats::MaterialBindingConfig,
    sheet: wgpu::TextureView,
    sheet_sampler: wgpu::Sampler,
    medium_sampler: wgpu::Sampler,
    no_medium: (wgpu::TextureView, wgpu::Buffer),
    /// Stand in for [`Portals`]' rows and mask.
    no_portals: (wgpu::Buffer, wgpu::TextureView),
}

/// The program for `role`, resized to this platform's texture table.
pub(crate) fn source(
    table: helio_mats::MaterialBindingConfig,
    role: helio_mats::ProgramRole,
) -> String {
    let text = helio_core::shader::source_text(
        "Particles",
        helio_core::include_wgsl!("../shaders/particle_draw.wgsl"),
    );
    let text = match role {
        helio_mats::ProgramRole::Shading => helio_mats::without_texture_demand(&text),
        helio_mats::ProgramRole::Feedback => helio_mats::inline_texture_demand(&text),
    };
    table.lower_scene_texture_table(&text)
}

pub(crate) const SNIPPETS: [helio_core::shader::ShaderSnippet; 4] = [
    helio_portal_api::PORTAL_CHAIN_SNIPPET,
    helio_portal_api::PORTAL_SHOWS_SNIPPET,
    helio_frame_api::media::SNIPPET,
    crate::PARTICLE_TYPES_SNIPPET,
];

impl SpriteDraw {
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue, target: DrawTarget) -> Self {
        use wgpu::{TextureSampleType, TextureViewDimension};
        let table = helio_mats::MaterialBindingConfig::for_device(device);
        let feedback = match target {
            DrawTarget::Feedback(layout) => Some(layout),
            DrawTarget::Scene { .. } => None,
        };
        let role = if feedback.is_some() {
            helio_mats::ProgramRole::Feedback
        } else {
            helio_mats::ProgramRole::Shading
        };
        let (vertex, fragment) = (ShaderStages::VERTEX, ShaderStages::FRAGMENT);
        let filtered = TextureSampleType::Float { filterable: true };
        let filtering = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        let group_layout = layout(
            device,
            "Particle Sprites",
            &[
                (vertex | fragment, storage(true)),
                (vertex | fragment, storage(true)),
                (vertex, storage(true)),
                (fragment, texture(filtered, TextureViewDimension::D2)),
                (fragment, filtering),
                (
                    fragment,
                    texture(TextureSampleType::Depth, TextureViewDimension::D2),
                ),
                (fragment, texture(filtered, TextureViewDimension::D3)),
                (fragment, filtering),
                (fragment, uniform()),
                (fragment, storage(true)),
                (fragment, storage(true)),
                (
                    fragment,
                    texture(TextureSampleType::Uint, TextureViewDimension::D2),
                ),
            ],
        );
        let mut entries = Vec::new();
        table.append_layout_entries(&mut entries, 0, fragment);
        if feedback.is_some() {
            table.append_demand_layout_entry(&mut entries, 0, fragment);
        }
        let textures_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Particle Textures"),
            entries: &entries,
        });
        let module = helio_core::shader::module_with(
            device,
            "Particle Sprites",
            &source(table, role),
            &SNIPPETS,
        );
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Particle Sprites"),
            bind_group_layouts: &[Some(&group_layout), Some(&textures_layout)],
            immediate_size: 0,
        });
        let over = |src_factor| wgpu::BlendComponent {
            src_factor,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        // Coverage gathers: a pixel is as reactive as all its sprites hide.
        let gathers = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrc,
            operation: wgpu::BlendOperation::Add,
        };
        let mut targets = Vec::new();
        let mut entry_point = "fs_feedback";
        if let DrawTarget::Scene { format, reactive } = target {
            entry_point = "fs_main";
            targets.push(Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState {
                    color: over(wgpu::BlendFactor::One),
                    alpha: over(wgpu::BlendFactor::One),
                }),
                write_mask: wgpu::ColorWrites::ALL,
            }));
            if reactive {
                entry_point = "fs_reactive";
                targets.push(Some(wgpu::ColorTargetState {
                    format: crate::REACTIVE_FORMAT,
                    blend: Some(wgpu::BlendState {
                        color: gathers,
                        alpha: gathers,
                    }),
                    write_mask: wgpu::ColorWrites::RED,
                }));
            }
        }
        let constants = feedback.map(helio_mats::feedback::fragment_constants_for);
        let pipeline = helio_core::shader::create_render_pipeline(
            device,
            wgpu::RenderPipelineDescriptor {
                label: Some("Particle Sprites"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry_point),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: constants.as_ref().map_or(&[], |c| c.as_slice()),
                        ..Default::default()
                    },
                    targets: &targets,
                }),
                primitive: Default::default(),
                depth_stencil: Some(match feedback {
                    Some(_) => helio_mats::feedback::depth_stencil_state(),
                    None => wgpu::DepthStencilState {
                        format: wgpu::TextureFormat::Depth32Float,
                        depth_write_enabled: Some(false),
                        depth_compare: Some(helio_core::depth::NEARER_EQUAL),
                        stencil: Default::default(),
                        bias: Default::default(),
                    },
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            },
        );
        let sampler = |label| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(label),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            })
        };
        let empty = |label, dimension, format| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&Default::default())
        };
        Self {
            target,
            pipeline,
            layout: group_layout,
            group: Group::default(),
            textures_layout,
            textures: None,
            table,
            // The feedback notes only the scene's textures.
            sheet: if feedback.is_some() {
                empty(
                    "Particles No Sheet",
                    wgpu::TextureDimension::D2,
                    wgpu::TextureFormat::R8Unorm,
                )
            } else {
                crate::atlas::sheet(device, queue)
            },
            sheet_sampler: sampler("Particle Sheet"),
            medium_sampler: sampler("Particles Medium"),
            no_medium: (
                empty(
                    "Particles No Medium",
                    wgpu::TextureDimension::D3,
                    wgpu::TextureFormat::Rgba16Float,
                ),
                gpu_buffer(
                    device,
                    "Particles No Medium",
                    MEDIUM_BYTES,
                    wgpu::BufferUsages::UNIFORM,
                ),
            ),
            no_portals: (
                gpu_buffer(
                    device,
                    "Particles No Portals",
                    std::mem::size_of::<helio_portal_api::GpuPortalChain>() as u64,
                    wgpu::BufferUsages::STORAGE,
                ),
                helio_portal_api::empty_aperture_mask(device),
            ),
        }
    }

    /// Draws `sprites` into the open pass `pass`.
    pub(crate) fn record(
        &mut self,
        device: &wgpu::Device,
        pass: &mut RenderCmds<'_>,
        sprites: &DrawnSprites,
        inputs: &DrawInputs<'_>,
    ) {
        let (medium, medium_parameters) = inputs
            .medium
            .unwrap_or((&self.no_medium.0, &self.no_medium.1));
        let (no_rows, no_mask) = &self.no_portals;
        let (chains, stages, mask) = inputs
            .portals
            .as_ref()
            .map_or((no_rows, no_rows, no_mask), |portals| {
                (portals.chains, portals.stages, portals.mask)
            });
        let textures = &inputs.textures;
        if self.textures.as_ref().map(|(version, _)| *version) != Some(textures.version) {
            let mut entries = Vec::new();
            self.table.append_bind_group_entries(
                &mut entries,
                0,
                textures.texture_views,
                textures.sampler,
                textures.entries,
                textures.graph_textures,
            );
            if matches!(self.target, DrawTarget::Feedback(_)) {
                self.table
                    .append_demand_bind_group_entry(&mut entries, 0, textures.demand);
            }
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Particle Textures"),
                layout: &self.textures_layout,
                entries: &entries,
            });
            self.textures = Some((textures.version, group));
        }
        // The feedback notes images: only the sprites that have one.
        let (list, args_at) = match self.target {
            DrawTarget::Feedback(_) => (&sprites.textured, FEEDBACK_ARGS_AT),
            DrawTarget::Scene { .. } => (&sprites.order, DRAW_ARGS_AT),
        };
        let group = self.group.of(
            device,
            "Particle Sprites",
            &self.layout,
            &[
                Bound::from(&sprites.cameras),
                (&sprites.sprites).into(),
                list.into(),
                (&self.sheet).into(),
                (&self.sheet_sampler).into(),
                inputs.depth.into(),
                medium.into(),
                (&self.medium_sampler).into(),
                medium_parameters.into(),
                chains.into(),
                stages.into(),
                mask.into(),
            ],
        );
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.set_bind_group(1, &self.textures.as_ref().expect("made above").1, &[]);
        pass.draw_indirect(&sprites.args, args_at);
    }
}
