//! Right Figma-style Inspector + Machine Preflight / Red-Pointer Frame / Arm / Simulator dock.

use crate::editor::{on_act, resolved_or_default, AlignKind, EditorAction, EditorState, FrameMode};
use crate::fields::{ColorField, NumberField, TextAreaField, TextField};
use crate::link::State;
use shared::{
    BedOrientation, ClientMsg, ColorRule, ContourParams, CutParams, DitherMode, FillParams,
    LaserOp, MaterialPreset, ObjectKind, OpBinding, OpKind, PenValidation, Phase, PrimitiveShape,
    RasterParams, Rgba, ThermalRisk,
};
use wasm_bindgen::JsCast;
use web_sys::{HtmlInputElement, HtmlSelectElement};
use yew::prelude::*;

#[derive(Properties, PartialEq)]
pub struct Props {
    pub state: UseReducerHandle<State>,
    pub editor: UseReducerHandle<EditorState>,
    pub send: Callback<ClientMsg>,
}

fn select_str(e: &Event) -> String {
    e.target()
        .and_then(|t| t.dyn_into::<HtmlSelectElement>().ok())
        .map_or_default(|s| s.value())
}

fn checked_val(e: &Event) -> bool {
    e.target()
        .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
        .is_some_and(|i| i.checked())
}

#[derive(Properties, PartialEq)]
struct OpEditorProps {
    op: LaserOp,
    on_change: Callback<LaserOp>,
}

/// Reusable laser operation & material preset inspector (shared by objects and color rules).
#[function_component(OpEditor)]
fn op_editor(p: &OpEditorProps) -> Html {
    let show_advanced = use_state(|| false);
    let op = p.op;
    let pen = op.pen;
    let presets = MaterialPreset::builtins();
    let validation = pen.validate();

    let emit = |next: LaserOp| {
        let cb = p.on_change.clone();
        Callback::from(move |_: MouseEvent| cb.emit(next))
    };

    let on_preset = {
        let cb = p.on_change.clone();
        let presets = presets.clone();
        Callback::from(move |e: Event| {
            let id = select_str(&e);
            if let Some(found) = presets.iter().find(|pr| pr.id == id) {
                cb.emit(found.op);
            }
        })
    };

    let set_kind = |kind: OpKind| {
        let mut next = op;
        next.enabled = !matches!(kind, OpKind::Reference);
        next.kind = kind;
        if matches!(kind, OpKind::Contour(_) | OpKind::Cut(_)) {
            next.pen.continuous_polylines = true;
        }
        emit(next)
    };

    let pen_input = |label: &'static str,
                     val: f64,
                     step: &'static str,
                     min: &'static str,
                     max: &'static str,
                     apply: fn(&mut LaserOp, f64)| {
        let cb = p.on_change.clone();
        html! {
            <label class="num-field">
                <span>{ label }</span>
                <NumberField
                    step={step}
                    min={min}
                    max={max}
                    decimals={Some(2)}
                    trim_zeros={true}
                    value={val}
                    on_commit={Callback::from(move |v: f64| {
                        let mut next = op;
                        apply(&mut next, v);
                        cb.emit(next);
                    })}
                />
            </label>
        }
    };

    let kind_specific = match op.kind {
        OpKind::Fill(fp) => {
            let cb1 = p.on_change.clone();
            let cb2 = p.on_change.clone();
            let cb3 = p.on_change.clone();
            let cb4 = p.on_change.clone();
            let cb5 = p.on_change.clone();
            let cb6 = p.on_change.clone();
            let cb7 = p.on_change.clone();
            html! {
                <div key="fill" class="param-grid">
                    <label class="num-field">
                        <span>{ "Pitch mm" }</span>
                        <NumberField step="0.01" min="0.02" max="2.0" decimals={Some(3)} value={fp.pitch_mm}
                            on_commit={Callback::from(move |v: f64| {
                                let mut n = op;
                                n.kind = OpKind::Fill(FillParams { pitch_mm: v.clamp(0.02, 2.0), ..fp });
                                cb1.emit(n);
                            })} />
                    </label>
                    <label class="num-field">
                        <span>{ "Angle °" }</span>
                        <NumberField step="5" min="0" max="180" decimals={Some(1)} value={fp.angle_deg}
                            on_commit={Callback::from(move |v: f64| {
                                let mut n = op;
                                n.kind = OpKind::Fill(FillParams { angle_deg: v.rem_euclid(180.0), ..fp });
                                cb2.emit(n);
                            })} />
                    </label>
                    <label class="num-field">
                        <span>{ "Inset mm" }</span>
                        <NumberField step="0.02" min="0" max="2.0" decimals={Some(2)} value={fp.inset_mm}
                            on_commit={Callback::from(move |v: f64| {
                                let mut n = op;
                                n.kind = OpKind::Fill(FillParams { inset_mm: v.clamp(0.0, 2.0), ..fp });
                                cb3.emit(n);
                            })} />
                    </label>
                    <label class="check-field">
                        <input type="checkbox" checked={fp.bidirectional} onchange={Callback::from(move |e: Event| {
                            let mut n = op;
                            n.kind = OpKind::Fill(FillParams { bidirectional: checked_val(&e), ..fp });
                            cb4.emit(n);
                        })} />
                        <span>{ "Bidirectional" }</span>
                    </label>
                    <label class="check-field">
                        <input type="checkbox" checked={fp.cross_hatch} onchange={Callback::from(move |e: Event| {
                            let mut n = op;
                            n.kind = OpKind::Fill(FillParams { cross_hatch: checked_val(&e), ..fp });
                            cb5.emit(n);
                        })} />
                        <span>{ "Cross-hatch" }</span>
                    </label>
                    if fp.cross_hatch {
                        <label class="num-field">
                            <span>{ "Cross °" }</span>
                            <NumberField step="5" min="0" max="180" decimals={Some(1)} value={fp.cross_angle_deg}
                                on_commit={Callback::from(move |v: f64| {
                                    let mut n = op;
                                    n.kind = OpKind::Fill(FillParams { cross_angle_deg: v.rem_euclid(180.0), ..fp });
                                    cb6.emit(n);
                                })} />
                        </label>
                    }
                    <label class="check-field">
                        <input type="checkbox" checked={fp.outline_pass} onchange={Callback::from(move |e: Event| {
                            let mut n = op;
                            n.kind = OpKind::Fill(FillParams { outline_pass: checked_val(&e), ..fp });
                            cb7.emit(n);
                        })} />
                        <span>{ "Crisp border outline" }</span>
                    </label>
                </div>
            }
        }
        OpKind::Contour(cp) => {
            let cb1 = p.on_change.clone();
            let cb2 = p.on_change.clone();
            let cb3 = p.on_change.clone();
            html! {
                <div key="contour" class="param-grid">
                    <label class="num-field">
                        <span>{ "Kerf mm" }</span>
                        <NumberField step="0.01" min="-1.0" max="1.0" decimals={Some(3)} value={cp.kerf_offset_mm}
                            on_commit={Callback::from(move |v: f64| {
                                let mut n = op;
                                n.kind = OpKind::Contour(ContourParams { kerf_offset_mm: v.clamp(-1.0, 1.0), ..cp });
                                cb1.emit(n);
                            })} />
                    </label>
                    <label class="check-field">
                        <input type="checkbox" checked={cp.inner_first} onchange={Callback::from(move |e: Event| {
                            let mut n = op;
                            n.kind = OpKind::Contour(ContourParams { inner_first: checked_val(&e), ..cp });
                            cb2.emit(n);
                        })} />
                        <span>{ "Inner contours first" }</span>
                    </label>
                    <label class="check-field">
                        <input type="checkbox" checked={op.pen.continuous_polylines} onchange={Callback::from(move |e: Event| {
                            let mut n = op;
                            n.pen.continuous_polylines = checked_val(&e);
                            cb3.emit(n);
                        })} />
                        <span>{ "Chained smooth curves" }</span>
                    </label>
                </div>
            }
        }
        OpKind::Cut(cut) => {
            let cb1 = p.on_change.clone();
            let cb2 = p.on_change.clone();
            let cb3 = p.on_change.clone();
            let cb4 = p.on_change.clone();
            let cb5 = p.on_change.clone();
            let cb6 = p.on_change.clone();
            let cb7 = p.on_change.clone();
            let cb8 = p.on_change.clone();
            let z_active = cut.z_step_mm > 0.0 && cut.z_steps > 1;
            let z_total_drop = if z_active {
                cut.z_step_mm * f64::from(cut.z_steps - 1)
            } else {
                0.0
            };
            html! {
                <div key="cut" class="param-grid">
                    <label class="num-field">
                        <span>{ "Kerf mm" }</span>
                        <NumberField step="0.01" min="-1.0" max="1.0" decimals={Some(3)} value={cut.kerf_offset_mm}
                            on_commit={Callback::from(move |v: f64| {
                                let mut n = op;
                                n.kind = OpKind::Cut(CutParams { kerf_offset_mm: v.clamp(-1.0, 1.0), ..cut });
                                cb1.emit(n);
                            })} />
                    </label>
                    <label class="num-field">
                        <span>{ "Tabs #" }</span>
                        <NumberField step="1" min="0" max="12" decimals={Some(0)} value={f64::from(cut.tab_count)}
                            on_commit={Callback::from(move |v: f64| {
                                let mut n = op;
                                n.kind = OpKind::Cut(CutParams { tab_count: v.round().clamp(0.0, 12.0) as u8, ..cut });
                                cb2.emit(n);
                            })} />
                    </label>
                    <label class="num-field">
                        <span>{ "Tab mm" }</span>
                        <NumberField step="0.2" min="0.2" max="5.0" decimals={Some(2)} value={cut.tab_width_mm}
                            on_commit={Callback::from(move |v: f64| {
                                let mut n = op;
                                n.kind = OpKind::Cut(CutParams { tab_width_mm: v.clamp(0.2, 5.0), ..cut });
                                cb3.emit(n);
                            })} />
                    </label>
                    <label class="num-field">
                        <span>{ "Cooldown ms" }</span>
                        <NumberField step="50" min="0" max="5000" decimals={Some(0)} value={f64::from(cut.cooldown_ms)}
                            on_commit={Callback::from(move |v: f64| {
                                let mut n = op;
                                n.kind = OpKind::Cut(CutParams { cooldown_ms: v.round().clamp(0.0, 5000.0) as u32, ..cut });
                                cb4.emit(n);
                            })} />
                    </label>
                    <label class="num-field">
                        <span>{ "Z Cuts (N)" }</span>
                        <NumberField step="1" min="1" max="50" decimals={Some(0)} value={f64::from(cut.z_steps.max(1))}
                            on_commit={Callback::from(move |v: f64| {
                                let mut n = op;
                                n.kind = OpKind::Cut(CutParams { z_steps: v.round().clamp(1.0, 50.0) as u8, ..cut });
                                cb7.emit(n);
                            })} />
                    </label>
                    <label class="num-field">
                        <span>{ "Z Step ↓ mm" }</span>
                        <NumberField step="0.05" min="0.0" max="5.0" decimals={Some(2)} value={cut.z_step_mm}
                            on_commit={Callback::from(move |v: f64| {
                                let step = v.clamp(0.0, 5.0);
                                let z_steps = if step > 0.0 && cut.z_steps <= 1 { 2 } else { cut.z_steps.max(1) };
                                let mut n = op;
                                n.kind = OpKind::Cut(CutParams { z_step_mm: step, z_steps, ..cut });
                                cb8.emit(n);
                            })} />
                    </label>
                    { if z_active {
                        if z_total_drop > 25.0 {
                            html! {
                                <div class="pen-status invalid" style="grid-column: span 2">
                                    { format!("Total Z drop −{z_total_drop:.2} mm exceeds 25.0 mm safety limit") }
                                </div>
                            }
                        } else {
                            html! {
                                <div class="pen-status untested" style="grid-column: span 2">
                                    { format!("↓ {} cuts · −{:.2} mm/step (−{z_total_drop:.2} mm total), returns to work surface", cut.z_steps, cut.z_step_mm) }
                                </div>
                            }
                        }
                    } else {
                        html! {}
                    } }
                    <label class="check-field">
                        <input type="checkbox" checked={cut.inner_first} onchange={Callback::from(move |e: Event| {
                            let mut n = op;
                            n.kind = OpKind::Cut(CutParams { inner_first: checked_val(&e), ..cut });
                            cb5.emit(n);
                        })} />
                        <span>{ "Inner holes before outer cut" }</span>
                    </label>
                    <label class="check-field">
                        <input type="checkbox" checked={op.pen.continuous_polylines} onchange={Callback::from(move |e: Event| {
                            let mut n = op;
                            n.pen.continuous_polylines = checked_val(&e);
                            cb6.emit(n);
                        })} />
                        <span>{ "Chained smooth cuts" }</span>
                    </label>
                </div>
            }
        }
        OpKind::Raster(rp) => {
            let cb1 = p.on_change.clone();
            let cb2 = p.on_change.clone();
            let cb3 = p.on_change.clone();
            let cb4 = p.on_change.clone();
            let cb5 = p.on_change.clone();
            let cb6 = p.on_change.clone();
            let dither_val = match rp.dither {
                DitherMode::FloydSteinberg => "floyd",
                DitherMode::Atkinson => "atkinson",
                DitherMode::Bayer4x4 => "bayer",
                DitherMode::Threshold => "threshold",
                DitherMode::GrayscaleLevels => "gray",
            };
            html! {
                <div key="raster" class="param-grid">
                    <label class="num-field">
                        <span>{ "DPI" }</span>
                        <NumberField step="10" min="50" max="600" decimals={Some(0)} value={rp.dpi}
                            on_commit={Callback::from(move |v: f64| {
                                let mut n = op;
                                n.kind = OpKind::Raster(RasterParams { dpi: v.clamp(50.0, 600.0), ..rp });
                                cb1.emit(n);
                            })} />
                    </label>
                    <label class="num-field">
                        <span>{ "Dither" }</span>
                        <select value={dither_val} onchange={Callback::from(move |e: Event| {
                            let dither = match select_str(&e).as_str() {
                                "atkinson" => DitherMode::Atkinson,
                                "bayer" => DitherMode::Bayer4x4,
                                "threshold" => DitherMode::Threshold,
                                "gray" => DitherMode::GrayscaleLevels,
                                _ => DitherMode::FloydSteinberg,
                            };
                            let mut n = op;
                            n.kind = OpKind::Raster(RasterParams { dither, ..rp });
                            cb2.emit(n);
                        })}>
                            <option value="floyd" selected={rp.dither == DitherMode::FloydSteinberg}>{ "Floyd-Steinberg" }</option>
                            <option value="atkinson" selected={rp.dither == DitherMode::Atkinson}>{ "Atkinson" }</option>
                            <option value="bayer" selected={rp.dither == DitherMode::Bayer4x4}>{ "Bayer 4×4" }</option>
                            <option value="threshold" selected={rp.dither == DitherMode::Threshold}>{ "Threshold" }</option>
                            <option value="gray" selected={rp.dither == DitherMode::GrayscaleLevels}>{ "Grayscale Speed" }</option>
                        </select>
                    </label>
                    <label class="num-field">
                        <span>{ "Bright" }</span>
                        <NumberField step="0.1" min="-1" max="1" decimals={Some(1)} value={f64::from(rp.brightness)}
                            on_commit={Callback::from(move |v: f64| {
                                let mut n = op;
                                n.kind = OpKind::Raster(RasterParams { brightness: (v as f32).clamp(-1.0, 1.0), ..rp });
                                cb3.emit(n);
                            })} />
                    </label>
                    <label class="num-field">
                        <span>{ "Contrast" }</span>
                        <NumberField step="0.1" min="-1" max="1" decimals={Some(1)} value={f64::from(rp.contrast)}
                            on_commit={Callback::from(move |v: f64| {
                                let mut n = op;
                                n.kind = OpKind::Raster(RasterParams { contrast: (v as f32).clamp(-1.0, 1.0), ..rp });
                                cb4.emit(n);
                            })} />
                    </label>
                    <label class="check-field">
                        <input type="checkbox" checked={rp.invert} onchange={Callback::from(move |e: Event| {
                            let mut n = op;
                            n.kind = OpKind::Raster(RasterParams { invert: checked_val(&e), ..rp });
                            cb5.emit(n);
                        })} />
                        <span>{ "Invert tones" }</span>
                    </label>
                    <label class="check-field">
                        <input type="checkbox" checked={rp.bidirectional} onchange={Callback::from(move |e: Event| {
                            let mut n = op;
                            n.kind = OpKind::Raster(RasterParams { bidirectional: checked_val(&e), ..rp });
                            cb6.emit(n);
                        })} />
                        <span>{ "Bidirectional scan" }</span>
                    </label>
                </div>
            }
        }
        OpKind::Reference => html! {
            <p class="hint">{ "Visual alignment guide only — never fires the laser." }</p>
        },
    };

    let cb_en = p.on_change.clone();
    let cb_passes = p.on_change.clone();
    let cb_jdelay = p.on_change.clone();
    let cb_mdelay = p.on_change.clone();
    let cb_cdelay = p.on_change.clone();

    html! {
        <div class="op-editor">
            <label class="preset-picker">
                <span>{ "Material Preset" }</span>
                <select onchange={on_preset}>
                    <option value="">{ "Apply preset…" }</option>
                    { for presets.iter().map(|pr| html! {
                        <option value={pr.id.clone()}>
                            { format!("{} {} · {}", if pr.verified { "✓" } else { "⚠" }, pr.material, pr.name) }
                        </option>
                    }) }
                </select>
            </label>

            <div class="seg-tabs">
                <button class={classes!(matches!(op.kind, OpKind::Fill(_)).then_some("active"))}
                    onclick={set_kind(OpKind::Fill(match op.kind { OpKind::Fill(f) => f, _ => FillParams::default() }))}>
                    { "Fill" }
                </button>
                <button class={classes!(matches!(op.kind, OpKind::Contour(_)).then_some("active"))}
                    onclick={set_kind(OpKind::Contour(match op.kind { OpKind::Contour(c) => c, _ => ContourParams::default() }))}>
                    { "Contour" }
                </button>
                <button class={classes!(matches!(op.kind, OpKind::Cut(_)).then_some("active"))}
                    onclick={set_kind(OpKind::Cut(match op.kind { OpKind::Cut(c) => c, _ => CutParams::default() }))}>
                    { "Cut" }
                </button>
                <button class={classes!(matches!(op.kind, OpKind::Raster(_)).then_some("active"))}
                    onclick={set_kind(OpKind::Raster(match op.kind { OpKind::Raster(r) => r, _ => RasterParams::default() }))}>
                    { "Raster" }
                </button>
                <button class={classes!(matches!(op.kind, OpKind::Reference).then_some("active"))}
                    onclick={set_kind(OpKind::Reference)}>
                    { "Ref" }
                </button>
            </div>

            if !matches!(op.kind, OpKind::Reference) {
                <label class="check-field">
                    <input type="checkbox" checked={op.enabled} onchange={Callback::from(move |e: Event| {
                        let mut n = op;
                        n.enabled = checked_val(&e);
                        cb_en.emit(n);
                    })} />
                    <span>{ "Output enabled" }</span>
                </label>

                <div class="param-grid">
                    { pen_input("Speed mm/s", pen.speed_mm_s, "10", "20", "2000", |o, v| o.pen.speed_mm_s = v) }
                    { pen_input("Freq kHz", pen.khz, "1", "20", "200", |o, v| o.pen.khz = v) }
                    { pen_input("Q-Pulse µs", pen.q_us, "1", "1", "49", |o, v| o.pen.q_us = v) }
                    <label class="num-field">
                        <span>{ "Passes" }</span>
                        <NumberField step="1" min="1" max="20" decimals={Some(0)} value={f64::from(pen.passes)}
                            on_live={Some(Callback::from({
                                let cb = cb_passes.clone();
                                move |v: f64| {
                                    let rounded = v.round();
                                    if (1.0..=20.0).contains(&rounded) {
                                        let passes = rounded as u8;
                                        if passes != op.pen.passes {
                                            let mut n = op;
                                            n.pen.passes = passes;
                                            cb.emit(n);
                                        }
                                    }
                                }
                            }))}
                            on_commit={Callback::from(move |v: f64| {
                                let passes = v.round().clamp(1.0, 20.0) as u8;
                                if passes != op.pen.passes {
                                    let mut n = op;
                                    n.pen.passes = passes;
                                    cb_passes.emit(n);
                                }
                            })} />
                    </label>
                </div>

                { match validation {
                    Ok(PenValidation::Verified) => html! {
                        <div class="pen-status verified">{ "✓ Within tested laser envelope" }</div>
                    },
                    Ok(PenValidation::Untested(msg)) => html! {
                        <div class="pen-status untested">{ format!("⚠ Untested: {msg}") }</div>
                    },
                    Err(err) => html! {
                        <div class="pen-status invalid">{ format!("✕ {err}") }</div>
                    },
                } }
            }

            { kind_specific }

            if !matches!(op.kind, OpKind::Reference) {
                <button class="quiet tiny-link" onclick={Callback::from({
                    let show = show_advanced.clone();
                    move |_| show.set(!*show)
                })}>
                    { if *show_advanced { "▾ Hide advanced timing" } else { "▸ Advanced galvo timing" } }
                </button>
                if *show_advanced {
                    <div class="param-grid">
                        { pen_input("Jump mm/s", pen.jump_mm_s, "50", "100", "3000", |o, v| o.pen.jump_mm_s = v) }
                        <label class="num-field">
                            <span>{ "Jump µs" }</span>
                            <NumberField step="10" min="50" max="2000" decimals={Some(0)} value={f64::from(pen.jump_delay_us)}
                                on_commit={Callback::from(move |v: f64| {
                                    let mut n = op;
                                    n.pen.jump_delay_us = v.round().clamp(50.0, 2000.0) as u32;
                                    cb_jdelay.emit(n);
                                })} />
                        </label>
                        <label class="num-field">
                            <span>{ "End µs" }</span>
                            <NumberField step="10" min="0" max="2000" decimals={Some(0)} value={f64::from(pen.mark_end_delay_us)}
                                on_commit={Callback::from(move |v: f64| {
                                    let mut n = op;
                                    n.pen.mark_end_delay_us = v.round().clamp(0.0, 2000.0) as u32;
                                    cb_mdelay.emit(n);
                                })} />
                        </label>
                        <label class="num-field">
                            <span>{ "Corner µs" }</span>
                            <NumberField step="10" min="0" max="1000" decimals={Some(0)} value={f64::from(pen.corner_delay_us)}
                                on_commit={Callback::from(move |v: f64| {
                                    let mut n = op;
                                    n.pen.corner_delay_us = v.round().clamp(0.0, 1000.0) as u32;
                                    cb_cdelay.emit(n);
                                })} />
                        </label>
                    </div>
                }
            }
        </div>
    }
}

#[function_component(InspectorPanel)]
pub fn inspector_panel(p: &Props) -> Html {
    let ignore_door = use_state(|| false);
    let ignore_calibration = use_state(|| false);
    let show_sim = use_state(|| true);

    let editor = &p.editor;
    let state = &p.state;
    let live = state.live.as_deref();
    let preview = state.preview.as_deref();

    // Context-sensitive top section: Color Rule OR Selected Object(s) OR Document Info
    let context_section = if let Some(rule) = editor
        .active_rule
        .and_then(|rid| editor.doc.color_rules.iter().find(|r| r.id == rid))
        .cloned()
    {
        let r_name = rule.clone();
        let r_badge = rule.clone();
        let r_color = rule.clone();
        let r_op = rule.clone();
        let rid = rule.id;
        html! {
            <section key={format!("rule-{}", rule.id)} class="dock-card">
                <div class="dock-head">
                    <h3>{ "Color Rule" }</h3>
                    <button class="tiny-btn danger-outline"
                        onclick={on_act(editor, move || EditorAction::DeleteColorRule(rid))}>
                        { "Delete" }
                    </button>
                </div>
                <div class="param-grid">
                    <label class="num-field span2">
                        <span>{ "Name" }</span>
                        <TextField value={rule.name.clone()} on_commit={Callback::from({
                            let editor = editor.clone();
                            move |val: String| {
                                let mut next = r_name.clone();
                                next.name = val;
                                editor.dispatch(EditorAction::UpdateColorRule(next));
                            }
                        })} />
                    </label>
                    <label class="num-field">
                        <span>{ "Badge" }</span>
                        <TextField maxlength="4" value={rule.badge.clone()} on_commit={Callback::from({
                            let editor = editor.clone();
                            move |val: String| {
                                let mut next = r_badge.clone();
                                next.badge = val;
                                editor.dispatch(EditorAction::UpdateColorRule(next));
                            }
                        })} />
                    </label>
                    <label class="num-field">
                        <span>{ "Color" }</span>
                        <ColorField value={rule.color.hex()} on_commit={Callback::from({
                            let editor = editor.clone();
                            move |hex: String| {
                                if let Some(c) = Rgba::from_hex(&hex) {
                                    let mut next = r_color.clone();
                                    next.color = c;
                                    editor.dispatch(EditorAction::UpdateColorRule(next));
                                }
                            }
                        })} />
                    </label>
                </div>
                <OpEditor
                    op={rule.op}
                    on_change={Callback::from({
                        let editor = editor.clone();
                        move |next_op| {
                            let mut next: ColorRule = r_op.clone();
                            next.op = next_op;
                            editor.dispatch(EditorAction::UpdateColorRule(next));
                        }
                    })}
                />
            </section>
        }
    } else if !editor.selected.is_empty() {
        let sel_ids = editor.selected.clone();
        let primary_id = sel_ids[0];
        let primary = editor.doc.get(primary_id).cloned();
        let bounds = editor.selection_bounds();

        let align_btn = |label: &'static str, title: &'static str, kind: AlignKind| {
            let editor = editor.clone();
            html! {
                <button class="align-btn" {title} onclick={move |_| editor.dispatch(EditorAction::AlignSelected(kind))}>
                    { label }
                </button>
            }
        };

        let transform_block = primary.as_ref().and_then(|obj| {
            let group_id = editor.enclosing_group(obj.id);
            let target_id = group_id.unwrap_or(obj.id);
            let target_obj = editor.doc.get(target_id)?;
            let b = editor.doc.world_bounds(target_id).or(bounds)?;
            let xf = target_obj.transform;
            let locked = editor.doc.effective_locked(target_id);
            let rot_deg = xf.rotation.to_degrees();
            let w = b.width();
            let h = b.height();
            let c = b.centre();
            let group_note = group_id.map(|gid| {
                let gname = editor
                    .doc
                    .get(gid)
                    .map(|g| g.name.as_str())
                    .unwrap_or("Group");
                html! {
                    <div class="group-xf-note">
                        <span>{ format!("Grouped in \"{gname}\" — moves as one unit") }</span>
                        <button
                            class="tiny-btn"
                            title="Ungroup so elements can move independently (Ctrl+Shift+G)"
                            onclick={on_act(editor, || EditorAction::UngroupSelected)}
                        >{ "Ungroup" }</button>
                    </div>
                }
            });
            Some(html! {
                <>
                    { for group_note }
                    <div class="param-grid">
                        <label class="num-field">
                            <span>{ "X mm" }</span>
                            <NumberField step="0.5" disabled={locked} decimals={Some(2)} value={c.x} on_commit={Callback::from({
                                let editor = editor.clone();
                                move |nx: f64| {
                                    editor.dispatch(EditorAction::NudgeSelected(nx - c.x, 0.0));
                                }
                            })} />
                        </label>
                        <label class="num-field">
                            <span>{ "Y mm" }</span>
                            <NumberField step="0.5" disabled={locked} decimals={Some(2)} value={c.y} on_commit={Callback::from({
                                let editor = editor.clone();
                                move |ny: f64| {
                                    editor.dispatch(EditorAction::NudgeSelected(0.0, ny - c.y));
                                }
                            })} />
                        </label>
                        <label class="num-field">
                            <span>{ "W mm" }</span>
                            <NumberField step="0.5" min="0.5" disabled={locked} decimals={Some(2)} value={w} on_commit={Callback::from({
                                let editor = editor.clone();
                                move |nw: f64| {
                                    if nw >= 0.5 && w > 0.05 {
                                        let mut nxf = xf;
                                        nxf.sx *= nw / w;
                                        editor.dispatch(EditorAction::SetObjectTransform(target_id, nxf));
                                    }
                                }
                            })} />
                        </label>
                        <label class="num-field">
                            <span>{ "H mm" }</span>
                            <NumberField step="0.5" min="0.5" disabled={locked} decimals={Some(2)} value={h} on_commit={Callback::from({
                                let editor = editor.clone();
                                move |nh: f64| {
                                    if nh >= 0.5 && h > 0.05 {
                                        let mut nxf = xf;
                                        nxf.sy *= nh / h;
                                        editor.dispatch(EditorAction::SetObjectTransform(target_id, nxf));
                                    }
                                }
                            })} />
                        </label>
                        <label class="num-field">
                            <span>{ "Rot °" }</span>
                            <NumberField step="5" disabled={locked} decimals={Some(1)} value={rot_deg} on_commit={Callback::from({
                                let editor = editor.clone();
                                move |deg: f64| {
                                    let mut nxf = xf;
                                    nxf.rotate_around(c, deg.to_radians() - xf.rotation);
                                    editor.dispatch(EditorAction::SetObjectTransform(target_id, nxf));
                                }
                            })} />
                        </label>
                        <div class="flip-pair">
                            <button class="tiny-btn" disabled={locked} title="Flip Horizontal"
                                onclick={on_act(editor, || EditorAction::FlipSelected { horizontal: true })}>
                                { "⇄ H" }
                            </button>
                            <button class="tiny-btn" disabled={locked} title="Flip Vertical"
                                onclick={on_act(editor, || EditorAction::FlipSelected { horizontal: false })}>
                                { "⇅ V" }
                            </button>
                        </div>
                    </div>
                </>
            })
        });

        let prim_block = primary.as_ref().and_then(|obj| match &obj.kind {
            ObjectKind::Primitive(PrimitiveShape::Text {
                text,
                font_size_mm,
                letter_spacing,
            }) => {
                let id = obj.id;
                let (t0, fs0, ls0) = (text.clone(), *font_size_mm, *letter_spacing);
                let t1 = t0.clone();
                Some(html! {
                    <div class="param-grid">
                        <label class="num-field span2">
                            <span>{ "Text (multi-line)" }</span>
                            <TextAreaField rows="3" value={t0} on_commit={Callback::from({
                                let editor = editor.clone();
                                move |val: String| {
                                    editor.dispatch(EditorAction::UpdatePrimitive(id, PrimitiveShape::Text {
                                        text: val,
                                        font_size_mm: fs0,
                                        letter_spacing: ls0,
                                    }));
                                }
                            })} />
                        </label>
                        <label class="num-field">
                            <span>{ "Size mm" }</span>
                            <NumberField step="0.5" min="1" max="50" decimals={Some(1)} value={fs0} on_commit={Callback::from({
                                let editor = editor.clone();
                                move |v: f64| {
                                    editor.dispatch(EditorAction::UpdatePrimitive(id, PrimitiveShape::Text {
                                        text: t1.clone(),
                                        font_size_mm: v.clamp(1.0, 50.0),
                                        letter_spacing: ls0,
                                    }));
                                }
                            })} />
                        </label>
                    </div>
                })
            }
            ObjectKind::Primitive(PrimitiveShape::QrCode {
                payload,
                size_mm,
                invert,
            }) => {
                let id = obj.id;
                let (p0, s0, i0) = (payload.clone(), *size_mm, *invert);
                let (p1, p2) = (p0.clone(), p0.clone());
                Some(html! {
                    <div class="param-grid">
                        <label class="num-field span2">
                            <span>{ "QR Payload" }</span>
                            <TextField value={p0} on_commit={Callback::from({
                                let editor = editor.clone();
                                move |val: String| {
                                    editor.dispatch(EditorAction::UpdatePrimitive(id, PrimitiveShape::QrCode {
                                        payload: val,
                                        size_mm: s0,
                                        invert: i0,
                                    }));
                                }
                            })} />
                        </label>
                        <label class="num-field">
                            <span>{ "Size mm" }</span>
                            <NumberField step="1" min="4" max="60" decimals={Some(1)} value={s0} on_commit={Callback::from({
                                let editor = editor.clone();
                                move |v: f64| {
                                    editor.dispatch(EditorAction::UpdatePrimitive(id, PrimitiveShape::QrCode {
                                        payload: p1.clone(),
                                        size_mm: v.clamp(4.0, 60.0),
                                        invert: i0,
                                    }));
                                }
                            })} />
                        </label>
                        <label class="check-field">
                            <input type="checkbox" checked={i0} onchange={Callback::from({
                                let editor = editor.clone();
                                move |e: Event| {
                                    editor.dispatch(EditorAction::UpdatePrimitive(id, PrimitiveShape::QrCode {
                                        payload: p2.clone(),
                                        size_mm: s0,
                                        invert: checked_val(&e),
                                    }));
                                }
                            })} />
                            <span>{ "Invert QR" }</span>
                        </label>
                    </div>
                })
            }
            ObjectKind::Primitive(PrimitiveShape::Polygon { sides, radius }) => {
                let id = obj.id;
                let (s0, r0) = (*sides, *radius);
                Some(html! {
                    <div class="param-grid">
                        <label class="num-field">
                            <span>{ "Sides" }</span>
                            <NumberField step="1" min="3" max="24" decimals={Some(0)} value={f64::from(s0)} on_commit={Callback::from({
                                let editor = editor.clone();
                                move |v: f64| {
                                    editor.dispatch(EditorAction::UpdatePrimitive(id, PrimitiveShape::Polygon {
                                        sides: v.round().clamp(3.0, 24.0) as u32,
                                        radius: r0,
                                    }));
                                }
                            })} />
                        </label>
                    </div>
                })
            }
            ObjectKind::Raster {
                width_mm,
                height_mm,
                width_px,
                height_px,
                ..
            } => {
                let id = obj.id;
                let (w0, h0) = (*width_mm, *height_mm);
                Some(html! {
                    <div class="param-grid">
                        <label class="num-field">
                            <span>{ "Img W mm" }</span>
                            <NumberField step="1" min="1" max="69" decimals={Some(1)} value={w0} on_commit={Callback::from({
                                let editor = editor.clone();
                                move |nw: f64| {
                                    let ratio = h0 / w0.max(0.1);
                                    editor.dispatch(EditorAction::SetRasterSize(id, nw, (nw * ratio).max(1.0)));
                                }
                            })} />
                        </label>
                        <label class="num-field">
                            <span>{ format!("Img H ({width_px}×{height_px})") }</span>
                            <NumberField step="1" min="1" max="69" decimals={Some(1)} value={h0} on_commit={Callback::from({
                                let editor = editor.clone();
                                move |nh: f64| {
                                    editor.dispatch(EditorAction::SetRasterSize(id, w0, nh));
                                }
                            })} />
                        </label>
                    </div>
                })
            }
            _ => None,
        });

        let binding = primary.as_ref().map(|o| o.op).unwrap_or_default();
        let resolved = resolved_or_default(&editor.doc, primary_id);
        let swatch = primary
            .as_ref()
            .and_then(|o| o.swatch_color)
            .unwrap_or_default();

        html! {
            <section key={format!("obj-{primary_id}")} class="dock-card">
                <div class="dock-head">
                    <h3>{
                        if sel_ids.len() == 1 {
                            "Object".to_string()
                        } else {
                            format!("{} Objects Selected", sel_ids.len())
                        }
                    }</h3>
                </div>
                if sel_ids.len() == 1 {
                    if let Some(obj) = &primary {
                        <label class="num-field">
                            <span>{ "Name" }</span>
                            <TextField value={obj.name.clone()} on_commit={Callback::from({
                                let editor = editor.clone();
                                let oid = obj.id;
                                move |val: String| editor.dispatch(EditorAction::RenameObject(oid, val))
                            })} />
                        </label>
                    }
                }
                <div class="align-bar">
                    { align_btn("⫷", "Align Left", AlignKind::Left) }
                    { align_btn("⫯", "Align Center H", AlignKind::CenterH) }
                    { align_btn("⫸", "Align Right", AlignKind::Right) }
                    { align_btn("⊤", "Align Top", AlignKind::Top) }
                    { align_btn("⫰", "Align Center V", AlignKind::CenterV) }
                    { align_btn("⊥", "Align Bottom", AlignKind::Bottom) }
                    { align_btn("◎", "Center in Laser Field (0,0)", AlignKind::CenterField) }
                    { align_btn("⤢", "Fit Inside Field", AlignKind::FitField) }
                </div>
                { transform_block }
                { prim_block }

                <div class="sub-head">
                    <h4>{ "Laser Operation" }</h4>
                    <ColorField
                        class="inline-swatch"
                        title="Object Swatch Color (for Color Rules)"
                        value={swatch.hex()}
                        on_commit={Callback::from({
                            let editor = editor.clone();
                            let sel_ids = sel_ids.clone();
                            move |hex: String| {
                                if let Some(c) = Rgba::from_hex(&hex) {
                                    editor.dispatch(EditorAction::SetObjectSwatch(sel_ids.clone(), c));
                                }
                            }
                        })}
                    />
                </div>
                <div class="seg-tabs small">
                    <button
                        class={classes!(matches!(binding, OpBinding::ByColor).then_some("active"))}
                        onclick={Callback::from({
                            let editor = editor.clone();
                            let ids = sel_ids.clone();
                            move |_| editor.dispatch(EditorAction::SetObjectOp(ids.clone(), OpBinding::ByColor))
                        })}
                    >{ "By Color" }</button>
                    <button
                        class={classes!(matches!(binding, OpBinding::Custom(_)).then_some("active"))}
                        onclick={Callback::from({
                            let editor = editor.clone();
                            let ids = sel_ids.clone();
                            move |_| editor.dispatch(EditorAction::SetObjectOp(ids.clone(), OpBinding::Custom(resolved)))
                        })}
                    >{ "Custom" }</button>
                    <button
                        class={classes!(matches!(binding, OpBinding::InheritParent).then_some("active"))}
                        onclick={Callback::from({
                            let editor = editor.clone();
                            let ids = sel_ids.clone();
                            move |_| editor.dispatch(EditorAction::SetObjectOp(ids.clone(), OpBinding::InheritParent))
                        })}
                    >{ "Parent" }</button>
                </div>

                if matches!(binding, OpBinding::Custom(_)) {
                    <OpEditor
                        op={resolved}
                        on_change={Callback::from({
                            let editor = editor.clone();
                            let ids = sel_ids.clone();
                            move |next_op| {
                                editor.dispatch(EditorAction::SetObjectOp(ids.clone(), OpBinding::Custom(next_op)));
                            }
                        })}
                    />
                } else {
                    <div class="inherited-summary">
                        <span>{ format!(
                            "Resolved: {} · {:.0} mm/s · {:.0} kHz · {:.0} µs · {}×",
                            resolved.kind.label(),
                            resolved.pen.speed_mm_s,
                            resolved.pen.khz,
                            resolved.pen.q_us,
                            resolved.pen.passes
                        ) }</span>
                        <button class="quiet tiny-link" onclick={Callback::from({
                            let editor = editor.clone();
                            let ids = sel_ids.clone();
                            move |_| editor.dispatch(EditorAction::SetObjectOp(ids.clone(), OpBinding::Custom(resolved)))
                        })}>{ "Customize this object…" }</button>
                    </div>
                }
            </section>
        }
    } else {
        let orientation = live.map_or(BedOrientation::default(), |l| l.bed_orientation);
        let orient_busy =
            live.is_some_and(|l| matches!(l.phase, Phase::Marking { .. } | Phase::Checking));
        let send_orient = |next: BedOrientation| {
            let send = p.send.clone();
            Callback::from(move |_| {
                send.emit(ClientMsg::SetBedOrientation { orientation: next });
            })
        };
        html! {
            <section key="workspace" class="dock-card">
                <div class="dock-head"><h3>{ "Workspace" }</h3></div>
                <label class="num-field">
                    <span>{ "Name" }</span>
                    <TextField value={editor.doc.name.clone()} on_commit={Callback::from({
                        let editor = editor.clone();
                        move |val: String| editor.dispatch(EditorAction::SetDocName(val))
                    })} />
                </label>
                <div class="dock-head">
                    <h3>{ "Camera & Bed View" }</h3>
                    <span class="hint">{ format!("{}°{}{}", orientation.degrees(), if orientation.flip_x { " · Flip H" } else { "" }, if orientation.flip_y { " · Flip V" } else { "" }) }</span>
                </div>
                <div class="seg-tabs quad" role="radiogroup" aria-label="Bed rotation">
                    { for [0_u8, 1, 2, 3].into_iter().map(|q| {
                        let deg = u16::from(q) * 90;
                        let active = (orientation.rot_quarters & 3) == q;
                        html! {
                            <button
                                class={classes!(active.then_some("active"))}
                                disabled={orient_busy}
                                onclick={send_orient(orientation.with_quarters(q))}
                                title={format!("Rotate camera & bed {deg}° clockwise")}
                            >{ format!("{deg}°") }</button>
                        }
                    }) }
                </div>
                <div class="seg-tabs small">
                    <button
                        class={classes!(orientation.flip_x.then_some("active"))}
                        disabled={orient_busy}
                        onclick={send_orient(orientation.toggle_flip_x())}
                        title="Mirror camera & laser horizontally (left ↔ right)"
                    >{ "⇄ Flip H" }</button>
                    <button
                        class={classes!(orientation.flip_y.then_some("active"))}
                        disabled={orient_busy}
                        onclick={send_orient(orientation.toggle_flip_y())}
                        title="Mirror camera & laser vertically (front ↔ back)"
                    >{ "⇅ Flip V" }</button>
                    <button
                        disabled={orient_busy || orientation.is_identity()}
                        onclick={send_orient(BedOrientation::default())}
                        title="Reset camera & bed orientation to 0° unflipped"
                    >{ "Reset" }</button>
                </div>
                <p class="hint">
                    { "Rotates or flips live camera & laser output together — calibration stays intact." }
                </p>
                <p class="hint">
                    { "Click any object on the live video or a Color Rule on the left to inspect its transform, material preset, and laser settings." }
                </p>
            </section>
        }
    };

    // Machine Execution & Safety Card
    let armed = live.is_some_and(|l| l.armed);
    let framing = live.is_some_and(|l| l.framing);
    let connected = live.is_some_and(|l| l.machine.connected);
    let calibrated = live.is_some_and(|l| l.calibration == shared::Calibration::Done);
    let calibrating = live.is_some_and(|l| l.calibration == shared::Calibration::Running);
    let door_open = live.is_some_and(|l| l.machine.door_open);
    let fault = live.and_then(|l| match &l.phase {
        Phase::Fault { id, message } => Some((*id, message.clone())),
        _ => None,
    });

    let valid_to_arm = preview.is_some_and(|pr| pr.valid_to_arm);
    let bypass_cal = !calibrated && *ignore_calibration;
    let has_fault = fault.is_some();
    let can_arm = connected
        && !calibrating
        && (calibrated || bypass_cal)
        && valid_to_arm
        && (!door_open || *ignore_door)
        && !has_fault;

    let frame_mode = editor.frame_mode;
    let item_count = editor.printable_item_bounds().len();
    let frame_polys = editor.frame_polygons(preview);

    let on_frame = {
        let send = p.send.clone();
        let polys = frame_polys.clone();
        Callback::from(move |_| {
            if framing {
                send.emit(ClientMsg::frame_stop());
            } else if !polys.is_empty() {
                send.emit(ClientMsg::frame_polygons(polys.clone()));
            }
        })
    };

    let on_set_frame_mode = {
        let editor = editor.clone();
        let send = p.send.clone();
        let all_polys = editor.frame_polygons_for(FrameMode::AllBounds, preview);
        let ind_polys = editor.frame_polygons_for(FrameMode::Individual, preview);
        move |mode: FrameMode| {
            let editor = editor.clone();
            let send = send.clone();
            let next_polys = match mode {
                FrameMode::AllBounds => all_polys.clone(),
                FrameMode::Individual => ind_polys.clone(),
            };
            Callback::from(move |_| {
                editor.dispatch(EditorAction::SetFrameMode(mode));
                if framing && connected && !armed && !next_polys.is_empty() {
                    send.emit(ClientMsg::frame_polygons(next_polys.clone()));
                }
            })
        }
    };

    let on_arm = {
        let send = p.send.clone();
        let ign = *ignore_door;
        let ign_cal = bypass_cal;
        Callback::from(move |_| {
            if armed {
                send.emit(ClientMsg::Disarm);
            } else {
                send.emit(ClientMsg::ArmStudio {
                    ignore_door: ign,
                    ignore_calibration: ign_cal,
                });
            }
        })
    };

    let on_calibrate = {
        let send = p.send.clone();
        Callback::from(move |_| {
            if calibrating {
                send.emit(ClientMsg::Disarm);
            } else {
                send.emit(ClientMsg::CalibratePointer);
            }
        })
    };

    let thermal_banner = preview.map(|pr| match pr.thermal_risk {
        ThermalRisk::Low => html! { <div class="risk low">{ "Thermal risk: Low (marking)" }</div> },
        ThermalRisk::Elevated => html! { <div class="risk elevated">{ "⚠ Elevated heat — verify extraction & scrap first" }</div> },
        ThermalRisk::HighCut => html! { <div class="risk high">{ "⚠ HIGH CUT HEAT — Fire risk! Stay at machine with extinguisher & extraction." }</div> },
    });

    let bench_drawer = state.bench.filter(|_| live.is_some_and(|l| l.machine.simulated)).map(|bench| {
        let send = p.send.clone();
        let press = {
            let send = send.clone();
            Callback::from(move |down: bool| {
                let mut b = bench;
                b.pedal_down = down;
                send.emit(ClientMsg::Bench { bench: b });
            })
        };
        html! {
            <section class="dock-card sim-card">
                <div class="dock-head">
                    <h3>{ "Simulator Workbench" }</h3>
                    <button class="icon-btn" onclick={Callback::from({
                        let show = show_sim.clone();
                        move |_| show.set(!*show)
                    })}>{ if *show_sim { "▾" } else { "▸" } }</button>
                </div>
                if *show_sim {
                    <div class="sim-controls">
                        <button
                            class="main pedal"
                            aria-pressed={bench.pedal_down.to_string()}
                            onpointerdown={press.reform(|_| true)}
                            onpointerup={press.reform(|_| false)}
                            onpointerleave={press.reform(|_| false)}
                            onpointercancel={press.reform(|_| false)}
                        >
                            { if bench.pedal_down { "Pedal Down — Release to Fire" } else { "Hold & Release Foot Pedal" } }
                        </button>
                        <div class="row">
                            <button
                                aria-pressed={bench.door_open.to_string()}
                                onclick={send.reform(move |_| {
                                    let mut b = bench;
                                    b.door_open = !b.door_open;
                                    ClientMsg::Bench { bench: b }
                                })}
                            >{ if bench.door_open { "Door Open" } else { "Door Closed" } }</button>
                            <button
                                aria-pressed={bench.hand.to_string()}
                                onclick={send.reform(move |_| {
                                    let mut b = bench;
                                    b.hand = !b.hand;
                                    ClientMsg::Bench { bench: b }
                                })}
                            >{ if bench.hand { "Hand In" } else { "Hand Clear" } }</button>
                        </div>
                        <button class="compact" onclick={send.reform(|_| ClientMsg::ClearBenchMarks)}>
                            { "Clear Simulated Marks" }
                        </button>
                    </div>
                }
            </section>
        }
    });

    html! {
        <aside class="dock-right">
            if let Some((fid, msg)) = fault {
                <section class="dock-card fault">
                    <h3>{ "Machine Stopped — Inspect First" }</h3>
                    <p>{ msg }</p>
                    <button class="danger" onclick={p.send.reform(move |_| ClientMsg::Inspected { fault: fid })}>
                        { "I have inspected the machine" }
                    </button>
                </section>
            }

            { context_section }

            <section class="dock-card run-card">
                <div class="dock-head">
                    <h3>{ "Laser Preflight & Run" }</h3>
                    if let Some(pr) = preview {
                        <span class="est-time">{ format!("{:.1} s", pr.total_seconds) }</span>
                    }
                </div>
                if let Some(pr) = preview {
                    {{
                        let total_passes: usize =
                            pr.passes.iter().map(|p| usize::from(p.passes)).sum();
                        let pass_tip = pr
                            .passes
                            .iter()
                            .map(|p| format!("{}: {}×", p.op_badge, p.passes))
                            .collect::<Vec<_>>()
                            .join(", ");
                        html! {
                            <div class="preflight-stats">
                                <div><dt>{ "Strokes" }</dt><dd>{ pr.total_strokes }</dd></div>
                                <div><dt>{ "Curves" }</dt><dd>{ pr.total_polylines }</dd></div>
                                <div title={pass_tip}><dt>{ "Passes" }</dt><dd>{ total_passes }</dd></div>
                            </div>
                        }
                    }}
                    { thermal_banner }
                    if !pr.out_of_field.is_empty() {
                        <p class="warn-line">{ format!("⚠ {} object(s) extend outside the 69×69 mm field.", pr.out_of_field.len()) }</p>
                    }
                    { for pr.diagnostics.iter().take(3).map(|d| html! {
                        <p class="diag-line">{ &d.message }</p>
                    }) }
                } else {
                    <p class="hint">{ "Add artwork to compile a toolpath preview." }</p>
                }

                <div class="run-actions">
                    <div class="frame-control">
                        <div class="seg-tabs pair" role="radiogroup" aria-label="Red pointer frame mode">
                            <button
                                type="button"
                                class={classes!((frame_mode == FrameMode::AllBounds).then_some("active"))}
                                aria-pressed={(frame_mode == FrameMode::AllBounds).to_string()}
                                onclick={on_set_frame_mode(FrameMode::AllBounds)}
                                title="Trace one large box enclosing all printed items"
                            >
                                { "One Box" }
                            </button>
                            <button
                                type="button"
                                class={classes!((frame_mode == FrameMode::Individual).then_some("active"))}
                                aria-pressed={(frame_mode == FrameMode::Individual).to_string()}
                                onclick={on_set_frame_mode(FrameMode::Individual)}
                                title="Trace a separate small box around each individual printed item"
                            >
                                { if item_count > 0 { format!("Each Item ({item_count})") } else { "Each Item".into() } }
                            </button>
                        </div>
                        <button
                            class={classes!("compact", framing.then_some("active-frame"))}
                            disabled={!connected || armed || (!framing && frame_polys.is_empty())}
                            onclick={on_frame}
                            title={match frame_mode {
                                FrameMode::AllBounds => "Trace one bounding box around all printed items with the red pilot laser (F)",
                                FrameMode::Individual => "Trace individual bounding boxes around each printed item with the red pilot laser (F)",
                            }}
                        >
                            { if framing {
                                "■ Stop Red Frame"
                            } else {
                                match frame_mode {
                                    FrameMode::AllBounds => "◎ Frame All — One Box (F)",
                                    FrameMode::Individual => "◎ Frame Each Item (F)",
                                }
                            } }
                        </button>
                    </div>

                    if calibrating {
                        <button
                            type="button"
                            class="compact danger"
                            onclick={on_calibrate}
                            title="Stop red-pointer calibration immediately"
                        >
                            { "■ Cancel Calibration" }
                        </button>
                    } else if !calibrated && !armed {
                        <div class="cal-bypass-row">
                            <button
                                type="button"
                                class="cal-run-btn"
                                disabled={!connected || has_fault}
                                onclick={on_calibrate}
                                title="Sweep the safe red pilot dot across 25 points to map the camera (zero UV firing, works with door open)"
                            >
                                { "◎ Calibrate (Red Dot)" }
                            </button>
                            <button
                                type="button"
                                class={classes!("cal-bypass-btn", bypass_cal.then_some("active"))}
                                onclick={Callback::from({
                                    let ignore_calibration = ignore_calibration.clone();
                                    move |_| ignore_calibration.set(!*ignore_calibration)
                                })}
                                title="Allow arming Studio without camera calibration (align workpiece using Red Frame)"
                            >
                                { if bypass_cal { "✓ Bypassed" } else { "Bypass" } }
                            </button>
                        </div>
                    } else if calibrated && !armed {
                        <button
                            type="button"
                            class="cal-run-btn"
                            disabled={!connected || has_fault}
                            onclick={on_calibrate}
                            title="Re-calibrate camera alignment with the safe red pilot dot (zero UV firing, ~7 s)"
                        >
                            { "◎ Re-calibrate (Red Dot)" }
                        </button>
                    }

                    if door_open && !armed {
                        <label class="check-field door-override">
                            <input
                                type="checkbox"
                                checked={*ignore_door}
                                onchange={Callback::from({
                                    let ignore_door = ignore_door.clone();
                                    move |e: Event| ignore_door.set(checked_val(&e))
                                })}
                            />
                            <span>{ "Override open door (355 nm eyewear required!)" }</span>
                        </label>
                    }

                    <button
                        class={classes!("arm-btn", if armed { "danger" } else { "main" })}
                        disabled={!armed && !can_arm}
                        onclick={on_arm}
                    >
                        {
                            if armed {
                                "Disarm Pedal"
                            } else if calibrating {
                                "Calibrating Camera…"
                            } else if !connected {
                                "Laser Disconnected"
                            } else if !calibrated && !bypass_cal {
                                "Calibrate or Bypass to Arm"
                            } else if !valid_to_arm {
                                "Fix Artwork Before Arming"
                            } else if door_open && !*ignore_door {
                                "Close Door to Arm"
                            } else if bypass_cal {
                                "Arm Foot Pedal (Uncalibrated)"
                            } else {
                                "Arm Foot Pedal"
                            }
                        }
                    </button>
                </div>
                <p class="hint safety-note">
                    { "Only the physical foot pedal fires. Any edit disarms immediately. Keep workpiece stationary (no AprilTag tracking in Studio mode)." }
                </p>
            </section>

            { bench_drawer }
        </aside>
    }
}
