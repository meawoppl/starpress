//! Interactive single-user Figma canvas overlaid live on the calibrated camera feed.

use crate::editor::{
    object_laser_status, on_act, AlignKind, EditorAction, EditorState, HoverTarget,
    ObjectLaserStatus, Tool,
};
use crate::link::State;
use crate::viewport::{snap_value, Viewport};
use crate::webgl_video::WebGlVideo;
use gloo_events::{EventListener, EventListenerOptions};
use gloo_timers::callback::Interval;
use shared::{
    BedOrientation, Bounds, ClientMsg, Document, LaserOp, ObjId, ObjectKind, OpBinding, OpKind,
    PathCmd, Phase, Point, PrimitiveShape, Rgba, SceneObject, ToolpathPreview, Transform2D,
    VectorPath, FIELD_HALF_MM, STUDIO_ASSETS_PATH, VIDEO_PATH,
};
use std::fmt::Write as _;
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlElement, KeyboardEvent};
use yew::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavInputMode {
    /// Auto-detect: discrete mouse wheel zooms; 2-finger trackpad scroll pans; pinch/Ctrl+scroll zooms.
    Auto,
    /// Trackpad-first: 2-finger scroll always pans; pinch or Ctrl/Cmd+scroll zooms.
    Trackpad,
    /// Mouse-first: scroll wheel always zooms; Shift+scroll, middle-drag, or Space+drag pans.
    Mouse,
}

impl NavInputMode {
    fn next(self) -> Self {
        match self {
            Self::Auto => Self::Trackpad,
            Self::Trackpad => Self::Mouse,
            Self::Mouse => Self::Auto,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Auto => "Nav: Auto",
            Self::Trackpad => "Nav: Pad",
            Self::Mouse => "Nav: Mouse",
        }
    }

    fn tooltip(self) -> &'static str {
        match self {
            Self::Auto => {
                "Auto navigation: mouse wheel zooms, trackpad 2-finger scroll pans, pinch / Ctrl+scroll zooms (click to switch)"
            }
            Self::Trackpad => {
                "Trackpad mode: 2-finger scroll always pans, pinch or Ctrl/Cmd+scroll zooms (click to switch)"
            }
            Self::Mouse => {
                "Mouse mode: scroll wheel zooms, Shift+scroll / middle-drag / Space+drag pans (click to switch)"
            }
        }
    }
}

#[derive(Properties, PartialEq)]
pub struct Props {
    pub state: UseReducerHandle<State>,
    pub editor: UseReducerHandle<EditorState>,
    pub send: Callback<ClientMsg>,
    pub hovered: Option<HoverTarget>,
    pub on_import_svg: Callback<web_sys::File>,
    pub on_import_image: Callback<web_sys::File>,
}

#[derive(Clone, Copy, PartialEq)]
enum ResizeHandle {
    Nw,
    N,
    Ne,
    E,
    Se,
    S,
    Sw,
    W,
}

#[derive(Clone)]
enum DragOp {
    Pan {
        last_screen: Point,
    },
    Move {
        start_bed: Point,
        before_doc: Document,
        orig_bounds: Bounds,
        items: Vec<(ObjId, Transform2D)>,
    },
    Resize {
        handle: ResizeHandle,
        before_doc: Document,
        orig_bounds: Bounds,
        items: Vec<(ObjId, Transform2D)>,
    },
    Rotate {
        before_doc: Document,
        pivot: Point,
        start_angle: f64,
        items: Vec<(ObjId, Transform2D)>,
    },
    Marquee {
        start_bed: Point,
        cur_bed: Point,
    },
    Create {
        tool: Tool,
        start_bed: Point,
        cur_bed: Point,
    },
}

fn hold_pointer(e: &PointerEvent) {
    if let Some(target) = e.target().and_then(|t| t.dyn_into::<Element>().ok()) {
        let _ = target.set_pointer_capture(e.pointer_id());
    }
}

fn pointer_local(e: &PointerEvent, el_ref: &NodeRef) -> Option<(Point, f64, f64)> {
    let rect = el_ref.cast::<Element>()?.get_bounding_client_rect();
    let w = rect.width().max(1.0);
    let h = rect.height().max(1.0);
    Some((
        Point::new(
            f64::from(e.client_x()) - rect.left(),
            f64::from(e.client_y()) - rect.top(),
        ),
        w,
        h,
    ))
}

fn op_stroke_color(op: Option<LaserOp>) -> &'static str {
    match op {
        Some(op) if !op.enabled => "#8a7e71",
        Some(op) => match op.kind {
            OpKind::Fill(_) => "#f6efe6",
            OpKind::Contour(_) => "#9be564",
            OpKind::Cut(_) => "#ff5340",
            OpKind::Raster(_) => "#ffb547",
            OpKind::Reference => "#b7a998",
        },
        None => "#f6efe6",
    }
}

fn polygon_points_str(sides: u32, radius: f64) -> String {
    let n = sides.max(3);
    let mut s = String::new();
    for i in 0..n {
        let a = std::f64::consts::TAU * (i as f64) / (n as f64) - std::f64::consts::FRAC_PI_2;
        let x = radius + radius * a.cos();
        let y = radius + radius * a.sin();
        let _ = write!(s, "{x:.3},{y:.3} ");
    }
    s
}

#[derive(Debug, PartialEq, Eq)]
struct CompoundSvgPath {
    d: String,
    closed: bool,
    even_odd: bool,
}

/// Group closed vector subpaths by winding rule into compound SVG `<path d="...">`
/// strings so inner counters/holes (e.g. `O`, `B`, `P`) punch out under SVG `fill-rule`
/// instead of being painted solid on top of their outer contour. Open subpaths remain
/// un-filled (`closed: false`).
fn compound_vector_svg_paths(paths: &[VectorPath]) -> Vec<CompoundSvgPath> {
    let mut closed_nonzero = String::new();
    let mut closed_evenodd = String::new();
    let mut open = String::new();

    for vp in paths {
        let seg = vp.to_svg_d();
        if seg.is_empty() {
            continue;
        }
        let target = if !vp.closed {
            &mut open
        } else if vp.even_odd {
            &mut closed_evenodd
        } else {
            &mut closed_nonzero
        };
        if !target.is_empty() {
            target.push(' ');
        }
        target.push_str(&seg);
        if vp.closed && !matches!(vp.cmds.last(), Some(PathCmd::Close)) {
            target.push('Z');
        }
    }

    let mut out = Vec::new();
    if !closed_nonzero.is_empty() {
        out.push(CompoundSvgPath {
            d: closed_nonzero,
            closed: true,
            even_odd: false,
        });
    }
    if !closed_evenodd.is_empty() {
        out.push(CompoundSvgPath {
            d: closed_evenodd,
            closed: true,
            even_odd: true,
        });
    }
    if !open.is_empty() {
        out.push(CompoundSvgPath {
            d: open,
            closed: false,
            even_odd: false,
        });
    }
    out
}

fn render_object(
    doc: &Document,
    obj: &SceneObject,
    selected: bool,
    hovered: bool,
    status: &ObjectLaserStatus,
    inv_scale: f64,
    on_down: Callback<(ObjId, PointerEvent)>,
) -> Html {
    if matches!(obj.kind, ObjectKind::Group) || !doc.effective_visible(obj.id) {
        return Html::default();
    }
    let id = obj.id;
    let xf = doc.world_affine(id).svg_matrix();
    let resolved = doc.resolve_op(id).map(|(_, op)| op);
    let is_problem = status.is_problem();
    let is_not_marking = matches!(status, ObjectLaserStatus::NotMarking(_));
    let stroke = if hovered {
        "#ffd166"
    } else if is_problem {
        "#ff5340"
    } else if selected {
        "#ffb547"
    } else if is_not_marking {
        "#b7a998"
    } else {
        op_stroke_color(resolved)
    };
    let is_fill = resolved.is_some_and(|op| op.enabled && matches!(op.kind, OpKind::Fill(_)));
    let sw = (if hovered {
        2.3
    } else if selected || is_problem {
        1.8
    } else {
        1.1
    }) * inv_scale;
    let dash = if is_problem {
        format!("{:.2} {:.2}", 5.0 * inv_scale, 3.0 * inv_scale)
    } else if is_not_marking {
        format!("{:.2} {:.2}", 3.5 * inv_scale, 3.0 * inv_scale)
    } else {
        String::new()
    };
    let fill_attr = if is_problem {
        "url(#oob-hatch)"
    } else if is_not_marking {
        "url(#nonmark-hatch)"
    } else if is_fill {
        "rgba(246, 239, 230, 0.22)"
    } else {
        "none"
    };

    let pd = Callback::from(move |e: PointerEvent| {
        on_down.emit((id, e));
    });

    let body = match &obj.kind {
        ObjectKind::Vector { paths, .. } => {
            let compound = compound_vector_svg_paths(paths);
            html! {
                <>
                    { for compound.into_iter().map(|cp| {
                        let rule = if cp.even_odd { "evenodd" } else { "nonzero" };
                        let fill = if cp.closed && (is_fill || is_problem || is_not_marking) {
                            fill_attr
                        } else {
                            "none"
                        };
                        html! {
                            <path
                                d={cp.d}
                                fill={fill}
                                fill-rule={rule}
                                stroke={stroke}
                                stroke-width={sw.to_string()}
                                stroke-dasharray={dash.clone()}
                                vector-effect="non-scaling-stroke"
                            />
                        }
                    }) }
                </>
            }
        }
        ObjectKind::Primitive(prim) => match prim {
            PrimitiveShape::Rect {
                width,
                height,
                corner_radius,
            } => html! {
                <rect
                    x="0" y="0"
                    width={width.to_string()}
                    height={height.to_string()}
                    rx={corner_radius.to_string()}
                    fill={fill_attr}
                    stroke={stroke}
                    stroke-width={sw.to_string()}
                    stroke-dasharray={dash}
                    vector-effect="non-scaling-stroke"
                />
            },
            PrimitiveShape::Ellipse { width, height } => html! {
                <ellipse
                    cx={(width * 0.5).to_string()}
                    cy={(height * 0.5).to_string()}
                    rx={(width * 0.5).to_string()}
                    ry={(height * 0.5).to_string()}
                    fill={fill_attr}
                    stroke={stroke}
                    stroke-width={sw.to_string()}
                    stroke-dasharray={dash}
                    vector-effect="non-scaling-stroke"
                />
            },
            PrimitiveShape::Line { x2, y2 } => html! {
                <>
                    <line x1="0" y1="0" x2={x2.to_string()} y2={y2.to_string()}
                        stroke="transparent" stroke-width={(10.0 * inv_scale).to_string()} />
                    <line x1="0" y1="0" x2={x2.to_string()} y2={y2.to_string()}
                        stroke={stroke} stroke-width={sw.to_string()} stroke-dasharray={dash}
                        vector-effect="non-scaling-stroke" />
                </>
            },
            PrimitiveShape::Polygon { sides, radius } => html! {
                <polygon
                    points={polygon_points_str(*sides, *radius)}
                    fill={fill_attr}
                    stroke={stroke}
                    stroke-width={sw.to_string()}
                    stroke-dasharray={dash}
                    vector-effect="non-scaling-stroke"
                />
            },
            PrimitiveShape::Text {
                text, font_size_mm, ..
            } => {
                let line_h = font_size_mm * 1.25;
                let lines: Vec<&str> = text.split('\n').collect();
                html! {
                    <text
                        x="0"
                        y={format!("{:.3}", font_size_mm * 0.80)}
                        font-size={format!("{font_size_mm:.3}")}
                        fill={stroke}
                        font-family="monospace"
                        font-weight="600"
                    >
                        { for lines.iter().enumerate().map(|(li, line)| html! {
                            <tspan
                                x="0"
                                dy={if li == 0 { "0".to_string() } else { format!("{line_h:.3}") }}
                            >{ *line }</tspan>
                        }) }
                    </text>
                }
            }
            PrimitiveShape::QrCode { size_mm, .. } => {
                let s = *size_mm;
                let f = s * 0.24;
                let qr_fill = if is_problem || is_not_marking {
                    fill_attr
                } else {
                    "rgba(246, 239, 230, 0.14)"
                };
                html! {
                    <>
                        <rect x="0" y="0" width={s.to_string()} height={s.to_string()}
                            fill={qr_fill} stroke={stroke} stroke-dasharray={dash.clone()}
                            stroke-width={sw.to_string()} vector-effect="non-scaling-stroke" />
                        <rect x={(s*0.06).to_string()} y={(s*0.06).to_string()} width={f.to_string()} height={f.to_string()}
                            fill="none" stroke={stroke} stroke-width={sw.to_string()} vector-effect="non-scaling-stroke" />
                        <rect x={(s*0.70).to_string()} y={(s*0.06).to_string()} width={f.to_string()} height={f.to_string()}
                            fill="none" stroke={stroke} stroke-width={sw.to_string()} vector-effect="non-scaling-stroke" />
                        <rect x={(s*0.06).to_string()} y={(s*0.70).to_string()} width={f.to_string()} height={f.to_string()}
                            fill="none" stroke={stroke} stroke-width={sw.to_string()} vector-effect="non-scaling-stroke" />
                        <text x={(s*0.5).to_string()} y={(s*0.56).to_string()} font-size={(s*0.2).to_string()}
                            fill={stroke} text-anchor="middle" font-weight="700">{ "QR" }</text>
                    </>
                }
            }
        },
        ObjectKind::Raster {
            asset_id,
            width_mm,
            height_mm,
            ..
        } => {
            let href = format!("{STUDIO_ASSETS_PATH}/{asset_id}");
            let img_opacity = if is_problem {
                "0.48"
            } else if is_not_marking {
                "0.42"
            } else {
                "0.88"
            };
            let rect_fill = if is_problem || is_not_marking {
                fill_attr
            } else {
                "none"
            };
            html! {
                <>
                    <image
                        href={href}
                        x="0" y="0"
                        width={width_mm.to_string()}
                        height={height_mm.to_string()}
                        preserveAspectRatio="none"
                        opacity={img_opacity}
                    />
                    <rect
                        x="0" y="0"
                        width={width_mm.to_string()}
                        height={height_mm.to_string()}
                        fill={rect_fill}
                        stroke={stroke}
                        stroke-width={sw.to_string()}
                        stroke-dasharray={dash}
                        vector-effect="non-scaling-stroke"
                    />
                </>
            }
        }
        ObjectKind::Group => Html::default(),
    };

    let group_opacity = if is_not_marking { "0.65" } else { "1" };

    html! {
        <g
            key={id}
            class={classes!(
                "studio-obj",
                selected.then_some("sel"),
                hovered.then_some("hovered"),
                obj.locked.then_some("locked"),
                is_problem.then_some("obj-problem"),
                is_not_marking.then_some("obj-nomark")
            )}
            opacity={group_opacity}
            transform={xf}
            onpointerdown={pd}
        >
            if let Some(tip) = status.tooltip() {
                <title>{ tip }</title>
            }
            { body }
        </g>
    }
}

/// Renders world-space, always-upright warning frames and callout pills in the FOV
/// for objects that are out-of-bounds, invalid, or non-marking (will not be lasered).
fn render_status_overlays(
    doc: &Document,
    selected: &[ObjId],
    preview: Option<&ToolpathPreview>,
    inv_scale: f64,
) -> Html {
    let mut items = Vec::new();
    for obj in &doc.objects {
        if matches!(obj.kind, ObjectKind::Group) || !doc.effective_visible(obj.id) {
            continue;
        }
        let status = object_laser_status(doc, obj.id, preview);
        if status == ObjectLaserStatus::Ready {
            continue;
        }
        let Some(b) = doc.world_bounds(obj.id) else {
            continue;
        };
        let is_sel = selected.contains(&obj.id);
        let w = (b.max.x - b.min.x).max(0.2);
        let h = (b.max.y - b.min.y).max(0.2);
        let w_px = w / inv_scale;
        let h_px = h / inv_scale;
        let pad = 1.6 * inv_scale;
        let rx = b.min.x - pad;
        let ry = b.min.y - pad;
        let rw = w + pad * 2.0;
        let rh = h + pad * 2.0;

        let (is_problem, label) = match &status {
            ObjectLaserStatus::OutOfBounds => (true, "✕ OUT OF FIELD · NO LASER"),
            ObjectLaserStatus::Invalid(_) => (true, "⚠ NOT READY · NO LASER"),
            ObjectLaserStatus::NotMarking(_) => {
                let tag = match doc.resolve_op(obj.id).map(|(_, op)| op) {
                    Some(op) if !op.enabled => "NO LASER · OFF",
                    Some(op) if matches!(op.kind, OpKind::Reference) => "NO LASER · REF",
                    _ => "NO LASER",
                };
                (false, tag)
            }
            ObjectLaserStatus::Ready => continue,
        };

        let show_pill = if is_problem {
            is_sel || w_px >= 22.0 || h_px >= 22.0
        } else {
            is_sel || w_px >= 36.0
        };

        let frame_cls = if is_problem {
            "fov-status-frame danger"
        } else {
            "fov-status-frame nomark"
        };
        let needs_box_hatch = is_problem
            && matches!(
                obj.kind,
                ObjectKind::Primitive(PrimitiveShape::Text { .. } | PrimitiveShape::Line { .. })
            );

        let pill_h = 15.0 * inv_scale;
        let font_sz = 9.5 * inv_scale;
        let pill_w = (label.chars().count() as f64 * 5.7 + 10.0) * inv_scale;
        let pill_x = rx;
        let pill_y = ry - pill_h - 2.0 * inv_scale;

        items.push(html! {
            <g key={obj.id} class="fov-status-item">
                <rect
                    class={frame_cls}
                    x={rx.to_string()}
                    y={ry.to_string()}
                    width={rw.to_string()}
                    height={rh.to_string()}
                    rx={(2.5 * inv_scale).to_string()}
                    fill={if needs_box_hatch { "url(#oob-hatch)" } else { "none" }}
                    stroke-width={(1.4 * inv_scale).to_string()}
                    stroke-dasharray={format!("{:.2} {:.2}", 4.5 * inv_scale, 3.0 * inv_scale)}
                />
                if show_pill {
                    <g class={classes!("fov-status-pill", is_problem.then_some("danger"))}>
                        <rect
                            x={pill_x.to_string()}
                            y={pill_y.to_string()}
                            width={pill_w.to_string()}
                            height={pill_h.to_string()}
                            rx={(3.0 * inv_scale).to_string()}
                            stroke-width={(1.0 * inv_scale).to_string()}
                        />
                        <text
                            x={(pill_x + 5.0 * inv_scale).to_string()}
                            y={(pill_y + pill_h * 0.72).to_string()}
                            font-size={font_sz.to_string()}
                        >{ label }</text>
                    </g>
                }
            </g>
        });
    }

    html! {
        <g class="fov-status-overlays" pointer-events="none">
            { for items }
        </g>
    }
}

fn is_object_hovered(doc: &Document, id: ObjId, hovered: Option<HoverTarget>) -> bool {
    match hovered {
        None => false,
        Some(HoverTarget::Object(hid)) => {
            if id == hid {
                return true;
            }
            let mut cur = doc.get(id).and_then(|o| o.parent);
            let mut depth = 0;
            while let Some(pid) = cur {
                if pid == hid {
                    return true;
                }
                depth += 1;
                if depth > 64 {
                    break;
                }
                cur = doc.get(pid).and_then(|o| o.parent);
            }
            false
        }
        Some(HoverTarget::ColorRule(rid)) => {
            let Some(rule) = doc.color_rules.iter().find(|r| r.id == rid) else {
                return false;
            };
            let Some(obj) = doc.get(id) else {
                return false;
            };
            !matches!(obj.kind, ObjectKind::Group)
                && obj
                    .swatch_color
                    .is_some_and(|c| c.rgb_dist_sq(rule.color) <= 48 * 48 * 3)
        }
    }
}

fn render_hover_box(b: Bounds, label: Option<&str>, hidden: bool, inv_scale: f64) -> Html {
    let w = (b.max.x - b.min.x).max(0.4);
    let h = (b.max.y - b.min.y).max(0.4);
    let pad = 3.0 * inv_scale;
    let rx = b.min.x - pad;
    let ry = b.min.y - pad;
    let rw = w + pad * 2.0;
    let rh = h + pad * 2.0;
    let arm = (8.0 * inv_scale).min(rw * 0.35).min(rh * 0.35);
    let corners = format!(
        "M{x0:.3} {y0a:.3}V{y0:.3}H{x0a:.3} \
         M{x1a:.3} {y0:.3}H{x1:.3}V{y0a:.3} \
         M{x0:.3} {y1a:.3}V{y1:.3}H{x0a:.3} \
         M{x1a:.3} {y1:.3}H{x1:.3}V{y1a:.3}",
        x0 = rx,
        y0 = ry,
        x1 = rx + rw,
        y1 = ry + rh,
        x0a = rx + arm,
        y0a = ry + arm,
        x1a = rx + rw - arm,
        y1a = ry + rh - arm,
    );
    let dash = if hidden {
        format!("{:.2} {:.2}", 4.5 * inv_scale, 3.0 * inv_scale)
    } else {
        String::new()
    };

    let pill_svg = label.map(|text| {
        let pill_h = 16.0 * inv_scale;
        let font_sz = 10.0 * inv_scale;
        let pill_w = (text.chars().count().min(36) as f64 * 6.0 + 12.0) * inv_scale;
        let pill_x = rx;
        let pill_y = ry - pill_h - 3.5 * inv_scale;
        html! {
            <g class="fov-hover-pill">
                <rect
                    x={pill_x.to_string()}
                    y={pill_y.to_string()}
                    width={pill_w.to_string()}
                    height={pill_h.to_string()}
                    rx={(3.5 * inv_scale).to_string()}
                    stroke-width={(1.1 * inv_scale).to_string()}
                />
                <text
                    x={(pill_x + 6.0 * inv_scale).to_string()}
                    y={(pill_y + pill_h * 0.72).to_string()}
                    font-size={font_sz.to_string()}
                >{ text }</text>
            </g>
        }
    });

    html! {
        <g>
            <rect
                class="fov-hover-halo"
                x={rx.to_string()}
                y={ry.to_string()}
                width={rw.to_string()}
                height={rh.to_string()}
                rx={(2.5 * inv_scale).to_string()}
                stroke-width={(5.0 * inv_scale).to_string()}
            />
            <rect
                class={classes!("fov-hover-frame", hidden.then_some("hidden-obj"))}
                x={rx.to_string()}
                y={ry.to_string()}
                width={rw.to_string()}
                height={rh.to_string()}
                rx={(2.5 * inv_scale).to_string()}
                stroke-width={(1.8 * inv_scale).to_string()}
                stroke-dasharray={dash}
            />
            <path
                class="fov-hover-corners"
                d={corners}
                stroke-width={(2.4 * inv_scale).to_string()}
            />
            { for pill_svg }
        </g>
    }
}

fn render_hover_highlight(doc: &Document, hovered: Option<HoverTarget>, inv_scale: f64) -> Html {
    match hovered {
        None => Html::default(),
        Some(HoverTarget::Object(id)) => {
            let Some(obj) = doc.get(id) else {
                return Html::default();
            };
            let Some(b) = doc.world_bounds(id) else {
                return Html::default();
            };
            let hidden = !doc.effective_visible(id);
            let label = if hidden {
                format!("{} (hidden)", obj.name)
            } else {
                obj.name.clone()
            };
            html! {
                <g class="fov-hover-overlay" pointer-events="none">
                    { render_hover_box(b, Some(&label), hidden, inv_scale) }
                </g>
            }
        }
        Some(HoverTarget::ColorRule(rid)) => {
            let Some(rule) = doc.color_rules.iter().find(|r| r.id == rid) else {
                return Html::default();
            };
            let mut boxes = Vec::new();
            for obj in &doc.objects {
                if matches!(obj.kind, ObjectKind::Group) {
                    continue;
                }
                if obj
                    .swatch_color
                    .is_some_and(|c| c.rgb_dist_sq(rule.color) <= 48 * 48 * 3)
                {
                    if let Some(b) = doc.world_bounds(obj.id) {
                        let hidden = !doc.effective_visible(obj.id);
                        boxes.push(render_hover_box(b, Some(&rule.badge), hidden, inv_scale));
                    }
                }
            }
            if boxes.is_empty() {
                return Html::default();
            }
            html! {
                <g class="fov-hover-overlay" pointer-events="none">
                    { for boxes }
                </g>
            }
        }
    }
}

fn format_sim_pass_badge(badge: &str, rep: usize, total_reps: usize) -> String {
    if total_reps > 1 {
        format!("{badge} ({rep}/{total_reps})")
    } else {
        badge.to_string()
    }
}

/// Renders an animated cut-order simulation overlay at progress `t` in `0.0..=1.0`.
/// Returns `(svg_overlay, active_pass_badge)`.
fn build_playback_overlay(pr: &ToolpathPreview, t: f64, inv_scale: f64) -> (Html, Option<String>) {
    struct PassGeom<'a> {
        badge: &'a str,
        reps: usize,
        segs: Vec<(Point, Point, f64)>,
        pass_len: f64,
    }

    let mut groups: Vec<PassGeom<'_>> = Vec::new();
    let mut total_len = 0.0_f64;
    for pass in &pr.passes {
        let mut segs = Vec::new();
        let mut pass_len = 0.0_f64;
        for s in &pass.strokes {
            let d = s.from.distance(s.to);
            if d > 1e-6 {
                pass_len += d;
                segs.push((s.from, s.to, d));
            }
        }
        for pl in &pass.polylines {
            for w in pl.points.windows(2) {
                let d = w[0].distance(w[1]);
                if d > 1e-6 {
                    pass_len += d;
                    segs.push((w[0], w[1], d));
                }
            }
            if pl.closed && pl.points.len() >= 2 {
                let a = *pl.points.last().unwrap();
                let b = pl.points[0];
                let d = a.distance(b);
                if d > 1e-6 {
                    pass_len += d;
                    segs.push((a, b, d));
                }
            }
        }
        if !segs.is_empty() && pass_len > 1e-6 {
            let reps = usize::from(pass.passes).max(1);
            total_len += pass_len * reps as f64;
            groups.push(PassGeom {
                badge: pass.op_badge.as_str(),
                reps,
                segs,
                pass_len,
            });
        }
    }
    if groups.is_empty() || total_len <= 1e-6 {
        return (Html::default(), None);
    }

    let target = t.clamp(0.0, 1.0) * total_len;
    let mut acc = 0.0_f64;
    let mut done_d = String::new();
    let mut todo_d = String::new();
    let mut head = groups[0].segs[0].0;
    let mut active_badge = format_sim_pass_badge(groups[0].badge, 1, groups[0].reps);
    let mut found_head = false;

    for g in &groups {
        let group_len = g.pass_len * g.reps as f64;
        if acc + group_len <= target {
            for &(a, b, _) in &g.segs {
                let _ = write!(done_d, "M{:.2} {:.2}L{:.2} {:.2}", a.x, a.y, b.x, b.y);
                head = b;
            }
            active_badge = format_sim_pass_badge(g.badge, g.reps, g.reps);
        } else if !found_head {
            let within_group = (target - acc).clamp(0.0, group_len);
            let rep_idx = ((within_group / g.pass_len).floor() as usize).min(g.reps - 1);
            let rep_target = (within_group - rep_idx as f64 * g.pass_len).clamp(0.0, g.pass_len);
            active_badge = format_sim_pass_badge(g.badge, rep_idx + 1, g.reps);
            let mut rep_acc = 0.0_f64;
            let mut split_done = false;
            for &(a, b, len) in &g.segs {
                if rep_acc + len <= rep_target {
                    let _ = write!(done_d, "M{:.2} {:.2}L{:.2} {:.2}", a.x, a.y, b.x, b.y);
                    head = b;
                } else if !split_done {
                    let frac = ((rep_target - rep_acc) / len).clamp(0.0, 1.0);
                    let mid = Point::new(a.x + (b.x - a.x) * frac, a.y + (b.y - a.y) * frac);
                    if frac > 1e-4 {
                        let _ = write!(done_d, "M{:.2} {:.2}L{:.2} {:.2}", a.x, a.y, mid.x, mid.y);
                    }
                    let _ = write!(todo_d, "M{:.2} {:.2}L{:.2} {:.2}", mid.x, mid.y, b.x, b.y);
                    head = mid;
                    split_done = true;
                } else {
                    let _ = write!(todo_d, "M{:.2} {:.2}L{:.2} {:.2}", a.x, a.y, b.x, b.y);
                }
                rep_acc += len;
            }
            found_head = true;
        } else {
            for &(a, b, _) in &g.segs {
                let _ = write!(todo_d, "M{:.2} {:.2}L{:.2} {:.2}", a.x, a.y, b.x, b.y);
            }
        }
        acc += group_len;
    }

    let r_outer = 11.0 * inv_scale;
    let r_inner = 3.5 * inv_scale;
    let cross = 16.0 * inv_scale;

    let overlay = html! {
        <g class="sim-overlay" pointer-events="none">
            if !todo_d.is_empty() {
                <path class="sim-todo" d={todo_d} stroke-width={(0.8 * inv_scale).to_string()} />
            }
            if !done_d.is_empty() {
                <path class="sim-done" d={done_d} stroke-width={(1.3 * inv_scale).to_string()} />
            }
            <g class="sim-beam">
                <circle cx={head.x.to_string()} cy={head.y.to_string()} r={r_outer.to_string()}
                    stroke-width={(1.4 * inv_scale).to_string()} class="sim-halo" />
                <line x1={(head.x - cross).to_string()} y1={head.y.to_string()}
                    x2={(head.x + cross).to_string()} y2={head.y.to_string()}
                    stroke-width={(1.0 * inv_scale).to_string()} />
                <line x1={head.x.to_string()} y1={(head.y - cross).to_string()}
                    x2={head.x.to_string()} y2={(head.y + cross).to_string()}
                    stroke-width={(1.0 * inv_scale).to_string()} />
                <circle cx={head.x.to_string()} cy={head.y.to_string()} r={r_inner.to_string()} class="sim-spot" />
            </g>
        </g>
    };
    (overlay, Some(active_badge))
}

#[function_component(StudioStage)]
pub fn studio_stage(p: &Props) -> Html {
    let wrap_ref = use_node_ref();
    let viewport = use_state(Viewport::default);
    let fitted_once = use_mut_ref(|| false);
    let drag = use_mut_ref(|| None::<DragOp>);
    let marquee_vis = use_state(|| None::<(Point, Point)>);
    let create_vis = use_state(|| None::<(Tool, Point, Point)>);
    let cursor_mm = use_state(|| Point::new(0.0, 0.0));
    let drop_active = use_state(|| false);
    let view_size = use_state(|| (900.0_f64, 640.0_f64));

    // Animated toolpath cut-order playback state
    let sim_open = use_state(|| false);
    let sim_playing = use_state(|| false);
    let sim_t = use_state(|| 0.0_f64);
    let sim_speed = use_state(|| 5.0_f64);

    // Right-click canvas context menu at (screen_x, screen_y) inside stage
    let ctx_menu = use_state(|| None::<(f64, f64)>);

    // Hold Spacebar from any tool to temporarily pan the viewport (Figma / LightBurn style)
    let space_pan = use_state(|| false);
    {
        let space_pan = space_pan.clone();
        use_effect_with((), move |_| {
            let is_input = |ke: &KeyboardEvent| {
                ke.target()
                    .and_then(|t| t.dyn_into::<Element>().ok())
                    .is_some_and(|el| {
                        let tag = el.tag_name();
                        tag == "INPUT"
                            || tag == "TEXTAREA"
                            || tag == "SELECT"
                            || el
                                .dyn_ref::<HtmlElement>()
                                .is_some_and(|h| h.is_content_editable())
                    })
            };
            let win = web_sys::window().expect("window");
            let down = {
                let space_pan = space_pan.clone();
                EventListener::new(&win, "keydown", move |e| {
                    if let Some(ke) = e.dyn_ref::<KeyboardEvent>() {
                        if ke.code() == "Space" && !is_input(ke) {
                            ke.prevent_default();
                            space_pan.set(true);
                        }
                    }
                })
            };
            let up = {
                let space_pan = space_pan.clone();
                EventListener::new(&win, "keyup", move |e| {
                    if let Some(ke) = e.dyn_ref::<KeyboardEvent>() {
                        if ke.code() == "Space" {
                            space_pan.set(false);
                        }
                    }
                })
            };
            let blur = EventListener::new(&win, "blur", move |_| {
                space_pan.set(false);
            });
            move || {
                drop(down);
                drop(up);
                drop(blur);
            }
        });
    }

    // Mouse / Trackpad navigation state + non-passive wheel & Safari macOS pinch-gesture listeners + touch pinch tracking.
    let nav_mode = use_state(|| NavInputMode::Auto);
    let nav_mode_ref = use_mut_ref(|| NavInputMode::Auto);
    *nav_mode_ref.borrow_mut() = *nav_mode;
    let last_trackpad_ms = use_mut_ref(|| 0.0_f64);
    let touches = use_mut_ref(Vec::<(i32, Point)>::new);
    let vp_ref = use_mut_ref(Viewport::default);
    *vp_ref.borrow_mut() = *viewport;

    {
        let wrap_ref = wrap_ref.clone();
        let viewport = viewport.clone();
        let vp_ref = vp_ref.clone();
        let nav_mode_ref = nav_mode_ref.clone();
        let last_trackpad_ms = last_trackpad_ms.clone();
        use_effect_with((), move |_| {
            let listeners = wrap_ref.cast::<Element>().map(|el| {
                let last_scale = std::rc::Rc::new(std::cell::Cell::new(1.0_f64));
                let opts = EventListenerOptions::enable_prevent_default();
                let on_wheel = {
                    let el_c = el.clone();
                    let viewport = viewport.clone();
                    let vp_ref = vp_ref.clone();
                    let nav_mode_ref = nav_mode_ref.clone();
                    let last_trackpad_ms = last_trackpad_ms.clone();
                    EventListener::new_with_options(&el, "wheel", opts, move |raw_e| {
                        let Ok(e) = raw_e.clone().dyn_into::<WheelEvent>() else {
                            return;
                        };
                        if e.target()
                            .and_then(|t| t.dyn_into::<Element>().ok())
                            .is_some_and(|t| {
                                t.closest(".canvas-hud-bar, .ctx-menu, .sim-bar")
                                    .ok()
                                    .flatten()
                                    .is_some()
                            })
                        {
                            return;
                        }
                        e.prevent_default();
                        let rect = el_c.get_bounding_client_rect();
                        let w = rect.width().max(1.0);
                        let h = rect.height().max(1.0);
                        let screen = Point::new(
                            f64::from(e.client_x()) - rect.left(),
                            f64::from(e.client_y()) - rect.top(),
                        );
                        let delta_mode = e.delta_mode();
                        let raw_dx = e.delta_x();
                        let raw_dy = e.delta_y();
                        let scale_px = match delta_mode {
                            1 => 24.0,
                            2 => h * 0.5,
                            _ => 1.0,
                        };
                        let dx = raw_dx * scale_px;
                        let dy = raw_dy * scale_px;

                        let mut next = *vp_ref.borrow();
                        let mode = *nav_mode_ref.borrow();
                        if e.ctrl_key() || e.meta_key() {
                            // Trackpad pinch-to-zoom (Chrome/Firefox/Edge/Safari) or Ctrl/Cmd + wheel zoom.
                            let factor = (-dy * 0.0085).exp().clamp(0.75, 1.33);
                            next.zoom_at(screen, factor, w, h);
                        } else if e.shift_key() {
                            // Shift + wheel always pans.
                            if raw_dx.abs() > 0.01 {
                                next.pan_by_screen(-dx, -dy);
                            } else {
                                next.pan_by_screen(-dy, 0.0);
                            }
                        } else {
                            let is_pan = match mode {
                                NavInputMode::Trackpad => true,
                                NavInputMode::Mouse => false,
                                NavInputMode::Auto => {
                                    let now = js_sys::Date::now();
                                    let looks_trackpad = delta_mode == 0
                                        && (raw_dx.abs() > 0.0
                                            || raw_dy.fract().abs() > 1e-4
                                            || (raw_dy.abs() > 0.0 && raw_dy.abs() < 48.0));
                                    if looks_trackpad {
                                        *last_trackpad_ms.borrow_mut() = now;
                                    }
                                    delta_mode == 0
                                        && (looks_trackpad
                                            || now - *last_trackpad_ms.borrow() < 450.0)
                                }
                            };
                            if is_pan {
                                next.pan_by_screen(-dx, -dy);
                            } else {
                                let factor = (-dy * 0.0014).exp().clamp(0.75, 1.33);
                                next.zoom_at(screen, factor, w, h);
                            }
                        }
                        *vp_ref.borrow_mut() = next;
                        viewport.set(next);
                    })
                };
                let g_start = {
                    let last_scale = last_scale.clone();
                    EventListener::new_with_options(&el, "gesturestart", opts, move |e| {
                        e.prevent_default();
                        last_scale.set(1.0);
                    })
                };
                let g_change = {
                    let last_scale = last_scale.clone();
                    let el_c = el.clone();
                    let viewport = viewport.clone();
                    let vp_ref = vp_ref.clone();
                    EventListener::new_with_options(&el, "gesturechange", opts, move |e| {
                        e.prevent_default();
                        let scale = js_sys::Reflect::get(e, &"scale".into())
                            .ok()
                            .and_then(|v| v.as_f64())
                            .unwrap_or(1.0);
                        let prev = last_scale.get().max(0.05);
                        if scale.is_finite() && scale > 0.05 {
                            let ratio = (scale / prev).clamp(0.75, 1.33);
                            last_scale.set(scale);
                            let rect = el_c.get_bounding_client_rect();
                            let w = rect.width().max(1.0);
                            let h = rect.height().max(1.0);
                            let cx = js_sys::Reflect::get(e, &"clientX".into())
                                .ok()
                                .and_then(|v| v.as_f64())
                                .map_or(w * 0.5, |x| x - rect.left());
                            let cy = js_sys::Reflect::get(e, &"clientY".into())
                                .ok()
                                .and_then(|v| v.as_f64())
                                .map_or(h * 0.5, |y| y - rect.top());
                            let mut next = *vp_ref.borrow();
                            next.zoom_at(Point::new(cx, cy), ratio, w, h);
                            *vp_ref.borrow_mut() = next;
                            viewport.set(next);
                        }
                    })
                };
                let g_end = {
                    let last_scale = last_scale.clone();
                    EventListener::new_with_options(&el, "gestureend", opts, move |e| {
                        e.prevent_default();
                        last_scale.set(1.0);
                    })
                };
                (on_wheel, g_start, g_change, g_end)
            });
            move || drop(listeners)
        });
    }

    {
        let sim_playing = sim_playing.clone();
        let sim_t = sim_t.clone();
        let playing = *sim_playing;
        let speed = *sim_speed;
        let total_s = p
            .state
            .preview
            .as_ref()
            .map(|pr| pr.total_seconds)
            .unwrap_or(5.0)
            .max(2.0);
        use_effect_with(
            (playing, speed, total_s.to_bits()),
            move |&(playing, speed, _)| {
                let timer = playing.then(|| {
                    let dt = (0.033 * speed / total_s).clamp(0.001, 0.08);
                    let mut cur = *sim_t;
                    Interval::new(33, move || {
                        cur += dt;
                        if cur >= 1.0 {
                            sim_t.set(1.0);
                            sim_playing.set(false);
                        } else {
                            sim_t.set(cur);
                        }
                    })
                });
                move || drop(timer)
            },
        );
    }

    // Fit the 70x70 mm laser field automatically on first layout.
    {
        let wrap_ref = wrap_ref.clone();
        let viewport = viewport.clone();
        let view_size = view_size.clone();
        let fitted_once = fitted_once.clone();
        use_effect(move || {
            if let Some(el) = wrap_ref.cast::<HtmlElement>() {
                let w = f64::from(el.client_width()).max(100.0);
                let h = f64::from(el.client_height()).max(100.0);
                if (w - view_size.0).abs() > 1.0 || (h - view_size.1).abs() > 1.0 {
                    view_size.set((w, h));
                }
                if !*fitted_once.borrow() && w > 120.0 && h > 120.0 {
                    *fitted_once.borrow_mut() = true;
                    viewport.set(Viewport::fit_field(w, h));
                }
            }
            || ()
        });
    }

    let state = &p.state;
    let editor = &p.editor;
    let live = state.live.as_deref();
    let preview = state.preview.as_deref();
    let vp = *viewport;
    let (vw, vh) = *view_size;
    let (vx, vy, vbw, vbh) = vp.view_box(vw, vh);
    let inv_scale = 1.0 / vp.px_per_mm;

    let camera_map = live.map_or_else(Default::default, |l| l.camera_map);
    let orientation = live.map_or_else(BedOrientation::default, |l| l.bed_orientation);
    let orient_busy =
        live.is_some_and(|l| matches!(l.phase, Phase::Marking { .. } | Phase::Checking));
    let picture = live.map_or((2028, 1520), |l| l.picture);
    let source = format!("{VIDEO_PATH}?{}", state.connection);

    // Pointer down on an individual object (grouped elements resolve to their topmost group).
    let on_obj_down = {
        let editor = editor.clone();
        let wrap_ref = wrap_ref.clone();
        let drag = drag.clone();
        let space_held = *space_pan;
        Callback::from(move |(id, e): (ObjId, PointerEvent)| {
            if space_held || editor.tool != Tool::Select || e.button() != 0 {
                return;
            }
            e.stop_propagation();
            hold_pointer(&e);
            let target = editor.topmost_group_or_self(id);
            if editor.doc.effective_locked(target) || editor.doc.effective_locked(id) {
                editor.dispatch(EditorAction::Select(vec![target]));
                return;
            }
            let cur_roots = editor.effective_transform_roots();
            let next_sel = if e.shift_key() {
                let mut cur = cur_roots;
                if let Some(pos) = cur.iter().position(|&x| x == target) {
                    cur.remove(pos);
                } else {
                    cur.push(target);
                }
                cur
            } else if cur_roots.contains(&target) {
                cur_roots
            } else {
                vec![target]
            };
            editor.dispatch(EditorAction::Select(next_sel.clone()));

            if let Some((screen, w, h)) = pointer_local(&e, &wrap_ref) {
                let start_bed = vp.screen_to_bed(screen, w, h);
                let items: Vec<(ObjId, Transform2D)> = next_sel
                    .iter()
                    .copied()
                    .filter(|&oid| !editor.doc.effective_locked(oid))
                    .filter_map(|oid| editor.doc.get(oid).map(|o| (oid, o.transform)))
                    .collect();
                let mut pts = Vec::new();
                for &(oid, _) in &items {
                    if let Some(b) = editor.doc.world_bounds(oid) {
                        pts.push(b.min);
                        pts.push(b.max);
                    }
                }
                if let Some(orig_bounds) = Bounds::of(pts) {
                    *drag.borrow_mut() = Some(DragOp::Move {
                        start_bed,
                        before_doc: editor.doc.clone(),
                        orig_bounds,
                        items,
                    });
                }
            }
        })
    };

    // Pointer down on empty stage / canvas background.
    let on_bg_down = {
        let editor = editor.clone();
        let wrap_ref = wrap_ref.clone();
        let drag = drag.clone();
        let marquee_vis = marquee_vis.clone();
        let create_vis = create_vis.clone();
        let touches = touches.clone();
        let space_held = *space_pan;
        Callback::from(move |e: PointerEvent| {
            let Some((screen, w, h)) = pointer_local(&e, &wrap_ref) else {
                return;
            };
            hold_pointer(&e);
            if e.pointer_type() == "touch" {
                let mut ts = touches.borrow_mut();
                let pid = e.pointer_id();
                if let Some(slot) = ts.iter_mut().find(|(id, _)| *id == pid) {
                    slot.1 = screen;
                } else {
                    ts.push((pid, screen));
                }
                if ts.len() >= 2 {
                    *drag.borrow_mut() = None;
                    marquee_vis.set(None);
                    create_vis.set(None);
                    return;
                }
            }
            let bed = vp.screen_to_bed(screen, w, h);

            if e.button() == 1 || editor.tool == Tool::Pan || (e.button() == 0 && space_held) {
                *drag.borrow_mut() = Some(DragOp::Pan {
                    last_screen: screen,
                });
                return;
            }
            if e.button() != 0 {
                return;
            }

            match editor.tool {
                Tool::Select => {
                    editor.dispatch(EditorAction::Select(Vec::new()));
                    *drag.borrow_mut() = Some(DragOp::Marquee {
                        start_bed: bed,
                        cur_bed: bed,
                    });
                    marquee_vis.set(Some((bed, bed)));
                }
                Tool::Text => {
                    editor.dispatch(EditorAction::AddPrimitive {
                        shape: PrimitiveShape::Text {
                            text: "STARPRESS".into(),
                            font_size_mm: 6.0,
                            letter_spacing: 0.4,
                        },
                        pos: Point::new(bed.x - 15.0, bed.y - 3.0),
                        name: "Text".into(),
                        swatch: Rgba::rgb(0, 0, 0),
                        op: OpBinding::ByColor,
                    });
                }
                Tool::QrCode => {
                    editor.dispatch(EditorAction::AddPrimitive {
                        shape: PrimitiveShape::QrCode {
                            payload: "https://starpress.local".into(),
                            size_mm: 16.0,
                            invert: false,
                        },
                        pos: Point::new(bed.x - 8.0, bed.y - 8.0),
                        name: "QR Code".into(),
                        swatch: Rgba::rgb(0, 0, 0),
                        op: OpBinding::ByColor,
                    });
                }
                tool @ (Tool::Rect | Tool::Ellipse | Tool::Line | Tool::Polygon) => {
                    let s = if editor.snap_grid {
                        Point::new(
                            snap_value(bed.x, editor.grid_mm),
                            snap_value(bed.y, editor.grid_mm),
                        )
                    } else {
                        bed
                    };
                    *drag.borrow_mut() = Some(DragOp::Create {
                        tool,
                        start_bed: s,
                        cur_bed: s,
                    });
                    create_vis.set(Some((tool, s, s)));
                }
                Tool::Pan => {}
            }
        })
    };

    // Pointer move across stage.
    let on_move = {
        let editor = editor.clone();
        let wrap_ref = wrap_ref.clone();
        let viewport = viewport.clone();
        let vp_ref = vp_ref.clone();
        let drag = drag.clone();
        let touches = touches.clone();
        let cursor_mm = cursor_mm.clone();
        let marquee_vis = marquee_vis.clone();
        let create_vis = create_vis.clone();
        Callback::from(move |e: PointerEvent| {
            let Some((screen, w, h)) = pointer_local(&e, &wrap_ref) else {
                return;
            };
            if e.pointer_type() == "touch" {
                let mut ts = touches.borrow_mut();
                if ts.len() >= 2 {
                    let prev_a = ts[0].1;
                    let prev_b = ts[1].1;
                    let pid = e.pointer_id();
                    if let Some(slot) = ts.iter_mut().find(|(id, _)| *id == pid) {
                        slot.1 = screen;
                    }
                    let cur_a = ts[0].1;
                    let cur_b = ts[1].1;
                    let prev_mid =
                        Point::new((prev_a.x + prev_b.x) * 0.5, (prev_a.y + prev_b.y) * 0.5);
                    let cur_mid = Point::new((cur_a.x + cur_b.x) * 0.5, (cur_a.y + cur_b.y) * 0.5);
                    let prev_dist = prev_a.distance(prev_b);
                    let cur_dist = cur_a.distance(cur_b);
                    let mut next = *vp_ref.borrow();
                    next.pan_by_screen(cur_mid.x - prev_mid.x, cur_mid.y - prev_mid.y);
                    if prev_dist > 4.0 && cur_dist > 4.0 {
                        let ratio = (cur_dist / prev_dist).clamp(0.75, 1.33);
                        next.zoom_at(cur_mid, ratio, w, h);
                    }
                    *vp_ref.borrow_mut() = next;
                    viewport.set(next);
                    return;
                }
            }

            let bed = vp.screen_to_bed(screen, w, h);
            cursor_mm.set(bed);

            let mut op_slot = drag.borrow_mut();
            let Some(op) = op_slot.as_mut() else {
                return;
            };
            match op {
                DragOp::Pan { last_screen } => {
                    let dx = screen.x - last_screen.x;
                    let dy = screen.y - last_screen.y;
                    *last_screen = screen;
                    let mut next = *vp_ref.borrow();
                    next.pan_by_screen(dx, dy);
                    *vp_ref.borrow_mut() = next;
                    viewport.set(next);
                }
                DragOp::Move {
                    start_bed,
                    orig_bounds,
                    items,
                    ..
                } => {
                    let mut dx = bed.x - start_bed.x;
                    let mut dy = bed.y - start_bed.y;
                    if e.shift_key() {
                        if dx.abs() >= dy.abs() {
                            dy = 0.0;
                        } else {
                            dx = 0.0;
                        }
                    }
                    if editor.snap_grid {
                        dx = snap_value(orig_bounds.min.x + dx, editor.grid_mm) - orig_bounds.min.x;
                        dy = snap_value(orig_bounds.min.y + dy, editor.grid_mm) - orig_bounds.min.y;
                    }
                    let moved_bounds = Bounds {
                        min: Point::new(orig_bounds.min.x + dx, orig_bounds.min.y + dy),
                        max: Point::new(orig_bounds.max.x + dx, orig_bounds.max.y + dy),
                    };
                    let moving_ids: Vec<ObjId> = items.iter().map(|(id, _)| *id).collect();
                    let tol = (6.0 / vp.px_per_mm).clamp(0.15, 2.0);
                    let (sdx, sdy, guides) = editor.compute_snap(&moving_ids, moved_bounds, tol);
                    dx += sdx;
                    dy += sdy;

                    let updates: Vec<(ObjId, Transform2D)> = items
                        .iter()
                        .map(|&(id, mut xf)| {
                            xf.tx += dx;
                            xf.ty += dy;
                            (id, xf)
                        })
                        .collect();
                    let c = Point::new(orig_bounds.centre().x + dx, orig_bounds.centre().y + dy);
                    editor.dispatch(EditorAction::PreviewTransform(updates));
                    editor.dispatch(EditorAction::SetGuides(
                        guides,
                        Some(format!("X {:+.2}  Y {:+.2} mm", c.x, c.y)),
                    ));
                }
                DragOp::Resize {
                    handle,
                    orig_bounds,
                    items,
                    ..
                } => {
                    let ow = orig_bounds.width().max(0.2);
                    let oh = orig_bounds.height().max(0.2);
                    let (mut min_x, mut max_x) = (orig_bounds.min.x, orig_bounds.max.x);
                    let (mut min_y, mut max_y) = (orig_bounds.min.y, orig_bounds.max.y);
                    let bx = if editor.snap_grid {
                        snap_value(bed.x, editor.grid_mm)
                    } else {
                        bed.x
                    };
                    let by = if editor.snap_grid {
                        snap_value(bed.y, editor.grid_mm)
                    } else {
                        bed.y
                    };
                    match handle {
                        ResizeHandle::Nw => {
                            min_x = bx.min(max_x - 0.5);
                            min_y = by.min(max_y - 0.5);
                        }
                        ResizeHandle::N => min_y = by.min(max_y - 0.5),
                        ResizeHandle::Ne => {
                            max_x = bx.max(min_x + 0.5);
                            min_y = by.min(max_y - 0.5);
                        }
                        ResizeHandle::E => max_x = bx.max(min_x + 0.5),
                        ResizeHandle::Se => {
                            max_x = bx.max(min_x + 0.5);
                            max_y = by.max(min_y + 0.5);
                        }
                        ResizeHandle::S => max_y = by.max(min_y + 0.5),
                        ResizeHandle::Sw => {
                            min_x = bx.min(max_x - 0.5);
                            max_y = by.max(min_y + 0.5);
                        }
                        ResizeHandle::W => min_x = bx.min(max_x - 0.5),
                    }
                    let mut sx = (max_x - min_x) / ow;
                    let mut sy = (max_y - min_y) / oh;
                    if e.shift_key()
                        && matches!(
                            handle,
                            ResizeHandle::Nw
                                | ResizeHandle::Ne
                                | ResizeHandle::Se
                                | ResizeHandle::Sw
                        )
                    {
                        let u = sx.max(sy);
                        sx = u;
                        sy = u;
                        match handle {
                            ResizeHandle::Nw => {
                                min_x = orig_bounds.max.x - ow * u;
                                min_y = orig_bounds.max.y - oh * u;
                            }
                            ResizeHandle::Ne => {
                                max_x = orig_bounds.min.x + ow * u;
                                min_y = orig_bounds.max.y - oh * u;
                            }
                            ResizeHandle::Se => {
                                max_x = orig_bounds.min.x + ow * u;
                                max_y = orig_bounds.min.y + oh * u;
                            }
                            ResizeHandle::Sw => {
                                min_x = orig_bounds.max.x - ow * u;
                                max_y = orig_bounds.min.y + oh * u;
                            }
                            _ => {}
                        }
                    }
                    let updates: Vec<(ObjId, Transform2D)> = items
                        .iter()
                        .map(|&(id, mut xf)| {
                            xf.tx = min_x + (xf.tx - orig_bounds.min.x) * sx;
                            xf.ty = min_y + (xf.ty - orig_bounds.min.y) * sy;
                            xf.sx *= sx;
                            xf.sy *= sy;
                            (id, xf)
                        })
                        .collect();
                    editor.dispatch(EditorAction::PreviewTransform(updates));
                    editor.dispatch(EditorAction::SetGuides(
                        Vec::new(),
                        Some(format!("{:.2} × {:.2} mm", max_x - min_x, max_y - min_y)),
                    ));
                }
                DragOp::Rotate {
                    pivot,
                    start_angle,
                    items,
                    ..
                } => {
                    let cur_angle = (bed.y - pivot.y).atan2(bed.x - pivot.x);
                    let mut delta = cur_angle - *start_angle;
                    if e.shift_key() {
                        let step = 15.0_f64.to_radians();
                        delta = (delta / step).round() * step;
                    }
                    let updates: Vec<(ObjId, Transform2D)> = items
                        .iter()
                        .map(|&(id, mut xf)| {
                            xf.rotate_around(*pivot, delta);
                            (id, xf)
                        })
                        .collect();
                    editor.dispatch(EditorAction::PreviewTransform(updates));
                    editor.dispatch(EditorAction::SetGuides(
                        Vec::new(),
                        Some(format!("{:+.1}°", delta.to_degrees())),
                    ));
                }
                DragOp::Marquee { start_bed, cur_bed } => {
                    *cur_bed = bed;
                    marquee_vis.set(Some((*start_bed, bed)));
                }
                DragOp::Create {
                    tool,
                    start_bed,
                    cur_bed,
                } => {
                    let b = if editor.snap_grid {
                        Point::new(
                            snap_value(bed.x, editor.grid_mm),
                            snap_value(bed.y, editor.grid_mm),
                        )
                    } else {
                        bed
                    };
                    *cur_bed = b;
                    create_vis.set(Some((*tool, *start_bed, b)));
                }
            }
        })
    };

    // Pointer up commits the interaction (single WS UpdateDocument + Undo entry).
    let on_up = {
        let editor = editor.clone();
        let drag = drag.clone();
        let touches = touches.clone();
        let marquee_vis = marquee_vis.clone();
        let create_vis = create_vis.clone();
        Callback::from(move |e: PointerEvent| {
            if e.pointer_type() == "touch" {
                let pid = e.pointer_id();
                touches.borrow_mut().retain(|(id, _)| *id != pid);
            }
            let Some(op) = drag.borrow_mut().take() else {
                return;
            };
            marquee_vis.set(None);
            create_vis.set(None);
            match op {
                DragOp::Pan { .. } => {}
                DragOp::Move { before_doc, .. }
                | DragOp::Resize { before_doc, .. }
                | DragOp::Rotate { before_doc, .. } => {
                    editor.dispatch(EditorAction::CommitSnapshot(before_doc));
                }
                DragOp::Marquee { start_bed, cur_bed } => {
                    let mb = Bounds {
                        min: Point::new(start_bed.x.min(cur_bed.x), start_bed.y.min(cur_bed.y)),
                        max: Point::new(start_bed.x.max(cur_bed.x), start_bed.y.max(cur_bed.y)),
                    };
                    if mb.width() > 0.3 || mb.height() > 0.3 {
                        let mut hits: Vec<ObjId> = Vec::new();
                        for o in &editor.doc.objects {
                            if !matches!(o.kind, ObjectKind::Group)
                                && editor.doc.effective_visible(o.id)
                                && !editor.doc.effective_locked(o.id)
                                && editor
                                    .doc
                                    .world_bounds(o.id)
                                    .is_some_and(|b| b.intersects(&mb))
                            {
                                let root = editor.topmost_group_or_self(o.id);
                                if !editor.doc.effective_locked(root) && !hits.contains(&root) {
                                    hits.push(root);
                                }
                            }
                        }
                        editor.dispatch(EditorAction::Select(hits));
                    }
                }
                DragOp::Create {
                    tool,
                    start_bed,
                    cur_bed,
                } => {
                    let dx = cur_bed.x - start_bed.x;
                    let dy = cur_bed.y - start_bed.y;
                    let w = dx.abs().max(12.0 * f64::from(u8::from(dx.abs() < 0.8)));
                    let h = dy.abs().max(12.0 * f64::from(u8::from(dy.abs() < 0.8)));
                    let tl = Point::new(start_bed.x.min(cur_bed.x), start_bed.y.min(cur_bed.y));
                    match tool {
                        Tool::Rect => editor.dispatch(EditorAction::AddPrimitive {
                            shape: PrimitiveShape::Rect {
                                width: w.max(1.0),
                                height: h.max(1.0),
                                corner_radius: 0.0,
                            },
                            pos: tl,
                            name: "Rectangle".into(),
                            swatch: Rgba::rgb(0, 180, 70),
                            op: OpBinding::ByColor,
                        }),
                        Tool::Ellipse => editor.dispatch(EditorAction::AddPrimitive {
                            shape: PrimitiveShape::Ellipse {
                                width: w.max(1.0),
                                height: h.max(1.0),
                            },
                            pos: tl,
                            name: "Ellipse".into(),
                            swatch: Rgba::rgb(0, 180, 70),
                            op: OpBinding::ByColor,
                        }),
                        Tool::Line => {
                            let (lx, ly) = if dx.hypot(dy) < 0.8 {
                                (16.0, 0.0)
                            } else {
                                (dx, dy)
                            };
                            editor.dispatch(EditorAction::AddPrimitive {
                                shape: PrimitiveShape::Line { x2: lx, y2: ly },
                                pos: start_bed,
                                name: "Line".into(),
                                swatch: Rgba::rgb(0, 180, 70),
                                op: OpBinding::ByColor,
                            });
                        }
                        Tool::Polygon => {
                            let r = (w.max(h) * 0.5).max(5.0);
                            editor.dispatch(EditorAction::AddPrimitive {
                                shape: PrimitiveShape::Polygon {
                                    sides: 6,
                                    radius: r,
                                },
                                pos: Point::new(start_bed.x - r, start_bed.y - r),
                                name: "Polygon".into(),
                                swatch: Rgba::rgb(220, 40, 30),
                                op: OpBinding::ByColor,
                            });
                        }
                        _ => {}
                    }
                }
            }
        })
    };

    // Drag-and-drop SVG/Image onto the canvas.
    let on_dragover = {
        let drop_active = drop_active.clone();
        Callback::from(move |e: DragEvent| {
            e.prevent_default();
            if !*drop_active {
                drop_active.set(true);
            }
        })
    };
    let on_dragleave = {
        let drop_active = drop_active.clone();
        Callback::from(move |_: DragEvent| drop_active.set(false))
    };
    let on_drop = {
        let drop_active = drop_active.clone();
        let on_svg = p.on_import_svg.clone();
        let on_img = p.on_import_image.clone();
        Callback::from(move |e: DragEvent| {
            e.prevent_default();
            drop_active.set(false);
            if let Some(files) = e.data_transfer().and_then(|dt| dt.files()) {
                for i in 0..files.length() {
                    if let Some(file) = files.get(i) {
                        let name = file.name().to_lowercase();
                        if name.ends_with(".svg") || file.type_().contains("svg") {
                            on_svg.emit(file);
                        } else if name.ends_with(".png")
                            || name.ends_with(".jpg")
                            || name.ends_with(".jpeg")
                            || file.type_().starts_with("image/")
                        {
                            on_img.emit(file);
                        }
                    }
                }
            }
        })
    };

    // Grid lines in visible viewBox.
    let grid_svg = if editor.show_grid {
        let step = if vp.px_per_mm < 5.0 {
            5.0_f64.max(editor.grid_mm)
        } else {
            editor.grid_mm
        };
        let x0 = (vx / step).floor() as i32;
        let x1 = ((vx + vbw) / step).ceil() as i32;
        let y0 = (vy / step).floor() as i32;
        let y1 = ((vy + vbh) / step).ceil() as i32;
        let mut major = String::new();
        let mut minor = String::new();
        for ix in x0..=x1 {
            let x = f64::from(ix) * step;
            let dst = if ix % 5 == 0 { &mut major } else { &mut minor };
            let _ = write!(dst, "M{x:.2} {vy:.2}V{:.2}", vy + vbh);
        }
        for iy in y0..=y1 {
            let y = f64::from(iy) * step;
            let dst = if iy % 5 == 0 { &mut major } else { &mut minor };
            let _ = write!(dst, "M{vx:.2} {y:.2}H{:.2}", vx + vbw);
        }
        html! {
            <g class="bed-grid" pointer-events="none">
                <path class="grid-minor" d={minor} stroke-width={(0.6 * inv_scale).to_string()} />
                <path class="grid-major" d={major} stroke-width={(0.9 * inv_scale).to_string()} />
                <line class="axis-line" x1="0" y1={vy.to_string()} x2="0" y2={(vy + vbh).to_string()}
                    stroke-width={(1.0 * inv_scale).to_string()} />
                <line class="axis-line" x1={vx.to_string()} y1="0" x2={(vx + vbw).to_string()} y2="0"
                    stroke-width={(1.0 * inv_scale).to_string()} />
            </g>
        }
    } else {
        Html::default()
    };

    // Detected AprilTags projected to bed mm.
    let tags_svg = live.map(|l| {
        html! {
            <g class="bed-tags" pointer-events="none">
                { for l.tags.iter().map(|t| {
                    let pts: Vec<Point> = t
                        .corners
                        .iter()
                        .map(|&c| l.camera_map.picture_to_bed_oriented(c, l.bed_orientation))
                        .collect();
                    let ok = pts.iter().all(|p| p.x.is_finite() && p.y.is_finite());
                    if !ok {
                        return Html::default();
                    }
                    let mut poly = String::new();
                    for p in &pts {
                        let _ = write!(poly, "{:.2},{:.2} ", p.x, p.y);
                    }
                    let cx = pts.iter().map(|p| p.x).sum::<f64>() / 4.0;
                    let cy = pts.iter().map(|p| p.y).sum::<f64>() / 4.0;
                    html! {
                        <g class="bed-tag">
                            <polygon points={poly} stroke-width={(1.4 * inv_scale).to_string()} />
                            <text x={cx.to_string()} y={cy.to_string()} font-size={(11.0 * inv_scale).to_string()}>
                                { format!("#{}", t.id) }
                            </text>
                        </g>
                    }
                }) }
            </g>
        }
    });

    // Live compiled toolpaths & rapid jumps overlay (hidden while playback sim is active).
    let toolpaths_svg = preview
        .filter(|_| editor.show_toolpaths && !*sim_open)
        .map(|pr| {
            let mut jump_d = String::new();
            if editor.show_jumps {
                for &(a, b) in pr.jumps.iter().take(4000) {
                    let _ = write!(jump_d, "M{:.2} {:.2}L{:.2} {:.2}", a.x, a.y, b.x, b.y);
                }
            }
            html! {
                <g class="toolpath-overlay" pointer-events="none">
                    if editor.show_jumps && !jump_d.is_empty() {
                        <path class="tp-jumps" d={jump_d} stroke-width={(0.8 * inv_scale).to_string()}
                            stroke-dasharray={format!("{:.2} {:.2}", 3.0 * inv_scale, 3.0 * inv_scale)} />
                    }
                    { for pr.passes.iter().enumerate().map(|(pi, pass)| {
                        let mut d = String::new();
                        for s in &pass.strokes {
                            let _ = write!(d, "M{:.2} {:.2}L{:.2} {:.2}", s.from.x, s.from.y, s.to.x, s.to.y);
                        }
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
                        let cls = match pass.op_badge.as_str() {
                            "CUT" => "tp-cut",
                            "LINE" => "tp-contour",
                            "RAST" => "tp-raster",
                            _ => "tp-fill",
                        };
                        html! {
                            <path key={pi} class={cls} d={d} stroke-width={(0.9 * inv_scale).to_string()} />
                        }
                    }) }
                </g>
            }
        });

    let (playback_svg, sim_badge) = if *sim_open {
        preview
            .map(|pr| build_playback_overlay(pr, *sim_t, inv_scale))
            .unwrap_or((Html::default(), None))
    } else {
        (Html::default(), None)
    };

    let clearance_mm = editor
        .selection_bounds()
        .or_else(|| preview.and_then(|pr| pr.bounds))
        .map(|b| {
            let left = b.min.x + FIELD_HALF_MM;
            let right = FIELD_HALF_MM - b.max.x;
            let top = b.min.y + FIELD_HALF_MM;
            let bot = FIELD_HALF_MM - b.max.y;
            left.min(right).min(top).min(bot)
        });

    let on_context_menu = {
        let wrap_ref = wrap_ref.clone();
        let ctx_menu = ctx_menu.clone();
        Callback::from(move |e: MouseEvent| {
            e.prevent_default();
            if let Some(el) = wrap_ref.cast::<Element>() {
                let r = el.get_bounding_client_rect();
                let x =
                    (f64::from(e.client_x()) - r.left()).clamp(8.0, (r.width() - 196.0).max(8.0));
                let y =
                    (f64::from(e.client_y()) - r.top()).clamp(8.0, (r.height() - 260.0).max(8.0));
                ctx_menu.set(Some((x, y)));
            }
        })
    };

    // Selection gizmo (8 resize handles + top rotation stem) bound to rigid group transform roots.
    let child_focus_bounds = editor
        .selected
        .iter()
        .any(|&id| editor.enclosing_group(id).is_some())
        .then(|| editor.selection_bounds())
        .flatten();
    let gizmo_svg = editor.transform_bounds().map(|b| {
        let hs = 7.0 * inv_scale;
        let rot_offset = 18.0 * inv_scale;
        let c = b.centre();
        let handles = [
            (
                ResizeHandle::Nw,
                Point::new(b.min.x, b.min.y),
                "nwse-resize",
            ),
            (ResizeHandle::N, Point::new(c.x, b.min.y), "ns-resize"),
            (
                ResizeHandle::Ne,
                Point::new(b.max.x, b.min.y),
                "nesw-resize",
            ),
            (ResizeHandle::E, Point::new(b.max.x, c.y), "ew-resize"),
            (
                ResizeHandle::Se,
                Point::new(b.max.x, b.max.y),
                "nwse-resize",
            ),
            (ResizeHandle::S, Point::new(c.x, b.max.y), "ns-resize"),
            (
                ResizeHandle::Sw,
                Point::new(b.min.x, b.max.y),
                "nesw-resize",
            ),
            (ResizeHandle::W, Point::new(b.min.x, c.y), "ew-resize"),
        ];

        let make_resize = |handle: ResizeHandle| {
            let editor = editor.clone();
            let drag = drag.clone();
            Callback::from(move |e: PointerEvent| {
                e.stop_propagation();
                hold_pointer(&e);
                let roots: Vec<ObjId> = editor
                    .effective_transform_roots()
                    .into_iter()
                    .filter(|&oid| !editor.doc.effective_locked(oid))
                    .collect();
                if roots.is_empty() {
                    return;
                }
                let items: Vec<(ObjId, Transform2D)> = roots
                    .iter()
                    .filter_map(|&oid| editor.doc.get(oid).map(|o| (oid, o.transform)))
                    .collect();
                *drag.borrow_mut() = Some(DragOp::Resize {
                    handle,
                    before_doc: editor.doc.clone(),
                    orig_bounds: b,
                    items,
                });
            })
        };

        let on_rot = {
            let editor = editor.clone();
            let wrap_ref = wrap_ref.clone();
            let drag = drag.clone();
            Callback::from(move |e: PointerEvent| {
                e.stop_propagation();
                hold_pointer(&e);
                if let Some((screen, w, h)) = pointer_local(&e, &wrap_ref) {
                    let bed = vp.screen_to_bed(screen, w, h);
                    let start_angle = (bed.y - c.y).atan2(bed.x - c.x);
                    let roots: Vec<ObjId> = editor
                        .effective_transform_roots()
                        .into_iter()
                        .filter(|&oid| !editor.doc.effective_locked(oid))
                        .collect();
                    if roots.is_empty() {
                        return;
                    }
                    let items: Vec<(ObjId, Transform2D)> = roots
                        .iter()
                        .filter_map(|&oid| editor.doc.get(oid).map(|o| (oid, o.transform)))
                        .collect();
                    *drag.borrow_mut() = Some(DragOp::Rotate {
                        before_doc: editor.doc.clone(),
                        pivot: c,
                        start_angle,
                        items,
                    });
                }
            })
        };

        let child_box_svg = child_focus_bounds.map(|cb| {
            html! {
                <rect
                    class="gizmo-child-box"
                    pointer-events="none"
                    x={cb.min.x.to_string()}
                    y={cb.min.y.to_string()}
                    width={cb.width().max(0.05).to_string()}
                    height={cb.height().max(0.05).to_string()}
                    stroke-width={(1.3 * inv_scale).to_string()}
                    stroke-dasharray={format!("{:.2} {:.2}", 4.0 * inv_scale, 3.0 * inv_scale)}
                />
            }
        });

        html! {
            <g class="gizmo">
                { for child_box_svg }
                <rect
                    class="gizmo-box"
                    x={b.min.x.to_string()}
                    y={b.min.y.to_string()}
                    width={b.width().max(0.05).to_string()}
                    height={b.height().max(0.05).to_string()}
                    stroke-width={(1.4 * inv_scale).to_string()}
                />
                <line
                    class="gizmo-stem"
                    x1={c.x.to_string()} y1={b.min.y.to_string()}
                    x2={c.x.to_string()} y2={(b.min.y - rot_offset).to_string()}
                    stroke-width={(1.2 * inv_scale).to_string()}
                />
                <circle
                    class="gizmo-rot"
                    cx={c.x.to_string()}
                    cy={(b.min.y - rot_offset).to_string()}
                    r={(5.2 * inv_scale).to_string()}
                    stroke-width={(1.4 * inv_scale).to_string()}
                    onpointerdown={on_rot}
                />
                { for handles.into_iter().map(|(h, pt, cursor)| html! {
                    <rect
                        class="gizmo-handle"
                        x={(pt.x - hs * 0.5).to_string()}
                        y={(pt.y - hs * 0.5).to_string()}
                        width={hs.to_string()}
                        height={hs.to_string()}
                        stroke-width={(1.2 * inv_scale).to_string()}
                        style={format!("cursor:{cursor}")}
                        onpointerdown={make_resize(h)}
                    />
                }) }
                <text
                    class="gizmo-dim"
                    x={c.x.to_string()}
                    y={(b.max.y + 14.0 * inv_scale).to_string()}
                    font-size={(11.0 * inv_scale).to_string()}
                >
                    { format!("{:.1} × {:.1} mm", b.width(), b.height()) }
                </text>
            </g>
        }
    });

    // Smart alignment guides SVG.
    let guides_svg = html! {
        <g class="snap-guides" pointer-events="none">
            { for editor.guides.iter().map(|g| if g.vertical {
                html! {
                    <line x1={g.coord.to_string()} y1={g.from.to_string()}
                        x2={g.coord.to_string()} y2={g.to.to_string()}
                        stroke-width={(1.2 * inv_scale).to_string()} />
                }
            } else {
                html! {
                    <line x1={g.from.to_string()} y1={g.coord.to_string()}
                        x2={g.to.to_string()} y2={g.coord.to_string()}
                        stroke-width={(1.2 * inv_scale).to_string()} />
                }
            }) }
        </g>
    };

    // Metric rulers (top horizontal & left vertical).
    let r_step = vp.ruler_step_mm();
    let rx0 = (vx / r_step).floor() as i32;
    let rx1 = ((vx + vbw) / r_step).ceil() as i32;
    let ry0 = (vy / r_step).floor() as i32;
    let ry1 = ((vy + vbh) / r_step).ceil() as i32;

    let phase_tone = match live.map(|l| &l.phase) {
        Some(Phase::Ready) => "ready",
        Some(Phase::Marking { .. }) => "firing",
        Some(Phase::Fault { .. }) => "fault",
        Some(Phase::Settle { .. } | Phase::Checking) => "guide",
        _ if live.is_some_and(|l| l.framing) => "guide",
        _ => "calm",
    };

    let (sign_title, sign_detail) = match live {
        None => ("Connecting to Starpress…".into(), "Waiting for the Pi service.".into()),
        Some(l) => match &l.phase {
            Phase::Fault { message, .. } => ("STOPPED — INSPECT MACHINE".into(), message.clone()),
            Phase::Marking { done } => (
                format!("MARKING · {:.0}%", done * 100.0),
                "Hands clear. Press pedal or Esc to stop.".into(),
            ),
            Phase::Checking => ("CHECKING CLEAR VIEW…".into(), "Hold still — verifying bed before emission.".into()),
            Phase::Ready => (
                "READY — PRESS FOOT PEDAL".into(),
                "Laser armed. Press and release pedal to run job. Any edit disarms.".into(),
            ),
            Phase::Settle { reason } => ("WAITING TO SETTLE".into(), reason.clone()),
            _ if l.framing => (
                "RED POINTER FRAMING (LASER OFF)".into(),
                crate::words::head_z_display(&l.machine).framing_note,
            ),
            _ => (
                "STUDIO · DISARMED".into(),
                "Import SVGs/images, arrange on the live bed, configure colors & ops, then Arm Pedal.".into(),
            ),
        },
    };
    let progress = live.and_then(|l| match l.phase {
        Phase::Marking { done } => Some(done),
        _ => None,
    });

    let zoom_in = {
        let viewport = viewport.clone();
        Callback::from(move |_| {
            let mut n = *viewport;
            n.px_per_mm = (n.px_per_mm * 1.25).clamp(2.0, 90.0);
            viewport.set(n);
        })
    };
    let zoom_out = {
        let viewport = viewport.clone();
        Callback::from(move |_| {
            let mut n = *viewport;
            n.px_per_mm = (n.px_per_mm / 1.25).clamp(2.0, 90.0);
            viewport.set(n);
        })
    };
    let zoom_fit = {
        let viewport = viewport.clone();
        Callback::from(move |_| viewport.set(Viewport::fit_field(vw, vh)))
    };

    let cursor_cls = if *space_pan || editor.tool == Tool::Pan {
        "tool-pan"
    } else if editor.tool == Tool::Select {
        "tool-select"
    } else {
        "tool-draw"
    };

    let head_z = live.map(|l| crate::words::head_z_display(&l.machine));

    html! {
        <div class="studio-center">
            <div
                class={classes!("studio-viewport-shell", phase_tone, drop_active.then_some("dropping"))}
                ondragover={on_dragover}
                ondragleave={on_dragleave}
                ondrop={on_drop}
            >
                <div class="ruler-corner">{ "mm" }</div>
                <div class="ruler-top">
                    <svg viewBox={format!("0 0 {vw} 22")} preserveAspectRatio="none">
                        { for (rx0..=rx1).map(|i| {
                            let mm = f64::from(i) * r_step;
                            let sx = vp.bed_to_screen(Point::new(mm, 0.0), vw, vh).x;
                            html! {
                                <g>
                                    <line x1={sx.to_string()} y1="13" x2={sx.to_string()} y2="22" />
                                    <text x={(sx + 3.0).to_string()} y="11">{ format!("{mm:.0}") }</text>
                                </g>
                            }
                        }) }
                        <line class="ruler-cursor"
                            x1={vp.bed_to_screen(*cursor_mm, vw, vh).x.to_string()} y1="0"
                            x2={vp.bed_to_screen(*cursor_mm, vw, vh).x.to_string()} y2="22" />
                    </svg>
                </div>
                <div class="ruler-left">
                    <svg viewBox={format!("0 0 24 {vh}")} preserveAspectRatio="none">
                        { for (ry0..=ry1).map(|i| {
                            let mm = f64::from(i) * r_step;
                            let sy = vp.bed_to_screen(Point::new(0.0, mm), vw, vh).y;
                            html! {
                                <g>
                                    <line x1="15" y1={sy.to_string()} x2="24" y2={sy.to_string()} />
                                    <text x="12" y={(sy + 3.0).to_string()} text-anchor="end">{ format!("{mm:.0}") }</text>
                                </g>
                            }
                        }) }
                        <line class="ruler-cursor"
                            x1="0" y1={vp.bed_to_screen(*cursor_mm, vw, vh).y.to_string()}
                            x2="24" y2={vp.bed_to_screen(*cursor_mm, vw, vh).y.to_string()} />
                    </svg>
                </div>

                <div
                    ref={wrap_ref}
                    class={classes!("studio-stage", cursor_cls)}
                    oncontextmenu={on_context_menu}
                    onpointerdown={{
                        let ctx_menu = ctx_menu.clone();
                        let on_bg_down = on_bg_down.clone();
                        Callback::from(move |e: PointerEvent| {
                            if ctx_menu.is_some() {
                                ctx_menu.set(None);
                            }
                            on_bg_down.emit(e);
                        })
                    }}
                    onpointermove={on_move}
                    onpointerup={on_up.clone()}
                    onpointercancel={on_up}
                >
                    <WebGlVideo
                        {source}
                        viewport={vp}
                        {camera_map}
                        {orientation}
                        {picture}
                        dimmer={editor.video_dimmer}
                        rectified={editor.rectified}
                    />

                    <svg
                        class="studio-svg"
                        viewBox={format!("{vx:.3} {vy:.3} {vbw:.3} {vbh:.3}")}
                    >
                        <defs>
                            <pattern
                                id="oob-hatch"
                                width={(8.0 * inv_scale).to_string()}
                                height={(8.0 * inv_scale).to_string()}
                                patternUnits="userSpaceOnUse"
                                patternTransform="rotate(45)"
                            >
                                <rect
                                    width={(8.0 * inv_scale).to_string()}
                                    height={(8.0 * inv_scale).to_string()}
                                    fill="rgba(255, 83, 64, 0.18)"
                                />
                                <line
                                    x1="0" y1="0"
                                    x2="0" y2={(8.0 * inv_scale).to_string()}
                                    stroke="rgba(255, 83, 64, 0.72)"
                                    stroke-width={(2.2 * inv_scale).to_string()}
                                />
                            </pattern>
                            <pattern
                                id="nonmark-hatch"
                                width={(8.0 * inv_scale).to_string()}
                                height={(8.0 * inv_scale).to_string()}
                                patternUnits="userSpaceOnUse"
                                patternTransform="rotate(-45)"
                            >
                                <rect
                                    width={(8.0 * inv_scale).to_string()}
                                    height={(8.0 * inv_scale).to_string()}
                                    fill="rgba(183, 169, 152, 0.08)"
                                />
                                <line
                                    x1="0" y1="0"
                                    x2="0" y2={(8.0 * inv_scale).to_string()}
                                    stroke="rgba(183, 169, 152, 0.34)"
                                    stroke-width={(1.6 * inv_scale).to_string()}
                                />
                            </pattern>
                        </defs>

                        { grid_svg }

                        // Subtle shaded no-laser zone outside the 69 x 69 mm usable field
                        <path
                            class="outside-field-mask"
                            d={format!(
                                "M {vx:.3} {vy:.3} H {:.3} V {:.3} H {vx:.3} Z M {:.3} {:.3} H {:.3} V {:.3} H {:.3} Z",
                                vx + vbw,
                                vy + vbh,
                                -FIELD_HALF_MM,
                                -FIELD_HALF_MM,
                                FIELD_HALF_MM,
                                FIELD_HALF_MM,
                                -FIELD_HALF_MM
                            )}
                            fill-rule="evenodd"
                            pointer-events="none"
                        />

                        // 69 x 69 mm usable laser field boundary
                        <g class={classes!("laser-field", phase_tone)} pointer-events="none">
                            <rect
                                x={(-FIELD_HALF_MM).to_string()}
                                y={(-FIELD_HALF_MM).to_string()}
                                width={(FIELD_HALF_MM * 2.0).to_string()}
                                height={(FIELD_HALF_MM * 2.0).to_string()}
                                stroke-width={(2.0 * inv_scale).to_string()}
                                stroke-dasharray={if phase_tone == "ready" || phase_tone == "firing" {
                                    String::new()
                                } else {
                                    format!("{:.2} {:.2}", 8.0 * inv_scale, 5.0 * inv_scale)
                                }}
                            />
                            <text
                                class="field-tag"
                                x={(-FIELD_HALF_MM + 2.0 * inv_scale).to_string()}
                                y={(-FIELD_HALF_MM - 5.0 * inv_scale).to_string()}
                                font-size={(11.0 * inv_scale).to_string()}
                            >{ "LASER FIELD 69 × 69 mm (±34.5)" }</text>
                        </g>

                        { tags_svg }

                        // Scene objects
                        <g class="scene-objects">
                            { for editor.doc.objects.iter().map(|obj| {
                                let sel = editor.is_effectively_selected(obj.id);
                                let hov = is_object_hovered(&editor.doc, obj.id, p.hovered);
                                let status = object_laser_status(&editor.doc, obj.id, preview);
                                render_object(&editor.doc, obj, sel, hov, &status, inv_scale, on_obj_down.clone())
                            }) }
                        </g>

                        { toolpaths_svg }
                        { render_status_overlays(&editor.doc, &editor.selected, preview, inv_scale) }
                        { render_hover_highlight(&editor.doc, p.hovered, inv_scale) }
                        { playback_svg }
                        { guides_svg }
                        { gizmo_svg }

                        if let Some((a, b)) = *marquee_vis {
                            <rect
                                class="marquee-rect"
                                x={a.x.min(b.x).to_string()}
                                y={a.y.min(b.y).to_string()}
                                width={(a.x - b.x).abs().to_string()}
                                height={(a.y - b.y).abs().to_string()}
                                stroke-width={(1.2 * inv_scale).to_string()}
                            />
                        }

                        if let Some((tool, a, b)) = *create_vis {
                            <g class="create-ghost" pointer-events="none">
                                { match tool {
                                    Tool::Line => html! {
                                        <line x1={a.x.to_string()} y1={a.y.to_string()} x2={b.x.to_string()} y2={b.y.to_string()}
                                            stroke-width={(1.5 * inv_scale).to_string()} />
                                    },
                                    Tool::Ellipse => html! {
                                        <ellipse
                                            cx={((a.x + b.x) * 0.5).to_string()}
                                            cy={((a.y + b.y) * 0.5).to_string()}
                                            rx={((a.x - b.x).abs() * 0.5).max(0.2).to_string()}
                                            ry={((a.y - b.y).abs() * 0.5).max(0.2).to_string()}
                                            stroke-width={(1.5 * inv_scale).to_string()}
                                        />
                                    },
                                    _ => html! {
                                        <rect
                                            x={a.x.min(b.x).to_string()}
                                            y={a.y.min(b.y).to_string()}
                                            width={(a.x - b.x).abs().max(0.2).to_string()}
                                            height={(a.y - b.y).abs().max(0.2).to_string()}
                                            stroke-width={(1.5 * inv_scale).to_string()}
                                        />
                                    },
                                } }
                            </g>
                        }
                    </svg>

                    if let Some((mx, my)) = *ctx_menu {
                        <div
                            class="ctx-menu"
                            style={format!("left:{mx:.0}px;top:{my:.0}px")}
                            onpointerdown={Callback::from(|e: PointerEvent| e.stop_propagation())}
                        >
                            {{
                                let has_sel = !editor.selected.is_empty();
                                let multi = editor.selected.len() > 1;
                                let single_id = editor.selected.first().copied();
                                let run_act = |action: EditorAction| {
                                    let editor = editor.clone();
                                    let ctx_menu = ctx_menu.clone();
                                    Callback::from(move |_| {
                                        editor.dispatch(action.clone());
                                        ctx_menu.set(None);
                                    })
                                };
                                let on_ctx_frame = {
                                    let send = p.send.clone();
                                    let ctx_menu = ctx_menu.clone();
                                    let polys = editor.frame_polygons(preview);
                                    Callback::from(move |_| {
                                        if !polys.is_empty() {
                                            send.emit(ClientMsg::frame_polygons(polys.clone()));
                                        }
                                        ctx_menu.set(None);
                                    })
                                };
                                let on_ctx_frame_sel = {
                                    let send = p.send.clone();
                                    let ctx_menu = ctx_menu.clone();
                                    let bounds = editor.selection_bounds();
                                    Callback::from(move |_| {
                                        if let Some(b) = bounds {
                                            send.emit(ClientMsg::frame_polygons(vec![b
                                                .corners()
                                                .to_vec()]));
                                        }
                                        ctx_menu.set(None);
                                    })
                                };
                                html! {
                                    <>
                                        <button disabled={!has_sel} onclick={run_act(EditorAction::AlignSelected(AlignKind::CenterField))}>{ "Center on Bed (0, 0)" }</button>
                                        <button disabled={!has_sel} onclick={run_act(EditorAction::AlignSelected(AlignKind::FitField))}>{ "Fit Inside 69 mm Field" }</button>
                                        if has_sel {
                                            <button onclick={on_ctx_frame_sel}>{ "Frame Selection with Red Pointer" }</button>
                                        }
                                        <button onclick={on_ctx_frame}>{ "Frame All with Red Pointer (F)" }</button>
                                        <hr />
                                        <button disabled={!has_sel} onclick={run_act(EditorAction::DuplicateSelected)}>{ "Duplicate (Ctrl+D)" }</button>
                                        if multi {
                                            <button onclick={run_act(EditorAction::GroupSelected)}>{ "Group Selection (Ctrl+G)" }</button>
                                        }
                                        <button disabled={!editor.can_ungroup()} onclick={run_act(EditorAction::UngroupSelected)}>{ "Ungroup (Ctrl+Shift+G)" }</button>
                                        <button disabled={!has_sel} onclick={run_act(EditorAction::FlipSelected { horizontal: true })}>{ "Flip Horizontal" }</button>
                                        <button disabled={!has_sel} onclick={run_act(EditorAction::FlipSelected { horizontal: false })}>{ "Flip Vertical" }</button>
                                        if let Some(oid) = single_id {
                                            <hr />
                                            <button onclick={run_act(EditorAction::ToggleLocked(oid))}>{ "Toggle Lock" }</button>
                                            <button onclick={run_act(EditorAction::ToggleVisible(oid))}>{ "Toggle Visibility" }</button>
                                        }
                                        <hr />
                                        <button class="danger-item" disabled={!has_sel} onclick={run_act(EditorAction::DeleteSelected)}>{ "Delete (Del)" }</button>
                                    </>
                                }
                            }}
                        </div>
                    }

                    if let Some(hud) = &editor.hud_text {
                        <div class="hud-pill">{ hud }</div>
                    }

                    if *drop_active {
                        <div class="drop-veil">
                            <h2>{ "Drop SVG, PNG, or JPEG onto the laser bed" }</h2>
                        </div>
                    }

                    if !state.online {
                        <div class="cut-off" role="alert">
                            <h2>{ "Connection lost" }</h2>
                            <p>{ "The pedal may still be armed. Keep hands clear and use the physical E-stop if needed." }</p>
                        </div>
                    }

                    if *sim_open {
                        <div class="sim-bar" onpointerdown={Callback::from(|e: PointerEvent| e.stop_propagation())}>
                            <button class="hud-btn on" title="Play / Pause Cut Simulation" onclick={{
                                let sim_playing = sim_playing.clone();
                                let sim_t = sim_t.clone();
                                Callback::from(move |_| {
                                    if !*sim_playing && *sim_t >= 0.999 {
                                        sim_t.set(0.0);
                                    }
                                    sim_playing.set(!*sim_playing);
                                })
                            }}>{ if *sim_playing { "⏸" } else { "▶" } }</button>
                            <button class="hud-btn" title="Restart Simulation" onclick={{
                                let sim_t = sim_t.clone();
                                let sim_playing = sim_playing.clone();
                                Callback::from(move |_| {
                                    sim_t.set(0.0);
                                    sim_playing.set(true);
                                })
                            }}>{ "↺" }</button>
                            <button class="hud-btn" title="Cycle Playback Speed (1x / 5x / 20x)" onclick={{
                                let sim_speed = sim_speed.clone();
                                Callback::from(move |_| {
                                    let next = if *sim_speed < 2.0 { 5.0 } else if *sim_speed < 10.0 { 20.0 } else { 1.0 };
                                    sim_speed.set(next);
                                })
                            }}>{ format!("{:.0}×", *sim_speed) }</button>
                            <input
                                type="range" min="0" max="1000"
                                value={((*sim_t * 1000.0).round() as i32).to_string()}
                                oninput={{
                                    let sim_t = sim_t.clone();
                                    let sim_playing = sim_playing.clone();
                                    Callback::from(move |e: InputEvent| {
                                        if let Some(el) = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()) {
                                            if let Ok(v) = el.value().parse::<f64>() {
                                                sim_playing.set(false);
                                                sim_t.set((v / 1000.0).clamp(0.0, 1.0));
                                            }
                                        }
                                    })
                                }}
                            />
                            if let Some(badge) = sim_badge {
                                <span class="sim-badge">{ badge }</span>
                            }
                            <span class="sim-time">
                                {{
                                    let tot = preview.map(|pr| pr.total_seconds).unwrap_or(0.0);
                                    format!("{:.1} / {:.1}s", *sim_t * tot, tot)
                                }}
                            </span>
                            <button class="hud-btn" title="Close Simulation" onclick={{
                                let sim_open = sim_open.clone();
                                let sim_playing = sim_playing.clone();
                                Callback::from(move |_| {
                                    sim_playing.set(false);
                                    sim_open.set(false);
                                })
                            }}>{ "×" }</button>
                        </div>
                    }

                    // Floating bottom-center Figma viewport control pill
                    <div class="canvas-hud-bar" onpointerdown={Callback::from(|e: PointerEvent| e.stop_propagation())}>
                        <span class="coord-readout">
                            { format!("X {:+.1}  Y {:+.1} mm", cursor_mm.x, cursor_mm.y) }
                        </span>
                        if let Some(hz) = head_z {
                            <span class={classes!("z-pill", hz.pill_tone)} title={hz.tooltip}>
                                { hz.hud }
                            </span>
                        }
                        if let Some(clr) = clearance_mm {
                            <span class={classes!("clr-pill", if clr >= 0.0 { "ok" } else { "oob" })}
                                title="Minimum clearance from artwork to ±34.5 mm field boundary">
                                { if clr >= 0.0 { format!("Clear +{clr:.1}mm") } else { format!("OOB {clr:.1}mm") } }
                            </span>
                        }
                        <span class="sep" />
                        <button
                            class={classes!("hud-btn", (editor.tool == Tool::Pan || *space_pan).then_some("on"))}
                            onclick={{
                                let editor = editor.clone();
                                let next = if editor.tool == Tool::Pan { Tool::Select } else { Tool::Pan };
                                Callback::from(move |_| editor.dispatch(EditorAction::SetTool(next)))
                            }}
                            title="Pan Viewport (H, hold Space + drag, middle-drag, or 2-finger trackpad)"
                        >{ "✋ Pan" }</button>
                        <button
                            class={classes!("hud-btn", (*nav_mode != NavInputMode::Auto).then_some("on"))}
                            onclick={{
                                let nav_mode = nav_mode.clone();
                                Callback::from(move |_| nav_mode.set(nav_mode.next()))
                            }}
                            title={nav_mode.tooltip()}
                        >{ nav_mode.label() }</button>
                        <button class="hud-btn" onclick={zoom_out} title="Zoom Out">{ "−" }</button>
                        <button class="hud-btn" onclick={zoom_fit.clone()} title="Center & Fit 69×69 mm Laser Field">{ format!("{}%", vp.zoom_percent()) }</button>
                        <button class="hud-btn" onclick={zoom_in} title="Zoom In">{ "+" }</button>
                        <button class="hud-btn" onclick={zoom_fit} title="Center & Fit 69×69 mm Laser Field">{ "Fit" }</button>
                        <span class="sep" />
                        <button
                            class={classes!("hud-btn", editor.rectified.then_some("on"))}
                            onclick={on_act(editor, || EditorAction::SetRectified(true))}
                            title="GPU-rectified true-millimetre view"
                        >{ "Rectified" }</button>
                        <button
                            class={classes!("hud-btn", (!editor.rectified).then_some("on"))}
                            onclick={on_act(editor, || EditorAction::SetRectified(false))}
                            title="Raw sensor camera feed"
                        >{ "Raw" }</button>
                        <button
                            class={classes!("hud-btn", (orientation.rot_quarters != 0).then_some("on"))}
                            disabled={orient_busy}
                            onclick={{
                                let send = p.send.clone();
                                let next = orientation.rotate_cw();
                                Callback::from(move |_| {
                                    send.emit(ClientMsg::SetBedOrientation { orientation: next });
                                })
                            }}
                            title="Rotate camera & laser bed 90° clockwise (no re-calibration needed)"
                        >{ format!("↻ {}°", orientation.degrees()) }</button>
                        <button
                            class={classes!("hud-btn", orientation.flip_x.then_some("on"))}
                            disabled={orient_busy}
                            onclick={{
                                let send = p.send.clone();
                                let next = orientation.toggle_flip_x();
                                Callback::from(move |_| {
                                    send.emit(ClientMsg::SetBedOrientation { orientation: next });
                                })
                            }}
                            title="Flip camera & laser bed horizontally (left ↔ right)"
                        >{ "⇄" }</button>
                        <button
                            class={classes!("hud-btn", orientation.flip_y.then_some("on"))}
                            disabled={orient_busy}
                            onclick={{
                                let send = p.send.clone();
                                let next = orientation.toggle_flip_y();
                                Callback::from(move |_| {
                                    send.emit(ClientMsg::SetBedOrientation { orientation: next });
                                })
                            }}
                            title="Flip camera & laser bed vertically (front ↔ back)"
                        >{ "⇅" }</button>
                        <span class="sep" />
                        <button class={classes!("hud-btn", editor.show_grid.then_some("on"))}
                            onclick={on_act(editor, || EditorAction::ToggleGrid)}>{ "Grid" }</button>
                        <button class="hud-btn" title="Cycle grid step (0.5 / 1 / 5 mm)"
                            onclick={on_act(editor, {
                                let g = editor.grid_mm;
                                move || {
                                    let next = if g < 0.75 { 1.0 } else if g < 2.5 { 5.0 } else { 0.5 };
                                    EditorAction::SetGridMm(next)
                                }
                            })}>{ format!("{:.1}mm", editor.grid_mm) }</button>
                        <button class={classes!("hud-btn", editor.snap_grid.then_some("on"))}
                            onclick={on_act(editor, || EditorAction::ToggleSnapGrid)}>{ "Snap" }</button>
                        <button class={classes!("hud-btn", editor.snap_guides.then_some("on"))}
                            onclick={on_act(editor, || EditorAction::ToggleSnapGuides)}>{ "Guides" }</button>
                        <button class={classes!("hud-btn", editor.show_toolpaths.then_some("on"))}
                            onclick={on_act(editor, || EditorAction::ToggleToolpaths)}>{ "Paths" }</button>
                        <button class={classes!("hud-btn", editor.show_jumps.then_some("on"))}
                            onclick={on_act(editor, || EditorAction::ToggleJumps)}>{ "Jumps" }</button>
                        <button
                            class={classes!("hud-btn", (*sim_open).then_some("on"))}
                            title="Simulate Cut Order over Live Video"
                            disabled={preview.is_none_or(|pr| pr.passes.is_empty())}
                            onclick={{
                                let sim_open = sim_open.clone();
                                let sim_playing = sim_playing.clone();
                                let sim_t = sim_t.clone();
                                Callback::from(move |_| {
                                    if *sim_open {
                                        sim_playing.set(false);
                                        sim_open.set(false);
                                    } else {
                                        sim_t.set(0.0);
                                        sim_open.set(true);
                                        sim_playing.set(true);
                                    }
                                })
                            }}>{ "▶ Sim" }</button>
                        <label class="dimmer-ctl" title="Dim live video so artwork pops">
                            <span>{ "Video" }</span>
                            <input
                                type="range" min="20" max="100"
                                value={((editor.video_dimmer * 100.0).round() as i32).to_string()}
                                oninput={Callback::from({
                                    let editor = editor.clone();
                                    move |e: InputEvent| {
                                        if let Some(el) = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()) {
                                            if let Ok(v) = el.value().parse::<f32>() {
                                                editor.dispatch(EditorAction::SetDimmer(v / 100.0));
                                            }
                                        }
                                    }
                                })}
                            />
                        </label>
                    </div>
                </div>
            </div>

            <div class={classes!("sign", "studio-sign", phase_tone, (!state.online).then_some("lost"))} role="status">
                <div>
                    <h2>{ sign_title }</h2>
                    <p>{ sign_detail }</p>
                </div>
                if let Some(done) = progress {
                    <div class="progress" style={format!("width:{:.1}%", done * 100.0)} />
                }
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect_path(
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
        even_odd: bool,
        explicit_close: bool,
    ) -> VectorPath {
        let mut cmds = vec![
            PathCmd::MoveTo(Point::new(x0, y0)),
            PathCmd::LineTo(Point::new(x1, y0)),
            PathCmd::LineTo(Point::new(x1, y1)),
            PathCmd::LineTo(Point::new(x0, y1)),
        ];
        if explicit_close {
            cmds.push(PathCmd::Close);
        }
        VectorPath {
            cmds,
            closed: true,
            even_odd,
        }
    }

    #[test]
    fn compound_vector_paths_keep_holes_in_single_svg_path() {
        let outer = rect_path(0.0, 0.0, 10.0, 10.0, false, true);
        let hole = rect_path(2.0, 2.0, 8.0, 8.0, false, false);
        let evenodd_outer = rect_path(20.0, 0.0, 30.0, 10.0, true, true);
        let evenodd_hole = rect_path(22.0, 2.0, 28.0, 8.0, true, true);
        let open_line = VectorPath {
            cmds: vec![
                PathCmd::MoveTo(Point::new(0.0, 12.0)),
                PathCmd::LineTo(Point::new(10.0, 12.0)),
            ],
            closed: false,
            even_odd: false,
        };

        // Even with an open path interleaved between outer and hole, closed subpaths
        // sharing a fill rule must merge into one compound `<path>` so SVG fill-rule
        // punches out glyph counters instead of painting holes solid.
        let combined =
            compound_vector_svg_paths(&[outer, open_line, hole, evenodd_outer, evenodd_hole]);

        assert_eq!(combined.len(), 3);
        assert!(combined[0].closed && !combined[0].even_odd);
        assert_eq!(combined[0].d.matches('M').count(), 2);
        assert_eq!(combined[0].d.matches('Z').count(), 2);
        assert!(combined[1].closed && combined[1].even_odd);
        assert_eq!(combined[1].d.matches('M').count(), 2);
        assert!(!combined[2].closed);
        assert_eq!(combined[2].d.matches('Z').count(), 0);
    }

    #[test]
    fn playback_overlay_repeats_multi_pass_fill() {
        let pr = ToolpathPreview {
            passes: vec![shared::PreviewPass {
                label: "Rect · Fill".into(),
                op_badge: "F1".into(),
                color: Rgba::rgb(255, 255, 255),
                passes: 4,
                seconds: 4.0,
                strokes: vec![shared::PreviewStroke {
                    from: Point::new(0.0, 0.0),
                    to: Point::new(10.0, 0.0),
                }],
                polylines: vec![],
            }],
            ..ToolpathPreview::default()
        };
        let (_, b1) = build_playback_overlay(&pr, 0.10, 1.0);
        let (_, b2) = build_playback_overlay(&pr, 0.35, 1.0);
        let (_, b3) = build_playback_overlay(&pr, 0.65, 1.0);
        let (_, b4) = build_playback_overlay(&pr, 0.90, 1.0);
        assert_eq!(b1.as_deref(), Some("F1 (1/4)"));
        assert_eq!(b2.as_deref(), Some("F1 (2/4)"));
        assert_eq!(b3.as_deref(), Some("F1 (3/4)"));
        assert_eq!(b4.as_deref(), Some("F1 (4/4)"));
    }
}
