//! Sun position, daylight and sky colours.
//!
//! Time of day is local: it depends on longitude (X), so travelling east moves you ahead in
//! the day. The sun's path depends on latitude (Y): overhead at noon on the equator, circling
//! low near the poles. There are no seasons yet (solar declination is 0).

use glam::{DVec3, Vec3};
use lambda_core::WorldShape;
use lambda_core::time::ticks;

/// Length of a full day–night cycle.
const DAY_LENGTH: u64 = ticks(20.0 * 60.0);
/// Local time of day (0 = midnight, 0.5 = noon) at x = 0 when the world is created.
const START_TIME_OF_DAY: f64 = 0.3;

/// Sun elevation (sine of the angle above the horizon) where night ends and full day begins;
/// daylight ramps smoothly in between.
const NIGHT_END_ELEVATION: f32 = -0.12;
const DAY_START_ELEVATION: f32 = 0.25;
/// Sky light multiplier at night (moonlight) and during the day.
const NIGHT_LIGHT: f32 = 0.12;
const DAY_LIGHT: f32 = 1.0;

const DAY_ZENITH: Vec3 = Vec3::new(0.30, 0.52, 0.88);
const DAY_HORIZON: Vec3 = Vec3::new(0.68, 0.80, 0.94);
const NIGHT_ZENITH: Vec3 = Vec3::new(0.01, 0.015, 0.04);
const NIGHT_HORIZON: Vec3 = Vec3::new(0.03, 0.04, 0.08);
/// Horizon colour at sunrise and sunset.
const SUNSET_HORIZON: Vec3 = Vec3::new(0.95, 0.52, 0.28);
/// How strongly the horizon takes on the sunset colour (0–1).
const SUNSET_STRENGTH: f32 = 0.7;
/// Sun elevation range around the horizon over which the sunset colour appears.
const SUNSET_ELEVATION_RANGE: f32 = 0.3;
/// Below this elevation the sunset glow has faded completely.
const SUNSET_FADE_BELOW: f32 = -0.25;

/// Sky state for one point in space and time.
#[derive(Copy, Clone, Debug)]
pub struct Sky {
    /// Unit vector towards the sun (x east, y north, z up).
    pub sun_dir: Vec3,
    /// Unit vector towards the celestial pole: the axis the sun circles around. Used to keep the
    /// square sun aligned with its path.
    pub pole: Vec3,
    /// Multiplier for sky light, from night to full day.
    pub daylight: f32,
    pub zenith: Vec3,
    pub horizon: Vec3,
}

/// The sky at game time `game_time` (ticks), seen from horizontal position `(x, y)`.
pub fn sky_at(game_time: f64, x: f64, y: f64, shape: WorldShape) -> Sky {
    sky_at_local_time(time_of_day(game_time, x, shape), y, shape)
}

/// The sky at a fixed local time of day (0 = midnight, 0.5 = noon) at latitude position `y`.
pub fn sky_at_local_time(time_of_day: f64, y: f64, shape: WorldShape) -> Sky {
    let latitude = shape.latitude_degrees(y);
    let sun = sun_direction(time_of_day, latitude).as_vec3();
    let elevation = sun.z;

    let day = smoothstep(NIGHT_END_ELEVATION, DAY_START_ELEVATION, elevation);
    let daylight = NIGHT_LIGHT + (DAY_LIGHT - NIGHT_LIGHT) * day;

    let zenith = NIGHT_ZENITH.lerp(DAY_ZENITH, day);
    let near_horizon = 1.0 - (elevation.abs() / SUNSET_ELEVATION_RANGE).min(1.0);
    let glow = near_horizon * smoothstep(SUNSET_FADE_BELOW, 0.0, elevation);
    let horizon = NIGHT_HORIZON.lerp(DAY_HORIZON, day).lerp(SUNSET_HORIZON, glow * SUNSET_STRENGTH);

    Sky { sun_dir: sun, pole: celestial_pole(latitude).as_vec3(), daylight, zenith, horizon }
}

/// Local time of day in `[0, 1)`: 0 = midnight, 0.5 = noon.
fn time_of_day(game_time: f64, x: f64, shape: WorldShape) -> f64 {
    let longitude_offset = x / shape.circumference_blocks() as f64;
    (game_time / DAY_LENGTH as f64 + START_TIME_OF_DAY + longitude_offset).rem_euclid(1.0)
}

/// Direction to the sun for a local time of day and a latitude (degrees).
fn sun_direction(time_of_day: f64, latitude_deg: f64) -> DVec3 {
    let hour_angle = (time_of_day - 0.5) * std::f64::consts::TAU;
    let lat = latitude_deg.to_radians();
    let declination: f64 = 0.0; // no seasons yet
    let (sh, ch) = hour_angle.sin_cos();
    let (sl, cl) = lat.sin_cos();
    let (sd, cd) = declination.sin_cos();
    DVec3::new(-cd * sh, sd * cl - cd * ch * sl, sd * sl + cd * ch * cl).normalize()
}

/// Direction to the north celestial pole at a latitude (degrees).
fn celestial_pole(latitude_deg: f64) -> DVec3 {
    let (s, c) = latitude_deg.to_radians().sin_cos();
    DVec3::new(0.0, c, s)
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sun_path() {
        let noon = sun_direction(0.5, 0.0);
        assert!((noon.z - 1.0).abs() < 1e-9, "overhead at equatorial noon");
        let morning = sun_direction(0.25, 0.0);
        assert!(morning.x > 0.99, "rises in the east");
        assert!(sun_direction(0.0, 0.0).z < -0.99, "below at midnight");
        let polar_noon = sun_direction(0.5, 80.0);
        assert!(polar_noon.z < 0.2 && polar_noon.y < 0.0, "low and to the south near the north pole");
        // With no declination, the sun's path is a great circle perpendicular to the pole.
        for t in [0.1, 0.3, 0.5, 0.8] {
            for lat in [-60.0, 0.0, 45.0, 89.0] {
                assert!(sun_direction(t, lat).dot(celestial_pole(lat)).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn east_is_later() {
        let shape = WorldShape::default();
        let c = shape.circumference_blocks() as f64;
        let t0 = time_of_day(0.0, 0.0, shape);
        assert!((time_of_day(0.0, c / 4.0, shape) - (t0 + 0.25)).abs() < 1e-9);
        assert!((time_of_day(DAY_LENGTH as f64, 0.0, shape) - t0).abs() < 1e-9);
    }
}
