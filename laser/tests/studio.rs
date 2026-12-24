//! Studio jobs: the limits every list keeps, and what the pretend board makes of them.

use laser::link::Link;
use laser::records::*;
use laser::run::{run, Ended, Mode, Next};
use laser::sim::{SharedBench, SimBoard};
use laser::store::Sequence;
use laser::Fault;
use shared::{LaserPen, Point};

const TRAVEL: u16 = 0x241;
const MARK: u16 = 0x245;
const GATE: u16 = 0x210;

struct Count(u8);
impl Sequence for Count {
    fn next(&mut self) -> Result<u8, Fault> {
        self.0 = self.0 % 15 + 1;
        Ok(self.0)
    }
}

fn p(x: f64, y: f64) -> Point {
    Point::new(x, y)
}

fn line(a: Point, b: Point) -> Stroke {
    Stroke { from: a, to: b }
}

fn group(pen: LaserPen, strokes: Vec<Stroke>, polylines: Vec<Vec<Point>>) -> StudioGroup {
    StudioGroup {
        pen,
        strokes,
        polylines,
        cooldown_ms: 0,
    }
}

fn circle(r: f64, n: usize) -> Vec<Point> {
    (0..=n)
        .map(|i| {
            let (s, c) = (std::f64::consts::TAU * (i % n) as f64 / n as f64).sin_cos();
            p(r * c, r * s)
        })
        .collect()
}

fn chained() -> LaserPen {
    LaserPen {
        continuous_polylines: true,
        ..LaserPen::cf_white()
    }
}

/// Every list is short, small, dark at both ends, and never marks with the gate shut.
fn check(lists: &[List]) {
    for list in lists {
        assert!(list.body.len() <= 500, "{} bytes", list.body.len());
        assert!(list.seconds <= 0.25, "{} s", list.seconds);
        let (mut lit, mut us) = (false, 0);
        for (op, data) in parse(&list.body) {
            match op {
                GATE => lit = data[0] == 1,
                MARK => assert!(lit),
                _ => {}
            }
            if matches!(op, MARK | TRAVEL) {
                us += u32::from(u16::from_be_bytes([data[0], data[1]]));
                us += u32::from(u16::from_be_bytes([data[2], data[3]]));
            }
        }
        assert!(!lit);
        assert!((f64::from(us) / 1e6 - list.seconds).abs() < 1e-4);
    }
    assert!(lists.windows(2).all(|w| w[0].finished <= w[1].finished));
}

fn count(lists: &[List], op: u16) -> usize {
    let records = lists.iter().flat_map(|l| parse(&l.body));
    records.filter(|r| r.0 == op).count()
}

fn marks(lists: Vec<List>) -> Vec<Stroke> {
    let bench = SharedBench::default();
    let mut link = Link::new(Box::new(SimBoard::new(bench.clone()))).unwrap();
    let work = lists.into_iter().map(Ok);
    let mode = Mode::Mark { ignore_door: false };
    let ended = run(&mut link, work, mode, &mut Count(3), |_| Ok(Next::Go));
    assert_eq!(ended, Ok(Ended::Complete));
    let marks = bench.lock().marks.clone();
    marks
}

/// With the usual pen, discrete lines give the very bytes checked against the vendor's.
#[test]
fn discrete_lines_match_the_verified_lists() {
    let strokes: Vec<Stroke> = (0..60)
        .map(|i| {
            let i = f64::from(i);
            let from = p((i * 23.0) % 68.0 - 34.0, (i * 41.0) % 68.0 - 34.0);
            line(from, p((i * 31.0) % 68.0 - 34.0, from.y * 0.7))
        })
        .collect();
    for (speed, khz, q_us) in [
        (600.0, 25.0, 20.0),
        (250.0, 20.0, 10.0),
        (100.0, 20.0, 20.0),
    ] {
        let pen = Pen {
            speed_mm_s: speed,
            khz,
            q_us,
        };
        let verified = marking(&[
            Group {
                pen,
                strokes: strokes.clone(),
            },
            Group {
                pen,
                strokes: strokes[..9].to_vec(),
            },
        ])
        .unwrap();
        let pen = LaserPen::simple(speed, khz, q_us);
        let studio = marking_studio(&[
            group(pen, strokes.clone(), vec![]),
            group(pen, strokes[..9].to_vec(), vec![]),
        ])
        .unwrap();
        assert_eq!(studio, verified);
    }
}

#[test]
fn chained_corners_have_no_jump_between_them() {
    let ring = circle(8.0, 90);
    let lists = marking_studio(&[group(chained(), vec![], vec![ring.clone()])]).unwrap();
    check(&lists);
    assert_eq!(count(&lists, MARK), 90);
    // One jump to where each list picks up, and one home.
    assert_eq!(count(&lists, TRAVEL), lists.len() + 1);
    assert_eq!(lists.last().unwrap().finished, 90);
    for list in &lists {
        let delays: Vec<u16> = parse(&list.body)
            .iter()
            .filter(|r| r.0 == MARK)
            .map(|r| u16::from_be_bytes([r.1[2], r.1[3]]))
            .collect();
        let (last, corners) = delays.split_last().unwrap();
        assert_eq!(*last, 100);
        assert!(corners.iter().all(|&d| d == 50), "{delays:?}");
    }

    let marks = marks(lists);
    assert_eq!(marks.len(), 90);
    for (mark, side) in marks.iter().zip(ring.windows(2)) {
        assert!(mark.from.distance(side[0]) < 0.002 && mark.to.distance(side[1]) < 0.002);
    }
    assert!(marks.windows(2).all(|w| w[0].to.distance(w[1].from) < 1e-9));
}

#[test]
fn an_unchained_pen_jumps_to_every_side() {
    let ring = circle(8.0, 24);
    let lists = marking_studio(&[group(LaserPen::cf_white(), vec![], vec![ring])]).unwrap();
    check(&lists);
    assert_eq!(count(&lists, MARK), 24);
    assert_eq!(count(&lists, TRAVEL), 25);
    assert_eq!(marks(lists).len(), 24);
}

/// The slowest pen and jumps, the longest delays, and lines right across the field.
#[test]
fn extreme_pens_keep_to_the_limits() {
    let pen = LaserPen {
        speed_mm_s: 20.0,
        jump_mm_s: 100.0,
        jump_delay_us: 2000,
        mark_end_delay_us: 2000,
        corner_delay_us: 1000,
        ..chained()
    };
    let fast = LaserPen {
        speed_mm_s: 2000.0,
        jump_mm_s: 3000.0,
        corner_delay_us: 0,
        mark_end_delay_us: 0,
        ..chained()
    };
    for pen in [pen, fast] {
        let corners = vec![p(34.5, 34.5), p(-34.5, 34.5), p(-34.5, -34.5)];
        let lists = marking_studio(&[group(
            pen,
            vec![
                line(p(34.5, 34.5), p(34.0, 34.5)),
                line(p(-34.5, -34.5), p(-34.0, -34.5)),
            ],
            vec![corners, circle(0.05, 300)],
        )])
        .unwrap();
        check(&lists);
        assert_eq!(lists.last().unwrap().finished, 304);
        // The mirrors reach every start in the dark.
        let mut here = Point::default();
        let mut path = Vec::new();
        for (op, data) in lists.iter().flat_map(|l| parse(&l.body)) {
            if matches!(op, MARK | TRAVEL) {
                let to = target(data);
                if op == MARK {
                    path.push(line(here, to));
                }
                here = to;
            }
        }
        assert!(path[0].from.distance(p(34.5, 34.5)) < 0.002);
        assert!(here.distance(Point::default()) < 0.002);
        let length: f64 = path.iter().map(|s| s.from.distance(s.to)).sum();
        assert!((length - 139.3).abs() < 0.2, "{length}");
    }
}

#[test]
fn passes_repeat_with_dark_pauses_between_them() {
    let pen = LaserPen {
        passes: 3,
        ..chained()
    };
    let mut cut = group(pen, vec![], vec![circle(3.0, 12)]);
    cut.cooldown_ms = 500;
    let score = group(
        LaserPen::cf_white(),
        vec![line(p(5.0, 5.0), p(9.0, 5.0))],
        vec![],
    );
    let lists = marking_studio(&[cut.clone(), score]).unwrap();
    check(&lists);
    assert_eq!(count(&lists, MARK), 3 * 12 + 1);
    let mut rests = Vec::new();
    let mut dark = 0.0;
    for list in &lists {
        if list.is_dark() {
            dark += list.seconds;
        } else if dark > 0.0 {
            rests.push(dark);
            dark = 0.0;
        }
    }
    assert_eq!(rests.len(), 3);
    assert!(rests.iter().all(|r| (r - 0.5).abs() < 1e-3), "{rests:?}");
    // Only the first time over a line counts it.
    assert_eq!(lists.last().unwrap().finished, 13);
    assert_eq!(cut.lines().count(), 12);
    let marks = marks(lists);
    assert_eq!(marks.len(), 37);
    assert_eq!(marks[..12], marks[12..24]);
}

#[test]
fn refuses_what_cannot_be_marked() {
    let square = || vec![p(0.0, 0.0), p(1.0, 0.0)];
    let bad = [
        group(chained(), vec![], vec![]),
        group(chained(), vec![], vec![square(), vec![p(0.0, 0.0)]]),
        group(chained(), vec![], vec![vec![p(0.0, 0.0), p(35.1, 0.0)]]),
        group(chained(), vec![], vec![vec![p(0.0, 0.0), p(f64::NAN, 0.0)]]),
        group(
            LaserPen {
                laser_on_delay_us: 10,
                ..chained()
            },
            vec![],
            vec![square()],
        ),
        group(LaserPen::simple(5000.0, 25.0, 20.0), vec![], vec![square()]),
        group(LaserPen::simple(600.0, 25.0, 40.0), vec![], vec![square()]),
        group(LaserPen::simple(600.0, 10.0, 20.0), vec![], vec![square()]),
    ];
    for group in bad {
        let shown = format!("{group:?}");
        assert!(marking_studio(&[group]).is_err(), "{shown}");
    }
}

#[test]
fn framing_is_dark_and_goes_all_the_way_around() {
    let square = [p(-9.0, -9.0), p(9.0, -9.0), p(9.0, 9.0), p(-9.0, 9.0)];
    let mut walked = 0.0;
    let mut seen = Vec::new();
    // 72 mm at 80 mm/s takes 0.9 s, so six lists go around once.
    for _ in 0..6 {
        let list = framing(&square, &mut walked).unwrap();
        assert!(list.is_dark());
        check(std::slice::from_ref(&list));
        let records = parse(&list.body);
        assert!(records.contains(&(0x212, &[1, 0][..])), "pointer on");
        let steps = records.iter().filter(|r| r.0 == TRAVEL);
        seen.extend(steps.map(|r| target(r.1)));
    }
    for corner in square {
        assert!(seen.iter().any(|s| s.distance(corner) < 2.6), "{corner:?}");
    }
    let on_edge = |s: &Point| (s.x.abs().max(s.y.abs()) - 9.0).abs() < 0.002;
    assert!(seen.iter().all(on_edge));

    assert!(framing(&[], &mut walked).is_err());
    assert!(framing(&[p(40.0, 0.0)], &mut walked).is_err());
    assert!(framing(&[p(3.0, 1.0)], &mut walked).is_ok());
}

#[test]
fn the_board_remembers_where_the_pointer_was_while_it_is_on() {
    let bench = SharedBench::default();
    let mut link = Link::new(Box::new(SimBoard::new(bench.clone()))).unwrap();
    let square = [p(-9.0, -9.0), p(9.0, -9.0), p(9.0, 9.0), p(-9.0, 9.0)];
    let mut walked = 0.0;
    let lists = (0..5).map(|_| framing(&square, &mut walked));
    let mut longest = 0;
    let watch = |_: &_| {
        let b = bench.lock();
        longest = longest.max(b.trail.len());
        assert!(b.trail.last().is_none_or(|&last| last == b.here));
        Ok(Next::Go)
    };
    run(&mut link, lists, Mode::Pointer, &mut Count(3), watch).unwrap();
    assert_eq!(longest, 12);
    let b = bench.lock();
    assert!(!b.pointer_on && b.trail.is_empty() && b.marks.is_empty());
}

#[test]
fn framing_multiple_polygons_blanks_between_boxes_and_visits_all() {
    let box_a = vec![
        p(-30.0, -30.0),
        p(-20.0, -30.0),
        p(-20.0, -20.0),
        p(-30.0, -20.0),
    ];
    let box_b = vec![p(20.0, 20.0), p(30.0, 20.0), p(30.0, 30.0), p(20.0, 30.0)];
    let polygons = vec![box_a.clone(), box_b.clone()];
    let mut walked = 0.0;
    let mut lit_points = Vec::new();
    let mut saw_blank_jump = false;

    for _ in 0..12 {
        let list = framing_polygons(&polygons, &mut walked).unwrap();
        assert!(list.is_dark());
        check(std::slice::from_ref(&list));
        let mut pointer_on = false;
        for (op, data) in parse(&list.body) {
            if op == 0x212 {
                pointer_on = data[0] == 1;
                if !pointer_on {
                    saw_blank_jump = true;
                }
            } else if op == TRAVEL && pointer_on {
                lit_points.push(target(data));
            }
        }
    }

    assert!(
        saw_blank_jump,
        "expected red pointer to blank between boxes"
    );
    for corner in box_a.iter().chain(box_b.iter()) {
        assert!(
            lit_points.iter().any(|s| s.distance(*corner) < 3.7),
            "missed corner {corner:?}"
        );
    }

    // Invalid inputs rejected cleanly.
    assert!(framing_polygons(&[], &mut walked).is_err());
    assert!(framing_polygons(&[vec![]], &mut walked).is_err());
    assert!(framing_polygons(&[box_a, vec![]], &mut walked).is_err());
    assert!(framing_polygons(&[vec![p(40.0, 0.0)], box_b], &mut walked).is_err());
}
