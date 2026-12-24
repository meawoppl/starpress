use i_overlay::{
    core::fill_rule::FillRule,
    float::simplify::SimplifyShape,
    mesh::{
        outline::offset::OutlineOffset,
        style::{LineJoin, OutlineStyle},
    },
};
use kurbo::{Affine, BezPath, PathEl, Shape};
use shared::{Affine2D, ObjectKind, PathCmd, Point, PrimitiveShape};

#[derive(Debug, Clone)]
pub(super) struct Path {
    pub pts: Vec<Point>,
    pub closed: bool,
}
pub(super) const MAX_SEGMENTS: usize = 1_000_000;
const TOL: f64 = 0.02;

pub(super) fn flatten(kind: &ObjectKind, t: Affine2D) -> Result<(Vec<Path>, bool), String> {
    let mut b = BezPath::new();
    let mut parity = None;
    match kind {
        ObjectKind::Vector { paths, .. } => {
            for v in paths {
                if parity.replace(v.even_odd).is_some_and(|p| p != v.even_odd) {
                    return Err("Mixed winding rules must be separate objects".into());
                }
                let mut active = false;
                for cmd in &v.cmds {
                    match *cmd {
                        PathCmd::MoveTo(p) => {
                            active = true;
                            b.move_to((p.x, p.y))
                        }
                        _ if !active => return Err("Path missing initial MoveTo".into()),
                        PathCmd::LineTo(p) => b.line_to((p.x, p.y)),
                        PathCmd::QuadTo(a, p) => b.quad_to((a.x, a.y), (p.x, p.y)),
                        PathCmd::CubicTo(a, c, p) => b.curve_to((a.x, a.y), (c.x, c.y), (p.x, p.y)),
                        PathCmd::Close => {
                            b.close_path();
                            active = false
                        }
                    }
                }
                if active && v.closed {
                    b.close_path();
                }
            }
        }
        ObjectKind::Primitive(shape) => b = primitive(shape, t)?,
        _ => return Err("This operation requires vector artwork".into()),
    }
    b.apply_affine(Affine::new(t.0));
    if b.elements().len() > MAX_SEGMENTS
        || b.elements().iter().any(|e| {
            let invalid =
                |p: kurbo::Point| !p.is_finite() || p.x.abs() > 100_000. || p.y.abs() > 100_000.;
            match *e {
                PathEl::MoveTo(p) | PathEl::LineTo(p) => invalid(p),
                PathEl::QuadTo(p, q) => invalid(p) || invalid(q),
                PathEl::CurveTo(p, q, r) => invalid(p) || invalid(q) || invalid(r),
                PathEl::ClosePath => false,
            }
        })
    {
        return Err("Invalid or excessively large vector geometry".into());
    }
    let mut out = Vec::new();
    let mut pts = vec![];
    let finish = |out: &mut Vec<Path>, pts: &mut Vec<Point>, closed: bool| {
        pts.dedup_by(|p, q| p.distance(*q) < 1e-8);
        if closed && pts.len() > 1 && pts[0].distance(*pts.last().unwrap()) < 1e-8 {
            pts.pop();
        }
        if pts.len() >= if closed { 3 } else { 2 } {
            out.push(Path {
                pts: std::mem::take(pts),
                closed,
            })
        } else {
            pts.clear()
        }
    };
    let mut n = 0;
    kurbo::flatten(b, TOL, |el| {
        n += 1;
        if n > MAX_SEGMENTS {
            return;
        }
        match el {
            PathEl::MoveTo(p) => {
                finish(&mut out, &mut pts, false);
                pts.push(Point::new(p.x, p.y))
            }
            PathEl::LineTo(p) => pts.push(Point::new(p.x, p.y)),
            PathEl::ClosePath => finish(&mut out, &mut pts, true),
            _ => unreachable!(),
        }
    });
    if n > MAX_SEGMENTS {
        return Err("Too many flattened points".into());
    }
    finish(&mut out, &mut pts, false);
    for path in &mut out {
        simplify(path)
    }
    Ok((out, parity.unwrap_or(false)))
}

pub(super) fn primitive(s: &PrimitiveShape, t: Affine2D) -> Result<BezPath, String> {
    use PrimitiveShape::*;
    let mut path = BezPath::new();
    let positive = |v: f64| v.is_finite() && v > 0.;
    let [a, b, c, d, ..] = t.0;
    let tol = TOL / (a.hypot(b) + c.hypot(d)).max(1.);
    match *s {
        Rect {
            width: w,
            height: h,
            corner_radius: r,
        } if positive(w) && positive(h) && r >= 0. && r.is_finite() => {
            path = kurbo::RoundedRect::new(0., 0., w, h, r.min(w.min(h) / 2.)).to_path(tol)
        }
        Ellipse {
            width: w,
            height: h,
        } if positive(w) && positive(h) => {
            path = kurbo::Ellipse::new((w / 2., h / 2.), (w / 2., h / 2.), 0.).to_path(tol)
        }
        Line { x2, y2 } => {
            path.move_to((0., 0.));
            path.line_to((x2, y2))
        }
        Polygon { sides, radius: r } if (3..=4096).contains(&sides) && positive(r) => {
            path.move_to((r, 0.));
            for i in 1..sides {
                let (sin, cos) = (std::f64::consts::TAU * i as f64 / sides as f64).sin_cos();
                path.line_to((r * (1. + sin), r * (1. - cos)))
            }
            path.close_path();
        }
        QrCode {
            ref payload,
            size_mm,
            invert,
        } if positive(size_mm) && !payload.is_empty() => {
            if payload.len() > 1024 {
                return Err("QR payload too long".into());
            }
            let code = qrcode::QrCode::new(payload.as_bytes()).map_err(|e| e.to_string())?;
            let n = code.width() + 8;
            let step = size_mm / n as f64;
            let dark = |x, y| {
                (4..n - 4).contains(&x)
                    && (4..n - 4).contains(&y)
                    && code[(x - 4, y - 4)] == qrcode::Color::Dark
            };
            for y in 0..n {
                let mut x = 0;
                while x < n {
                    if dark(x, y) == invert {
                        x += 1;
                        continue;
                    }
                    let start = x;
                    while x < n && dark(x, y) != invert {
                        x += 1
                    }
                    let (l, r, u, v) = (
                        start as f64 * step,
                        x as f64 * step,
                        y as f64 * step,
                        (y + 1) as f64 * step,
                    );
                    path.move_to((l, u));
                    path.line_to((r, u));
                    path.line_to((r, v));
                    path.line_to((l, v));
                    path.close_path()
                }
            }
        }
        Text {
            ref text,
            font_size_mm: h,
            letter_spacing,
        } if positive(h) && letter_spacing.is_finite() => {
            if text.len() > 4096 || !text.bytes().all(|b| matches!(b, 32..=126 | b'\r' | b'\n')) {
                return Err("Use printable ASCII text, up to 4096 characters".into());
            }
            let font = ttf_parser::Face::parse(epaint_default_fonts::HACK_REGULAR, 0)
                .map_err(|e| e.to_string())?;
            let scale = h / font.units_per_em() as f64;
            for (row, line) in text.split('\n').enumerate() {
                for (i, ch) in line.chars().filter(|&ch| ch != '\r').enumerate() {
                    if ch == ' ' {
                        continue;
                    }
                    let glyph = font.glyph_index(ch).ok_or("Missing glyph")?;
                    let mut glyph_path = Glyph(BezPath::new());
                    font.outline_glyph(glyph, &mut glyph_path)
                        .ok_or("No glyph outline")?;
                    let x = i as f64 * (0.65 * h + letter_spacing);
                    glyph_path.0.apply_affine(Affine::new([
                        scale,
                        0.,
                        0.,
                        -scale,
                        x,
                        (0.78 + 1.25 * row as f64) * h,
                    ]));
                    path.extend(glyph_path.0);
                }
            }
        }
        _ => return Err("Invalid primitive dimensions or contents".into()),
    }
    Ok(path)
}

struct Glyph(BezPath);
impl ttf_parser::OutlineBuilder for Glyph {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((x as f64, y as f64))
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((x as f64, y as f64))
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.0.quad_to((a as f64, b as f64), (x as f64, y as f64))
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.0.curve_to(
            (a as f64, b as f64),
            (c as f64, d as f64),
            (x as f64, y as f64),
        )
    }
    fn close(&mut self) {
        self.0.close_path()
    }
}

/// Resolve winding before offsetting so holes shrink when their shell grows.
pub(super) fn polygons(paths: &[Path], even_odd: bool, offset: f64) -> Result<Vec<Path>, String> {
    if !offset.is_finite() || offset.abs() > 100. {
        return Err("Invalid offset".into());
    }
    let rings: Vec<Vec<[f64; 2]>> = paths
        .iter()
        .filter(|p| p.pts.len() >= 3)
        .map(|p| p.pts.iter().map(|p| [p.x, p.y]).collect())
        .collect();
    if rings.is_empty() {
        return Ok(vec![]);
    }
    let mut shapes = rings.simplify_shape(if even_odd {
        FillRule::EvenOdd
    } else {
        FillRule::NonZero
    });
    if offset != 0. && !shapes.is_empty() {
        shapes = shapes.outline(&OutlineStyle::new(offset).line_join(LineJoin::Miter(0.51)));
    }
    Ok(shapes
        .into_iter()
        .flatten()
        .map(|ring| Path {
            closed: true,
            pts: ring.into_iter().map(|[x, y]| Point::new(x, y)).collect(),
        })
        .collect())
}

// Iterative Ramer-Douglas-Peucker, in final bed coordinates. For closed paths
// keep the original seam and the vertex farthest from it, then simplify both arcs.
pub(super) fn simplify(path: &mut Path) {
    const EPS2: f64 = 0.005 * 0.005;
    let n = path.pts.len();
    if n <= 2 + usize::from(path.closed) {
        return;
    }
    let pts = &path.pts;
    let mut keep = vec![false; n];
    keep[0] = true;
    let mut todo = if path.closed {
        let k = (1..n)
            .max_by(|&a, &b| pts[a].distance(pts[0]).total_cmp(&pts[b].distance(pts[0])))
            .unwrap();
        keep[k] = true;
        vec![(0, k), (k, n)]
    } else {
        keep[n - 1] = true;
        vec![(0, n - 1)]
    };
    // Bound work on pathological zigzags. Retain the original if the budget runs out.
    let mut budget = 64 * n;
    while let Some((lo, hi)) = todo.pop() {
        if hi - lo > budget {
            return;
        }
        budget -= hi - lo;
        let (a, b) = (pts[lo], pts[hi % n]);
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let denom = (dx * dx + dy * dy).max(f64::MIN_POSITIVE);
        let mut worst = EPS2;
        let mut at = lo;
        for (offset, p) in pts[lo + 1..hi].iter().enumerate() {
            let (x, y) = (p.x - a.x, p.y - a.y);
            let t = ((x * dx + y * dy) / denom).clamp(0., 1.);
            let d = (x - t * dx).powi(2) + (y - t * dy).powi(2);
            if d > worst {
                worst = d;
                at = lo + 1 + offset
            }
        }
        if at > lo {
            keep[at] = true;
            todo.extend([(lo, at), (at, hi)])
        }
    }
    if path.closed && keep.iter().filter(|&&k| k).count() < 3 {
        return;
    }
    let mut flags = keep.into_iter();
    path.pts.retain(|_| flags.next().unwrap());
}
