//! Small helpers for the pass's bind group layouts and groups.

pub(crate) fn storage(read_only: bool) -> wgpu::BindingType {
    buffer(wgpu::BufferBindingType::Storage { read_only })
}

pub(crate) fn uniform() -> wgpu::BindingType {
    buffer(wgpu::BufferBindingType::Uniform)
}

fn buffer(ty: wgpu::BufferBindingType) -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty,
        has_dynamic_offset: false,
        min_binding_size: None,
    }
}

pub(crate) fn texture(
    sample_type: wgpu::TextureSampleType,
    view_dimension: wgpu::TextureViewDimension,
) -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type,
        view_dimension,
        multisampled: false,
    }
}

/// The layout of `types`, bound from 0 in order, each to `stages`.
pub(crate) fn layout(
    device: &wgpu::Device,
    label: &str,
    types: &[(wgpu::ShaderStages, wgpu::BindingType)],
) -> wgpu::BindGroupLayout {
    let entries: Vec<_> = types
        .iter()
        .enumerate()
        .map(|(binding, (visibility, ty))| wgpu::BindGroupLayoutEntry {
            binding: binding as u32,
            visibility: *visibility,
            ty: *ty,
            count: None,
        })
        .collect();
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &entries,
    })
}

/// A resource a bind group holds, kept so that the group is made again only
/// when one of them is another.
#[derive(Clone, PartialEq)]
pub(crate) enum Bound {
    Buffer(wgpu::Buffer),
    View(wgpu::TextureView),
    Sampler(wgpu::Sampler),
}

impl From<&wgpu::Buffer> for Bound {
    fn from(buffer: &wgpu::Buffer) -> Self {
        Self::Buffer(buffer.clone())
    }
}

impl From<&wgpu::TextureView> for Bound {
    fn from(view: &wgpu::TextureView) -> Self {
        Self::View(view.clone())
    }
}

impl From<&wgpu::Sampler> for Bound {
    fn from(sampler: &wgpu::Sampler) -> Self {
        Self::Sampler(sampler.clone())
    }
}

impl Bound {
    fn resource(&self) -> wgpu::BindingResource<'_> {
        match self {
            Self::Buffer(buffer) => buffer.as_entire_binding(),
            Self::View(view) => wgpu::BindingResource::TextureView(view),
            Self::Sampler(sampler) => wgpu::BindingResource::Sampler(sampler),
        }
    }
}

/// A bind group and what it binds (from 0 in order).
#[derive(Default)]
pub(crate) struct Group(Option<(Vec<Bound>, wgpu::BindGroup)>);

impl Group {
    /// The group binding `bound`: the one before while it binds the same.
    pub(crate) fn of(
        &mut self,
        device: &wgpu::Device,
        label: &str,
        layout: &wgpu::BindGroupLayout,
        bound: &[Bound],
    ) -> &wgpu::BindGroup {
        if self.0.as_ref().is_none_or(|(held, _)| held != bound) {
            let entries: Vec<_> = bound
                .iter()
                .enumerate()
                .map(|(binding, bound)| wgpu::BindGroupEntry {
                    binding: binding as u32,
                    resource: bound.resource(),
                })
                .collect();
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &entries,
            });
            self.0 = Some((bound.to_vec(), group));
        }
        &self.0.as_ref().expect("made above").1
    }

    /// Lets go of everything it binds.
    pub(crate) fn clear(&mut self) {
        self.0 = None;
    }
}

/// A buffer only the GPU writes, zero until it does.
pub(crate) fn gpu_buffer(
    device: &wgpu::Device,
    label: &str,
    bytes: u64,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: bytes,
        usage,
        mapped_at_creation: false,
    })
}

/// Compute pipelines of one module, over the groups `layouts`.
pub(crate) fn kernels<const N: usize>(
    device: &wgpu::Device,
    label: &str,
    layouts: &[&wgpu::BindGroupLayout],
    module: &wgpu::ShaderModule,
    entries: [&str; N],
) -> [wgpu::ComputePipeline; N] {
    let layouts: Vec<_> = layouts.iter().map(|layout| Some(*layout)).collect();
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &layouts,
        immediate_size: 0,
    });
    entries.map(|entry| {
        helio_core::shader::create_compute_pipeline(
            device,
            wgpu::ComputePipelineDescriptor {
                label: Some(&format!("{label} {entry}")),
                layout: Some(&pipeline_layout),
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            },
        )
    })
}
