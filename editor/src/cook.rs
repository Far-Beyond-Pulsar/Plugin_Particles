//! How a package holds an effect: the file itself, naming its images where
//! the package puts them.

use std::collections::BTreeSet;
use std::path::Path;

use particles_component::effect::ParticleEffect;
use plugin_editor_api::CookContext;
use plugin_editor_api::file_types::{CookOutput, CookedFile};

/// Where the package holds the project file `relative`: under `assets/`, the
/// project's own `assets/` folder flattened into it.
fn shipped_path(relative: &str) -> String {
    format!(
        "assets/{}",
        relative.strip_prefix("assets/").unwrap_or(relative)
    )
}

/// `path` as a project path, however the file wrote it.
fn project_path(root: &Path, path: &str) -> String {
    let path = Path::new(path);
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// The file type's cook: every image is rewritten to its shipped path, and
/// returned (as a project path) so the packer ships it.
pub fn cook(context: &CookContext<'_>) -> Result<CookOutput, String> {
    let shown = context.source_path.display();
    let text = engine_fs::virtual_fs::read_to_string(context.source_path)
        .map_err(|error| format!("could not read '{shown}': {error}"))?;
    let mut effect =
        ParticleEffect::from_json(&text).map_err(|error| format!("'{shown}': {error}"))?;
    let mut images = BTreeSet::new();
    for emitter in &mut effect.emitters {
        if emitter.texture.is_empty() {
            continue;
        }
        let image = project_path(context.project_root, &emitter.texture);
        emitter.texture = shipped_path(&image).into();
        images.insert(image);
    }
    Ok(CookOutput::new(
        vec![CookedFile {
            path: context.content_path.to_path_buf(),
            bytes: effect.to_json()?.into_bytes(),
        }],
        images.into_iter().collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use particles_component::emitter::ParticleEmitter;

    #[test]
    fn a_packaged_effect_names_the_images_the_package_ships() {
        let project = tempfile::tempdir().unwrap();
        let source = project.path().join("fire.particles");
        let emitter = |texture: &str| ParticleEmitter {
            texture: texture.into(),
            ..Default::default()
        };
        let effect = ParticleEffect {
            emitters: vec![
                emitter("assets/fx/flame.png"),
                emitter("fx/spark.png"),
                emitter(""),
                emitter("fx/spark.png"),
            ],
        };
        engine_fs::virtual_fs::write_file(&source, effect.to_json().unwrap().as_bytes()).unwrap();

        let cooked = cook(&CookContext {
            project_root: project.path(),
            source_path: &source,
            content_path: Path::new("assets/fire.particles"),
            optimization: Default::default(),
        })
        .unwrap();

        assert_eq!(cooked.dependencies, ["assets/fx/flame.png", "fx/spark.png"]);
        let text = String::from_utf8(cooked.files[0].bytes.clone()).unwrap();
        let shipped = ParticleEffect::from_json(&text).unwrap();
        let images: Vec<&str> = shipped.emitters.iter().map(|e| &*e.texture).collect();
        assert_eq!(
            images,
            [
                "assets/fx/flame.png",
                "assets/fx/spark.png",
                "",
                "assets/fx/spark.png"
            ]
        );
    }
}
