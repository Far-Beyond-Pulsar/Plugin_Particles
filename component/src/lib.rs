//! Particles (`pulsar.particles`): the component crate of the plugin that
//! owns GPU particle emitters.
//!
//! - The component ([`component`]): `ParticleEmitterComponent`, GPU
//!   particles spawned at its owner (the Corona pass).
//! - What it plays ([`emitter`]): one emitter as authored, and the effect
//!   file ([`effect`], `.particles`) that holds several.
//! - Its rows, derived from the authored value: who is playing and how
//!   ([`CoronaEmitterSourceRow`], which the plugin's join places at the
//!   owner, `helio_pass_corona::scene_rows`) and what it plays
//!   ([`PlayedEmittersRow`], shared by every component playing the same).
//! - What the engine runs for them: the plugin's Helio feature
//!   ([`render_features`]: `helio_pass_corona::CoronaFeature`), its scene
//!   rows ([`register_columns`], [`emitter_rows`]) and whether live emitters
//!   keep a realtime viewport drawing ([`watch_particles`],
//!   [`particles_live`]).
//!
//! This crate registers nothing itself but its type's SceneDB attachments
//! (GPU mirror and clear, handle ledger): the plugin's root crate
//! (`particles_plugin`) submits the component class and every registration
//! above, in one place.

pub mod component;
pub mod effect;
pub mod emitter;

pub use component::*;
pub use emitter::*;

use helio_pass_corona::{
    NO_TEXTURE, PARTICLE_EFFECT_EMITTERS, PENDING_TEXTURE, ParticleEmitterRow, instance_flags,
};
use pulsar_scenedb::gpu::{
    GpuMirrorHandle, SceneGpuStore, clear_derived_row, structural_content_id, write_derived_row,
};
use pulsar_scenedb::handle_ledger::{ContentAddressed, HandleId};
use pulsar_scenedb_derive::SceneStore;

/// Where the components' source rows live.
pub const CORONA_EMITTER_SOURCES_BUFFER: &str = "corona_emitter_sources";

/// A component's source row: the first [`helio_pass_corona::SOURCE_WORDS`]
/// words of the pass's `ParticleInstanceRow`, which the join completes with
/// the owner's place. A disabled component's row is zero, which the join
/// skips.
#[derive(SceneStore, bytemuck::Pod, bytemuck::Zeroable, Clone, Copy, Debug, PartialEq)]
#[repr(C)]
#[gpu(layout = packed, buffer = "corona_emitter_sources")]
pub struct CoronaEmitterSourceRow {
    /// `instance_flags`, the bursts asked for, the restarts, the size's scale.
    #[gpu]
    pub state: [u32; 4],
    #[gpu]
    pub tint: [f32; 4],
    /// Each emitter's image in the scene's texture store.
    #[gpu]
    pub textures: [u32; PARTICLE_EFFECT_EMITTERS],
}

impl CoronaEmitterSourceRow {
    pub fn of(
        emitter: &ParticleEmitterComponent,
        textures: [u32; PARTICLE_EFFECT_EMITTERS],
    ) -> Self {
        if !emitter.enabled {
            return bytemuck::Zeroable::zeroed();
        }
        let spawning = if emitter.emitting {
            instance_flags::SPAWNING
        } else {
            0
        };
        Self {
            state: [
                instance_flags::LIVE | spawning,
                emitter.burst_total,
                emitter.restarts,
                emitter.effect_scale.max(0.0).to_bits(),
            ],
            tint: emitter.effect_tint,
            textures,
        }
    }
}

/// Names a list of emitter rows by its content: components playing the same
/// one share its copy on the GPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EmittersKey(HandleId);

impl ContentAddressed for EmittersKey {
    fn content_id(&self) -> HandleId {
        self.0
    }
}

/// The emitters a component plays, in the pass's pool of them
/// (`helio_pass_corona::PARTICLE_EMITTERS_BUFFER`).
#[derive(SceneStore)]
pub struct PlayedEmittersRow {
    pub key: EmittersKey,
    #[gpu(buffer = "particle_effect_emitters", mirror = Once, content_id = "key")]
    pub emitters: Vec<ParticleEmitterRow>,
}

impl PlayedEmittersRow {
    /// The emitters of its effect file; of its own fields with none. None
    /// while the file loads.
    pub fn of(emitter: &ParticleEmitterComponent) -> Self {
        let emitters = if emitter.effect.is_empty() {
            vec![emitter.emitter().to_row()]
        } else {
            emitter
                .loaded
                .for_path(&emitter.effect)
                .map_or_else(Vec::new, |effect| effect.rows().to_vec())
        };
        Self::playing(emitters)
    }

    /// `emitters`, under the name of their content.
    pub fn playing(emitters: Vec<ParticleEmitterRow>) -> Self {
        let key = if emitters.is_empty() {
            EmittersKey::default()
        } else {
            EmittersKey(structural_content_id(&emitters))
        };
        Self { key, emitters }
    }
}

/// Each emitter's image in `mirror`'s texture store.
fn texture_slots(
    emitter: &ParticleEmitterComponent,
    mirror: &GpuMirrorHandle,
) -> [u32; PARTICLE_EFFECT_EMITTERS] {
    if let Some(effect) = emitter.loaded.for_path(&emitter.effect) {
        return effect.texture_slots(mirror);
    }
    let mut slots = [NO_TEXTURE; PARTICLE_EFFECT_EMITTERS];
    if !emitter.texture.is_empty() {
        let slot = helio_component::texture_assets::texture_slot(
            &emitter.image,
            &emitter.texture,
            Default::default(),
            mirror,
            "particle",
        );
        slots[0] = if slot == u32::MAX {
            PENDING_TEXTURE
        } else {
            slot
        };
    }
    slots
}

fn emitter_dispatch(mirror: &GpuMirrorHandle, row: u32, data: *const (), is_new_insert: bool) {
    // SAFETY: SceneDB reaches this only through `ParticleEmitterComponent`'s
    // own `ComponentId`, with a pointer to a live value.
    let emitter = unsafe { &*(data as *const ParticleEmitterComponent) };
    let textures = if emitter.enabled {
        texture_slots(emitter, mirror)
    } else {
        [NO_TEXTURE; PARTICLE_EFFECT_EMITTERS]
    };
    write_derived_row(
        mirror,
        row,
        &CoronaEmitterSourceRow::of(emitter, textures),
        is_new_insert,
    );
    write_derived_row(mirror, row, &PlayedEmittersRow::of(emitter), is_new_insert);
}

fn emitter_clear(mirror: &GpuMirrorHandle, row: u32) {
    clear_derived_row::<CoronaEmitterSourceRow>(mirror, row);
    clear_derived_row::<PlayedEmittersRow>(mirror, row);
}

pulsar_scenedb::pulsar_reflection::inventory::submit! {
    pulsar_scenedb::gpu::GpuMirrorRegistration {
        component_id: pulsar_scenedb::component_id::<ParticleEmitterComponent>,
        dispatch: emitter_dispatch,
    }
}

pulsar_scenedb::pulsar_reflection::inventory::submit! {
    pulsar_scenedb::gpu::GpuClearRegistration {
        component_id: pulsar_scenedb::component_id::<ParticleEmitterComponent>,
        clear: emitter_clear,
    }
}

/// Registers the components' derived columns.
pub fn register_columns(store: &mut SceneGpuStore, device: &std::sync::Arc<wgpu::Device>) {
    CoronaEmitterSourceRow::register_gpu_columns_growable(store, 16, device);
    PlayedEmittersRow::register_gpu_columns_growable(store, 16, device);
}

/// The components' scene rows: the plugin's join from source rows to the
/// Corona pass's rows, placed at their owners, and the colliders their
/// particles meet.
pub fn emitter_rows(
    device: &wgpu::Device,
    keys: helio_scene_join::RowJoinKeys,
) -> Box<dyn helio_scene_join::SceneDerivation> {
    Box::new(helio_pass_corona::scene_rows::scene_rows(
        device,
        keys,
        helio_scene_join::BufferKey::of(CORONA_EMITTER_SOURCES_BUFFER),
    ))
}

/// Particles move on their own: a realtime viewport keeps drawing while an
/// enabled emitter is in the world.
pub fn particles_live(world: &pulsar_scenedb::World) -> bool {
    world
        .query::<&ParticleEmitterComponent>()
        .any(|(instance, emitter)| {
            emitter.enabled && pulsar_scene_model::attachments::is_enabled(world, instance)
        })
}

/// What [`particles_live`] reads: the emitters' changes.
pub fn watch_particles(world: &pulsar_scenedb::World) -> pulsar_scenedb::ChangeCursor {
    world.open_change_cursor::<ParticleEmitterComponent>()
}

/// The particles' feature: Corona's simulation and its overlay drawer.
pub fn render_features() -> helio_feature_api::FeatureSet {
    helio_feature_api::FeatureSet::new().with(helio_pass_corona::CoronaFeature)
}

#[cfg(test)]
mod tests {
    use super::*;
    use helio_pass_corona::ParticleInstanceRow;

    #[test]
    fn the_source_row_begins_the_pass_row() {
        assert_eq!(
            std::mem::size_of::<CoronaEmitterSourceRow>(),
            helio_pass_corona::SOURCE_WORDS as usize * 4
        );
        let mut whole = [0u32; std::mem::size_of::<ParticleInstanceRow>() / 4];
        let source = CoronaEmitterSourceRow::of(
            &ParticleEmitterComponent {
                burst_total: 7,
                restarts: 2,
                effect_scale: 3.0,
                effect_tint: [0.1, 0.2, 0.3, 0.4],
                ..Default::default()
            },
            [5; PARTICLE_EFFECT_EMITTERS],
        );
        whole[..16].copy_from_slice(bytemuck::cast_slice(&[source]));
        let row: ParticleInstanceRow = bytemuck::cast(whole);
        assert_eq!(row.flags, instance_flags::LIVE | instance_flags::SPAWNING);
        assert_eq!((row.burst_total, row.restarts, row.size_scale), (7, 2, 3.0));
        assert_eq!(row.tint, [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(row.textures, [5; PARTICLE_EFFECT_EMITTERS]);
    }

    #[test]
    fn a_disabled_emitter_derives_an_inert_row() {
        let off = ParticleEmitterComponent {
            enabled: false,
            burst_total: 9,
            ..Default::default()
        };
        let row = CoronaEmitterSourceRow::of(&off, [0; PARTICLE_EFFECT_EMITTERS]);
        assert_eq!(row, bytemuck::Zeroable::zeroed());
    }

    #[test]
    fn components_playing_the_same_share_a_key_and_others_do_not() {
        let key = |emitter: &ParticleEmitterComponent| PlayedEmittersRow::of(emitter).key;
        let one = ParticleEmitterComponent::default();
        // What scripts did to it is not part of what it plays.
        let same = ParticleEmitterComponent {
            burst_total: 4,
            emitting: false,
            ..one.clone()
        };
        assert_eq!(key(&one), key(&same));
        let other = ParticleEmitterComponent {
            emit_rate: 7.0,
            ..one.clone()
        };
        assert_ne!(key(&one), key(&other));
        // An effect still loading plays nothing, not the fields.
        let loading = ParticleEmitterComponent {
            effect: "fire.particles".into(),
            ..one
        };
        assert!(PlayedEmittersRow::of(&loading).emitters.is_empty());
    }
}
