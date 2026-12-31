//! Rain and snow round the eye (`shaders/particle_fall.wgsl`): drops, flakes
//! and splashes as sprites among the particles', so they take the same light
//! and are drawn in the same order.
//!
//! None of them is simulated. Where each one is follows from its number and
//! from how far its kind has fallen and the wind has taken it ([`Fall`]), in
//! boxes round the eye that repeat: what leaves one side comes in at the other.
//! So it costs the same for a planet's rain as for a garden's.
//!
//! # How many, and how much each one hides
//!
//! A cubic metre of rain has hundreds of drops, so a sprite stands for several.
//! Together they hide as much of what is behind them as the rain there does
//! ([`Falling::rain`]): thinner rain first makes them fainter, then fewer. That
//! holds for the metres near the eye. Further off there would have to be more
//! than there are, and the haze of the fog (`helio_fog_api`) has all of it.
//!
//! What they are like has been measured: the sizes of drops (Marshall and
//! Palmer 1948) and how fast each falls (Atlas, Srivastava and Sekhon 1973), and
//! the same of flakes (Gunn and Marshall 1958; Locatelli and Hobbs 1974).

use bytemuck::{Pod, Zeroable};
use glam::{DVec3, Vec3};
use helio_core::PayloadContract;

/// What falls from the sky round the eye, published by the host. None: nothing.
pub const FALLING: PayloadContract<Falling> = PayloadContract::new("helio.corona.falling");

/// What falls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Falling {
    /// A unit vector.
    pub up: Vec3,
    /// How strongly things are pulled down, m/s².
    pub gravity: f32,
    /// What carries it, between the gusts, m/s.
    pub wind: Vec3,
    /// Millimetres of rain an hour, and how much of the light it takes in a
    /// metre.
    pub rain: f32,
    pub rain_takes: f32,
    /// The same of snow, melted.
    pub snow: f32,
    pub snow_takes: f32,
    /// The colour of the drops of the rain (linear), and how many times as
    /// large and as fast as water's they are.
    pub drop_colour: Vec3,
    pub drop_size: f32,
    pub drop_speed: f32,
    /// How high over the eye the surface of the liquid there is, m: below the
    /// eye mostly, so negative. What falls ends at it.
    pub liquid: Option<f32>,
}

/// Sizes that there are of each.
const CLASSES: usize = 8;
/// Boxes round the eye, one in the other, and the metres along a side of each:
/// each is so many times the one before it, so what comes round after the
/// largest does in all. The largest is inside of the frame's shelter.
const BOXES: [f32; 3] = [7.0, 21.0, 63.0];
/// How the sprites are shared out: a larger box has more to fill.
const SHARES: [u32; 3] = [1, 2, 3];
const ALL_SHARES: u32 = SHARES[0] + SHARES[1] + SHARES[2];
const SPAN: f64 = BOXES[2] as f64;
/// Seconds that one sees a drop as a line for: a camera's exposure.
const EXPOSURE: f32 = 1.0 / 50.0;
/// A sprite that hides less of what is behind it is not seen: there are fewer
/// instead.
const FAINTEST: f32 = 0.08;
/// Metres along a side of the box that has the splashes.
const SPLASHED: f32 = 16.0;
/// Seconds of a splash.
const SPLASH: f64 = 0.16;
/// Drops smaller than this, in mm, make none that one sees.
const SPLASHES_FROM: f32 = 1.5;
/// Seconds in which the sway of the flakes comes round (`particle_fall.wgsl`).
const SWAYS: f64 = 12.0;
/// An eye that is faster has been put elsewhere, m/s.
const FASTEST: f64 = 1000.0;
/// The gravity that the speeds were measured in.
const MEASURED_IN: f32 = 9.81;

/// Kernel threads in a group (`cs_fall`).
const GROUP: u32 = 64;

/// One size of what falls.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Class {
    /// Metres across, and m/s.
    size: f32,
    speed: f32,
}

/// The sizes that hide the light in rain of `rate` mm an hour, each as much of
/// it: the middles of so many equal parts.
fn drops(rate: f32) -> [Class; CLASSES] {
    // Marshall and Palmer 1948, for each mm.
    let slope = drops_slope(rate);
    std::array::from_fn(|i| {
        let mm = (area_quantile((i as f32 + 0.5) / CLASSES as f32) / slope).clamp(0.3, 5.5);
        Class {
            size: mm * 1.0e-3,
            speed: 9.65 - 10.3 * (-0.6 * mm).exp(),
        }
    })
}

fn drops_slope(rate: f32) -> f32 {
    4.1 * rate.max(1.0e-3).powf(-0.21)
}

/// The same of snow.
fn flakes(rate: f32) -> [Class; CLASSES] {
    // Gunn and Marshall 1958, for each mm of a flake's melted size.
    let slope = 2.55 * rate.max(1.0e-3).powf(-0.48);
    std::array::from_fn(|i| {
        let melted = area_quantile((i as f32 + 0.5) / CLASSES as f32) / slope;
        // An aggregate of a mm of water is some 4 mm across.
        let mm = (4.0 * melted).clamp(1.0, 12.0);
        Class {
            size: mm * 1.0e-3,
            // Locatelli and Hobbs 1974, for aggregates of dendrites.
            speed: 0.8 * mm.powf(0.16),
        }
    })
}

/// The size, times the slope of an exponential distribution of sizes, under
/// which `part` of its area is: x² e^-x, added up.
fn area_quantile(part: f32) -> f32 {
    let (mut low, mut high) = (0.0f32, 20.0f32);
    for _ in 0..24 {
        let x = 0.5 * (low + high);
        if 1.0 - (-x).exp() * (1.0 + x + 0.5 * x * x) < part {
            low = x;
        } else {
            high = x;
        }
    }
    0.5 * (low + high)
}

/// Drops that make a splash which one sees, on a square metre in a second.
fn splashes(rate: f32) -> f32 {
    let slope = drops_slope(rate);
    // Of the 8000 in each cubic metre and mm of size, those that are larger, at
    // some 6 m/s.
    8000.0 / slope * (-slope * SPLASHES_FROM).exp() * 6.0
}

/// `FallClass` (`particle_fall.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct ClassRow {
    gone: [f32; 3],
    size: f32,
    velocity: [f32; 3],
    _pad: f32,
}

/// `FallBox`: how many of the drops there are in it, and then of the flakes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct BoxRow {
    side: f32,
    count: [u32; 2],
    /// The first of its sprites.
    begins: u32,
    /// The square metres that each hides.
    hides: [f32; 2],
    _pad2: [f32; 2],
}

/// `FallFrame`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub(crate) struct FallFrame {
    up: [f32; 3],
    /// Over the eye, m; far under it without a liquid.
    liquid: f32,
    /// How fast the eye goes, m/s.
    eye: [f32; 3],
    exposure: f32,
    /// Where the eye is in the box that has the splashes, m.
    splash_eye: [f32; 3],
    /// How far on the splash is that began last, 0 to 1, and its number.
    splash_on: f32,
    splash: u32,
    splashes: u32,
    /// Turns of the flakes' sway.
    sway: f32,
    /// Drops that a box has at the most, and so many flakes.
    /// Drops that there can be; the flakes come after them.
    all: u32,
    /// Pixels of the view, from top to bottom.
    height: f32,
    /// The colour of the drops.
    tint: [f32; 3],
    boxes: [BoxRow; 3],
    classes: [[ClassRow; CLASSES]; 2],
}

/// How far it has all come.
#[derive(Default)]
pub(crate) struct Fall {
    /// Metres that each size has fallen and drifted, in the repeated box.
    gone: [[DVec3; CLASSES]; 2],
    seconds: f64,
    /// Where the eye was, and how fast it went.
    eye: Option<DVec3>,
    eye_speed: DVec3,
}

/// A frame of it for the GPU.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FallStep {
    pub frame: FallFrame,
    /// Workgroups of `cs_fall`, and of `cs_splash`.
    pub groups: [u32; 2],
}

impl Fall {
    /// `dt` seconds later, seen from `eye`, with `most` sprites for each of
    /// drops, flakes and splashes. None while nothing falls.
    pub(crate) fn step(
        &mut self,
        falling: Option<&Falling>,
        eye: DVec3,
        dt: f64,
        height: u32,
        most: u32,
    ) -> Option<FallStep> {
        let was = self.eye.replace(eye).unwrap_or(eye);
        if dt > 0.0 {
            let speed = (eye - was) / dt;
            self.eye_speed = if speed.length() < FASTEST {
                speed
            } else {
                DVec3::ZERO
            };
        }
        self.seconds += dt;
        let falling = falling.filter(|_| most > 0)?;
        let pulled = (falling.gravity.max(0.0) / MEASURED_IN).sqrt();
        let kinds = [
            (
                falling.rain_takes,
                drops(falling.rain).map(|class| Class {
                    size: class.size * falling.drop_size,
                    speed: class.speed * falling.drop_speed,
                }),
            ),
            (falling.snow_takes, flakes(falling.snow)),
        ];
        let share = share_of(most);
        let mut frame = FallFrame {
            up: falling.up.to_array(),
            liquid: falling.liquid.unwrap_or(-1.0e6),
            eye: self.eye_speed.as_vec3().to_array(),
            exposure: EXPOSURE,
            sway: ((self.seconds / SWAYS).fract() * std::f64::consts::TAU) as f32,
            all: share * ALL_SHARES,
            height: height as f32,
            tint: falling.drop_colour.to_array(),
            ..Default::default()
        };
        let mut begins = 0;
        for ((row, side), shares) in frame.boxes.iter_mut().zip(BOXES).zip(SHARES) {
            (row.side, row.begins) = (side, begins);
            begins += shares * share;
        }
        for (kind, (takes, classes)) in kinds.into_iter().enumerate() {
            for (i, class) in classes.into_iter().enumerate() {
                let velocity = falling.up * (-class.speed * pulled);
                let gone = &mut self.gone[kind][i];
                let on = (velocity + falling.wind).as_dvec3() * dt;
                *gone = (*gone + on).map(|m| m.rem_euclid(SPAN));
                frame.classes[kind][i] = ClassRow {
                    gone: (*gone - eye).map(|m| m.rem_euclid(SPAN)).as_vec3().into(),
                    size: class.size,
                    velocity: velocity.to_array(),
                    _pad: 0.0,
                };
            }
            // Drops take twice the light that they hide: half of it only turns
            // aside.
            let hidden = 0.5 * takes.max(0.0);
            for (row, shares) in frame.boxes.iter_mut().zip(SHARES) {
                let all = hidden * row.side.powi(3);
                let least = FAINTEST * streak(&classes, pulled);
                let count = ((all / least).min((shares * share) as f32)) as u32;
                row.count[kind] = count;
                row.hides[kind] = all / count.max(1) as f32;
            }
        }
        if frame.boxes.iter().all(|row| row.count == [0; 2]) {
            return None;
        }
        let beat = self.seconds / SPLASH;
        frame.splash_eye = eye
            .map(|m| m.rem_euclid(f64::from(SPLASHED)))
            .as_vec3()
            .into();
        frame.splash_on = beat.fract() as f32;
        frame.splash = beat as u64 as u32;
        if falling.rain_takes > 0.0 {
            let alive = splashes(falling.rain) * SPLASHED.powi(2) * SPLASH as f32;
            frame.splashes = (alive as u32).min(most / 4);
        }
        let kinds = if falling.snow_takes > 0.0 { 2 } else { 1 };
        Some(FallStep {
            frame,
            groups: [frame.all / GROUP * kinds, frame.splashes.div_ceil(GROUP)],
        })
    }
}

/// The square metres of the lines that they draw, in the mean.
fn streak(classes: &[Class; CLASSES], pulled: f32) -> f32 {
    let area = |class: &Class| class.size * (class.size + class.speed * pulled * EXPOSURE);
    classes.iter().map(area).sum::<f32>() / CLASSES as f32
}

/// One share ([`SHARES`]) of the drops, or of the flakes.
fn share_of(most: u32) -> u32 {
    (most / ALL_SHARES).next_multiple_of(GROUP)
}

/// Sprites that a frame can have of all of it, with `most` of each.
pub(crate) fn room(most: u32) -> u32 {
    if most == 0 {
        0
    } else {
        share_of(most) * ALL_SHARES * 2 + most / 4
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use helio_frame_api::shelter;

    fn rain(rate: f32) -> Falling {
        Falling {
            up: Vec3::Y,
            gravity: 9.81,
            wind: Vec3::X * 3.0,
            rain: rate,
            rain_takes: 0.25e-3 * rate.powf(0.63),
            snow: 0.0,
            snow_takes: 0.0,
            drop_colour: Vec3::ONE,
            drop_size: 1.0,
            drop_speed: 1.0,
            liquid: None,
        }
    }

    /// Most of a shower's light is stopped by drops of about 1.5 mm that fall
    /// at 5 m/s, a cloudburst's are larger, and snow falls at a walk's pace.
    #[test]
    fn they_are_as_large_and_as_fast_as_measured() {
        let middle = |classes: [Class; CLASSES]| classes[CLASSES / 2];
        let shower = middle(drops(5.0));
        assert!((1.0e-3..1.8e-3).contains(&shower.size), "{shower:?}");
        assert!((4.0..6.5).contains(&shower.speed), "{shower:?}");
        let burst = middle(drops(80.0));
        assert!(burst.size > 1.3 * shower.size && burst.speed > shower.speed);
        for class in flakes(1.0) {
            assert!((0.7..1.3).contains(&class.speed), "{class:?}");
        }
    }

    /// Together they hide what the rain does, however many there are.
    #[test]
    fn they_hide_what_the_rain_hides() {
        for rate in [0.5, 5.0, 50.0] {
            for most in [3_000, 30_000] {
                let falling = rain(rate);
                let step = Fall::default()
                    .step(Some(&falling), DVec3::ZERO, 0.01, 720, most)
                    .unwrap();
                let ends = step.frame.boxes.map(|row| row.begins + row.count[0]);
                assert!(ends[0] <= step.frame.boxes[1].begins);
                assert!(ends[1] <= step.frame.boxes[2].begins && ends[2] <= step.frame.all);
                for row in step.frame.boxes {
                    let all = row.count[0] as f32 * row.hides[0];
                    let is = 0.5 * falling.rain_takes * row.side.powi(3);
                    assert!((all / is - 1.0).abs() < 0.01, "{all} of {is}");
                }
            }
        }
        let near = |rate| {
            let step = Fall::default().step(Some(&rain(rate)), DVec3::ZERO, 0.01, 720, 98_304);
            step.unwrap().frame.boxes[0].count[0]
        };
        assert!(near(0.2) < near(2.0) && near(2.0) < near(20.0));
    }

    /// What falls stays where it is in the world while the eye goes, also far
    /// from the origin.
    #[test]
    fn the_eye_takes_none_of_it_along() {
        let far = DVec3::new(-3.1e6, 4.9e6, 2.6e6);
        let (mut still, mut goes) = (Fall::default(), Fall::default());
        let falling = rain(5.0);
        for i in 0..100 {
            let eye = far + DVec3::X * f64::from(i) * 0.05;
            let a = still
                .step(Some(&falling), far, 0.01, 720, 3_000)
                .unwrap()
                .frame;
            let b = goes
                .step(Some(&falling), eye, 0.01, 720, 3_000)
                .unwrap()
                .frame;
            let moved = (eye - far).as_vec3();
            for (a, b) in a.classes[0].iter().zip(&b.classes[0]) {
                let off = Vec3::from(a.gone) - Vec3::from(b.gone) - moved;
                let off = off / SPAN as f32;
                assert!(((off - off.round()) * SPAN as f32).length() < 1.0e-3);
            }
        }
        assert!(
            (Vec3::from(
                goes.step(Some(&falling), far + DVec3::X * 5.0, 0.01, 720, 3_000)
                    .unwrap()
                    .frame
                    .eye
            )
            .x - 5.0)
                .abs()
                < 0.1
        );
    }

    /// Methane's drops are larger than water's and fall more slowly.
    #[test]
    fn a_substance_has_drops_of_its_own() {
        let step = |falling: Falling| {
            let step = Fall::default().step(Some(&falling), DVec3::ZERO, 0.01, 720, 3_000);
            step.unwrap().frame
        };
        let water = step(rain(5.0));
        let methane = step(Falling {
            drop_colour: Vec3::new(0.8, 0.9, 1.0),
            drop_size: 1.8,
            drop_speed: 0.45,
            ..rain(5.0)
        });
        assert_eq!(water.tint, [1.0; 3]);
        assert_eq!(methane.tint, [0.8, 0.9, 1.0]);
        for (water, methane) in water.classes[0].iter().zip(&methane.classes[0]) {
            assert!((methane.size / water.size - 1.8).abs() < 1.0e-5);
            assert!((methane.velocity[1] / water.velocity[1] - 0.45).abs() < 1.0e-5);
        }
    }

    #[test]
    fn nothing_falls_from_a_dry_sky() {
        let mut fall = Fall::default();
        assert!(fall.step(None, DVec3::ZERO, 0.01, 720, 3_000).is_none());
        assert!(fall
            .step(Some(&rain(0.0)), DVec3::ZERO, 0.01, 720, 3_000)
            .is_none());
        assert!(fall
            .step(Some(&rain(9.0)), DVec3::ZERO, 0.01, 720, 0)
            .is_none());
        assert_eq!(room(0), 0);
    }

    #[test]
    fn the_rows_have_the_shaders_layout() {
        assert_eq!(size_of::<ClassRow>(), 32);
        assert_eq!(size_of::<BoxRow>(), 32);
        assert_eq!(std::mem::offset_of!(FallFrame, boxes), 80);
        assert_eq!(size_of::<FallFrame>(), 80 + 3 * 32 + 16 * 32);
        for side in BOXES {
            assert_eq!(SPAN % f64::from(side), 0.0);
            assert!(f64::from(side) + 2.0 * shelter::STEP <= shelter::REACH);
        }
        let shader = include_str!("../shaders/particle_fall.wgsl");
        assert!(shader.contains(&format!("const SPLASHED: f32 = {SPLASHED:.1};")));
        assert!(shader.contains(&format!("const CLASSES: u32 = {CLASSES}u;")));
    }
}
