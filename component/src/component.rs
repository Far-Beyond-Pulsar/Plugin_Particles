//! A particle emitter: GPU particles (the Corona pass) spawned at the owner
//! (Pulsar-Native #1059).
//!
//! It plays an effect file ([`crate::effect`]): up to
//! `PARTICLE_EFFECT_EMITTERS` emitters together, with bursts, curves and
//! images of their own. With no file it plays one emitter made of its own
//! fields ([`ParticleEmitterComponent::emitter`]), so both reach the renderer
//! the same way.
//!
//! The particles themselves, the shared pool they live in and what each
//! component has fired so far are the pass's, never authored: SceneDB derives
//! a component's rows from the authored value (see the crate's root), and the
//! plugin's join places them at the owner.

use engine_class_derive::{engine_class, world_component};
use helio_component::asset_paths::TexturePath;
#[cfg(feature = "gpu")]
use helio_component::texture_assets::bind_texture;
use helio_component::texture_assets::{BoundTexture, collect_texture};
#[cfg(feature = "gpu")]
use pulsar_scenedb::AssetView;
use pulsar_scenedb::handle_ledger::HandleId;

use crate::effect::ParticleEffectPath;
#[cfg(feature = "gpu")]
use crate::effect::{BoundEffect, effect_asset_id};
use crate::emitter::{ColorKey, ParticleEmitter, ParticleEmitterShape, SizeKey};

/// The class name scripts and level files use.
pub const PARTICLE_EMITTER_CLASS_NAME: &str = "ParticleEmitterComponent";

/// What a timeline says of an emitter it drives. While it is there the
/// emitter has no clock of its own: what it shows follows from `time`, so it
/// can stand still, run slow or jump either way. Nothing authored changes;
/// without it the component plays as it always did.
#[derive(Clone, Debug, PartialEq)]
pub struct TimelinePlay {
    /// The effect to play; empty: the component's own.
    pub effect: ParticleEffectPath,
    /// Seconds since the effect started; below 0 nothing has.
    pub time: f32,
    /// The time from which it spawns nothing; none: it goes on.
    pub stop: Option<f32>,
    /// 0 to 1: multiplies the opacity of its particles.
    pub weight: f32,
    /// Whose it is (a driver's clip, `(player, clip)`): none for a script.
    pub owner: Option<(u64, u64)>,
    /// Over: the emitter is on its own clock again, and `effect` stays for
    /// the particles it made.
    pub tail: bool,
}

impl Default for TimelinePlay {
    fn default() -> Self {
        Self {
            effect: ParticleEffectPath::default(),
            time: 0.0,
            stop: None,
            weight: 1.0,
            owner: None,
            tail: false,
        }
    }
}

#[engine_class(category = "Rendering", clone, debug, serialize, deserialize)]
#[category("Effect", category_color = "#D9643A")]
#[category("Particles", category_color = "#D9643A")]
#[category("Shape", category_color = "#D9643A")]
#[category("Motion", category_color = "#D9643A")]
#[category("Collision", category_color = "#D9643A")]
#[category("Appearance", category_color = "#C7853B")]
#[category("Image", category_color = "#C7853B")]
#[serde(default)]
pub struct ParticleEmitterComponent {
    #[property(category = "Effect")]
    pub enabled: bool,
    /// Whether it spawns by itself. Off, it spawns only bursts; the particles
    /// it has live out their lives.
    #[property(category = "Effect")]
    pub emitting: bool,
    /// The effect file it plays, instead of the one emitter the fields below
    /// make.
    #[property(category = "Effect")]
    pub effect: ParticleEffectPath,
    /// Multiplies the size of every particle.
    #[property(min = 0.0, max = 1000.0, step = 0.05, category = "Effect")]
    pub effect_scale: f32,
    /// Multiplies the colour and opacity of every particle.
    #[property(category = "Effect")]
    pub effect_tint: [f32; 4],

    /// Most particles alive at once.
    #[property(min = 1.0, max = 262144.0, step = 1.0, category = "Particles")]
    pub max_particles: u32,
    /// Particles spawned per second.
    #[property(min = 0.0, max = 100000.0, step = 1.0, category = "Particles")]
    pub emit_rate: f32,
    /// Seconds a particle lives.
    #[property(min = 0.01, max = 600.0, step = 0.1, category = "Particles")]
    pub lifetime: f32,
    /// Random spread of the lifetime (plus or minus, seconds).
    #[property(min = 0.0, max = 600.0, step = 0.1, category = "Particles")]
    pub lifetime_variation: f32,

    #[property(category = "Shape")]
    pub shape: ParticleEmitterShape,
    /// Radius of a sphere, a cone's base or a ring.
    #[property(min = 0.0, max = 100000.0, step = 0.1, category = "Shape")]
    pub spawn_radius: f32,
    /// Full size of a box.
    #[property(category = "Shape")]
    pub spawn_extents: [f32; 3],
    /// Degrees from a cone's middle to its side.
    #[property(min = 0.0, max = 180.0, step = 1.0, category = "Shape")]
    pub cone_angle: f32,
    /// How thick a ring is.
    #[property(min = 0.0, max = 100000.0, step = 0.1, category = "Shape")]
    pub ring_thickness: f32,
    /// Turn the shape and the velocity with the owner.
    #[property(category = "Shape")]
    pub turn_with_owner: bool,

    /// Velocity at spawn (m/s): in world space (on a planet, +Y is up where
    /// the owner is), or the owner's with `turn_with_owner`.
    #[property(category = "Motion")]
    pub velocity: [f32; 3],
    /// Random spread of each velocity component (plus or minus).
    #[property(category = "Motion")]
    pub velocity_variation: [f32; 3],
    /// Speed away from the shape's middle at spawn (m/s; along a cone's side).
    #[property(min = -1000.0, max = 1000.0, step = 0.1, category = "Motion")]
    pub outward_speed: f32,
    /// Vertical acceleration (m/s²; negative falls, on a planet toward it).
    #[property(min = -1000.0, max = 1000.0, step = 0.1, category = "Motion")]
    pub gravity: f32,
    /// How fast the air slows them (share of the speed per second).
    #[property(min = 0.0, max = 100.0, step = 0.1, category = "Motion")]
    pub drag: f32,
    /// How much of the level's wind the air that slows them has: 1 in the
    /// open, 0 indoors. Without drag no wind moves them.
    #[property(min = 0.0, max = 2.0, step = 0.05, category = "Motion")]
    pub wind: f32,
    /// How hard swirling air pushes them (m/s²).
    #[property(min = 0.0, max = 1000.0, step = 0.1, category = "Motion")]
    pub turbulence: f32,
    /// Metres of one swirl.
    #[property(min = 0.01, max = 1000.0, step = 0.1, category = "Motion")]
    pub turbulence_size: f32,
    /// Live particles move with the owner.
    #[property(category = "Motion")]
    pub follow_owner: bool,

    /// Particles meet the scene's colliders.
    #[property(category = "Collision")]
    pub collide: bool,
    /// Share of the speed into a surface they leave it with.
    #[property(min = 0.0, max = 1.0, step = 0.05, category = "Collision")]
    pub bounce: f32,
    /// How much a surface slows what slides along it: 0 slips, 1 grips.
    #[property(min = 0.0, max = 1.0, step = 0.05, category = "Collision")]
    pub friction: f32,

    /// Sprite size (world units) at spawn and at the end of its life.
    #[property(min = 0.0, max = 1000.0, step = 0.01, category = "Appearance")]
    pub start_size: f32,
    #[property(min = 0.0, max = 1000.0, step = 0.01, category = "Appearance")]
    pub end_size: f32,
    /// Random spread of the size, as a share of it.
    #[property(min = 0.0, max = 1.0, step = 0.05, category = "Appearance")]
    pub size_variation: f32,
    /// Colour and opacity at spawn and at the end of its life.
    #[property(category = "Appearance")]
    pub start_color: [f32; 4],
    #[property(category = "Appearance")]
    pub end_color: [f32; 4],
    /// Multiplies the colour; above 1 glows.
    #[property(min = 0.0, max = 100000.0, step = 0.1, category = "Appearance")]
    pub brightness: f32,
    /// 0 covers what is behind it (smoke), 1 only adds light (fire).
    #[property(min = 0.0, max = 1.0, step = 0.05, category = "Appearance")]
    pub additive: f32,
    /// How much of its colour is the scene's light on it: 0 keeps its own.
    #[property(min = 0.0, max = 1.0, step = 0.05, category = "Appearance")]
    pub lighting: f32,
    /// Metres in front of a surface over which it fades out (0: a hard edge).
    #[property(min = 0.0, max = 100.0, step = 0.05, category = "Appearance")]
    pub softness: f32,
    /// Seconds of its velocity a sprite is stretched along.
    #[property(min = 0.0, max = 10.0, step = 0.01, category = "Appearance")]
    pub stretch: f32,
    /// Random spread of the angle at spawn (degrees, plus or minus).
    #[property(min = 0.0, max = 180.0, step = 1.0, category = "Appearance")]
    pub rotation_variation: f32,
    /// Random spread of the turning (degrees per second, plus or minus).
    #[property(min = 0.0, max = 3600.0, step = 1.0, category = "Appearance")]
    pub spin_variation: f32,

    /// The built-in sprite (0-3 soft blobs, 4-7 rings, 8-11 stars, 12-15
    /// sparkles, 16-19 smoke, 20-23 flames), with no image.
    #[property(min = 0.0, max = 23.0, step = 1.0, category = "Image")]
    pub sprite: u32,
    /// Image to draw (project-relative path). Empty: the built-in sprite.
    #[property(category = "Image")]
    pub texture: TexturePath,
    /// Frames across the image, for a sheet played over a particle's life.
    #[property(min = 1, max = 255, category = "Image")]
    pub flipbook_columns: u32,
    /// Frames down the image.
    #[property(min = 1, max = 255, category = "Image")]
    pub flipbook_rows: u32,
    /// Frames per second (0: the whole sheet once over a particle's life).
    #[property(min = 0.0, max = 240.0, step = 1.0, category = "Image")]
    pub flipbook_rate: f32,

    /// Every particle bursts have asked for since the component was made
    /// (wrapping). The pass spawns the ones it has not yet, so several bursts
    /// in one frame add up. Runtime state, not authored.
    #[serde(skip)]
    pub burst_total: u32,
    /// Times scripts restarted it (wrapping): the pass starts over when it
    /// changes. Runtime state, not authored.
    #[serde(skip)]
    pub restarts: u32,
    /// Away from the ground where its owner is ([`crate::stand`]). Runtime
    /// state, not authored.
    #[serde(skip)]
    pub up: [f32; 3],
    /// Where a timeline has it, while one drives it. Runtime state, not
    /// authored.
    #[serde(skip)]
    pub timeline: Option<TimelinePlay>,
    /// The image `texture` names, as the world loaded it. Never authored.
    #[serde(skip)]
    pub image: BoundTexture,
    /// The effect `effect` names, as the world loaded it. Never authored.
    #[cfg(feature = "gpu")]
    #[serde(skip)]
    pub loaded: BoundEffect,
}

impl Default for ParticleEmitterComponent {
    fn default() -> Self {
        Self {
            enabled: true,
            emitting: true,
            effect: ParticleEffectPath::default(),
            effect_scale: 1.0,
            effect_tint: [1.0; 4],
            max_particles: 1024,
            emit_rate: 100.0,
            lifetime: 2.0,
            lifetime_variation: 0.5,
            shape: ParticleEmitterShape::Point,
            spawn_radius: 0.5,
            spawn_extents: [1.0; 3],
            cone_angle: 25.0,
            ring_thickness: 0.1,
            turn_with_owner: false,
            velocity: [0.0, 1.0, 0.0],
            velocity_variation: [0.5, 0.2, 0.5],
            outward_speed: 0.0,
            gravity: 0.0,
            drag: 0.0,
            wind: 1.0,
            turbulence: 0.0,
            turbulence_size: 2.0,
            follow_owner: false,
            collide: false,
            bounce: 0.4,
            friction: 0.2,
            start_size: 0.2,
            end_size: 0.05,
            size_variation: 0.0,
            start_color: [1.0, 1.0, 1.0, 1.0],
            end_color: [1.0, 1.0, 1.0, 0.0],
            brightness: 1.0,
            additive: 0.0,
            lighting: 0.0,
            softness: 0.1,
            stretch: 0.0,
            rotation_variation: 0.0,
            spin_variation: 0.0,
            sprite: 0,
            texture: TexturePath::default(),
            flipbook_columns: 1,
            flipbook_rows: 1,
            flipbook_rate: 0.0,
            burst_total: 0,
            restarts: 0,
            up: [0.0, 1.0, 0.0],
            timeline: None,
            image: BoundTexture::default(),
            #[cfg(feature = "gpu")]
            loaded: BoundEffect::default(),
        }
    }
}

impl ParticleEmitterComponent {
    /// The effect file it plays now: a timeline's, or its own.
    pub fn played_effect(&self) -> &ParticleEffectPath {
        match &self.timeline {
            Some(play) if !play.effect.is_empty() => &play.effect,
            _ => &self.effect,
        }
    }

    /// The one emitter its own fields make, played with no effect file.
    pub fn emitter(&self) -> ParticleEmitter {
        let size = self.start_size.max(self.end_size);
        let share = |of: f32| if size > 0.0 { of / size } else { 0.0 };
        ParticleEmitter {
            max_particles: self.max_particles,
            rate: self.emit_rate,
            lifetime: self.lifetime,
            lifetime_variation: self.lifetime_variation,
            shape: self.shape,
            radius: self.spawn_radius,
            extents: self.spawn_extents,
            angle: self.cone_angle,
            thickness: self.ring_thickness,
            turn_with_owner: self.turn_with_owner,
            velocity: self.velocity,
            velocity_variation: self.velocity_variation,
            outward: self.outward_speed,
            acceleration: [0.0, self.gravity, 0.0],
            drag: self.drag,
            wind: self.wind,
            turbulence: self.turbulence,
            turbulence_size: self.turbulence_size,
            follow_owner: self.follow_owner,
            collide: self.collide,
            bounce: self.bounce,
            friction: self.friction,
            size,
            size_variation: self.size_variation,
            size_over_life: vec![
                SizeKey {
                    life: 0.0,
                    size: share(self.start_size),
                },
                SizeKey {
                    life: 1.0,
                    size: share(self.end_size),
                },
            ],
            color_over_life: vec![
                ColorKey {
                    life: 0.0,
                    color: self.start_color,
                },
                ColorKey {
                    life: 1.0,
                    color: self.end_color,
                },
            ],
            brightness: self.brightness,
            additive: self.additive,
            lighting: self.lighting,
            softness: self.softness,
            stretch: self.stretch,
            rotation_variation: self.rotation_variation,
            spin_variation: self.spin_variation,
            sprite: self.sprite,
            texture: self.texture.clone(),
            flipbook_columns: self.flipbook_columns,
            flipbook_rows: self.flipbook_rows,
            flipbook_rate: self.flipbook_rate,
            ..ParticleEmitter::default()
        }
    }
}

#[pulsar_scenedb::component_methods]
impl ParticleEmitterComponent {
    /// Spawn `count` particles at once, as well as any it spawns by itself. A
    /// disabled one spawns none, nor when it is enabled later.
    #[world_method(category = "Particles")]
    fn burst(
        world: &mut pulsar_scenedb::World,
        entity: pulsar_scenedb::Entity,
        count: i64,
    ) -> Result<(), String> {
        let count = u32::try_from(count).map_err(|_| "burst count must not be negative")?;
        let mut emitter = world
            .get_mut::<ParticleEmitterComponent>(entity)
            .ok_or("ParticleEmitterComponent is missing")?;
        if emitter.enabled {
            emitter.burst_total = emitter.burst_total.wrapping_add(count);
        }
        Ok(())
    }

    /// Start or stop spawning by itself.
    #[world_method(category = "Particles")]
    fn set_spawning(
        world: &mut pulsar_scenedb::World,
        entity: pulsar_scenedb::Entity,
        spawning: bool,
    ) -> Result<(), String> {
        world
            .get_mut::<ParticleEmitterComponent>(entity)
            .ok_or("ParticleEmitterComponent is missing")?
            .emitting = spawning;
        Ok(())
    }

    /// Show it as it is `time` seconds after its start, and hold it there
    /// until told another time: advanced a little each frame it plays, moved
    /// back or far ahead it is rebuilt as it would be then. While it is held
    /// it spawns by the time alone, whether or not it is set to spawn.
    #[world_method(category = "Particles")]
    fn seek(
        world: &mut pulsar_scenedb::World,
        entity: pulsar_scenedb::Entity,
        time: f32,
    ) -> Result<(), String> {
        if !time.is_finite() {
            return Err("the time must be a number".into());
        }
        let mut emitter = world
            .get_mut::<ParticleEmitterComponent>(entity)
            .ok_or("ParticleEmitterComponent is missing")?;
        let play = emitter.timeline.get_or_insert_default();
        play.time = time;
        play.tail = false;
        Ok(())
    }

    /// Spawn nothing from `time` on; the particles born before live out their
    /// lives. Below 0, never stop. Of an emitter held by [`Self::seek`].
    #[world_method(category = "Particles")]
    fn stop_at(
        world: &mut pulsar_scenedb::World,
        entity: pulsar_scenedb::Entity,
        time: f32,
    ) -> Result<(), String> {
        let mut emitter = world
            .get_mut::<ParticleEmitterComponent>(entity)
            .ok_or("ParticleEmitterComponent is missing")?;
        emitter.timeline.get_or_insert_default().stop = (time >= 0.0).then_some(time);
        Ok(())
    }

    /// Give it its own clock again, after [`Self::seek`].
    #[world_method(category = "Particles")]
    fn release_time(
        world: &mut pulsar_scenedb::World,
        entity: pulsar_scenedb::Entity,
    ) -> Result<(), String> {
        world
            .get_mut::<ParticleEmitterComponent>(entity)
            .ok_or("ParticleEmitterComponent is missing")?
            .timeline = None;
        Ok(())
    }

    /// Play it again from its start: its timed bursts and its run begin
    /// anew. Particles already flying live out their lives.
    #[world_method(category = "Particles")]
    fn restart(
        world: &mut pulsar_scenedb::World,
        entity: pulsar_scenedb::Entity,
    ) -> Result<(), String> {
        let mut emitter = world
            .get_mut::<ParticleEmitterComponent>(entity)
            .ok_or("ParticleEmitterComponent is missing")?;
        emitter.restarts = emitter.restarts.wrapping_add(1);
        Ok(())
    }
}

#[world_component]
impl ParticleEmitterComponent {}

/// The world counts the image and the effect it names as references of the
/// component, whatever wrote the value, and binds them when they load: always
/// these two, in this order.
fn collect_handles(value: *const (), out: &mut Vec<HandleId>) {
    // SAFETY: SceneDB reaches this only through `ParticleEmitterComponent`'s
    // own `ComponentId`, with a pointer to a live value.
    let emitter = unsafe { &*(value as *const ParticleEmitterComponent) };
    collect_texture(&emitter.texture, out);
    #[cfg(feature = "gpu")]
    out.push(effect_asset_id(emitter.played_effect()).handle());
}

pulsar_scenedb::pulsar_reflection::inventory::submit! {
    pulsar_scenedb::handle_ledger::HandleLedgerRegistration {
        component_id: pulsar_scenedb::component_id::<ParticleEmitterComponent>,
        collect_from_value: collect_handles,
    }
}

/// How a component takes in what it names once it is loaded.
#[cfg(feature = "gpu")]
pub fn register_bindings() {
    pulsar_scenedb::register_binding::<ParticleEmitterComponent>(
        helio_component::texture_assets::TEXTURE_ASSET_KIND,
        |emitter: &mut ParticleEmitterComponent, view: &AssetView| {
            bind_texture(&mut emitter.image, &emitter.texture, view, "particle");
        },
    );
    pulsar_scenedb::register_binding::<ParticleEmitterComponent>(
        crate::effect::PARTICLE_EFFECT_ASSET_KIND,
        |emitter: &mut ParticleEmitterComponent, view: &AssetView| {
            let path = emitter.played_effect().clone();
            emitter.loaded.bind(&path, view);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a component's own fields said before it could play effects.
    #[test]
    fn its_own_fields_make_the_emitter_they_always_made() {
        let row = ParticleEmitterComponent {
            max_particles: 500,
            shape: ParticleEmitterShape::Sphere,
            spawn_radius: 2.0,
            gravity: -9.8,
            start_size: 0.1,
            end_size: 0.4,
            start_color: [1.0, 0.0, 0.0, 1.0],
            end_color: [0.0, 0.0, 1.0, 0.0],
            sprite: 9,
            ..Default::default()
        }
        .emitter()
        .to_row();
        assert_eq!(row.max_particles, 500);
        assert_eq!(row.shape, helio_pass_corona::emitter_shapes::SPHERE);
        assert_eq!(row.shape_size[0], 2.0);
        assert_eq!(row.acceleration, [0.0, -9.8, 0.0, 0.0]);
        // From 0.1 to 0.4 across, as a full width and its curve.
        assert_eq!((row.size, row.size_keys), (0.4, 2));
        assert_eq!(row.size_curve[0], [0.0, 0.25, 1.0, 1.0]);
        assert_eq!(row.colors[0], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(row.colors[1], [0.0, 0.0, 1.0, 0.0]);
        assert_eq!(row.first_frame, 9);
        // Unlit and in world space, as before.
        assert_eq!([row.lighting, row.additive], [0.0, 0.0]);
        assert_eq!(row.flags, 0);
    }
}
