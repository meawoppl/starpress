//! Geometry interchange. Coordinates stay local to each object. Preserve the
//! document transform hierarchy rather than baking a camera projection into it.
use super::geometry;
use shared::{Document, ObjId, ObjectKind, OpKind, PrimitiveShape, Rgba, SceneObject};
use std::{collections::HashMap, fmt::Write};

pub(super) fn escape(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            matches!(c, '\n' | '\r' | '\t') || c >= ' ' && c != '\u{fffe}' && c != '\u{ffff}'
        })
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
fn paint(attr: &str, c: Option<Rgba>) -> String {
    match c {
        None => format!(r#" {attr}="none""#),
        Some(v) => format!(
            r#" {attr}="{}" {attr}-opacity="{}""#,
            v.hex(),
            v.a as f64 / 255.
        ),
    }
}
fn shape(doc: &Document, o: &SceneObject, out: &mut String) {
    match &o.kind {
        ObjectKind::Vector {
            paths,
            fill_color,
            stroke_color,
            stroke_width_mm,
            ..
        } => {
            // Emit compound subpaths together so holes retain their winding.
            for set in paths.chunk_by(|a, b| a.even_odd == b.even_odd) {
                let rule = if set[0].even_odd {
                    "evenodd"
                } else {
                    "nonzero"
                };
                let _ = write!(
                    out,
                    r#"<path{}{} stroke-width="{}" fill-rule="{rule}" d=""#,
                    paint("fill", *fill_color),
                    paint("stroke", *stroke_color),
                    stroke_width_mm
                );
                for v in set {
                    out.push_str(&v.to_svg_d());
                    if v.closed && !matches!(v.cmds.last(), Some(shared::PathCmd::Close)) {
                        out.push('Z')
                    }
                }
                out.push_str("\"/>\n");
            }
        }
        ObjectKind::Primitive(s) => {
            let line = matches!(s, PrimitiveShape::Line { .. })
                || doc
                    .resolve_op(o.id)
                    .is_some_and(|(_, op)| matches!(op.kind, OpKind::Contour(_) | OpKind::Cut(_)));
            let c = o.swatch_color.unwrap_or(Rgba::rgb(0, 0, 0));
            let style = if line {
                format!(
                    r#"fill="none"{} stroke-width="0.1""#,
                    paint("stroke", Some(c))
                )
            } else {
                paint("fill", Some(c))
            };
            if let PrimitiveShape::Text { text, .. } = s {
                let _ = write!(out, "<desc>{}</desc>", escape(text));
            }
            if let Ok(path) = geometry::primitive(s, doc.world_affine(o.id)) {
                let _ = writeln!(out, r#"<path {style} d="{}"/>"#, path.to_svg());
            }
        }
        ObjectKind::Raster {
            asset_id,
            width_mm,
            height_mm,
            ..
        } => {
            // The locked interface supplies no bytes. Do not draw a placeholder
            // rectangle that a downstream machine could interpret as a cut.
            let _ = writeln!(
                out,
                r#"<desc>External bitmap {} ({} × {} mm), pixels unavailable</desc>"#,
                escape(asset_id),
                width_mm,
                height_mm
            );
        }
        ObjectKind::Group => {}
    }
}
fn children(
    doc: &Document,
    index: &HashMap<Option<ObjId>, Vec<&SceneObject>>,
    parent: Option<ObjId>,
    out: &mut String,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    for &o in index.get(&parent).into_iter().flatten() {
        let name = escape(&o.name);
        let visibility = if o.visible { "" } else { r#" display="none""# };
        let _ = writeln!(
            out,
            r#"<g id="obj-{}" inkscape:label="{name}" transform="{}"{visibility}><title>{name}</title>"#,
            o.id,
            o.transform.to_affine().svg_matrix()
        );
        shape(doc, o, out);
        children(doc, index, Some(o.id), out, depth + 1);
        out.push_str("</g>\n");
    }
}

pub(super) fn export(doc: &Document) -> String {
    let mut out = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" width="69mm" height="69mm" viewBox="-34.5 -34.5 69 69">"#,
    );
    let _ = writeln!(out, "<title>{}</title>", escape(&doc.name));
    let mut index = HashMap::<_, Vec<_>>::new();
    for o in &doc.objects {
        index.entry(o.parent).or_default().push(o)
    }
    for siblings in index.values_mut() {
        siblings.sort_by_key(|o| o.order)
    }
    children(doc, &index, None, &mut out, 0);
    out.push_str("</svg>\n");
    out
}
