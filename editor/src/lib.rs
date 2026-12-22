//! The particle effect editor (`pulsar.particles`): the `.particles` file
//! type, how a package holds it ([`cook`]) and the panel that edits one
//! ([`panel`]). The plugin's root registers it behind `editor`.
//!
//! The panel shows an effect's emitters in a list and the chosen one's
//! properties in the editor's shared inspector. It draws no preview of its
//! own: a saved effect reloads in every open scene that plays it, so the
//! level's viewport is the preview.

rust_i18n::i18n!("locales", fallback = "en");

pub mod cook;
pub mod document;
pub mod panel;
pub mod provider;

#[cfg(test)]
mod ui_tests;

pub use provider::{PROVIDER_ID, ParticleEffectEditorProvider};

// An emitter's lists edit as cards (a type attachment, no origin: it stays
// with the types it hints).
ui_common::register_reflected_list_editor!(particles_component::emitter::ParticleBurst);
ui_common::register_reflected_list_editor!(particles_component::emitter::SizeKey);
ui_common::register_reflected_list_editor!(particles_component::emitter::ColorKey);
