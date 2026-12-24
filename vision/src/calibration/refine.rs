//! Eliminate unknown layout and poses by fitting the rigid transform
//! between each pair of overlapping views. No tag sizes are assumed.
//! Grid correspondences fix scale, orientation and origin.
use super::{Calibration, Pair};
use crate::tracking::unique;
use shared::{Point, TagSeen};

type Overlap = Vec<Pair>;
fn common(a: &[TagSeen], b: &[TagSeen]) -> Overlap {
    let mut pts = vec![];
    for t in unique(a) {
        if let Some(s) = unique(b).find(|s| s.id == t.id) {
            pts.extend(t.corners.into_iter().zip(s.corners));
        }
    }
    pts
}
fn average(p: &[Pair]) -> Pair {
    let mut a = Point::default();
    let mut b = Point::default();
    let n = p.len() as f64;
    for (x, y) in p {
        a.x += x.x / n;
        a.y += x.y / n;
        b.x += y.x / n;
        b.y += y.y / n
    }
    (a, b)
}
fn relative(a: Point, b: Point) -> Point {
    Point::new(a.x - b.x, a.y - b.y)
}

fn residuals(cal: &Calibration, grid: &[Pair], overlaps: &[Overlap], weight: f64) -> Vec<f64> {
    let mut r = Vec::new();
    for &(p, q) in grid {
        let e = relative(cal.to_picture(p), q);
        r.extend([e.x, e.y]);
    }
    for overlap in overlaps {
        let samples: Vec<Pair> = overlap
            .iter()
            .map(|&(a, b)| (cal.to_galvo(a), cal.to_galvo(b)))
            .collect();
        let (a, b) = average(&samples);
        let (mut dot, mut cross) = (0., 0.);
        for &(x, y) in &samples {
            let u = relative(x, a);
            let v = relative(y, b);
            dot += u.x * v.x + u.y * v.y;
            cross += u.x * v.y - u.y * v.x;
        }
        let (s, c) = cross.atan2(dot).sin_cos();
        for (x, y) in samples {
            let u = relative(x, a);
            let v = relative(y, b);
            r.extend([
                weight * (c * u.x - s * u.y - v.x),
                weight * (s * u.x + c * u.y - v.y),
            ]);
        }
    }
    r
}
fn cost(r: &[f64]) -> f64 {
    r.iter().map(|v| v * v).sum()
}
fn shift(c: &Calibration, delta: [f64; 9]) -> Calibration {
    let mut next = c.clone();
    for (h, d) in next.h.iter_mut().zip(delta) {
        *h += d
    }
    next.k += delta[8];
    next
}
// Solve the damped normal equations for the eight planar parameters
// and the single radial coefficient. Derivatives include the refit of
// all relative rotations, so translation and orientation are free.
fn optimize(
    mut cal: Calibration,
    errors: impl Fn(&Calibration) -> Vec<f64>,
) -> Option<Calibration> {
    let mut r = errors(&cal);
    if !cost(&r).is_finite() {
        return None;
    }
    let mut damping = 1e-4;
    for _ in 0..24 {
        let jac: [Vec<f64>; 9] = std::array::from_fn(|i| {
            let mut d = [0.; 9];
            d[i] = 1e-7;
            errors(&shift(&cal, d))
                .iter()
                .zip(&r)
                .map(|(a, b)| (a - b) / d[i])
                .collect()
        });
        let dot = |x: &[f64], y: &[f64]| x.iter().zip(y).map(|(a, b)| a * b).sum::<f64>();
        let mut normal = [[0.; 10]; 9];
        for i in 0..9 {
            for j in 0..9 {
                normal[i][j] = dot(&jac[i], &jac[j])
            }
            normal[i][i] *= 1. + damping;
            normal[i][9] = -dot(&jac[i], &r);
        }
        for i in 0..9 {
            let diag = normal[i][i];
            if !diag.is_finite() || diag <= 1e-10 {
                return None;
            }
            for val in &mut normal[i][i..] {
                *val /= diag
            }
            let pivot = normal[i];
            for (j, row) in normal.iter_mut().enumerate() {
                if i == j {
                    continue;
                }
                let scale = row[i];
                for (v, k) in row[i..].iter_mut().zip(&pivot[i..]) {
                    *v -= scale * k
                }
            }
        }
        let delta = normal.map(|row| row[9]);
        let next = shift(&cal, delta);
        let err = errors(&next);
        if cost(&err) < cost(&r) {
            cal = next;
            r = err;
            damping = (damping * 0.25).max(1e-10);
        } else {
            damping *= 10.
        }
        if cost(&delta) < 1e-20 {
            break;
        }
    }
    Some(cal)
}

impl Calibration {
    /// Quick acquisition hint. Two common IDs, and at least 55 px RMS
    /// displacement from every comparable saved view.
    pub fn adds_view(existing: &[Vec<TagSeen>], candidate: &[TagSeen]) -> bool {
        if unique(candidate).count() < 2 {
            return false;
        }
        let mut linked = existing.is_empty();
        for prior in existing {
            let pairs = common(prior, candidate);
            if pairs.len() < 8 {
                continue;
            }
            linked = true;
            let mean = pairs
                .iter()
                .map(|(a, b)| a.distance(*b).powi(2))
                .sum::<f64>()
                / pairs.len() as f64;
            if mean < 55. * 55. {
                return false;
            }
        }
        linked
    }
    /// Multiple views of one rigid plane. Each accepted view must share at
    /// least two tags with another view. rms_px is the grid residual only.
    pub fn refine(grid: &[Pair], sightings: &[Vec<TagSeen>]) -> Option<Self> {
        let initial = Self::fit(grid)?;
        let good: Vec<_> = grid
            .iter()
            .copied()
            .filter(|&p| initial.squared(p) < 1.)
            .collect();
        let mut views = vec![];
        for v in sightings {
            if Self::adds_view(&views, v) {
                views.push(v.clone())
            }
        }
        if views.len() < 3 {
            return None;
        }
        let mut overlaps = vec![];
        for (i, a) in views.iter().enumerate() {
            for b in &views[..i] {
                let pairs = common(a, b);
                if pairs.len() >= 8 {
                    overlaps.push(pairs)
                }
            }
        }
        // Each view enters several pairs. Normalize the approximate pixels/mm
        // factor to avoid drowning the grid as more views arrive.
        let weight = 4.6 / (views.len() as f64).sqrt();
        let errors = |c: &Calibration| residuals(c, &good, &overlaps, weight);
        let mut fit = optimize(initial.clone(), errors)?;
        fit.inliers = good.len();
        fit.rms_px = (good.iter().map(|&p| fit.squared(p)).sum::<f64>() / good.len() as f64).sqrt();
        let residual = errors(&fit);
        let rigid = &residual[2 * good.len()..];
        let mismatch = (2. * cost(rigid) / rigid.len() as f64).sqrt() / weight;
        (fit.rms_px < initial.rms_px + 0.1 && mismatch < 0.35).then_some(fit)
    }
}
