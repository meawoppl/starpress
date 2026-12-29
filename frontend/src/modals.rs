//! Studio Pro modals: Star Splash generator, Material Test Grid wizard, Saved Projects library,
//! and Shop Run History.

use crate::editor::{EditorAction, EditorState};
use crate::fields::{NumberField, TextField};
use crate::link::{Change, State};
use gloo_net::http::Request;
use shared::{
    Calibration, Document, ImportResponse, Level, MaterialPreset, OpKind, ProjectSummary,
    RunRecord, ScriptAlignment, ScriptMarkRequest, ScriptMarkResponse, StarfieldSpec, TestGridAxis,
    TestGridRequest, FIELD_HALF_MM, SCRIPT_MARK_PATH, SCRIPT_PREVIEW_PATH, STUDIO_HISTORY_PATH,
    STUDIO_PROJECTS_PATH, STUDIO_TEST_GRID_PATH,
};
use wasm_bindgen_futures::spawn_local;
use web_sys::{HtmlInputElement, HtmlSelectElement};
use yew::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveModal {
    None,
    StarSplash,
    TestGrid,
    Projects,
    History,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StarSplashConfig {
    pub star_count: usize,
    pub dot_count: usize,
    pub width_mm: f64,
    pub height_mm: f64,
    pub min_star_mm: f64,
    pub max_star_mm: f64,
    pub margin_mm: f64,
    pub min_gap_mm: f64,
    pub tx_mm: f64,
    pub ty_mm: f64,
    pub rotation_deg: f64,
    pub preset: String,
    pub replace: bool,
    pub auto_reroll: bool,
    pub auto_rearm: bool,
    pub ignore_calibration: bool,
    pub ignore_door: bool,
}

impl Default for StarSplashConfig {
    fn default() -> Self {
        let spec = StarfieldSpec::default();
        Self {
            star_count: spec.star_count,
            dot_count: spec.dot_count,
            width_mm: spec.width_mm,
            height_mm: spec.height_mm,
            min_star_mm: spec.min_star_mm,
            max_star_mm: spec.max_star_mm,
            margin_mm: spec.margin_mm,
            min_gap_mm: spec.min_gap_mm,
            tx_mm: 0.0,
            ty_mm: 0.0,
            rotation_deg: 0.0,
            preset: "cf-white".into(),
            replace: true,
            auto_reroll: true,
            auto_rearm: false,
            ignore_calibration: false,
            ignore_door: false,
        }
    }
}

fn random_star_seed() -> u64 {
    let raw = (js_sys::Math::random() * 9_007_199_254_740_991.0) as u64;
    let time = (js_sys::Date::now() as u64).rotate_left(17);
    (raw ^ time) | 1
}

/// Rolls a fresh random Star Splash via `POST /api/script/mark`.
///
/// The backend stages and compiles the new starfield into Studio mode and broadcasts the updated
/// `Document` and `ToolpathPreview` over WebSocket automatically.
pub fn roll_star_splash(
    cfg: StarSplashConfig,
    arm: bool,
    store: UseReducerDispatcher<State>,
    busy: UseStateHandle<bool>,
    star_active: UseStateHandle<bool>,
    on_done: Option<Callback<()>>,
) {
    if *busy {
        return;
    }
    busy.set(true);
    let seed = random_star_seed();
    let min_star = cfg.min_star_mm.min(cfg.max_star_mm).clamp(0.3, 12.0);
    let max_star = cfg.min_star_mm.max(cfg.max_star_mm).clamp(min_star, 14.0);
    let alignment =
        if cfg.tx_mm.abs() > 1e-6 || cfg.ty_mm.abs() > 1e-6 || cfg.rotation_deg.abs() > 1e-6 {
            Some(ScriptAlignment {
                tx_mm: cfg.tx_mm,
                ty_mm: cfg.ty_mm,
                rotation_deg: cfg.rotation_deg,
                label: Some("Star Splash".into()),
                ..ScriptAlignment::default()
            })
        } else {
            None
        };

    let req = ScriptMarkRequest {
        name: Some(format!("Star Splash #{:04x}", seed & 0xffff)),
        replace: cfg.replace,
        alignment,
        stars: Some(StarfieldSpec {
            width_mm: cfg.width_mm.clamp(6.0, FIELD_HALF_MM * 2.0),
            height_mm: cfg.height_mm.clamp(6.0, FIELD_HALF_MM * 2.0),
            seed,
            star_count: cfg.star_count.min(400),
            dot_count: cfg.dot_count.min(600),
            min_star_mm: min_star,
            max_star_mm: max_star,
            margin_mm: cfg.margin_mm.clamp(0.0, 20.0),
            min_gap_mm: cfg.min_gap_mm.clamp(0.0, 10.0),
            ..StarfieldSpec::default()
        }),
        preset: Some(cfg.preset.clone()),
        arm,
        ignore_door: cfg.ignore_door,
        ignore_calibration: cfg.ignore_calibration,
        ..ScriptMarkRequest::default()
    };

    spawn_local(async move {
        let res = match Request::post(SCRIPT_MARK_PATH).json(&req) {
            Ok(rb) => rb.send().await,
            Err(e) => {
                busy.set(false);
                store.dispatch(Change::Say(
                    Level::Danger,
                    format!("Could not encode star splash request: {e}"),
                ));
                return;
            }
        };
        busy.set(false);
        match res {
            Ok(resp) if resp.ok() => match resp.json::<ScriptMarkResponse>().await {
                Ok(out) => {
                    star_active.set(true);
                    for w in out.warnings {
                        store.dispatch(Change::Say(Level::Warning, w));
                    }
                    if let Some(err) = out.arm_error {
                        store.dispatch(Change::Say(
                            Level::Warning,
                            format!(
                                "★ Rolled {} stars/dots ({:.1}s), not armed: {}",
                                out.stars_placed, out.next_pedal.total_seconds, err
                            ),
                        ));
                    } else if arm && out.next_pedal.armed {
                        store.dispatch(Change::Say(
                            Level::Good,
                            format!(
                                "★ Rolled {} stars/dots ({:.1}s) — ARMED for pedal",
                                out.stars_placed, out.next_pedal.total_seconds
                            ),
                        ));
                    } else {
                        store.dispatch(Change::Say(
                            Level::Good,
                            format!(
                                "★ Rolled {} stars/dots ({} strokes, {:.1}s)",
                                out.stars_placed,
                                out.next_pedal.strokes,
                                out.next_pedal.total_seconds
                            ),
                        ));
                    }
                    if let Some(cb) = on_done {
                        cb.emit(());
                    }
                }
                Err(e) => store.dispatch(Change::Say(
                    Level::Danger,
                    format!("Invalid star splash response: {e}"),
                )),
            },
            Ok(resp) => {
                let msg = resp
                    .text()
                    .await
                    .unwrap_or_else(|_| "Star splash failed".into());
                store.dispatch(Change::Say(Level::Danger, msg));
            }
            Err(e) => store.dispatch(Change::Say(
                Level::Danger,
                format!("Star splash error: {e}"),
            )),
        }
    });
}

#[derive(Properties, PartialEq)]
pub struct ModalProps {
    pub active: ActiveModal,
    pub on_close: Callback<()>,
    pub editor: UseReducerHandle<EditorState>,
    pub state: UseReducerHandle<State>,
    pub star_cfg: UseStateHandle<StarSplashConfig>,
    pub star_busy: UseStateHandle<bool>,
    pub star_active: UseStateHandle<bool>,
}

const AXES: [TestGridAxis; 5] = [
    TestGridAxis::SpeedMmS,
    TestGridAxis::Khz,
    TestGridAxis::QUs,
    TestGridAxis::Passes,
    TestGridAxis::PitchMm,
];

fn axis_from_index(i: usize) -> TestGridAxis {
    AXES.get(i).copied().unwrap_or(TestGridAxis::SpeedMmS)
}

fn axis_index(a: TestGridAxis) -> usize {
    AXES.iter().position(|&x| x == a).unwrap_or(0)
}

fn axis_defaults(a: TestGridAxis) -> (f64, f64) {
    match a {
        TestGridAxis::SpeedMmS => (100.0, 1000.0),
        TestGridAxis::Khz => (25.0, 100.0),
        TestGridAxis::QUs => (4.0, 20.0),
        TestGridAxis::Passes => (1.0, 5.0),
        TestGridAxis::PitchMm => (0.04, 0.20),
    }
}

fn format_unix_s(ts: u64) -> String {
    if ts == 0 {
        return "—".into();
    }
    let d = js_sys::Date::new(&(ts as f64 * 1000.0).into());
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        d.get_full_year(),
        d.get_month() + 1,
        d.get_date(),
        d.get_hours(),
        d.get_minutes(),
        d.get_seconds()
    )
}

#[function_component(StudioModals)]
pub fn studio_modals(p: &ModalProps) -> Html {
    if p.active == ActiveModal::None {
        return html! {};
    }

    let on_backdrop = {
        let on_close = p.on_close.clone();
        Callback::from(move |e: MouseEvent| {
            if e.target() == e.current_target() {
                on_close.emit(());
            }
        })
    };

    html! {
        <div class="modal-backdrop" onclick={on_backdrop}>
            <div class="modal-card" role="dialog" aria-modal="true">
                {
                    match p.active {
                        ActiveModal::None => html! {},
                        ActiveModal::StarSplash => html! {
                            <StarSplashModal
                                on_close={p.on_close.clone()}
                                state={p.state.clone()}
                                cfg={p.star_cfg.clone()}
                                busy={p.star_busy.clone()}
                                star_active={p.star_active.clone()}
                            />
                        },
                        ActiveModal::TestGrid => html! {
                            <TestGridModal
                                on_close={p.on_close.clone()}
                                editor={p.editor.clone()}
                                state={p.state.clone()}
                            />
                        },
                        ActiveModal::Projects => html! {
                            <ProjectsModal
                                on_close={p.on_close.clone()}
                                editor={p.editor.clone()}
                                state={p.state.clone()}
                            />
                        },
                        ActiveModal::History => html! {
                            <HistoryModal on_close={p.on_close.clone()} />
                        },
                    }
                }
            </div>
        </div>
    }
}

#[derive(Properties, PartialEq)]
struct SubModalProps {
    on_close: Callback<()>,
    editor: UseReducerHandle<EditorState>,
    state: UseReducerHandle<State>,
}

#[function_component(TestGridModal)]
fn test_grid_modal(p: &SubModalProps) -> Html {
    let req = use_state(TestGridRequest::default);
    let busy = use_state(|| false);

    let est_w = f64::from(req.cols) * req.cell_mm
        + f64::from(req.cols.saturating_sub(1)) * req.gap_mm
        + if req.include_labels { 10.0 } else { 0.0 };
    let est_h = f64::from(req.rows) * req.cell_mm
        + f64::from(req.rows.saturating_sub(1)) * req.gap_mm
        + if req.include_labels { 9.0 } else { 0.0 };
    let fits = est_w <= FIELD_HALF_MM * 2.0 && est_h <= FIELD_HALF_MM * 2.0;

    let set_preset = |preset: TestGridRequest| {
        let req = req.clone();
        Callback::from(move |_| req.set(preset.clone()))
    };

    let on_generate = {
        let req = req.clone();
        let busy = busy.clone();
        let editor = p.editor.clone();
        let state = p.state.clone();
        let on_close = p.on_close.clone();
        Callback::from(move |_| {
            let payload = (*req).clone();
            let busy = busy.clone();
            let editor = editor.clone();
            let store = state.dispatcher();
            let conn = state.connection;
            let on_close = on_close.clone();
            busy.set(true);
            spawn_local(async move {
                let res = Request::post(STUDIO_TEST_GRID_PATH).json(&payload);
                match res {
                    Ok(rb) => match rb.send().await {
                        Ok(resp) if resp.ok() => match resp.json::<ImportResponse>().await {
                            Ok(imp) => {
                                for w in imp.warnings {
                                    store.dispatch(Change::Say(Level::Warning, w));
                                }
                                let added = imp.added_ids.clone();
                                store.dispatch(Change::LocalDoc(imp.doc.clone()));
                                editor.dispatch(EditorAction::SyncFromServer {
                                    doc: imp.doc,
                                    connection: conn,
                                });
                                if !added.is_empty() {
                                    editor.dispatch(EditorAction::Select(vec![added[0]]));
                                }
                                store.dispatch(Change::Say(
                                    Level::Good,
                                    format!("Generated test grid: {}", payload.name),
                                ));
                                on_close.emit(());
                            }
                            Err(e) => store
                                .dispatch(Change::Say(Level::Danger, format!("Bad response: {e}"))),
                        },
                        Ok(resp) => {
                            let msg = resp
                                .text()
                                .await
                                .unwrap_or_else(|_| "Test grid refused".into());
                            store.dispatch(Change::Say(Level::Danger, msg));
                        }
                        Err(e) => store
                            .dispatch(Change::Say(Level::Danger, format!("Network error: {e}"))),
                    },
                    Err(e) => {
                        store.dispatch(Change::Say(Level::Danger, format!("Encode error: {e}")))
                    }
                }
                busy.set(false);
            });
        })
    };

    let cf_preset = TestGridRequest {
        name: "CF-Nylon Speed x Q".into(),
        ..Default::default()
    };

    let mut metal_preset = TestGridRequest {
        name: "Anodized Speed x kHz".into(),
        x_axis: TestGridAxis::SpeedMmS,
        x_min: 150.0,
        x_max: 900.0,
        cols: 5,
        y_axis: TestGridAxis::Khz,
        y_min: 25.0,
        y_max: 80.0,
        rows: 4,
        ..TestGridRequest::default()
    };
    metal_preset.base_pen.q_us = 10.0;

    let mut cut_preset = TestGridRequest {
        name: "Cardstock Cut Speed x Passes".into(),
        x_axis: TestGridAxis::SpeedMmS,
        x_min: 150.0,
        x_max: 600.0,
        cols: 4,
        y_axis: TestGridAxis::Passes,
        y_min: 1.0,
        y_max: 6.0,
        rows: 4,
        cell_mm: 7.0,
        gap_mm: 2.5,
        contour_only: true,
        ..TestGridRequest::default()
    };
    cut_preset.base_pen.khz = 30.0;
    cut_preset.base_pen.q_us = 12.0;

    let set_num = |f: fn(&mut TestGridRequest, f64)| {
        let req = req.clone();
        Callback::from(move |v: f64| {
            let mut next = (*req).clone();
            f(&mut next, v);
            req.set(next);
        })
    };

    html! {
        <>
            <header class="modal-head">
                <h2>{ "UV Material Test Grid" }</h2>
                <button class="icon-btn" onclick={p.on_close.reform(|_| ())}>{ "×" }</button>
            </header>

            <div class="modal-body">
                <div class="preset-row">
                    <button class="mini-btn" onclick={set_preset(cf_preset)}>{ "CF-Nylon (Speed × Q)" }</button>
                    <button class="mini-btn" onclick={set_preset(metal_preset)}>{ "Metal (Speed × kHz)" }</button>
                    <button class="mini-btn" onclick={set_preset(cut_preset)}>{ "Cut (Speed × Passes)" }</button>
                </div>

                <label class="field-wide">
                    <span>{ "Grid Name" }</span>
                    <TextField
                        value={req.name.clone()}
                        on_live={{
                            let req = req.clone();
                            Callback::from(move |v: String| {
                                let mut next = (*req).clone();
                                next.name = v;
                                req.set(next);
                            })
                        }}
                        on_commit={{
                            let req = req.clone();
                            Callback::from(move |v: String| {
                                let mut next = (*req).clone();
                                next.name = v;
                                req.set(next);
                            })
                        }}
                    />
                </label>

                <div class="modal-grid2">
                    <div class="modal-box">
                        <h3>{ "X Axis (Columns)" }</h3>
                        <label>
                            <span>{ "Parameter" }</span>
                            <select value={axis_index(req.x_axis).to_string()} onchange={{
                                let req = req.clone();
                                Callback::from(move |e: Event| {
                                    let idx = e.target_unchecked_into::<HtmlSelectElement>().value().parse::<usize>().unwrap_or(0);
                                    let axis = axis_from_index(idx);
                                    let (lo, hi) = axis_defaults(axis);
                                    let mut next = (*req).clone();
                                    next.x_axis = axis;
                                    next.x_min = lo;
                                    next.x_max = hi;
                                    req.set(next);
                                })
                            }}>
                                { for AXES.iter().enumerate().map(|(i, a)| html! {
                                    <option value={i.to_string()} selected={*a == req.x_axis}>{ a.label() }</option>
                                }) }
                            </select>
                        </label>
                        <div class="xy-grid">
                            <label><span>{ "Min" }</span><NumberField step="any" decimals={None} value={req.x_min} on_live={set_num(|r, v| r.x_min = v)} on_commit={set_num(|r, v| r.x_min = v)} /></label>
                            <label><span>{ "Max" }</span><NumberField step="any" decimals={None} value={req.x_max} on_live={set_num(|r, v| r.x_max = v)} on_commit={set_num(|r, v| r.x_max = v)} /></label>
                            <label><span>{ "Cols (1–12)" }</span><NumberField min="1" max="12" step="1" decimals={Some(0)} value={f64::from(req.cols)} on_live={set_num(|r, v| r.cols = v.clamp(1.0, 12.0) as u8)} on_commit={set_num(|r, v| r.cols = v.clamp(1.0, 12.0) as u8)} /></label>
                        </div>
                    </div>

                    <div class="modal-box">
                        <h3>{ "Y Axis (Rows)" }</h3>
                        <label>
                            <span>{ "Parameter" }</span>
                            <select value={axis_index(req.y_axis).to_string()} onchange={{
                                let req = req.clone();
                                Callback::from(move |e: Event| {
                                    let idx = e.target_unchecked_into::<HtmlSelectElement>().value().parse::<usize>().unwrap_or(0);
                                    let axis = axis_from_index(idx);
                                    let (lo, hi) = axis_defaults(axis);
                                    let mut next = (*req).clone();
                                    next.y_axis = axis;
                                    next.y_min = lo;
                                    next.y_max = hi;
                                    req.set(next);
                                })
                            }}>
                                { for AXES.iter().enumerate().map(|(i, a)| html! {
                                    <option value={i.to_string()} selected={*a == req.y_axis}>{ a.label() }</option>
                                }) }
                            </select>
                        </label>
                        <div class="xy-grid">
                            <label><span>{ "Min" }</span><NumberField step="any" decimals={None} value={req.y_min} on_live={set_num(|r, v| r.y_min = v)} on_commit={set_num(|r, v| r.y_min = v)} /></label>
                            <label><span>{ "Max" }</span><NumberField step="any" decimals={None} value={req.y_max} on_live={set_num(|r, v| r.y_max = v)} on_commit={set_num(|r, v| r.y_max = v)} /></label>
                            <label><span>{ "Rows (1–12)" }</span><NumberField min="1" max="12" step="1" decimals={Some(0)} value={f64::from(req.rows)} on_live={set_num(|r, v| r.rows = v.clamp(1.0, 12.0) as u8)} on_commit={set_num(|r, v| r.rows = v.clamp(1.0, 12.0) as u8)} /></label>
                        </div>
                    </div>
                </div>

                <div class="xy-grid">
                    <label><span>{ "Cell mm" }</span><NumberField step="0.5" min="2" max="20" decimals={Some(1)} value={req.cell_mm} on_live={set_num(|r, v| r.cell_mm = v.clamp(2.0, 20.0))} on_commit={set_num(|r, v| r.cell_mm = v.clamp(2.0, 20.0))} /></label>
                    <label><span>{ "Gap mm" }</span><NumberField step="0.5" min="0.5" max="10" decimals={Some(1)} value={req.gap_mm} on_live={set_num(|r, v| r.gap_mm = v.clamp(0.5, 10.0))} on_commit={set_num(|r, v| r.gap_mm = v.clamp(0.5, 10.0))} /></label>
                    <label><span>{ "Base Speed" }</span><NumberField step="25" decimals={Some(0)} value={req.base_pen.speed_mm_s} on_live={set_num(|r, v| r.base_pen.speed_mm_s = v)} on_commit={set_num(|r, v| r.base_pen.speed_mm_s = v)} /></label>
                    <label><span>{ "Base kHz" }</span><NumberField step="5" decimals={Some(0)} value={req.base_pen.khz} on_live={set_num(|r, v| r.base_pen.khz = v)} on_commit={set_num(|r, v| r.base_pen.khz = v)} /></label>
                    <label><span>{ "Base Q µs" }</span><NumberField step="1" decimals={Some(1)} value={req.base_pen.q_us} on_live={set_num(|r, v| r.base_pen.q_us = v)} on_commit={set_num(|r, v| r.base_pen.q_us = v)} /></label>
                    <label><span>{ "Fill Pitch mm" }</span><NumberField step="0.01" decimals={Some(3)} value={req.fill.pitch_mm} on_live={set_num(|r, v| r.fill.pitch_mm = v.clamp(0.02, 1.0))} on_commit={set_num(|r, v| r.fill.pitch_mm = v.clamp(0.02, 1.0))} /></label>
                </div>

                <div class="check-row">
                    <label class="check">
                        <input type="checkbox" checked={req.contour_only} onchange={{
                            let req = req.clone();
                            Callback::from(move |e: Event| {
                                let mut next = (*req).clone();
                                next.contour_only = e.target_unchecked_into::<HtmlInputElement>().checked();
                                req.set(next);
                            })
                        }} />
                        <span>{ "Contour/Cut squares only (no hatch fill)" }</span>
                    </label>
                    <label class="check">
                        <input type="checkbox" checked={req.include_labels} onchange={{
                            let req = req.clone();
                            Callback::from(move |e: Event| {
                                let mut next = (*req).clone();
                                next.include_labels = e.target_unchecked_into::<HtmlInputElement>().checked();
                                req.set(next);
                            })
                        }} />
                        <span>{ "Vector axis labels & values" }</span>
                    </label>
                </div>

                <div class={classes!("risk", if fits { "low" } else { "high" })}>
                    {
                        if fits {
                            format!("Estimated footprint: {:.1} × {:.1} mm (fits inside 69 × 69 mm field, {} swatches)", est_w, est_h, usize::from(req.cols) * usize::from(req.rows))
                        } else {
                            format!("⚠ Estimated footprint {:.1} × {:.1} mm exceeds 69 × 69 mm field — reduce cols/rows or cell size", est_w, est_h)
                        }
                    }
                </div>
            </div>

            <footer class="modal-foot">
                <button class="secondary" onclick={p.on_close.reform(|_| ())}>{ "Cancel" }</button>
                <button class="primary" disabled={*busy || !fits} onclick={on_generate}>
                    { if *busy { "Generating…" } else { "Generate Test Matrix" } }
                </button>
            </footer>
        </>
    }
}

#[function_component(ProjectsModal)]
fn projects_modal(p: &SubModalProps) -> Html {
    let list = use_state(Vec::<ProjectSummary>::new);
    let save_name = use_state(|| p.editor.doc.name.clone());
    let loading = use_state(|| true);
    let refresh_seq = use_state(|| 0u32);
    let confirm_overwrite = use_state(|| None::<String>);
    let confirm_load = use_state(|| None::<String>);
    let workspace_non_empty = !p.editor.doc.objects.is_empty();

    {
        let list = list.clone();
        let loading = loading.clone();
        let store = p.state.dispatcher();
        use_effect_with(*refresh_seq, move |_| {
            loading.set(true);
            spawn_local(async move {
                match Request::get(STUDIO_PROJECTS_PATH).send().await {
                    Ok(resp) if resp.ok() => match resp.json::<Vec<ProjectSummary>>().await {
                        Ok(items) => list.set(items),
                        Err(e) => store.dispatch(Change::Say(
                            Level::Danger,
                            format!("Failed to parse projects: {e}"),
                        )),
                    },
                    Ok(resp) => {
                        let msg = resp.text().await.unwrap_or_else(|_| "Failed".into());
                        store.dispatch(Change::Say(Level::Warning, msg));
                    }
                    Err(e) => store.dispatch(Change::Say(
                        Level::Danger,
                        format!("Could not list projects: {e}"),
                    )),
                }
                loading.set(false);
            });
        });
    }

    let trimmed_save = save_name.trim().to_string();
    let will_overwrite = list.iter().any(|pr| pr.name == trimmed_save);
    let awaiting_overwrite = (*confirm_overwrite).as_deref() == Some(trimmed_save.as_str());

    let on_save = {
        let save_name = save_name.clone();
        let refresh_seq = refresh_seq.clone();
        let store = p.state.dispatcher();
        let confirm_overwrite = confirm_overwrite.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let name = save_name.trim().to_string();
            if name.is_empty() {
                return;
            }
            if will_overwrite && (*confirm_overwrite).as_deref() != Some(name.as_str()) {
                confirm_overwrite.set(Some(name));
                return;
            }
            confirm_overwrite.set(None);
            let refresh_seq = refresh_seq.clone();
            let store = store.clone();
            spawn_local(async move {
                let url = format!(
                    "{}/{}",
                    STUDIO_PROJECTS_PATH,
                    js_sys::encode_uri_component(&name)
                );
                match Request::post(&url).send().await {
                    Ok(resp) if resp.ok() => {
                        store.dispatch(Change::Say(Level::Good, format!("Saved project '{name}'")));
                        refresh_seq.set(*refresh_seq + 1);
                    }
                    Ok(resp) => {
                        let msg = resp.text().await.unwrap_or_else(|_| "Save refused".into());
                        store.dispatch(Change::Say(Level::Danger, msg));
                    }
                    Err(e) => {
                        store.dispatch(Change::Say(Level::Danger, format!("Save error: {e}")))
                    }
                }
            });
        })
    };

    html! {
        <>
            <header class="modal-head">
                <h2>{ "Saved Studio Projects" }</h2>
                <button class="icon-btn" onclick={p.on_close.reform(|_| ())}>{ "×" }</button>
            </header>

            <div class="modal-body">
                <form class="save-form" onsubmit={on_save}>
                    <TextField
                        placeholder="Project name (letters, numbers, - _)"
                        value={(*save_name).clone()}
                        blur_on_enter={false}
                        on_live={{
                            let save_name = save_name.clone();
                            let confirm_overwrite = confirm_overwrite.clone();
                            Callback::from(move |v: String| {
                                confirm_overwrite.set(None);
                                save_name.set(v);
                            })
                        }}
                    />
                    <button type="submit" class={classes!("primary", awaiting_overwrite.then_some("danger-btn"))}>
                        { if awaiting_overwrite { "Confirm Overwrite" } else if will_overwrite { "Overwrite…" } else { "Save Current" } }
                    </button>
                </form>

                if *loading {
                    <p class="muted">{ "Loading saved projects…" }</p>
                } else if list.is_empty() {
                    <p class="muted">{ "No saved projects yet. Save the current workspace above to reuse layouts anytime." }</p>
                } else {
                    <ul class="project-list">
                        { for list.iter().map(|proj| {
                            let name_load = proj.name.clone();
                            let name_del = proj.name.clone();
                            let awaiting_load = (*confirm_load).as_deref() == Some(proj.name.as_str());
                            let editor = p.editor.clone();
                            let store_load = p.state.dispatcher();
                            let conn = p.state.connection;
                            let on_close = p.on_close.clone();
                            let confirm_load_cb = confirm_load.clone();
                            let on_load = Callback::from(move |_| {
                                let name = name_load.clone();
                                if workspace_non_empty && (*confirm_load_cb).as_deref() != Some(name.as_str()) {
                                    confirm_load_cb.set(Some(name));
                                    return;
                                }
                                confirm_load_cb.set(None);
                                let editor = editor.clone();
                                let store = store_load.clone();
                                let on_close = on_close.clone();
                                spawn_local(async move {
                                    let url = format!("{}/{}/load", STUDIO_PROJECTS_PATH, js_sys::encode_uri_component(&name));
                                    match Request::post(&url).send().await {
                                        Ok(resp) if resp.ok() => match resp.json::<Document>().await {
                                            Ok(doc) => {
                                                store.dispatch(Change::LocalDoc(doc.clone()));
                                                editor.dispatch(EditorAction::SyncFromServer { doc, connection: conn });
                                                editor.dispatch(EditorAction::Select(Vec::new()));
                                                store.dispatch(Change::Say(Level::Good, format!("Loaded project '{name}'")));
                                                on_close.emit(());
                                            }
                                            Err(e) => store.dispatch(Change::Say(Level::Danger, format!("Bad project: {e}"))),
                                        },
                                        Ok(resp) => {
                                            let msg = resp.text().await.unwrap_or_else(|_| "Load failed".into());
                                            store.dispatch(Change::Say(Level::Danger, msg));
                                        }
                                        Err(e) => store.dispatch(Change::Say(Level::Danger, format!("Load error: {e}"))),
                                    }
                                });
                            });

                            let store_del = p.state.dispatcher();
                            let refresh_seq = refresh_seq.clone();
                            let on_del = Callback::from(move |_| {
                                let name = name_del.clone();
                                let store = store_del.clone();
                                let refresh_seq = refresh_seq.clone();
                                spawn_local(async move {
                                    let url = format!("{}/{}", STUDIO_PROJECTS_PATH, js_sys::encode_uri_component(&name));
                                    match Request::delete(&url).send().await {
                                        Ok(resp) if resp.ok() => {
                                            store.dispatch(Change::Say(Level::Info, format!("Deleted '{name}'")));
                                            refresh_seq.set(*refresh_seq + 1);
                                        }
                                        Ok(resp) => {
                                            let msg = resp.text().await.unwrap_or_else(|_| "Delete failed".into());
                                            store.dispatch(Change::Say(Level::Danger, msg));
                                        }
                                        Err(e) => store.dispatch(Change::Say(Level::Danger, format!("Delete error: {e}"))),
                                    }
                                });
                            });

                            html! {
                                <li key={proj.name.clone()} class="project-row">
                                    <div class="proj-meta">
                                        <strong>{ &proj.name }</strong>
                                        <span>{ format!("{} objects · {}", proj.objects, format_unix_s(proj.modified_unix_s)) }</span>
                                    </div>
                                    <div class="proj-actions">
                                        <button class={classes!("mini-btn", awaiting_load.then_some("danger-btn"))} onclick={on_load}>
                                            { if awaiting_load { "Replace?" } else { "Load" } }
                                        </button>
                                        <button class="mini-btn danger-btn" onclick={on_del}>{ "Del" }</button>
                                    </div>
                                </li>
                            }
                        }) }
                    </ul>
                }
            </div>

            <footer class="modal-foot">
                <button class="secondary" onclick={p.on_close.reform(|_| ())}>{ "Close" }</button>
            </footer>
        </>
    }
}

#[derive(Properties, PartialEq)]
struct HistoryProps {
    on_close: Callback<()>,
}

#[function_component(HistoryModal)]
fn history_modal(p: &HistoryProps) -> Html {
    let entries = use_state(Vec::<RunRecord>::new);
    let loading = use_state(|| true);
    let error = use_state(|| None::<String>);

    {
        let entries = entries.clone();
        let loading = loading.clone();
        let error = error.clone();
        use_effect_with((), move |()| {
            spawn_local(async move {
                match Request::get(STUDIO_HISTORY_PATH).send().await {
                    Ok(resp) if resp.ok() => match resp.json::<Vec<RunRecord>>().await {
                        Ok(list) => entries.set(list),
                        Err(e) => error.set(Some(format!("Parse error: {e}"))),
                    },
                    Ok(resp) => {
                        error.set(Some(resp.text().await.unwrap_or_else(|_| "Failed".into())))
                    }
                    Err(e) => error.set(Some(format!("Network error: {e}"))),
                }
                loading.set(false);
            });
        });
    }

    html! {
        <>
            <header class="modal-head">
                <h2>{ "Shop Run History" }</h2>
                <button class="icon-btn" onclick={p.on_close.reform(|_| ())}>{ "×" }</button>
            </header>

            <div class="modal-body">
                if *loading {
                    <p class="muted">{ "Loading run log…" }</p>
                } else if let Some(err) = (*error).as_ref() {
                    <div class="risk high">{ err }</div>
                } else if entries.is_empty() {
                    <p class="muted">{ "No Studio laser runs recorded yet." }</p>
                } else {
                    <ul class="history-list">
                        { for entries.iter().enumerate().map(|(i, rec)| {
                            let badge_cls = match rec.outcome.as_str() {
                                "completed" => "good",
                                "stopped" => "warn",
                                _ => "bad",
                            };
                            html! {
                                <li key={i} class="history-row">
                                    <div class="hist-top">
                                        <span class={classes!("hist-badge", badge_cls)}>{ rec.outcome.to_uppercase() }</span>
                                        <strong>{ format!("{} (v{})", rec.doc_name, rec.doc_version) }</strong>
                                        <span class="hist-time">{ format_unix_s(rec.timestamp_unix_s) }</span>
                                    </div>
                                    <div class="hist-stats">
                                        { format!("{} passes · {} strokes · {} polylines · {:.1}s", rec.passes, rec.strokes, rec.polylines, rec.elapsed_seconds) }
                                    </div>
                                    if let Some(detail) = &rec.detail {
                                        <div class="hist-detail">{ detail }</div>
                                    }
                                </li>
                            }
                        }) }
                    </ul>
                }
            </div>

            <footer class="modal-foot">
                <button class="secondary" onclick={p.on_close.reform(|_| ())}>{ "Close" }</button>
            </footer>
        </>
    }
}

#[derive(Properties, PartialEq)]
struct StarSplashModalProps {
    on_close: Callback<()>,
    state: UseReducerHandle<State>,
    cfg: UseStateHandle<StarSplashConfig>,
    busy: UseStateHandle<bool>,
    star_active: UseStateHandle<bool>,
}

#[function_component(StarSplashModal)]
fn star_splash_modal(p: &StarSplashModalProps) -> Html {
    let cfg = &p.cfg;
    let presets: Vec<MaterialPreset> = MaterialPreset::builtins()
        .into_iter()
        .filter(|pr| !matches!(pr.op.kind, OpKind::Raster(_)))
        .collect();

    let live = p.state.live.as_ref();
    let calibrated = live.is_some_and(|l| l.calibration == Calibration::Done);
    let door_open = live.is_some_and(|l| l.machine.door_open);
    let connected = live.is_some_and(|l| l.machine.connected);

    let set_num = |f: fn(&mut StarSplashConfig, f64)| {
        let cfg = cfg.clone();
        Callback::from(move |v: f64| {
            let mut next = (*cfg).clone();
            f(&mut next, v);
            cfg.set(next);
        })
    };

    let apply_density = |stars: usize, dots: usize, w: f64, h: f64| {
        let cfg = cfg.clone();
        Callback::from(move |_| {
            let mut next = (*cfg).clone();
            next.star_count = stars;
            next.dot_count = dots;
            next.width_mm = w;
            next.height_mm = h;
            cfg.set(next);
        })
    };

    let trigger_roll = |arm: bool| {
        let cfg = cfg.clone();
        let store = p.state.dispatcher();
        let busy = p.busy.clone();
        let star_active = p.star_active.clone();
        let on_close = p.on_close.clone();
        Callback::from(move |_| {
            roll_star_splash(
                (*cfg).clone(),
                arm,
                store.clone(),
                busy.clone(),
                star_active.clone(),
                Some(on_close.clone()),
            );
        })
    };

    let fits = cfg.width_mm <= FIELD_HALF_MM * 2.0 && cfg.height_mm <= FIELD_HALF_MM * 2.0;

    html! {
        <>
            <header class="modal-head">
                <h2>{ "★ Random Star Splash" }</h2>
                <button class="icon-btn" onclick={p.on_close.reform(|_| ())}>{ "×" }</button>
            </header>

            <div class="modal-body">
                <div class="preset-row">
                    <button class="mini-btn" onclick={apply_density(18, 24, 56.0, 56.0)}>{ "Sparse (18★ / 24·)" }</button>
                    <button class="mini-btn" onclick={apply_density(36, 48, 56.0, 56.0)}>{ "Classic (36★ / 48·)" }</button>
                    <button class="mini-btn" onclick={apply_density(60, 80, 56.0, 56.0)}>{ "Dense (60★ / 80·)" }</button>
                    <button class="mini-btn" onclick={apply_density(48, 64, 64.0, 64.0)}>{ "Full Bed (64×64)" }</button>
                </div>

                <div class="modal-grid2">
                    <div class="modal-box">
                        <h3>{ "Starfield Pattern" }</h3>
                        <div class="xy-grid">
                            <label>
                                <span>{ "Stars (★)" }</span>
                                <NumberField
                                    min="0" max="400" step="1" decimals={Some(0)}
                                    value={cfg.star_count as f64}
                                    on_live={set_num(|c, v| c.star_count = v.clamp(0.0, 400.0) as usize)}
                                    on_commit={set_num(|c, v| c.star_count = v.clamp(0.0, 400.0) as usize)}
                                />
                            </label>
                            <label>
                                <span>{ "Dots (·)" }</span>
                                <NumberField
                                    min="0" max="600" step="1" decimals={Some(0)}
                                    value={cfg.dot_count as f64}
                                    on_live={set_num(|c, v| c.dot_count = v.clamp(0.0, 600.0) as usize)}
                                    on_commit={set_num(|c, v| c.dot_count = v.clamp(0.0, 600.0) as usize)}
                                />
                            </label>
                            <label>
                                <span>{ "Min ★ mm" }</span>
                                <NumberField
                                    min="0.3" max="12" step="0.1" decimals={Some(1)}
                                    value={cfg.min_star_mm}
                                    on_live={set_num(|c, v| c.min_star_mm = v.clamp(0.3, 12.0))}
                                    on_commit={set_num(|c, v| c.min_star_mm = v.clamp(0.3, 12.0))}
                                />
                            </label>
                            <label>
                                <span>{ "Max ★ mm" }</span>
                                <NumberField
                                    min="0.4" max="14" step="0.1" decimals={Some(1)}
                                    value={cfg.max_star_mm}
                                    on_live={set_num(|c, v| c.max_star_mm = v.clamp(0.4, 14.0))}
                                    on_commit={set_num(|c, v| c.max_star_mm = v.clamp(0.4, 14.0))}
                                />
                            </label>
                            <label>
                                <span>{ "Min Gap mm" }</span>
                                <NumberField
                                    min="0" max="10" step="0.1" decimals={Some(1)}
                                    value={cfg.min_gap_mm}
                                    on_live={set_num(|c, v| c.min_gap_mm = v.clamp(0.0, 10.0))}
                                    on_commit={set_num(|c, v| c.min_gap_mm = v.clamp(0.0, 10.0))}
                                />
                            </label>
                            <label>
                                <span>{ "Margin mm" }</span>
                                <NumberField
                                    min="0" max="20" step="0.5" decimals={Some(1)}
                                    value={cfg.margin_mm}
                                    on_live={set_num(|c, v| c.margin_mm = v.clamp(0.0, 20.0))}
                                    on_commit={set_num(|c, v| c.margin_mm = v.clamp(0.0, 20.0))}
                                />
                            </label>
                        </div>
                    </div>

                    <div class="modal-box">
                        <h3>{ "Area, Position & Material" }</h3>
                        <label>
                            <span>{ "Material Preset" }</span>
                            <select value={cfg.preset.clone()} onchange={{
                                let cfg = cfg.clone();
                                Callback::from(move |e: Event| {
                                    let val = e.target_unchecked_into::<HtmlSelectElement>().value();
                                    let mut next = (*cfg).clone();
                                    next.preset = val;
                                    cfg.set(next);
                                })
                            }}>
                                { for presets.iter().map(|pr| {
                                    let tag = if pr.verified { "✓" } else { "·" };
                                    html! {
                                        <option value={pr.id.clone()} selected={pr.id == cfg.preset}>
                                            { format!("{tag} {} — {}", pr.material, pr.name) }
                                        </option>
                                    }
                                }) }
                            </select>
                        </label>
                        <div class="xy-grid">
                            <label>
                                <span>{ "Width mm" }</span>
                                <NumberField
                                    min="6" max="69" step="1" decimals={Some(1)}
                                    value={cfg.width_mm}
                                    on_live={set_num(|c, v| c.width_mm = v.clamp(6.0, FIELD_HALF_MM * 2.0))}
                                    on_commit={set_num(|c, v| c.width_mm = v.clamp(6.0, FIELD_HALF_MM * 2.0))}
                                />
                            </label>
                            <label>
                                <span>{ "Height mm" }</span>
                                <NumberField
                                    min="6" max="69" step="1" decimals={Some(1)}
                                    value={cfg.height_mm}
                                    on_live={set_num(|c, v| c.height_mm = v.clamp(6.0, FIELD_HALF_MM * 2.0))}
                                    on_commit={set_num(|c, v| c.height_mm = v.clamp(6.0, FIELD_HALF_MM * 2.0))}
                                />
                            </label>
                            <label>
                                <span>{ "Offset X mm" }</span>
                                <NumberField
                                    min="-30" max="30" step="0.5" decimals={Some(1)}
                                    value={cfg.tx_mm}
                                    on_live={set_num(|c, v| c.tx_mm = v.clamp(-30.0, 30.0))}
                                    on_commit={set_num(|c, v| c.tx_mm = v.clamp(-30.0, 30.0))}
                                />
                            </label>
                            <label>
                                <span>{ "Offset Y mm" }</span>
                                <NumberField
                                    min="-30" max="30" step="0.5" decimals={Some(1)}
                                    value={cfg.ty_mm}
                                    on_live={set_num(|c, v| c.ty_mm = v.clamp(-30.0, 30.0))}
                                    on_commit={set_num(|c, v| c.ty_mm = v.clamp(-30.0, 30.0))}
                                />
                            </label>
                            <label>
                                <span>{ "Rotate °" }</span>
                                <NumberField
                                    min="-180" max="180" step="1" decimals={Some(1)}
                                    value={cfg.rotation_deg}
                                    on_live={set_num(|c, v| c.rotation_deg = v.clamp(-180.0, 180.0))}
                                    on_commit={set_num(|c, v| c.rotation_deg = v.clamp(-180.0, 180.0))}
                                />
                            </label>
                        </div>
                    </div>
                </div>

                <div class="modal-box">
                    <h3>{ "Pedal Trigger Loop" }</h3>
                    <label class="check">
                        <input type="checkbox" checked={cfg.replace} onchange={{
                            let cfg = cfg.clone();
                            Callback::from(move |e: Event| {
                                let mut next = (*cfg).clone();
                                next.replace = e.target_unchecked_into::<HtmlInputElement>().checked();
                                cfg.set(next);
                            })
                        }} />
                        <span>{ "Replace current bed artwork on each roll" }</span>
                    </label>
                    <label class="check">
                        <input type="checkbox" checked={cfg.auto_reroll} onchange={{
                            let cfg = cfg.clone();
                            Callback::from(move |e: Event| {
                                let mut next = (*cfg).clone();
                                next.auto_reroll = e.target_unchecked_into::<HtmlInputElement>().checked();
                                if !next.auto_reroll {
                                    next.auto_rearm = false;
                                }
                                cfg.set(next);
                            })
                        }} />
                        <span>{ "Auto re-roll fresh random stars right after each pedal mark completes" }</span>
                    </label>
                    <label class="check">
                        <input
                            type="checkbox"
                            disabled={!cfg.auto_reroll}
                            checked={cfg.auto_reroll && cfg.auto_rearm}
                            onchange={{
                                let cfg = cfg.clone();
                                Callback::from(move |e: Event| {
                                    let mut next = (*cfg).clone();
                                    next.auto_rearm = e.target_unchecked_into::<HtmlInputElement>().checked();
                                    cfg.set(next);
                                })
                            }}
                        />
                        <span>{ "Auto re-arm foot pedal after each re-roll (swap part → pull pedal; never re-arms on Stop/Fault)" }</span>
                    </label>
                    if !calibrated {
                        <label class="check">
                            <input type="checkbox" checked={cfg.ignore_calibration} onchange={{
                                let cfg = cfg.clone();
                                Callback::from(move |e: Event| {
                                    let mut next = (*cfg).clone();
                                    next.ignore_calibration = e.target_unchecked_into::<HtmlInputElement>().checked();
                                    cfg.set(next);
                                })
                            }} />
                            <span>{ "Bypass camera calibration when arming (check alignment with red pointer Frame)" }</span>
                        </label>
                    }
                    if door_open {
                        <label class="check">
                            <input type="checkbox" checked={cfg.ignore_door} onchange={{
                                let cfg = cfg.clone();
                                Callback::from(move |e: Event| {
                                    let mut next = (*cfg).clone();
                                    next.ignore_door = e.target_unchecked_into::<HtmlInputElement>().checked();
                                    cfg.set(next);
                                })
                            }} />
                            <span>{ "Override open door interlock (355 nm UV eyewear required)" }</span>
                        </label>
                    }
                </div>

                <div class={classes!("risk", if fits { "low" } else { "elevated" })}>
                    {
                        format!(
                            "Tip: Use the toolbar \"↻ Roll\" button anytime to shuffle a fresh random splash in 1 click. {}",
                            if cfg.auto_reroll && cfg.auto_rearm {
                                "Pedal loop: Mark → Auto re-roll → Auto re-arm."
                            } else if cfg.auto_reroll {
                                "Pedal loop: Mark → Auto re-roll (click Arm when next part is seated)."
                            } else {
                                "Manual mode: click ↻ Roll whenever you want a new random pattern."
                            }
                        )
                    }
                </div>
            </div>

            <footer class="modal-foot">
                <a
                    class="tool-btn pro-btn modal-foot-spacer"
                    href={SCRIPT_PREVIEW_PATH}
                    target="_blank"
                    rel="noopener"
                    title="Open dedicated live next-pedal preview page in a new tab"
                >{ "Preview ↗" }</a>
                <button class="secondary" onclick={p.on_close.reform(|_| ())}>{ "Close" }</button>
                <button class="secondary" disabled={*p.busy} onclick={trigger_roll(false)}>
                    { if *p.busy { "Rolling…" } else { "Roll ★" } }
                </button>
                <button
                    class="primary"
                    disabled={*p.busy || !connected}
                    onclick={trigger_roll(true)}
                    title={if connected { "Generate fresh random stars and arm foot pedal" } else { "Laser offline" }}
                >
                    { if *p.busy { "Rolling…" } else { "Roll & Arm ★" } }
                </button>
            </footer>
        </>
    }
}
