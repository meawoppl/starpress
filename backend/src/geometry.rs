//! Whether a shot fits the field where the part lies, and how to move it if not.

use shared::{Bounds, Guidance, Point};
use vision::Fit;

/// Artwork stays this far inside the lens's 35 mm limit.
pub const REACH_MM: f64 = 34.5;
/// Loose pieces may miss the field a little, a later shot picks them up.
const ENOUGH: f64 = 0.85;

/// Corners of the smallest convex shape around the points.
pub fn hull(points: impl IntoIterator<Item = Point>) -> Vec<Point> {
    let mut p: Vec<Point> = points.into_iter().collect();
    p.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    p.dedup();
    if p.len() < 3 {
        return p;
    }
    let half = |points: &mut dyn Iterator<Item = &Point>| {
        let mut out: Vec<Point> = Vec::new();
        for &c in points {
            while let [.., a, b] = out[..] {
                if (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x) > 0.0 {
                    break;
                }
                out.pop();
            }
            out.push(c);
        }
        out.pop();
        out
    };
    let mut out = half(&mut p.iter());
    out.extend(half(&mut p.iter().rev()));
    out
}

pub fn in_field(g: Point) -> bool {
    g.x.abs() <= REACH_MM && g.y.abs() <= REACH_MM
}

/// The laser field, or a little less.
pub fn field() -> [Point; 4] {
    Bounds {
        min: Point::default(),
        max: Point::default(),
    }
    .grow(REACH_MM)
    .corners()
}

/// The same corners clockwise in the picture, where the laser's axes are mirrored.
pub fn watched_field() -> [Point; 4] {
    let [a, b, c, d] = field();
    [a, d, c, b]
}

/// Where this is on [`watched_field`]: 0 to 1, from its first corner to the second and to the
/// fourth.
pub fn on_field(g: Point) -> Point {
    Point::new(0.5 + g.y / 2.0 / REACH_MM, 0.5 + g.x / 2.0 / REACH_MM)
}

/// One piece of the shot: its hull in face millimetres, and whether it is a graphic.
pub struct Piece<'a> {
    pub hull: &'a [Point],
    pub graphic: bool,
}

/// Middle of the ink that has to fit, as the part lies when turned by `angle`.
fn middle(fit: &Fit, pieces: &[Piece]) -> Option<Point> {
    let graphics = pieces.iter().any(|p| p.graphic);
    Bounds::of(
        pieces
            .iter()
            .filter(|p| p.graphic == graphics)
            .flat_map(|p| p.hull)
            .map(|&p| fit.to_galvo(p)),
    )
    .map(|b| b.centre())
}

fn fits(fit: &Fit, pieces: &[Piece], shift: Point) -> bool {
    let (mut loose, mut held) = (0usize, 0usize);
    for piece in pieces {
        let inside = piece.hull.iter().all(|&p| {
            let g = fit.to_galvo(p);
            in_field(Point::new(g.x - shift.x, g.y - shift.y))
        });
        if piece.graphic {
            if !inside {
                return false;
            }
        } else {
            loose += 1;
            held += usize::from(inside);
        }
    }
    // Around a graphic, loose pieces are a bonus.
    loose == 0 || loose < pieces.len() || held as f64 >= ENOUGH * loose as f64
}

pub fn guide(fit: &Fit, shot: &[Piece], items: Vec<u32>) -> Option<Guidance> {
    let centre = middle(fit, shot)?;
    let turn = (0..=90)
        .step_by(3)
        .flat_map(|d| [f64::from(d), -f64::from(d)])
        .map(f64::to_radians)
        .find(|&turn| {
            let mut turned = *fit;
            turned.pose.angle += turn;
            middle(&turned, shot).is_some_and(|c| fits(&turned, shot, c))
        })
        .unwrap_or(0.0);
    Some(Guidance {
        right: centre.y / fit.scale,
        down: centre.x / fit.scale,
        turn,
        fits: fits(fit, shot, Point::default()),
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::Pose;

    fn fit(x: f64, y: f64, degrees: f64) -> Fit {
        Fit {
            pose: Pose {
                x,
                y,
                angle: degrees.to_radians(),
            },
            scale: 1.0,
            rms_mm: 0.0,
            tags_used: 4,
        }
    }

    fn rectangle(w: f64, h: f64) -> Vec<Point> {
        Bounds {
            min: Point::default(),
            max: Point::new(w, h),
        }
        .corners()
        .to_vec()
    }

    #[test]
    fn places_on_the_field_follow_the_watched_corners() {
        let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        for (g, (x, y)) in watched_field().into_iter().zip(corners) {
            assert_eq!(on_field(g), Point::new(x, y));
        }
        assert_eq!(on_field(Point::default()), Point::new(0.5, 0.5));
    }

    #[test]
    fn hull_drops_inner_points() {
        let mut p = rectangle(4.0, 2.0);
        p.extend([Point::new(1.0, 1.0), Point::new(2.0, 0.0)]);
        assert_eq!(hull(p).len(), 4);
    }

    #[test]
    fn guidance_brings_the_shot_to_the_middle() {
        let hull = rectangle(40.0, 20.0);
        let shot = [Piece {
            hull: &hull,
            graphic: true,
        }];
        // The face's corner sits mid-field, so its middle is 20 right and 10 down.
        let g = guide(&fit(0.0, 0.0, 0.0), &shot, vec![0]).unwrap();
        assert!((g.right + 20.0).abs() < 1e-9 && (g.down + 10.0).abs() < 1e-9);
        assert!(!g.fits && g.turn == 0.0);
        // Following it: left is +y, up is +x.
        assert!(guide(&fit(10.0, 20.0, 0.0), &shot, vec![0]).unwrap().fits);
    }

    #[test]
    fn long_graphics_ask_for_a_turn() {
        let hull = rectangle(80.0, 8.0);
        let shot = [Piece {
            hull: &hull,
            graphic: true,
        }];
        let g = guide(&fit(4.0, 40.0, 0.0), &shot, vec![0]).unwrap();
        assert!(!g.fits && g.turn.to_degrees().abs() > 20.0, "{g:?}");
        let already = guide(&fit(0.0, 0.0, 45.0), &shot, vec![0]).unwrap();
        assert_eq!(already.turn, 0.0);
    }
}
