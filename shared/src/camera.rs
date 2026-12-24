//! Pure-Rust camera-to-laser calibration math, shared between the Pi backend and WASM browser.
//!
//! Coordinates:
//! - **bed**: millimetres on the work surface, origin `(0, 0)` at laser field centre,
//!   `+x` right in the picture, `+y` down in the picture (matches SVG and Figma).
//! - **galvo**: commanded millimetres in the laser field, origin at centre,
//!   `+x` up in the picture and `+y` left in the picture:
//!   `galvo = (-bed.y, -bed.x)`, `bed = (-galvo.y, -galvo.x)`.
//! - **picture**: pixels of the full 2028 × 1520 camera frame.

use crate::Point;
use serde::{Deserialize, Serialize};

pub const SENSOR_CENTRE: Point = Point::new(1014.0, 760.0);
pub const NORM_PX: f64 = 500.0;
pub const NORM_MM: f64 = 50.0;
/// Usable half-width of the calibrated 70 × 70 mm laser field.
pub const FIELD_HALF_MM: f64 = 34.5;

/// Single-plane projective + radial-distortion camera model (`r' = r * (1 + k * r^2)`).
///
/// Mirrors `vision::Calibration` so both backend and browser compute identical sub-pixel
/// projections without compiling C/AprilTag code into WebAssembly.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CameraMap {
    pub h: [f64; 8],
    pub k: f64,
    pub rms_px: f64,
    pub inliers: usize,
}

impl Default for CameraMap {
    fn default() -> Self {
        Self::from_affine([[0.3917, -4.7737, 1120.03], [-4.4121, -0.4674, 544.74]])
    }
}

/// Converts upright bed millimetres (`+x` right, `+y` down) to commanded galvo millimetres.
pub const fn bed_to_galvo(bed: Point) -> Point {
    Point::new(-bed.y, -bed.x)
}

/// Converts commanded galvo millimetres to upright bed millimetres (`+x` right, `+y` down).
pub const fn galvo_to_bed(galvo: Point) -> Point {
    Point::new(-galvo.y, -galvo.x)
}

/// Whether a point in bed millimetres lies inside the usable laser field.
pub fn bed_in_field(bed: Point) -> bool {
    bed.x.is_finite()
        && bed.y.is_finite()
        && bed.x.abs() <= FIELD_HALF_MM
        && bed.y.abs() <= FIELD_HALF_MM
}

fn normalized(p: Point) -> Point {
    Point::new(
        (p.x - SENSOR_CENTRE.x) / NORM_PX,
        (p.y - SENSOR_CENTRE.y) / NORM_PX,
    )
}

fn undistort(p: Point, k: f64) -> Point {
    let r = p.x.hypot(p.y);
    if r == 0.0 || k == 0.0 {
        return p;
    }
    let mut t = r;
    for _ in 0..12 {
        let v = k * t * t;
        if 1.0 + 3.0 * v <= 0.0 {
            return Point::new(f64::NAN, f64::NAN);
        }
        let delta = (t * (1.0 + v) - r) / (1.0 + 3.0 * v);
        t -= delta;
        if delta.abs() < 1e-12 {
            break;
        }
    }
    if (t * (1.0 + k * t * t) - r).abs() > 1e-8 {
        return Point::new(f64::NAN, f64::NAN);
    }
    Point::new(p.x * t / r, p.y * t / r)
}

impl CameraMap {
    pub fn from_affine([[a, b, c], [d, e, f]]: [[f64; 3]; 2]) -> Self {
        Self {
            h: [
                a * NORM_MM / NORM_PX,
                b * NORM_MM / NORM_PX,
                (c - SENSOR_CENTRE.x) / NORM_PX,
                d * NORM_MM / NORM_PX,
                e * NORM_MM / NORM_PX,
                (f - SENSOR_CENTRE.y) / NORM_PX,
                0.0,
                0.0,
            ],
            k: 0.0,
            rms_px: 0.0,
            inliers: 0,
        }
    }

    /// Maps commanded galvo millimetres to full-frame picture pixels (with radial distortion).
    pub fn to_picture(&self, galvo: Point) -> Point {
        let [a, b, c, d, e, f, g, h] = self.h;
        let (x, y) = (galvo.x / NORM_MM, galvo.y / NORM_MM);
        let z = 1.0 + g * x + h * y;
        let (u, v) = ((a * x + b * y + c) / z, (d * x + e * y + f) / z);
        let s = NORM_PX * (1.0 + self.k * (u * u + v * v));
        Point::new(SENSOR_CENTRE.x + s * u, SENSOR_CENTRE.y + s * v)
    }

    /// Maps full-frame picture pixels to commanded galvo millimetres.
    /// Returns non-finite coordinates outside the invertible radial domain.
    pub fn to_galvo(&self, picture: Point) -> Point {
        let [a, b, c, d, e, f, g, h] = self.h;
        let Point { x: u, y: v } = undistort(normalized(picture), self.k);
        let (a, b, d, e) = (a - g * u, b - h * u, d - g * v, e - h * v);
        let s = NORM_MM / (a * e - b * d);
        Point::new(
            s * ((u - c) * e - (v - f) * b),
            s * ((v - f) * a - (u - c) * d),
        )
    }

    /// Maps upright bed millimetres to full-frame picture pixels.
    pub fn bed_to_picture(&self, bed: Point) -> Point {
        self.to_picture(bed_to_galvo(bed))
    }

    /// Maps full-frame picture pixels to upright bed millimetres.
    pub fn picture_to_bed(&self, picture: Point) -> Point {
        galvo_to_bed(self.to_galvo(picture))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bed_galvo_round_trip_and_orientation() {
        let bed = Point::new(12.5, -7.25);
        let g = bed_to_galvo(bed);
        assert_eq!(g, Point::new(7.25, -12.5));
        assert_eq!(galvo_to_bed(g), bed);
    }

    #[test]
    fn camera_map_round_trips_with_radial_distortion() {
        let mut h = CameraMap::default().h;
        h[6] = 0.02;
        h[7] = -0.015;
        let cam = CameraMap {
            h,
            k: -0.045,
            ..Default::default()
        };
        for (x, y) in [(0.0, 0.0), (25.0, -30.0), (-34.5, 34.5), (45.0, 20.0)] {
            let bed = Point::new(x, y);
            let px = cam.bed_to_picture(bed);
            let back = cam.picture_to_bed(px);
            assert!(
                bed.distance(back) < 1e-7,
                "bed={bed:?} -> px={px:?} -> back={back:?}"
            );
        }
    }
}
