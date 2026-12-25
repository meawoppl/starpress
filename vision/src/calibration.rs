mod refine;
use super::finite;
use serde::{Deserialize, Serialize};
use shared::Point;

const CENTRE: Point = Point::new(1014., 760.);
const PX: f64 = 500.;
const MM: f64 = 50.;
/// One plane, 2028×1520 sensor. H maps normalized galvo to ideal picture.
/// Distorted radius is r*(1+k*r²) about the fixed sensor centre.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Calibration {
    h: [f64; 8],
    k: f64,
    pub rms_px: f64,
    pub inliers: usize,
}
impl Default for Calibration {
    fn default() -> Self {
        Self::from_affine([[0.3917, -4.7737, 1120.03], [-4.4121, -0.4674, 544.74]])
    }
}
fn normalized(p: Point) -> Point {
    Point::new((p.x - CENTRE.x) / PX, (p.y - CENTRE.y) / PX)
}
fn undistort(p: Point, k: f64) -> Point {
    let r = p.x.hypot(p.y);
    if r == 0. || k == 0. {
        return p;
    }
    let mut t = r;
    for _ in 0..12 {
        let v = k * t * t;
        if 1. + 3. * v <= 0. {
            return Point::new(f64::NAN, f64::NAN);
        }
        let delta = (t * (1. + v) - r) / (1. + 3. * v);
        t -= delta;
        if delta.abs() < 1e-12 {
            break;
        }
    }
    if (t * (1. + k * t * t) - r).abs() > 1e-8 {
        return Point::new(f64::NAN, f64::NAN);
    }
    Point::new(p.x * t / r, p.y * t / r)
}
type Pair = (Point, Point);
impl Calibration {
    pub fn from_affine([[a, b, c], [d, e, f]]: [[f64; 3]; 2]) -> Self {
        Self {
            h: [
                a * MM / PX,
                b * MM / PX,
                (c - CENTRE.x) / PX,
                d * MM / PX,
                e * MM / PX,
                (f - CENTRE.y) / PX,
                0.,
                0.,
            ],
            k: 0.,
            rms_px: 0.,
            inliers: 0,
        }
    }
    pub fn as_camera_map(&self) -> shared::CameraMap {
        shared::CameraMap {
            h: self.h,
            k: self.k,
            rms_px: self.rms_px,
            inliers: self.inliers,
        }
    }

    pub fn to_picture(&self, p: Point) -> Point {
        let [a, b, c, d, e, f, g, h] = self.h;
        let (x, y) = (p.x / MM, p.y / MM);
        let z = 1. + g * x + h * y;
        let (u, v) = ((a * x + b * y + c) / z, (d * x + e * y + f) / z);
        let s = PX * (1. + self.k * (u * u + v * v));
        Point::new(CENTRE.x + s * u, CENTRE.y + s * v)
    }
    /// Returns non-finite coordinates outside the invertible radial domain.
    pub fn to_galvo(&self, p: Point) -> Point {
        let [a, b, c, d, e, f, g, h] = self.h;
        let Point { x: u, y: v } = undistort(normalized(p), self.k);
        let (a, b, d, e) = (a - g * u, b - h * u, d - g * v, e - h * v);
        let s = MM / (a * e - b * d);
        Point::new(
            s * ((u - c) * e - (v - f) * b),
            s * ((v - f) * a - (u - c) * d),
        )
    }
    fn squared(&self, (p, q): Pair) -> f64 {
        self.to_picture(p).distance(q).powi(2)
    }
    fn estimate(points: &[Pair], k: f64) -> Option<Self> {
        // Small normalized least squares system with partial pivoting.
        let mut m = [[0.; 9]; 8];
        for &(p, q) in points {
            let (x, y) = (p.x / MM, p.y / MM);
            let Point { x: u, y: v } = undistort(normalized(q), k);
            for row in [
                [x, y, 1., 0., 0., 0., -u * x, -u * y, u],
                [0., 0., 0., x, y, 1., -v * x, -v * y, v],
            ] {
                for i in 0..8 {
                    for j in 0..9 {
                        m[i][j] += row[i] * row[j]
                    }
                }
            }
        }
        for i in 0..8 {
            let pivot = (i..8).max_by(|&a, &b| m[a][i].abs().total_cmp(&m[b][i].abs()))?;
            m.swap(i, pivot);
            let div = m[i][i];
            if !div.is_finite() || div.abs() < 1e-11 {
                return None;
            }
            for x in &mut m[i][i..] {
                *x /= div;
            }
            let pivot = m[i];
            for (r, row) in m.iter_mut().enumerate() {
                if r != i {
                    let v = row[i];
                    for (x, y) in row[i..].iter_mut().zip(&pivot[i..]) {
                        *x -= v * y;
                    }
                }
            }
        }
        let mut fit = Self {
            h: m.map(|r| r[8]),
            k,
            rms_px: 0.,
            inliers: points.len(),
        };
        fit.rms_px =
            (points.iter().map(|&p| fit.squared(p)).sum::<f64>() / points.len() as f64).sqrt();
        (fit.rms_px.is_finite()
            && points
                .iter()
                .all(|&(p, _)| fit.to_galvo(fit.to_picture(p)).distance(p) < 1e-5))
        .then_some(fit)
    }
    /// At least eight nondegenerate pairs. Deterministic minimal samples
    /// seed consensus, then optimize radial distortion and refit inliers.
    pub fn fit(points: &[Pair]) -> Option<Self> {
        Self::fit_with_thresholds(points, &[2.5, 1.5, 1.0, 1.0])
    }

    /// Fits a calibration from red-pointer sightings, trying strict sub-pixel tolerances first
    /// and falling back to slightly wider inlier gates for speckle on rough surfaces.
    pub fn fit_pointer(points: &[Pair]) -> Option<Self> {
        Self::fit(points).or_else(|| {
            Self::fit_with_thresholds(points, &[5.0, 3.5, 2.5, 2.0]).filter(|cal| cal.rms_px <= 3.0)
        })
    }

    fn fit_with_thresholds(points: &[Pair], thresholds: &[f64]) -> Option<Self> {
        if points.len() < 8 || points.iter().any(|&(a, b)| !finite(a) || !finite(b)) {
            return None;
        }
        let mut seed = 1701_u64;
        let mut best = None;
        let mut loss = f64::INFINITY;
        for _ in 0..192 {
            let sample: [Pair; 4] = std::array::from_fn(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                points[(seed >> 32) as usize % points.len()]
            });
            for k in [-0.06, -0.03, 0., 0.03, 0.06] {
                if let Some(f) = Self::estimate(&sample, k) {
                    let score = points.iter().map(|&p| f.squared(p).min(9.)).sum::<f64>();
                    if score < loss {
                        loss = score;
                        best = Some(f)
                    }
                }
            }
        }
        let mut f = best?;
        for &threshold in thresholds {
            let good: Vec<_> = points
                .iter()
                .copied()
                .filter(|&p| f.squared(p) < threshold * threshold)
                .collect();
            if good.len() < 8 || good.len() * 2 <= points.len() {
                return None;
            }
            let mut centre = 0.;
            let mut step = 0.01;
            for _ in 0..6 {
                f = (-10..=10)
                    .filter_map(|i| Self::estimate(&good, centre + i as f64 * step))
                    .min_by(|a, b| a.rms_px.total_cmp(&b.rms_px))?;
                centre = f.k;
                step *= 0.1;
            }
        }
        Some(f)
    }
}
