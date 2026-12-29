//! One emitter as it is authored: what an effect file holds several of, and
//! what a component's own fields make one of. [`ParticleEmitter::to_row`] is
//! the only way either reaches the renderer.

use engine_class_derive::engine_class;
use helio_component::asset_paths::TexturePath;
use helio_component::components::reflected_list::ReflectedListItem;
use helio_pass_corona::{
    EMITTER_BURSTS, EMITTER_KEYS, MAX_EMITTER_PARTICLES, ParticleEmitterRow, SHEET_COLUMNS,
    SHEET_ROWS, SPRITES, emitter_flags, emitter_shapes,
};
use pulsar_reflection::Reflectable;
use serde::{Deserialize, Serialize};

/// Where particles are born, around the emitter's position.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Reflectable)]
pub enum ParticleEmitterShape {
    /// At the emitter's position.
    #[default]
    Point,
    /// Anywhere inside a sphere of the radius.
    Sphere,
    /// Anywhere inside a box of the extents.
    Box,
    /// On a disc of the radius, leaving inside a cone around up that opens by
    /// the angle.
    Cone,
    /// Along a circle of the radius, as thick as the thickness.
    Ring,
}

/// Particles spawned together at a moment of the emitter's run.
#[engine_class(no_register, clone, debug, serialize, deserialize)]
#[derive(Copy, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ParticleBurst {
    /// Seconds into the run.
    #[property(min = 0.0, max = 3600.0, step = 0.05)]
    pub time: f32,
    #[property(min = 0.0, max = 100000.0, step = 1.0)]
    pub count: f32,
    /// Random spread of the count (plus or minus).
    #[property(min = 0.0, max = 100000.0, step = 1.0)]
    pub spread: f32,
}

impl Default for ParticleBurst {
    fn default() -> Self {
        Self {
            time: 0.0,
            count: 10.0,
            spread: 0.0,
        }
    }
}

/// The size's factor at a share of a particle's life (0 at birth, 1 at its
/// end). Between keys it is blended.
#[engine_class(no_register, clone, debug, serialize, deserialize)]
#[derive(Copy, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SizeKey {
    #[property(min = 0.0, max = 1.0, step = 0.01)]
    pub life: f32,
    #[property(min = 0.0, max = 1000.0, step = 0.05)]
    pub size: f32,
}

impl Default for SizeKey {
    fn default() -> Self {
        Self {
            life: 1.0,
            size: 1.0,
        }
    }
}

/// The linear colour and opacity at a share of a particle's life. Between
/// keys it is blended.
#[engine_class(no_register, clone, debug, serialize, deserialize)]
#[derive(Copy, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ColorKey {
    #[property(min = 0.0, max = 1.0, step = 0.01)]
    pub life: f32,
    #[property]
    pub color: [f32; 4],
}

impl Default for ColorKey {
    fn default() -> Self {
        Self {
            life: 1.0,
            color: [1.0; 4],
        }
    }
}

/// An emitter: how it spawns, how its particles move and how they look.
/// Lengths are metres, angles degrees, colours linear. A file leaves out what
/// it does not change.
#[engine_class(no_register, clone, debug, serialize, deserialize)]
#[derive(PartialEq)]
#[category("Spawning", category_color = "#D9643A")]
#[category("Shape", category_color = "#D9643A")]
#[category("Motion", category_color = "#D9643A")]
#[category("Collision", category_color = "#D9643A")]
#[category("Appearance", category_color = "#C7853B")]
#[category("Image", category_color = "#C7853B")]
#[serde(default, deny_unknown_fields)]
pub struct ParticleEmitter {
    #[property]
    pub name: String,
    #[property]
    pub enabled: bool,

    /// Most particles alive at once.
    #[property(min = 1.0, max = 262144.0, step = 1.0, category = "Spawning")]
    pub max_particles: u32,
    /// Particles a second.
    #[property(min = 0.0, max = 100000.0, step = 1.0, category = "Spawning")]
    pub rate: f32,
    /// Particles spawned together, at most [`EMITTER_BURSTS`] times a run.
    #[property(category = "Spawning")]
    pub bursts: Vec<ParticleBurst>,
    /// Of the particles a script's burst asks for, how many this emitter
    /// spawns.
    #[property(min = 0.0, max = 1000.0, step = 0.05, category = "Spawning")]
    pub script_burst: f32,
    /// Seconds before it starts.
    #[property(min = 0.0, max = 3600.0, step = 0.05, category = "Spawning")]
    pub delay: f32,
    /// Seconds of one run; 0 never ends.
    #[property(min = 0.0, max = 3600.0, step = 0.1, category = "Spawning")]
    pub duration: f32,
    /// Runs; 0 forever.
    #[property(min = 0.0, max = 1000000.0, step = 1.0, category = "Spawning")]
    pub loops: u32,
    #[property(min = 0.01, max = 600.0, step = 0.1, category = "Spawning")]
    pub lifetime: f32,
    #[property(min = 0.0, max = 600.0, step = 0.1, category = "Spawning")]
    pub lifetime_variation: f32,

    #[property(category = "Shape")]
    pub shape: ParticleEmitterShape,
    #[property(min = 0.0, max = 100000.0, step = 0.05, category = "Shape")]
    pub radius: f32,
    /// Full size of a box.
    #[property(category = "Shape")]
    pub extents: [f32; 3],
    /// Degrees from a cone's middle to its side.
    #[property(min = 0.0, max = 180.0, step = 1.0, category = "Shape")]
    pub angle: f32,
    /// Of a ring.
    #[property(min = 0.0, max = 100000.0, step = 0.05, category = "Shape")]
    pub thickness: f32,

    #[property(category = "Motion")]
    pub velocity: [f32; 3],
    #[property(category = "Motion")]
    pub velocity_variation: [f32; 3],
    /// Speed away from the shape's middle.
    #[property(min = -1000.0, max = 1000.0, step = 0.1, category = "Motion")]
    pub outward: f32,
    #[property(min = 0.0, max = 1000.0, step = 0.1, category = "Motion")]
    pub outward_variation: f32,
    #[property(category = "Motion")]
    pub acceleration: [f32; 3],
    /// Share of the speed lost a second.
    #[property(min = 0.0, max = 100.0, step = 0.1, category = "Motion")]
    pub drag: f32,
    /// How much of the level's wind the air that slows them has: 1 in the
    /// open, 0 indoors. Without drag no wind moves them.
    #[property(min = 0.0, max = 2.0, step = 0.05, category = "Motion")]
    pub wind: f32,
    /// How hard swirling air pushes, in m/s².
    #[property(min = 0.0, max = 1000.0, step = 0.1, category = "Motion")]
    pub turbulence: f32,
    /// Metres of one swirl.
    #[property(min = 0.01, max = 1000.0, step = 0.1, category = "Motion")]
    pub turbulence_size: f32,
    #[property(min = -100.0, max = 100.0, step = 0.05, category = "Motion")]
    pub turbulence_speed: f32,
    /// The shape and the velocities turn with the owner.
    #[property(category = "Motion")]
    pub turn_with_owner: bool,
    /// Live particles move with the owner.
    #[property(category = "Motion")]
    pub follow_owner: bool,

    /// Particles meet the scene's colliders.
    #[property(category = "Collision")]
    pub collide: bool,
    /// A particle's radius against them, as a share of half its size.
    #[property(min = 0.0, max = 1.0, step = 0.05, category = "Collision")]
    pub collision_radius: f32,
    /// Share of the speed into a surface it leaves with.
    #[property(min = 0.0, max = 1.0, step = 0.05, category = "Collision")]
    pub bounce: f32,
    /// How much a surface slows what slides along it: 0 slips, 1 grips.
    #[property(min = 0.0, max = 1.0, step = 0.05, category = "Collision")]
    pub friction: f32,
    /// Share of its lifetime a particle loses on touching something.
    #[property(min = 0.0, max = 1.0, step = 0.05, category = "Collision")]
    pub collision_loss: f32,

    /// Full width of a sprite.
    #[property(min = 0.0, max = 1000.0, step = 0.01, category = "Appearance")]
    pub size: f32,
    /// Random spread of the width, as a share of it.
    #[property(min = 0.0, max = 1.0, step = 0.05, category = "Appearance")]
    pub size_variation: f32,
    /// At most [`EMITTER_KEYS`]; none keeps the size.
    #[property(category = "Appearance")]
    pub size_over_life: Vec<SizeKey>,
    /// At most [`EMITTER_KEYS`]; none is white.
    #[property(category = "Appearance")]
    pub color_over_life: Vec<ColorKey>,
    /// Multiplies the colour; above 1 glows.
    #[property(min = 0.0, max = 1000.0, step = 0.1, category = "Appearance")]
    pub brightness: f32,
    /// 0 covers what is behind it, 1 only adds light.
    #[property(min = 0.0, max = 1.0, step = 0.05, category = "Appearance")]
    pub additive: f32,
    /// How much of its colour is the scene's light on it.
    #[property(min = 0.0, max = 1.0, step = 0.05, category = "Appearance")]
    pub lighting: f32,
    /// Metres in front of a surface over which it fades out.
    #[property(min = 0.0, max = 100.0, step = 0.01, category = "Appearance")]
    pub softness: f32,
    #[property(min = -360.0, max = 360.0, step = 1.0, category = "Appearance")]
    pub rotation: f32,
    #[property(min = 0.0, max = 180.0, step = 1.0, category = "Appearance")]
    pub rotation_variation: f32,
    /// Degrees a second.
    #[property(min = -3600.0, max = 3600.0, step = 1.0, category = "Appearance")]
    pub spin: f32,
    #[property(min = 0.0, max = 3600.0, step = 1.0, category = "Appearance")]
    pub spin_variation: f32,
    /// Seconds of its velocity a sprite is stretched along.
    #[property(min = 0.0, max = 10.0, step = 0.01, category = "Appearance")]
    pub stretch: f32,
    /// Its image; empty is a built-in sprite.
    #[property(category = "Image")]
    pub texture: TexturePath,
    /// The built-in sprite: 0-3 soft blobs, 4-7 rings, 8-11 stars, 12-15
    /// sparkles, 16-19 smoke, 20-23 flames.
    #[property(min = 0.0, max = 23.0, step = 1.0, category = "Image")]
    pub sprite: u32,
    /// The image's sheet of frames, played row by row from the top left.
    #[property(min = 1.0, max = 255.0, step = 1.0, category = "Image")]
    pub flipbook_columns: u32,
    #[property(min = 1.0, max = 255.0, step = 1.0, category = "Image")]
    pub flipbook_rows: u32,
    /// Frames played; 0 plays all of them.
    #[property(min = 0.0, max = 65025.0, step = 1.0, category = "Image")]
    pub flipbook_frames: u32,
    /// Frames a second; 0 plays them once over a particle's life.
    #[property(min = 0.0, max = 240.0, step = 1.0, category = "Image")]
    pub flipbook_rate: f32,
    /// Each particle starts at a frame of its own. With a built-in sprite, it
    /// turns through the four shapes of that kind.
    #[property(category = "Image")]
    pub flipbook_random: bool,
}

impl Default for ParticleEmitter {
    fn default() -> Self {
        Self {
            name: String::new(),
            enabled: true,
            max_particles: 1024,
            rate: 100.0,
            bursts: Vec::new(),
            script_burst: 1.0,
            delay: 0.0,
            duration: 0.0,
            loops: 0,
            lifetime: 2.0,
            lifetime_variation: 0.5,
            shape: ParticleEmitterShape::Point,
            radius: 0.5,
            extents: [1.0; 3],
            angle: 25.0,
            thickness: 0.1,
            velocity: [0.0, 1.0, 0.0],
            velocity_variation: [0.5, 0.2, 0.5],
            outward: 0.0,
            outward_variation: 0.0,
            acceleration: [0.0; 3],
            drag: 0.0,
            wind: 1.0,
            turbulence: 0.0,
            turbulence_size: 2.0,
            turbulence_speed: 0.5,
            turn_with_owner: true,
            follow_owner: false,
            collide: false,
            collision_radius: 0.5,
            bounce: 0.4,
            friction: 0.2,
            collision_loss: 0.0,
            size: 0.2,
            size_variation: 0.0,
            size_over_life: Vec::new(),
            color_over_life: Vec::new(),
            brightness: 1.0,
            additive: 0.0,
            lighting: 0.0,
            softness: 0.1,
            rotation: 0.0,
            rotation_variation: 0.0,
            spin: 0.0,
            spin_variation: 0.0,
            stretch: 0.0,
            texture: TexturePath::default(),
            sprite: 0,
            flipbook_columns: 1,
            flipbook_rows: 1,
            flipbook_frames: 0,
            flipbook_rate: 0.0,
            flipbook_random: false,
        }
    }
}

/// Read and written as JSON, in the inspector's lists and in history.
macro_rules! json_value {
    ($ty:ty, $registered:ident, $write:ident, $read:ident) => {
        fn $write(value: &$ty) -> pulsar_reflection::ReflectResult<serde_json::Value> {
            serde_json::to_value(value).map_err(|error| {
                pulsar_reflection::ReflectError::SerializationFailed(error.to_string())
            })
        }

        fn $read(value: serde_json::Value) -> pulsar_reflection::ReflectResult<$ty> {
            serde_json::from_value(value).map_err(|error| {
                pulsar_reflection::ReflectError::DeserializationFailed(error.to_string())
            })
        }

        #[pulsar_reflection::pulsar_type(serialize_json_with = $write, deserialize_json_with = $read)]
        #[allow(dead_code)]
        type $registered = $ty;
    };
}

json_value!(ParticleBurst, RegisteredBurst, write_burst, read_burst);
json_value!(SizeKey, RegisteredSizeKey, write_size_key, read_size_key);
json_value!(
    ColorKey,
    RegisteredColorKey,
    write_color_key,
    read_color_key
);

impl ReflectedListItem for ParticleBurst {
    const CLASS_NAME: &'static str = "ParticleBurst";
    const NOUN: &'static str = "burst";
    const MAX_ITEMS: usize = EMITTER_BURSTS;

    fn title(&self, _index: usize) -> String {
        format!("{} at {} s", self.count, self.time)
    }
}

impl ReflectedListItem for SizeKey {
    const CLASS_NAME: &'static str = "SizeKey";
    const NOUN: &'static str = "size key";
    const MAX_ITEMS: usize = EMITTER_KEYS;

    fn title(&self, _index: usize) -> String {
        format!("{} at {:.0}% of life", self.size, self.life * 100.0)
    }
}

impl ReflectedListItem for ColorKey {
    const CLASS_NAME: &'static str = "ColorKey";
    const NOUN: &'static str = "color key";
    const MAX_ITEMS: usize = EMITTER_KEYS;

    fn title(&self, _index: usize) -> String {
        format!("At {:.0}% of life", self.life * 100.0)
    }
}

/// `value`, or 0 for one that is not a number.
fn finite(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

/// `value`, at least 0.
fn positive(value: f32) -> f32 {
    finite(value).max(0.0)
}

fn unit(value: f32) -> f32 {
    finite(value).clamp(0.0, 1.0)
}

/// The keys in the order of life, however a file lists them.
fn in_order<K: Copy>(keys: &[K], life: impl Fn(&K) -> f32) -> Vec<K> {
    let mut keys = keys.to_vec();
    keys.sort_by(|a, b| unit(life(a)).total_cmp(&unit(life(b))));
    keys
}

impl ParticleEmitter {
    /// The renderer's row of it. An emitter turned off spawns nothing.
    pub fn to_row(&self) -> ParticleEmitterRow {
        let mut row: ParticleEmitterRow = bytemuck::Zeroable::zeroed();
        if !self.enabled {
            return row;
        }
        let with_w = |v: [f32; 3], w: f32| [finite(v[0]), finite(v[1]), finite(v[2]), w];

        row.max_particles = self.max_particles.min(MAX_EMITTER_PARTICLES);
        row.rate = positive(self.rate);
        row.burst_scale = positive(self.script_burst);
        row.delay = positive(self.delay);
        row.duration = positive(self.duration);
        row.loops = self.loops;
        row.lifetime = positive(self.lifetime);
        row.lifetime_variation = positive(self.lifetime_variation);
        row.set_bursts(
            self.bursts
                .iter()
                .map(|b| (positive(b.time), positive(b.count), positive(b.spread))),
        );

        let radius = positive(self.radius);
        (row.shape, row.shape_size) = match self.shape {
            ParticleEmitterShape::Point => (emitter_shapes::POINT, [0.0; 4]),
            ParticleEmitterShape::Sphere => (emitter_shapes::SPHERE, [radius, 0.0, 0.0, 0.0]),
            ParticleEmitterShape::Box => (
                emitter_shapes::BOX,
                with_w(self.extents.map(|e| positive(e) * 0.5), 0.0),
            ),
            ParticleEmitterShape::Cone => (
                emitter_shapes::CONE,
                [
                    radius,
                    0.0,
                    0.0,
                    finite(self.angle).clamp(0.0, 180.0).to_radians(),
                ],
            ),
            ParticleEmitterShape::Ring => (
                emitter_shapes::RING,
                [radius, positive(self.thickness), 0.0, 0.0],
            ),
        };

        row.velocity = with_w(self.velocity, finite(self.outward));
        row.velocity_variation = with_w(
            self.velocity_variation.map(f32::abs),
            finite(self.outward_variation).abs(),
        );
        row.acceleration = with_w(self.acceleration, positive(self.drag));
        row.wind = positive(self.wind);
        row.turbulence = positive(self.turbulence);
        row.turbulence_size = positive(self.turbulence_size);
        row.turbulence_speed = finite(self.turbulence_speed);

        row.collision_radius = positive(self.collision_radius);
        row.bounce = unit(self.bounce);
        row.friction = unit(self.friction);
        row.collision_loss = unit(self.collision_loss);

        row.size = positive(self.size);
        row.size_variation = positive(self.size_variation);
        row.set_size_curve(
            in_order(&self.size_over_life, |key| key.life)
                .iter()
                .map(|key| (unit(key.life), positive(key.size))),
        );
        row.set_colors(
            in_order(&self.color_over_life, |key| key.life)
                .iter()
                .map(|key| (unit(key.life), key.color.map(finite))),
        );
        row.brightness = positive(self.brightness);
        row.additive = unit(self.additive);
        row.lighting = unit(self.lighting);
        row.softness = positive(self.softness);
        row.rotation = finite(self.rotation).to_radians();
        row.rotation_variation = finite(self.rotation_variation).to_radians();
        row.spin = finite(self.spin).to_radians();
        row.spin_variation = finite(self.spin_variation).to_radians();
        row.stretch = positive(self.stretch);

        if self.texture.is_empty() {
            row.flipbook_columns = SHEET_COLUMNS;
            row.flipbook_rows = SHEET_ROWS;
            row.first_frame = self.sprite.min(SPRITES - 1);
            row.frame_count = 1;
            if self.flipbook_random {
                // All shapes of its kind.
                row.first_frame -= row.first_frame % SHEET_COLUMNS;
                row.frame_count = SHEET_COLUMNS;
            }
        } else {
            // The draw packs a side in 8 bits.
            row.flipbook_columns = self.flipbook_columns.clamp(1, 255);
            row.flipbook_rows = self.flipbook_rows.clamp(1, 255);
            let all = row.flipbook_columns * row.flipbook_rows;
            row.frame_count = match self.flipbook_frames {
                0 => all,
                some => some.min(all),
            };
            row.flipbook_rate = positive(self.flipbook_rate);
        }

        for (set, bit) in [
            (self.turn_with_owner, emitter_flags::ORIENTED),
            (self.follow_owner, emitter_flags::FOLLOWS),
            (self.collide, emitter_flags::COLLIDES),
            (self.flipbook_random, emitter_flags::FLIPBOOK_RANDOM),
        ] {
            if set {
                row.flags |= bit;
            }
        }
        row
    }

    /// What is wrong with it as a file holds it, if anything.
    pub(crate) fn check(&self) -> Result<(), String> {
        for (what, held, most) in [
            ("bursts", self.bursts.len(), EMITTER_BURSTS),
            (
                "size_over_life keys",
                self.size_over_life.len(),
                EMITTER_KEYS,
            ),
            (
                "color_over_life keys",
                self.color_over_life.len(),
                EMITTER_KEYS,
            ),
        ] {
            if held > most {
                return Err(format!("{held} {what}, at most {most} are played"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_built_in_sprite_is_its_cell_or_its_kind_and_an_image_its_whole_sheet() {
        let row = ParticleEmitter {
            sprite: 9,
            flipbook_columns: 8,
            ..Default::default()
        }
        .to_row();
        assert_eq!([row.flipbook_columns, row.flipbook_rows], [4, 6]);
        assert_eq!([row.first_frame, row.frame_count], [9, 1]);

        let row = ParticleEmitter {
            sprite: 18,
            flipbook_random: true,
            ..Default::default()
        }
        .to_row();
        assert_eq!([row.first_frame, row.frame_count], [16, 4]);
        assert_ne!(row.flags & emitter_flags::FLIPBOOK_RANDOM, 0);

        let row = ParticleEmitter {
            texture: "fire.png".into(),
            sprite: 9,
            flipbook_columns: 8,
            flipbook_rows: 4,
            ..Default::default()
        }
        .to_row();
        assert_eq!([row.flipbook_columns, row.flipbook_rows], [8, 4]);
        assert_eq!([row.first_frame, row.frame_count], [0, 32]);
    }

    #[test]
    fn what_is_out_of_range_never_reaches_the_row() {
        let row = ParticleEmitter {
            max_particles: u32::MAX,
            rate: f32::NAN,
            lifetime: -1.0,
            bounce: 7.0,
            velocity: [f32::INFINITY, 1.0, 0.0],
            ..Default::default()
        }
        .to_row();
        assert_eq!(row.max_particles, MAX_EMITTER_PARTICLES);
        assert_eq!([row.rate, row.lifetime, row.bounce], [0.0, 0.0, 1.0]);
        assert_eq!(row.velocity, [0.0, 1.0, 0.0, 0.0]);
    }

    #[test]
    fn keys_play_in_the_order_of_life() {
        let key = |life, size| SizeKey { life, size };
        let row = |keys: &[SizeKey]| {
            ParticleEmitter {
                size_over_life: keys.to_vec(),
                ..Default::default()
            }
            .to_row()
        };
        let sorted = row(&[key(0.0, 1.0), key(0.5, 3.0), key(1.0, 0.0)]);
        let listed = row(&[key(1.0, 0.0), key(0.0, 1.0), key(0.5, 3.0)]);
        assert_eq!(bytemuck::bytes_of(&sorted), bytemuck::bytes_of(&listed));
    }

    #[test]
    fn an_emitter_turned_off_spawns_nothing() {
        let row = ParticleEmitter {
            enabled: false,
            ..Default::default()
        }
        .to_row();
        assert_eq!(bytemuck::bytes_of(&row).iter().copied().max(), Some(0));
    }
}
