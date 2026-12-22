//! An effect file (`.particles`): the emitters that play together, as JSON.
//!
//! A component names one by path. The world loads it on a worker thread
//! ([`load`]) with the images its emitters show ([`dependencies`],
//! [`compose`]) and binds the result; every component playing the same file
//! shares one copy of its rows, here and on the GPU. A saved file or image
//! reloads in every scene playing it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use helio_component::asset_component::{asset_source, declared_asset_id};
use helio_component::cooked_texture::TextureUse;
use helio_component::texture_assets::{LoadedTexture, resident_slot_staged, texture_asset_id};
use helio_pass_corona::{
    NO_TEXTURE, PARTICLE_EFFECT_EMITTERS, PENDING_TEXTURE, ParticleEmitterRow,
};
use pulsar_scenedb::gpu::GpuMirrorHandle;
use pulsar_scenedb::{AssetDependency, AssetId, AssetPayload, AssetView};
use serde::{Deserialize, Serialize};

use crate::emitter::ParticleEmitter;

/// The SceneDB asset kind of effects.
pub const PARTICLE_EFFECT_ASSET_KIND: &str = "pulsar.particles.effect";
/// The file extension, without the dot.
pub const PARTICLE_EFFECT_EXTENSION: &str = "particles";

pulsar_world_registry::asset_path_type! {
    /// An effect file, project-relative.
    pub ParticleEffectPath,
    empty = "No effect (the fields below)",
    extensions = ["particles"]
}

/// What an effect file holds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ParticleEffect {
    pub emitters: Vec<ParticleEmitter>,
}

impl ParticleEffect {
    /// Reads a file's text.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let effect: Self = serde_json::from_str(text).map_err(|error| error.to_string())?;
        if effect.emitters.len() > PARTICLE_EFFECT_EMITTERS {
            return Err(format!(
                "{} emitters, at most {PARTICLE_EFFECT_EMITTERS} play together",
                effect.emitters.len()
            ));
        }
        for (at, emitter) in effect.emitters.iter().enumerate() {
            emitter
                .check()
                .map_err(|error| format!("emitter {at} '{}': {error}", emitter.name))?;
        }
        Ok(effect)
    }

    /// The file's text.
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|error| error.to_string())
    }
}

/// An emitter's image, as it was loaded with the effect.
#[derive(Clone)]
struct EffectImage {
    id: AssetId,
    version: u64,
    image: Arc<LoadedTexture>,
}

/// An effect ready to play.
pub struct LoadedEffect {
    rows: Arc<[ParticleEmitterRow]>,
    /// Each emitter's own image: none for a built-in sprite.
    images: Vec<Option<Result<EffectImage, ()>>>,
}

impl LoadedEffect {
    pub fn rows(&self) -> &Arc<[ParticleEmitterRow]> {
        &self.rows
    }

    /// Each emitter's image in `mirror`'s texture store.
    pub(crate) fn texture_slots(
        &self,
        mirror: &GpuMirrorHandle,
    ) -> [u32; PARTICLE_EFFECT_EMITTERS] {
        let mut slots = [NO_TEXTURE; PARTICLE_EFFECT_EMITTERS];
        for (slot, held) in slots.iter_mut().zip(&self.images) {
            let Some(held) = held else { continue };
            *slot = match held {
                Ok(held) => resident_slot_staged(
                    held.id,
                    held.version,
                    &held.image,
                    TextureUse::Color,
                    mirror,
                )
                .unwrap_or_else(|error| {
                    tracing::warn!("a particle effect's image: {error}");
                    PENDING_TEXTURE
                }),
                Err(()) => PENDING_TEXTURE,
            };
        }
        slots
    }
}

/// The asset of the effect `path` names, declared so the world loads it; zero
/// for an empty path.
pub fn effect_asset_id(path: &str) -> AssetId {
    asset_source(path).map_or(AssetId::ZERO, |source| {
        declared_asset_id(PARTICLE_EFFECT_ASSET_KIND, &source)
    })
}

/// The effects a changed file is.
pub fn sources_for_file(path: &Path) -> Vec<String> {
    asset_source(&path.to_string_lossy()).into_iter().collect()
}

/// Whether the file at `path` is an effect.
pub fn is_effect_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(PARTICLE_EFFECT_EXTENSION))
}

/// The kind's loader (on a SceneDB worker thread).
pub fn load(source: &str) -> Result<AssetPayload, String> {
    profiling::profile_scope!("ParticleEffect::load");
    let root = engine_state::get_project_path().map_or_else(PathBuf::new, PathBuf::from);
    let path = helio_component::subsystems::resolve_asset_path(&root, source);
    let text = engine_fs::virtual_fs::read_to_string(&path)
        .map_err(|error| format!("could not read '{}': {error}", path.display()))?;
    let effect =
        ParticleEffect::from_json(&text).map_err(|error| format!("'{source}': {error}"))?;
    Ok(Arc::new(effect))
}

/// The images a loaded effect's emitters show, in their order.
pub fn dependencies(loaded: &AssetPayload) -> Vec<AssetId> {
    loaded
        .downcast_ref::<ParticleEffect>()
        .map_or_else(Vec::new, |effect| images_of(effect).collect())
}

fn images_of(effect: &ParticleEffect) -> impl Iterator<Item = AssetId> {
    effect
        .emitters
        .iter()
        .filter(|emitter| !emitter.texture.is_empty())
        .map(|emitter| texture_asset_id(&emitter.texture))
}

/// The effect to play, from its file and its images. An image that does not
/// load leaves its emitter unseen; the others play.
pub fn compose(loaded: &AssetPayload, needs: &[AssetDependency]) -> Result<AssetPayload, String> {
    let effect = loaded
        .downcast_ref::<ParticleEffect>()
        .ok_or("not a particle effect")?;
    let mut needs = needs.iter();
    let images = effect
        .emitters
        .iter()
        .map(|emitter| {
            if emitter.texture.is_empty() {
                return None;
            }
            let held = needs.next().and_then(|need| {
                let image = need.payload::<LoadedTexture>()?;
                image.prepare(TextureUse::Color).ok()?;
                Some(EffectImage {
                    id: need.id,
                    version: need.version,
                    image,
                })
            });
            if held.is_none() {
                tracing::warn!(
                    "the image '{}' of the particle emitter '{}' did not load",
                    &*emitter.texture,
                    emitter.name
                );
            }
            Some(held.ok_or(()))
        })
        .collect();
    Ok(Arc::new(LoadedEffect {
        rows: effect
            .emitters
            .iter()
            .map(ParticleEmitter::to_row)
            .collect(),
        images,
    }))
}

/// Bytes a loaded effect holds, for the cache budget (its images are
/// budgeted by theirs).
pub fn payload_size(payload: &AssetPayload) -> usize {
    payload
        .downcast_ref::<LoadedEffect>()
        .map_or(0, |effect| std::mem::size_of_val(&*effect.rows))
}

/// The effect a component's path names, as the world loaded it.
#[derive(Clone, Default)]
pub struct BoundEffect(Option<(AssetId, Arc<LoadedEffect>)>);

impl BoundEffect {
    /// The effect, when it is the one `path` names now.
    pub fn for_path(&self, path: &str) -> Option<&Arc<LoadedEffect>> {
        let (id, effect) = self.0.as_ref()?;
        (*id == effect_asset_id(path)).then_some(effect)
    }

    /// Takes in what loaded for `view`, when it is what `path` names.
    pub(crate) fn bind(&mut self, path: &str, view: &AssetView) {
        if view.id.is_zero() || view.id != effect_asset_id(path) {
            return;
        }
        self.0 = view
            .payload::<LoadedEffect>()
            .map(|effect| (view.id, effect));
        if self.0.is_none() {
            tracing::warn!("particle effect '{path}' is unavailable ({:?})", view.state);
        }
    }
}

impl std::fmt::Debug for BoundEffect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Some((id, effect)) => {
                write!(
                    f,
                    "BoundEffect({:032x}, {} emitters)",
                    id.0,
                    effect.rows.len()
                )
            }
            None => f.write_str("BoundEffect(none)"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emitter::{ColorKey, ParticleBurst};

    fn effect() -> ParticleEffect {
        ParticleEffect {
            emitters: vec![
                ParticleEmitter {
                    name: "Smoke".into(),
                    bursts: vec![ParticleBurst::default()],
                    ..Default::default()
                },
                ParticleEmitter {
                    texture: "nowhere.png".into(),
                    color_over_life: vec![ColorKey {
                        life: 0.5,
                        color: [1.0, 0.0, 0.0, 1.0],
                    }],
                    ..Default::default()
                },
            ],
        }
    }

    #[test]
    fn a_file_reads_back_as_it_was_written() {
        let text = effect().to_json().unwrap();
        assert_eq!(ParticleEffect::from_json(&text).unwrap(), effect());
        let short = ParticleEffect::from_json(r#"{"emitters":[{"rate":5}]}"#).unwrap();
        assert_eq!(short.emitters[0].rate, 5.0);
        assert_eq!(
            short.emitters[0].lifetime,
            ParticleEmitter::default().lifetime
        );
    }

    #[test]
    fn a_file_that_would_not_play_as_written_says_why() {
        let many = ParticleEffect {
            emitters: vec![ParticleEmitter::default(); PARTICLE_EFFECT_EMITTERS + 1],
        };
        assert!(
            ParticleEffect::from_json(&many.to_json().unwrap())
                .unwrap_err()
                .contains("9 emitters")
        );
        for wrong in [
            r#"{"emitters":[{"name":"A","bursts":[{},{},{},{},{}]}]}"#,
            r#"{"emitters":[{"name":"A","size_over_life":[{"life":1}]}]}"#,
            r#"{"emitters":[{"name":"A","colour":1}]}"#,
        ] {
            assert!(ParticleEffect::from_json(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn an_image_that_did_not_load_leaves_the_other_emitters_playing() {
        let loaded: AssetPayload = Arc::new(effect());
        assert_eq!(dependencies(&loaded).len(), 1);
        let composed = compose(&loaded, &[]).unwrap();
        let composed = composed.downcast_ref::<LoadedEffect>().unwrap();
        assert_eq!(composed.rows.len(), 2);
        assert!(composed.images[0].is_none());
        assert!(matches!(composed.images[1], Some(Err(()))));
    }
}
