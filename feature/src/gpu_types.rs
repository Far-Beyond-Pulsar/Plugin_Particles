//! The rows the pass reads: an effect's emitters ([`ParticleEmitterRow`]) and
//! the placed components that play them ([`ParticleInstanceRow`]). Their WGSL
//! is `shaders/particle_types.wgsl`.

use bytemuck::{Pod, Zeroable};

/// Emitters one effect may hold.
pub const PARTICLE_EFFECT_EMITTERS: usize = 8;
/// Components drawn at once: the join packs the placed ones into this many
/// rows, and those past it are not played.
pub const MAX_PARTICLE_INSTANCES: u32 = 1024;
/// Most particles one emitter may have alive.
pub const MAX_EMITTER_PARTICLES: u32 = 262_144;
/// Colliders placed for the particles: the scene's first ones meant for them.
/// Each component's particles then test only those in its reach.
pub const MAX_PARTICLE_COLLIDERS: u32 = 1024;
/// Timed bursts one emitter may hold.
pub const EMITTER_BURSTS: usize = 4;
/// Keys a curve may hold.
pub const EMITTER_KEYS: usize = 8;

/// [`ParticleInstanceRow::textures`]: no image of its own, a built-in sprite.
pub const NO_TEXTURE: u32 = u32::MAX;
/// [`ParticleInstanceRow::textures`]: an image that is not there yet, drawn
/// as nothing.
pub const PENDING_TEXTURE: u32 = u32::MAX - 1;

/// Bits of [`ParticleInstanceRow::flags`].
pub mod instance_flags {
    /// The component is enabled: the join's gate.
    pub const LIVE: u32 = 1;
    /// Its emitters spawn by themselves; off, only scripts' bursts do.
    pub const SPAWNING: u32 = 2;
    /// A timeline says where its clock is ([`super::ParticleInstanceRow::play`]):
    /// what it shows follows from that time.
    pub const TIMED: u32 = 4;
}

/// Bits of [`ParticleEmitterRow::flags`].
pub mod emitter_flags {
    /// The shape and the velocities turn with the owner.
    pub const ORIENTED: u32 = 1;
    /// Live particles move with the owner.
    pub const FOLLOWS: u32 = 2;
    /// Particles meet the scene's colliders.
    pub const COLLIDES: u32 = 4;
    /// Each particle starts its flipbook at a frame of its own.
    pub const FLIPBOOK_RANDOM: u32 = 8;
}

/// [`ParticleEmitterRow::shape`].
pub mod emitter_shapes {
    pub const POINT: u32 = 0;
    pub const SPHERE: u32 = 1;
    pub const BOX: u32 = 2;
    pub const CONE: u32 = 3;
    pub const RING: u32 = 4;
}

/// One emitter of an effect (WGSL `ParticleEmitter`, which documents each
/// field). Effects are interned: components playing the same one share it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct ParticleEmitterRow {
    pub max_particles: u32,
    pub shape: u32,
    pub flags: u32,
    pub burst_count: u32,

    pub rate: f32,
    pub lifetime: f32,
    pub lifetime_variation: f32,
    pub burst_scale: f32,

    pub shape_size: [f32; 4],
    pub velocity: [f32; 4],
    pub velocity_variation: [f32; 4],
    pub acceleration: [f32; 4],

    pub size: f32,
    pub size_variation: f32,
    pub stretch: f32,
    pub softness: f32,

    pub rotation: f32,
    pub rotation_variation: f32,
    pub spin: f32,
    pub spin_variation: f32,

    pub additive: f32,
    pub brightness: f32,
    pub lighting: f32,
    pub delay: f32,

    pub turbulence: f32,
    pub turbulence_size: f32,
    pub turbulence_speed: f32,
    pub duration: f32,

    pub collision_radius: f32,
    pub bounce: f32,
    pub friction: f32,
    pub collision_loss: f32,

    pub flipbook_columns: u32,
    pub flipbook_rows: u32,
    pub flipbook_rate: f32,
    pub first_frame: u32,

    pub loops: u32,
    pub size_keys: u32,
    pub color_keys: u32,
    pub frame_count: u32,

    pub wind: f32,
    pub _pad: [f32; 3],

    pub bursts: [[f32; 4]; EMITTER_BURSTS],
    pub size_curve: [[f32; 4]; EMITTER_KEYS / 2],
    pub color_times: [[f32; 4]; EMITTER_KEYS / 4],
    pub colors: [[f32; 4]; EMITTER_KEYS],
}

// SAFETY: a `#[repr(C)]` bytemuck `Pod` row: no padding bytes, any bit
// pattern valid. Lets a SceneDB component hold it.
unsafe impl pulsar_scenedb::Pod for ParticleEmitterRow {}

impl ParticleEmitterRow {
    /// Sets the size over life: up to [`EMITTER_KEYS`] `(share of life,
    /// factor)` keys in order (none: 1 throughout).
    pub fn set_size_curve(&mut self, keys: impl IntoIterator<Item = (f32, f32)>) {
        self.size_curve = Zeroable::zeroed();
        self.size_keys = 0;
        for (i, (time, value)) in keys.into_iter().take(EMITTER_KEYS).enumerate() {
            self.size_curve[i / 2][i % 2 * 2] = time;
            self.size_curve[i / 2][i % 2 * 2 + 1] = value;
            self.size_keys = i as u32 + 1;
        }
        if self.size_keys == 0 {
            self.size_curve[0][1] = 1.0;
            self.size_keys = 1;
        }
    }

    /// Sets the colour and opacity over life: up to [`EMITTER_KEYS`] `(share
    /// of life, linear RGBA)` keys in order (none: white throughout).
    pub fn set_colors(&mut self, keys: impl IntoIterator<Item = (f32, [f32; 4])>) {
        self.color_times = Zeroable::zeroed();
        self.colors = Zeroable::zeroed();
        self.color_keys = 0;
        for (i, (time, color)) in keys.into_iter().take(EMITTER_KEYS).enumerate() {
            self.color_times[i / 4][i % 4] = time;
            self.colors[i] = color;
            self.color_keys = i as u32 + 1;
        }
        if self.color_keys == 0 {
            self.colors[0] = [1.0; 4];
            self.color_keys = 1;
        }
    }

    /// Sets the timed bursts: up to [`EMITTER_BURSTS`] `(seconds, particles,
    /// spread)`.
    pub fn set_bursts(&mut self, bursts: impl IntoIterator<Item = (f32, f32, f32)>) {
        self.bursts = Zeroable::zeroed();
        self.burst_count = 0;
        for (i, (time, count, spread)) in bursts.into_iter().take(EMITTER_BURSTS).enumerate() {
            self.bursts[i] = [time, count, spread, 0.0];
            self.burst_count = i as u32 + 1;
        }
    }
}

/// One placed component (WGSL `ParticleInstance`, which documents each
/// field): its source row ([`SOURCE_WORDS`] words) and what the join adds.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct ParticleInstanceRow {
    pub flags: u32,
    pub burst_total: u32,
    pub restarts: u32,
    pub size_scale: f32,
    pub tint: [f32; 4],
    pub textures: [u32; PARTICLE_EFFECT_EMITTERS],
    pub up: [f32; 4],
    /// Of a timed one ([`instance_flags::TIMED`]): seconds since it started,
    /// and the time from which it spawns nothing ([`NO_STOP`]: never).
    pub play: [f32; 4],
    pub axes: [[f32; 4]; 3],
    pub row: u32,
    pub generation: u32,
    pub hidden: u32,
    /// The coordinate space of its owner: a portal's view shows one of them.
    pub space: u32,
}

// SAFETY: as [`ParticleEmitterRow`].
unsafe impl pulsar_scenedb::Pod for ParticleInstanceRow {}

/// Words of a source row: [`ParticleInstanceRow`] up to its axes.
pub const SOURCE_WORDS: u32 = 24;

/// [`ParticleInstanceRow::play`]'s stop of one that is never stopped.
pub const NO_STOP: f32 = 1.0e30;

/// The placed components' rows, packed into [`MAX_PARTICLE_INSTANCES`].
#[cfg(feature = "gpu")]
pub const CORONA_EMITTERS: helio_core::BufferContract<ParticleInstanceRow> =
    helio_core::BufferContract::new("corona_emitters");
/// The colliders the particles meet, placed in the frame.
#[cfg(feature = "gpu")]
pub const PARTICLE_COLLIDERS: helio_core::BufferContract<
    helio_frame_api::collision::PlacedCollider,
> = helio_core::BufferContract::new("particle_colliders");
/// The effects' emitters: SceneDB's interned pool, and each component's range
/// of it by its row.
#[cfg(feature = "gpu")]
pub const PARTICLE_EMITTERS_BUFFER: helio_core::PoolContract<ParticleEmitterRow> =
    helio_core::PoolContract::new("particle_effect_emitters");
#[cfg(feature = "gpu")]
pub const PARTICLE_EMITTERS_HANDLES: helio_core::BufferContract<[u32; 2]> =
    helio_core::BufferContract::new("particle_effect_emitters::handles");

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows' sizes in WGSL (`particle_types.wgsl`), as naga lays them out.
    #[test]
    fn the_rows_are_the_shaders_rows() {
        let source = format!(
            "fn helio_pcg(v: u32) -> u32 {{ return v; }}\n{}",
            include_str!("../shaders/particle_types.wgsl")
        );
        let module = naga::front::wgsl::parse_str(&source).expect("the shared rows parse");
        let mut layouter = naga::proc::Layouter::default();
        layouter.update(module.to_ctx()).unwrap();
        let size = |name: &str| {
            let (handle, _) = module
                .types
                .iter()
                .find(|(_, ty)| ty.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("{name} is declared"));
            layouter[handle].size as usize
        };
        assert_eq!(
            size("ParticleEmitter"),
            std::mem::size_of::<ParticleEmitterRow>()
        );
        assert_eq!(
            size("ParticleInstance"),
            std::mem::size_of::<ParticleInstanceRow>()
        );
        assert_eq!(size("Particle") as u64, crate::sim::PARTICLE_BYTES);
        assert_eq!(size("Link") as u64, crate::sim::LINK_BYTES);
        assert_eq!(size("EmitterState") as u64, crate::sim::STATE_BYTES);
        assert_eq!(size("ParticleSprite") as u64, crate::shade::SPRITE_BYTES);
        assert_eq!(
            SOURCE_WORDS as usize * 4,
            std::mem::offset_of!(ParticleInstanceRow, axes)
        );
    }

    #[test]
    fn curves_keep_their_keys_and_are_never_empty() {
        let mut row = ParticleEmitterRow::zeroed();
        row.set_size_curve([(0.0, 1.0), (0.5, 3.0), (1.0, 0.0)]);
        assert_eq!(row.size_keys, 3);
        assert_eq!(row.size_curve[0], [0.0, 1.0, 0.5, 3.0]);
        assert_eq!(row.size_curve[1], [1.0, 0.0, 0.0, 0.0]);
        row.set_size_curve([]);
        assert_eq!((row.size_keys, row.size_curve[0][1]), (1, 1.0));
        row.set_colors((0..9).map(|i| (i as f32, [i as f32; 4])));
        assert_eq!(row.color_keys as usize, EMITTER_KEYS);
        assert_eq!(row.color_times[1], [4.0, 5.0, 6.0, 7.0]);
        row.set_colors([]);
        assert_eq!((row.color_keys, row.colors[0]), (1, [1.0; 4]));
        row.set_bursts([(0.5, 20.0, 5.0)]);
        assert_eq!((row.burst_count, row.bursts[0]), (1, [0.5, 20.0, 5.0, 0.0]));
    }
}
