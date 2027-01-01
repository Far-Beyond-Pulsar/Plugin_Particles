//! An effect file (`.particles`): the emitters that play together, as JSON.
//!
//! A component names one by path. The world loads it on a worker thread
//! ([`load`]) with the images its emitters show ([`dependencies`],
//! [`compose`]) and binds the result; every component playing the same file
//! shares one copy of its rows, here and on the GPU. A saved file or image
//! reloads in every scene playing it.

#[cfg(feature = "gpu")]
mod loaded;
#[cfg(feature = "gpu")]
pub use loaded::*;

use crate::emitter::ParticleEmitter;
use helio_component::asset_component::{asset_source, declared_asset_id};
use helio_pass_corona::PARTICLE_EFFECT_EMITTERS;
use pulsar_scenedb::AssetId;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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

/// The asset of the effect `path` names, declared so the world loads it; zero
/// for an empty path.
pub fn effect_asset_id(path: &str) -> AssetId {
    asset_source(path).map_or(AssetId::ZERO, |source| {
        declared_asset_id(PARTICLE_EFFECT_ASSET_KIND, &source)
    })
}

/// Reads the effect file at `source`, a project-relative path.
pub fn read_effect(source: &str) -> Result<ParticleEffect, String> {
    let root = engine_state::get_project_path().map_or_else(PathBuf::new, PathBuf::from);
    let path = helio_component::subsystems::resolve_asset_path(&root, source);
    let text = engine_fs::virtual_fs::read_to_string(&path)
        .map_err(|error| format!("could not read '{}': {error}", path.display()))?;
    ParticleEffect::from_json(&text).map_err(|error| format!("'{source}': {error}"))
}

/// The effects a changed file is.
pub fn sources_for_file(path: &Path) -> Vec<String> {
    crate::timeline::forget_lengths();
    asset_source(&path.to_string_lossy()).into_iter().collect()
}

/// Whether the file at `path` is an effect.
pub fn is_effect_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(PARTICLE_EFFECT_EXTENSION))
}

#[cfg(test)]
mod damaged_files {
    use super::*;

    #[test]
    fn damaged_copies_of_an_effect_never_crash_the_reader() {
        let valid = ParticleEffect {
            emitters: vec![ParticleEmitter::default()],
        }
        .to_json()
        .unwrap()
        .into_bytes();
        let mut damaged = pulsar_fuzz::json(&valid);
        damaged.extend(pulsar_fuzz::bytes(&valid, 200));
        pulsar_fuzz::survives(&damaged, |file| {
            if let Ok(effect) = ParticleEffect::from_json(&String::from_utf8_lossy(file)) {
                let _ = effect.to_json();
            }
        });
    }
}
