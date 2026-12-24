//! Dividing what is left of a design into shots.
//!
//! The plan is only a suggestion of where to put the part. Every graphic in a shot has to
//! fit the field whole, while loose pieces are taken as they fit when the pedal is pressed.

use crate::design::{Item, SHOT_MM};
use shared::{Bounds, Point, ShotKind};

/// Loose pieces are gathered in cells up to this size. The field is a little larger.
const CELL_MM: f64 = 63.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    pub items: Vec<usize>,
    pub bounds: Bounds,
}

fn around(items: &[Item], chosen: &[usize]) -> Option<Bounds> {
    Bounds::of(chosen.iter().flat_map(|&i| items[i].bounds.corners()))
}

/// Groups graphics into as few windows as a greedy choice finds.
fn windows(items: &[Item], mut left: Vec<usize>) -> Vec<Planned> {
    let mut out = Vec::new();
    while !left.is_empty() {
        let mut best: Vec<usize> = Vec::new();
        for &i in &left {
            for &j in &left {
                let min = Point::new(items[i].bounds.min.x, items[j].bounds.min.y);
                let window = Bounds {
                    min,
                    max: Point::new(min.x + SHOT_MM, min.y + SHOT_MM),
                };
                let held: Vec<usize> = left
                    .iter()
                    .copied()
                    .filter(|&k| {
                        let b = &items[k].bounds;
                        window.contains(b.min) && window.contains(b.max)
                    })
                    .collect();
                if held.len() > best.len() {
                    best = held;
                }
            }
        }
        if best.is_empty() {
            // Too long for a square window, so it gets a turned shot of its own.
            best.push(left[0]);
        }
        if best.is_empty() {
            // Too long for a square window, so it gets a turned shot of its own.
            best.push(left[0]);
        }
        left.retain(|i| !best.contains(i));
        if let Some(bounds) = around(items, &best) {
            out.push(Planned {
                items: best,
                bounds,
            });
        }
    }
    out
}

fn cells(items: &[Item], loose: &[usize]) -> Vec<Planned> {
    let Some(area) = Bounds::of(loose.iter().map(|&i| items[i].bounds.centre())) else {
        return Vec::new();
    };
    let count = |length: f64| (length / CELL_MM).ceil().max(1.0) as usize;
    let (nx, ny) = (count(area.width()), count(area.height()));
    let mut held = vec![Vec::new(); nx * ny];
    for &i in loose {
        let c = items[i].bounds.centre();
        let at = |v: f64, min: f64, length: f64, n: usize| {
            (((v - min) / length.max(1e-9) * n as f64) as usize).min(n - 1)
        };
        let x = at(c.x, area.min.x, area.width(), nx);
        let y = at(c.y, area.min.y, area.height(), ny);
        // Every other row runs backwards so the part never has to travel far.
        let x = if y % 2 == 0 { x } else { nx - 1 - x };
        held[y * nx + x].push(i);
    }
    held.into_iter()
        .filter_map(|h| {
            let bounds = around(items, &h)?;
            Some(Planned { items: h, bounds })
        })
        .collect()
}

/// Shots for the items in `left`, graphics first.
pub fn plan(items: &[Item], left: &[usize]) -> Vec<Planned> {
    let (graphics, loose): (Vec<usize>, Vec<usize>) = left
        .iter()
        .partition(|&&i| items[i].kind == ShotKind::Graphic);
    let mut out = windows(items, graphics);
    // Pieces around a graphic are marked along with it.
    let loose: Vec<usize> = loose
        .into_iter()
        .filter(|&i| {
            let host = out.iter_mut().find(|p| {
                let centre = p.bounds.centre();
                let reach = Bounds {
                    min: centre,
                    max: centre,
                }
                .grow(SHOT_MM / 2.0);
                let b = &items[i].bounds;
                reach.contains(b.min) && reach.contains(b.max)
            });
            match host {
                Some(p) => {
                    p.items.push(i);
                    false
                }
                None => true,
            }
        })
        .collect();
    out.extend(cells(items, &loose));
    out
}
