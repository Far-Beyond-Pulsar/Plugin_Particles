//! The particles' host settings, described once (as `helio_settings`
//! describes the renderer's). What an emitter does is its component's.

use helio_settings::{choice, pick, Group, Resolved};
use helio_settings::{following, quality_preset};

/// The particles' limits. A host lists it with its other settings groups.
pub static PARTICLES: Group = Group {
    key: "particles",
    title: "Particles",
    description: "The GPU particle pool every emitter draws from",
    settings: &[
        following(quality_preset!(Text: "262144", "1048576", "1048576", "2097152"), pick(
            "max_particles",
            "Particle Pool",
            "Limits",
            &[
                choice("65536", "64k"),
                choice("262144", "256k"),
                choice("1048576", "1M"),
                choice("2097152", "2M"),
            ],
            "1048576",
            "Most particles alive at once across every emitter. They all spawn from the one pool; \
         while none is free, no new ones appear. Video memory is about 140 bytes a particle",
        )),
        following(quality_preset!(Text: "262144", "1048576", "1048576", "4194304"), pick(
            "catch_up_steps",
            "Timeline Catch-Up",
            "Limits",
            &[
                choice("262144", "Low"),
                choice("1048576", "Medium"),
                choice("4194304", "High"),
            ],
            "1048576",
            "Particle steps one frame may spend rebuilding an effect a timeline jumped in. \
             Fewer steps move each particle from its birth more coarsely",
        )),
        following(quality_preset!(Text: "12288", "24576", "49152", "98304"), pick(
            "falling",
            "Rain and Snow",
            "Weather",
            &[
                choice("0", "Off"),
                choice("12288", "12k"),
                choice("24576", "24k"),
                choice("49152", "48k"),
                choice("98304", "96k"),
            ],
            "49152",
            "Most drops, and most flakes, that fall round the camera while the weather brings \
             rain or snow. Only those in view cost anything to light and draw. With fewer, each \
             stands for more of the rain",
        )),
    ],
};

/// The particles' settings ([`PARTICLES`] describes them): the pass sizes its
/// pool from them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParticleSettings {
    pub max_particles: u32,
    /// Particle steps a frame for effects a timeline jumped in.
    pub catch_up_steps: u32,
    /// Most drops round the eye, and as many flakes.
    pub falling: u32,
}

impl Default for ParticleSettings {
    fn default() -> Self {
        Self {
            max_particles: 1_048_576,
            catch_up_steps: 1_048_576,
            falling: 49_152,
        }
    }
}

impl ParticleSettings {
    /// The settings `settings` (of [`PARTICLES`]) hold.
    pub fn from_settings(settings: &Resolved) -> Self {
        debug_assert!(std::ptr::eq(settings.group(), &PARTICLES));
        Self {
            max_particles: settings
                .text("max_particles")
                .parse()
                .unwrap_or(Self::default().max_particles),
            catch_up_steps: settings
                .text("catch_up_steps")
                .parse()
                .unwrap_or(Self::default().catch_up_steps),
            falling: settings
                .text("falling")
                .parse()
                .unwrap_or(Self::default().falling),
        }
    }

    /// The pool's size on `device`: the setting, no larger than the sprites a
    /// storage binding holds (the largest of a particle's rows) beside those of
    /// what falls.
    pub fn pool_on(&self, device: &wgpu::Device) -> u32 {
        let limits = device.limits();
        let binding = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        let room =
            binding / crate::shade::SPRITE_BYTES - u64::from(crate::fall::room(self.falling));
        u64::from(self.max_particles).clamp(1, room) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use helio_settings::{Kind, Value};

    #[test]
    fn host_defaults_are_the_default_settings() {
        assert_eq!(
            ParticleSettings::from_settings(&PARTICLES.defaults()),
            ParticleSettings::default()
        );
    }

    #[test]
    fn every_choice_is_a_pool() {
        let Kind::Choice(options) = PARTICLES.settings[0].kind else {
            panic!("a choice");
        };
        for option in options {
            let settings = PARTICLES
                .resolve(|key| (key == "max_particles").then(|| Value::Text(option.value.into())));
            let pool = ParticleSettings::from_settings(&settings).max_particles;
            assert_eq!(pool.to_string(), option.value);
        }
    }
}
