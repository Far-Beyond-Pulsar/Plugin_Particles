//! What the plugin registers for the editor (the `editor` feature): the
//! `.particles` file type and its editor.

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // Packaging cooks an effect as a Nebula job.
    p.add(particles_editor::cook::builder(p.origin()));
    // The icon the editor shows beside this plugin (Extensions window).
    p.add(pulsar_plugins::PluginIcon {
        origin: p.origin(),
        format: pulsar_plugins::IconFormat::Png,
        bytes: include_bytes!("../icon.png"),
    });
    p.add(plugin_manager::PluginEditorProvider {
        origin: p.origin(),
        id: particles_editor::PROVIDER_ID,
        create: particles_editor::ParticleEffectEditorProvider::create,
    });
}
