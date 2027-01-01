//! How a package holds an effect: the file itself, naming its images where
//! the package puts them.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use particles_component::effect::ParticleEffect;
use plugin_editor_api::CookContext;
use plugin_editor_api::file_types::{CookOutput, CookedFile};
use pulsar_nebula::proto::LaneKind;
use pulsar_nebula::{Builder, JobContext, Resources};
use serde::{Deserialize, Serialize};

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

/// An effect file's text, and what its paths are read against.
#[derive(Serialize, Deserialize)]
struct Input {
    project_root: PathBuf,
    content_path: PathBuf,
    text: String,
}

pub const BUILDER: &str = "particles.cook";

/// The builder, as the plugin's root registers it.
pub const fn builder(origin: &'static str) -> Builder {
    Builder {
        origin,
        id: BUILDER,
        version: 1,
        lane: LaneKind::Cpu,
        build,
    }
}

static COOK: Builder = builder(env!("CARGO_PKG_NAME"));

fn build(_: &JobContext<'_>, _: &Resources, input: &[u8]) -> Result<Vec<u8>, String> {
    let input: Input = pulsar_nebula::decode(input)?;
    pulsar_nebula::encode(&transform(input)?)
}

/// Every image is rewritten to its shipped path, and returned (as a project
/// path) so the packer ships it.
fn transform(input: Input) -> Result<CookOutput, String> {
    let mut effect = ParticleEffect::from_json(&input.text)?;
    let mut images = BTreeSet::new();
    for emitter in &mut effect.emitters {
        if emitter.texture.is_empty() {
            continue;
        }
        let image = project_path(&input.project_root, &emitter.texture);
        emitter.texture = shipped_path(&image).into();
        images.insert(image);
    }
    Ok(CookOutput::new(
        vec![CookedFile {
            path: input.content_path,
            bytes: effect.to_json()?.into_bytes(),
        }],
        images.into_iter().collect(),
    ))
}

/// The file type's cook: a Nebula job, here or on the cluster.
pub fn cook(context: &CookContext<'_>) -> Result<CookOutput, String> {
    let shown = context.source_path.display();
    let text = engine_fs::virtual_fs::read_to_string(context.source_path)
        .map_err(|error| format!("could not read '{shown}': {error}"))?;
    let input = Input {
        project_root: context.project_root.to_path_buf(),
        content_path: context.content_path.to_path_buf(),
        text,
    };
    let title = format!("Cook {}", context.content_path.display());
    pulsar_nebula::call(&COOK, title, &input).map_err(|error| format!("'{shown}': {error}"))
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
