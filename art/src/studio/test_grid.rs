//! Build the matrix in isolation. A bad parameter combination must never leave
//! half a grid (or consume IDs) in the operator's document.
use shared::{
    Document, FillParams, LaserOp, LaserPen, ObjId, ObjectKind, OpBinding, OpKind, PrimitiveShape,
    SceneObject, TestGridAxis as Axis, TestGridRequest, Transform2D, FIELD_HALF_MM,
};

fn sweep(axis: Axis, lo: f64, hi: f64, n: u8) -> Result<Vec<f64>, String> {
    if !(1..=12).contains(&n) || !lo.is_finite() || !hi.is_finite() {
        return Err(format!(
            "{} needs finite limits and 1 to 12 steps",
            axis.label()
        ));
    }
    Ok((0..n)
        .map(|i| {
            let value = if i == 0 {
                lo
            } else if i == n - 1 {
                hi
            } else {
                lo + (hi - lo) * f64::from(i) / f64::from(n - 1)
            };
            if axis == Axis::Passes {
                value.round().max(1.)
            } else {
                value
            }
        })
        .collect())
}
fn number(v: f64) -> String {
    let s = format!("{v:.6}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}
fn set(axis: Axis, v: f64, pen: &mut LaserPen, fill: &mut FillParams) -> Result<(), String> {
    match axis {
        Axis::SpeedMmS => pen.speed_mm_s = v,
        Axis::Khz => pen.khz = v,
        Axis::QUs => pen.q_us = v,
        Axis::Passes => {
            pen.passes = u8::try_from(v as u16).map_err(|_| "Pass count is too large")?
        }
        Axis::PitchMm => fill.pitch_mm = v,
    }
    Ok(())
}
fn validate(pen: LaserPen) -> Result<(), String> {
    pen.validate()?;
    if pen.laser_on_delay_us != 0 {
        return Err("Laser-on delay must be zero".into());
    }
    Ok(())
}

fn append(
    doc: &mut Document,
    root: ObjId,
    name: String,
    shape: PrimitiveShape,
    op: LaserOp,
    x: f64,
    y: f64,
) {
    let id = doc.alloc_id();
    doc.objects.push(SceneObject {
        id,
        name,
        parent: Some(root),
        visible: true,
        locked: false,
        order: doc.objects.len() as i32,
        transform: Transform2D::translate(x, y),
        kind: ObjectKind::Primitive(shape),
        op: OpBinding::Custom(op),
        swatch_color: None,
    });
}
fn label_width(text: &str, h: f64) -> f64 {
    (text.len() as f64 * 0.65).max(1.) * h
}

pub(super) fn generate(doc: &mut Document, r: &TestGridRequest) -> Result<Vec<ObjId>, String> {
    let xs = sweep(r.x_axis, r.x_min, r.x_max, r.cols)?;
    let ys = sweep(r.y_axis, r.y_min, r.y_max, r.rows)?;
    if r.x_axis == r.y_axis {
        return Err("Choose two different test axes".into());
    }
    if r.contour_only && [r.x_axis, r.y_axis].contains(&Axis::PitchMm) {
        return Err("A pitch sweep needs a fill operation".into());
    }
    let (cell, gap) = (r.cell_mm, r.gap_mm);
    if !(cell.is_finite() && cell > 0. && gap.is_finite() && gap >= 0.) {
        return Err("Cell size must be positive and gap nonnegative".into());
    }
    let step = cell + gap;
    let extent = |n: u8| f64::from(n) * cell + f64::from(n - 1) * gap;
    let (w, h) = (extent(r.cols), extent(r.rows));
    let mut draft = Document::new(&r.name);
    draft.next_id = doc.next_id;
    doc.next_id
        .checked_add(180)
        .ok_or("Object ID space exhausted")?;
    let root = draft.alloc_id();
    draft.objects.push(SceneObject {
        id: root,
        name: r.name.clone(),
        parent: None,
        visible: true,
        locked: false,
        order: doc.objects.len() as i32,
        transform: Transform2D::default(),
        kind: ObjectKind::Group,
        op: OpBinding::ByColor,
        swatch_color: None,
    });
    let mut left = 0.;
    let mut top = 0.;
    let mut width = w;
    if r.include_labels {
        validate(r.base_pen).map_err(|s| format!("Label pen: {s}"))?;
        let title = format!(
            "{}   X {}   Y {}",
            r.name.trim(),
            r.x_axis.short(),
            r.y_axis.short()
        );
        if !title.bytes().all(|b| (32..=126).contains(&b)) {
            return Err("Use printable ASCII for the grid title".into());
        }
        let col: Vec<_> = xs.iter().copied().map(number).collect();
        let row: Vec<_> = ys.iter().copied().map(number).collect();
        let longest =
            |labels: &[String]| labels.iter().map(|s| label_width(s, 1.)).fold(1., f64::max);
        let tick = 1.7_f64.min(step * 0.90 / longest(&col)).min(step * 0.90);
        if tick < 0.65 {
            return Err(
                "Grid too tight for readable labels. Increase spacing or omit labels.".into(),
            );
        }
        let margin = longest(&row) * tick + 0.7;
        let over = ((longest(&col) * tick - cell) / 2.).max(0.);
        let title_h = 1.9_f64.min((2. * FIELD_HALF_MM) / label_width(&title, 1.));
        if title_h < 0.85 {
            return Err("Grid title is too long for the field".into());
        }
        width = (w + margin + over).max(label_width(&title, title_h));
        left = margin + (width - w - margin - over) / 2.;
        top = title_h + tick + 1.4;
        let mut label = |text: String, x: f64, y: f64, size: f64| {
            let shape = PrimitiveShape::Text {
                text: text.clone(),
                font_size_mm: size,
                letter_spacing: 0.,
            };
            let op = LaserOp {
                pen: r.base_pen,
                ..LaserOp::default_contour()
            };
            append(&mut draft, root, text, shape, op, x, y);
        };
        label(
            title.clone(),
            (width - label_width(&title, title_h)) / 2.,
            0.,
            title_h,
        );
        for (i, t) in col.into_iter().enumerate() {
            let x = left + i as f64 * step + (cell - label_width(&t, tick)) / 2.;
            label(t, x, title_h + 0.7, tick);
        }
        for (j, t) in row.into_iter().enumerate() {
            let x = left - 0.7 - label_width(&t, tick);
            label(t, x, top + j as f64 * step + (cell - tick) / 2., tick);
        }
    }
    let height = top
        + h
        + if r.include_labels {
            ((1.7 - cell) / 2.).max(0.)
        } else {
            0.
        };
    if width > 2. * FIELD_HALF_MM || height > 2. * FIELD_HALF_MM {
        return Err(format!(
            "Grid is {width:.2} × {height:.2} mm including any labels. The field is 69 × 69 mm."
        ));
    }
    draft.objects[0].transform = Transform2D::translate(-width / 2., -height / 2.);
    for (j, &y) in ys.iter().enumerate() {
        for (i, &x) in xs.iter().enumerate() {
            let name = format!(
                "C{}R{} · {}{} · {}{}",
                i + 1,
                j + 1,
                number(x),
                r.x_axis.short(),
                number(y),
                r.y_axis.short()
            );
            let (mut pen, mut fill) = (r.base_pen, r.fill);
            set(r.x_axis, x, &mut pen, &mut fill)?;
            set(r.y_axis, y, &mut pen, &mut fill)?;
            validate(pen).map_err(|e| format!("{name}: {e}"))?;
            let kind = if r.contour_only {
                OpKind::Contour(Default::default())
            } else {
                if !(0.02..=2.).contains(&fill.pitch_mm)
                    || !fill.angle_deg.is_finite()
                    || !fill.cross_angle_deg.is_finite()
                    || !(0.0..cell / 2.).contains(&fill.inset_mm)
                {
                    return Err(format!(
                        "{name}: invalid fill angle, pitch (0.02–2 mm) or inset"
                    ));
                }
                OpKind::Fill(fill)
            };
            let op = LaserOp {
                enabled: true,
                pen,
                kind,
            };
            append(
                &mut draft,
                root,
                name,
                PrimitiveShape::Rect {
                    width: cell,
                    height: cell,
                    corner_radius: 0.,
                },
                op,
                left + i as f64 * step,
                top + j as f64 * step,
            );
        }
    }
    let preview = super::compile_document(&draft, &super::NoAssets).preview;
    if !preview.valid_to_arm {
        let reason = preview
            .diagnostics
            .iter()
            .find(|d| d.level == shared::Level::Danger)
            .map_or("No marks", |d| &d.message);
        return Err(format!(
            "Grid {width:.2} × {height:.2} mm failed preflight. {reason}"
        ));
    }
    let ids = draft.objects.iter().map(|o| o.id).collect();
    doc.next_id = draft.next_id;
    doc.objects.append(&mut draft.objects);
    Ok(ids)
}
