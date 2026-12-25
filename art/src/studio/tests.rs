use super::*;
use base64::Engine;
use shared::*;

fn add(doc: &mut Document, kind: ObjectKind, op: LaserOp) -> ObjId {
    let id = doc.alloc_id();
    doc.objects.push(SceneObject {
        id,
        name: format!("Object {id}"),
        kind,
        op: OpBinding::Custom(op),
        parent: None,
        order: doc.objects.len() as i32,
        transform: Default::default(),
        visible: true,
        locked: false,
        swatch_color: None,
    });
    id
}
fn rect(w: f64, h: f64) -> ObjectKind {
    ObjectKind::Primitive(PrimitiveShape::Rect {
        width: w,
        height: h,
        corner_radius: 0.,
    })
}
fn ok(doc: &Document) -> CompiledJob {
    let job = compile_document(doc, &NoAssets);
    assert!(job.preview.valid_to_arm, "{:?}", job.preview.diagnostics);
    job
}
fn near(x: f64, y: f64) {
    assert!((x - y).abs() < 1e-4, "{x} != {y}")
}
fn length(pass: &CompiledPass) -> f64 {
    pass.strokes
        .iter()
        .map(|(_, a, b)| a.distance(*b))
        .sum::<f64>()
        + pass
            .polylines
            .iter()
            .map(|(_, l, c)| {
                l.windows(2).map(|w| w[0].distance(w[1])).sum::<f64>()
                    + if *c {
                        l[0].distance(*l.last().unwrap())
                    } else {
                        0.
                    }
            })
            .sum::<f64>()
}

#[test]
fn physical_units_and_centering() {
    for unit in ["25.4mm", "2.54cm", "1in", "72pt", "96px", "6pc"] {
        let mut doc = Document::default();
        let svg = format!(
            r#"<svg width="{unit}" height="{unit}" viewBox="0 0 100 100"><rect x="200" y="400" width="100" height="50"/></svg>"#
        );
        let imported = import_svg(&mut doc, "units", &svg).unwrap();
        let b = doc.world_bounds(imported.added_ids[0]).unwrap();
        near(b.width(), 25.4);
        near(b.height(), 12.7);
        near(b.centre().x, 0.);
        near(b.centre().y, 0.);
        assert_eq!(doc.version, 1);
        ok(&doc);
    }
}

#[test]
fn svg_tree_and_curves() {
    let mut d = Document::default();
    let src = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" width="40mm" height="40mm" viewBox="0 0 40 40">
      <g inkscape:label="Panel" transform="translate(4,2)"><g id="Score" transform="scale(2)">
      <path id="Arc" d="M1 1 Q2 3 4 6 C5 8 9 0 12 0" fill="none" stroke="#1482e1"/>
      <path d="M0 0 H3 V2 Z" fill="#872960" stroke="#1482e1"/>
      </g></g><text font-size="3" x="3" y="20">Outline me</text><image href="file:///not-a-real-file.png"/></svg>"##;
    let out = import_svg(&mut d, "panel", src).unwrap();
    assert!(out.warnings.iter().any(|w| w.contains("text")));
    assert!(out.warnings.iter().any(|w| w.contains("External")));
    let arc = d.objects.iter().find(|o| o.name == "Arc").unwrap();
    let layer = d.get(arc.parent.unwrap()).unwrap();
    assert_eq!(layer.name, "Score");
    assert_eq!(d.get(layer.parent.unwrap()).unwrap().name, "Panel");
    let ObjectKind::Vector {
        paths,
        stroke_width_mm,
        ..
    } = &arc.kind
    else {
        panic!()
    };
    near(*stroke_width_mm, 2.);
    assert!(!paths[0].closed);
    assert!(matches!(paths[0].cmds[1], PathCmd::QuadTo(..)));
    assert!(matches!(paths[0].cmds[2], PathCmd::CubicTo(..)));
    let badges: std::collections::HashSet<_> = d.color_rules.iter().map(|r| &r.badge).collect();
    assert_eq!(badges.len(), d.color_rules.len());
    let job = ok(&d);
    assert!(job.passes.iter().any(|p| p
        .polylines
        .iter()
        .any(|(id, line, c)| *id == arc.id && !c && line.len() > 10)));
    assert!(job.passes.iter().any(|p| !p.strokes.is_empty()));
}
#[test]
fn reference_and_empty_art_never_arm() {
    let mut doc = Document::default();
    assert!(import_svg(&mut doc, "bad", "<svg>").is_err());
    let out=import_svg(&mut doc,"outline",r#"<svg width="10" height="10"><g id="reference"><rect width="10" height="10" fill="red"/></g></svg>"#).unwrap();
    assert!(!out.added_ids.is_empty());
    assert!(!compile_document(&doc, &NoAssets).preview.valid_to_arm)
}
#[test]
fn holes_winding_and_crosshatch() {
    let mut doc = Document::default();
    let src = r#"<svg width="20mm" height="20mm" viewBox="0 0 20 20"><path fill-rule="evenodd" d="M0 0H20V20H0Z M5 5H15V15H5Z"/></svg>"#;
    import_svg(&mut doc, "donut", src).unwrap();
    let id = doc.objects.last().unwrap().id;
    let mut f = FillParams {
        pitch_mm: 1.,
        bidirectional: true,
        ..Default::default()
    };
    let assign = |d: &mut Document, f| {
        d.get_mut(id).unwrap().op = OpBinding::Custom(LaserOp {
            kind: OpKind::Fill(f),
            ..Default::default()
        })
    };
    assign(&mut doc, f);
    let job = ok(&doc);
    let pass = &job.passes[0];
    near(length(pass), 300.);
    assert!(pass.strokes.iter().any(|(_, a, b)| a.x > b.x));
    f.cross_hatch = true;
    f.outline_pass = true;
    assign(&mut doc, f);
    let job = ok(&doc);
    near(length(&job.passes[0]), 720.);
    assert_eq!(job.preview.total_polylines, 2);
    let ObjectKind::Vector { paths, .. } = &mut doc.get_mut(id).unwrap().kind else {
        panic!()
    };
    for path in paths {
        path.even_odd = false
    }
    f.cross_hatch = false;
    f.outline_pass = false;
    f.inset_mm = 1.;
    assign(&mut doc, f);
    near(length(&ok(&doc).passes[0]), 324.);
    f.angle_deg = 37.;
    assign(&mut doc, f);
    for (_, a, b) in &ok(&doc).passes[0].strokes {
        near(((b.y - a.y) / (b.x - a.x)).atan().to_degrees().abs(), 37.)
    }
}

#[test]
fn cut_inside_first_offset_tabs_and_driver_repetition() {
    let mut doc = Document::default();
    let op = LaserOp {
        kind: OpKind::Cut(CutParams {
            kerf_offset_mm: 0.25,
            tab_count: 2,
            tab_width_mm: 2.,
            ..Default::default()
        }),
        ..LaserOp::default_cut()
    };
    let outer = add(&mut doc, rect(20., 20.), op);
    let hole = add(&mut doc, rect(10., 10.), op);
    doc.get_mut(hole).unwrap().transform = Transform2D::translate(5., 5.);
    let j = ok(&doc);
    assert_eq!(j.preview.thermal_risk, ThermalRisk::HighCut);
    let p = &j.passes[0];
    assert_eq!(p.pen.passes, 4);
    assert_eq!(p.cooldown_ms, 250);
    assert_eq!(p.polylines.len(), 3);
    assert_eq!(p.polylines[0].0, hole);
    assert!(p.polylines[0].2);
    assert!(p.polylines[1..]
        .iter()
        .all(|(id, _, c)| *id == outer && !*c));
    near(length(p), 38. + 82. - 4.);
    near(j.preview.bounds.unwrap().min.x, -0.25);
}
#[test]
fn ascii_and_qr_primitives() {
    for ch in '!'..='~' {
        let obj = ObjectKind::Primitive(PrimitiveShape::Text {
            text: format!(" {ch}"),
            font_size_mm: 4.,
            letter_spacing: 0.1,
        });
        let (paths, _) = geometry::flatten(&obj, Affine2D::IDENTITY).unwrap();
        assert!(!paths.is_empty() && paths.iter().all(|p| p.closed));
    }
    let mut areas = vec![];
    for invert in [false, true] {
        let mut d = Document::default();
        add(
            &mut d,
            ObjectKind::Primitive(PrimitiveShape::QrCode {
                payload: "HELLO".into(),
                size_mm: 29.,
                invert,
            }),
            LaserOp {
                kind: OpKind::Fill(FillParams {
                    pitch_mm: 1.,
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let j = ok(&d);
        areas.push(length(&j.passes[0]));
        near(
            j.preview.bounds.unwrap().min.x,
            if invert { 0. } else { 4. },
        );
    }
    near(areas.iter().sum(), 29. * 29.);
}

struct Bytes(Vec<u8>);
impl AssetLookup for Bytes {
    fn get_bytes(&self, _: &str) -> Option<&[u8]> {
        Some(&self.0)
    }
}
fn png() -> Bytes {
    let mut b = vec![];
    let mut enc = png::Encoder::new(&mut b, 4, 2);
    enc.set_color(png::ColorType::GrayscaleAlpha);
    enc.write_header()
        .unwrap()
        .write_image_data(&[
            0, 255, 0, 255, 255, 255, 0, 0, 0, 255, 0, 255, 255, 255, 0, 0,
        ])
        .unwrap();
    Bytes(b)
}
fn image() -> ObjectKind {
    ObjectKind::Raster {
        asset_id: "img".into(),
        width_mm: 4.,
        height_mm: 2.,
        width_px: 4,
        height_px: 2,
    }
}
#[test]
fn embed_and_dedupe() {
    let raw = png();
    let url = base64::engine::general_purpose::STANDARD.encode(&raw.0);
    let src = format!(
        r#"<svg width="8mm" height="2mm" viewBox="0 0 8 2"><image width="4" height="2" href="data:image/png;base64,{url}"/><image x="4" width="4" height="2" href="data:image/png;base64,{url}"/></svg>"#
    );
    let mut doc = Document::default();
    let out = import_svg(&mut doc, "image", &src).unwrap();
    assert_eq!(out.embedded_images.len(), 1, "{out:?}");
    assert_eq!(out.embedded_images[0].1, raw.0);
    let job = compile_document(&doc, &raw);
    assert!(job.preview.valid_to_arm, "{:?}", job.preview.diagnostics);
    near(doc.world_bounds(out.added_ids[0]).unwrap().width(), 8.);
}
#[test]
fn all_dithers_merge_and_preserve_transparency() {
    let raw = png();
    for mode in [
        DitherMode::Threshold,
        DitherMode::FloydSteinberg,
        DitherMode::Atkinson,
        DitherMode::Bayer4x4,
        DitherMode::GrayscaleLevels,
    ] {
        for invert in [false, true] {
            let mut doc = Document::default();
            add(
                &mut doc,
                image(),
                LaserOp {
                    kind: OpKind::Raster(RasterParams {
                        dpi: 25.4,
                        dither: mode,
                        bidirectional: true,
                        invert,
                        overscan_mm: 0.5,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            );
            let j = compile_document(&doc, &raw);
            assert!(j.preview.valid_to_arm, "{:?}", j.preview.diagnostics);
            let lines = &j.passes[0].strokes;
            assert_eq!(lines.len(), 2);
            near(lines[0].1.x, if invert { 2. } else { 0. });
            near(lines[1].1.x, if invert { 3. } else { 2. });
            near(lines[0].2.x, lines[1].1.x);
            assert!(j.preview.jumps.len() >= 4)
        }
    }
}

#[test]
fn priority_visibility_and_jpeg() {
    let mut b = vec![];
    jpeg_encoder::Encoder::new(&mut b, 90)
        .encode(&[0; 8], 4, 2, jpeg_encoder::ColorType::Luma)
        .unwrap();
    let mut d = Document::default();
    let cut = add(&mut d, rect(8., 8.), LaserOp::default_cut());
    let score = add(&mut d, rect(8., 8.), LaserOp::default_contour());
    let fill = add(&mut d, rect(8., 8.), LaserOp::default());
    let raster = add(&mut d, image(), LaserOp::default_raster());
    let group = add(&mut d, ObjectKind::Group, LaserOp::default());
    d.get_mut(group).unwrap().visible = false;
    let hidden = add(&mut d, rect(100., 100.), LaserOp::default());
    d.get_mut(hidden).unwrap().parent = Some(group);
    let job = compile_document(&d, &Bytes(b));
    assert!(job.preview.valid_to_arm, "{:?}", job.preview.diagnostics);
    let ids: Vec<_> = job
        .passes
        .iter()
        .map(|p| p.strokes.first().map_or_else(|| p.polylines[0].0, |s| s.0))
        .collect();
    assert_eq!(ids, [raster, fill, score, cut]);
    assert_eq!(job.doc_version, d.version);
    assert!(!compile_document(&d, &NoAssets).preview.valid_to_arm)
}

#[test]
fn invalid_inputs_cannot_arm() {
    for i in 0..6 {
        let mut d = Document::default();
        let mut op = LaserOp::default();
        match i {
            0 => op.pen.khz = 5.,
            1 => op.pen.passes = 0,
            2 => {
                op.kind = OpKind::Fill(FillParams {
                    pitch_mm: 0.,
                    ..Default::default()
                })
            }
            _ => {}
        }
        let id = add(&mut d, rect(2., 3.), op);
        let o = d.get_mut(id).unwrap();
        match i {
            3 => o.transform.tx = f64::NAN,
            4 => o.parent = Some(id),
            5 => o.transform.tx = 33.,
            _ => {}
        }
        let j = compile_document(&d, &NoAssets);
        assert!(!j.preview.valid_to_arm, "{i}");
        if i == 5 {
            assert_eq!(j.preview.out_of_field, [id])
        }
    }
}
#[test]
fn preview_cap_keeps_all_execution_lines() {
    let mut d = Document::default();
    for _ in 0..10 {
        let id = add(
            &mut d,
            rect(60., 60.),
            LaserOp {
                kind: OpKind::Fill(FillParams {
                    pitch_mm: 0.02,
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        d.get_mut(id).unwrap().transform = Transform2D::translate(-30., -30.);
    }
    let j = ok(&d);
    assert_eq!(j.preview.total_strokes, 30000);
    assert_eq!(j.passes[0].strokes.len(), 30000);
    assert!(j.preview.passes[0].strokes.len() <= 25000)
}

#[test]
fn legacy_front_and_back_keep_reference_unmarked() {
    for source in [
        include_str!("../../../designs/SZ-A-0003-front-panel.svg"),
        include_str!("../../../designs/SZ-A-0003-back-plate.svg"),
    ] {
        let mut d = Document::default();
        let out = import_svg(&mut d, "case", source).unwrap();
        assert!(!out.added_ids.is_empty());
        let j = compile_document(&d, &NoAssets);
        assert!(!j.preview.valid_to_arm);
        assert!(!j.preview.out_of_field.is_empty());
        assert!(j.preview.total_strokes > 100);
        assert_ne!(j.preview.thermal_risk, ThermalRisk::HighCut);
        for pass in &j.passes {
            for &(id, _, _) in &pass.strokes {
                let obj = d.get(id).unwrap();
                assert!(
                    !matches!(&obj.kind,ObjectKind::Vector{source_layer:Some(name),..} if name=="reference")
                );
            }
        }
    }
}

#[test]
fn open_contours_transform_inherit_and_do_not_close() {
    let mut d = Document::default();
    let group = add(&mut d, ObjectKind::Group, LaserOp::default_contour());
    let id = add(
        &mut d,
        ObjectKind::Primitive(PrimitiveShape::Line { x2: 4., y2: 0. }),
        LaserOp::default(),
    );
    let parent = d.get_mut(group).unwrap();
    parent.transform = Transform2D {
        tx: 3.,
        ty: 4.,
        rotation: std::f64::consts::FRAC_PI_2,
        sx: 2.,
        sy: 1.,
    };
    let child = d.get_mut(id).unwrap();
    child.parent = Some(group);
    child.op = OpBinding::InheritParent;
    let j = ok(&d);
    let (_, v, closed) = &j.passes[0].polylines[0];
    assert!(!closed);
    assert_eq!(v.len(), 2);
    near(v[0].x, 3.);
    near(v[1].y, 12.);
}
#[test]
fn nearest_entry_and_closed_only() {
    let mut doc = Document::default();
    let op = LaserOp {
        kind: OpKind::Contour(ContourParams {
            closed_only: true,
            ..Default::default()
        }),
        ..LaserOp::default_contour()
    };
    let far = add(&mut doc, rect(2., 2.), op);
    doc.get_mut(far).unwrap().transform.tx = 20.;
    let close = add(&mut doc, rect(2., 2.), op);
    add(
        &mut doc,
        ObjectKind::Primitive(PrimitiveShape::Line { x2: 5., y2: 0. }),
        op,
    );
    let j = ok(&doc);
    let paths = &j.passes[0].polylines;
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[0].0, close);
    assert_ne!(paths[0].1.first(), paths[0].1.last());
}
#[test]
fn field_checks_include_dark_clearance_and_late_unsampled_segments() {
    let mut d = Document::default();
    let id = add(
        &mut d,
        image(),
        LaserOp {
            kind: OpKind::Raster(RasterParams {
                dpi: 25.4,
                overscan_mm: 1.,
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    d.get_mut(id).unwrap().transform.tx = 30.;
    let j = compile_document(&d, &png());
    assert!(!j.preview.valid_to_arm);
    assert_eq!(j.preview.out_of_field, [id]);
    let mut d = Document::default();
    for _ in 0..10 {
        let id = add(
            &mut d,
            rect(60., 60.),
            LaserOp {
                kind: OpKind::Fill(FillParams {
                    pitch_mm: 0.02,
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        d.get_mut(id).unwrap().transform = Transform2D::translate(-30., -30.);
    }
    let id = add(
        &mut d,
        ObjectKind::Primitive(PrimitiveShape::Line { x2: 35., y2: 0. }),
        LaserOp::default_contour(),
    );
    let j = compile_document(&d, &NoAssets);
    assert!(!j.preview.valid_to_arm);
    assert_eq!(j.preview.out_of_field, [id]);
}

#[test]
fn grid_default_is_centered_and_labeled() {
    let mut doc = Document::default();
    let r = TestGridRequest::default();
    let ids = generate_test_grid(&mut doc, &r).unwrap();
    assert_eq!(ids.len(), 31);
    assert_eq!(doc.version, 1);
    assert_eq!(doc.objects[0].name, r.name);
    let bounds = doc.world_bounds(ids[0]).unwrap();
    near(bounds.centre().x, 0.);
    near(bounds.centre().y, 0.);
    let cell = |name: &str| {
        doc.objects
            .iter()
            .find(|o| o.name.starts_with(name))
            .unwrap()
    };
    let obj = cell("C2R1 ");
    assert_eq!(obj.parent, Some(ids[0]));
    assert_eq!(obj.name, "C2R1 · 325mm/s · 4us");
    near(obj.transform.tx - cell("C1R1 ").transform.tx, 8.);
    near(cell("C1R2 ").transform.ty - obj.transform.ty, 8.);
    assert_eq!(doc.resolve_op(obj.id).unwrap().1.pen.speed_mm_s, 325.);
    assert_eq!(doc.resolve_op(cell("C5R4 ").id).unwrap().1.pen.q_us, 20.);
    let j = ok(&doc);
    assert!(j.preview.total_polylines > 0 && j.preview.total_strokes > 0);
}

#[test]
fn grid_sweeps_passes_pitch_frequency_and_one_step() {
    let mut d = Document::default();
    let req = TestGridRequest {
        cols: 3,
        rows: 2,
        x_axis: TestGridAxis::Passes,
        x_min: 0.,
        x_max: 5.,
        y_axis: TestGridAxis::PitchMm,
        y_min: 0.3,
        y_max: 0.05,
        include_labels: false,
        ..Default::default()
    };
    let ids = generate_test_grid(&mut d, &req).unwrap();
    let ops: Vec<_> = ids[1..]
        .iter()
        .map(|id| d.resolve_op(*id).unwrap().1)
        .collect();
    assert_eq!(
        ops.iter().map(|o| o.pen.passes).collect::<Vec<_>>(),
        [1, 3, 5, 1, 3, 5]
    );
    assert!(matches!(ops[4].kind,OpKind::Fill(f) if f.pitch_mm==0.05));
    let req = TestGridRequest {
        cols: 1,
        rows: 1,
        x_axis: TestGridAxis::Khz,
        x_min: 30.,
        y_axis: TestGridAxis::Passes,
        y_min: 2.,
        contour_only: true,
        ..req
    };
    let ids = generate_test_grid(&mut d, &req).unwrap();
    let op = d.resolve_op(ids[1]).unwrap().1;
    assert_eq!(op.pen.khz, 30.);
    assert_eq!(op.pen.passes, 2);
    assert!(matches!(op.kind, OpKind::Contour(_)));
}

#[test]
fn invalid_grid_does_not_modify_document() {
    let mut d = Document::default();
    add(&mut d, rect(1., 1.), LaserOp::default());
    let before = d.clone();
    let base = TestGridRequest::default();
    for req in [
        TestGridRequest {
            cols: 0,
            ..base.clone()
        },
        TestGridRequest {
            rows: 13,
            ..base.clone()
        },
        TestGridRequest {
            base_pen: LaserPen {
                laser_on_delay_us: 1,
                ..base.base_pen
            },
            ..base.clone()
        },
        TestGridRequest {
            x_axis: TestGridAxis::Khz,
            x_min: 20.,
            x_max: 100.,
            ..base.clone()
        },
        TestGridRequest {
            y_max: f64::NAN,
            ..base.clone()
        },
        TestGridRequest {
            cols: 2,
            x_axis: TestGridAxis::Passes,
            x_max: 256.,
            ..base.clone()
        },
    ] {
        assert!(generate_test_grid(&mut d, &req).is_err());
        assert_eq!(d, before)
    }
    let req = TestGridRequest {
        cols: 8,
        rows: 8,
        cell_mm: 8.,
        gap_mm: 0.5,
        ..base
    };
    assert!(generate_test_grid(&mut d, &req).unwrap_err().contains("69"));
    assert_eq!(d, before);
    generate_test_grid(
        &mut d,
        &TestGridRequest {
            include_labels: false,
            ..req
        },
    )
    .unwrap();
}

#[test]
fn svg_text_keeps_layer_units_baseline_and_style() {
    let mut doc = Document::default();
    let svg = r##"<svg width="60mm" height="60mm" viewBox="0 0 60 60"><g id="layer" transform="translate(3 4) scale(2)" fill="#456789">
    <text id="label" x="4" y="10" font-size="3">A &amp; B</text>
    <text x="0" y="20" style="font-size:2px;stroke:#000;fill:none">OK</text>
    <text><textPath href="#p">ignored</textPath></text></g></svg>"##;
    let out = import_svg(&mut doc, "text", svg).unwrap();
    assert!(out.warnings.iter().any(|w| w.contains("Hack")));
    assert!(out.warnings.iter().any(|w| w.contains("textPath")));
    let labels: Vec<_> = doc
        .objects
        .iter()
        .filter(|o| matches!(o.kind, ObjectKind::Primitive(PrimitiveShape::Text { .. })))
        .collect();
    assert_eq!(labels.len(), 2);
    let a = labels[0];
    assert_eq!(doc.get(a.parent.unwrap()).unwrap().name, "layer");
    assert_eq!(a.swatch_color, Some(Rgba::rgb(0x45, 0x67, 0x89)));
    near(a.transform.tx, 11.);
    near(a.transform.ty, 24. - 6. * 0.78);
    assert!(
        matches!(&a.kind,ObjectKind::Primitive(PrimitiveShape::Text{text,font_size_mm,..}) if text=="A & B"&&(*font_size_mm-6.).abs()<1e-5)
    );
    assert!(matches!(
        doc.resolve_op(labels[1].id).unwrap().1.kind,
        OpKind::Contour(_)
    ));
    ok(&doc);
}

#[test]
fn multiline_text_returns_to_origin_and_ignores_cr() {
    let mut d = Document::default();
    add(
        &mut d,
        ObjectKind::Primitive(PrimitiveShape::Text {
            text: "H\r\nH".into(),
            font_size_mm: 4.,
            letter_spacing: 0.,
        }),
        LaserOp::default_contour(),
    );
    let j = ok(&d);
    let mut bounds: Vec<_> = j.passes[0]
        .polylines
        .iter()
        .map(|(_, p, _)| Bounds::of(p.iter().copied()).unwrap())
        .collect();
    bounds.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
    assert_eq!(bounds.len(), 2);
    near(bounds[1].min.y - bounds[0].min.y, 5.);
    near(bounds[1].min.x, bounds[0].min.x)
}

#[test]
fn svg_export_is_standalone_and_preserves_layers_and_curves() {
    let mut d = Document::new("A < B & C");
    import_svg(&mut d,"x & y",r##"<svg width="40" height="40"><g id="curves"><path d="M1 2C3 4 5 6 7 8" fill="none" stroke="#456789"/></g></svg>"##).unwrap();
    let root = d.objects[0].id;
    let t = add(
        &mut d,
        ObjectKind::Primitive(PrimitiveShape::Text {
            text: "x<&\"'".into(),
            font_size_mm: 2.,
            letter_spacing: 0.,
        }),
        LaserOp::default(),
    );
    d.get_mut(t).unwrap().parent = Some(root);
    let q = add(
        &mut d,
        ObjectKind::Primitive(PrimitiveShape::QrCode {
            payload: "x".into(),
            size_mm: 10.,
            invert: false,
        }),
        LaserOp::default(),
    );
    d.get_mut(q).unwrap().visible = false;
    for shape in [
        PrimitiveShape::Ellipse {
            width: 2.,
            height: 3.,
        },
        PrimitiveShape::Rect {
            width: 4.,
            height: 1.,
            corner_radius: 0.3,
        },
        PrimitiveShape::Line { x2: 5., y2: 4. },
        PrimitiveShape::Polygon {
            sides: 6,
            radius: 2.,
        },
    ] {
        add(&mut d, ObjectKind::Primitive(shape), LaserOp::default());
    }
    let svg = export_svg(&d);
    let xml = roxmltree::Document::parse(&svg).unwrap();
    assert_eq!(
        xml.root_element().attribute("viewBox"),
        Some("-34.5 -34.5 69 69")
    );
    assert_eq!(xml.root_element().attribute("width"), Some("69mm"));
    assert!(svg.contains("x&lt;&amp;&quot;&apos;"));
    assert!(svg.contains("display=\"none\""));
    assert!(svg.contains("matrix(") && svg.contains("#456789") && svg.contains("C"));
    assert_eq!(
        xml.descendants().filter(|n| n.has_tag_name("path")).count(),
        7
    );
    usvg::Tree::from_str(&svg, &Default::default(), &Default::default()).unwrap();
}
#[test]
fn simplification_keeps_corners_and_open_endpoints() {
    let mut line = geometry::Path {
        pts: vec![
            Point::new(0., 0.),
            Point::new(1., 0.002),
            Point::new(2., 0.),
            Point::new(2., 2.),
        ],
        closed: false,
    };
    geometry::simplify(&mut line);
    assert_eq!(
        line.pts,
        [Point::new(0., 0.), Point::new(2., 0.), Point::new(2., 2.)]
    );
    line.closed = true;
    line.pts.extend([Point::new(1., 2.), Point::new(0., 2.)]);
    geometry::simplify(&mut line);
    assert_eq!(line.pts.len(), 4);
}
#[test]
fn optimized_travel_reverses_only_when_requested() {
    let point = |x| Point::new(x, 0.);
    let lines = [
        (1, point(9.), point(10.)),
        (2, point(3.), point(1.)),
        (3, point(4.), point(6.)),
    ];
    let mut one = lines;
    hatch::optimize(&mut one, point(0.), false);
    assert_eq!(one[0], lines[1]);
    let mut two = lines;
    hatch::optimize(&mut two, point(0.), true);
    assert_eq!(two, [(2, point(1.), point(3.)), lines[2], lines[0]]);
}

#[test]
fn oversized_imported_text_is_not_silently_scaled() {
    let mut doc = Document::default();
    import_svg(
        &mut doc,
        "type",
        r#"<svg width="40mm" height="40mm" viewBox="0 0 40 40"><text>Outline me</text></svg>"#,
    )
    .unwrap();
    let job = compile_document(&doc, &NoAssets);
    assert!(!job.preview.valid_to_arm);
    assert_eq!(job.preview.out_of_field, [doc.objects.last().unwrap().id]);
}

#[test]
fn text_and_outlined_glyph_holes_stay_hollow() {
    // 1. Editable Hack-font text "O" (both zero inset and positive inset)
    for inset_mm in [0.0, 0.1] {
        let mut doc = Document::default();
        add(
            &mut doc,
            ObjectKind::Primitive(PrimitiveShape::Text {
                text: "O".into(),
                font_size_mm: 10.0,
                letter_spacing: 0.0,
            }),
            LaserOp {
                kind: OpKind::Fill(FillParams {
                    pitch_mm: 0.25,
                    inset_mm,
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let job = ok(&doc);
        let pass = &job.passes[0];
        let b = job.preview.bounds.unwrap();
        let cx = 0.5 * (b.min.x + b.max.x);
        let cy = 0.5 * (b.min.y + b.max.y);
        assert!(!pass.strokes.is_empty());
        // No horizontal hatch stroke should cross through the center of the 'O' counter.
        let crosses_hole = pass.strokes.iter().any(|(_, a, b)| {
            let y_mid = 0.5 * (a.y + b.y);
            (y_mid - cy).abs() < 0.8 && a.x.min(b.x) < cx && a.x.max(b.x) > cx
        });
        assert!(
            !crosses_hole,
            "text 'O' counter was filled (inset={inset_mm})"
        );
    }

    // 2. Imported outlined SVG glyph 'O' with opposite-winding subpaths (nonzero rule)
    let mut doc = Document::default();
    let src = r##"<svg width="20mm" height="20mm" viewBox="0 0 20 20">
        <path fill="#000" d="M2 2 H18 V18 H2 Z M6 6 V14 H14 V6 Z"/>
    </svg>"##;
    import_svg(&mut doc, "glyph_o", src).unwrap();
    let id = doc.objects.last().unwrap().id;
    doc.get_mut(id).unwrap().op = OpBinding::Custom(LaserOp {
        kind: OpKind::Fill(FillParams {
            pitch_mm: 0.5,
            ..Default::default()
        }),
        ..Default::default()
    });
    let job = ok(&doc);
    let pass = &job.passes[0];
    let b = job.preview.bounds.unwrap();
    let cx = 0.5 * (b.min.x + b.max.x);
    let cy = 0.5 * (b.min.y + b.max.y);
    assert!(!pass.strokes.is_empty());
    let crosses_hole = pass.strokes.iter().any(|(_, a, b)| {
        let y_mid = 0.5 * (a.y + b.y);
        (y_mid - cy).abs() < 1.0 && a.x.min(b.x) < cx && a.x.max(b.x) > cx
    });
    assert!(!crosses_hole, "outlined SVG 'O' counter was filled");
    // Export must keep both subpaths in a single compound <path> element.
    let exported = export_svg(&doc);
    assert_eq!(exported.matches("<path").count(), 1);
}

#[test]
fn cut_z_stepping_compiles_warns_and_enforces_25mm_limit() {
    let mut doc = Document::default();
    let base_op = LaserOp {
        kind: OpKind::Cut(CutParams {
            z_step_mm: 0.0,
            z_steps: 1,
            ..Default::default()
        }),
        ..LaserOp::default_cut()
    };
    let id = add(&mut doc, rect(10., 10.), base_op);
    let flat = ok(&doc);

    doc.get_mut(id).unwrap().op = OpBinding::Custom(LaserOp {
        kind: OpKind::Cut(CutParams {
            z_step_mm: 0.5,
            z_steps: 4,
            ..Default::default()
        }),
        ..LaserOp::default_cut()
    });
    let stepped = ok(&doc);
    assert_eq!(stepped.passes[0].z_step_mm, 0.5);
    assert_eq!(stepped.passes[0].z_steps, 4);
    assert_eq!(stepped.preview.passes[0].passes, 4 * 4);
    assert!(stepped.preview.total_seconds > flat.preview.total_seconds * 4.0);
    assert!(stepped
        .preview
        .diagnostics
        .iter()
        .any(|d| d.level == Level::Warning && d.message.contains("Z-stepping enabled")));

    // 26 mm total drop must be refused (6 cuts * 5.0 mm = 25.0 mm ok, 7 cuts = 30.0 mm refused).
    doc.get_mut(id).unwrap().op = OpBinding::Custom(LaserOp {
        kind: OpKind::Cut(CutParams {
            z_step_mm: 5.0,
            z_steps: 7,
            ..Default::default()
        }),
        ..LaserOp::default_cut()
    });
    let too_deep = compile_document(&doc, &NoAssets);
    assert!(!too_deep.preview.valid_to_arm);
    assert!(too_deep
        .preview
        .diagnostics
        .iter()
        .any(|d| d.level == Level::Danger && d.message.contains("25.0 mm")));
}
