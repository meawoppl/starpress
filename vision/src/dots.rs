use crate::{finite, Calibration, Frame};
use shared::Point;

/// Centres of 1.6 mm diameter solid dots. Increasing galvo y, then x.
/// Missing positive corner serves as an orientation check.
pub fn grid() -> impl Iterator<Item = Point> {
    (-4..=4).flat_map(|y| {
        (-4..=4).filter_map(move |x| {
            (x != 4 || y != 4).then_some(Point::new((x * 8) as f64, (y * 8) as f64))
        })
    })
}
fn blob(frame: Frame, seed: Point) -> Option<(Point, f64)> {
    if !finite(seed)
        || seed.x < 24.
        || seed.y < 24.
        || seed.x > frame.w as f64 - 24.
        || seed.y > frame.h as f64 - 24.
    {
        return None;
    }
    let mut best = 0.;
    let mut centre = (0, 0);
    // Match the disk against a surrounding ring, allowing either polarity.
    let (x0, y0) = (seed.x.floor() as i32, seed.y.floor() as i32);
    let value = |x: i32, y: i32| frame.get(x as usize, y as usize) as f64;
    let ring = |x: i32, y: i32| {
        (value(x + 6, y)
            + value(x - 6, y)
            + value(x, y + 6)
            + value(x, y - 6)
            + value(x - 4, y - 4)
            + value(x - 4, y + 4)
            + value(x + 4, y - 4)
            + value(x + 4, y + 4))
            / 8.
    };
    for y in y0 - 3..=y0 + 3 {
        for x in x0 - 3..=x0 + 3 {
            if (x - x0).pow(2) + (y - y0).pow(2) > 10 {
                continue;
            }
            let inner = (value(x, y)
                + value(x - 2, y)
                + value(x + 2, y)
                + value(x, y - 2)
                + value(x, y + 2))
                / 5.;
            let score = inner - ring(x, y);
            if score.abs() > f64::abs(best) {
                best = score;
                centre = (x, y)
            }
        }
    }
    if best.abs() < 10. {
        return None;
    }
    let (x, y) = centre;
    let bg = ring(x, y);
    // Reject streaks (e.g. wood grain) that cross the outer ring.
    let outer = [
        (6, 0),
        (-6, 0),
        (0, 6),
        (0, -6),
        (4, 4),
        (-4, -4),
        (-4, 4),
        (4, -4),
    ];
    if outer
        .iter()
        .any(|&(i, j)| (value(x + i, y + j) - bg).abs() > 0.48 * best.abs() + 3.)
    {
        return None;
    }
    let (mut sx, mut sy, mut mass, mut area) = (0., 0., 0., 0);
    for j in -6..=6 {
        for i in -6..=6 {
            let weight = ((value(x + i, y + j) - bg) / best - 0.15).clamp(0., 0.85);
            if weight > 0.35 {
                area += 1
            }
            sx += i as f64 * weight;
            sy += j as f64 * weight;
            mass += weight;
        }
    }
    if !(18..=80).contains(&area) {
        return None;
    }
    let p = Point::new(x as f64 + 0.5 + sx / mass, y as f64 + 0.5 + sy / mass);
    (p.distance(seed) < 3.5).then_some((p, best))
}
pub fn find_dots(luma: &[u8], w: usize, h: usize, stride: usize) -> Vec<(Point, Point)> {
    find_dots_with(luma, w, h, stride, &Calibration::default())
}
// Extract possible centres once, independently of the nominal lattice.
fn candidates(f: Frame, c: Point) -> Vec<(Point, f64)> {
    if !finite(c) || c.x < 0. || c.y < 0. || c.x >= f.w as f64 || c.y >= f.h as f64 {
        return vec![];
    }
    let mut out: Vec<(Point, f64)> = vec![];
    for y in ((c.y as usize).saturating_sub(320).max(24)
        ..(c.y as usize + 320).min(f.h.saturating_sub(24)))
        .step_by(3)
    {
        for x in ((c.x as usize).saturating_sub(320).max(24)
            ..(c.x as usize + 320).min(f.w.saturating_sub(24)))
            .step_by(3)
        {
            let bg = (f.get(x - 6, y) as i32
                + f.get(x + 6, y) as i32
                + f.get(x, y + 6) as i32
                + f.get(x, y - 6) as i32)
                / 4;
            if (bg - f.get(x, y) as i32).abs() < 9 {
                continue;
            }
            let Some((q, contrast)) = blob(f, Point::new(x as f64 + 0.5, y as f64 + 0.5)) else {
                continue;
            };
            if let Some(hit) = out
                .iter_mut()
                .find(|(v, _)| (q.y - v.y).abs() < 5. && (q.x - v.x).abs() < 5.)
            {
                if hit.1.abs() < contrast.abs() {
                    *hit = (q, contrast)
                }
            } else {
                out.push((q, contrast));
                if out.len() > 640 {
                    return vec![];
                }
            }
        }
    }
    out
}
fn sub(a: Point, b: Point) -> Point {
    Point::new(a.x - b.x, a.y - b.y)
}
// Estimate one pitch vector from differences near the expected direction.
// A uniform shift cancels. Medians suppress isolated false positives.
fn pitch(points: &[Point], nominal: Point) -> Option<Point> {
    let mut dx = vec![];
    let mut dy = vec![];
    for &a in points {
        for &b in points {
            let d = sub(b, a);
            if (d.x - nominal.x).abs() < 9. && d.distance(nominal) < 9. {
                dx.push(d.x);
                dy.push(d.y);
            }
        }
    }
    if dx.len() < 32 {
        return None;
    }
    let median = |v: &mut Vec<f64>| {
        let n = v.len() / 2;
        *v.select_nth_unstable_by(n, f64::total_cmp).1
    };
    Some(Point::new(median(&mut dx), median(&mut dy)))
}
fn lattice(points: &[Point], seed: &Calibration) -> Option<Vec<(Point, Point)>> {
    let c = seed.to_picture(Point::default());
    let u = pitch(points, sub(seed.to_picture(Point::new(8., 0.)), c))?;
    let v = pitch(points, sub(seed.to_picture(Point::new(0., 8.)), c))?;
    let det = u.x * v.y - u.y * v.x;
    if det.abs() < 400. {
        return None;
    }
    let offset = |i: f64, j: f64| Point::new(u.x * i + v.x * j, u.y * i + v.y * j);
    // Each candidate near the centre could be the origin or one of
    // its neighbours. Cluster equivalent origins, including a missing centre.
    let mut origins: Vec<Point> = vec![];
    for &p in points {
        if p.distance(c) > 160. {
            continue;
        }
        for i in -1..=1 {
            for j in -1..=1 {
                let o = sub(p, offset(i as f64, j as f64));
                if o.distance(c) < 108. && !origins.iter().any(|q| q.distance(o) < 7.) {
                    origins.push(o)
                }
            }
        }
    }
    let mut ranked = vec![];
    for o in origins {
        let mut cells = [None; 81];
        let mut duplicate = false;
        for &p in points {
            let d = sub(p, o);
            let i = ((d.x * v.y - d.y * v.x) / det).round();
            let j = ((u.x * d.y - u.y * d.x) / det).round();
            if i.abs() > 4. || j.abs() > 4. || d.distance(offset(i, j)) > 11. {
                continue;
            }
            let slot = (j as i32 + 4) * 9 + i as i32 + 4;
            if cells[slot as usize].replace(p).is_some() {
                duplicate = true
            }
        }
        let n = cells.iter().flatten().count();
        if n >= 62 {
            ranked.push((n, o, cells, duplicate))
        }
    }
    ranked.sort_by_key(|x| std::cmp::Reverse(x.0));
    let &(n, o, cells, duplicate) = ranked.first()?;
    if n < 68
        || duplicate
        || cells[80].is_some()
        || ranked
            .iter()
            .any(|other| other.1.distance(o) > 16. && other.0 + 4 >= n)
    {
        return None;
    }
    Some(
        grid()
            .zip(cells)
            .filter_map(|(g, q)| q.map(|p| (g, p)))
            .collect(),
    )
}
/// Everything that looks like a dot, grid or not. Works from the first dot on.
pub fn find_blobs(
    luma: &[u8],
    w: usize,
    h: usize,
    stride: usize,
    seed: &Calibration,
) -> Vec<Point> {
    let Some(f) = Frame::new(luma, w, h, stride) else {
        return vec![];
    };
    let hits = candidates(f, seed.to_picture(Point::default()));
    hits.into_iter().map(|h| h.0).collect()
}
/// Recover the shifted grid from its two pitch vectors and the missing
/// positive corner. Reject rival translations, polarity ties and duplicates.
pub fn find_dots_with(
    luma: &[u8],
    w: usize,
    h: usize,
    stride: usize,
    seed: &Calibration,
) -> Vec<(Point, Point)> {
    let Some(f) = Frame::new(luma, w, h, stride) else {
        return vec![];
    };
    let hits = candidates(f, seed.to_picture(Point::default()));
    let mut result = vec![];
    for sign in [-1., 1.] {
        let points: Vec<_> = hits
            .iter()
            .filter(|h| h.1 * sign > 0.)
            .map(|h| h.0)
            .collect();
        if points.len() < 68 {
            continue;
        }
        if let Some(pairs) = lattice(&points, seed) {
            if !result.is_empty() {
                return vec![];
            }
            result = pairs;
        }
    }
    result
}

/// Pixel score measuring how strongly a pixel gained red light relative to a pointer-off frame.
/// Handles both vivid red spots and saturated white cores surrounded by a red halo.
#[inline]
fn pointer_delta_score(bg_rgb: &[u8], lit_rgb: &[u8], idx: usize) -> i32 {
    let dr = (lit_rgb[idx] as i32 - bg_rgb[idx] as i32).max(0);
    let dg = (lit_rgb[idx + 1] as i32 - bg_rgb[idx + 1] as i32).max(0);
    let db = (lit_rgb[idx + 2] as i32 - bg_rgb[idx + 2] as i32).max(0);
    let peak = dr.max(dg).max(db);
    if peak < 16 {
        return 0;
    }
    let energy = (dr + dg + db) / 2;
    (peak - 16) + (energy - 16).max(0)
}

/// Finds the sub-pixel centre `(x, y)` (with first pixel centre at `(0.5, 0.5)`) of a single
/// pilot aiming laser dot (blue 450 nm, red 650 nm, green, or saturated white core) by
/// differencing a pointer-off RGB background against a pointer-on RGB frame.
pub fn find_red_dot(bg_rgb: &[u8], lit_rgb: &[u8], w: usize, h: usize) -> Option<Point> {
    let n = w.checked_mul(h)?.checked_mul(3)?;
    if w < 48 || h < 48 || bg_rgb.len() != n || lit_rgb.len() != n {
        return None;
    }
    // Coarse 2x2 pass taking max per 2x2 cell so small dots are never missed.
    let (gw, gh) = (w / 2, h / 2);
    let mut coarse = vec![0i32; gw * gh];
    for gy in 0..gh {
        let y0 = gy * 2;
        for gx in 0..gw {
            let x0 = gx * 2;
            let mut m = 0;
            for dy in 0..2 {
                let row = (y0 + dy) * w;
                for dx in 0..2 {
                    let idx = (row + x0 + dx) * 3;
                    m = m.max(pointer_delta_score(bg_rgb, lit_rgb, idx));
                }
            }
            coarse[gy * gw + gx] = m;
        }
    }

    // 5x5 box sum (10x10 full-res pixels) to suppress isolated sensor noise.
    let margin = 6usize;
    if gw <= margin * 2 || gh <= margin * 2 {
        return None;
    }
    let mut best_sum = 0i32;
    let mut best_pos = (0usize, 0usize);
    let mut peaks: Vec<(i32, usize, usize)> = Vec::new();
    for gy in margin..(gh - margin) {
        for gx in margin..(gw - margin) {
            // Fast skip when centre pixel is dark.
            if coarse[gy * gw + gx] < 16 {
                continue;
            }
            let mut sum = 0i32;
            for dy in -2i32..=2 {
                let row = (gy as i32 + dy) as usize * gw;
                for dx in -2i32..=2 {
                    sum += coarse[row + (gx as i32 + dx) as usize];
                }
            }
            if sum > best_sum {
                best_sum = sum;
                best_pos = (gx, gy);
            }
            if sum >= 120 {
                peaks.push((sum, gx, gy));
            }
        }
    }
    if best_sum < 160 {
        return None;
    }
    // Reject ambiguous frames with a competing second spot far outside the dot's own bloom halo.
    let exclude_r = (gw / 16).max(24);
    let mut second_sum = 0i32;
    for &(sum, gx, gy) in &peaks {
        if gx.abs_diff(best_pos.0) > exclude_r || gy.abs_diff(best_pos.1) > exclude_r {
            second_sum = second_sum.max(sum);
        }
    }
    if best_sum < second_sum + second_sum / 2 + 120 {
        return None;
    }

    // Full-resolution sub-pixel centroid in a +/-24 px window around the peak, locking onto the
    // upper 50% core so wide bloom halos do not skew the centre.
    let cx = best_pos.0 * 2 + 1;
    let cy = best_pos.1 * 2 + 1;
    let x_lo = cx.saturating_sub(24);
    let x_hi = (cx + 24).min(w - 1);
    let y_lo = cy.saturating_sub(24);
    let y_hi = (cy + 24).min(h - 1);

    let mut local_max = 0i32;
    for y in y_lo..=y_hi {
        for x in x_lo..=x_hi {
            local_max = local_max.max(pointer_delta_score(bg_rgb, lit_rgb, (y * w + x) * 3));
        }
    }
    if local_max < 25 {
        return None;
    }
    let thresh = (local_max * 50 / 100).max(16);
    let (mut sx, mut sy, mut sw) = (0.0f64, 0.0f64, 0.0f64);
    for y in y_lo..=y_hi {
        for x in x_lo..=x_hi {
            let s = pointer_delta_score(bg_rgb, lit_rgb, (y * w + x) * 3);
            if s >= thresh {
                let wt = f64::from(s);
                sx += (x as f64 + 0.5) * wt;
                sy += (y as f64 + 0.5) * wt;
                sw += wt;
            }
        }
    }
    (sw > 0.0).then_some(Point::new(sx / sw, sy / sw))
}

#[cfg(test)]
mod red_dot_tests {
    use super::*;

    #[test]
    fn finds_red_dot_subpixel_on_textured_background() {
        let (w, h) = (160, 120);
        let mut bg = vec![0u8; w * h * 3];
        // Textured background including a static bright red patch that must be ignored.
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) * 3;
                bg[idx] = if x < 40 {
                    220
                } else {
                    ((x * 3 + y * 5) % 120) as u8
                };
                bg[idx + 1] = ((x * 2 + y * 7) % 110) as u8;
                bg[idx + 2] = ((x * 5 + y * 3) % 100) as u8;
            }
        }
        assert!(find_red_dot(&bg, &bg, w, h).is_none());

        let mut lit = bg.clone();
        let target = Point::new(103.3, 67.7);
        for y in 0..h {
            for x in 0..w {
                let d2 = (x as f64 + 0.5 - target.x).powi(2) + (y as f64 + 0.5 - target.y).powi(2);
                let glow = (-d2 / 8.0).exp();
                let core = (-d2 / 1.5).exp();
                let idx = (y * w + x) * 3;
                lit[idx] = (bg[idx] as f64 + 230.0 * glow).min(255.0) as u8;
                lit[idx + 1] = (bg[idx + 1] as f64 + 140.0 * core).min(255.0) as u8;
                lit[idx + 2] = (bg[idx + 2] as f64 + 100.0 * core).min(255.0) as u8;
            }
        }
        let got = find_red_dot(&bg, &lit, w, h).expect("red dot should be found");
        assert!(
            got.distance(target) < 0.35,
            "expected near {target:?}, got {got:?}"
        );
    }

    #[test]
    fn finds_blue_dot_with_saturated_white_core_and_wide_bloom() {
        let (w, h) = (320, 240);
        // Dark matte CF-nylon bed background (luma ~5) with mild camera AE drift (+6).
        let bg = vec![5u8; w * h * 3];
        let mut lit = vec![11u8; w * h * 3];
        let target = Point::new(187.6, 112.4);
        for y in 0..h {
            for x in 0..w {
                let d2 = (x as f64 + 0.5 - target.x).powi(2) + (y as f64 + 0.5 - target.y).powi(2);
                let bloom = (-d2 / 140.0).exp(); // Wide 450 nm blue halo
                let core = (-d2 / 6.0).exp(); // Saturated white-blue core
                let idx = (y * w + x) * 3;
                lit[idx] = (lit[idx] as f64 + 245.0 * core).min(255.0) as u8;
                lit[idx + 1] = (lit[idx + 1] as f64 + 245.0 * core + 60.0 * bloom).min(255.0) as u8;
                lit[idx + 2] = (lit[idx + 2] as f64 + 250.0 * (core + bloom)).min(255.0) as u8;
            }
        }
        let got = find_red_dot(&bg, &lit, w, h).expect("blue dot should be found");
        assert!(
            got.distance(target) < 0.35,
            "expected near {target:?}, got {got:?}"
        );
    }
}
