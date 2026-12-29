use crate::{finite, Frame};
use shared::{homography, project, Point};
const N: usize = 100;
/// Samples along each side of a cell.
const FINE: usize = 3;
const OUTSIDE: i16 = -1;
/// Comparing fewer cells than this says nothing about the rest.
const FEWEST: usize = N * N / 10;
const FEWEST_NEARBY: usize = 30;
const MIN_VISIBLE: f64 = 0.60;
/// Fractions of changed sample locations. This is a visual heuristic.
/// A uniform cover and an exposure change can look identical.
#[derive(Clone, Copy, Debug)]
pub struct Activity {
    pub activity: f64,
    pub obstructed: f64,
    /// Current fraction of the fixed face sample grid in the picture.
    pub visible_fraction: f64,
    /// Fraction of the full face observed in both this view and the reference.
    pub reference_overlap: f64,
    /// Like `obstructed`, but only within the region of interest, where something small
    /// matters.
    pub nearby: f64,
    /// Fraction of the region of interest observed in both this view and the reference.
    pub nearby_overlap: f64,
    pub valid: bool,
}
/// Some of the places on the watched polygon.
#[derive(Clone, Debug, PartialEq)]
pub struct Cells(Vec<bool>);
impl Default for Cells {
    fn default() -> Self {
        Self(vec![false; N * N])
    }
}
impl Cells {
    /// The places for which `inside` holds, in the coordinates [`Cells::add`] uses.
    pub fn of(inside: impl Fn(Point) -> bool) -> Self {
        let middle = |i: usize| (i as f64 + 0.5) / N as f64;
        let cell = |i: usize| inside(Point::new(middle(i % N), middle(i / N)));
        Self((0..N * N).map(cell).collect())
    }
    /// Adds lines in the polygon's own coordinates, 0 to 1 from its first corner to the
    /// second and to the fourth. Neighbouring cells count too, since marks spill over.
    pub fn add(&mut self, lines: &[(Point, Point)]) {
        self.add_wide(lines, 1);
    }
    /// Adds lines dilated by `radius` grid cells (e.g. a halo around the red framing pointer).
    pub fn add_wide(&mut self, lines: &[(Point, Point)], radius: i64) {
        let r = radius.max(0);
        let near = |v: f64| {
            let at = (v * N as f64).floor() as i64;
            (at - r..=at + r).filter(|v| (0..N as i64).contains(v))
        };
        for &(a, b) in lines {
            let steps = (a.distance(b) * 2. * N as f64).ceil().max(1.);
            for k in 0..=steps as usize {
                let t = k as f64 / steps;
                for j in near(a.y + (b.y - a.y) * t) {
                    for i in near(a.x + (b.x - a.x) * t) {
                        self.0[j as usize * N + i as usize] = true;
                    }
                }
            }
        }
    }
}
#[derive(Default)]
pub struct Motion {
    reference: Vec<i16>,
    previous: Vec<i16>,
    marks: Option<Cells>,
    ignore: Option<Cells>,
    region: Option<Cells>,
}
/// Average brightness of each cell of a grid laid over the face. Averaging matters:
/// single pixels would hit or miss thin marks depending on how the part is turned.
fn sample(f: Frame, quad: &[Point; 4]) -> Option<Vec<i16>> {
    for i in 0..4 {
        let (a, b, c) = (quad[i], quad[(i + 1) % 4], quad[(i + 2) % 4]);
        if !finite(a)
            || a.distance(b) < 12.
            || (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x) <= 0.
        {
            return None;
        }
    }
    let unit = [(0., 0.), (1., 0.), (1., 1.), (0., 1.)].map(|(x, y)| Point::new(x, y));
    let map = homography(unit, *quad)?;
    let at = |i: usize, k: usize| (i as f64 + (k as f64 + 0.5) / FINE as f64) / N as f64;
    let mut values = Vec::with_capacity(N * N);
    for j in 0..N {
        for i in 0..N {
            let fine = (0..FINE * FINE)
                .map(|k| f.sample(project(&map, Point::new(at(i, k % FINE), at(j, k / FINE)))));
            let sum: Option<f64> = fine.sum();
            values.push(sum.map_or(OUTSIDE, |s| (s / (FINE * FINE) as f64).round() as i16));
        }
    }
    Some(values)
}
fn coverage(samples: &[i16]) -> f64 {
    samples.iter().filter(|&&v| v != OUTSIDE).count() as f64 / (N * N) as f64
}
/// Darkest and brightest known value in the cells around one. Edges of marks may land in
/// the next cell when the part turns.
fn around(samples: &[i16], at: usize) -> (i16, i16) {
    let near = |v: usize| v.saturating_sub(1)..=(v + 1).min(N - 1);
    near(at / N)
        .flat_map(|j| near(at % N).map(move |i| samples[j * N + i]))
        .filter(|&v| v != OUTSIDE)
        .fold((i16::MAX, i16::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)))
}
/// Cells that can be compared because they are known in both views.
// A newly visible face location has no baseline. Never learn its
// current appearance automatically, since that may include a hand.
fn known(a: &[i16], b: &[i16]) -> Vec<usize> {
    (0..a.len())
        .filter(|&i| a[i] != OUTSIDE && b[i] != OUTSIDE)
        .collect()
}
/// Typical brightness change, as far as the light may explain it.
fn drift(a: &[i16], b: &[i16], cells: &[usize]) -> i16 {
    let mut diffs: Vec<i16> = cells.iter().map(|&i| a[i] - b[i]).collect();
    let middle = diffs.len() / 2;
    (*diffs.select_nth_unstable(middle).1).clamp(-20, 20)
}
/// Fraction of these cells that changed. Too few to compare count as all changed.
fn changed(a: &[i16], b: &[i16], cells: &[usize], drift: i16, fewest: usize) -> f64 {
    let n = cells.len();
    if n < fewest {
        return 1.;
    }
    let differs = |&&i: &&usize| {
        let (lo, hi) = around(b, i);
        let v = a[i] - drift;
        v < lo - 24 || v > hi + 24
    };
    let count = cells.iter().filter(differs).count();
    // A few cells always differ along edges and in noise.
    count.saturating_sub(12.min(n / 100)) as f64 / n as f64
}
impl Motion {
    /// Marks made since the reference, which are not obstructions. Movement from frame to
    /// frame is still noticed there.
    pub fn set_marks(&mut self, marks: Option<Cells>) {
        self.marks = marks;
    }
    /// Cells currently illuminated by the red framing pointer, ignored for both frame-to-frame
    /// activity and reference obstruction checks.
    pub fn set_ignore(&mut self, ignore: Option<Cells>) {
        self.ignore = ignore;
    }
    /// Where the laser can reach. Everywhere when missing.
    pub fn set_region(&mut self, region: Option<Cells>) {
        self.region = region;
    }
    /// Takes the marks into the reference as they looked in the last frame. Everything
    /// else in the reference stays, so nothing new can slip in with them.
    pub fn accept_marks(&mut self) {
        let Some(marks) = self.marks.take() else {
            return;
        };
        for ((old, &new), &marked) in self.reference.iter_mut().zip(&self.previous).zip(&marks.0) {
            if marked && *old != OUTSIDE && new != OUTSIDE {
                *old = new;
            }
        }
    }
    /// Capture a known clear region with at least 60% in view. The tracked polygon can
    /// move with the part. Use a consistent corner order and footprint.
    pub fn capture_reference(
        &mut self,
        luma: &[u8],
        w: usize,
        h: usize,
        stride: usize,
        polygon: &[Point; 4],
    ) -> bool {
        let Some(current) = Frame::new(luma, w, h, stride).and_then(|f| sample(f, polygon)) else {
            *self = Self::default();
            return false;
        };
        if coverage(&current) < MIN_VISIBLE {
            *self = Self::default();
            return false;
        }
        self.previous = current.clone();
        self.reference = current;
        true
    }
    /// Missing reference or invalid samples report maximum uncertainty.
    pub fn update(
        &mut self,
        luma: &[u8],
        w: usize,
        h: usize,
        stride: usize,
        polygon: &[Point; 4],
    ) -> Activity {
        let mut result = Activity {
            valid: false,
            activity: 1.,
            obstructed: 1.,
            visible_fraction: 0.,
            reference_overlap: 0.,
            nearby: 1.,
            nearby_overlap: 0.,
        };
        let Some(current) = Frame::new(luma, w, h, stride).and_then(|f| sample(f, polygon)) else {
            return result;
        };
        result.visible_fraction = coverage(&current);
        if result.visible_fraction < MIN_VISIBLE || self.reference.is_empty() {
            return result;
        }
        // Two >=60% masks must have at least 20% of the face in common.
        // The score denominator is the actual overlap, not the full image.
        let mut cells = known(&current, &self.previous);
        cells.retain(|&i| self.ignore.as_ref().is_none_or(|m| !m.0[i]));
        if cells.len() >= FEWEST {
            let light = drift(&current, &self.previous, &cells);
            result.activity = changed(&current, &self.previous, &cells, light, FEWEST);
        }
        cells = known(&current, &self.reference);
        result.reference_overlap = cells.len() as f64 / (N * N) as f64;
        let nearby = |i: &usize| self.region.as_ref().is_none_or(|r| r.0[*i]);
        let region = (0..N * N).filter(nearby).count().max(1);
        result.nearby_overlap = cells.iter().filter(|i| nearby(i)).count() as f64 / region as f64;
        cells.retain(|&i| {
            self.marks.as_ref().is_none_or(|m| !m.0[i])
                && self.ignore.as_ref().is_none_or(|m| !m.0[i])
        });
        if cells.len() >= FEWEST {
            let light = drift(&current, &self.reference, &cells);
            let part =
                |cells: &[usize], fewest| changed(&current, &self.reference, cells, light, fewest);
            result.obstructed = part(&cells, FEWEST);
            cells.retain(nearby);
            result.nearby = part(&cells, FEWEST_NEARBY);
        }
        result.valid = true;
        self.previous = current;
        result
    }
}
