use super::ImportOutcome;
use kurbo::{BezPath, Shape};
use shared::{
    ColorRule, Document, LaserOp, ObjId, ObjectKind, OpBinding, OpKind, PathCmd, Point,
    PrimitiveShape, Rgba, SceneObject, Transform2D, VectorPath,
};
use std::collections::HashMap;
use usvg::{
    tiny_skia_path::{PathSegment, Transform},
    Group, ImageKind, Node, Paint, Resolvers,
};

const MM: f64 = 25.4 / 96.;

struct Import<'a> {
    doc: &'a mut Document,
    labels: HashMap<String, String>,
    text: HashMap<String, Editable>,
    out: ImportOutcome,
    bounds: Option<kurbo::Rect>,
}
fn color(p: &Paint, opacity: f32) -> Option<Rgba> {
    if let Paint::Color(c) = p {
        Some(Rgba::rgba(
            c.red,
            c.green,
            c.blue,
            (255. * opacity).round() as u8,
        ))
        .filter(|v| v.is_visible())
    } else {
        None
    }
}
fn scale(t: Transform) -> f64 {
    (f64::from(t.sx) * f64::from(t.sy) - f64::from(t.kx) * f64::from(t.ky))
        .abs()
        .sqrt()
        * MM
}

impl Import<'_> {
    fn warn(&mut self, msg: &str) {
        if self.out.warnings.len() < 100 && !self.out.warnings.iter().any(|w| w == msg) {
            self.out.warnings.push(msg.into())
        }
    }
    fn add(&mut self, parent: Option<ObjId>, name: String, kind: ObjectKind) -> ObjId {
        let id = self.doc.alloc_id();
        self.doc.objects.push(SceneObject {
            id,
            parent,
            name,
            order: self.doc.objects.len() as i32,
            kind,
            locked: false,
            visible: true,
            transform: Transform2D::default(),
            op: OpBinding::ByColor,
            swatch_color: None,
        });
        self.out.added_ids.push(id);
        id
    }
    fn include(&mut self, r: kurbo::Rect) {
        self.bounds = Some(self.bounds.map_or(r, |b| b.union(r)))
    }
    fn binding(&mut self, c: Rgba, stroke: bool) -> OpBinding {
        if let Some(rule) = self.doc.match_color_rule(c) {
            // Black stroke-only artwork must stay a centreline even if black
            // is already assigned to filled areas.
            if stroke && matches!(rule.op.kind, OpKind::Fill(_)) {
                return OpBinding::Custom(LaserOp::default_contour());
            }
            return OpBinding::ByColor;
        }
        let id = self.doc.alloc_id();
        let (op, priority, letter) = if stroke {
            (LaserOp::default_contour(), 30, "L")
        } else {
            (LaserOp::default(), 20, "F")
        };
        let mut n = self.doc.color_rules.len() + 1;
        while self
            .doc
            .color_rules
            .iter()
            .any(|r| r.badge == format!("{letter}{n}"))
        {
            n += 1
        }
        self.doc.color_rules.push(ColorRule {
            id,
            name: format!("{} · {}", c.hex(), op.kind.label()),
            color: c,
            badge: format!("{letter}{n}"),
            priority,
            op,
        });
        OpBinding::ByColor
    }

    fn path(&mut self, p: &usvg::Path, parent: ObjId, layer: &str, alpha: f32, reference: bool) {
        let fill = p
            .fill()
            .and_then(|f| color(f.paint(), alpha * f.opacity().get()));
        let stroke = p
            .stroke()
            .and_then(|s| color(s.paint(), alpha * s.opacity().get()));
        if p.fill()
            .is_some_and(|f| !matches!(f.paint(), Paint::Color(_)))
            || p.stroke()
                .is_some_and(|s| !matches!(s.paint(), Paint::Color(_)))
        {
            self.warn("Gradient or pattern paint skipped. Convert it to solid colors first.");
        }
        if p.stroke().is_some_and(|s| s.dasharray().is_some()) {
            self.warn("Dashed strokes skipped. Expand dashes to paths first.");
            return;
        }
        if fill.is_none() && stroke.is_none() {
            return;
        }
        if alpha < 1. || fill.or(stroke).is_some_and(|c| c.a < 255) {
            self.warn(
                "Opacity affects display only. Laser settings come from the assigned operation.",
            )
        }
        if let Some(text) = self.text.get(p.id()).cloned() {
            self.editable(p, parent, text, fill, stroke, reference);
            return;
        }
        let even_odd = p
            .fill()
            .is_some_and(|f| f.rule() == usvg::FillRule::EvenOdd);
        let t = p.abs_transform();
        let point = |mut p: usvg::tiny_skia_path::Point| {
            t.map_point(&mut p);
            Point::new(p.x as f64 * MM, p.y as f64 * MM)
        };
        let pair = |p: Point| (p.x, p.y);
        let mut curve = BezPath::new();
        let mut cmds = vec![];
        let mut paths = vec![];
        let finish = |paths: &mut Vec<VectorPath>, cmds: &mut Vec<PathCmd>| {
            if cmds.len() >= 2 {
                paths.push(VectorPath {
                    closed: matches!(cmds.last(), Some(PathCmd::Close)),
                    cmds: std::mem::take(cmds),
                    even_odd,
                })
            }
            cmds.clear()
        };
        for segment in p.data().segments() {
            let cmd = match segment {
                PathSegment::MoveTo(a) => {
                    finish(&mut paths, &mut cmds);
                    curve.move_to(pair(point(a)));
                    PathCmd::MoveTo(point(a))
                }
                PathSegment::LineTo(a) => {
                    curve.line_to(pair(point(a)));
                    PathCmd::LineTo(point(a))
                }
                PathSegment::QuadTo(a, b) => {
                    curve.quad_to(pair(point(a)), pair(point(b)));
                    PathCmd::QuadTo(point(a), point(b))
                }
                PathSegment::CubicTo(a, b, c) => {
                    curve.curve_to(pair(point(a)), pair(point(b)), pair(point(c)));
                    PathCmd::CubicTo(point(a), point(b), point(c))
                }
                PathSegment::Close => {
                    curve.close_path();
                    PathCmd::Close
                }
            };
            cmds.push(cmd)
        }
        finish(&mut paths, &mut cmds);
        if paths.is_empty() {
            return;
        }
        self.include(curve.bounding_box());
        let name = self.labels.get(p.id()).cloned().unwrap_or_else(|| {
            if p.id().is_empty() {
                "Path".into()
            } else {
                p.id().into()
            }
        });
        let width = p.stroke().map_or(0., |s| s.width().get() as f64 * scale(t));
        let split = fill.is_some() && stroke.is_some() && fill != stroke;
        for line in [false, true] {
            if line && !split {
                break;
            }
            let swatch = if line { stroke } else { fill.or(stroke) }.unwrap();
            let op = if reference {
                OpBinding::Custom(LaserOp::reference())
            } else {
                self.binding(swatch, line || fill.is_none())
            };
            let vector = ObjectKind::Vector {
                paths: paths.clone(),
                fill_color: if line { None } else { fill },
                stroke_color: if split && !line { None } else { stroke },
                stroke_width_mm: if split && !line { 0. } else { width },
                source_layer: Some(layer.into()),
            };
            self.add(
                Some(parent),
                if line {
                    format!("{name} · stroke")
                } else {
                    name.clone()
                },
                vector,
            );
            let object = self.doc.objects.last_mut().unwrap();
            object.swatch_color = Some(swatch);
            object.op = op;
        }
    }

    fn editable(
        &mut self,
        p: &usvg::Path,
        parent: ObjId,
        text: Editable,
        fill: Option<Rgba>,
        stroke: Option<Rgba>,
        reference: bool,
    ) {
        let Some(r) = p.bounding_box() else { return };
        let t = p.abs_transform();
        let (a, b, c, d) = (t.sx as f64, t.ky as f64, t.kx as f64, t.sy as f64);
        let (sx, sy) = (a.hypot(b), c.hypot(d));
        if sx * sy == 0. || (a * c + b * d).abs() > 1e-5 * sx * sy {
            self.warn("Skewed SVG text skipped. Convert it to outlines first.");
            return;
        }
        let h = r.height() as f64;
        let width = text.value.len() as f64 * 0.65 * h;
        let (x, y) = (
            r.left() as f64 - text.anchor * width,
            r.top() as f64 - 0.78 * h,
        );
        let transform = Transform2D {
            tx: (a * x + c * y + t.tx as f64) * MM,
            ty: (b * x + d * y + t.ty as f64) * MM,
            rotation: b.atan2(a),
            sx: sx / sy,
            sy: (a * d - b * c).signum(),
        };
        let shape = PrimitiveShape::Text {
            text: text.value,
            font_size_mm: h * sy * MM,
            letter_spacing: 0.,
        };
        let world = transform.to_affine();
        for p in shape.local_bounds().corners() {
            let p = world.apply(p);
            self.include(kurbo::Rect::new(p.x, p.y, p.x, p.y))
        }
        let swatch = fill.or(stroke).unwrap();
        let op = if reference {
            OpBinding::Custom(LaserOp::reference())
        } else {
            self.binding(swatch, fill.is_none())
        };
        self.add(Some(parent), text.name, ObjectKind::Primitive(shape));
        let o = self.doc.objects.last_mut().unwrap();
        o.op = op;
        o.swatch_color = Some(swatch);
        o.transform = transform;
        self.warn("Editable SVG text uses the bundled Hack font. Verify spacing and alignment.");
        if fill.is_some() && stroke.is_some() {
            self.warn("Text has both stroke and fill. The fill sets its operation.")
        }
    }

    fn image(&mut self, p: &usvg::Image, parent: ObjId, reference: bool) {
        let (ImageKind::JPEG(data) | ImageKind::PNG(data)) = p.kind() else {
            return;
        };
        let t = p.abs_transform();
        let (a, b, c, d) = (t.sx as f64, t.ky as f64, t.kx as f64, t.sy as f64);
        let (sx, sy) = (a.hypot(b), c.hypot(d));
        if sx * sy == 0. || (a * c + b * d).abs() > 1e-5 * sx * sy {
            self.warn("Skewed bitmap skipped. Flatten its transform first.");
            return;
        }
        let transform = Transform2D {
            tx: t.tx as f64 * MM,
            ty: t.ty as f64 * MM,
            rotation: b.atan2(a),
            sx: 1.,
            sy: (a * d - b * c).signum(),
        };
        let (w, h) = (p.size().width(), p.size().height());
        let hash = data.iter().fold(0xcbf29ce484222325_u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        });
        let asset_id = format!("img-{hash:016x}");
        if !self
            .out
            .embedded_images
            .iter()
            .any(|(id, _)| id == &asset_id)
        {
            self.out
                .embedded_images
                .push((asset_id.clone(), data.as_ref().clone()))
        }
        let kind = ObjectKind::Raster {
            asset_id,
            width_px: w as u32,
            height_px: h as u32,
            width_mm: w as f64 * sx * MM,
            height_mm: h as f64 * sy * MM,
        };
        let r = p.abs_bounding_box();
        self.include(kurbo::Rect::new(
            r.left() as f64 * MM,
            r.top() as f64 * MM,
            r.right() as f64 * MM,
            r.bottom() as f64 * MM,
        ));
        self.add(Some(parent), "Bitmap".into(), kind);
        let last = self.doc.objects.last_mut().unwrap();
        last.transform = transform;
        if reference {
            last.op = OpBinding::Custom(LaserOp::reference())
        }
    }

    fn walk(
        &mut self,
        g: &Group,
        parent: ObjId,
        layer: &str,
        alpha: f32,
        reference: bool,
        depth: usize,
    ) -> Result<(), String> {
        if depth > 60 {
            return Err("SVG group hierarchy too deep".into());
        }
        for child in g.children() {
            if self.out.added_ids.len() > 20000 {
                return Err("SVG has too many objects".into());
            }
            match child {
                Node::Group(group) if group.opacity().get() == 0. => continue,
                Node::Group(group) => {
                    if group.clip_path().is_some()
                        || group.mask().is_some()
                        || !group.filters().is_empty()
                    {
                        self.warn("Clipped, masked or filtered artwork skipped. Flatten the effect before importing.");
                        continue;
                    }
                    let label = self
                        .labels
                        .get(group.id())
                        .cloned()
                        .or_else(|| (!group.id().is_empty()).then(|| group.id().to_string()));
                    let next = label.as_ref().map_or(parent, |n| {
                        self.add(Some(parent), n.clone(), ObjectKind::Group)
                    });
                    self.walk(
                        group,
                        next,
                        label.as_deref().unwrap_or(layer),
                        alpha * group.opacity().get(),
                        reference || group.id() == "reference",
                        depth + 1,
                    )?;
                }
                Node::Path(p) if p.is_visible() => self.path(p, parent, layer, alpha, reference),
                Node::Image(p) if p.is_visible() => self.image(p, parent, reference),
                _ => {}
            }
        }
        Ok(())
    }
}

pub(super) fn import(doc: &mut Document, name: &str, svg: &str) -> Result<ImportOutcome, String> {
    if svg.len() > 16 * 1024 * 1024 {
        return Err("SVG exceeds 16 MiB".into());
    }
    let xml = roxmltree::Document::parse(svg).map_err(|e| e.to_string())?;
    let root = xml.root_element();
    if !root.has_tag_name("svg") {
        return Err("Expected an SVG root".into());
    }
    let mut reader = Import {
        doc,
        labels: HashMap::new(),
        text: HashMap::new(),
        out: ImportOutcome {
            added_ids: vec![],
            warnings: vec![],
            embedded_images: vec![],
        },
        bounds: None,
    };
    let mut insert = vec![];
    let mut image_count = 0usize;
    if root.tag_name().namespace().is_none() {
        insert.push((
            root.range().start + 4,
            root.range().start + 4,
            " xmlns=\"http://www.w3.org/2000/svg\"".to_string(),
        ))
    }
    for (i, node) in xml.descendants().filter(|n| n.is_element()).enumerate() {
        let tag = node.tag_name().name();
        if node.ancestors().skip(1).any(|n| n.has_tag_name("text")) {
            continue;
        }
        if tag == "text" {
            let id = format!("studio-text-{}", i);
            if let Some((text, proxy)) = text_proxy(node, &id) {
                reader.text.insert(id, text);
                insert.push((node.range().start, node.range().end, proxy));
            } else {
                reader.warn("Unsupported SVG text layout or characters skipped. Convert textPath and styled spans to outlines first.");
                insert.push((node.range().start, node.range().end, String::new()));
            }
            continue;
        }
        if i > 100_000 {
            return Err("Too many SVG elements".into());
        }
        if tag == "image" {
            image_count += 1;
        }
        match tag {
            "text" | "tspan" => reader.warn("SVG text skipped. Convert text to outlines first."),
            "foreignObject" | "script" | "animate" | "animateTransform" | "filter" | "mask"
            | "clipPath" | "marker" | "pattern" | "linearGradient" | "radialGradient" => reader
                .warn(&format!(
                    "Unsupported SVG element <{tag}>. Check the imported paths."
                )),
            "image"
                if !node
                    .attributes()
                    .any(|a| a.name() == "href" && a.value().starts_with("data:image/")) =>
            {
                reader.warn("External images are disabled. Embed a PNG or JPEG data URL.")
            }
            _ => {}
        }
        let label = node
            .attributes()
            .find(|a| a.name() == "label")
            .map(|a| a.value())
            .or_else(|| {
                node.children()
                    .find(|n| n.has_tag_name("title"))
                    .and_then(|n| n.text())
            });
        let mut id = node.attribute("id").unwrap_or("").to_string();
        if node.attribute("id").is_none() && (tag == "g" || label.is_some()) {
            id = format!("studio-import-{i}");
            let start = node.range().start + 1;
            let end = svg[start..]
                .find([' ', '\n', '\t', '\r', '/', '>'])
                .ok_or("Invalid element")?;
            insert.push((start + end, start + end, format!(" id=\"{id}\"")));
        }
        if !id.is_empty() {
            reader.labels.insert(
                id.clone(),
                label
                    .unwrap_or(if id.starts_with("studio-import-") {
                        "Group"
                    } else {
                        &id
                    })
                    .to_string(),
            );
        }
    }
    for attr in ["width", "height"] {
        if let Some(length) = root
            .attribute(attr)
            .and_then(|s| s.parse::<svgtypes::Length>().ok())
        {
            if length.unit == svgtypes::LengthUnit::Percent {
                reader.warn(
                    "Percentage viewport dimensions use SVG defaults. Verify the physical size.",
                )
            }
        }
    }
    let mut source = String::new();
    let mut start = 0;
    for (pos, end, text) in insert {
        source.push_str(&svg[start..pos]);
        source.push_str(&text);
        start = end
    }
    source.push_str(&svg[start..]);
    let mut resolvers = Resolvers::default();
    resolvers.image_href.resolve_string = Box::new(|_, _, _| None);
    resolvers.image_href.resolve_data = Box::new(|_, data, _, _| {
        if data.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(ImageKind::PNG(data))
        } else if data.starts_with(&[255, 216]) {
            Some(ImageKind::JPEG(data))
        } else {
            None
        }
    });
    let tree = usvg::Tree::from_str(&source, &usvg::Options::default(), &resolvers)
        .map_err(|e| e.to_string())?;
    let base = reader.doc.objects.len();
    let group = reader.add(None, name.into(), ObjectKind::Group);
    reader.walk(tree.root(), group, name, 1., false, 0)?;
    if reader.doc.objects[base..]
        .iter()
        .filter(|o| matches!(o.kind, ObjectKind::Raster { .. }))
        .count()
        < image_count
    {
        reader.warn(
            "Some images were skipped. Only visible embedded PNG and JPEG images are supported.",
        );
    }
    if let Some(bounds) = reader.bounds {
        let c = bounds.center();
        reader.doc.objects[base].transform = Transform2D::translate(-c.x, -c.y);
    } else {
        reader.doc.objects.truncate(base);
        reader.out.added_ids.clear();
        reader.warn("No supported visible artwork found.")
    }
    Ok(reader.out)
}

#[derive(Clone)]
struct Editable {
    name: String,
    value: String,
    anchor: f64,
}

/// Replace simple text with a temporary rectangle at its baseline. This lets
/// usvg resolve physical units, inherited paints, visibility, viewBox and group
/// transforms in exactly the same coordinate system as adjacent paths.
fn text_proxy(node: roxmltree::Node<'_, '_>, id: &str) -> Option<(Editable, String)> {
    use super::svg_export::escape;
    if node.children().any(|n| {
        n.is_element()
            && (!n.has_tag_name("tspan")
                || n.attributes().len() > 0
                || n.children().any(|c| c.is_element()))
    }) || [
        "dx",
        "dy",
        "rotate",
        "textLength",
        "lengthAdjust",
        "writing-mode",
    ]
    .iter()
    .any(|a| node.attribute(*a).is_some())
    {
        return None;
    }
    let raw: String = node
        .descendants()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect();
    let value = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if value.is_empty() || value.len() > 4096 || !value.bytes().all(|b| (32..=126).contains(&b)) {
        return None;
    }
    let property = |key: &str| {
        node.ancestors().find_map(|n| {
            n.attribute("style")
                .and_then(|style| {
                    style
                        .split(';')
                        .rev()
                        .filter_map(|item| item.split_once(':'))
                        .find(|(k, _)| k.trim() == key)
                        .map(|(_, v)| v.trim())
                })
                .or_else(|| n.attribute(key))
        })
    };
    let size = property("font-size").unwrap_or("16");
    let length = size.parse::<svgtypes::Length>().ok()?;
    if length.number <= 0.
        || matches!(
            length.unit,
            svgtypes::LengthUnit::Percent | svgtypes::LengthUnit::Em | svgtypes::LengthUnit::Ex
        )
    {
        return None;
    }
    let anchor = match property("text-anchor").unwrap_or("start") {
        "start" => 0.,
        "middle" => 0.5,
        "end" => 1.,
        _ => return None,
    };
    let mut xml = format!(r#"<rect id="{id}" width="1" height="{}""#, escape(size));
    for key in [
        "x",
        "y",
        "transform",
        "fill",
        "stroke",
        "opacity",
        "fill-opacity",
        "stroke-opacity",
        "display",
        "visibility",
        "style",
        "class",
        "clip-path",
        "mask",
        "filter",
    ] {
        if let Some(attr) = node.attribute(key) {
            if matches!(key, "x" | "y") {
                attr.parse::<svgtypes::Length>().ok()?;
            }
            xml.push_str(&format!(r#" {key}="{}""#, escape(attr)));
        }
    }
    xml.push_str("/>");
    let name = node.attribute("id").unwrap_or(&value).to_owned();
    Some((
        Editable {
            name,
            value,
            anchor,
        },
        xml,
    ))
}
