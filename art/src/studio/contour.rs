use super::{
    geometry::{polygons, Path},
    CompiledPass,
};
use shared::{Bounds, ObjId, OpKind, Point};

fn contains(ring: &[Point], p: Point) -> bool {
    let mut inside = false;
    let mut a = ring[ring.len() - 1];
    for &b in ring {
        if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y) {
            inside = !inside
        }
        a = b;
    }
    inside
}

// Arc-length intervals split edges as well as vertices. Centre each gap
// between two equal-length sections, keeping the seam inside a marked run.
fn tabbed(p: &[Point], count: u8, width: f64) -> Result<Vec<Vec<Point>>, String> {
    let edges = || p.iter().zip(p.iter().cycle().skip(1));
    let length: f64 = edges().map(|(a, b)| a.distance(*b)).sum();
    let pitch = length / f64::from(count);
    if !(width > 0. && width < pitch - 1e-6) {
        return Err("Holding tabs do not fit this outline".into());
    }
    let mut result = vec![Vec::new(); count as usize];
    let mut start = 0.;
    for (&a, &b) in edges() {
        let len = a.distance(b);
        let end = start + len;
        let at = |s: f64| {
            let t = ((s - start) / len).clamp(0., 1.);
            Point::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y))
        };
        for (i, line) in result.iter_mut().enumerate() {
            let lo = (pitch * i as f64 + width / 2.).max(start);
            let hi = (pitch * (i + 1) as f64 - width / 2.).min(end);
            if hi - lo > 1e-9 {
                if line.is_empty() {
                    line.push(at(lo))
                }
                line.push(at(hi))
            }
        }
        start = end;
    }
    if result.iter().any(|l| l.len() < 2) {
        return Err("The tabs leave no cuttable length".into());
    }
    Ok(result)
}

pub(super) fn build(
    pass: &mut CompiledPass,
    paths: Vec<(ObjId, Path)>,
    kind: OpKind,
) -> Result<(), String> {
    let (offset, closed_only, inner, tabs, width) = match kind {
        OpKind::Contour(c) => (c.kerf_offset_mm, c.closed_only, c.inner_first, 0, 0.),
        OpKind::Cut(c) => (
            c.kerf_offset_mm,
            false,
            c.inner_first,
            c.tab_count,
            c.tab_width_mm,
        ),
        _ => unreachable!(),
    };
    if !offset.is_finite() {
        return Err("Invalid kerf compensation".into());
    }
    let paths: Vec<_> = paths
        .into_iter()
        .filter(|(_, p)| !closed_only || p.closed)
        .collect();
    if paths.len() > 10000 {
        return Err("Too many contours in one operation".into());
    }
    let boxes: Vec<_> = paths
        .iter()
        .map(|(_, p)| Bounds::of(p.pts.iter().copied()).unwrap())
        .collect();
    let mut queue = Vec::new();
    for (i, (id, path)) in paths.iter().enumerate() {
        let depth = paths
            .iter()
            .enumerate()
            .filter(|(j, (_, other))| {
                i != *j
                    && other.closed
                    && boxes[*j].contains(boxes[i].min)
                    && boxes[*j].contains(boxes[i].max)
                    && contains(&other.pts, path.pts[0])
            })
            .count();
        let shell = depth % 2 == 0;
        let loops = if path.closed && offset != 0. {
            polygons(
                std::slice::from_ref(path),
                true,
                if shell { offset } else { -offset },
            )?
        } else {
            vec![path.clone()]
        };
        if loops.is_empty() {
            return Err("Kerf offset erased a contour".into());
        }
        for line in loops {
            if queue.len().saturating_add(usize::from(tabs.max(1))) > 10000 {
                return Err("Too many separate cut sections".into());
            }
            let rank = if inner { depth } else { 0 };
            if line.closed && shell && tabs > 0 {
                for pts in tabbed(&line.pts, tabs, width)? {
                    queue.push((rank, *id, Path { pts, closed: false }))
                }
            } else {
                queue.push((rank, *id, line))
            }
        }
    }
    // Nearest entry among the deepest remaining contours. Open paths may
    // reverse; closed paths keep their winding and rotate their start vertex.
    let mut here = Point::default();
    queue.sort_by_key(|q| q.0);
    while let Some((rank, _, _)) = queue.last() {
        let first = queue.partition_point(|q| q.0 < *rank);
        let mut best = (f64::INFINITY, first, 0);
        for (j, (_, _, line)) in queue.iter().enumerate().skip(first) {
            let step = if line.closed { 1 } else { line.pts.len() - 1 };
            for k in (0..line.pts.len()).step_by(step) {
                let d = here.distance(line.pts[k]);
                if d < best.0 {
                    best = (d, j, k)
                }
            }
        }
        let (_, id, mut path) = queue.swap_remove(best.1);
        if path.closed {
            path.pts.rotate_left(best.2)
        } else if best.2 > 0 {
            path.pts.reverse()
        }
        here = if path.closed {
            path.pts[0]
        } else {
            *path.pts.last().unwrap()
        };
        pass.polylines.push((id, path.pts, path.closed))
    }
    Ok(())
}
