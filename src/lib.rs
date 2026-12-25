//! Particles (`pulsar.particles`): the plugin's root crate, the one place the
//! plugin registers everything it contributes.
//!
//! The plugin's other crates hold the code: `helio-pass-corona` (the
//! feature: the shared particle pool, its simulation and the sorted drawer),
//! `particles_component` (the SceneDB emitter component, the effect file and
//! their rows) and `particles_editor` (the effect editor). None of them
//! registers a contribution; this crate imports them and registers them
//! through its [`build`], so this file and the modules below are the whole
//! list of what the plugin brings:
//!
//! - [`runtime`]: what a game links. The component class, the effect asset
//!   with its reload, the Helio feature, the scene rows and the animated
//!   content (live emitters keep a realtime viewport drawing).
//! - `examples`: the example effects, read-only files of the plugin's folder.
//! - `editor` (with the `editor` feature): the `.particles` file type, how it
//!   is packaged, and its editor.
//!
//! Every registration names this crate as its origin
//! (`p.origin()`), so the plugin gate skips all of them while
//! a project disables the plugin, and the plugin catalog lists them under
//! `pulsar.particles`. Other plugins never depend on this crate; hosts reach
//! it through the installed set or a generated game, a game without the
//! `editor` feature.

// The plugin's descriptor (`pulsar-plugin.toml`): linking this crate installs
// the plugin; a project enables it or not (`pulsar_plugins`).
pulsar_plugins::installed!("pulsar-plugin.toml", build);

/// Everything the plugin registers.
pub fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // The property categories, translated where shown.
    #[cfg(feature = "editor")]
    particles_editor::register_translations(p);
    runtime::build(p);
    examples::build(p);
    #[cfg(feature = "editor")]
    editor::build(p);
}

pub use particles_component;

mod examples;
#[cfg(feature = "gpu")]
mod rendering;
pub mod runtime;

#[cfg(feature = "editor")]
mod editor;

// The plugin as a library of its own, loaded by the editor from `plugins/editor`
// (`cargo build -p <this package> --release --features dll`).
#[cfg(feature = "dll")]
plugin_editor_api::export_library_plugin!();
