//! What an assistant and other tools need to read and write `.particles` files
//! ([`AssetFormat`]): how one is laid out, and what is wrong with one.

use helio_pass_corona::{EMITTER_BURSTS, EMITTER_KEYS, PARTICLE_EFFECT_EMITTERS};
use particles_component::effect::{PARTICLE_EFFECT_EXTENSION, ParticleEffect};
use particles_component::emitter::ParticleEmitter;
use plugin_editor_api::{
    AssetEditor, AssetFile, AssetFormat, AssetProblem, CheckedAsset, ProblemLevel,
};
use pulsar_reflection::EngineClass as _;
use serde_json::{Value, json};

use crate::panel::ParticleEffectEditor;

/// The format, for the plugin's registrations.
pub fn format(origin: &'static str) -> AssetFormat {
    AssetFormat {
        origin,
        extension: PARTICLE_EFFECT_EXTENSION,
        title: "Particle effect",
        summary: "Fire, smoke, sparks and the like: up to eight emitters that play together.",
        describe,
        check,
        editor: Some(AssetEditor::of::<ParticleEffectEditor>()),
    }
}

/// What a field means where its name, default and range do not say it.
const MEANINGS: &[(&str, &str)] = &[
    ("max_particles", "Most particles alive at once."),
    ("rate", "Particles a second."),
    ("bursts", "Particles spawned together: see `lists`."),
    (
        "script_burst",
        "Of the particles a script's burst asks for, how many this emitter spawns.",
    ),
    ("delay", "Seconds before it starts."),
    ("duration", "Seconds of one run; 0 never ends."),
    ("loops", "Runs; 0 forever."),
    ("lifetime", "Seconds a particle lives."),
    (
        "shape",
        "Point, Sphere, Box, Cone or Ring: where particles start.",
    ),
    ("radius", "Metres, of a Sphere, Cone or Ring."),
    ("extents", "Full size of a Box, in metres."),
    ("angle", "Degrees from a Cone's middle to its side."),
    ("thickness", "Metres, of a Ring."),
    ("velocity", "Metres a second; Y is up."),
    ("velocity_variation", "Random spread of it on each axis."),
    ("outward", "Speed away from the shape's middle."),
    (
        "acceleration",
        "Metres a second squared; [0, -9.81, 0] falls.",
    ),
    ("drag", "Share of the speed lost a second."),
    (
        "wind",
        "How much of the level's wind moves them; needs drag.",
    ),
    ("turbulence", "How hard swirling air pushes, in m/s2."),
    ("turbulence_size", "Metres of one swirl."),
    (
        "turn_with_owner",
        "The shape and velocities turn with the object.",
    ),
    ("follow_owner", "Live particles move with the object."),
    ("collide", "Particles meet the scene's colliders."),
    (
        "collision_radius",
        "A particle's radius against them, as a share of half its size.",
    ),
    (
        "bounce",
        "Share of the speed into a surface it leaves with.",
    ),
    ("friction", "0 slips along a surface, 1 grips."),
    (
        "collision_loss",
        "Share of its lifetime a particle loses on touching something.",
    ),
    ("size", "Full width in metres."),
    ("size_variation", "Random spread, as a share of the size."),
    (
        "size_over_life",
        "Multiplies the size: see `lists`. Empty keeps it.",
    ),
    ("color_over_life", "See `lists`. Empty is white."),
    ("brightness", "Multiplies the colour; above 1 glows."),
    (
        "additive",
        "0 covers what is behind it (smoke), 1 only adds light (fire).",
    ),
    (
        "lighting",
        "How much of its colour is the scene's light on it: 0 glows by itself.",
    ),
    (
        "softness",
        "Metres in front of a surface over which it fades out.",
    ),
    ("rotation", "Degrees."),
    ("spin", "Degrees a second."),
    (
        "stretch",
        "Seconds of its velocity a sprite is stretched along.",
    ),
    (
        "texture",
        "An image of the project, by its path; empty uses `sprite`.",
    ),
    (
        "sprite",
        "0-3 soft blobs, 4-7 rings, 8-11 stars, 12-15 sparkles, 16-19 smoke, 20-23 flames.",
    ),
    (
        "flipbook_columns",
        "The image's sheet of frames, row by row from the top left.",
    ),
    ("flipbook_frames", "Frames played; 0 plays all."),
    (
        "flipbook_rate",
        "Frames a second; 0 plays them once over a particle's life.",
    ),
    ("flipbook_random", "Each particle starts at its own frame."),
];

fn describe() -> String {
    let defaults = serde_json::to_value(ParticleEmitter::default()).unwrap_or_default();
    let mut emitter = serde_json::Map::new();
    for property in ParticleEmitter::default().get_properties() {
        let mut field = json!({ "default": defaults[property.name] });
        if let (Some(min), Some(max)) = (property.limits.min, property.limits.max) {
            field["range"] = json!([min, max]);
        }
        let meaning = MEANINGS.iter().find(|(name, _)| *name == property.name);
        if let Some((_, meaning)) = meaning {
            field["is"] = json!(meaning);
        }
        emitter.insert(property.name.to_owned(), field);
    }
    json!({
        "file": {
            "emitters": format!("A list of at most {PARTICLE_EFFECT_EMITTERS} emitters.")
        },
        "emitter": emitter,
        "lists": {
            "bursts": format!(
                "At most {EMITTER_BURSTS}: {{ time: seconds into a run, count, spread: how many \
                 more or fewer }}."
            ),
            "size_over_life": format!(
                "At most {EMITTER_KEYS}: {{ life: 0 at birth to 1 at death, size }}."
            ),
            "color_over_life": format!(
                "At most {EMITTER_KEYS}: {{ life, color: [red, green, blue, opacity], linear, \
                 0 to 1 }}."
            )
        },
        "notes": "A field that is left out has its default. A `_variation` is a random spread \
                  around the field it is named after. An unknown field is refused.",
        "example": {
            "emitters": [{
                "name": "Sparks",
                "rate": 40,
                "lifetime": 0.8,
                "shape": "Cone",
                "angle": 25,
                "outward": 4,
                "acceleration": [0, -9.81, 0],
                "size": 0.03,
                "color_over_life": [
                    { "life": 0, "color": [1, 0.8, 0.4, 1] },
                    { "life": 1, "color": [1, 0.2, 0, 0] }
                ],
                "brightness": 10,
                "additive": 1
            }]
        }
    })
    .to_string()
}

/// The numbers of `emitter` that are outside what its editor lets one set.
fn out_of_range(emitter: &ParticleEmitter, at: usize, problems: &mut Vec<AssetProblem>) {
    let held = serde_json::to_value(emitter).unwrap_or_default();
    for property in emitter.get_properties() {
        let limits = property.limits;
        let Some(value) = held[property.name].as_f64() else {
            continue;
        };
        // As the field holds it, so that a limit itself is inside.
        let below = limits.min.is_some_and(|min| (value as f32) < min as f32);
        let above = limits.max.is_some_and(|max| value as f32 > max as f32);
        if below || above {
            problems.push(AssetProblem {
                level: ProblemLevel::Warning,
                at: format!("/emitters/{at}/{}", property.name),
                message: format!(
                    "{} is outside {} to {}.",
                    value as f32,
                    limits.min.unwrap_or(f64::NEG_INFINITY),
                    limits.max.unwrap_or(f64::INFINITY)
                ),
            });
        }
    }
}

fn check(_: &AssetFile, text: &str) -> Result<CheckedAsset, String> {
    let effect = ParticleEffect::from_json(text)?;
    let mut problems = Vec::new();
    if effect.emitters.is_empty() {
        problems.push(AssetProblem {
            level: ProblemLevel::Warning,
            at: "/emitters".to_owned(),
            message: "Without an emitter it shows nothing.".to_owned(),
        });
    }
    for (at, emitter) in effect.emitters.iter().enumerate() {
        out_of_range(emitter, at, &mut problems);
        let spawns = emitter.rate > 0.0 || !emitter.bursts.is_empty() || emitter.script_burst > 0.0;
        if emitter.enabled && !spawns {
            problems.push(AssetProblem {
                level: ProblemLevel::Warning,
                at: format!("/emitters/{at}/rate"),
                message: "It has no rate and no bursts, so it spawns nothing.".to_owned(),
            });
        }
    }
    Ok(CheckedAsset {
        text: effect.to_json()?,
        problems,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(text: &Value) -> Result<CheckedAsset, String> {
        let file = AssetFile {
            project: Default::default(),
            path: Default::default(),
            relative: String::new(),
        };
        check(&file, &text.to_string())
    }

    #[test]
    fn the_example_works_and_every_meaning_names_a_field() {
        let layout: Value = serde_json::from_str(&describe()).unwrap();
        let example = checked(&layout["example"]).unwrap();
        assert!(example.problems.is_empty(), "{:?}", example.problems);
        for (name, _) in MEANINGS {
            assert!(!layout["emitter"][*name].is_null(), "no field {name}");
        }
        let defaults = serde_json::to_value(ParticleEmitter::default()).unwrap();
        let fields = defaults.as_object().unwrap();
        assert_eq!(
            fields.len(),
            layout["emitter"].as_object().unwrap().len(),
            "every field of the file is described"
        );
    }

    #[test]
    fn a_wrong_field_is_refused_and_an_odd_value_is_told_of() {
        let why = checked(&json!({ "emitters": [{ "speed": 3 }] })).unwrap_err();
        assert!(why.contains("speed"), "{why}");

        let odd = checked(&json!({ "emitters": [{ "rate": 5, "bounce": 7 }] })).unwrap();
        assert!(odd.works());
        assert_eq!(odd.problems.len(), 1, "{:?}", odd.problems);
        assert_eq!(odd.problems[0].at, "/emitters/0/bounce");

        let limit = checked(&json!({ "emitters": [{ "rate": 5, "lifetime": 0.01 }] })).unwrap();
        assert!(limit.problems.is_empty(), "{:?}", limit.problems);
    }
}
