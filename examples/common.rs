//! What the particles plugin's examples add to the shared example scene:
//! the atmosphere, particle effects, and the preset with the plugin's features.
#![allow(dead_code)]

pub use example_scene::*;

use helio_pass_sky::host_rows::AtmosphereComponent;
use pulsar_scenedb::{Entity, World};
use std::sync::Arc;

/// [`example_scene::new_scene_db`] with this plugin's columns.
pub fn new_scene_db_with_gpu_mirror(
    device: &Arc<wgpu::Device>,
    queue: &Arc<wgpu::Queue>,
) -> pulsar_scenedb::SceneDb {
    new_scene_db_with_gpu_mirror_and(device, queue, |_| {})
}

/// [`new_scene_db_with_gpu_mirror`] plus extra column registrations made
/// before the mirror is attached (registration needs the store mutably).
pub fn new_scene_db_with_gpu_mirror_and(
    device: &Arc<wgpu::Device>,
    queue: &Arc<wgpu::Queue>,
    register_extra: impl FnOnce(&mut pulsar_scenedb::gpu::SceneGpuStore),
) -> pulsar_scenedb::SceneDb {
    new_scene_db(device, queue, |gpu_store| {
        helio_pass_sky::host_rows::AtmosphereComponent::register_gpu_columns_growable(
            gpu_store, 4, device,
        );
        register_extra(gpu_store);
    })
}

/// Frames captured for a render regression case (`HELIO_CAPTURE`): Helio's
/// `helio_capture`, the one capture every plugin's examples share.
pub use helio_capture::SurfaceCapture;

/// Insert the scene's atmosphere: Earth's air, its Rayleigh scattering
/// tinted towards `tint` (each channel scaled by `tint` over its largest
/// channel). The sky is scene content too: the renderer only receives the
/// keyed SceneDB buffer, and the scene's first directional light is its sun;
/// without one the sky is black.
pub fn spawn_sky(world: &mut World, tint: [f32; 3]) -> Entity {
    let mut sky = AtmosphereComponent::from(helio_pass_sky::AtmosphereRow::earth());
    let peak = tint[0].max(tint[1]).max(tint[2]).max(f32::EPSILON);
    for (scattering, channel) in sky.rayleigh_scattering.iter_mut().zip(tint) {
        *scattering *= channel / peak;
    }
    let entity = world.spawn();
    world.insert(entity, sky);
    entity
}

/// Spawns a particle effect at `position`, playing `emitters`.
pub fn spawn_effect(world: &mut World, position: [f32; 3], emitters: &[ParticleEmitter]) -> Entity {
    let entity = world.spawn();
    let mut placed = helio_pass_corona::ParticleInstanceRow {
        flags: instance_flags::LIVE | instance_flags::SPAWNING,
        size_scale: 1.0,
        tint: [1.0; 4],
        textures: [helio_pass_corona::NO_TEXTURE; helio_pass_corona::PARTICLE_EFFECT_EMITTERS],
        up: [0.0, 1.0, 0.0, 0.0],
        row: entity.index(),
        generation: 1,
        ..bytemuck::Zeroable::zeroed()
    };
    for (i, (axis, at)) in placed.axes.iter_mut().zip(position).enumerate() {
        axis[i] = 1.0;
        axis[3] = at;
    }
    let rows = emitters.iter().map(ParticleEmitter::to_row).collect();
    world.insert(entity, PlayedEmittersRow::playing(rows));
    world.insert(entity, PlacedParticles::from(placed));
    entity
}

/// Plays the effect of `entity` again from its start.
pub fn restart_effect(world: &mut World, entity: Entity) {
    if let Some(mut placed) = world.get_mut::<PlacedParticles>(entity) {
        placed.restarts += 1;
    }
}

/// Starts the effect of `entity` from its beginning, or takes it away with its
/// particles.
pub fn play_effect(world: &mut World, entity: Entity, on: bool) {
    if let Some(mut placed) = world.get_mut::<PlacedParticles>(entity) {
        placed.hidden = u32::from(!on);
        placed.restarts += u32::from(on);
    }
}

// ── The particles plugin ─────────────────────────────────────────────────────

/// The deferred preset with the plugin's features (Helio's presets do not
/// list them: the particles are a Pulsar plugin's).
pub fn preset() -> helio_presets::PresetGraph {
    helio_mesh_host::presets::with(
        helio_presets::Preset::Deferred,
        &helio_feature_api::FeatureSet::new()
            .with(helio_pass_corona::CoronaFeature)
            // The lighting plugins' (Helio's presets list neither).
            .with(helio_pass_sky::SkyFeature)
            .with(helio_pass_gi::GiFeature),
    )
}

// The plugin's rows as standalone hosts author them (contract rows, as
// `helio_components` does for Helio's own kinds).
use helio_pass_corona::instance_flags;
use particles_component::{ParticleEmitter, PlayedEmittersRow};
use pulsar_scenedb_derive::SceneStore;

/// Ties a component to its contract row: same size, every field at the same
/// offset, stored under the contract's key. Adds the conversions. (As
/// `helio_components::same_layout!`, for rows Helio no longer has.)
macro_rules! same_layout {
    ($component:ident, $row:path, $contract:path, $key:literal; $($field:ident),* $(,)?) => {
        const _: () = {
            assert!(::core::mem::size_of::<$component>() == ::core::mem::size_of::<$row>());
            assert!(::core::mem::align_of::<$component>() == ::core::mem::align_of::<$row>());
            $(
                assert!(
                    ::core::mem::offset_of!($component, $field)
                        == ::core::mem::offset_of!($row, $field)
                );
            )*
            $contract.assert_producer::<$component>($key);
        };

        impl ::core::convert::From<$row> for $component {
            fn from(row: $row) -> Self {
                ::bytemuck::cast(row)
            }
        }

        impl ::core::convert::From<$component> for $row {
            fn from(component: $component) -> Self {
                ::bytemuck::cast(component)
            }
        }

        impl $component {
            /// This component as its contract row.
            pub fn row(&self) -> $row {
                ::bytemuck::cast(*self)
            }
        }

        impl ::core::ops::Deref for $component {
            type Target = $row;
            fn deref(&self) -> &$row {
                ::bytemuck::cast_ref(self)
            }
        }

        impl ::core::ops::DerefMut for $component {
            fn deref_mut(&mut self) -> &mut $row {
                ::bytemuck::cast_mut(self)
            }
        }
    };
}

/// A placed effect. In the engine the plugin's row join writes this row from
/// the authored component and its owner; a standalone host has no join and
/// places it itself.
#[derive(SceneStore, bytemuck::Pod, bytemuck::Zeroable, Clone, Copy, Debug, PartialEq)]
#[repr(C)]
#[gpu(layout = packed, buffer = "corona_emitters")]
pub struct PlacedParticles {
    #[gpu]
    pub flags: u32,
    #[gpu]
    pub burst_total: u32,
    #[gpu]
    pub restarts: u32,
    #[gpu]
    pub size_scale: f32,
    #[gpu]
    pub tint: [f32; 4],
    #[gpu]
    pub textures: [u32; 8],
    #[gpu]
    pub up: [f32; 4],
    #[gpu]
    pub play: [f32; 4],
    #[gpu]
    pub axes: [[f32; 4]; 3],
    #[gpu]
    pub row: u32,
    #[gpu]
    pub generation: u32,
    #[gpu]
    pub hidden: u32,
    #[gpu]
    pub space: u32,
}
same_layout!(PlacedParticles, helio_pass_corona::ParticleInstanceRow, helio_pass_corona::CORONA_EMITTERS, "corona_emitters"; flags, burst_total, restarts, size_scale, tint, textures, up, play, axes, row, generation, hidden, space);
