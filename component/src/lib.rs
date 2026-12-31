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
//! - What is said when a level has more emitters than are played ([`limit`]).
//! - The rain and the snow of the weather, as the feature draws them
//!   ([`falling`]).
//!
//! This crate registers nothing itself but its type's SceneDB attachments
//! (GPU mirror and clear, handle ledger): the plugin's root crate
//! (`particles_plugin`) submits the component class and every registration
//! above, in one place.

#[cfg(feature = "gpu")]
pub mod falling;
#[cfg(feature = "gpu")]
mod rows;
#[cfg(feature = "gpu")]
pub use rows::*;

pub mod component;
pub mod effect;
pub mod emitter;
pub mod limit;
pub mod stand;
pub mod timeline;

pub use component::*;
pub use emitter::*;
pub use limit::EmitterLimit;
pub use stand::EmittersStand;
pub use timeline::{PARTICLE_DRIVER, PARTICLE_DRIVER_EXTENSIONS, PARTICLE_DRIVER_NAME};
