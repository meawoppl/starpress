//! Reading a design from SVG.
//!
//! Three groups matter, by id: `engrave` holds graphics, each marked whole in one shot;
//! `pattern` holds loose pieces that may go in any shot; `reference` is only drawn.

use shared::{Bounds, Point, ShotKind};
use usvg::tiny_skia_path::{PathSegment, Transform};
use usvg::{FillRule, Group, Node, Options, Resolvers, Tree};

const MM_PER_PX: f64 = 25.4 / 96.0;
/// Parts of the artwork closer than this are one graphic, if one shot can hold them.
const JOIN_MM: f64 = 3.6;
/// The largest graphic that leaves room for imperfect placement.
pub const SHOT_MM: f64 = 62.0;
/// Patterns too big for one shot are cut into squares this size.
const CUT_MM: f64 = 30.0;

pub type Ring = Vec<Point>;

#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub rings: Vec<Ring>,
    pub even_odd: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: ShotKind,
    pub shapes: Vec<Shape>,
    pub bounds: Bounds,
    /// Extent along the two diagonals, for shots with the part turned 45 degrees.
    pub diagonal: Bounds,
    /// Mark only the part inside this box.
    pub clip: Option<Bounds>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Design {
    pub name: String,
    pub width: f64,
    pub height: f64,
    pub reference: Vec<Ring>,
    pub items: Vec<Item>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not a readable SVG: {0}")]
    Svg(#[from] usvg::Error),
    #[error("the design has nothing to mark, expected shapes in groups named engrave or pattern")]
    Empty,
    #[error("a graphic measures {0:.0} x {1:.0} mm and cannot be marked in one shot")]
    TooBig(f64, f64),
}

/// Whether one shot holds artwork of this extent, square to the field or turned.
fn fits_shot(bounds: &Bounds, diagonal: &Bounds) -> bool {
    [bounds, diagonal]
        .iter()
        .any(|b| b.width().max(b.height()) <= SHOT_MM)
}

fn on_diagonals(p: Point) -> Point {
    let k = std::f64::consts::FRAC_1_SQRT_2;
    Point::new((p.x + p.y) * k, (p.y - p.x) * k)
}

fn flatten(path: &usvg::Path, to_mm: f64) -> Vec<Ring> {
    let t: Transform = path.abs_transform();
    let map = |p: usvg::tiny_skia_path::Point| {
        let mut p = p;
        t.map_point(&mut p);
        Point::new(f64::from(p.x) * to_mm, f64::from(p.y) * to_mm)
    };
    let mut rings: Vec<Ring> = Vec::new();
    let mut ring: Ring = Vec::new();
    let curve = |ring: &mut Ring, f: &dyn Fn(f64) -> Point, control: f64| {
        // Chords stay within a few micrometres of the curve at these sizes.
        let n = ((control / 0.15).sqrt() * 2.0).ceil().clamp(4.0, 48.0) as usize;
        ring.extend((1..=n).map(|i| f(i as f64 / n as f64)));
    };
    for segment in path.data().segments() {
        match segment {
            PathSegment::MoveTo(p) => {
                rings.push(std::mem::replace(&mut ring, vec![map(p)]));
            }
            PathSegment::LineTo(p) => ring.push(map(p)),
            PathSegment::QuadTo(b, c) => {
                let (a, b, c) = (*ring.last().unwrap_or(&map(b)), map(b), map(c));
                let f = |t: f64| {
                    let u = 1.0 - t;
                    let mix = |a: f64, b: f64, c: f64| u * u * a + 2.0 * u * t * b + t * t * c;
                    Point::new(mix(a.x, b.x, c.x), mix(a.y, b.y, c.y))
                };
                curve(&mut ring, &f, a.distance(b) + b.distance(c));
            }
            PathSegment::CubicTo(b, c, d) => {
                let (a, b, c, d) = (*ring.last().unwrap_or(&map(b)), map(b), map(c), map(d));
                let f = |t: f64| {
                    let u = 1.0 - t;
                    let mix = |a: f64, b: f64, c: f64, d: f64| {
                        u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
                    };
                    Point::new(mix(a.x, b.x, c.x, d.x), mix(a.y, b.y, c.y, d.y))
                };
                curve(&mut ring, &f, a.distance(b) + b.distance(c) + c.distance(d));
            }
            PathSegment::Close => {}
        }
    }
    rings.push(ring);
    rings.retain(|r| r.len() >= 3);
    rings
}

fn collect<'a>(group: &'a Group, inside: &'a str, out: &mut Vec<(&'a str, &'a usvg::Path)>) {
    for node in group.children() {
        let layer = match node.id() {
            id @ ("engrave" | "pattern" | "reference") => id,
            _ => inside,
        };
        match node {
            Node::Group(g) => collect(g, layer, out),
            Node::Path(p) if p.is_visible() => out.push((layer, p)),
            _ => {}
        }
    }
}

fn contains(ring: &Ring, p: Point) -> bool {
    let mut inside = false;
    let mut a = ring[ring.len() - 1];
    for &b in ring {
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
        a = b;
    }
    inside
}

/// Divides a compound path into its separate pieces, each an outline with its holes.
fn pieces(rings: Vec<Ring>) -> Vec<Shape> {
    let boxes: Vec<Option<Bounds>> = rings
        .iter()
        .map(|r| Bounds::of(r.iter().copied()))
        .collect();
    let holders: Vec<Vec<usize>> = (0..rings.len())
        .map(|i| {
            (0..rings.len())
                .filter(|&j| {
                    j != i
                        && boxes[j].is_some_and(|b| b.contains(rings[i][0]))
                        && contains(&rings[j], rings[i][0])
                })
                .collect()
        })
        .collect();
    (0..rings.len())
        .filter(|&i| holders[i].len().is_multiple_of(2))
        .map(|i| {
            let holes = (0..rings.len())
                .filter(|&j| holders[j].len() == holders[i].len() + 1 && holders[j].contains(&i));
            Shape {
                rings: std::iter::once(i)
                    .chain(holes)
                    .map(|k| rings[k].clone())
                    .collect(),
                even_odd: true,
            }
        })
        .collect()
}

fn points(shapes: &[Shape]) -> impl Iterator<Item = Point> + '_ {
    shapes.iter().flat_map(|s| &s.rings).flatten().copied()
}

impl Item {
    fn new(kind: ShotKind, shapes: Vec<Shape>) -> Option<Self> {
        Some(Self {
            kind,
            bounds: Bounds::of(points(&shapes))?,
            diagonal: Bounds::of(points(&shapes).map(on_diagonals))?,
            shapes,
            clip: None,
        })
    }
}

fn union(a: &Bounds, b: &Bounds) -> Bounds {
    Bounds {
        min: Point::new(a.min.x.min(b.min.x), a.min.y.min(b.min.y)),
        max: Point::new(a.max.x.max(b.max.x), a.max.y.max(b.max.y)),
    }
}

fn gap(a: &Bounds, b: &Bounds) -> f64 {
    let along = |a0: f64, a1: f64, b0: f64, b1: f64| (b0 - a1).max(a0 - b1).max(0.0);
    along(a.min.x, a.max.x, b.min.x, b.max.x).hypot(along(a.min.y, a.max.y, b.min.y, b.max.y))
}

/// Joins neighbouring parts, nearest first, for as long as one shot can hold the result.
fn join(mut items: Vec<Item>) -> Vec<Item> {
    loop {
        let mut best: Option<(f64, usize, usize)> = None;
        for i in 0..items.len() {
            for j in i + 1..items.len() {
                let (a, b) = (&items[i].bounds, &items[j].bounds);
                let d = gap(a, b);
                if d <= JOIN_MM
                    && best.is_none_or(|(least, ..)| d < least)
                    && fits_shot(&union(a, b), &union(&items[i].diagonal, &items[j].diagonal))
                {
                    best = Some((d, i, j));
                }
            }
        }
        let Some((_, i, j)) = best else { return items };
        let b = items.swap_remove(j);
        let a = &mut items[i];
        a.bounds = union(&a.bounds, &b.bounds);
        a.diagonal = union(&a.diagonal, &b.diagonal);
        a.shapes.extend(b.shapes);
    }
}

fn cut(item: Item) -> Vec<Item> {
    if fits_shot(&item.bounds, &item.diagonal) {
        return vec![item];
    }
    let b = item.bounds;
    let count = |length: f64| (length / CUT_MM).ceil() as usize;
    let (nx, ny) = (count(b.width()), count(b.height()));
    let (w, h) = (b.width() / nx as f64, b.height() / ny as f64);
    (0..nx * ny)
        .map(|k| {
            let min = Point::new(b.min.x + w * (k % nx) as f64, b.min.y + h * (k / nx) as f64);
            let cell = Bounds {
                min,
                max: Point::new(min.x + w, min.y + h),
            };
            Item {
                bounds: cell,
                diagonal: Bounds::of(cell.corners().map(on_diagonals)).unwrap_or(cell),
                clip: Some(cell),
                ..item.clone()
            }
        })
        .filter(|i| !crate::hatch::lines(i).is_empty())
        .collect()
}

impl Design {
    pub fn parse(name: &str, svg: &str) -> Result<Self, Error> {
        let tree = Tree::from_str(svg, &Options::default(), &Resolvers::default())?;
        let width = f64::from(tree.size().width()) * MM_PER_PX;
        let height = f64::from(tree.size().height()) * MM_PER_PX;
        let mut paths = Vec::new();
        collect(tree.root(), "", &mut paths);

        let mut reference = Vec::new();
        let mut graphics = Vec::new();
        let mut items = Vec::new();
        for (layer, path) in paths {
            let rings = flatten(path, MM_PER_PX);
            let filled = path.fill();
            match layer {
                "reference" => reference.extend(rings),
                "engrave" if filled.is_some() => {
                    let even_odd = filled.is_some_and(|f| f.rule() == FillRule::EvenOdd);
                    graphics.extend(Item::new(
                        ShotKind::Graphic,
                        vec![Shape { rings, even_odd }],
                    ));
                }
                "pattern" if filled.is_some() => {
                    for piece in pieces(rings) {
                        // Pieces past the edge would mark whatever the part rests on.
                        let on_face = |i: &Item| {
                            let c = i.bounds.centre();
                            (0.0..=width).contains(&c.x) && (0.0..=height).contains(&c.y)
                        };
                        items.extend(
                            Item::new(ShotKind::Sprinkle, vec![piece])
                                .filter(on_face)
                                .into_iter()
                                .flat_map(cut),
                        );
                    }
                }
                _ => {}
            }
        }
        let graphics = join(graphics);
        if let Some(big) = graphics.iter().find(|g| !fits_shot(&g.bounds, &g.diagonal)) {
            return Err(Error::TooBig(big.bounds.width(), big.bounds.height()));
        }
        items.splice(0..0, graphics);
        // Specks too small for a single line can never be marked.
        items.retain(|i| !crate::hatch::lines(i).is_empty());
        if items.is_empty() {
            return Err(Error::Empty);
        }
        Ok(Self {
            name: name.into(),
            width,
            height,
            reference,
            items,
        })
    }
}
