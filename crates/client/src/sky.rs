//! Sun position, seasons, sunlight and sky colours.
//!
//! Time of day is local: it depends on longitude (X), so travelling east moves you ahead in
//! the day. The sun's path depends on latitude (Y) and on the season: like on Earth, the axis
//! is tilted, so the sun's declination swings between ±[`AXIAL_TILT_DEGREES`] over a year.
//! This gives solstices and equinoxes, longer summer days, and midnight sun / polar night
//! beyond the polar circles (which, with the equal-area latitude mapping, lie at ±66.6°).

use glam::{DVec3, Vec3};
use lambda_world::WorldShape;
use lambda_world::time::ticks;

/// Length of a full day–night cycle.
const DAY_LENGTH: u64 = ticks(20.0 * 60.0);
/// Days in a year.
const YEAR_LENGTH_DAYS: f64 = 80.0;
/// Tilt of the world's axis, in degrees (Earth: 23.44).
const AXIAL_TILT_DEGREES: f64 = 23.44;
/// Local time of day (0 = midnight, 0.5 = noon) at x = 0 when the world is created.
const START_TIME_OF_DAY: f64 = 0.3;
/// Time of year when the world is created: 0 = northern spring equinox, 0.25 = northern summer
/// solstice, 0.5 = autumn equinox, 0.75 = winter solstice. 0.1 is 8 days into spring.
const START_TIME_OF_YEAR: f64 = 0.1;

/// Optical depth of the atmosphere straight up, per colour channel (red, green, blue): the
/// fraction of sunlight lost on the way down is `1 - exp(-depth × air mass)`. Shorter
/// wavelengths scatter more (Rayleigh scattering), which reddens the low sun and makes the sky
/// blue. Roughly Earth's values for a clear day.
const OPTICAL_DEPTH: DVec3 = DVec3::new(0.05, 0.11, 0.25);
/// Strength of direct sunlight on a surface facing a sun at the zenith.
const SUN_INTENSITY: f32 = 0.5;
/// Angular radius of the (square) sun: half its side, in degrees. Sunlight fades in and out as
/// it crosses the horizon.
const SUN_ANGULAR_RADIUS_DEGREES: f64 = 2.6;
/// Depth below the horizon over which twilight fades, in degrees (Earth's civil twilight is 6°).
/// Also how quickly the sunrise/sunset glow fades as the sun moves away from the horizon.
const TWILIGHT_DEPTH_DEGREES: f64 = 6.0;
/// Sky brightness from the sunlit upper atmosphere with the sun at the horizon, relative to the
/// sky with the sun at the zenith.
const TWILIGHT_BRIGHTNESS: f64 = 0.06;

/// Light from the sky dome with the sun at the zenith (linear RGB), and the minimum at night
/// (moonlight).
const DAY_AMBIENT: Vec3 = Vec3::new(0.56, 0.58, 0.62);
const NIGHT_AMBIENT: Vec3 = Vec3::new(0.07, 0.09, 0.15);

/// Sky colours with the sun at the zenith and at night.
const DAY_ZENITH: Vec3 = Vec3::new(0.30, 0.52, 0.88);
const DAY_HORIZON: Vec3 = Vec3::new(0.68, 0.80, 0.94);
const NIGHT_ZENITH: Vec3 = Vec3::new(0.01, 0.015, 0.04);
const NIGHT_HORIZON: Vec3 = Vec3::new(0.03, 0.04, 0.08);
/// Strength of the sunrise/sunset glow on the horizon towards the sun.
const SUNSET_STRENGTH: f32 = 0.8;

/// When in the day and the year it is, at some place.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SolarTime {
    /// Local time of day in `[0, 1)`: 0 = midnight, 0.5 = noon.
    pub time_of_day: f64,
    /// Time of year in `[0, 1)`: 0 = northern spring equinox, 0.25 = northern summer solstice.
    pub time_of_year: f64,
}

impl SolarTime {
    /// Solar time at game time `game_time` (ticks) and longitude position `x`.
    ///
    /// Time of day shifts with longitude around the cylinder; time of year depends only on
    /// global `game_time` so crossing the X wrap seam never jumps the season by a day.
    pub fn at(game_time: f64, x: f64, shape: WorldShape) -> Self {
        let global_days = game_time / DAY_LENGTH as f64 + START_TIME_OF_DAY;
        let local_days = global_days + x / shape.circumference_blocks() as f64;
        Self {
            time_of_day: local_days.rem_euclid(1.0),
            time_of_year: (global_days / YEAR_LENGTH_DAYS + START_TIME_OF_YEAR).rem_euclid(1.0),
        }
    }

    /// The same time of day on a given day of the year (`0..YEAR_LENGTH_DAYS`, counted from the
    /// northern spring equinox).
    pub fn with_day_of_year(self, day: f64) -> Self {
        Self { time_of_year: (day / YEAR_LENGTH_DAYS).rem_euclid(1.0), ..self }
    }
}

/// Sky and sunlight for one place and time.
#[derive(Copy, Clone, Debug)]
pub struct Sky {
    /// Unit vector towards the sun (x east, y north, z up).
    pub sun_dir: Vec3,
    /// Unit vector towards the north celestial pole: the axis the sun circles around. Used to
    /// keep the square sun aligned with its path.
    pub pole: Vec3,
    /// Sine of the sun's angular radius (half the side of the square sun).
    pub sun_half_size: f32,
    /// Colour of the sun disc (reddened near the horizon; black once it has set).
    pub sun_color: Vec3,
    /// Direct sunlight colour × intensity on a surface facing the sun (zero at night).
    pub sunlight: Vec3,
    /// Light from the sky dome, falling on every surface open to the sky.
    pub ambient: Vec3,
    pub zenith: Vec3,
    pub horizon: Vec3,
    /// Extra horizon colour towards the sun at sunrise and sunset.
    pub glow: Vec3,
}

/// The sky at a solar time, at latitude position `y`.
pub fn sky(time: SolarTime, y: f64, shape: WorldShape) -> Sky {
    let latitude = shape.latitude_degrees(y);
    let sun = sun_direction(time.time_of_day, latitude, declination(time.time_of_year));
    let elevation = sun.z.clamp(-1.0, 1.0).asin().to_degrees();

    // Direct sunlight, attenuated by the air it crosses, relative to a sun at the zenith.
    let beam = transmittance(air_mass(elevation)) / transmittance(air_mass(90.0));
    let above_horizon = ((elevation + SUN_ANGULAR_RADIUS_DEGREES) / (2.0 * SUN_ANGULAR_RADIUS_DEGREES)).clamp(0.0, 1.0);
    let sunlight = beam.as_vec3() * SUN_INTENSITY * above_horizon as f32;
    // The sun as seen: the beam's colour at full brightness, gone once it has set.
    let sun_color = (beam / beam.max_element()).as_vec3() * above_horizon as f32;

    let brightness = sky_brightness(elevation) as f32;
    let day = brightness.min(1.0);
    let ambient = (DAY_AMBIENT * brightness).max(NIGHT_AMBIENT);

    // The glow near the sun at sunrise and sunset takes the colour of the reddened beam.
    let glow_color = (beam / beam.max_element()).as_vec3();
    let glow = glow_color * SUNSET_STRENGTH * (-elevation.abs() / TWILIGHT_DEPTH_DEGREES).exp() as f32;

    Sky {
        sun_dir: sun.as_vec3(),
        pole: celestial_pole(latitude).as_vec3(),
        sun_half_size: SUN_ANGULAR_RADIUS_DEGREES.to_radians().sin() as f32,
        sun_color,
        sunlight,
        ambient,
        zenith: NIGHT_ZENITH.lerp(DAY_ZENITH, day),
        horizon: NIGHT_HORIZON.lerp(DAY_HORIZON, day),
        glow,
    }
}

/// Relative length of the sun's path through the atmosphere (1 at the zenith, about 38 at the
/// horizon), by Kasten & Young's formula. Elevation in degrees, clamped at the horizon.
fn air_mass(elevation_deg: f64) -> f64 {
    let h = elevation_deg.max(0.0);
    1.0 / (h.to_radians().sin() + 0.50572 * (h + 6.07995).powf(-1.6364))
}

/// Fraction of sunlight per colour channel that crosses `air_mass` atmospheres unscattered.
fn transmittance(air_mass: f64) -> DVec3 {
    (-OPTICAL_DEPTH * air_mass).exp()
}

/// Brightness of the sky dome relative to a sun at the zenith, for a sun elevation in degrees.
///
/// Sunlight entering the atmosphere per unit of ground area is proportional to sin(elevation).
/// The scattered part of it, `1 - transmittance`, lights the sky, and on average crosses about
/// half the atmosphere again to reach the ground (`sqrt(transmittance)`). After sunset, the
/// upper atmosphere stays lit for a while (twilight).
fn sky_brightness(elevation_deg: f64) -> f64 {
    let scattered = |am: f64| {
        let t = transmittance(am);
        ((DVec3::ONE - t) * t.map(f64::sqrt)).element_sum()
    };
    if elevation_deg > 0.0 {
        let daylight =
            elevation_deg.to_radians().sin() * scattered(air_mass(elevation_deg)) / scattered(air_mass(90.0));
        TWILIGHT_BRIGHTNESS + (1.0 - TWILIGHT_BRIGHTNESS) * daylight
    } else {
        TWILIGHT_BRIGHTNESS * (elevation_deg / TWILIGHT_DEPTH_DEGREES).exp()
    }
}

/// Solar declination (degrees north of the celestial equator) at a time of year.
fn declination(time_of_year: f64) -> f64 {
    let tilt = AXIAL_TILT_DEGREES.to_radians();
    (tilt.sin() * (time_of_year * std::f64::consts::TAU).sin()).asin().to_degrees()
}

/// Direction to the sun for a local time of day, latitude and declination (degrees).
fn sun_direction(time_of_day: f64, latitude_deg: f64, declination_deg: f64) -> DVec3 {
    let hour_angle = (time_of_day - 0.5) * std::f64::consts::TAU;
    let (sh, ch) = hour_angle.sin_cos();
    let (sl, cl) = latitude_deg.to_radians().sin_cos();
    let (sd, cd) = declination_deg.to_radians().sin_cos();
    DVec3::new(-cd * sh, sd * cl - cd * ch * sl, sd * sl + cd * ch * cl).normalize()
}

/// Direction to the north celestial pole at a latitude (degrees).
fn celestial_pole(latitude_deg: f64) -> DVec3 {
    let (s, c) = latitude_deg.to_radians().sin_cos();
    DVec3::new(0.0, c, s)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EQUINOX: f64 = 0.0;
    const NORTHERN_SUMMER: f64 = 0.25;
    const NORTHERN_WINTER: f64 = 0.75;

    fn sun(time_of_day: f64, latitude: f64, time_of_year: f64) -> DVec3 {
        sun_direction(time_of_day, latitude, declination(time_of_year))
    }

    #[test]
    fn equinox_sun_path() {
        assert!((sun(0.5, 0.0, EQUINOX).z - 1.0).abs() < 1e-9, "overhead at equatorial noon");
        assert!(sun(0.25, 0.0, EQUINOX).x > 0.99, "rises due east");
        assert!(sun(0.0, 0.0, EQUINOX).z < -0.99, "below at midnight");
        let polar_noon = sun(0.5, 80.0, EQUINOX);
        assert!(polar_noon.z < 0.2 && polar_noon.y < 0.0, "low and to the south near the north pole");
    }

    #[test]
    fn seasons() {
        assert!((declination(NORTHERN_SUMMER) - AXIAL_TILT_DEGREES).abs() < 1e-9);
        assert!((declination(NORTHERN_WINTER) + AXIAL_TILT_DEGREES).abs() < 1e-9);
        // Overhead at noon on the Tropic of Cancer at the June solstice.
        assert!((sun(0.5, AXIAL_TILT_DEGREES, NORTHERN_SUMMER).z - 1.0).abs() < 1e-9);
        // Midnight sun and polar night beyond the polar circle.
        assert!(sun(0.0, 75.0, NORTHERN_SUMMER).z > 0.0);
        assert!(sun(0.5, 75.0, NORTHERN_WINTER).z < 0.0);
        // Reversed in the south.
        assert!(sun(0.0, -75.0, NORTHERN_WINTER).z > 0.0);
        // The sun circles the pole at a fixed angle: sin(elevation above the celestial
        // equator) = sin(declination), all day.
        for t in [0.1, 0.3, 0.5, 0.8] {
            for lat in [-60.0, 0.0, 45.0, 89.0] {
                let d = declination(0.2).to_radians().sin();
                assert!((sun(t, lat, 0.2).dot(celestial_pole(lat)) - d).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn local_time_and_calendar() {
        let shape = WorldShape::default();
        let c = shape.circumference_blocks() as f64;
        let t0 = SolarTime::at(0.0, 0.0, shape);
        assert!((SolarTime::at(0.0, c / 4.0, shape).time_of_day - (t0.time_of_day + 0.25)).abs() < 1e-9);
        let next_day = SolarTime::at(DAY_LENGTH as f64, 0.0, shape);
        assert!((next_day.time_of_day - t0.time_of_day).abs() < 1e-9);
        assert!((next_day.time_of_year - t0.time_of_year - 1.0 / YEAR_LENGTH_DAYS).abs() < 1e-9);
        let next_year = SolarTime::at(DAY_LENGTH as f64 * YEAR_LENGTH_DAYS, 0.0, shape);
        assert!((next_year.time_of_year - t0.time_of_year).abs() < 1e-9);
    }

    #[test]
    fn no_sunlight_at_night() {
        let shape = WorldShape::default();
        let night = sky(SolarTime { time_of_day: 0.0, time_of_year: EQUINOX }, 0.0, shape);
        assert_eq!(night.sunlight, Vec3::ZERO);
        let noon = sky(SolarTime { time_of_day: 0.5, time_of_year: EQUINOX }, 0.0, shape);
        assert!((noon.sunlight - Vec3::splat(SUN_INTENSITY)).abs().max_element() < 1e-6, "white at the zenith");
        assert!(noon.ambient.x > night.ambient.x);
    }

    #[test]
    fn atmosphere() {
        assert!((air_mass(90.0) - 1.0).abs() < 0.01);
        assert!((air_mass(0.0) - 38.0).abs() < 1.0);
        // The low sun is dimmer and redder.
        let low = transmittance(air_mass(5.0)) / transmittance(1.0);
        assert!(low.x > low.y && low.y > low.z && low.x < 1.0);
        // The sky darkens steadily towards sunset and fades through twilight.
        let b = |e: f64| sky_brightness(e);
        assert!((b(90.0) - 1.0).abs() < 1e-9);
        assert!(b(30.0) > b(10.0) && b(10.0) > b(3.0) && b(3.0) > b(0.0) && b(0.0) > b(-6.0));
        assert!(b(5.0) < 0.5, "sky at 5° is less than half as bright as at noon: {}", b(5.0));
        assert!(b(-18.0) < 0.01);
    }
}
