//! Particle effects as clips on a timeline (`pulsar_timeline`): a clip names a
//! `.particles` file and drives the emitter on the object its track is bound
//! to.
//!
//! While a clip is live the emitter is held at the clip's time
//! ([`TimelinePlay`]), so it stands still, scrubs and bakes with the sequence.
//! Nothing authored is changed. A clip that ends leaves the particles it made:
//! an emitter that spawns by itself takes its own effect up again, and one
//! that does not goes on showing the clip's until they die.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pulsar_scenedb::{Entity, World};
use pulsar_timeline::{ClipKey, ClipSample, TimelineDriver};

use crate::component::{ParticleEmitterComponent, TimelinePlay};
use crate::effect::{PARTICLE_EFFECT_EXTENSION, ParticleEffect, ParticleEffectPath};
use crate::emitter::ParticleEmitter;

/// The id a saved sequence names a particle track by.
pub const PARTICLE_DRIVER_NAME: &str = "particles";
/// The endings of the files a particle clip takes.
pub const PARTICLE_DRIVER_EXTENSIONS: &[&str] = &[PARTICLE_EFFECT_EXTENSION];
/// The driver, for its registration.
pub static PARTICLE_DRIVER: ParticleDriver = ParticleDriver;

/// The emitter each live clip drives, kept with its world.
#[derive(Default)]
struct LiveClips(Mutex<HashMap<ClipKey, Entity>>);

impl LiveClips {
    fn lock(&self) -> MutexGuard<'_, HashMap<ClipKey, Entity>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn live(world: &World) -> Arc<LiveClips> {
    world.extension::<LiveClips>()
}

/// Sets an emitter's timeline, leaving the component unchanged (and its GPU
/// row unwritten) when it is that already.
fn hold(world: &mut World, object: Entity, play: Option<TimelinePlay>) {
    let same = world
        .get::<ParticleEmitterComponent>(object)
        .is_none_or(|emitter| emitter.timeline == play);
    if same {
        return;
    }
    if let Some(mut emitter) = world.get_mut::<ParticleEmitterComponent>(object) {
        emitter.timeline = play;
    }
}

/// Lets `key` go of the emitter at `object`, if it still holds it.
fn let_go(world: &mut World, object: Entity, key: ClipKey) {
    let Some(emitter) = world.get::<ParticleEmitterComponent>(object) else {
        return;
    };
    let Some(play) = &emitter.timeline else {
        return;
    };
    if play.owner != Some((key.player, key.clip)) {
        return;
    }
    let tail = (!emitter.emitting).then(|| TimelinePlay {
        tail: true,
        owner: None,
        ..play.clone()
    });
    hold(world, object, tail);
}

/// Plays `.particles` clips on the emitters their tracks are bound to.
pub struct ParticleDriver;

impl TimelineDriver for ParticleDriver {
    fn evaluate(&self, world: &mut World, samples: &[ClipSample<'_>]) {
        let live = live(world);
        // One clip holds an emitter: of those on it, the one that weighs most
        // (the last of equals).
        let mut held: HashMap<Entity, &ClipSample<'_>> = HashMap::new();
        for sample in samples {
            let Some(object) = sample.object else {
                continue;
            };
            let best = held.entry(object).or_insert(sample);
            if sample.weight >= best.weight {
                *best = sample;
            }
        }
        for sample in samples {
            let before = match sample.object {
                Some(object) => live.lock().insert(sample.key, object),
                None => live.lock().remove(&sample.key),
            };
            if let Some(before) = before.filter(|&before| Some(before) != sample.object) {
                let_go(world, before, sample.key);
            }
        }
        for (object, sample) in held {
            hold(
                world,
                object,
                Some(TimelinePlay {
                    effect: ParticleEffectPath::from(sample.asset),
                    time: sample.local_time as f32,
                    stop: None,
                    weight: sample.weight,
                    owner: Some((sample.key.player, sample.key.clip)),
                    tail: false,
                }),
            );
        }
    }

    fn release(&self, world: &mut World, keys: &[ClipKey]) {
        let live = live(world);
        for &key in keys {
            let object = live.lock().remove(&key);
            if let Some(object) = object {
                let_go(world, object, key);
            }
        }
    }

    fn length(&self, asset: &str) -> Option<f64> {
        match read_length(asset) {
            Read::Done(length) => length,
            Read::Reading => None,
        }
    }

    /// Whether the file has been read. The world that plays it still loads its
    /// own copy when the first clip reaches it.
    fn ready(&self, asset: &str) -> bool {
        matches!(read_length(asset), Read::Done(_))
    }
}

#[derive(Clone, Copy)]
enum Read {
    Reading,
    Done(Option<f64>),
}

/// The lengths of the effect files asked about, by path.
static LENGTHS: Mutex<Option<HashMap<String, Read>>> = Mutex::new(None);

fn lengths() -> MutexGuard<'static, Option<HashMap<String, Read>>> {
    LENGTHS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What is known of `asset`'s length, asking a job to read it the first time.
fn read_length(asset: &str) -> Read {
    let mut known = lengths();
    let known = known.get_or_insert_default();
    if let Some(&read) = known.get(asset) {
        return read;
    }
    known.insert(asset.to_string(), Read::Reading);
    let asset = asset.to_string();
    let ends = Unread(asset.clone());
    helio_tasks::submit(
        helio_tasks::JobSpec::new("Read a particle effect's length").owner("particles"),
        move |_| {
            let _ends = ends;
            let length = crate::effect::read_effect(&asset)
                .map_err(|error| tracing::warn!("{error}"))
                .ok()
                .and_then(|effect| effect_length(&effect));
            lengths()
                .get_or_insert_default()
                .insert(asset, Read::Done(length));
        },
    );
    Read::Reading
}

/// Held by the job that reads a length: dropped with the length still unread (the job
/// panicked, or never ran), it says there is none, as for a file that cannot be read.
struct Unread(String);

impl Drop for Unread {
    fn drop(&mut self) {
        if let Some(read @ Read::Reading) = lengths().get_or_insert_default().get_mut(&self.0) {
            tracing::warn!("particles: the length of {} was not read", self.0);
            *read = Read::Done(None);
        }
    }
}

/// Forgets what was read, for a changed file.
pub(crate) fn forget_lengths() {
    *lengths() = None;
}

/// Seconds from an effect's start until its last particle is gone: none for
/// one that never ends.
pub fn effect_length(effect: &ParticleEffect) -> Option<f64> {
    let mut longest = None::<f64>;
    for emitter in effect.emitters.iter().filter(|emitter| emitter.enabled) {
        let length = emitter_length(emitter)?;
        longest = Some(longest.map_or(length, |most| most.max(length)));
    }
    longest
}

fn emitter_length(emitter: &ParticleEmitter) -> Option<f64> {
    let seconds = |value: f32| f64::from(value.max(0.0));
    let duration = seconds(emitter.duration);
    let endless = duration <= 0.0 || emitter.loops == 0;
    if endless && (emitter.rate > 0.0 || (duration > 0.0 && !emitter.bursts.is_empty())) {
        return None;
    }
    let runs = f64::from(emitter.loops.max(1));
    let mut last_birth = if emitter.rate > 0.0 {
        duration * runs
    } else {
        0.0
    };
    for burst in &emitter.bursts {
        if duration <= 0.0 || seconds(burst.time) < duration {
            last_birth = last_birth.max((runs - 1.0) * duration + seconds(burst.time));
        }
    }
    let life = seconds(emitter.lifetime) + seconds(emitter.lifetime_variation);
    Some(seconds(emitter.delay) + last_birth + life)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emitter::ParticleBurst;
    use pulsar_timeline::EvalMode;

    const KEY: ClipKey = ClipKey { player: 1, clip: 2 };

    fn sample(object: Entity, time: f64) -> ClipSample<'static> {
        ClipSample {
            key: KEY,
            object: Some(object),
            asset: "fx/fire.particles",
            local_time: time,
            weight: 0.5,
            rate: 1.0,
            mode: EvalMode::Playing,
        }
    }

    fn timeline(world: &World, object: Entity) -> Option<TimelinePlay> {
        world
            .get::<ParticleEmitterComponent>(object)
            .unwrap()
            .timeline
            .clone()
    }

    fn spawn(world: &mut World, emitting: bool) -> Entity {
        let object = world.spawn();
        world.insert(
            object,
            ParticleEmitterComponent {
                emitting,
                ..Default::default()
            },
        );
        object
    }

    #[test]
    fn a_dead_length_read_ends_as_an_unreadable_file() {
        let asset = "fx/lost.particles";
        lengths()
            .get_or_insert_default()
            .insert(asset.into(), Read::Reading);
        drop(Unread(asset.into()));
        assert!(matches!(read_length(asset), Read::Done(None)));
    }

    #[test]
    fn a_clip_holds_its_emitter_at_its_time_until_released() {
        let mut world = World::new();
        let object = spawn(&mut world, true);
        PARTICLE_DRIVER.evaluate(&mut world, &[sample(object, 1.5)]);
        let play = timeline(&world, object).unwrap();
        assert_eq!((play.time, play.weight, play.tail), (1.5, 0.5, false));
        assert_eq!(&*play.effect, "fx/fire.particles");
        PARTICLE_DRIVER.release(&mut world, &[KEY]);
        assert_eq!(timeline(&world, object), None, "its own again");
        // A key that is not live is skipped.
        PARTICLE_DRIVER.release(&mut world, &[KEY]);
    }

    #[test]
    fn an_emitter_that_does_not_spawn_keeps_the_clips_effect_to_die_out() {
        let mut world = World::new();
        let object = spawn(&mut world, false);
        PARTICLE_DRIVER.evaluate(&mut world, &[sample(object, 1.0)]);
        PARTICLE_DRIVER.release(&mut world, &[KEY]);
        let play = timeline(&world, object).unwrap();
        assert!(play.tail);
        assert_eq!(play.owner, None);
    }

    #[test]
    fn a_clip_that_moves_to_another_object_leaves_the_first() {
        let mut world = World::new();
        let (first, second) = (spawn(&mut world, true), spawn(&mut world, true));
        PARTICLE_DRIVER.evaluate(&mut world, &[sample(first, 1.0)]);
        PARTICLE_DRIVER.evaluate(&mut world, &[sample(second, 1.1)]);
        assert_eq!(timeline(&world, first), None);
        assert!(timeline(&world, second).is_some());
    }

    #[test]
    fn the_length_is_the_last_particles_and_an_endless_effect_has_none() {
        let mut emitter = ParticleEmitter {
            rate: 10.0,
            duration: 2.0,
            loops: 3,
            delay: 1.0,
            lifetime: 1.0,
            lifetime_variation: 0.5,
            ..Default::default()
        };
        let of = |emitter: &ParticleEmitter| {
            effect_length(&ParticleEffect {
                emitters: vec![emitter.clone()],
            })
        };
        assert_eq!(of(&emitter), Some(8.5));
        emitter.loops = 0;
        assert_eq!(of(&emitter), None);
        let burst = ParticleEmitter {
            rate: 0.0,
            bursts: vec![ParticleBurst {
                time: 0.25,
                ..Default::default()
            }],
            lifetime: 1.0,
            lifetime_variation: 0.0,
            ..Default::default()
        };
        assert_eq!(of(&burst), Some(1.25));
    }
}
