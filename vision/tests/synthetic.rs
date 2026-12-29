use apriltag_sys as c;
use shared::{Point, Pose, TagMap, TagPlacement, TagSeen};
use vision::*;
const W: usize = 2028;
const H: usize = 1520;
const S: usize = 2048;
fn p(x: f64, y: f64) -> Point {
    Point::new(x, y)
}
fn square(x: f64, y: f64, side: f64) -> [Point; 4] {
    [
        p(x, y),
        p(x + side, y),
        p(x + side, y + side),
        p(x, y + side),
    ]
}
fn camera(g: Point) -> Point {
    let z = 1. + 0.00035 * g.x - 0.00022 * g.y;
    let u = (106.03 + 0.3917 * g.x - 4.7737 * g.y) / z;
    let v = (-215.26 - 4.4121 * g.x - 0.4674 * g.y) / z;
    let radial = 1. - 0.024 * (u * u + v * v) / 250000.;
    p(1014. + u * radial, 760. + v * radial)
}
fn ideal() -> Calibration {
    Calibration::fit(&grid().map(|g| (g, camera(g))).collect::<Vec<_>>()).unwrap()
}
fn noise(seed: &mut u32) -> f64 {
    *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    (*seed >> 8) as f64 / 16777216. - 0.5
}
#[test]
fn robust_projective_radial() {
    let mut seed = 99;
    let pairs: Vec<_> = grid()
        .enumerate()
        .map(|(i, g)| {
            let q = camera(g);
            (
                g,
                p(
                    q.x + noise(&mut seed) * 0.3 + if i % 7 == 0 { 23. } else { 0. },
                    q.y + noise(&mut seed) * 0.3,
                ),
            )
        })
        .collect();
    let cal = Calibration::fit(&pairs).unwrap();
    assert_eq!(cal.inliers, 68);
    assert!(cal.rms_px < 0.17);
    let json = serde_json::to_string(&cal).unwrap();
    let c: Calibration = serde_json::from_str(&json).unwrap();
    for i in -35..=35 {
        for j in -35..=35 {
            let g = p(i as f64, j as f64);
            assert!(c.to_galvo(camera(g)).distance(g) < 0.1);
            assert!(c.to_galvo(c.to_picture(g)).distance(g) < 1e-7)
        }
    }
    assert!(Calibration::fit(&pairs[..3]).is_none());
    assert!(Calibration::fit(&[(p(1., 1.), p(2., 2.)); 10]).is_none());
}
#[test]
fn dots_fit() {
    let mut frame = vec![64; S * H];
    let mut seed = 123;
    for g in grid() {
        let q = camera(g);
        for j in q.y as usize - 8..q.y as usize + 9 {
            for i in q.x as usize - 8..q.x as usize + 9 {
                let d = p(i as f64 + 0.5, j as f64 + 0.5).distance(q);
                frame[j * S + i] =
                    (64. + 30. * ((4.7 - d) / 2.).clamp(0., 1.) + noise(&mut seed) * 5.) as u8;
            }
        }
    }
    for neg in [false, true] {
        if neg {
            for v in &mut frame {
                *v = 255 - *v
            }
        }
        let pairs = find_dots(&frame, W, H, S);
        assert_eq!(pairs.len(), 80);
        let cal = Calibration::fit(&pairs).unwrap();
        assert!(cal.rms_px < 0.25, "{}", cal.rms_px);
        for ((g, q), expected) in pairs.iter().zip(grid()) {
            assert_eq!(*g, expected);
            assert!(q.distance(camera(expected)) < 0.35);
            assert!(cal.to_galvo(camera(expected)).distance(expected) < 0.1)
        }
    }
}
fn render(id: u32) -> [u8; 100] {
    // Use the bundled family's canonical bitmap independently of decode.
    unsafe {
        let fam = c::tag36h11_create();
        assert!(id < (*fam).ncodes);
        let code = *(*fam).codes.add(id as usize);
        let mut cells = [255; 100];
        for i in 0..36 {
            let (x, y) = (*(*fam).bit_x.add(i) as usize, *(*fam).bit_y.add(i) as usize);
            cells[10 * (y + 1) + x + 1] = if code & (1 << (35 - i)) > 0 { 255 } else { 0 };
        }
        for i in 1..=8 {
            for j in [1, 8] {
                cells[10 * i + j] = 0;
                cells[10 * j + i] = 0
            }
        }
        c::tag36h11_destroy(fam);
        cells
    }
}
fn tag(frame: &mut [u8], cal: &Calibration, fit: Fit, t: &TagPlacement, size: f64) {
    let bits = render(t.id);
    let centre = camera(fit.to_galvo(p(t.corners[0].x + size / 2., t.corners[0].y + size / 2.)));
    let r = (size * 5.5) as usize;
    let mut seed = 658;
    let samples = [(-1., 1.), (0., 2.), (1., 1.)];
    for y in centre.y as usize - r..centre.y as usize + r {
        for x in centre.x as usize - r..centre.x as usize + r {
            let mut pixel = 0.;
            let mut inside = false;
            for (dy, wy) in samples {
                for (dx, wx) in samples {
                    let face = fit.to_face(
                        cal.to_galvo(p(x as f64 + 0.5 + dx * 0.87, y as f64 + 0.5 + dy * 0.87)),
                    );
                    let u = ((face.x - t.corners[0].x) * 8. / size + 1.).floor() as i32;
                    let v = ((face.y - t.corners[0].y) * 8. / size + 1.).floor() as i32;
                    if (0..10).contains(&u) && (0..10).contains(&v) {
                        inside = true;
                        if bits[(10 * v + u) as usize] > 0 {
                            pixel += wx * wy
                        }
                    }
                }
            }
            if !inside {
                continue;
            }
            frame[y * S + x] = (55. + pixel * 2. + noise(&mut seed) * 5.).round() as u8;
        }
    }
}
#[test]
fn detect_blurred_low_contrast() {
    let cal = ideal();
    for (size, angle, inverted) in [(8., 0.21, false), (8., -1.77, true), (25.4, 2.4, false)] {
        let f = Fit {
            pose: Pose {
                x: 0.3,
                y: 0.2,
                angle,
            },
            scale: 1.037,
            rms_mm: 0.,
            tags_used: 0,
        };
        let k = if size > 10. { 23. } else { 21. };
        let map = TagMap {
            tags: vec![(-k, -k), (k, -k), (k, k), (-k, k)]
                .into_iter()
                .enumerate()
                .map(|(i, (x, y))| TagPlacement {
                    id: i as u32 + 12,
                    corners: square(x - size / 2., y - size / 2., size),
                })
                .collect(),
        };
        let mut seed = 41;
        let mut frame: Vec<_> = (0..S * H)
            .map(|_| (55. + noise(&mut seed) * 6.).round() as u8)
            .collect();
        for t in &map.tags {
            tag(&mut frame, &cal, f, t, size)
        }
        if inverted {
            for v in &mut frame {
                *v = 255 - *v
            }
        }
        let now = std::time::Instant::now();
        let tags = if inverted {
            detect_inverted(&frame, W, H, S)
        } else {
            detect(&frame, W, H, S)
        };
        eprintln!(
            "detect {:?} {:?}",
            now.elapsed(),
            tags.iter().map(|t| t.id).collect::<Vec<_>>()
        );
        assert_eq!(tags.len(), 4);
        for (t, s) in tags.iter().zip(&map.tags) {
            for (q, a) in t.corners.iter().zip(s.corners) {
                assert!(
                    q.distance(camera(f.to_galvo(a))) < 1.25,
                    "{q:?} {:?}",
                    camera(f.to_galvo(a))
                );
            }
        }
        let mut seed = 734;
        let measured = Calibration::fit(
            &grid()
                .map(|g| {
                    let q = camera(g);
                    (
                        g,
                        p(q.x + noise(&mut seed) * 0.4, q.y + noise(&mut seed) * 0.4),
                    )
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let estimate = track(&tags, &map, &measured).unwrap();
        assert_eq!(estimate.tags_used, 4);
        assert!((estimate.scale - f.scale).abs() < 0.002);
        let centre = estimate.to_galvo(p(0., 0.)).distance(f.to_galvo(p(0., 0.)));
        let edge = square(-35., -35., 70.)
            .map(|x| estimate.to_galvo(x).distance(f.to_galvo(x)))
            .into_iter()
            .fold(0., f64::max);
        eprintln!("centre {centre} edge {edge}, fit {estimate:?}");
        assert!(centre < 0.1 && edge < 0.2);
    }
}
#[test]
fn learn_and_extend() {
    let cal = ideal();
    let f = Fit {
        pose: Pose {
            x: 40.,
            y: 90.,
            angle: 0.13,
        },
        scale: 0.94,
        rms_mm: 0.,
        tags_used: 0,
    };
    let image = |a: [Point; 4]| a.map(|v| cal.to_picture(f.to_galvo(v)));
    let seen = |id, x, y| TagSeen {
        id,
        corners: image(square(x, y, 8.)),
        known: false,
    };
    let a = seen(0, 12., 10.);
    let b = seen(1, 90., 20.);
    let c = seen(2, 175., 95.);
    let mut map = learn(
        std::slice::from_ref(&a),
        image([p(0., 0.), p(187., 0.), p(187., 111.), p(0., 111.)]),
        &cal,
        187.,
        111.,
    )
    .unwrap();
    assert!(extend(std::slice::from_ref(&b), &mut map, &cal).is_none());
    extend(&[a.clone(), b.clone()], &mut map, &cal).unwrap();
    extend(&[b.clone(), c.clone()], &mut map, &cal).unwrap();
    assert_eq!(map.tags.len(), 3);
    let fit = track(&[a.clone(), b.clone(), seen(2, 38., 64.)], &map, &cal).unwrap();
    assert_eq!(fit.tags_used, 2);
    assert!((fit.scale - 0.94).abs() < 1e-6);
    assert!(fit.to_face(f.to_galvo(p(172., 19.))).distance(p(172., 19.)) < 0.001);
    assert!(track(&[a.clone(), a], &map, &cal).is_none());
    assert!(track(&[b, seen(2, 30., 30.)], &map, &cal).is_none());
}
#[test]
fn obstruction_and_drift() {
    let mut m = Motion::default();
    let quad = square(20., 20., 400.);
    let mut img = vec![41; 512 * 512];
    assert!(!m.update(&img, 512, 512, 512, &quad).valid);
    assert!(m.capture_reference(&img, 512, 512, 512, &quad));
    img.fill(49);
    for y in 90..96 {
        img[y * 512 + 200..y * 512 + 206].fill(255)
    }
    let a = m.update(&img, 512, 512, 512, &quad);
    assert!(a.valid && a.activity == 0. && a.obstructed == 0.);
    for y in 90..190 {
        img[y * 512 + 200..y * 512 + 350].fill(110)
    }
    let a = m.update(&img, 512, 512, 512, &quad);
    assert!(a.activity > 0.08 && a.obstructed > 0.08);
    let a = m.update(&img, 512, 512, 512, &quad);
    assert_eq!(a.activity, 0.);
    assert!(a.obstructed > 0.08);
    assert!(!m.update(&img[..100], 512, 512, 512, &quad).valid);
}
#[test]
fn bad_frames() {
    assert!(detect(&[], W, H, S).is_empty());
    assert!(detect(&[0; 512], 16, 16, usize::MAX).is_empty());
    assert!(find_dots(&[], W, H, S).is_empty());
    assert!(detect(&[0; 256], 16, 16, 16).is_empty());
}

#[test]
fn shifted_lattice() {
    for scale in [0.92, 1.08] {
        let mut seed = 555;
        let mut img: Vec<_> = (0..H * S)
            .map(|_| (110. + noise(&mut seed) * 6.) as u8)
            .collect();
        let target = |g| {
            let d = camera(g);
            let (x, y) = ((d.x - 1120.) * scale, (d.y - 545.) * scale);
            let (s, c) = 0.047_f64.sin_cos();
            p(1180. + x * c - y * s, 485. + x * s + y * c)
        };
        let draw = |img: &mut [u8], q: Point| {
            for y in q.y as usize - 6..q.y as usize + 7 {
                for x in q.x as usize - 6..q.x as usize + 7 {
                    let d = p(x as f64 + 0.5, y as f64 + 0.5).distance(q);
                    img[y * S + x] -= (34. * ((3.6 * scale + 0.9 - d) / 1.8).clamp(0., 1.)) as u8;
                }
            }
        };
        for g in grid() {
            if g != Point::default() {
                draw(&mut img, target(g))
            }
        }
        let t = std::time::Instant::now();
        let pairs = find_dots(&img, W, H, S);
        eprintln!("lattice {scale} {:?}", t.elapsed());
        assert_eq!(pairs.len(), 79);
        for (g, q) in pairs {
            assert!(target(g).distance(q) < 0.35)
        }
        draw(&mut img, target(p(32., 32.)));
        assert!(find_dots(&img, W, H, S).is_empty());
    }
}

#[test]
fn partial_face_uses_only_common_samples() {
    let mut m = Motion::default();
    let mut img = vec![40; 512 * 512];
    let left = square(-160., 20., 400.);
    let right = square(272., 20., 400.);
    let too_little = square(-164., 20., 400.);
    assert!(m.capture_reference(&img, 512, 512, 512, &left));
    let a = m.update(&img, 512, 512, 512, &right);
    assert!(a.valid);
    assert_eq!(a.visible_fraction, 0.6);
    assert_eq!(a.reference_overlap, 0.2);
    assert_eq!(a.obstructed, 0.);
    // The central 20% overlaps. An obstruction over half of that common
    // band occupies only 10% of the full face.
    for y in 20..420 {
        img[y * 512 + 432..y * 512 + 472].fill(127)
    }
    let a = m.update(&img, 512, 512, 512, &right);
    assert!(a.valid && a.obstructed > 0.48 && a.obstructed <= 0.5);
    assert!((0.15..0.18).contains(&a.activity));
    let b = m.update(&img, 512, 512, 512, &right);
    assert_eq!(b.activity, 0.);
    assert_eq!(a.obstructed, b.obstructed);
    let bad = m.update(&img, 512, 512, 512, &too_little);
    assert!(!bad.valid);
    assert_eq!(bad.visible_fraction, 0.59);
    assert_eq!((bad.activity, bad.obstructed), (1., 1.));
    assert!(!m.capture_reference(&img, 512, 512, 512, &too_little));
    assert!(!m.update(&img, 512, 512, 512, &right).valid);
}

#[test]
fn framing_pointer_mask_ignores_glare_but_keeps_hand_detection() {
    let mut m = Motion::default();
    let quad = square(20., 20., 400.);
    let mut img = vec![6; 512 * 512]; // Dark bed (matching real CF-nylon enclosure)
    assert!(m.capture_reference(&img, 512, 512, 512, &quad));

    // Mask a 6-cell halo around a framing square at [0.15..0.85, 0.15..0.85].
    let mut mask = vision::Cells::default();
    let segs = [
        (p(0.15, 0.15), p(0.85, 0.15)),
        (p(0.85, 0.15), p(0.85, 0.85)),
        (p(0.85, 0.85), p(0.15, 0.85)),
        (p(0.15, 0.85), p(0.15, 0.15)),
    ];
    mask.add_wide(&segs, 6);
    m.set_ignore(Some(mask));

    // Bright sweeping red framing laser along the top edge (y = 20 + 0.15*400 = 80, ±8 px bloom)
    // plus mild global AE drift (+18 luma).
    img.fill(24);
    for y in 72..88 {
        img[y * 512 + 76..y * 512 + 364].fill(255);
    }
    let a = m.update(&img, 512, 512, 512, &quad);
    assert!(
        a.valid && a.activity == 0.0 && a.obstructed == 0.0,
        "framing glare should be ignored: {a:?}"
    );

    // Next frame: framing laser sweeps to the bottom edge (y = 360) — still zero false motion.
    img.fill(10);
    for y in 352..368 {
        img[y * 512 + 76..y * 512 + 364].fill(255);
    }
    let b = m.update(&img, 512, 512, 512, &quad);
    assert!(
        b.valid && b.activity == 0.0 && b.obstructed == 0.0,
        "sweeping framing glare should stay ignored: {b:?}"
    );

    // A hand entering the centre of the bed is STILL clearly detected.
    for y in 150..290 {
        img[y * 512 + 150..y * 512 + 310].fill(140);
    }
    let c = m.update(&img, 512, 512, 512, &quad);
    assert!(
        c.valid && c.activity > 0.15 && c.obstructed > 0.15,
        "hand in bed must still be caught: {c:?}"
    );
}
