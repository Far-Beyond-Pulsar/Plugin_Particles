//! The particle effect editor (`pulsar.particles`): the `.particles` file
//! type, how a package holds it ([`cook`]), what the asset tools need to read
//! and write one ([`assistant`]) and the panel that edits one ([`panel`]). The
//! plugin's root registers it behind `editor`.
//!
//! The panel shows an effect's emitters in a list and the chosen one's
//! properties in the editor's shared inspector. It draws no preview of its
//! own: a saved effect reloads in every open scene that plays it, so the
//! level's viewport is the preview. Under the properties it says how many
//! particles the level has alive and warns when the pool ran out
//! (`helio_pass_corona::pool_use`).

rust_i18n::i18n!("locales", fallback = "en");

/// Registers this crate's `locales` as the plugin's translations of its
/// static text (the root's `build`).
pub fn register_translations(p: &mut pulsar_plugins::PluginBuilder) {
    pulsar_plugins::translations!(p);
}

pub mod assistant;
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
