//! A design being transferred: what is marked, what is left and in which shots.

use crate::geometry::{hull, in_field, Piece};
use art::{Design, Item};
use serde::{Deserialize, Serialize};
use shared::{
    Art, ArtItem, Bounds, DesignInfo, Point, Shot, ShotKind, ShotStatus, TagMap, TagPlacement,
};
use std::fmt::Write;
use std::time::{SystemTime, UNIX_EPOCH};
use vision::Fit;

/// Sticker edge and a little air around a tag's black square.
const TAG_MARGIN: f64 = 2.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum State {
    Left,
    Done,
    Skipped,
    Interrupted,
}

/// The part of a job worth keeping when the power goes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Saved {
    pub design: String,
    /// Changes when the artwork does, however little.
    fingerprint: u64,
    states: Vec<State>,
    past: Vec<Past>,
    next_id: u64,
    pub tags: TagMap,
    /// Pieces handed to the laser. Only left over here if the service died meanwhile.
    pub firing: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Past {
    id: u64,
    status: ShotStatus,
    items: Vec<usize>,
}

pub struct Job {
    pub design: Design,
    hulls: Vec<Vec<Point>>,
    seconds: Vec<f64>,
    covered: Vec<bool>,
    pub saved: Saved,
    waiting: Vec<(u64, Vec<usize>)>,
    chosen: Option<u64>,
    cut_short: bool,
}

fn path(rings: &[Vec<Point>]) -> String {
    let mut out = String::new();
    for ring in rings {
        for (i, p) in ring.iter().enumerate() {
            let _ = write!(
                out,
                "{}{:.2} {:.2}",
                if i == 0 { 'M' } else { 'L' },
                p.x,
                p.y
            );
        }
        out.push('Z');
    }
    out
}

/// The part of a ring inside a box, one edge at a time.
fn clip(ring: &[Point], to: &Bounds) -> Vec<Point> {
    let mut ring = ring.to_vec();
    let edges: [&dyn Fn(Point) -> f64; 4] = [
        &|p| p.x - to.min.x,
        &|p| to.max.x - p.x,
        &|p| p.y - to.min.y,
        &|p| to.max.y - p.y,
    ];
    for inside in edges {
        let mut kept = Vec::new();
        for (i, &b) in ring.iter().enumerate() {
            let a = ring[(i + ring.len() - 1) % ring.len()];
            let (da, db) = (inside(a), inside(b));
            if (da >= 0.0) != (db >= 0.0) {
                let t = da / (da - db);
                kept.push(Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t));
            }
            if db >= 0.0 {
                kept.push(b);
            }
        }
        ring = kept;
    }
    ring
}

/// FNV-1a over every coordinate that gets marked and how they are grouped into pieces.
fn fingerprint(design: &Design) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut add = |value: u64| {
        for b in value.to_le_bytes() {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    let mut points = |points: &[Point]| {
        add(points.len() as u64);
        for p in points {
            add(p.x.to_bits());
            add(p.y.to_bits());
        }
    };
    points(&[Point::new(design.width, design.height)]);
    for item in &design.items {
        points(&item.clip.map_or(Vec::new(), |c| c.corners().to_vec()));
        for shape in &item.shapes {
            // Lengths no real ring has separate the shapes and tell the fill rule.
            points(&[Point::default(); 2][..1 + usize::from(shape.even_odd)]);
            shape.rings.iter().for_each(|ring| points(ring));
        }
        points(&[]);
    }
    hash
}

/// Shot numbers of one job never come up in another, so a late click cannot hit the
/// wrong job. Counting from the clock does that without keeping anything.
fn first_id() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(1, |t| t.as_micros() as u64)
}

fn tag_box(tag: &TagPlacement) -> Option<Bounds> {
    Bounds::of(tag.corners).map(|b| b.grow(TAG_MARGIN))
}

impl Job {
    pub fn new(design: Design) -> Self {
        let saved = Saved {
            design: design.name.clone(),
            fingerprint: fingerprint(&design),
            states: vec![State::Left; design.items.len()],
            past: Vec::new(),
            next_id: first_id(),
            tags: TagMap::default(),
            firing: Vec::new(),
        };
        Self::build(design, saved)
    }

    /// Continues a saved job, unless the design has changed since. Pieces that were with
    /// the laser when the service died may be partly marked, so they are set aside.
    pub fn resume(design: Design, saved: Saved) -> Option<Self> {
        let n = design.items.len();
        let same = saved.fingerprint == fingerprint(&design)
            && saved.states.len() == n
            && saved.past.iter().flat_map(|p| &p.items).all(|&i| i < n)
            && saved.firing.iter().all(|&i| i < n);
        same.then(|| {
            let mut job = Self::build(design, saved);
            let firing = std::mem::take(&mut job.saved.firing);
            job.cut_short = !firing.is_empty();
            job.marked(Vec::new(), firing);
            job
        })
    }

    /// Whether resuming found a shot that never finished.
    pub fn was_cut_short(&self) -> bool {
        self.cut_short
    }

    fn build(design: Design, saved: Saved) -> Self {
        let outline = |i: &Item| match i.clip {
            Some(clip) => clip.corners().to_vec(),
            None => hull(i.shapes.iter().flat_map(|s| &s.rings).flatten().copied()),
        };
        let mut job = Self {
            hulls: design.items.iter().map(outline).collect(),
            seconds: design.items.iter().map(art::hatch::seconds).collect(),
            covered: Vec::new(),
            design,
            saved,
            waiting: Vec::new(),
            chosen: None,
            cut_short: false,
        };
        job.replan();
        job
    }

    fn replan(&mut self) {
        let boxes: Vec<Bounds> = self.saved.tags.tags.iter().filter_map(tag_box).collect();
        self.covered = self
            .design
            .items
            .iter()
            .map(|i| boxes.iter().any(|b| b.intersects(&i.bounds)))
            .collect();
        let left: Vec<usize> = (0..self.design.items.len())
            .filter(|&i| self.open(i))
            .collect();
        self.waiting = art::plan::plan(&self.design.items, &left)
            .into_iter()
            .map(|p| {
                self.saved.next_id += 1;
                (self.saved.next_id - 1, p.items)
            })
            .collect();
        self.chosen = None;
    }

    fn open(&self, item: usize) -> bool {
        self.saved.states[item] == State::Left && !self.covered[item]
    }

    pub fn learned(&mut self, tags: TagMap) {
        self.saved.tags = tags;
        self.replan();
    }

    pub fn finished(&self) -> bool {
        self.waiting.is_empty()
    }

    /// Whether the part carries any marks yet.
    pub fn begun(&self) -> bool {
        let marked = |s: &State| matches!(s, State::Done | State::Interrupted);
        self.saved.states.iter().any(marked)
    }

    fn current(&self) -> Option<&(u64, Vec<usize>)> {
        self.waiting
            .iter()
            .find(|w| Some(w.0) == self.chosen)
            .or(self.waiting.first())
    }

    pub fn current_id(&self) -> Option<u64> {
        self.current().map(|w| w.0)
    }

    pub fn select(&mut self, shot: u64) {
        if self.waiting.iter().any(|w| w.0 == shot) {
            self.chosen = Some(shot);
        }
    }

    pub fn skip(&mut self, shot: u64) {
        if let Some(at) = self.waiting.iter().position(|w| w.0 == shot) {
            let (id, items) = self.waiting.remove(at);
            self.record(id, items, ShotStatus::Skipped);
        }
    }

    pub fn redo(&mut self, shot: u64) {
        if let Some(at) = self.saved.past.iter().position(|p| p.id == shot) {
            for i in self.saved.past.remove(at).items {
                self.saved.states[i] = State::Left;
            }
            self.replan();
        }
    }

    fn record(&mut self, id: u64, items: Vec<usize>, status: ShotStatus) {
        let state = match status {
            ShotStatus::Waiting => State::Left,
            ShotStatus::Done => State::Done,
            ShotStatus::Skipped => State::Skipped,
            ShotStatus::Interrupted => State::Interrupted,
        };
        if items.is_empty() {
            return;
        }
        for &i in &items {
            self.saved.states[i] = state;
        }
        self.saved.past.push(Past { id, status, items });
    }

    /// Books a run: pieces finished, and pieces it may have cut short.
    pub fn marked(&mut self, done: Vec<usize>, interrupted: Vec<usize>) {
        self.saved.firing.clear();
        let id = self.current_id().unwrap_or(self.saved.next_id);
        self.record(id, done, ShotStatus::Done);
        let id = self.saved.next_id;
        self.saved.next_id += 1;
        self.record(id, interrupted, ShotStatus::Interrupted);
        self.replan();
    }

    pub fn pieces(&self) -> Vec<Piece<'_>> {
        self.current()
            .iter()
            .flat_map(|w| &w.1)
            .map(|&i| Piece {
                hull: &self.hulls[i],
                graphic: self.design.items[i].kind == ShotKind::Graphic,
            })
            .collect()
    }

    /// Every unmarked piece that lies wholly in the field.
    pub fn reachable(&self, fit: &Fit) -> Vec<usize> {
        (0..self.hulls.len())
            .filter(|&i| self.open(i) && self.hulls[i].iter().all(|&p| in_field(fit.to_galvo(p))))
            .collect()
    }

    /// Convex outline around the given pieces.
    pub fn outline(&self, items: &[u32]) -> Vec<Point> {
        hull(items.iter().flat_map(|&i| &self.hulls[i as usize]).copied())
    }

    fn extent(&self, items: &[usize]) -> Option<Bounds> {
        Bounds::of(
            items
                .iter()
                .flat_map(|&i| self.design.items[i].bounds.corners()),
        )
    }

    pub fn face(&self) -> [Point; 4] {
        Bounds {
            min: Point::default(),
            max: Point::new(self.design.width, self.design.height),
        }
        .corners()
    }

    pub fn describe(&self) -> shared::Job {
        let shot = |id, status, items: &[usize]| {
            let bounds = self.extent(items)?;
            Some(Shot {
                id,
                status,
                bounds,
                graphics: items
                    .iter()
                    .filter(|&&i| self.design.items[i].kind == ShotKind::Graphic)
                    .count() as u32,
                seconds: items.iter().map(|&i| self.seconds[i]).sum(),
                items: items.iter().map(|&i| i as u32).collect(),
            })
        };
        let past = self.saved.past.iter().map(|p| (p.id, p.status, &p.items));
        let waiting = self
            .waiting
            .iter()
            .map(|w| (w.0, ShotStatus::Waiting, &w.1));
        shared::Job {
            design: DesignInfo {
                name: self.design.name.clone(),
                width: self.design.width,
                height: self.design.height,
            },
            shots: past
                .chain(waiting)
                .filter_map(|(id, status, items)| shot(id, status, items))
                .collect(),
            tags: self.saved.tags.clone(),
            covered: (0..self.covered.len())
                .filter(|&i| self.covered[i] && self.saved.states[i] == State::Left)
                .map(|i| i as u32)
                .collect(),
        }
    }

    pub fn art(&self) -> Art {
        Art {
            design: self.design.name.clone(),
            reference: path(&self.design.reference),
            items: self
                .design
                .items
                .iter()
                .map(|i| ArtItem {
                    kind: i.kind,
                    shade: art::hatch::shade(i),
                    path: i
                        .shapes
                        .iter()
                        .map(|s| match &i.clip {
                            None => path(&s.rings),
                            Some(to) => {
                                let cut: Vec<_> = s.rings.iter().map(|r| clip(r, to)).collect();
                                path(&cut)
                            }
                        })
                        .collect(),
                    even_odd: i.shapes.iter().all(|s| s.even_odd),
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn design(r: f64) -> Design {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="20mm" viewBox="0 0 40 20">
            <g id="pattern"><circle cx="5" cy="5" r="{r}"/><circle cx="30" cy="5" r="1"/></g></svg>"#
        );
        Design::parse("x", &svg).unwrap()
    }

    #[test]
    fn pieces_with_the_laser_during_a_crash_are_set_aside() {
        let mut job = Job::new(design(1.0));
        job.saved.firing = vec![1];
        let text = serde_json::to_string(&job.saved).unwrap();
        let back = Job::resume(design(1.0), serde_json::from_str(&text).unwrap()).unwrap();
        assert!(back.was_cut_short() && back.begun() && back.saved.firing.is_empty());
        let shots = back.describe().shots;
        let of = |status| shots.iter().filter(move |s| s.status == status);
        assert_eq!(of(ShotStatus::Interrupted).next().unwrap().items, [1]);
        assert_eq!(of(ShotStatus::Waiting).next().unwrap().items, [0]);
    }

    #[test]
    fn a_changed_design_does_not_resume() {
        let saved = Job::new(design(1.0)).saved;
        assert!(Job::resume(design(1.0), saved.clone()).is_some());
        assert!(Job::resume(design(1.01), saved).is_none());
        // The same outlines, but in other pieces.
        let ring = |x: f64| vec![[0.0, 1.0, 2.0].map(|y| Point::new(x + y, y * y)).to_vec()];
        let grouped = |groups: [&[f64]; 2]| {
            let mut d = design(1.0);
            for (item, xs) in d.items.iter_mut().zip(groups) {
                let one = item.shapes[0].clone();
                item.shapes = xs
                    .iter()
                    .map(|&x| {
                        let mut shape = one.clone();
                        shape.rings = ring(x);
                        shape
                    })
                    .collect();
            }
            fingerprint(&d)
        };
        assert_ne!(
            grouped([&[1.0, 2.0], &[3.0]]),
            grouped([&[1.0], &[2.0, 3.0]])
        );
    }

    #[test]
    fn clipping_keeps_the_inside() {
        let ring = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        let to = Bounds {
            min: Point::new(5.0, -5.0),
            max: Point::new(20.0, 5.0),
        };
        let cut = Bounds::of(clip(&ring.map(|(x, y)| Point::new(x, y)), &to)).unwrap();
        assert_eq!(
            (cut.min, cut.max),
            (Point::new(5.0, 0.0), Point::new(10.0, 5.0))
        );
    }
}
