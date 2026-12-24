//! The live picture with everything drawn over it.

use crate::drawing::Drawing;
use crate::link::State;
use crate::words::{self, Sign};
use shared::{homography, project, Bench, Bounds, ClientMsg, Phase, Point, TagSeen, VIDEO_PATH};
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlElement};
use yew::prelude::*;

/// Resolution the artwork is drawn at before it is laid onto the picture.
const DRAWN_PX_PER_MM: f64 = 8.0;
/// The laser field that the outline from the server encloses.
const FIELD_MM: f64 = 69.0;
const LOUPE_PX: f64 = 220.0;
const LOUPE_ZOOM: f64 = 1.4;

pub type Corners = [Point; 4];
/// Tags may tremble this much without the part having moved.
const TREMBLE_PX: f64 = 3.0;

/// The operator showing where the corners of the face are.
#[derive(Debug, Clone, PartialEq)]
pub struct Placing {
    pub corners: Corners,
    /// The tags when that began. The corners are only good while the part lies there.
    pub tags: Vec<TagSeen>,
}

impl Placing {
    pub fn moved(&self, now: &[TagSeen]) -> bool {
        let off = |t: &TagSeen| {
            let same = now.iter().filter(|n| n.id == t.id);
            same.flat_map(|n| n.corners.into_iter().zip(t.corners))
                .any(|(a, b)| a.distance(b) > TREMBLE_PX)
        };
        self.tags.iter().any(off)
    }
}

#[derive(Properties, PartialEq)]
pub struct Props {
    pub state: UseReducerHandle<State>,
    pub send: Callback<ClientMsg>,
    pub corners: Option<Corners>,
    pub place: Callback<Corners>,
}

fn outline(points: impl IntoIterator<Item = Point>) -> String {
    points
        .into_iter()
        .map(|p| format!("{:.1},{:.1} ", p.x, p.y))
        .collect()
}

fn middle(points: &[Point]) -> Point {
    let n = points.len().max(1) as f64;
    Point::new(
        points.iter().map(|p| p.x).sum::<f64>() / n,
        points.iter().map(|p| p.y).sum::<f64>() / n,
    )
}

/// CSS transform that lays a drawing made at [`DRAWN_PX_PER_MM`] onto the scaled picture.
fn lay(h: &[f64; 9], scale: f64) -> String {
    let k = DRAWN_PX_PER_MM;
    let [a, b, c, d, e, f, g, i, j] = *h;
    let s = scale;
    format!(
        "transform:matrix3d({},{},0,{},{},{},0,{},0,0,1,0,{},{},0,{})",
        a * s / k,
        d * s / k,
        g / k,
        b * s / k,
        e * s / k,
        i / k,
        c * s,
        f * s,
        j
    )
}

fn at(e: &PointerEvent, stage: &NodeRef, picture: (u32, u32)) -> Option<Point> {
    let rect = stage.cast::<Element>()?.get_bounding_client_rect();
    Some(Point::new(
        (f64::from(e.client_x()) - rect.left()) / rect.width() * f64::from(picture.0),
        (f64::from(e.client_y()) - rect.top()) / rect.height() * f64::from(picture.1),
    ))
}

fn hold(e: &PointerEvent) {
    if let Some(target) = e.target().and_then(|t| t.dyn_into::<Element>().ok()) {
        let _ = target.set_pointer_capture(e.pointer_id());
    }
}

#[derive(Properties, PartialEq)]
struct LoupeProps {
    corners: Corners,
    active: usize,
    picture: (u32, u32),
    source: String,
}

/// A close look at the corner being placed.
#[function_component(Loupe)]
fn loupe(p: &LoupeProps) -> Html {
    let c = p.corners[p.active];
    let (w, h) = (f64::from(p.picture.0), f64::from(p.picture.1));
    let half = LOUPE_PX / 2.0;
    let side = if c.x < w / 2.0 { "right" } else { "left" };
    let image = format!(
        "width:{}px;height:{}px;left:{}px;top:{}px",
        w * LOUPE_ZOOM,
        h * LOUPE_ZOOM,
        half - c.x * LOUPE_ZOOM,
        half - c.y * LOUPE_ZOOM
    );
    let r = half / LOUPE_ZOOM;
    html! {
        <div class={classes!("loupe", side)}>
            <img src={p.source.clone()} style={image} alt="" />
            <svg viewBox={format!("{} {} {} {}", c.x - r, c.y - r, 2.0 * r, 2.0 * r)}>
                <polygon points={outline(p.corners)} />
            </svg>
        </div>
    }
}

#[function_component(Stage)]
pub fn stage(p: &Props) -> Html {
    let stage = use_node_ref();
    let dragging = use_state(|| None::<usize>);
    let last = use_state(|| 0usize);
    let grabbed = use_mut_ref(|| None::<(Point, Bench)>);

    let state = &p.state;
    let source = format!("{VIDEO_PATH}?{}", state.connection);
    let Some(live) = state.live.clone() else {
        return html! {
            <>
                <section class="stage" />
                <div class="sign calm">
                    <div>
                        <h2>{ "Connecting to the laser" }</h2>
                        <p>{ "The picture appears as soon as the Pi answers." }</p>
                    </div>
                </div>
            </>
        };
    };
    let (w, h) = (f64::from(live.picture.0), f64::from(live.picture.1));
    let width = stage
        .cast::<HtmlElement>()
        .map_or(0.0, |s| f64::from(s.client_width()));
    let scale = width / w;
    let field = middle(&live.field);
    let side = live.field[0].distance(live.field[1]);
    let px_per_mm = side / FIELD_MM;

    // Where the face lies: from the tags, or from the corners being placed.
    let drawing = state.drawing();
    let face = drawing.as_ref().and_then(|(job, _)| {
        let (w, h) = (job.design.width, job.design.height);
        let whole = Bounds {
            min: Point::default(),
            max: Point::new(w, h),
        };
        match (p.corners, &live.tracking) {
            (Some(corners), _) => homography(whole.corners(), corners),
            (None, Some(t)) if words::learned(Some(job)) => Some(t.face_to_picture),
            _ => None,
        }
    });

    let placing = p.corners.is_some();
    let guiding = matches!(live.phase, Phase::Position);
    let hot = match (&live.phase, &live.guidance) {
        (Phase::Disarmed | Phase::Finished | Phase::Idle, _) | (_, None) => Vec::new(),
        (_, Some(g)) if g.fits => g.items.clone(),
        _ => Vec::new(),
    };

    let art = drawing.as_ref().zip(face).map(|((job, art), face)| {
        let (w, h) = (job.design.width, job.design.height);
        html! {
            <svg
                class={classes!("laid", placing.then_some("placing"))}
                width={(w * DRAWN_PX_PER_MM).to_string()}
                height={(h * DRAWN_PX_PER_MM).to_string()}
                viewBox={format!("0 0 {w} {h}")}
                style={lay(&face, scale)}
            >
                <Drawing job={job.clone()} art={art.clone()} hot={hot} />
            </svg>
        }
    });

    // The shot where it is now, where it should go, and the way there.
    let way = (|| {
        let (g, face) = (live.guidance.as_ref().filter(|_| guiding)?, face?);
        let job = state.job.as_ref()?;
        let shot = job.shots.iter().find(|s| Some(s.id) == live.shot)?;
        let now = shot.bounds.corners().map(|c| project(&face, c));
        let step = Point::new(g.right * px_per_mm, g.down * px_per_mm);
        let (sin, cos) = g.turn.sin_cos();
        let goal = now.map(|c| {
            let (x, y) = (c.x + step.x - field.x, c.y + step.y - field.y);
            Point::new(field.x + cos * x - sin * y, field.y + sin * x + cos * y)
        });
        let from = Point::new(field.x - step.x, field.y - step.y);
        let far = step.x.hypot(step.y) > 40.0;
        Some(html! {
            <g class="way">
                <polygon class="now" points={outline(now)} />
                <polygon class="goal" points={outline(goal)} />
                if far {
                    <line x1={from.x.to_string()} y1={from.y.to_string()}
                        x2={field.x.to_string()} y2={field.y.to_string()}
                        marker-end="url(#head)" />
                    <circle cx={from.x.to_string()} cy={from.y.to_string()} r="14" />
                }
            </g>
        })
    })();

    let tags = live.tags.iter().map(|t| {
        let below = t.corners.iter().map(|c| c.y).fold(0.0, f64::max) + 30.0;
        let c = Point::new(middle(&t.corners).x, below);
        html! {
            <g class={classes!("tag", t.known.then_some("known"))}>
                <polygon points={outline(t.corners)} />
                <text x={c.x.to_string()} y={c.y.to_string()}>{ t.id }</text>
            </g>
        }
    });

    let handles = p.corners.map(|corners| {
        let handle = |i: usize| {
            let c = corners[i];
            let down = {
                let (dragging, last) = (dragging.clone(), last.clone());
                Callback::from(move |e: PointerEvent| {
                    e.prevent_default();
                    hold(&e);
                    dragging.set(Some(i));
                    last.set(i);
                })
            };
            let nudge = {
                let (place, last) = (p.place.clone(), last.clone());
                Callback::from(move |e: KeyboardEvent| {
                    let step = if e.shift_key() { 10.0 } else { 1.0 };
                    let (x, y) = match e.key().as_str() {
                        "ArrowLeft" => (-step, 0.0),
                        "ArrowRight" => (step, 0.0),
                        "ArrowUp" => (0.0, -step),
                        "ArrowDown" => (0.0, step),
                        _ => return,
                    };
                    e.prevent_default();
                    last.set(i);
                    let mut corners = corners;
                    corners[i] = Point::new(c.x + x, c.y + y);
                    place.emit(corners);
                })
            };
            html! {
                <g class="handle" tabindex="0" onpointerdown={down} onkeydown={nudge}
                    aria-label={format!("Corner {}", i + 1)}
                    transform={format!("translate({} {})", c.x, c.y)}>
                    <circle class="reach" r="70" />
                    <circle r="26" />
                    <path d="M-44 0H-8M8 0H44M0 -44V-8M0 8V44" />
                </g>
            }
        };
        html! {
            <g class="corners">
                <polygon points={outline(corners)} />
                { for (0..4).map(handle) }
            </g>
        }
    });

    let movable = state.bench.filter(|_| live.machine.simulated && !placing);
    let down = {
        let (stage, grabbed, picture) = (stage.clone(), grabbed.clone(), live.picture);
        Callback::from(move |e: PointerEvent| {
            if let Some(bench) = movable {
                hold(&e);
                *grabbed.borrow_mut() = at(&e, &stage, picture).map(|p| (p, bench));
            }
        })
    };
    let moved = {
        let (stage, grabbed, picture) = (stage.clone(), grabbed.clone(), live.picture);
        let (place, corners, dragging) = (p.place.clone(), p.corners, dragging.clone());
        let send = p.send.clone();
        Callback::from(move |e: PointerEvent| {
            // The button may have come up where nobody told us.
            if e.buttons() == 0 {
                dragging.set(None);
                *grabbed.borrow_mut() = None;
                return;
            }
            let Some(to) = at(&e, &stage, picture) else {
                return;
            };
            if let (Some(i), Some(mut corners)) = (*dragging, corners) {
                corners[i] = Point::new(to.x.clamp(0.0, w), to.y.clamp(0.0, h));
                place.emit(corners);
            } else if let (false, Some((from, mut bench))) = (placing, *grabbed.borrow()) {
                bench.centre.x -= (to.y - from.y) / px_per_mm;
                bench.centre.y -= (to.x - from.x) / px_per_mm;
                send.emit(ClientMsg::Bench { bench });
            }
        })
    };
    let up = {
        let (dragging, grabbed) = (dragging.clone(), grabbed.clone());
        Callback::from(move |_: PointerEvent| {
            dragging.set(None);
            *grabbed.borrow_mut() = None;
        })
    };

    let Sign {
        tone,
        title,
        detail,
    } = words::read(&live, state.job.as_deref(), placing);
    let progress = match live.phase {
        Phase::Marking { done } => Some(done),
        _ => None,
    };
    let turning = live
        .guidance
        .as_ref()
        .filter(|g| guiding && g.turn != 0.0)
        .map(|g| g.turn);

    html! {
        <>
        <section class={classes!("stage", tone.class(), (!state.online).then_some("lost"))}
            ref={stage.clone()} style={format!("aspect-ratio:{w}/{h}")}>
            <img class="video" src={source.clone()} alt="Live view into the laser" draggable="false" />
            <div class="lay">{ art }</div>
            <svg class={classes!("over", movable.map(|_| "movable"))} viewBox={format!("0 0 {w} {h}")}
                onpointerdown={down} onpointermove={moved}
                onpointerup={up.clone()} onpointercancel={up}>
                <defs>
                    <marker id="head" viewBox="0 0 10 10" refX="8" refY="5"
                        markerWidth="5" markerHeight="5" orient="auto-start-reverse">
                        <path d="M0 0L10 5L0 10Z" />
                    </marker>
                </defs>
                <polygon class="field" points={outline(live.field.iter().copied())} />
                { for tags }
                { way }
                { handles }
            </svg>
            if let Some(corners) = p.corners {
                <Loupe {corners} active={*last} picture={live.picture} {source} />
            }
            if !state.online {
                <div class="cut-off" role="alert">
                    <h2>{ "Connection lost" }</h2>
                    <p>{ "The pedal may still be armed. Keep your hands out and use the emergency stop on the machine if you need it. Trying again." }</p>
                </div>
            }
        </section>
        <div class={classes!("sign", tone.class(), (!state.online).then_some("lost"))} role="status">
                if let Some(turn) = turning {
                    <svg class={classes!("turn", (turn < 0.0).then_some("back"))} viewBox="0 0 48 48" aria-hidden="true">
                        <path d="M10 30A16 16 0 1 1 34 36" />
                        <path class="tip" d="M28 28L42 34L30 44Z" />
                    </svg>
                }
                <div>
                    <h2>{ title }</h2>
                    <p>{ detail }</p>
                </div>
                if let Some(done) = progress {
                    <div class="progress" style={format!("width:{:.1}%", done * 100.0)} />
                }
        </div>
        </>
    }
}
