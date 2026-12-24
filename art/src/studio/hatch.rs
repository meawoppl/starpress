use super::{
    geometry::{polygons, Path, MAX_SEGMENTS},
    CompiledPass,
};
use shared::{FillParams, ObjId, Point};

/// Rotate into scan coordinates. Bin edge intersections by row, using a half-open
/// endpoint convention so a shared vertex never toggles parity twice by accident.
fn scan(
    pass: &mut CompiledPass,
    id: ObjId,
    paths: &[Path],
    params: FillParams,
    angle: f64,
) -> Result<(), String> {
    let pitch = params.pitch_mm;
    let (s, c) = angle.to_radians().sin_cos();
    let rotate = |p: Point| Point::new(c * p.x + s * p.y, c * p.y - s * p.x);
    let bed = |x: f64, y: f64| Point::new(c * x - s * y, s * x + c * y);
    let mut rows = std::collections::BTreeMap::<i64, Vec<f64>>::new();
    let mut hits = 0;
    for path in paths {
        let mut a = rotate(*path.pts.last().ok_or("Empty contour")?);
        for b in path.pts.iter().copied().map(rotate) {
            let (lo, hi) = if a.y < b.y { (a, b) } else { (b, a) };
            let index = |y: f64| (y / pitch - 0.5).ceil() as i64;
            for i in index(lo.y)..index(hi.y) {
                hits += 1;
                if hits > 2 * MAX_SEGMENTS {
                    return Err("Too many hatch intersections".into());
                }
                let y = (i as f64 + 0.5) * pitch;
                rows.entry(i)
                    .or_default()
                    .push(lo.x + (hi.x - lo.x) * (y - lo.y) / (hi.y - lo.y));
            }
            a = b;
        }
    }
    // Resolve winding before scanning, so the resulting boundaries alternate.
    let mut lines = Vec::with_capacity(hits / 2);
    for (i, mut xs) in rows {
        xs.sort_by(f64::total_cmp);
        if xs.len() % 2 != 0 {
            return Err("Incomplete fill boundary".into());
        }
        let y = (i as f64 + 0.5) * pitch;
        for pair in xs.as_chunks::<2>().0 {
            if pair[1] - pair[0] < 1e-8 {
                continue;
            }
            let band = ((pair[0] + pair[1]) / 10.).floor() as i64;
            let rev = params.bidirectional && i.rem_euclid(2) == 1;
            let (x1, x2) = if rev {
                (pair[1], pair[0])
            } else {
                (pair[0], pair[1])
            };
            lines.push((
                band,
                if band % 2 == 0 { i } else { -i },
                if rev { -x1 } else { x1 },
                bed(x1, y),
                bed(x2, y),
            ));
        }
    }
    lines.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)).then(a.2.total_cmp(&b.2)));
    let begin = pass.strokes.len();
    let here = pass.strokes.last().map_or(Point::default(), |s| s.2);
    pass.strokes
        .extend(lines.into_iter().map(|(_, _, _, a, b)| (id, a, b)));
    optimize(&mut pass.strokes[begin..], here, params.bidirectional);
    Ok(())
}

pub(super) fn fill(
    pass: &mut CompiledPass,
    id: ObjId,
    paths: &[Path],
    parity: bool,
    p: FillParams,
) -> Result<(), String> {
    if !(0.02..=2.).contains(&p.pitch_mm)
        || !p.angle_deg.is_finite()
        || !p.cross_angle_deg.is_finite()
        || p.inset_mm < 0.
    {
        return Err("Fill needs finite angles, nonnegative inset and 0.02–2 mm pitch".into());
    }
    let poly = polygons(paths, parity, -p.inset_mm)?;
    scan(pass, id, &poly, p, p.angle_deg)?;
    if p.cross_hatch {
        scan(pass, id, &poly, p, p.cross_angle_deg)?
    }
    if p.outline_pass {
        for path in polygons(paths, parity, 0.)? {
            pass.polylines.push((id, path.pts, true))
        }
    }
    Ok(())
}

type Segment = (ObjId, Point, Point);
fn jump_length(lines: &[Segment], mut here: Point) -> f64 {
    let mut sum = 0.;
    for &(_, a, b) in lines {
        sum += here.distance(a);
        here = b
    }
    sum
}

// Greedy endpoint search within consecutive spatial bands. Bound work for
// dense fills on the Pi and keep the old order if it already travels less.
pub(super) fn optimize(lines: &mut [Segment], mut here: Point, reversible: bool) {
    for window in lines.chunks_mut(512) {
        let mut pool = window.to_vec();
        let mut ordered = Vec::with_capacity(pool.len());
        let mut at = here;
        while !pool.is_empty() {
            let mut best = (f64::INFINITY, 0, false);
            let dist = |p: Point| (p.x - at.x).powi(2) + (p.y - at.y).powi(2);
            for (i, &(_, a, b)) in pool.iter().enumerate() {
                let d = dist(a);
                if d < best.0 {
                    best = (d, i, false)
                }
                if reversible {
                    let d = dist(b);
                    if d < best.0 {
                        best = (d, i, true)
                    }
                }
            }
            let (id, mut a, mut b) = pool.swap_remove(best.1);
            if best.2 {
                std::mem::swap(&mut a, &mut b)
            }
            ordered.push((id, a, b));
            at = b;
        }
        if jump_length(&ordered, here) < jump_length(window, here) {
            window.copy_from_slice(&ordered);
        }
        here = window[window.len() - 1].2;
    }
}
