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

/// Operator viewpoint orientation for the camera preview and Studio bed (all 8 symmetries of the square).
///
/// Forward (`base_bed -> screen_bed`):
/// 1. Rotate clockwise by `rot_quarters * 90°` around `(0, 0)` in screen space (`+x` right, `+y` down).
/// 2. Mirror horizontally (`flip_x`) and/or vertically (`flip_y`).
///
/// Both the GPU camera rectifier and the backend laser/framing compilers map through
/// [`Self::bed_to_galvo`], so changing orientation rotates/flips the live video and laser output
/// together while leaving the physical camera calibration untouched.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BedOrientation {
    /// Clockwise 90° quarter-turns (`0`, `1`, `2`, `3` → `0°`, `90°`, `180°`, `270°`).
    #[serde(default)]
    pub rot_quarters: u8,
    /// Mirror left ↔ right on screen.
    #[serde(default)]
    pub flip_x: bool,
    /// Mirror top ↔ bottom on screen.
    #[serde(default)]
    pub flip_y: bool,
}

impl BedOrientation {
    pub const fn normalized(self) -> Self {
        Self {
            rot_quarters: self.rot_quarters & 3,
            flip_x: self.flip_x,
            flip_y: self.flip_y,
        }
    }

    pub const fn degrees(self) -> u16 {
        ((self.rot_quarters & 3) as u16) * 90
    }

    pub const fn is_identity(self) -> bool {
        let n = self.normalized();
        (n.rot_quarters == 0 && !n.flip_x && !n.flip_y)
            || (n.rot_quarters == 2 && n.flip_x && n.flip_y)
    }

    pub const fn rotate_cw(self) -> Self {
        Self {
            rot_quarters: self.rot_quarters.wrapping_add(1) & 3,
            ..self
        }
    }

    pub const fn with_quarters(self, q: u8) -> Self {
        Self {
            rot_quarters: q & 3,
            ..self
        }
    }

    pub const fn toggle_flip_x(self) -> Self {
        Self {
            flip_x: !self.flip_x,
            ..self.normalized()
        }
    }

    pub const fn toggle_flip_y(self) -> Self {
        Self {
            flip_y: !self.flip_y,
            ..self.normalized()
        }
    }

    /// Maps raw sensor-aligned bed millimetres to screen-upright bed millimetres.
    pub const fn from_base_bed(self, base: Point) -> Point {
        let r = match self.rot_quarters & 3 {
            0 => base,
            1 => Point::new(-base.y, base.x),
            2 => Point::new(-base.x, -base.y),
            _ => Point::new(base.y, -base.x),
        };
        Point::new(
            if self.flip_x { -r.x } else { r.x },
            if self.flip_y { -r.y } else { r.y },
        )
    }

    /// Inverse of [`Self::from_base_bed`]: maps screen-upright bed millimetres to raw sensor-aligned bed millimetres.
    pub const fn to_base_bed(self, screen: Point) -> Point {
        let u = Point::new(
            if self.flip_x { -screen.x } else { screen.x },
            if self.flip_y { -screen.y } else { screen.y },
        );
        match self.rot_quarters & 3 {
            0 => u,
            1 => Point::new(u.y, -u.x),
            2 => Point::new(-u.x, -u.y),
            _ => Point::new(-u.y, u.x),
        }
    }

    /// Maps screen-upright bed millimetres to commanded galvo millimetres under this orientation.
    pub const fn bed_to_galvo(self, bed: Point) -> Point {
        bed_to_galvo(self.to_base_bed(bed))
    }

    /// Maps commanded galvo millimetres to screen-upright bed millimetres under this orientation.
    pub const fn galvo_to_bed(self, galvo: Point) -> Point {
        self.from_base_bed(galvo_to_bed(galvo))
    }

    /// Row-major 2×2 matrix `[m00, m01, m10, m11]` mapping screen bed mm to galvo mm:
    /// `gx = m00 * bed.x + m01 * bed.y`, `gy = m10 * bed.x + m11 * bed.y`.
    pub const fn bed_to_galvo_matrix(self) -> [f32; 4] {
        let e0 = self.bed_to_galvo(Point::new(1.0, 0.0));
        let e1 = self.bed_to_galvo(Point::new(0.0, 1.0));
        [e0.x as f32, e1.x as f32, e0.y as f32, e1.y as f32]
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

    /// Maps screen-upright bed millimetres to full-frame picture pixels under `orient`.
    pub fn bed_to_picture_oriented(&self, bed: Point, orient: BedOrientation) -> Point {
        self.to_picture(orient.bed_to_galvo(bed))
    }

    /// Maps full-frame picture pixels to screen-upright bed millimetres under `orient`.
    pub fn picture_to_bed_oriented(&self, picture: Point, orient: BedOrientation) -> Point {
        orient.galvo_to_bed(self.to_galvo(picture))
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
    fn bed_orientation_all_symmetries_round_trip_and_match_shader_matrix() {
        let cam = CameraMap::default();
        let sample = Point::new(14.25, -9.5);
        for rot_quarters in 0..4u8 {
            for flip_x in [false, true] {
                for flip_y in [false, true] {
                    let orient = BedOrientation {
                        rot_quarters,
                        flip_x,
                        flip_y,
                    };
                    assert_eq!(orient.to_base_bed(orient.from_base_bed(sample)), sample);
                    assert_eq!(orient.from_base_bed(orient.to_base_bed(sample)), sample);
                    let g = orient.bed_to_galvo(sample);
                    assert_eq!(orient.galvo_to_bed(g), sample);
                    assert!(bed_in_field(orient.to_base_bed(sample)));

                    let [m00, m01, m10, m11] = orient.bed_to_galvo_matrix();
                    let gx = f64::from(m00) * sample.x + f64::from(m01) * sample.y;
                    let gy = f64::from(m10) * sample.x + f64::from(m11) * sample.y;
                    assert!((gx - g.x).abs() < 1e-6 && (gy - g.y).abs() < 1e-6);

                    let px = cam.bed_to_picture_oriented(sample, orient);
                    let back = cam.picture_to_bed_oriented(px, orient);
                    assert!(sample.distance(back) < 1e-7);
                }
            }
        }
        // Verify 90° CW moves top of base bed (0, -10) to right of screen (+10, 0).
        let cw90 = BedOrientation::default().rotate_cw();
        assert_eq!(
            cw90.from_base_bed(Point::new(0.0, -10.0)),
            Point::new(10.0, 0.0)
        );
        assert_eq!(
            cw90.bed_to_galvo(Point::new(10.0, 0.0)),
            bed_to_galvo(Point::new(0.0, -10.0))
        );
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
