//! Deterministic parametric starfield generator and workplace/workpiece alignment helpers
//! for Starpress's scriptable marking API.

use shared::{
    bed_in_field, Affine2D, Document, LaserOp, ObjId, ObjectKind, OpBinding, PathCmd, Point, Rgba,
    SceneObject, StarGlyph, StarKind, StarfieldSpec, Transform2D, VectorPath,
};
use std::collections::HashSet;
use std::f64::consts::{PI, TAU};

const MAX_STARS: usize = 2000;
const MAX_ATTEMPTS_PER_GLYPH: usize = 64;

/// Result of generating a parametric starfield into a [`Document`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StarfieldOutcome {
    pub added_ids: Vec<ObjId>,
    pub stars_placed: usize,
    pub skipped_out_of_field: usize,
}

/// Deterministic xorshift64* PRNG (no external crate dependency).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        let s = if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed ^ 0x517c_c1b7_2722_0a95
        };
        Self(s)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// Uniform float in `[0.0, 1.0)`.
    fn unit(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1_u64 << 53) as f64))
    }

    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        if hi <= lo {
            lo
        } else {
            lo + (hi - lo) * self.unit()
        }
    }
}

fn build_glyph_points(glyph: StarGlyph, inner_ratio: f64) -> Vec<Point> {
    let r = glyph.radius_mm.max(0.05);
    let rot = glyph.rotation_deg.to_radians();
    match glyph.kind {
        StarKind::Star4 => {
            // Smooth 4-point concave sparkle matching Starpress CF-nylon starfields.
            let ratio = inner_ratio.clamp(0.10, 0.65);
            let mut pts = Vec::with_capacity(32);
            let steps_per_arm = 8usize;
            for arm in 0..4 {
                let a0 = rot + (arm as f64) * (PI / 2.0);
                let a1 = rot + ((arm + 1) as f64) * (PI / 2.0);
                let p0 = Point::new(glyph.x + r * a0.cos(), glyph.y + r * a0.sin());
                let p2 = Point::new(glyph.x + r * a1.cos(), glyph.y + r * a1.sin());
                let mid = (a0 + a1) * 0.5;
                let ctrl = Point::new(
                    glyph.x + r * ratio * mid.cos(),
                    glyph.y + r * ratio * mid.sin(),
                );
                for s in 0..steps_per_arm {
                    let t = (s as f64) / (steps_per_arm as f64);
                    let mt = 1.0 - t;
                    pts.push(Point::new(
                        mt * mt * p0.x + 2.0 * mt * t * ctrl.x + t * t * p2.x,
                        mt * mt * p0.y + 2.0 * mt * t * ctrl.y + t * t * p2.y,
                    ));
                }
            }
            pts
        }
        StarKind::Star5 => {
            let ratio = inner_ratio.clamp(0.20, 0.65);
            let mut pts = Vec::with_capacity(10);
            for i in 0..10 {
                let a = rot - PI / 2.0 + (i as f64) * (PI / 5.0);
                let rad = if i % 2 == 0 { r } else { r * ratio };
                pts.push(Point::new(glyph.x + rad * a.cos(), glyph.y + rad * a.sin()));
            }
            pts
        }
        StarKind::Dot => {
            let segs = 16usize;
            let mut pts = Vec::with_capacity(segs);
            for i in 0..segs {
                let a = rot + (i as f64) * (TAU / segs as f64);
                pts.push(Point::new(glyph.x + r * a.cos(), glyph.y + r * a.sin()));
            }
            pts
        }
    }
}

fn polygon_to_vector_path(pts: &[Point]) -> Option<VectorPath> {
    let first = *pts.first()?;
    let mut cmds = Vec::with_capacity(pts.len() + 1);
    cmds.push(PathCmd::MoveTo(first));
    for &p in &pts[1..] {
        cmds.push(PathCmd::LineTo(p));
    }
    cmds.push(PathCmd::Close);
    Some(VectorPath {
        cmds,
        closed: true,
        even_odd: false,
    })
}

/// Generates a deterministic starfield into `doc`, applying `alignment` (local -> bed mm) and
/// optionally clipping out any stars that extend outside the `±34.5 mm` laser field.
pub fn generate(
    doc: &mut Document,
    name: &str,
    spec: &StarfieldSpec,
    alignment: Affine2D,
    op: Option<LaserOp>,
) -> Result<StarfieldOutcome, String> {
    if !spec.width_mm.is_finite()
        || !spec.height_mm.is_finite()
        || spec.width_mm <= 0.0
        || spec.height_mm <= 0.0
        || spec.width_mm > 500.0
        || spec.height_mm > 500.0
    {
        return Err("Starfield width_mm and height_mm must be between 0 and 500 mm.".into());
    }
    let total_requested =
        spec.points
            .len()
            .saturating_add(if spec.points.is_empty() || spec.scatter_with_points {
                spec.star_count.saturating_add(spec.dot_count)
            } else {
                0
            });
    if total_requested == 0 {
        return Err("Starfield specification requests 0 stars and 0 dots.".into());
    }
    if total_requested > MAX_STARS {
        return Err(format!(
            "Starfield requests {total_requested} glyphs; maximum is {MAX_STARS}."
        ));
    }

    let (x0, x1, y0, y1) = if spec.origin_centered {
        (
            -spec.width_mm * 0.5,
            spec.width_mm * 0.5,
            -spec.height_mm * 0.5,
            spec.height_mm * 0.5,
        )
    } else {
        (0.0, spec.width_mm, 0.0, spec.height_mm)
    };
    let margin = spec.margin_mm.max(0.0);
    let min_gap = spec.min_gap_mm.max(0.0);

    let mut placed_local: Vec<(f64, f64, f64)> = Vec::new();
    let mut glyphs: Vec<StarGlyph> = Vec::new();
    let mut skipped_out_of_field = 0usize;

    let try_accept = |glyph: StarGlyph,
                      placed_local: &mut Vec<(f64, f64, f64)>,
                      glyphs: &mut Vec<StarGlyph>,
                      skipped_out_of_field: &mut usize,
                      check_spacing: bool|
     -> bool {
        if !glyph.x.is_finite()
            || !glyph.y.is_finite()
            || !glyph.radius_mm.is_finite()
            || !glyph.rotation_deg.is_finite()
            || glyph.radius_mm <= 0.0
        {
            return false;
        }
        if check_spacing {
            if spec
                .keepouts
                .iter()
                .any(|k| k.hits(glyph.x, glyph.y, glyph.radius_mm + min_gap * 0.5))
            {
                return false;
            }
            if placed_local.iter().any(|&(px, py, pr)| {
                (glyph.x - px).hypot(glyph.y - py) < pr + glyph.radius_mm + min_gap
            }) {
                return false;
            }
        }
        let pts = build_glyph_points(glyph, spec.inner_ratio);
        if spec.clip_to_field && !pts.iter().all(|&p| bed_in_field(alignment.apply(p))) {
            *skipped_out_of_field += 1;
            return false;
        }
        placed_local.push((glyph.x, glyph.y, glyph.radius_mm));
        glyphs.push(glyph);
        true
    };

    // 1. Place explicit caller-provided stars first.
    for &g in &spec.points {
        try_accept(
            g,
            &mut placed_local,
            &mut glyphs,
            &mut skipped_out_of_field,
            false,
        );
    }

    // 2. Scatter procedural 4-point stars and circular dots (largest first for cleaner packing).
    if spec.points.is_empty() || spec.scatter_with_points {
        let mut rng = Rng::new(spec.seed);
        let min_s = spec.min_star_mm.clamp(0.15, 20.0);
        let max_s = spec.max_star_mm.clamp(min_s, 20.0);
        let min_d = spec.min_dot_mm.clamp(0.08, 10.0);
        let max_d = spec.max_dot_mm.clamp(min_d, 10.0);

        for _ in 0..spec.star_count {
            for _ in 0..MAX_ATTEMPTS_PER_GLYPH {
                // Bias slightly toward smaller stars for a natural night-sky distribution.
                let u = rng.unit();
                let r = min_s + (max_s - min_s) * (u * u);
                let lx0 = x0 + margin + r;
                let lx1 = x1 - margin - r;
                let ly0 = y0 + margin + r;
                let ly1 = y1 - margin - r;
                if lx1 <= lx0 || ly1 <= ly0 {
                    break;
                }
                let g = StarGlyph {
                    x: rng.range(lx0, lx1),
                    y: rng.range(ly0, ly1),
                    radius_mm: r,
                    kind: StarKind::Star4,
                    rotation_deg: 0.0,
                };
                if try_accept(
                    g,
                    &mut placed_local,
                    &mut glyphs,
                    &mut skipped_out_of_field,
                    true,
                ) {
                    break;
                }
            }
        }

        for _ in 0..spec.dot_count {
            for _ in 0..MAX_ATTEMPTS_PER_GLYPH {
                let r = rng.range(min_d, max_d);
                let lx0 = x0 + margin + r;
                let lx1 = x1 - margin - r;
                let ly0 = y0 + margin + r;
                let ly1 = y1 - margin - r;
                if lx1 <= lx0 || ly1 <= ly0 {
                    break;
                }
                let g = StarGlyph {
                    x: rng.range(lx0, lx1),
                    y: rng.range(ly0, ly1),
                    radius_mm: r,
                    kind: StarKind::Dot,
                    rotation_deg: 0.0,
                };
                if try_accept(
                    g,
                    &mut placed_local,
                    &mut glyphs,
                    &mut skipped_out_of_field,
                    true,
                ) {
                    break;
                }
            }
        }
    }

    if glyphs.is_empty() {
        return Err(
            "No stars fit inside the active field and keepout constraints. Check alignment, dimensions, or keepouts."
                .into(),
        );
    }

    let mut paths = Vec::with_capacity(glyphs.len());
    for g in &glyphs {
        let local_pts = build_glyph_points(*g, spec.inner_ratio);
        let bed_pts: Vec<Point> = local_pts.into_iter().map(|p| alignment.apply(p)).collect();
        if let Some(vp) = polygon_to_vector_path(&bed_pts) {
            paths.push(vp);
        }
    }

    let id = doc.alloc_id();
    let order = doc
        .objects
        .iter()
        .map(|o| o.order)
        .max()
        .map_or(0, |o| o.saturating_add(1));

    let binding = match op {
        Some(custom) => OpBinding::Custom(custom),
        None => OpBinding::ByColor,
    };

    doc.objects.push(SceneObject {
        id,
        name: if name.trim().is_empty() {
            "Starfield".into()
        } else {
            name.trim().to_string()
        },
        parent: None,
        visible: true,
        locked: false,
        order,
        transform: Transform2D::default(),
        kind: ObjectKind::Vector {
            paths,
            fill_color: Some(Rgba::rgb(255, 255, 255)),
            stroke_color: None,
            stroke_width_mm: 0.0,
            source_layer: Some("stars".into()),
        },
        op: binding,
        swatch_color: Some(Rgba::rgb(255, 255, 255)),
    });

    Ok(StarfieldOutcome {
        added_ids: vec![id],
        stars_placed: glyphs.len(),
        skipped_out_of_field,
    })
}

/// Decomposes an [`Affine2D`] into a [`Transform2D`] (exact for translation, rotation,
/// reflection, and axis-aligned scale).
pub fn affine_to_transform(m: Affine2D) -> Transform2D {
    let [a, b, c, d, e, f] = m.0;
    let sx = a.hypot(b).max(1e-6);
    let rotation = b.atan2(a);
    let det = a * d - b * c;
    let sy_mag = c.hypot(d).max(1e-6);
    let sy = if det < 0.0 { -sy_mag } else { sy_mag };
    Transform2D {
        tx: e,
        ty: f,
        rotation,
        sx,
        sy,
    }
}

/// Applies `alignment` (`local -> bed mm`) to the root objects in `added_ids`.
pub fn apply_alignment_to_roots(doc: &mut Document, added_ids: &[ObjId], alignment: Affine2D) {
    if alignment == Affine2D::IDENTITY {
        return;
    }
    let added_set: HashSet<ObjId> = added_ids.iter().copied().collect();
    for obj in &mut doc.objects {
        if !added_set.contains(&obj.id) {
            continue;
        }
        // Only transform top-level roots of the added subtree so children inherit automatically.
        let is_root = obj.parent.is_none_or(|p| !added_set.contains(&p));
        if !is_root {
            continue;
        }
        let combined = obj.transform.to_affine().then(alignment);
        obj.transform = affine_to_transform(combined);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::{compile_document, NoAssets};
    use shared::KeepoutZone;

    #[test]
    fn starfield_is_deterministic_respects_keepouts_and_compiles() {
        let spec = StarfieldSpec {
            width_mm: 44.0,
            height_mm: 30.0,
            seed: 42,
            star_count: 24,
            dot_count: 30,
            keepouts: vec![
                KeepoutZone::Rect {
                    x: -6.0,
                    y: -4.0,
                    width: 12.0,
                    height: 8.0,
                },
                KeepoutZone::Circle {
                    cx: 12.0,
                    cy: 0.0,
                    radius: 4.0,
                },
            ],
            ..StarfieldSpec::default()
        };
        let mut doc1 = Document::new("Stars A");
        let mut doc2 = Document::new("Stars B");
        let align = Transform2D {
            tx: 3.0,
            ty: -2.0,
            rotation: 15_f64.to_radians(),
            sx: 1.0,
            sy: 1.0,
        }
        .to_affine();

        let out1 = generate(&mut doc1, "Stars", &spec, align, None).unwrap();
        let out2 = generate(&mut doc2, "Stars", &spec, align, None).unwrap();
        assert_eq!(out1.stars_placed, out2.stars_placed);
        assert!(out1.stars_placed > 20);
        assert_eq!(doc1.objects, doc2.objects);

        let compiled = compile_document(&doc1, &NoAssets);
        assert!(compiled.preview.valid_to_arm);
        assert!(compiled.preview.out_of_field.is_empty());
        assert!(compiled.preview.total_strokes > 100);
    }

    #[test]
    fn starfield_clips_out_of_field_stars_after_alignment() {
        let spec = StarfieldSpec {
            width_mm: 40.0,
            height_mm: 40.0,
            clip_to_field: true,
            points: vec![
                StarGlyph {
                    x: 0.0,
                    y: 0.0,
                    radius_mm: 2.0,
                    kind: StarKind::Star4,
                    rotation_deg: 0.0,
                },
                StarGlyph {
                    x: 20.0,
                    y: 0.0,
                    radius_mm: 2.0,
                    kind: StarKind::Star4,
                    rotation_deg: 0.0,
                },
            ],
            ..StarfieldSpec::default()
        };
        let mut doc = Document::new("Clipped");
        // Shift +20 mm in X -> first star at +20 mm (inside ±34.5), second at +40 mm (clipped!).
        let out = generate(
            &mut doc,
            "Clipped",
            &spec,
            Transform2D::translate(20.0, 0.0).to_affine(),
            None,
        )
        .unwrap();
        assert_eq!(out.stars_placed, 1);
        assert_eq!(out.skipped_out_of_field, 1);
    }
}
