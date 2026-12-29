//! The rain and the snow of the weather round the eye (`pulsar_air::weather`), or
//! without one the rain of the clouds (`pulsar_air::clouds`), as the drawer of
//! what falls takes them (`helio_pass_corona::fall`).
//!
//! It keeps nothing: the weather, the wind, the gravity and the water each have
//! an owner, and this asks them where one looks from.

use std::any::Any;
use std::sync::Arc;

use engine_backend::scene::level_streaming::sources::streaming_sources;
use glam::DVec3;
use helio_pass_corona::fall::Falling;
use pulsar_air::weather::Weather;
use pulsar_gravity::Gravity;
use pulsar_liquids::Liquids;
use pulsar_scenedb::World;

/// Less than so much of the light in a metre nobody sees: 1 % in a km.
const NOTHING: f32 = 1.0e-5;

/// What falls at `eye`. None in dry weather, and under water.
pub fn falling_at(world: &World, eye: DVec3) -> Option<Falling> {
    // Clouds without simulated weather give rain as well, and no more than that.
    let weather = pulsar_air::weather::at(world, eye).unwrap_or_else(|| Weather {
        rain: pulsar_air::clouds::rain(world, eye) as f32,
        ..Weather::default()
    });
    let (rain_takes, snow_takes) = (weather.rain_takes(), weather.snow_takes());
    if rain_takes + snow_takes < NOTHING {
        return None;
    }
    let depth = Liquids::placed(world)
        .still
        .iter()
        .filter_map(|pool| pool.at(eye))
        .map(|wet| wet.depth)
        .max_by(f64::total_cmp);
    if depth.is_some_and(|depth| depth > 0.0) {
        return None;
    }
    let gravity = Gravity {
        wells: pulsar_gravity::wells(world),
        ..Gravity::default()
    };
    let up = gravity.up(eye)?;
    Some(Falling {
        up: up.as_vec3(),
        gravity: gravity.at(eye).length() as f32,
        wind: pulsar_air::wind(world).map_or(weather.wind, |wind| wind.velocity),
        rain: pulsar_air::weather::an_hour(weather.rain),
        rain_takes,
        snow: pulsar_air::weather::an_hour(weather.snow),
        snow_takes,
        liquid: depth.map(|depth| depth as f32),
    })
}

/// What falls where one looks from, for the pass that draws it.
pub fn publish_falling(
    world: &World,
    _problems: &mut Vec<String>,
) -> Option<Arc<dyn Any + Send + Sync>> {
    let eye = streaming_sources(world).first()?.position;
    Some(Arc::new(falling_at(world, DVec3::from_array(eye))?) as _)
}
