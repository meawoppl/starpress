//! Scriptable star-marking HTTP API and dedicated live next-pedal-push preview endpoints.
//!
//! Safety invariant: HTTP endpoints can stage, compile, preview, arm, or disarm Studio
//! artwork, but can NEVER fire the UV laser without a physical foot pedal press-and-release
//! while all `Engine` interlocks hold.

use crate::studio::{self, contained, Assets, Compiled};
use crate::{lock, AppState};
use art::studio::{apply_alignment_to_roots, generate_stars, import_svg};
use axum::extract::{Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse};
use axum::Json;
use serde::Deserialize;
use shared::{
    Affine2D, Calibration, ClientMsg, Document, FrameInfo, LaserOp, MaterialPreset,
    NextPedalSummary, ObjId, ObjectKind, OpBinding, PassBrief, Phase, Point, SceneObject,
    ScriptArmRequest, ScriptContext, ScriptMarkRequest, ScriptMarkResponse, ThermalRisk,
    WorkpieceAlignmentInfo, WorkspaceMode, BUILD_GIT_HASH, BUILD_VERSION, FIELD_HALF_MM,
    SCRIPT_FRAME_PATH, SCRIPT_PREVIEW_PATH, SCRIPT_PREVIEW_SVG_PATH,
};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Instant;

const LONGEST_NAME: usize = 80;
/// Cap rendered individual hatch strokes in standalone SVG so huge raster/fill jobs stay fast.
const MAX_SVG_STROKES: usize = 18_000;

type Refusal = (StatusCode, String);

#[derive(Debug, Default, Deserialize)]
pub struct ContextQuery {
    #[serde(default)]
    pub include_frame: bool,
    #[serde(default)]
    pub include_preview: bool,
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn clean_name(raw: Option<&str>, fallback: &str) -> String {
    let cleaned: String = raw
        .unwrap_or_default()
        .trim()
        .chars()
        .take(LONGEST_NAME)
        .collect();
    if cleaned.is_empty() {
        fallback.into()
    } else {
        cleaned
    }
}

fn resolve_op(preset: Option<&str>, explicit: Option<LaserOp>) -> Result<Option<LaserOp>, String> {
    if let Some(op) = explicit {
        return Ok(Some(op));
    }
    let Some(raw) = preset.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let builtins = MaterialPreset::builtins();
    if let Some(found) = builtins
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(raw) || p.name.eq_ignore_ascii_case(raw))
    {
        return Ok(Some(found.op));
    }
    let valid: Vec<&str> = builtins.iter().map(|p| p.id.as_str()).collect();
    Err(format!(
        "Unknown material preset '{raw}'. Available presets: {}.",
        valid.join(", ")
    ))
}

fn current_compiled(
    engine: &crate::engine::Engine,
    doc: &Document,
    orientation: shared::BedOrientation,
) -> Option<Arc<Compiled>> {
    engine
        .latest_compiled()
        .filter(|c| c.version == doc.version && c.orientation == orientation)
}

fn build_next_pedal_summary(
    engine: &crate::engine::Engine,
    now: Instant,
) -> (NextPedalSummary, Option<Arc<Compiled>>) {
    let live = engine.live(now);
    let doc = engine.doc();
    let compiled = current_compiled(engine, &doc, live.bed_orientation);

    let arm_refusal = engine.cannot_arm_studio(false, false, now);
    let refusal = if live.armed {
        match &live.phase {
            Phase::Settle { reason } => Some(reason.clone()),
            Phase::Fault { message, .. } => Some(message.clone()),
            _ => None,
        }
    } else {
        arm_refusal.clone()
    };

    let (
        compiled_version,
        strokes,
        polylines,
        passes,
        total_seconds,
        thermal_risk,
        bounds,
        diagnostics,
        pass_summary,
    ) = if let Some(c) = &compiled {
        let brief = c
            .preview
            .passes
            .iter()
            .map(|p| PassBrief {
                label: p.label.clone(),
                op_badge: p.op_badge.clone(),
                passes: p.passes,
                strokes: p.strokes.len(),
                polylines: p.polylines.len(),
                seconds: p.seconds,
            })
            .collect();
        (
            Some(c.version),
            c.preview.total_strokes,
            c.preview.total_polylines,
            c.passes,
            c.preview.total_seconds,
            c.preview.thermal_risk,
            c.preview.bounds,
            c.preview.diagnostics.clone(),
            brief,
        )
    } else {
        (
            None,
            0,
            0,
            0,
            0.0,
            ThermalRisk::Low,
            None,
            Vec::new(),
            Vec::new(),
        )
    };

    let will_fire_on_pedal = live.armed && live.phase == Phase::Ready;
    let summary = NextPedalSummary {
        mode: live.mode,
        doc_name: doc.name.clone(),
        doc_version: doc.version,
        compiled_version,
        ready_to_arm: arm_refusal.is_none(),
        armed: live.armed,
        will_fire_on_pedal,
        refusal,
        strokes,
        polylines,
        passes,
        total_seconds,
        thermal_risk,
        bounds,
        diagnostics,
        pass_summary,
    };
    (summary, compiled)
}

fn build_script_context(
    state: &AppState,
    include_frame: bool,
    include_preview: bool,
    frame_url: &str,
    preview_url: &str,
    preview_svg_url: &str,
) -> ScriptContext {
    let now = Instant::now();
    let frame_arc = state.frames.borrow().clone();
    let (live, live_alignment, next_pedal, compiled) = {
        let engine = lock(&state.engine);
        let live = engine.live(now);
        let align = engine.workpiece_alignment(now);
        let (summary, compiled) = build_next_pedal_summary(&engine, now);
        (live, align, summary, compiled)
    };
    let script_alignment = lock(&state.script_alignment).clone();
    // Prefer an explicit script alignment when in Studio mode, falling back to live AprilTag pose.
    let alignment = match (live.mode, script_alignment, live_alignment) {
        (WorkspaceMode::Studio, Some(s), _) => Some(s),
        (_, _, Some(w)) => Some(w),
        (_, Some(s), None) => Some(s),
        _ => None,
    };

    let (width, height) = live.picture;
    let frame = FrameInfo {
        width,
        height,
        available: frame_arc.is_some(),
        age_ms: frame_arc
            .as_ref()
            .map(|f| now.saturating_duration_since(f.at).as_millis() as u64),
        url: frame_url.to_string(),
        jpeg_base64: if include_frame {
            frame_arc.as_ref().map(|f| encode_base64(&f.jpeg))
        } else {
            None
        },
    };

    ScriptContext {
        version: BUILD_VERSION.to_string(),
        git_hash: BUILD_GIT_HASH.to_string(),
        mode: live.mode,
        phase: live.phase,
        armed: live.armed,
        machine: live.machine,
        calibrated: live.calibration == Calibration::Done,
        camera_map: live.camera_map,
        bed_orientation: live.bed_orientation,
        field_mm: FIELD_HALF_MM * 2.0,
        field_half_mm: FIELD_HALF_MM,
        frame,
        tags: live.tags,
        alignment,
        next_pedal,
        preview_url: preview_url.to_string(),
        preview_svg_url: preview_svg_url.to_string(),
        preview_port: state.preview_port,
        preview: if include_preview {
            compiled.map(|c| c.preview.clone())
        } else {
            None
        },
    }
}

/// `GET /api/script/context` — current camera frame metadata (and optional base64 JPEG),
/// workpiece/script alignment, machine status, and compiled next-pedal summary.
pub async fn context(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ContextQuery>,
) -> Json<ScriptContext> {
    Json(build_script_context(
        &state,
        query.include_frame,
        query.include_preview,
        SCRIPT_FRAME_PATH,
        SCRIPT_PREVIEW_PATH,
        SCRIPT_PREVIEW_SVG_PATH,
    ))
}

/// `GET /state.json` on the dedicated `--preview-port` server.
pub async fn preview_port_state(State(state): State<Arc<AppState>>) -> Json<ScriptContext> {
    Json(build_script_context(
        &state,
        false,
        true,
        "/frame.jpg",
        "/",
        "/preview.svg",
    ))
}

/// `GET /api/script/frame.jpg` and `GET /frame.jpg` — latest live camera frame as JPEG.
pub async fn frame(State(state): State<Arc<AppState>>) -> Result<impl IntoResponse, StatusCode> {
    let frame = state
        .frames
        .borrow()
        .clone()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let headers = [
        (CONTENT_TYPE, "image/jpeg"),
        (CACHE_CONTROL, "no-store"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    Ok((headers, frame.jpeg.clone()))
}

fn append_custom_objects(
    doc: &mut Document,
    mut objects: Vec<SceneObject>,
    alignment: Affine2D,
    op_override: Option<&LaserOp>,
) -> Vec<ObjId> {
    let mut existing: HashSet<ObjId> = doc.objects.iter().map(|o| o.id).collect();
    let mut id_map = std::collections::HashMap::new();
    for obj in &mut objects {
        let old_id = obj.id;
        let new_id = if old_id == 0 || existing.contains(&old_id) {
            doc.alloc_id()
        } else {
            doc.next_id = doc.next_id.max(old_id.saturating_add(1));
            old_id
        };
        existing.insert(new_id);
        if old_id != 0 {
            id_map.insert(old_id, new_id);
        }
        obj.id = new_id;
    }
    let mut next_order = doc
        .objects
        .iter()
        .map(|o| o.order)
        .max()
        .map_or(0, |o| o.saturating_add(1));
    let mut added_ids = Vec::with_capacity(objects.len());
    for mut obj in objects {
        if let Some(p) = obj.parent {
            if let Some(&mapped) = id_map.get(&p) {
                obj.parent = Some(mapped);
            }
        }
        obj.order = next_order;
        next_order = next_order.saturating_add(1);
        if let Some(custom) = op_override {
            if !matches!(obj.kind, ObjectKind::Group) {
                obj.op = OpBinding::Custom(*custom);
            }
        }
        added_ids.push(obj.id);
        doc.objects.push(obj);
    }
    apply_alignment_to_roots(doc, &added_ids, alignment);
    added_ids
}

/// `POST /api/script/mark` (and `/api/script/stage`) — generates/stages parametric starfields,
/// arbitrary SVGs, or Studio scene objects with optional workplace/workpiece alignment, compiles
/// synchronously, and optionally arms the physical foot pedal (never fires UV directly).
pub async fn mark(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ScriptMarkRequest>,
) -> Result<Json<ScriptMarkResponse>, Refusal> {
    tokio::task::spawn_blocking(move || mark_blocking(&state, req))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(Json)
}

fn mark_blocking(state: &AppState, req: ScriptMarkRequest) -> Result<ScriptMarkResponse, Refusal> {
    let now = Instant::now();
    let (mut doc, live_alignment, orientation) = {
        let engine = lock(&state.engine);
        if engine.busy() {
            return Err((
                StatusCode::CONFLICT,
                "Wait until marking finishes before staging new artwork.".into(),
            ));
        }
        (
            Document::clone(&engine.doc()),
            engine.workpiece_alignment(now),
            engine.live(now).bed_orientation,
        )
    };

    let alignment_affine = match &req.alignment {
        Some(a) => a
            .resolve(live_alignment.as_ref().map(|w| w.workpiece_to_bed))
            .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e))?,
        None => Affine2D::IDENTITY,
    };

    let resolved_op = resolve_op(req.preset.as_deref(), req.op)
        .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e))?;

    if let Some(name) = req.name.as_deref() {
        let cleaned = clean_name(Some(name), &doc.name);
        if !cleaned.is_empty() {
            doc.name = cleaned;
        }
    }
    if let Some(rules) = req.color_rules {
        doc.color_rules = rules;
    }
    if req.replace {
        doc.objects.clear();
    }

    let mut added_ids = Vec::new();
    let mut warnings = Vec::new();
    let mut stars_placed = 0usize;

    if let Some(spec) = req.stars {
        let layer_name = clean_name(req.name.as_deref(), "Starfield");
        let outcome = generate_stars(&mut doc, &layer_name, &spec, alignment_affine, resolved_op)
            .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e))?;
        added_ids.extend(outcome.added_ids);
        stars_placed = outcome.stars_placed;
        if outcome.skipped_out_of_field > 0 {
            warnings.push(format!(
                "{} star(s) fell outside the ±{FIELD_HALF_MM:.1} mm laser field and were skipped.",
                outcome.skipped_out_of_field
            ));
        }
    }

    if let Some(svg) = req.svg {
        let svg_name = clean_name(req.name.as_deref(), "Script SVG");
        let assets: &Assets = &state.assets;
        let outcome = contained(|| import_svg(&mut doc, &svg_name, &svg))
            .and_then(|r| r)
            .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e))?;
        for (id, bytes) in &outcome.embedded_images {
            assets
                .add(id, bytes)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        }
        apply_alignment_to_roots(&mut doc, &outcome.added_ids, alignment_affine);
        if let Some(custom) = resolved_op {
            let added_set: HashSet<ObjId> = outcome.added_ids.iter().copied().collect();
            for obj in &mut doc.objects {
                if added_set.contains(&obj.id) && !matches!(obj.kind, ObjectKind::Group) {
                    obj.op = OpBinding::Custom(custom);
                }
            }
        }
        added_ids.extend(outcome.added_ids);
        warnings.extend(outcome.warnings);
    }

    if let Some(objects) = req.objects {
        let ids = append_custom_objects(&mut doc, objects, alignment_affine, resolved_op.as_ref());
        added_ids.extend(ids);
    }

    // Stage the document into Studio mode and switch workbench if simulated.
    let staged_doc = {
        let mut engine = lock(&state.engine);
        let was_busy = engine.busy();
        engine.stage_studio(doc, Instant::now()).map_err(|e| {
            let code = if was_busy {
                StatusCode::CONFLICT
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            };
            (code, e)
        })?
    };
    if let Some(bench) = &state.bench {
        bench.show(WorkspaceMode::Studio);
    }

    // Track script alignment for the live preview overlay.
    {
        let mut slot = lock(&state.script_alignment);
        if let Some(ref a) = req.alignment {
            let from_pose = a
                .use_workpiece_pose
                .then_some(live_alignment.as_ref())
                .flatten();
            *slot = Some(WorkpieceAlignmentInfo {
                source: if a.use_workpiece_pose {
                    "apriltag+script".into()
                } else {
                    "script".into()
                },
                label: a
                    .label
                    .clone()
                    .or_else(|| from_pose.and_then(|w| w.label.clone())),
                pose: from_pose.and_then(|w| w.pose),
                rms_mm: from_pose.and_then(|w| w.rms_mm),
                tags_used: from_pose.map_or(0, |w| w.tags_used),
                workpiece_to_bed: alignment_affine,
                face_to_picture: from_pose.and_then(|w| w.face_to_picture),
            });
        } else if req.replace {
            *slot = None;
        }
    }

    // Compile synchronously outside the engine lock so the next-pedal preview is immediately ready.
    let compiled = studio::compile_now(&staged_doc, orientation, &state.assets);
    let mut arm_error = None;
    let next_pedal = {
        let mut engine = lock(&state.engine);
        engine.compiled(compiled);
        if req.arm {
            let now = Instant::now();
            if let Some(reason) =
                engine.cannot_arm_studio(req.ignore_door, req.ignore_calibration, now)
            {
                arm_error = Some(reason);
            } else {
                engine.handle(
                    ClientMsg::ArmStudio {
                        ignore_door: req.ignore_door,
                        ignore_calibration: req.ignore_calibration,
                    },
                    now,
                );
            }
        }
        build_next_pedal_summary(&engine, Instant::now()).0
    };

    Ok(ScriptMarkResponse {
        doc_version: staged_doc.version,
        added_ids,
        stars_placed,
        alignment_applied: req.alignment.is_some().then_some(alignment_affine),
        warnings,
        next_pedal,
        preview_url: SCRIPT_PREVIEW_PATH.to_string(),
        preview_svg_url: SCRIPT_PREVIEW_SVG_PATH.to_string(),
        arm_error,
    })
}

/// `POST /api/script/arm` — arms the physical foot pedal for the compiled Studio document.
pub async fn arm(
    State(state): State<Arc<AppState>>,
    body: Option<Json<ScriptArmRequest>>,
) -> Result<Json<NextPedalSummary>, Refusal> {
    let req = body.map(|Json(r)| r).unwrap_or_default();
    let now = Instant::now();
    let mut engine = lock(&state.engine);
    if let Some(reason) = engine.cannot_arm_studio(req.ignore_door, req.ignore_calibration, now) {
        return Err((StatusCode::CONFLICT, reason));
    }
    engine.handle(
        ClientMsg::ArmStudio {
            ignore_door: req.ignore_door,
            ignore_calibration: req.ignore_calibration,
        },
        now,
    );
    Ok(Json(build_next_pedal_summary(&engine, Instant::now()).0))
}

/// `POST /api/script/disarm` — disarms the foot pedal immediately.
pub async fn disarm(State(state): State<Arc<AppState>>) -> Json<NextPedalSummary> {
    let now = Instant::now();
    let mut engine = lock(&state.engine);
    engine.handle(ClientMsg::Disarm, now);
    Json(build_next_pedal_summary(&engine, Instant::now()).0)
}

/// Zero-blue pass stroke colors matching Starpress's amber-eyewear palette.
fn pass_stroke_color(index: usize, op_badge: &str) -> &'static str {
    let lower = op_badge.to_ascii_lowercase();
    if lower.contains("cut") {
        "#ff5340"
    } else if lower.contains("contour") || lower.contains("score") {
        "#9be564"
    } else {
        const PALETTE: [&str; 4] = ["#ffb547", "#ffd68a", "#9be564", "#e8962e"];
        PALETTE[index % PALETTE.len()]
    }
}

/// `GET /api/script/preview.svg` and `GET /preview.svg` — standalone self-contained SVG
/// showing the exact compiled toolpaths, laser field, alignment axes, and status summary
/// that will be applied on the next foot pedal push.
pub async fn preview_svg(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let ctx = build_script_context(
        &state,
        false,
        true,
        SCRIPT_FRAME_PATH,
        SCRIPT_PREVIEW_PATH,
        SCRIPT_PREVIEW_SVG_PATH,
    );
    let svg = render_preview_svg(&ctx);
    let headers = [
        (CONTENT_TYPE, "image/svg+xml; charset=utf-8"),
        (CACHE_CONTROL, "no-store"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    (headers, svg)
}

fn render_preview_svg(ctx: &ScriptContext) -> String {
    let half = ctx.field_half_mm;
    let np = &ctx.next_pedal;
    let status_color = if np.will_fire_on_pedal {
        "#9be564"
    } else if np.armed {
        "#ffb547"
    } else if np.refusal.is_some() {
        "#ff5340"
    } else {
        "#e8962e"
    };
    let status_text = if np.will_fire_on_pedal {
        "ARMED · NEXT PEDAL PUSH WILL MARK"
    } else if np.armed {
        "ARMED · WAITING TO SETTLE"
    } else if np.ready_to_arm {
        "STAGED · READY TO ARM"
    } else {
        "STAGED · NOT READY"
    };

    let mut svg = String::with_capacity(16 * 1024);
    let _ = writeln!(
        svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-41 -41 82 91" width="820" height="910" role="img" aria-label="Starpress Next Pedal Push Preview">"##
    );
    let _ = writeln!(
        svg,
        r##"<rect x="-41" y="-41" width="82" height="91" fill="#12100e"/>"##
    );

    // 10 mm bed grid inside the field.
    let _ = writeln!(svg, r##"<g stroke="#29221c" stroke-width="0.18">"##);
    for tick in [-30, -20, -10, 0, 10, 20, 30] {
        let _ = writeln!(
            svg,
            r#"<line x1="{tick}" y1="-{half:.2}" x2="{tick}" y2="{half:.2}"/>"#
        );
        let _ = writeln!(
            svg,
            r#"<line x1="-{half:.2}" y1="{tick}" x2="{half:.2}" y2="{tick}"/>"#
        );
    }
    let _ = writeln!(svg, "</g>");

    // Crosshair at bed origin (0, 0).
    let _ = writeln!(
        svg,
        r##"<g stroke="#524438" stroke-width="0.22"><line x1="-2.5" y1="0" x2="2.5" y2="0"/><line x1="0" y1="-2.5" x2="0" y2="2.5"/></g>"##
    );

    // Reachable +-34.5 mm laser field boundary.
    let _ = writeln!(
        svg,
        r##"<rect x="-{half:.2}" y="-{half:.2}" width="{:.2}" height="{:.2}" fill="none" stroke="{status_color}" stroke-width="0.35" stroke-dasharray="1.4 0.9"/>"##,
        half * 2.0,
        half * 2.0
    );

    // Optional alignment origin & local X/Y axes (8 mm arrows).
    if let Some(align) = &ctx.alignment {
        let m = align.workpiece_to_bed;
        let o = m.apply(Point::new(0.0, 0.0));
        let ax = m.apply(Point::new(8.0, 0.0));
        let ay = m.apply(Point::new(0.0, 8.0));
        let _ = writeln!(
            svg,
            r##"<g stroke-linecap="round"><line x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="#ff5340" stroke-width="0.36"/><line x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="#9be564" stroke-width="0.36"/><circle cx="{:.2}" cy="{:.2}" r="0.65" fill="#ffb547"/></g>"##,
            o.x, o.y, ax.x, ax.y, o.x, o.y, ay.x, ay.y, o.x, o.y
        );
    }

    // Compiled toolpath passes.
    if let Some(preview) = &ctx.preview {
        let total_strokes = preview.total_strokes.max(1);
        let stride = (total_strokes / MAX_SVG_STROKES).max(1);

        if !preview.jumps.is_empty() {
            let mut d = String::new();
            for (from, to) in preview.jumps.iter().take(600) {
                let _ = write!(d, "M{:.2} {:.2}L{:.2} {:.2}", from.x, from.y, to.x, to.y);
            }
            let _ = writeln!(
                svg,
                r##"<path d="{d}" fill="none" stroke="#594738" stroke-width="0.14" stroke-dasharray="0.6 0.6" opacity="0.65"/>"##
            );
        }

        for (idx, pass) in preview.passes.iter().enumerate() {
            let color = pass_stroke_color(idx, &pass.op_badge);
            if !pass.strokes.is_empty() {
                let mut d = String::with_capacity(pass.strokes.len().min(MAX_SVG_STROKES) * 18);
                for s in pass.strokes.iter().step_by(stride) {
                    let _ = write!(
                        d,
                        "M{:.2} {:.2}L{:.2} {:.2}",
                        s.from.x, s.from.y, s.to.x, s.to.y
                    );
                }
                let _ = writeln!(
                    svg,
                    r#"<path d="{d}" fill="none" stroke="{color}" stroke-width="0.22" stroke-linecap="round"/>"#
                );
            }
            if !pass.polylines.is_empty() {
                let mut d = String::new();
                for pl in &pass.polylines {
                    if let Some((first, rest)) = pl.points.split_first() {
                        let _ = write!(d, "M{:.2} {:.2}", first.x, first.y);
                        for pt in rest {
                            let _ = write!(d, "L{:.2} {:.2}", pt.x, pt.y);
                        }
                        if pl.closed {
                            d.push('Z');
                        }
                    }
                }
                let _ = writeln!(
                    svg,
                    r#"<path d="{d}" fill="none" stroke="{color}" stroke-width="0.30" stroke-linecap="round" stroke-linejoin="round"/>"#
                );
            }
        }
    } else {
        let _ = writeln!(
            svg,
            r##"<text x="0" y="0" text-anchor="middle" fill="#b8a999" font-family="ui-monospace,monospace" font-size="2.6">No compiled toolpath yet</text>"##
        );
    }

    // Bottom HUD bar.
    let _ = writeln!(
        svg,
        r##"<rect x="-41" y="36.5" width="82" height="13.5" fill="#1b1714" stroke="#3a3027" stroke-width="0.22"/>"##
    );
    let _ = writeln!(
        svg,
        r##"<text x="-38.8" y="40.6" fill="{status_color}" font-family="ui-monospace,monospace" font-size="2.25" font-weight="700">{status_text}</text>"##
    );
    let doc_line = format!(
        "{} · v{} · {} strokes · {} paths · {:.1}s",
        xml_escape(&np.doc_name),
        np.doc_version,
        np.strokes,
        np.polylines,
        np.total_seconds
    );
    let _ = writeln!(
        svg,
        r##"<text x="-38.8" y="44.4" fill="#f6efe6" font-family="ui-monospace,monospace" font-size="2.05">{doc_line}</text>"##
    );
    let sub_line = if let Some(refusal) = &np.refusal {
        xml_escape(refusal)
    } else if let Some(align) = &ctx.alignment {
        let label = align.label.as_deref().unwrap_or(align.source.as_str());
        let o = align.workpiece_to_bed.apply(Point::new(0.0, 0.0));
        format!(
            "Alignment: {} ({:+.2}, {:+.2} mm) · Field {:.0}x{:.0} mm",
            xml_escape(label),
            o.x,
            o.y,
            ctx.field_mm,
            ctx.field_mm
        )
    } else {
        format!(
            "Alignment: Bed origin (0, 0 mm) · Field {:.0}x{:.0} mm",
            ctx.field_mm, ctx.field_mm
        )
    };
    let _ = writeln!(
        svg,
        r##"<text x="-38.8" y="47.8" fill="#b8a999" font-family="ui-monospace,monospace" font-size="1.75">{sub_line}</text>"##
    );
    let _ = writeln!(svg, "</svg>");
    svg
}

/// `GET /preview` and `GET /api/script/preview` on the main Starpress port.
pub async fn preview_html(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let html = render_preview_html(
        "/api/script/context?include_preview=true",
        SCRIPT_FRAME_PATH,
        SCRIPT_PREVIEW_SVG_PATH,
        true,
        state.preview_port,
    );
    (
        [
            (CACHE_CONTROL, "no-store"),
            (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Html(html),
    )
}

/// `GET /` on the dedicated `--preview-port` server.
pub async fn preview_port_html(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let html = render_preview_html(
        "/state.json",
        "/frame.jpg",
        "/preview.svg",
        false,
        state.preview_port,
    );
    (
        [
            (CACHE_CONTROL, "no-store"),
            (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Html(html),
    )
}

fn render_preview_html(
    state_url: &str,
    frame_url: &str,
    svg_url: &str,
    show_studio_link: bool,
    preview_port: Option<u16>,
) -> String {
    let port_badge = preview_port
        .map(|p| format!("PREVIEW PORT :{p}"))
        .unwrap_or_else(|| "LIVE PREVIEW".into());
    let studio_link = if show_studio_link {
        r#"<a class="pill link" href="/">Open Studio</a>"#
    } else {
        ""
    };

    let template = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width,initial-scale=1"/>
<title>Starpress · Next Pedal Push Preview</title>
<style>
  :root {
    --bg: #12100e;
    --surface: #1b1714;
    --card: #221d19;
    --border: #3a3027;
    --text: #f6efe6;
    --muted: #b8a999;
    --amber: #ffb547;
    --amber-dim: #c4842a;
    --green: #9be564;
    --red: #ff5340;
  }
  * { box-sizing: border-box; }
  html, body {
    margin: 0; padding: 0; width: 100%; height: 100%;
    background: var(--bg); color: var(--text);
    font-family: ui-sans-serif, system-ui, -apple-system, sans-serif;
    overflow: hidden;
  }
  .shell {
    display: grid;
    grid-template-rows: auto 1fr;
    grid-template-columns: 1fr 310px;
    width: 100%; height: 100%;
  }
  @media (max-width: 860px) {
    .shell { grid-template-columns: 1fr; grid-template-rows: auto 1fr auto; }
    .side { max-height: 220px; border-left: none; border-top: 1px solid var(--border); }
  }
  header {
    grid-column: 1 / -1;
    display: flex; align-items: center; justify-content: space-between; gap: 12px;
    padding: 10px 16px;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
  }
  .brand { display: flex; align-items: center; gap: 10px; font-weight: 700; letter-spacing: .04em; }
  .dot { width: 10px; height: 10px; border-radius: 50%; background: var(--amber); box-shadow: 0 0 10px var(--amber); }
  .dot.ready { background: var(--green); box-shadow: 0 0 12px var(--green); }
  .dot.danger { background: var(--red); box-shadow: 0 0 12px var(--red); }
  .pills { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .pill {
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px; padding: 4px 10px; border-radius: 999px;
    background: var(--card); border: 1px solid var(--border); color: var(--muted);
    text-decoration: none;
  }
  .pill.status-armed { color: #12100e; background: var(--green); border-color: var(--green); font-weight: 700; }
  .pill.status-ready { color: var(--amber); border-color: var(--amber-dim); }
  .pill.status-danger { color: #12100e; background: var(--red); border-color: var(--red); font-weight: 700; }
  .pill.link:hover { border-color: var(--amber); color: var(--text); }
  .stage {
    position: relative; overflow: hidden; background: #0e0c0a;
    display: flex; align-items: center; justify-content: center;
  }
  #stage-box {
    position: relative;
    width: min(100%, 100vh - 64px);
    height: min(100%, 100vh - 64px);
    aspect-ratio: 1 / 1;
    max-width: 100%; max-height: 100%;
  }
  canvas#cam, svg#overlay {
    position: absolute; inset: 0; width: 100%; height: 100%;
    display: block;
  }
  .banner {
    position: absolute; top: 12px; left: 12px; right: 12px;
    pointer-events: none; display: flex; justify-content: space-between; gap: 8px;
  }
  .chip {
    background: rgba(18, 16, 14, 0.84);
    border: 1px solid var(--border);
    padding: 6px 10px; border-radius: 6px;
    font-family: ui-monospace, monospace; font-size: 12px; color: var(--text);
  }
  .side {
    background: var(--surface);
    border-left: 1px solid var(--border);
    padding: 14px;
    overflow-y: auto;
    display: flex; flex-direction: column; gap: 12px;
  }
  .card {
    background: var(--card); border: 1px solid var(--border);
    border-radius: 8px; padding: 11px 12px;
  }
  .card h3 {
    margin: 0 0 8px 0; font-size: 11px; text-transform: uppercase;
    letter-spacing: .08em; color: var(--muted);
  }
  .kv {
    display: grid; grid-template-columns: auto 1fr; gap: 5px 10px;
    font-family: ui-monospace, monospace; font-size: 12px;
  }
  .kv .k { color: var(--muted); }
  .kv .v { color: var(--text); text-align: right; overflow-wrap: anywhere; }
  .pass-row {
    display: flex; justify-content: space-between; align-items: center;
    padding: 5px 0; border-bottom: 1px solid #2e261f;
    font-family: ui-monospace, monospace; font-size: 12px;
  }
  .pass-row:last-child { border-bottom: none; }
  .swatch { display: inline-block; width: 9px; height: 9px; border-radius: 2px; margin-right: 6px; }
  .refusal {
    background: rgba(255, 83, 64, 0.14); border: 1px solid var(--red);
    color: #ffd0c7; border-radius: 8px; padding: 10px 12px; font-size: 12px; line-height: 1.45;
  }
  .controls { display: flex; flex-wrap: wrap; gap: 8px; font-size: 12px; color: var(--muted); }
  .controls label { display: flex; align-items: center; gap: 5px; cursor: pointer; }
  input[type="checkbox"] { accent-color: var(--amber); }
</style>
</head>
<body>
<div class="shell">
  <header>
    <div class="brand">
      <span id="status-dot" class="dot"></span>
      <span>STARPRESS · NEXT PEDAL PUSH</span>
      <span class="pill">__PORT_BADGE__</span>
    </div>
    <div class="pills">
      <span id="status-pill" class="pill">Connecting…</span>
      <a class="pill link" href="__SVG_URL__" target="_blank">SVG</a>
      <a class="pill link" href="__FRAME_URL__" target="_blank">Frame JPEG</a>
      <a class="pill link" href="__STATE_URL__" target="_blank">State JSON</a>
      __STUDIO_LINK__
    </div>
  </header>
  <main class="stage">
    <div id="stage-box">
      <canvas id="cam"></canvas>
      <svg id="overlay" viewBox="-40 -40 80 80" preserveAspectRatio="xMidYMid meet"></svg>
      <div class="banner">
        <div id="bed-chip" class="chip">Field 69 × 69 mm</div>
        <div id="align-chip" class="chip">Origin: Bed (0, 0)</div>
      </div>
    </div>
  </main>
  <aside class="side">
    <div id="refusal-box" class="refusal" style="display:none"></div>
    <div class="card">
      <h3>Next Pedal Summary</h3>
      <div class="kv">
        <span class="k">Document</span><span id="v-doc" class="v">—</span>
        <span class="k">Phase</span><span id="v-phase" class="v">—</span>
        <span class="k">Strokes</span><span id="v-strokes" class="v">0</span>
        <span class="k">Polylines</span><span id="v-polys" class="v">0</span>
        <span class="k">Est. Time</span><span id="v-time" class="v">0.0 s</span>
        <span class="k">Thermal</span><span id="v-risk" class="v">Low</span>
      </div>
    </div>
    <div class="card">
      <h3>Compiled Passes</h3>
      <div id="pass-list" style="font-size:12px;color:var(--muted)">Waiting for staged artwork…</div>
    </div>
    <div class="card">
      <h3>Alignment &amp; Camera</h3>
      <div class="kv">
        <span class="k">Source</span><span id="v-asrc" class="v">Bed</span>
        <span class="k">Offset</span><span id="v-aoff" class="v">0.00, 0.00 mm</span>
        <span class="k">Rotation</span><span id="v-arot" class="v">0.0°</span>
        <span class="k">Camera</span><span id="v-cam" class="v">—</span>
        <span class="k">Tags</span><span id="v-tags" class="v">0</span>
      </div>
    </div>
    <div class="card">
      <h3>Overlay Options</h3>
      <div class="controls">
        <label><input id="opt-cam" type="checkbox" checked/> Camera</label>
        <label><input id="opt-grid" type="checkbox" checked/> 10mm Grid</label>
        <label><input id="opt-jumps" type="checkbox"/> Rapid Jumps</label>
        <label><input id="opt-align" type="checkbox" checked/> Axes</label>
      </div>
    </div>
  </aside>
</div>
<script>
(() => {
  const STATE_URL = "__STATE_URL__";
  const FRAME_URL = "__FRAME_URL__";
  const FIELD_VIEW_MM = 80.0;
  const PASS_COLORS = ["#ffb547", "#ffd68a", "#9be564", "#e8962e"];

  const canvas = document.getElementById("cam");
  const svg = document.getElementById("overlay");
  const optCam = document.getElementById("opt-cam");
  const optGrid = document.getElementById("opt-grid");
  const optJumps = document.getElementById("opt-jumps");
  const optAlign = document.getElementById("opt-align");

  let latestState = null;
  let camImg = new Image();
  let camReady = false;
  let glState = null;

  function initWebGL() {
    const gl = canvas.getContext("webgl", { alpha: false, antialias: false });
    if (!gl) return null;
    const vsSrc = `
      attribute vec2 a_pos;
      varying vec2 v_uv;
      void main() { v_uv = a_pos * 0.5 + 0.5; gl_Position = vec4(a_pos, 0.0, 1.0); }
    `;
    const fsSrc = `
      precision highp float;
      varying vec2 v_uv;
      uniform sampler2D u_tex;
      uniform vec2 u_pic;
      uniform vec4 u_b2g;
      uniform vec4 u_h0;
      uniform vec4 u_h1;
      uniform float u_k;
      uniform float u_has_tex;
      uniform float u_dimmer;
      void main() {
        float bed_x = (v_uv.x - 0.5) * 80.0;
        float bed_y = (0.5 - v_uv.y) * 80.0;
        float gx = (u_b2g.x * bed_x + u_b2g.y * bed_y) / 50.0;
        float gy = (u_b2g.z * bed_x + u_b2g.w * bed_y) / 50.0;
        float z = 1.0 + u_h1.z * gx + u_h1.w * gy;
        if (abs(z) < 1e-5 || u_has_tex < 0.5) {
          gl_FragColor = vec4(0.055, 0.045, 0.038, 1.0);
          return;
        }
        float u = (u_h0.x * gx + u_h0.y * gy + u_h0.z) / z;
        float v = (u_h0.w * gx + u_h1.x * gy + u_h1.y) / z;
        float r2 = u * u + v * v;
        float s = 500.0 * (1.0 + u_k * r2);
        vec2 tex_uv = vec2((1014.0 + s * u) / u_pic.x, (760.0 + s * v) / u_pic.y);
        if (tex_uv.x < 0.0 || tex_uv.x > 1.0 || tex_uv.y < 0.0 || tex_uv.y > 1.0) {
          gl_FragColor = vec4(0.055, 0.045, 0.038, 1.0);
          return;
        }
        vec3 rgb = texture2D(u_tex, tex_uv).rgb * u_dimmer;
        if (abs(bed_x) > 34.5 || abs(bed_y) > 34.5) rgb *= 0.62;
        gl_FragColor = vec4(rgb, 1.0);
      }
    `;
    const compile = (type, src) => {
      const sh = gl.createShader(type);
      gl.shaderSource(sh, src);
      gl.compileShader(sh);
      return gl.getShaderParameter(sh, gl.COMPILE_STATUS) ? sh : null;
    };
    const vs = compile(gl.VERTEX_SHADER, vsSrc);
    const fs = compile(gl.FRAGMENT_SHADER, fsSrc);
    if (!vs || !fs) return null;
    const prog = gl.createProgram();
    gl.attachShader(prog, vs);
    gl.attachShader(prog, fs);
    gl.linkProgram(prog);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) return null;
    gl.useProgram(prog);
    const buf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buf);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
    const loc = gl.getAttribLocation(prog, "a_pos");
    gl.enableVertexAttribArray(loc);
    gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
    const tex = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, tex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    return {
      gl, tex,
      u_pic: gl.getUniformLocation(prog, "u_pic"),
      u_b2g: gl.getUniformLocation(prog, "u_b2g"),
      u_h0: gl.getUniformLocation(prog, "u_h0"),
      u_h1: gl.getUniformLocation(prog, "u_h1"),
      u_k: gl.getUniformLocation(prog, "u_k"),
      u_has_tex: gl.getUniformLocation(prog, "u_has_tex"),
      u_dimmer: gl.getUniformLocation(prog, "u_dimmer"),
    };
  }

  function bedToGalvo(orient, bx, by) {
    const ux = orient && orient.flip_x ? -bx : bx;
    const uy = orient && orient.flip_y ? -by : by;
    const q = ((orient && orient.rot_quarters) || 0) & 3;
    let rx = ux, ry = uy;
    if (q === 1) { rx = uy; ry = -ux; }
    else if (q === 2) { rx = -ux; ry = -uy; }
    else if (q === 3) { rx = -uy; ry = ux; }
    return [-ry, -rx];
  }

  function drawCamera() {
    const rect = canvas.getBoundingClientRect();
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = Math.max(1, Math.round(rect.width * dpr));
    const h = Math.max(1, Math.round(rect.height * dpr));
    if (canvas.width !== w || canvas.height !== h) {
      canvas.width = w;
      canvas.height = h;
    }
    if (!glState) glState = initWebGL();
    if (!glState) return;
    const { gl } = glState;
    gl.viewport(0, 0, w, h);
    const showCam = optCam.checked && camReady && latestState && latestState.frame && latestState.frame.available;
    if (showCam) {
      gl.bindTexture(gl.TEXTURE_2D, glState.tex);
      try {
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, camImg);
      } catch (_) {}
    }
    const cmap = (latestState && latestState.camera_map) || { h: [1,0,0,0,1,0,0,0], k: 0 };
    const orient = (latestState && latestState.bed_orientation) || { rot_quarters: 0, flip_x: false, flip_y: false };
    const e0 = bedToGalvo(orient, 1, 0);
    const e1 = bedToGalvo(orient, 0, 1);
    const picW = (latestState && latestState.frame && latestState.frame.width) || 2028;
    const picH = (latestState && latestState.frame && latestState.frame.height) || 1520;
    gl.uniform2f(glState.u_pic, picW, picH);
    gl.uniform4f(glState.u_b2g, e0[0], e1[0], e0[1], e1[1]);
    gl.uniform4f(glState.u_h0, cmap.h[0], cmap.h[1], cmap.h[2], cmap.h[3]);
    gl.uniform4f(glState.u_h1, cmap.h[4], cmap.h[5], cmap.h[6], cmap.h[7]);
    gl.uniform1f(glState.u_k, cmap.k || 0);
    gl.uniform1f(glState.u_has_tex, showCam ? 1.0 : 0.0);
    gl.uniform1f(glState.u_dimmer, 0.72);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  }

  function passColor(idx, badge) {
    const b = (badge || "").toLowerCase();
    if (b.includes("cut")) return "#ff5340";
    if (b.includes("contour") || b.includes("score")) return "#9be564";
    return PASS_COLORS[idx % PASS_COLORS.length];
  }

  function applyAffine(m, x, y) {
    return [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]];
  }

  function renderOverlay(ctx) {
    const half = ctx.field_half_mm || 34.5;
    const np = ctx.next_pedal;
    const borderCol = np.will_fire_on_pedal ? "#9be564" : (np.refusal ? "#ff5340" : "#ffb547");
    let parts = [];

    if (optGrid.checked) {
      let g = '<g stroke="rgba(255,181,71,0.18)" stroke-width="0.16">';
      for (const t of [-30, -20, -10, 0, 10, 20, 30]) {
        g += `<line x1="${t}" y1="${-half}" x2="${t}" y2="${half}"/>`;
        g += `<line x1="${-half}" y1="${t}" x2="${half}" y2="${t}"/>`;
      }
      g += '</g>';
      parts.push(g);
    }

    // Bed origin crosshair + field outline
    parts.push(`<g stroke="rgba(246,239,230,0.45)" stroke-width="0.2"><line x1="-2" y1="0" x2="2" y2="0"/><line x1="0" y1="-2" x2="0" y2="2"/></g>`);
    parts.push(`<rect x="${-half}" y="${-half}" width="${half*2}" height="${half*2}" fill="none" stroke="${borderCol}" stroke-width="0.34" stroke-dasharray="1.4 0.9"/>`);

    // Alignment axes
    if (optAlign.checked && ctx.alignment && ctx.alignment.workpiece_to_bed) {
      const m = ctx.alignment.workpiece_to_bed;
      const o = applyAffine(m, 0, 0);
      const ax = applyAffine(m, 9, 0);
      const ay = applyAffine(m, 0, 9);
      parts.push(
        `<g stroke-linecap="round">` +
        `<line x1="${o[0].toFixed(2)}" y1="${o[1].toFixed(2)}" x2="${ax[0].toFixed(2)}" y2="${ax[1].toFixed(2)}" stroke="#ff5340" stroke-width="0.38"/>` +
        `<line x1="${o[0].toFixed(2)}" y1="${o[1].toFixed(2)}" x2="${ay[0].toFixed(2)}" y2="${ay[1].toFixed(2)}" stroke="#9be564" stroke-width="0.38"/>` +
        `<circle cx="${o[0].toFixed(2)}" cy="${o[1].toFixed(2)}" r="0.65" fill="#ffb547"/>` +
        `</g>`
      );
    }

    const preview = ctx.preview;
    if (preview) {
      if (optJumps.checked && preview.jumps && preview.jumps.length) {
        let d = "";
        for (let i = 0; i < Math.min(preview.jumps.length, 600); i++) {
          const [a, b] = preview.jumps[i];
          d += `M${a.x.toFixed(2)} ${a.y.toFixed(2)}L${b.x.toFixed(2)} ${b.y.toFixed(2)}`;
        }
        parts.push(`<path d="${d}" fill="none" stroke="rgba(232,150,46,0.45)" stroke-width="0.16" stroke-dasharray="0.6 0.6"/>`);
      }
      const stride = Math.max(1, Math.floor((preview.total_strokes || 1) / 22000));
      (preview.passes || []).forEach((pass, idx) => {
        const col = passColor(idx, pass.op_badge);
        if (pass.strokes && pass.strokes.length) {
          let d = "";
          for (let i = 0; i < pass.strokes.length; i += stride) {
            const s = pass.strokes[i];
            d += `M${s.from.x.toFixed(2)} ${s.from.y.toFixed(2)}L${s.to.x.toFixed(2)} ${s.to.y.toFixed(2)}`;
          }
          parts.push(`<path d="${d}" fill="none" stroke="${col}" stroke-width="0.24" stroke-linecap="round"/>`);
        }
        if (pass.polylines && pass.polylines.length) {
          let d = "";
          for (const pl of pass.polylines) {
            if (!pl.points || !pl.points.length) continue;
            d += `M${pl.points[0].x.toFixed(2)} ${pl.points[0].y.toFixed(2)}`;
            for (let i = 1; i < pl.points.length; i++) {
              d += `L${pl.points[i].x.toFixed(2)} ${pl.points[i].y.toFixed(2)}`;
            }
            if (pl.closed) d += "Z";
          }
          parts.push(`<path d="${d}" fill="none" stroke="${col}" stroke-width="0.32" stroke-linecap="round" stroke-linejoin="round"/>`);
        }
      });
    }
    svg.innerHTML = parts.join("");
  }

  function updateHud(ctx) {
    const np = ctx.next_pedal;
    const dot = document.getElementById("status-dot");
    const pill = document.getElementById("status-pill");
    dot.className = "dot" + (np.will_fire_on_pedal ? " ready" : (np.refusal ? " danger" : ""));
    if (np.will_fire_on_pedal) {
      pill.className = "pill status-armed";
      pill.textContent = "ARMED · NEXT PEDAL PUSH WILL MARK";
    } else if (np.armed) {
      pill.className = "pill status-ready";
      pill.textContent = "ARMED · SETTLING";
    } else if (np.ready_to_arm) {
      pill.className = "pill status-ready";
      pill.textContent = "STAGED · READY TO ARM";
    } else {
      pill.className = "pill status-danger";
      pill.textContent = "NOT READY";
    }

    const rbox = document.getElementById("refusal-box");
    if (np.refusal) {
      rbox.style.display = "block";
      rbox.textContent = np.refusal;
    } else {
      rbox.style.display = "none";
    }

    document.getElementById("v-doc").textContent = `${np.doc_name} (v${np.doc_version})`;
    const phaseLabel = (ctx.phase && ctx.phase.step)
      ? String(ctx.phase.step).replace(/_/g, " ")
      : (typeof ctx.phase === "string" ? ctx.phase : "—");
    document.getElementById("v-phase").textContent = phaseLabel;
    document.getElementById("v-strokes").textContent = String(np.strokes);
    document.getElementById("v-polys").textContent = String(np.polylines);
    document.getElementById("v-time").textContent = `${(np.total_seconds || 0).toFixed(1)} s`;
    document.getElementById("v-risk").textContent = String(np.thermal_risk || "Low");
    document.getElementById("bed-chip").textContent = `Field ${ctx.field_mm.toFixed(0)} × ${ctx.field_mm.toFixed(0)} mm · ${np.strokes} strokes`;

    const plist = document.getElementById("pass-list");
    plist.textContent = "";
    if (np.pass_summary && np.pass_summary.length) {
      np.pass_summary.forEach((p, i) => {
        const row = document.createElement("div");
        row.className = "pass-row";
        const left = document.createElement("span");
        const sw = document.createElement("span");
        sw.className = "swatch";
        sw.style.background = passColor(i, p.op_badge);
        left.appendChild(sw);
        left.appendChild(document.createTextNode(p.label));
        const right = document.createElement("span");
        right.textContent = `${p.op_badge} · ${p.seconds.toFixed(1)}s`;
        row.appendChild(left);
        row.appendChild(right);
        plist.appendChild(row);
      });
    } else {
      plist.textContent = "No compiled strokes staged.";
    }

    if (ctx.alignment && ctx.alignment.workpiece_to_bed) {
      const m = ctx.alignment.workpiece_to_bed;
      const rotDeg = Math.atan2(m[1], m[0]) * 180 / Math.PI;
      const lbl = ctx.alignment.label ? `${ctx.alignment.source} (${ctx.alignment.label})` : ctx.alignment.source;
      document.getElementById("v-asrc").textContent = lbl;
      document.getElementById("v-aoff").textContent = `${m[4].toFixed(2)}, ${m[5].toFixed(2)} mm`;
      document.getElementById("v-arot").textContent = `${rotDeg.toFixed(1)}°`;
      document.getElementById("align-chip").textContent = `Align: ${lbl} (${m[4].toFixed(1)}, ${m[5].toFixed(1)} mm)`;
    } else {
      document.getElementById("v-asrc").textContent = "Bed origin";
      document.getElementById("v-aoff").textContent = "0.00, 0.00 mm";
      document.getElementById("v-arot").textContent = "0.0°";
      document.getElementById("align-chip").textContent = "Origin: Bed (0, 0 mm)";
    }
    document.getElementById("v-cam").textContent = ctx.frame.available
      ? `${ctx.frame.width}×${ctx.frame.height}${ctx.calibrated ? " (cal)" : " (uncal)"}`
      : "No frame";
    document.getElementById("v-tags").textContent = String((ctx.tags || []).length);
  }

  async function pollState() {
    try {
      const res = await fetch(STATE_URL, { cache: "no-store" });
      if (!res.ok) return;
      latestState = await res.json();
      updateHud(latestState);
      renderOverlay(latestState);
      drawCamera();
    } catch (_) {}
  }

  let frameInFlight = false;
  function pollFrame() {
    if (frameInFlight || !optCam.checked) return;
    frameInFlight = true;
    const next = new Image();
    next.onload = () => {
      camImg = next;
      camReady = true;
      frameInFlight = false;
      drawCamera();
    };
    next.onerror = () => { frameInFlight = false; };
    next.src = `${FRAME_URL}?t=${Date.now()}`;
  }

  [optCam, optGrid, optJumps, optAlign].forEach(el => {
    el.addEventListener("change", () => {
      if (latestState) renderOverlay(latestState);
      drawCamera();
    });
  });
  window.addEventListener("resize", drawCamera);

  pollState();
  pollFrame();
  setInterval(pollState, 400);
  setInterval(pollFrame, 250);
})();
</script>
</body>
</html>
"##;

    template
        .replace("__STATE_URL__", state_url)
        .replace("__FRAME_URL__", frame_url)
        .replace("__SVG_URL__", svg_url)
        .replace("__PORT_BADGE__", &port_badge)
        .replace("__STUDIO_LINK__", studio_link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_encodes_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn resolve_op_matches_builtin_presets_case_insensitively() {
        assert!(resolve_op(Some("CF-WHITE"), None).unwrap().is_some());
        assert!(resolve_op(Some("al-score"), None).unwrap().is_some());
        assert!(resolve_op(Some("does-not-exist"), None).is_err());
    }
}
