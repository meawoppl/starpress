//! Check the extrapolation gap separately from the detector.
use shared::{Point, Pose, TagMap, TagPlacement, TagSeen};
use vision::{grid, track, Calibration, Fit};
fn p(x: f64, y: f64) -> Point {
    Point::new(x, y)
}
fn camera(g: Point) -> Point {
    let z = 1. + 0.00032 * g.x - 0.00022 * g.y;
    let u = (106.03 + 0.3917 * g.x - 4.7737 * g.y) / z;
    let v = (-215.26 - 4.4121 * g.x - 0.4674 * g.y) / z;
    let s = 1. - 0.018 * (u * u + v * v) / 250000.;
    p(1014. + u * s, 760. + v * s)
}
fn layout() -> TagMap {
    TagMap {
        tags: [(-83., -45.), (83., -45.), (83., 45.), (-83., 45.)]
            .into_iter()
            .enumerate()
            .map(|(i, (x, y))| TagPlacement {
                id: i as u32,
                corners: [
                    p(x - 4., y - 4.),
                    p(x + 4., y - 4.),
                    p(x + 4., y + 4.),
                    p(x - 4., y + 4.),
                ],
            })
            .collect(),
    }
}
fn placement(x: f64, y: f64, angle: f64) -> Fit {
    Fit {
        pose: Pose { x, y, angle },
        scale: 1.05,
        tags_used: 0,
        rms_mm: 0.,
    }
}
struct Jitter(u32);
impl Jitter {
    fn noise(&mut self) -> f64 {
        // Four centred uniforms, std deviation 0.08 pixel.
        (0..4)
            .map(|_| {
                self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
                (self.0 >> 8) as f64 / 16777216. - 0.5
            })
            .sum::<f64>()
            * 0.08
            * 3f64.sqrt()
    }
    fn project(&mut self, g: Point) -> Point {
        let v = camera(g);
        p(v.x + self.noise(), v.y + self.noise())
    }
    fn sighting(&mut self, f: Fit) -> Vec<TagSeen> {
        layout()
            .tags
            .into_iter()
            .map(|t| TagSeen {
                id: t.id,
                known: false,
                corners: t.corners.map(|v| self.project(f.to_galvo(v))),
            })
            .filter(|t| {
                t.corners
                    .iter()
                    .all(|q| q.x > 8. && q.x < 2020. && q.y > 8. && q.y < 1512.)
            })
            .collect()
    }
}
#[test]
fn held_out_field() {
    let mut worst = [0_f64; 2];
    let mut squared = [0.; 2];
    let mut count = 0.;
    let mut max_centre = 0_f64;
    let mut far = 0_f64;
    for n in 1..=12 {
        let mut rng = Jitter(n * 1421);
        let dots: Vec<_> = grid().map(|g| (g, rng.project(g))).collect();
        let initial = Calibration::fit(&dots).unwrap();
        let mut views = Vec::new();
        for (x, y, a) in [
            (0., 0., 0.),
            (-45., -54., 0.03),
            (30., 51., -0.07),
            (-50., 55., 0.02),
            (-10., -30., 0.42),
            (-25., 36., -0.5),
            (-55., -12., -0.25),
            (15., -59., 0.24),
            (0., 46., 0.45),
        ] {
            let tags = rng.sighting(placement(x, y, a));
            assert!(Calibration::adds_view(&views, &tags));
            views.push(tags.clone());
            assert!(!Calibration::adds_view(&views, &tags));
        }
        assert!(Calibration::refine(&dots, &views[..1]).is_none());
        let refined = Calibration::refine(&dots, &views).unwrap();
        for (x, y, a) in [
            (0., 0., 0.1),
            (-20., 53., -0.15),
            (-31., -49., 0.16),
            (10., 23., 0.21),
        ] {
            let truth = placement(x, y, a);
            let tags = rng.sighting(truth);
            for t in &tags {
                for q in t.corners {
                    far = far.max(refined.to_galvo(q).distance(Point::default()))
                }
            }
            for (index, cal) in [&initial, &refined].iter().enumerate() {
                let estimated = track(&tags, &layout(), cal);
                if index == 1 {
                    assert!(estimated.is_some())
                }
                for pt in [
                    p(0., 0.),
                    p(-35., -35.),
                    p(35., -35.),
                    p(35., 35.),
                    p(-35., 35.),
                ] {
                    let err = estimated.map_or(f64::INFINITY, |f| {
                        f.to_galvo(truth.to_face(pt)).distance(pt)
                    });
                    worst[index] = worst[index].max(err);
                    squared[index] += err * err;
                    if index == 1 {
                        count += 1.;
                        if pt == Point::default() {
                            max_centre = max_centre.max(err)
                        }
                    }
                }
            }
        }
    }
    eprintln!(
        "farthest {far:.1} mm, max {worst:?}, rms {:?}, refined centre max {max_centre}",
        squared.map(|x| (x / count).sqrt())
    );
    assert!(far >= 150.);
    assert!(max_centre < 0.1 && worst[1] < 0.2 && squared[1] < squared[0]);
}
