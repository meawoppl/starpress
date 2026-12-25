use super::{contour, geometry, hatch, raster, AssetLookup, CompiledJob, CompiledPass};
use shared::*;
use std::collections::{BTreeSet, HashMap};

const PREVIEW_LIMIT: usize = 25_000;
fn report(p: &mut ToolpathPreview, level: Level, id: Option<ObjId>, msg: impl Into<String>) {
    p.diagnostics.push(StudioDiagnostic {
        level,
        obj_id: id,
        message: msg.into(),
    })
}

struct Task<'a> {
    obj: &'a SceneObject,
    priority: i32,
    op: LaserOp,
    badge: String,
    color: Rgba,
}
fn tasks<'a>(doc: &'a Document, p: &mut ToolpathPreview) -> Vec<Task<'a>> {
    let mut tasks = vec![];
    let mut indexed = HashMap::new();
    for obj in &doc.objects {
        if indexed.insert(obj.id, obj).is_some() {
            report(p, Level::Danger, Some(obj.id), "Duplicate object id");
            return vec![];
        }
    }
    for obj in &doc.objects {
        let id = obj.id;
        let mut parent = obj.parent;
        for _ in 0..64 {
            let Some(pid) = parent else { break };
            let Some(next) = indexed.get(&pid) else { break };
            parent = next.parent;
        }
        if parent.is_some() {
            report(
                p,
                Level::Danger,
                Some(id),
                "Missing, cyclic or excessively deep parent chain",
            );
            continue;
        }
        if matches!(obj.kind, ObjectKind::Group) || !doc.effective_visible(id) {
            continue;
        }
        let Some((priority, op)) = doc.resolve_op(id) else {
            report(
                p,
                Level::Danger,
                Some(id),
                "Operation could not be resolved",
            );
            continue;
        };
        if !op.enabled || matches!(op.kind, OpKind::Reference) {
            continue;
        }
        match op.pen.validate() {
            Ok(PenValidation::Verified) => {}
            Ok(PenValidation::Untested(note)) => report(p, Level::Warning, Some(id), note),
            Err(e) => {
                report(p, Level::Danger, Some(id), e);
                continue;
            }
        }
        if op.pen.laser_on_delay_us != 0 {
            report(
                p,
                Level::Danger,
                Some(id),
                "Laser-on delay is unsupported by this controller",
            );
            continue;
        }
        let rule = obj
            .swatch_color
            .and_then(|c| doc.match_color_rule(c))
            .filter(|rule| rule.op == op && obj.op == OpBinding::ByColor);
        let badge = rule.map_or_else(|| op.kind.short_badge().into(), |r| r.badge.clone());
        let color = rule
            .map(|r| r.color)
            .or(obj.swatch_color)
            .unwrap_or(Rgba::rgb(255, 181, 71));
        tasks.push(Task {
            obj,
            priority,
            op,
            badge,
            color,
        });
    }
    tasks.sort_by_key(|t| (default_priority_for(&t.op.kind), t.priority, t.obj.order));
    tasks
}

fn group(
    doc: &Document,
    tasks: &[Task],
    assets: &dyn AssetLookup,
    p: &mut ToolpathPreview,
) -> CompiledPass {
    let first = &tasks[0];
    let op = first.op;
    let cut = matches!(op.kind, OpKind::Cut(_));
    let (cooldown_ms, z_step_mm, z_steps) = if let OpKind::Cut(c) = op.kind {
        (c.cooldown_ms, c.z_step_mm, c.z_steps)
    } else {
        (0, 0.0, 1)
    };
    let mut pass = CompiledPass {
        label: format!("{} · {}", first.obj.name, op.kind.label()),
        color: first.color,
        op_badge: first.badge.clone(),
        pen: op.pen,
        cooldown_ms,
        z_step_mm,
        z_steps,
        seconds: 0.,
        strokes: vec![],
        polylines: vec![],
    };
    if let OpKind::Cut(c) = op.kind {
        if !c.z_step_mm.is_finite() || !(0.0..=5.0).contains(&c.z_step_mm) {
            report(
                p,
                Level::Danger,
                Some(first.obj.id),
                "Z step must be between 0.0 and 5.0 mm",
            );
        }
        if c.z_steps == 0 || c.z_steps > 50 {
            report(
                p,
                Level::Danger,
                Some(first.obj.id),
                "Z cuts count must be between 1 and 50",
            );
        }
        if c.z_step_mm.is_finite() && c.z_step_mm > 0.0 && c.z_steps > 1 {
            let total_drop = c.z_step_mm * f64::from(c.z_steps - 1);
            if total_drop > 25.0 {
                report(
                    p,
                    Level::Danger,
                    Some(first.obj.id),
                    format!(
                        "Total Z step-down ({total_drop:.2} mm) exceeds the 25.0 mm safety limit."
                    ),
                );
            } else {
                report(
                    p,
                    Level::Warning,
                    Some(first.obj.id),
                    format!(
                        "Z-stepping enabled: {} cuts stepping down {:.2} mm (total -{:.2} mm), then returning to work surface. Verify head clearance.",
                        c.z_steps, c.z_step_mm, total_drop
                    ),
                );
            }
        }
    }
    let dense = match op.kind {
        OpKind::Fill(f) => f.cross_hatch || f.pitch_mm < 0.06,
        OpKind::Raster(r) => r.dpi > 500.,
        _ => false,
    };
    if cut {
        p.thermal_risk = ThermalRisk::HighCut
    } else if p.thermal_risk == ThermalRisk::Low
        && (op.pen.passes > 1 || op.pen.speed_mm_s < 100. || dense)
    {
        p.thermal_risk = ThermalRisk::Elevated
    }
    let mut paths = vec![];
    for task in tasks {
        let obj = task.obj;
        let id = obj.id;
        let t = doc.world_affine(id);
        if !t.0.iter().all(|v| v.is_finite() && v.abs() <= 100_000.) || t.inverse().is_none() {
            report(p, Level::Danger, Some(id), "Invalid or singular transform");
            continue;
        }
        let start = pass.strokes.len();
        let initial = paths.len() + pass.polylines.len();
        let result = (|| -> Result<(), String> {
            if let OpKind::Raster(r) = op.kind {
                let travel = raster::render(&mut pass, obj, t, r, assets)?;
                if !travel.is_empty() {
                    report(
                        p,
                        Level::Warning,
                        Some(id),
                        "Overscan shows clearance only. Extra lead-in moves are not executed.",
                    );
                    for (a, b) in travel {
                        if !bed_in_field(a) || !bed_in_field(b) {
                            p.out_of_field.push(id)
                        }
                        if p.jumps.len() < PREVIEW_LIMIT {
                            p.jumps.push((a, b))
                        }
                    }
                }
            } else {
                let (mut lines, parity) = geometry::flatten(&obj.kind, t)?;
                if matches!(
                    obj.kind,
                    ObjectKind::Primitive(PrimitiveShape::QrCode { .. })
                ) {
                    lines = geometry::polygons(&lines, false, 0.)?;
                }
                if let OpKind::Fill(f) = op.kind {
                    hatch::fill(&mut pass, id, &lines, parity, f)?;
                } else {
                    if let OpKind::Contour(c) = op.kind {
                        if c.closed_only {
                            lines.retain(|line| line.closed);
                            if lines.is_empty() {
                                return Ok(());
                            }
                        }
                    }
                    paths.extend(lines.into_iter().map(|path| (id, path)))
                }
            }
            if pass.strokes.len() == start && paths.len() + pass.polylines.len() == initial {
                return Err(
                    "No drawable geometry for this operation. Check size, pitch or path closure."
                        .into(),
                );
            }
            Ok(())
        })();
        if let Err(e) = result {
            report(p, Level::Danger, Some(id), e)
        }
        if pass.strokes.len() > geometry::MAX_SEGMENTS {
            report(p, Level::Danger, Some(id), "Too many strokes in pass");
            break;
        }
    }
    if !paths.is_empty() {
        if let Err(e) = contour::build(&mut pass, paths, op.kind) {
            report(p, Level::Danger, Some(first.obj.id), e)
        }
    }
    pass
}

fn summarize(job: &mut CompiledJob) {
    let p = &mut job.preview;
    let mut outside: BTreeSet<_> = p.out_of_field.drain(..).collect();
    let mut check = |id: ObjId, pt: Point| {
        if !bed_in_field(pt) {
            outside.insert(id);
        }
        let b = p.bounds.get_or_insert(Bounds { min: pt, max: pt });
        b.min.x = b.min.x.min(pt.x);
        b.min.y = b.min.y.min(pt.y);
        b.max.x = b.max.x.max(pt.x);
        b.max.y = b.max.y.max(pt.y);
    };
    let mut here = Point::default();
    let mut available = PREVIEW_LIMIT;
    let total: usize = job
        .passes
        .iter()
        .map(|x| x.strokes.len() + x.polylines.iter().map(|l| l.1.len()).sum::<usize>())
        .sum();
    let stride = total.div_ceil(PREVIEW_LIMIT).max(1);
    let mut index = 0usize;
    for pass in &mut job.passes {
        let pen = pass.pen;
        let mut view = PreviewPass {
            label: pass.label.clone(),
            op_badge: pass.op_badge.clone(),
            color: pass.color,
            passes: pen.passes,
            seconds: 0.,
            strokes: vec![],
            polylines: vec![],
        };
        let mut seconds = 0.;
        let mut edge = |id, a: Point, b: Point, first: bool| {
            check(id, a);
            check(id, b);
            if first {
                if here.distance(a) > 1e-8 && p.jumps.len() < PREVIEW_LIMIT {
                    p.jumps.push((here, a))
                }
                seconds += here.distance(a) / pen.jump_mm_s
                    + f64::from(pen.jump_delay_us + pen.mark_end_delay_us) * 1e-6;
            } else {
                seconds += f64::from(pen.corner_delay_us) * 1e-6
            }
            seconds += a.distance(b) / pen.speed_mm_s;
            here = b;
        };
        for &(id, a, b) in &pass.strokes {
            edge(id, a, b, true);
            if available > 0 && index.is_multiple_of(stride) {
                view.strokes.push(PreviewStroke { from: a, to: b });
                available -= 1
            }
            index += 1;
        }
        for (id, line, closed) in &pass.polylines {
            for (i, w) in line.windows(2).enumerate() {
                edge(*id, w[0], w[1], i == 0 || !pen.continuous_polylines)
            }
            if *closed {
                edge(
                    *id,
                    *line.last().unwrap(),
                    line[0],
                    !pen.continuous_polylines,
                )
            }
            if line.len() <= available {
                view.polylines.push(PreviewPolyline {
                    points: line.clone(),
                    closed: *closed,
                });
                available -= line.len()
            } else {
                for w in line.windows(2).step_by(stride).take(available) {
                    view.strokes.push(PreviewStroke {
                        from: w[0],
                        to: w[1],
                    });
                    available -= 1;
                }
            }
        }
        let z_layers = if pass.z_step_mm.is_finite() && pass.z_step_mm > 0.0 && pass.z_steps > 1 {
            pass.z_steps
        } else {
            1
        };
        let z_travel_s = if z_layers > 1 {
            let drop = pass.z_step_mm * f64::from(z_layers - 1);
            2.0 * drop + 0.25 * f64::from(z_layers)
        } else {
            0.0
        };
        pass.seconds = (seconds + f64::from(pass.cooldown_ms) / 1000.)
            * f64::from(pen.passes)
            * f64::from(z_layers)
            + z_travel_s;
        view.passes = pen.passes.saturating_mul(z_layers);
        view.seconds = pass.seconds;
        p.total_seconds += pass.seconds;
        p.total_strokes += pass.strokes.len();
        p.total_polylines += pass.polylines.len();
        p.passes.push(view)
    }
    p.out_of_field = outside.into_iter().collect();
    if !p.out_of_field.is_empty() {
        report(
            p,
            Level::Danger,
            None,
            "Toolpath exceeds the ±34.5 mm field",
        )
    }
    if total > PREVIEW_LIMIT {
        report(
            p,
            Level::Info,
            None,
            "Preview sampled. The complete toolpath is retained.",
        )
    }
    if job.passes.is_empty() {
        report(p, Level::Warning, None, "No visible enabled marks")
    }
    match p.thermal_risk {
        ThermalRisk::HighCut => report(
            p,
            Level::Warning,
            None,
            "Cutting operation. Check material, holding tabs and cooldown.",
        ),
        ThermalRisk::Elevated => report(
            p,
            Level::Warning,
            None,
            "Elevated thermal load from speed, density or repeated passes.",
        ),
        ThermalRisk::Low => {}
    }
    p.valid_to_arm = !job.passes.is_empty()
        && p.total_seconds.is_finite()
        && !p.diagnostics.iter().any(|d| d.level == Level::Danger);
}

pub(super) fn compile(doc: &Document, assets: &dyn AssetLookup) -> CompiledJob {
    let mut job = CompiledJob {
        doc_version: doc.version,
        passes: vec![],
        preview: ToolpathPreview {
            doc_version: doc.version,
            ..Default::default()
        },
    };
    let tasks = tasks(doc, &mut job.preview);
    let mut remaining = geometry::MAX_SEGMENTS;
    for chunk in tasks.chunk_by(|a, b| {
        a.priority == b.priority && a.op == b.op && a.badge == b.badge && a.color == b.color
    }) {
        let mut pass = group(doc, chunk, assets, &mut job.preview);
        let finite = |p: Point| p.x.is_finite() && p.y.is_finite();
        if pass
            .strokes
            .iter()
            .any(|(_, a, b)| !finite(*a) || !finite(*b))
            || pass
                .polylines
                .iter()
                .any(|(_, line, _)| line.iter().any(|p| !finite(*p)))
        {
            report(
                &mut job.preview,
                Level::Danger,
                Some(chunk[0].obj.id),
                "Non-finite toolpath coordinate",
            );
            continue;
        }
        pass.strokes.retain(|(_, a, b)| a.distance(*b) > 1e-8);
        pass.polylines.retain(|(_, l, _)| l.len() >= 2);
        let n = pass.strokes.len()
            + pass
                .polylines
                .iter()
                .map(|(_, l, _)| l.len())
                .sum::<usize>();
        if n > remaining {
            report(
                &mut job.preview,
                Level::Danger,
                None,
                "Document exceeds the toolpath limit",
            );
            break;
        }
        remaining -= n;
        if n > 0 {
            job.passes.push(pass)
        }
    }
    summarize(&mut job);
    job
}
