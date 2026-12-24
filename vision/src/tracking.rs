use crate::{finite, Calibration};
use shared::{Point, Pose, TagMap, TagPlacement, TagSeen};

/// Pose maps **scaled** face coordinates to galvo. Use the methods here
/// for coordinates expressed in the original tag-map millimetres.
#[derive(Debug, Clone, Copy)]
pub struct Fit {
    pub pose: Pose,
    pub scale: f64,
    pub rms_mm: f64,
    pub tags_used: u32,
}
impl Fit {
    pub fn to_galvo(self, p: Point) -> Point {
        self.pose
            .to_galvo(Point::new(p.x * self.scale, p.y * self.scale))
    }
    pub fn to_face(self, g: Point) -> Point {
        let p = self.pose.to_face(g);
        Point::new(p.x / self.scale, p.y / self.scale)
    }
}
type Pair = ([Point; 4], [Point; 4]);
fn mean(p: [Point; 4]) -> Point {
    Point::new(
        p.iter().map(|p| p.x).sum::<f64>() / 4.,
        p.iter().map(|p| p.y).sum::<f64>() / 4.,
    )
}
// Orthogonal Procrustes in y-down coordinates (-galvo.y,-galvo.x).
fn solve(pairs: &[Pair]) -> Option<Fit> {
    let centroid = |select: fn(&Pair) -> [Point; 4]| {
        let (mut x, mut y) = (0., 0.);
        for p in pairs {
            let c = mean(select(p));
            x += c.x;
            y += c.y
        }
        Point::new(x / pairs.len() as f64, y / pairs.len() as f64)
    };
    let a = centroid(|p| p.0);
    let b = centroid(|p| p.1);
    let (mut dot, mut cross, mut ss) = (0., 0., 0.);
    for (src, dst) in pairs {
        for (s, d) in src.iter().zip(dst) {
            let (x, y) = (s.x - a.x, s.y - a.y);
            let (u, v) = (b.y - d.y, b.x - d.x);
            dot += x * u + y * v;
            cross += x * v - y * u;
            ss += x * x + y * y;
        }
    }
    let scale = dot.hypot(cross) / ss;
    if !scale.is_finite() || scale <= 1e-6 {
        return None;
    }
    let mut fit = Fit {
        pose: Pose {
            x: 0.,
            y: 0.,
            angle: cross.atan2(dot),
        },
        scale,
        rms_mm: 0.,
        tags_used: pairs.len() as u32,
    };
    let offset = fit.to_galvo(a);
    fit.pose.x = b.x - offset.x;
    fit.pose.y = b.y - offset.y;
    fit.rms_mm =
        (pairs.iter().map(|p| error(&fit, p).powi(2)).sum::<f64>() / pairs.len() as f64).sqrt();
    fit.rms_mm.is_finite().then_some(fit)
}
fn error(f: &Fit, (src, dst): &Pair) -> f64 {
    (src.iter()
        .zip(dst)
        .map(|(&s, &d)| f.to_face(d).distance(s).powi(2))
        .sum::<f64>()
        / 4.)
        .sqrt()
}
fn valid(p: [Point; 4]) -> bool {
    p.iter().all(|&v| finite(v))
        && (0..4).all(|i| {
            let (a, b, c) = (p[i], p[(i + 1) % 4], p[(i + 2) % 4]);
            (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x) > 1e-5
        })
}
pub(crate) fn unique(tags: &[TagSeen]) -> impl Iterator<Item = &TagSeen> {
    tags.iter().filter(|t| {
        t.id < 587 && valid(t.corners) && tags.iter().filter(|s| s.id == t.id).count() == 1
    })
}
/// Fit a similarity with whole-tag consensus. An ambiguous tie between
/// incompatible placements produces no pose.
pub fn track(tags: &[TagSeen], map: &TagMap, cal: &Calibration) -> Option<Fit> {
    let pairs: Vec<_> = unique(tags)
        .filter_map(|t| {
            let mut matches = map.tags.iter().filter(|p| p.id == t.id);
            let p = matches.next()?;
            if matches.next().is_some() || !valid(p.corners) {
                return None;
            }
            let g = t.corners.map(|x| cal.to_galvo(x));
            g.iter().all(|&v| finite(v)).then_some((p.corners, g))
        })
        .collect();
    let mut best = None;
    // Pairs of anchors constrain angle even when a single tag is tiny.
    for i in 0..pairs.len() {
        for j in i..pairs.len() {
            let anchors = [pairs[i], pairs[j]];
            let Some(seed) = solve(&anchors[..if i == j { 1 } else { 2 }]) else {
                continue;
            };
            let consensus: Vec<_> = pairs
                .iter()
                .copied()
                .filter(|p| error(&seed, p) < 0.4)
                .collect();
            if consensus.len() * 2 <= pairs.len() {
                continue;
            }
            let Some(f) = solve(&consensus) else { continue };
            if consensus.iter().any(|p| error(&f, p) > 0.4) {
                continue;
            }
            if f.tags_used as usize == pairs.len() {
                return Some(f);
            }
            if best.is_none_or(|prev: Fit| {
                f.tags_used > prev.tags_used
                    || (f.tags_used == prev.tags_used && f.rms_mm < prev.rms_mm)
            }) {
                best = Some(f)
            }
        }
    }
    best
}
fn insert(tags: &[TagSeen], map: &mut TagMap, cal: &Calibration, f: Fit) {
    for t in unique(tags) {
        if map.tags.iter().any(|p| p.id == t.id) {
            continue;
        }
        let corners = t.corners.map(|p| f.to_face(cal.to_galvo(p)));
        if valid(corners) {
            map.tags.push(TagPlacement { id: t.id, corners })
        }
    }
}
/// Face corners are clockwise, starting at the physical top left.
pub fn learn(
    tags: &[TagSeen],
    corners: [Point; 4],
    cal: &Calibration,
    w: f64,
    h: f64,
) -> Option<TagMap> {
    if !valid(corners) || w <= 0. || h <= 0. {
        return None;
    }
    let face = [
        Point::default(),
        Point::new(w, 0.),
        Point::new(w, h),
        Point::new(0., h),
    ];
    let f = solve(&[(face, corners.map(|p| cal.to_galvo(p)))])?;
    if f.rms_mm > 1.0 {
        return None;
    }
    let mut map = TagMap::default();
    insert(tags, &mut map, cal, f);
    (!map.tags.is_empty()).then_some(map)
}
/// Only add unseen IDs. Existing placements are never overwritten.
pub fn extend(tags: &[TagSeen], map: &mut TagMap, cal: &Calibration) -> Option<Fit> {
    let fit = track(tags, map, cal)?;
    insert(tags, map, cal, fit);
    Some(fit)
}
