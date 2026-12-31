//! What the plugin registers for the editor (the `editor` feature): the
//! `.particles` file type and its editor.

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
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
    // Reading and writing the file type with the asset tools.
    p.add(particles_editor::assistant::format(p.origin()));
}
