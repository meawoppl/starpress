//! Filling shapes with parallel lines.
//!
//! All lines run the same way. Mirrors lag slightly behind, and lines in alternating
//! directions would show it as a zigzag edge.

use crate::design::{Item, Shape};
use laser::records::{Pen, Stroke};
use shared::{Point, Shade, ShotKind};
use std::cmp::Ordering;

const PITCH_MM: f64 = 0.1;
const SHORTEST_MM: f64 = 0.06;
/// Items are visited in bands of this height, alternating left and right.
const BAND_MM: f64 = 5.0;

/// Measured on carbon fibre nylon, brightness against the bare plastic.
const WHITE: Pen = pen(600.0, 25.0, 20.0); // 3.1
const SILVER: Pen = pen(250.0, 20.0, 10.0); // 2.2
const GREY: Pen = pen(600.0, 20.0, 10.0); // 1.6
const DARK: Pen = pen(100.0, 20.0, 20.0); // 0.7

const fn pen(speed_mm_s: f64, khz: f64, q_us: f64) -> Pen {
    Pen {
        speed_mm_s,
        khz,
        q_us,
    }
}

fn pen_for(shade: Shade) -> Pen {
    match shade {
        Shade::White => WHITE,
        Shade::Silver => SILVER,
        Shade::Grey => GREY,
        Shade::Dark => DARK,
    }
}

/// Graphics are white so codes read well. Loose pieces get a shade each, always the same
/// one for the same piece.
pub fn shade(item: &Item) -> Shade {
    if item.kind == ShotKind::Graphic || item.clip.is_some() {
        return Shade::White;
    }
    let c = item.bounds.centre();
    let seed = ((c.x * 1000.0) as i64)
        .wrapping_mul(73_856_093)
        .wrapping_add(((c.y * 1000.0) as i64).wrapping_mul(19_349_663)) as u64;
    match (seed ^ seed >> 13).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32 & 0xffff {
        0..=26_213 => Shade::White,
        26_214..=39_320 => Shade::Silver,
        39_321..=52_428 => Shade::Grey,
        _ => Shade::Dark,
    }
}

/// Roughly how long an item takes, with mirror jumps and list handling.
pub fn seconds(item: &Item) -> f64 {
    const PER_LINE: f64 = 0.0035;
    const JUMP_MM_S: f64 = 1000.0;
    let speed = pen_for(shade(item)).speed_mm_s;
    let lines = lines(item);
    let marking = lines
        .iter()
        .map(|s| PER_LINE + s.from.distance(s.to) / speed);
    let jumps = lines
        .windows(2)
        .map(|w| w[0].to.distance(w[1].from) / JUMP_MM_S);
    marking.chain(jumps).sum()
}

/// Stretches of the vertical line at `x` that lie inside the shape.
fn spans(shape: &Shape, x: f64, out: &mut Vec<(f64, f64)>) {
    let mut crossings: Vec<(f64, i32)> = Vec::new();
    for ring in &shape.rings {
        let mut a = ring[ring.len() - 1];
        for &b in ring {
            if (a.x > x) != (b.x > x) {
                let y = a.y + (b.y - a.y) * (x - a.x) / (b.x - a.x);
                crossings.push((y, if b.x > a.x { 1 } else { -1 }));
            }
            a = b;
        }
    }
    crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut winding = 0;
    for pair in crossings.windows(2) {
        winding += if shape.even_odd {
            1 - 2 * winding
        } else {
            pair[0].1
        };
        if winding != 0 {
            match out.last_mut() {
                Some(last) if last.1 == pair[0].0 => last.1 = pair[1].0,
                _ => out.push((pair[0].0, pair[1].0)),
            }
        }
    }
}

/// Lines filling one item, in face millimetres.
pub fn lines(item: &Item) -> Vec<Stroke> {
    let mut out = Vec::new();
    let mut found = Vec::new();
    let b = item.bounds;
    let first = (b.min.x / PITCH_MM).ceil() as i64;
    let last = (b.max.x / PITCH_MM).floor() as i64;
    for n in first..=last {
        let x = n as f64 * PITCH_MM;
        found.clear();
        for shape in &item.shapes {
            spans(shape, x, &mut found);
        }
        for &(mut from, mut to) in &found {
            if let Some(clip) = item.clip {
                from = from.max(clip.min.y);
                to = to.min(clip.max.y);
            }
            if to - from >= SHORTEST_MM {
                out.push(Stroke {
                    from: Point::new(x, from),
                    to: Point::new(x, to),
                });
            }
        }
    }
    // Row by row, or a block of text would have the mirrors jump its full height for
    // every line.
    out.sort_by(|a, b| {
        let key = |s: &Stroke| in_rows(Point::new(s.from.x, (s.from.y + s.to.y) / 2.0));
        by_key(key(a), key(b))
    });
    out
}

/// Sort key that visits points in bands, alternating left and right.
fn in_rows(p: Point) -> (f64, f64) {
    let band = (p.y / BAND_MM).floor();
    (band, if band as i64 % 2 == 0 { p.x } else { -p.x })
}

fn by_key(a: (f64, f64), b: (f64, f64)) -> Ordering {
    a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
}

/// One pen's lines for the items listed, which finish in the order given.
#[derive(Debug, Clone, PartialEq)]
pub struct Work {
    pub pen: Pen,
    /// Item index and its lines.
    pub items: Vec<(usize, Vec<Stroke>)>,
}

/// Lines for the chosen items, grouped by pen and ordered to keep jumps short.
pub fn fill(items: &[Item], chosen: &[usize]) -> Vec<Work> {
    let mut order: Vec<usize> = chosen.to_vec();
    let key = |i: usize| in_rows(items[i].bounds.centre());
    order.sort_by(|&a, &b| by_key(key(a), key(b)));
    let mut out: Vec<Work> = Vec::new();
    for tone in [Shade::White, Shade::Silver, Shade::Grey, Shade::Dark] {
        let work: Vec<_> = order
            .iter()
            .filter(|&&i| shade(&items[i]) == tone)
            .map(|&i| (i, lines(&items[i])))
            .collect();
        if !work.is_empty() {
            out.push(Work {
                pen: pen_for(tone),
                items: work,
            });
        }
    }
    out
}
