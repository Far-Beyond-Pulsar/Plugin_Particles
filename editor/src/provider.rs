//! The editor provider: the `.particles` file type and the editor that opens
//! it.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, AppContext as _, Window};
use particles_component::effect::{PARTICLE_EFFECT_EXTENSION, ParticleEffect};
use particles_component::emitter::ParticleEmitter;
use plugin_editor_api::*;
use plugin_manager::{BuiltinEditorProvider, EditorContext};
use ui::IconName;
use ui::dock::PanelView;

use crate::panel::ParticleEffectEditor;

/// The provider's id (the registration's).
pub const PROVIDER_ID: &str = "com.pulsar.particle-effect-editor";
const EDITOR_ID: &str = "particle-effect-editor";
pub(crate) const ICON: IconName = IconName::Sparks;

/// Opens `.particles` files in the effect editor.
pub struct ParticleEffectEditorProvider;

impl ParticleEffectEditorProvider {
    /// The registration's factory.
    pub fn create() -> Arc<dyn BuiltinEditorProvider> {
        Arc::new(Self)
    }
}

/// What a newly created effect holds: one emitter, so it shows something.
fn new_effect() -> ParticleEffect {
    ParticleEffect {
        emitters: vec![ParticleEmitter {
            name: "Emitter 1".to_owned(),
            ..Default::default()
        }],
    }
}

impl BuiltinEditorProvider for ParticleEffectEditorProvider {
    fn provider_id(&self) -> &str {
        PROVIDER_ID
    }

    fn file_types(&self) -> Vec<FileTypeDefinition> {
        vec![FileTypeDefinition {
            id: FileTypeId::new(PARTICLE_EFFECT_EXTENSION),
            extension: PARTICLE_EFFECT_EXTENSION.to_owned(),
            display_name: "Particle Effect".to_string(),
            icon: ICON,
            color: gpui::rgb(0xD9643A).into(),
            structure: FileStructure::Standalone,
            default_content: serde_json::to_value(new_effect()).unwrap_or_default(),
            creation_directory: None,
            cook: crate::cook::cook,
            categories: vec!["Effects".to_owned()],
        }]
    }

    fn editors(&self) -> Vec<EditorMetadata> {
        vec![EditorMetadata {
            id: EditorId::new(EDITOR_ID),
            display_name: "Particle Effect Editor".to_string(),
            supported_file_types: vec![FileTypeId::new(PARTICLE_EFFECT_EXTENSION)],
        }]
    }

    fn can_handle(&self, editor_id: &EditorId) -> bool {
        editor_id.as_str() == EDITOR_ID
    }

    fn create_editor(
        &self,
        file_path: PathBuf,
        editor_context: &EditorContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Arc<dyn PanelView>, PluginError> {
        let undo = editor_context.services.undo.clone();
        let panel = cx.new(|cx| ParticleEffectEditor::new(file_path, Some(&undo), window, cx));
        Ok(Arc::new(panel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_effect_reads_back() {
        let types = ParticleEffectEditorProvider.file_types();
        assert_eq!(types.len(), 1);
        assert!(types[0].is_creatable());
        let text = types[0].default_content.to_string();
        assert_eq!(ParticleEffect::from_json(&text).unwrap(), new_effect());
    }
}
