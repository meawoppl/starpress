//! Synthetic camera. Controller marks enter in galvo coordinates and are
//! split at the part outline and holes before the next pose takes effect.
mod paint;
use laser::{records::Stroke, sim::SharedBench};
use shared::{Bench, Bounds, Point, TagPlacement};
use tiny_skia::Pixmap;

const WIDTH: usize = 2028;
const HEIGHT: usize = 1520;
const SCALE: f64 = 1.05;
const SCRAP_MM: f64 = 100.0;

#[derive(Clone, Copy)]
struct Placement {
    centre: Point,
    half: Point,
    s: f64,
    c: f64,
}
impl Placement {
    fn new(state: Bench, half: Point) -> Self {
        let (s, c) = state.angle.sin_cos();
        Self {
            centre: state.centre,
            half,
            s,
            c,
        }
    }
    fn galvo(self, p: Point) -> Point {
        let (u, v) = ((p.x - self.half.x) * SCALE, (p.y - self.half.y) * SCALE);
        Point::new(
            self.centre.x - self.s * u - self.c * v,
            self.centre.y - self.c * u + self.s * v,
        )
    }
    fn face(self, g: Point) -> Point {
        let (a, b) = ((self.centre.x - g.x) / SCALE, (self.centre.y - g.y) / SCALE);
        Point::new(
            self.half.x + self.s * a + self.c * b,
            self.half.y + self.c * a - self.s * b,
        )
    }
}
fn lerp(a: Point, b: Point, t: f64) -> Point {
    Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
}
fn minus(a: Point, b: Point) -> Point {
    Point::new(a.x - b.x, a.y - b.y)
}
fn cross(a: Point, b: Point) -> f64 {
    a.x * b.y - a.y * b.x
}
struct Ring {
    points: Vec<Point>,
    bounds: Bounds,
}
impl Ring {
    fn edges(&self) -> impl Iterator<Item = (Point, Point)> + '_ {
        self.points
            .iter()
            .copied()
            .zip(self.points.iter().copied().cycle().skip(1))
    }
    fn contains(&self, p: Point) -> bool {
        self.bounds.contains(p)
            && self
                .edges()
                .filter(|(a, b)| {
                    (a.y > p.y) != (b.y > p.y)
                        && p.x < a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y)
                })
                .count()
                % 2
                == 1
    }
}
pub struct Scene {
    state: Bench,
    half: Point,
    bench: SharedBench,
    consumed: usize,
    face: Vec<Stroke>,
    bed: Vec<Stroke>,
    rings: Vec<Ring>,
    stickers: Vec<paint::Sticker>,
    wood: Pixmap,
    noise: Vec<i8>,
    frame: usize,
}
impl Scene {
    /// Reference paths are treated as even-odd boundaries. Supply an outline
    /// and holes, or only holes and the nominal rectangular face dimensions.
    pub fn new(
        width_mm: f64,
        height_mm: f64,
        reference: Vec<Vec<Point>>,
        stickers: Vec<TagPlacement>,
        bench: SharedBench,
    ) -> Self {
        let mut rings: Vec<_> = reference
            .into_iter()
            .filter(|v| v.len() >= 3)
            .map(|points| Ring {
                bounds: Bounds::of(points.iter().copied()).unwrap(),
                points,
            })
            .collect();
        if !rings
            .iter()
            .any(|r| r.bounds.width() >= width_mm * 0.95 && r.bounds.height() >= height_mm * 0.95)
        {
            let bounds = Bounds {
                min: Point::default(),
                max: Point::new(width_mm, height_mm),
            };
            rings.push(Ring {
                points: bounds.corners().to_vec(),
                bounds,
            });
        }
        let (state, consumed) = {
            let b = bench.lock();
            (
                Bench {
                    centre: Point::default(),
                    angle: 0.,
                    hand: false,
                    door_open: b.door_open,
                    pedal_down: b.pedal_down,
                },
                b.marks.len(),
            )
        };
        let (wood, noise) = paint::bed();
        Self {
            state,
            half: Point::new(width_mm / 2., height_mm / 2.),
            bench,
            consumed,
            face: vec![],
            bed: vec![],
            rings,
            stickers: stickers
                .into_iter()
                .filter_map(paint::Sticker::new)
                .collect(),
            wood,
            noise,
            frame: 0,
        }
    }
    /// A flat, blank plate without stickers, larger than the laser field. It lies in the
    /// middle of the bed.
    pub fn scrap(bench: SharedBench) -> Self {
        Self::new(SCRAP_MM, SCRAP_MM, vec![], vec![], bench)
    }
    /// Back under the camera after something else was. What was marked meanwhile is not on it.
    pub fn bring_back(&mut self) {
        self.consumed = self.bench.lock().marks.len();
    }
    /// Drain under the outgoing pose. Changing the part and taking the
    /// snapshot share a lock with list acceptance. Do not hold it to render.
    /// Returns where the pointer has just been, if it is on, the latest last.
    fn sync(&mut self, next: Option<Bench>) -> Vec<Point> {
        let pose = Placement::new(self.state, self.half);
        let (new, trail) = {
            let mut b = self.bench.lock();
            if b.marks.len() < self.consumed {
                self.consumed = 0
            }
            let new = b.marks[self.consumed..].to_vec();
            self.consumed = b.marks.len();
            if let Some(s) = next {
                b.door_open = s.door_open;
                b.pedal_down = s.pedal_down;
                self.state = s;
            }
            (new, b.trail.clone())
        };
        for stroke in new {
            self.deposit(stroke, pose)
        }
        trail
    }
    pub fn set(&mut self, state: Bench) {
        self.sync(Some(state));
    }
    /// Where the corners of the face appear in the picture, clockwise from its top left.
    pub fn face_corners(&self) -> [Point; 4] {
        let pose = Placement::new(self.state, self.half);
        Bounds {
            min: Point::default(),
            max: Point::new(self.half.x * 2., self.half.y * 2.),
        }
        .corners()
        .map(|p| paint::camera(pose.galvo(p)))
    }
    pub fn marks_on_face(&mut self) -> Vec<Stroke> {
        self.sync(None);
        self.face.clone()
    }
    pub fn marks_on_bed(&mut self) -> Vec<Stroke> {
        self.sync(None);
        self.bed.clone()
    }
    /// Replace only the part, preserving bed marks and the simulated list log.
    pub fn new_blank(&mut self) {
        self.sync(None);
        self.face.clear()
    }
    /// Clear both surfaces without changing the board's command history.
    pub fn clear_marks(&mut self) {
        self.new_blank();
        self.bed.clear()
    }
    fn deposit(&mut self, g: Stroke, pose: Placement) {
        let a = pose.face(g.from);
        let b = pose.face(g.to);
        let segment = Bounds::of([a, b]).unwrap();
        let mut cuts = vec![0., 1.];
        let d = minus(b, a);
        for ring in &self.rings {
            if !segment.intersects(&ring.bounds) {
                continue;
            }
            for (v, w) in ring.edges() {
                let e = minus(w, v);
                let det = cross(d, e);
                if det.abs() < 1e-12 {
                    continue;
                }
                let q = minus(v, a);
                let t = cross(q, e) / det;
                let u = cross(q, d) / det;
                if t > 0. && t < 1. && (0. ..=1.).contains(&u) {
                    cuts.push(t)
                }
            }
        }
        cuts.sort_unstable_by(f64::total_cmp);
        cuts.dedup_by(|x, y| (*x - *y).abs() < 1e-9);
        for interval in cuts.windows(2) {
            let (t, u) = (interval[0], interval[1]);
            let mid = lerp(a, b, (t + u) * 0.5);
            if self.rings.iter().filter(|r| r.contains(mid)).count() % 2 == 1 {
                self.face.push(Stroke {
                    from: lerp(a, b, t),
                    to: lerp(a, b, u),
                })
            } else {
                self.bed.push(Stroke {
                    from: lerp(g.from, g.to, t),
                    to: lerp(g.from, g.to, u),
                })
            }
        }
    }
    /// Return one full-sensor JPEG. Scene timing is driven by simulated list
    /// acceptance, so rendering can run more slowly than list submission.
    pub fn render(&mut self) -> Vec<u8> {
        let trail = self.sync(None);
        self.frame = self.frame.wrapping_add(1);
        paint::render(self, Placement::new(self.state, self.half), &trail)
    }
}
