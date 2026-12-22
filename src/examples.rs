//! The plugin's example effects: a read-only `examples/` folder in the
//! plugin's virtual folder (`plugins/<plugin>/examples/`), served from files
//! embedded in the binary (`examples_assets/`).

use std::sync::Arc;

use engine_fs::{EmbeddedFile, FileProvider, FolderSource, InGame, MemoryFolder, PluginFolder};

macro_rules! example {
    ($name:literal) => {
        EmbeddedFile {
            path: concat!("examples/", $name),
            bytes: include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/examples_assets/",
                $name
            )),
        }
    };
}

/// Every embedded file, by its path inside the plugin's folder.
static EXAMPLES: &[EmbeddedFile] = &[
    example!("README.md"),
    example!("Fire.particles"),
    example!("Smoke.particles"),
    example!("Sparks.particles"),
    example!("Explosion.particles"),
];

fn open(folder: PluginFolder) -> Arc<dyn FolderSource> {
    Arc::new(MemoryFolder::with_files(folder, EXAMPLES))
}

/// Registers the plugin's example files.
pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    p.add(FileProvider {
        origin: p.origin(),
        open,
        in_game: InGame::Snapshot,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use particles_component::effect::ParticleEffect;

    #[test]
    fn every_example_plays_and_is_listed_in_the_readme() {
        let text = |file: &EmbeddedFile| std::str::from_utf8(file.bytes).unwrap();
        let (readme, effects) = EXAMPLES.split_first().unwrap();
        assert!(!effects.is_empty());
        for file in effects {
            let effect = ParticleEffect::from_json(text(file))
                .unwrap_or_else(|error| panic!("{}: {error}", file.path));
            for emitter in &effect.emitters {
                // Every particle an emitter spawns has room: at most this
                // many are alive at once.
                let run = if emitter.duration > 0.0 {
                    emitter.duration
                } else {
                    f32::INFINITY
                };
                let life = emitter.lifetime + emitter.lifetime_variation;
                let runs = (life / run).ceil().max(1.0);
                let bursts: f32 = emitter.bursts.iter().map(|b| b.count + b.spread).sum();
                let alive = emitter.rate * life + bursts * runs;
                assert!(
                    alive <= emitter.max_particles as f32,
                    "{} '{}' can have {alive} alive",
                    file.path,
                    emitter.name
                );
            }
            let name = file.path.trim_start_matches("examples/");
            assert!(text(readme).contains(name), "the README lists {name}");
        }
    }
}
