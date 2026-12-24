use laser::{records::Stroke, sim::SharedBench};
use scene::Scene;
use shared::{Bench, Bounds, Point, TagMap, TagPlacement};
use vision::{Calibration, Cells, Motion, detect, find_dots, grid, track};
use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::JpegDecoder;
const W: usize = 2028;
const H: usize = 1520;
fn p(x: f64, y: f64) -> Point {
    Point::new(x, y)
}
fn state(x: f64, y: f64, angle: f64) -> Bench {
    Bench {
        centre: p(x, y),
        angle,
        hand: false,
        pedal_down: false,
        door_open: false,
    }
}
fn grey(data: &[u8]) -> Vec<u8> {
    let mut decoder = JpegDecoder::new_with_options(
        ZCursor::new(data),
        DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::Luma),
    );
    let bytes = decoder.decode().unwrap();
    assert_eq!(bytes.len(), W * H);
    bytes
}
fn tags() -> Vec<TagPlacement> {
    [(10., 10.), (177., 10.), (177., 101.), (10., 101.)]
        .into_iter()
        .enumerate()
        .map(|(id, (x, y))| TagPlacement {
            id: id as u32 + 23,
            corners: Bounds {
                min: p(x - 4., y - 4.),
                max: p(x + 4., y + 4.),
            }
            .corners(),
        })
        .collect()
}
#[test]
fn holes_and_moving_part() {
    let board = SharedBench::default();
    let hole = Bounds {
        min: p(4., 4.),
        max: p(6., 6.),
    }
    .corners()
    .to_vec();
    let mut scene = Scene::new(10., 10., vec![hole], vec![], board.clone());
    board.lock().marks.push(Stroke {
        from: p(0., 10.5),
        to: p(0., -10.5),
    });
    scene.set(state(0., -30., 0.3));
    let lines = scene.marks_on_face();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].from.distance(p(0., 5.)) < 1e-8);
    assert!(lines[0].to.distance(p(4., 5.)) < 1e-8);
    assert!(lines[1].from.distance(p(6., 5.)) < 1e-8);
    assert_eq!(scene.marks_on_bed().len(), 3);
    scene.new_blank();
    assert!(scene.marks_on_face().is_empty());
    assert_eq!(scene.marks_on_bed().len(), 3);
    scene.clear_marks();
    assert!(scene.marks_on_bed().is_empty());
    assert_eq!(board.lock().marks.len(), 1);
}
fn add_grid(board: &SharedBench) {
    let mut b = board.lock();
    for centre in grid() {
        for i in -7..=7 {
            let y = i as f64 / 10.;
            let x = (0.64 - y * y).sqrt();
            b.marks.push(Stroke {
                from: p(centre.x - x, centre.y + y),
                to: p(centre.x + x, centre.y + y),
            })
        }
    }
}
#[test]
fn jpeg_to_pose_and_mark() {
    let board = SharedBench::default();
    let mut scene = Scene::new(187., 111., vec![], tags(), board.clone());
    scene.set(state(180., 0., 0.));
    add_grid(&board);
    let bed = grey(&scene.render());
    let dots = find_dots(&bed, W, H, W);
    assert_eq!(dots.len(), 80);
    let cal = Calibration::fit(&dots).unwrap();
    eprintln!("grid rms {}", cal.rms_px);
    let part = state(5., -5., 0.12);
    scene.set(part);
    let img = grey(&scene.render());
    let seen = detect(&img, W, H, W);
    assert_eq!(seen.len(), 4);
    let fit = track(&seen, &TagMap { tags: tags() }, &cal).unwrap();
    let target = p(92., 55.);
    board.lock().marks.push(Stroke {
        from: fit.to_galvo(target),
        to: fit.to_galvo(p(95., 55.)),
    });
    let mut motion = Motion::default();
    let roi = Bounds {
        min: p(875., 355.),
        max: p(1380., 750.),
    }
    .corners();
    assert!(motion.capture_reference(&img, W, H, W, &roi));
    scene.set(Bench { hand: true, ..part });
    let lines = scene.marks_on_face();
    assert_eq!(lines.len(), 1);
    eprintln!("centre error {}", lines[0].from.distance(target));
    assert!(lines[0].from.distance(target) < 0.25);
    let covered = grey(&scene.render());
    assert!(motion.update(&covered, W, H, W, &roi).obstructed > 0.1);
    scene.set(state(0., 0., 0.));
    assert_eq!(lines, scene.marks_on_face());
    assert_eq!(scene.marks_on_bed().len(), 1200);
}
#[test]
fn pointer_and_video() {
    let board = SharedBench::default();
    let mut scene = Scene::new(187., 111., vec![], tags(), board.clone());
    // Along the bed's middle, from left to right.
    let trail: Vec<_> = (0..5).map(|i| p(0., f64::from(8 - 2 * i))).collect();
    let cal = Calibration::default();
    let mut redness = |on: bool, at: Point| {
        board.lock().trail = if on { trail.clone() } else { vec![] };
        let rgb = JpegDecoder::new(ZCursor::new(scene.render()))
            .decode()
            .unwrap();
        let at = cal.to_picture(at);
        let index = 3 * (at.y as usize * W + at.x as usize);
        i32::from(rgb[index]) - i32::from(rgb[index + 1])
    };
    let (here, near, far) = (p(0., 0.), p(0., 1.), p(0., 7.));
    let off = redness(false, here);
    // Brightest where it is now, and fading behind.
    assert!(redness(true, here) > off + 40);
    let (near_on, far_on) = (redness(true, near), redness(true, far));
    assert!(near_on > redness(false, near) + 40);
    assert!(far_on > redness(false, far) && far_on < near_on);
    let timer = std::time::Instant::now();
    let n = if cfg!(debug_assertions) { 1 } else { 15 };
    for i in 0..n {
        scene.set(state(i as f64, 0., i as f64 * 0.03));
        std::hint::black_box(scene.render());
    }
    eprintln!("{:.1} fps", n as f64 / timer.elapsed().as_secs_f64());
}
#[test]
fn dots_stay_with_blank() {
    let board = SharedBench::default();
    let mut scene = Scene::new(150., 120., vec![], vec![], board.clone());
    add_grid(&board);
    let first = find_dots(&grey(&scene.render()), W, H, W);
    assert_eq!(first.len(), 80);
    scene.set(state(10., 5., 0.04));
    let next = find_dots(&grey(&scene.render()), W, H, W);
    assert_eq!(next.len(), 80);
    for ((_, a), (_, b)) in first.iter().zip(&next) {
        assert!((35. ..65.).contains(&a.distance(*b)));
    }
    scene.new_blank();
    assert!(find_dots(&grey(&scene.render()), W, H, W).is_empty());
}

#[test]
fn refine_from_jpegs() {
    let board = SharedBench::default();
    let mut scene = Scene::new(187., 111., vec![], tags(), board.clone());
    scene.set(state(180., 0., 0.));
    add_grid(&board);
    let dots = find_dots(&grey(&scene.render()), W, H, W);
    scene.clear_marks();
    let mut views = vec![];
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
        scene.set(state(x, y, a));
        let t = detect(&grey(&scene.render()), W, H, W);
        if Calibration::adds_view(&views, &t) {
            views.push(t)
        }
    }
    assert!(views.len() >= 6);
    let refined = Calibration::refine(&dots, &views).unwrap();
    let mut max_error = 0_f64;
    for (x, y, a) in [(-20., 53., -0.15), (-31., -49., 0.16), (10., 23., 0.21)] {
        scene.set(state(x, y, a));
        let seen = detect(&grey(&scene.render()), W, H, W);
        let fit = track(&seen, &TagMap { tags: tags() }, &refined).unwrap();
        let mut targets = vec![];
        for g in [
            p(0., 0.),
            p(32., 32.),
            p(-32., -32.),
            p(-32., 32.),
            p(32., -32.),
        ] {
            let target = fit.to_face(g);
            if (1. ..186.).contains(&target.x) && (1. ..110.).contains(&target.y) {
                board.lock().marks.push(Stroke {
                    from: g,
                    to: p(g.x + 0.1, g.y),
                });
                targets.push(target);
            }
        }
        let actual = scene.marks_on_face();
        assert_eq!(actual.len(), targets.len());
        for (line, q) in actual.iter().zip(targets) {
            let error = line.from.distance(q);
            max_error = max_error.max(error);
            if line.from.distance(p(93.5, 55.5)) < 10. {
                assert!(error < 0.1)
            }
        }
        scene.new_blank();
    }
    eprintln!(
        "refined JPEG registration with {} views, max error {max_error} mm",
        views.len()
    );
    assert!(max_error < 0.2);
}

/// Something small shows up clearly in the part of the face the laser can reach.
#[test]
fn a_small_object_in_the_field_is_noticed() {
    let mut scene = Scene::new(187., 111., vec![], tags(), SharedBench::default());
    scene.set(state(0., 0., 0.));
    let clean = grey(&scene.render());
    let face = scene.face_corners();
    let mut motion = Motion::default();
    motion.set_region(Some(Cells::of(|c| {
        ((c.x - 0.5) * 187.).abs() < 34. && ((c.y - 0.5) * 111.).abs() < 34.
    })));
    assert!(motion.capture_reference(&clean, W, H, W, &face));
    let seen = motion.update(&clean, W, H, W, &face);
    assert!(seen.nearby < 0.02 && seen.nearby_overlap > 0.99, "{seen:?}");
    // 20 by 50 mm in the middle.
    let mut covered = clean;
    let middle = p(
        face.iter().map(|c| c.x).sum::<f64>() / 4.,
        face.iter().map(|c| c.y).sum::<f64>() / 4.,
    );
    let px = face[0].distance(face[1]) / 187.;
    let (half_w, half_h) = ((10. * px) as usize, (25. * px) as usize);
    for y in middle.y as usize - half_h..middle.y as usize + half_h {
        let row = y * W + middle.x as usize;
        covered[row - half_w..row + half_w].fill(200);
    }
    motion.update(&covered, W, H, W, &face);
    let seen = motion.update(&covered, W, H, W, &face);
    assert!(seen.activity < 0.02, "{seen:?}");
    assert!(seen.obstructed < 0.12 && seen.nearby > 0.15, "{seen:?}");
}

/// Fine marks move against the sample points when the part turns. That is not a hand.
#[test]
fn turning_a_marked_part_is_not_an_obstruction() {
    let board = SharedBench::default();
    let mut scene = Scene::new(187., 111., vec![], tags(), board.clone());
    for x in [-45., 45.] {
        scene.set(state(0., x, 0.));
        let mut b = board.lock();
        for i in -300..300_i32 {
            for j in (-15..15).filter(|j| i.div_euclid(10) & 1 == j & 1) {
                let (u, v) = (i as f64 / 10., 2. * j as f64);
                b.marks.push(Stroke {
                    from: p(v, u),
                    to: p(v + 1., u),
                });
            }
        }
        drop(b);
        assert!(!scene.marks_on_face().is_empty());
    }
    let mut motion = Motion::default();
    scene.set(state(-10., 30., 0.16));
    let image = grey(&scene.render());
    let face = scene.face_corners();
    assert!(motion.capture_reference(&image, W, H, W, &face));
    for turned in [
        state(-9., 31., 0.17),
        state(10., -10., 0.73),
        state(0., 0., -0.6),
    ] {
        scene.set(turned);
        let image = grey(&scene.render());
        let seen = motion.update(&image, W, H, W, &scene.face_corners());
        eprintln!("{seen:?}");
        assert!(seen.valid && seen.obstructed < 0.03);
        scene.set(Bench {
            hand: true,
            ..turned
        });
        let image = grey(&scene.render());
        let seen = motion.update(&image, W, H, W, &scene.face_corners());
        eprintln!("with a hand {seen:?}");
        assert!(seen.obstructed > 0.12);
        // The hand stays where it is.
        let seen = motion.update(&image, W, H, W, &scene.face_corners());
        assert!(seen.activity < 0.02 && seen.obstructed > 0.12);
    }

    // Marks made since are left out, taken in, and nothing else with them.
    let mut marks = Cells::default();
    marks.add(&[(p(0.4, 0.5), p(0.6, 0.5))]);
    scene.set(Bench {
        hand: true,
        ..state(0., 0., 0.)
    });
    let image = grey(&scene.render());
    motion.set_marks(Some(marks.clone()));
    let before = motion.update(&image, W, H, W, &scene.face_corners());
    motion.accept_marks();
    let after = motion.update(&image, W, H, W, &scene.face_corners());
    assert!(before.obstructed > 0.12 && after.obstructed > 0.12);
    // With nearly everything marked there is nothing left to go by.
    let rows: Vec<_> = (0..100).map(|i| f64::from(i) / 100.).collect();
    marks.add(
        &rows
            .iter()
            .map(|&y| (p(0., y), p(1., y)))
            .collect::<Vec<_>>(),
    );
    motion.set_marks(Some(marks));
    let seen = motion.update(&image, W, H, W, &scene.face_corners());
    assert_eq!(seen.obstructed, 1.);
}

#[test]
fn scrap_shows_its_marks_until_they_are_cleared() {
    let board = SharedBench::default();
    let mut scrap = Scene::scrap(board.clone());
    let blank = grey(&scrap.render());
    assert!(detect(&blank, W, H, W).is_empty());
    add_grid(&board);
    let marked = grey(&scrap.render());
    let dots = find_dots(&marked, W, H, W);
    assert_eq!(dots.len(), 80);
    assert!(scrap.marks_on_bed().is_empty());
    // Where the camera model says the laser went.
    let cal = Calibration::default();
    let worst = dots
        .iter()
        .map(|&(g, at)| cal.to_picture(g).distance(at))
        .fold(0., f64::max);
    assert!(worst < 25., "{worst}");
    scrap.clear_marks();
    assert!(scrap.marks_on_face().is_empty());
    assert!(find_dots(&grey(&scrap.render()), W, H, W).is_empty());

    // Marks made while something else lay there are not on it.
    add_grid(&board);
    scrap.bring_back();
    assert!(scrap.marks_on_face().is_empty());
    add_grid(&board);
    assert_eq!(scrap.marks_on_face().len(), 1200);
}
