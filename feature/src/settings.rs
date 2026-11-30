//! The particles' host settings, described once (as `helio_settings`
//! describes the renderer's). What an emitter does is its component's.

use helio_settings::{choice, pick, Group, Resolved};

/// The particles' limits. A host lists it with its other settings groups.
pub static PARTICLES: Group = Group {
    key: "particles",
    title: "Particles",
    description: "The GPU particle pool every emitter draws from",
    settings: &[pick(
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
        "Most particles alive at once across every emitter. Each emitter takes the range it \
         asks for; past the pool's end the last ones get less, or none. Video memory is about \
         140 bytes a particle",
    )],
};

/// The particles' settings ([`PARTICLES`] describes them). The renderer's
/// pass sizes its pool from them, and the scene's join allocates the
/// emitters' ranges from the same value ([`Self::pool_on`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParticleSettings {
    pub max_particles: u32,
}

impl Default for ParticleSettings {
    fn default() -> Self {
        Self {
            max_particles: crate::CORONA_MAX_PARTICLES,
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
        }
    }

    /// The pool's size on `device`: the setting, no larger than the particle
    /// buffer a storage binding holds, in whole ranges.
    pub fn pool_on(&self, device: &wgpu::Device) -> u32 {
        let limits = device.limits();
        let binding = u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
        let held = binding / std::mem::size_of::<crate::GpuCoronaParticle>() as u64;
        let pool = u64::from(self.max_particles).min(held) as u32;
        (pool / crate::CORONA_RANGE_ALIGNMENT).max(1) * crate::CORONA_RANGE_ALIGNMENT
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
    fn every_choice_is_a_pool_in_whole_ranges() {
        let Kind::Choice(options) = PARTICLES.settings[0].kind else {
            panic!("a choice");
        };
        for option in options {
            let settings = PARTICLES.resolve(|_| Some(Value::Text(option.value.into())));
            let pool = ParticleSettings::from_settings(&settings).max_particles;
            assert_eq!(pool.to_string(), option.value);
            assert_eq!(pool % crate::CORONA_RANGE_ALIGNMENT, 0);
        }
    }
}
