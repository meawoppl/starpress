//! Left Figma-style dock: hierarchical Layers tree + Color-to-Operation Rules palette.
//!
//! Warm amber-goggle-safe styling: every operation and color rule pairs color with
//! unmistakable text badges (`FILL`, `LINE`, `CUT`, `RAST`, `REF`) so nothing relies on blue.

use crate::editor::{
    object_laser_status, on_act, EditorAction, EditorState, HoverTarget, ObjectLaserStatus,
};
use shared::{ColorRule, LaserOp, ObjId, ObjectKind, OpKind, Rgba, SceneObject, ToolpathPreview};
use std::rc::Rc;
use wasm_bindgen::JsCast;
use web_sys::Element;
use yew::prelude::*;

#[derive(Properties, PartialEq)]
pub struct Props {
    pub editor: UseReducerHandle<EditorState>,
    pub preview: Option<Rc<ToolpathPreview>>,
    pub on_hover: Callback<Option<HoverTarget>>,
    pub on_import_svg: Callback<web_sys::File>,
    pub on_import_image: Callback<web_sys::File>,
}

type HoverTipState = UseStateHandle<Option<(f64, f64, String, bool)>>;

fn kind_glyph(kind: &ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Group => "⊞",
        ObjectKind::Vector { .. } => "✎",
        ObjectKind::Primitive(_) => "◇",
        ObjectKind::Raster { .. } => "▦",
    }
}

fn op_class(kind: &OpKind) -> &'static str {
    match kind {
        OpKind::Fill(_) => "op-fill",
        OpKind::Contour(_) => "op-contour",
        OpKind::Cut(_) => "op-cut",
        OpKind::Raster(_) => "op-raster",
        OpKind::Reference => "op-ref",
    }
}

fn render_tree(
    editor: &UseReducerHandle<EditorState>,
    parent: Option<ObjId>,
    depth: usize,
    preview: Option<&ToolpathPreview>,
    hover_tip: &HoverTipState,
    on_hover: &Callback<Option<HoverTarget>>,
    rows: &mut Vec<Html>,
) {
    let children: Vec<&SceneObject> = editor
        .doc
        .objects
        .iter()
        .filter(|o| o.parent == parent)
        .collect();

    for obj in children {
        let id = obj.id;
        let selected = editor.selected.contains(&id);
        let status = object_laser_status(&editor.doc, id, preview);
        let is_problem = status.is_problem();
        let is_not_marking = matches!(status, ObjectLaserStatus::NotMarking(_));
        let tip = status.tooltip();

        let resolved = editor.doc.resolve_op(id).map(|(_, op)| op);
        let badge = resolved.map_or("—", |op| {
            if !op.enabled {
                "OFF"
            } else {
                op.kind.short_badge()
            }
        });
        let badge_cls = resolved.map_or("op-ref", |op| {
            if !op.enabled {
                "op-ref"
            } else {
                op_class(&op.kind)
            }
        });
        let swatch = obj.swatch_color.unwrap_or_default().hex();

        let on_click = {
            let editor = editor.clone();
            Callback::from(move |e: MouseEvent| {
                if e.shift_key() || e.ctrl_key() || e.meta_key() {
                    editor.dispatch(EditorAction::ToggleSelect(id));
                } else {
                    editor.dispatch(EditorAction::Select(vec![id]));
                }
            })
        };
        let on_vis = {
            let editor = editor.clone();
            Callback::from(move |e: MouseEvent| {
                e.stop_propagation();
                editor.dispatch(EditorAction::ToggleVisible(id));
            })
        };
        let on_lock = {
            let editor = editor.clone();
            Callback::from(move |e: MouseEvent| {
                e.stop_propagation();
                editor.dispatch(EditorAction::ToggleLocked(id));
            })
        };

        let on_enter = {
            let hover_tip = hover_tip.clone();
            let on_hover = on_hover.clone();
            let tip = tip.clone();
            Callback::from(move |e: MouseEvent| {
                on_hover.emit(Some(HoverTarget::Object(id)));
                if let Some(msg) = &tip {
                    if let Some(el) = e
                        .current_target()
                        .and_then(|t| t.dyn_into::<Element>().ok())
                    {
                        let r = el.get_bounding_client_rect();
                        hover_tip.set(Some((
                            r.right() + 8.0,
                            r.top() + r.height() * 0.5,
                            msg.clone(),
                            is_problem,
                        )));
                    }
                } else {
                    hover_tip.set(None);
                }
            })
        };
        let on_leave = {
            let hover_tip = hover_tip.clone();
            let on_hover = on_hover.clone();
            Callback::from(move |_| {
                hover_tip.set(None);
                on_hover.emit(None);
            })
        };

        let row_title = tip.clone().unwrap_or_else(|| obj.name.clone());
        let indent = format!("padding-left:{}px", 6 + depth.min(5) * 10);
        rows.push(html! {
            <li
                key={id}
                class={classes!(
                    "layer-row",
                    selected.then_some("selected"),
                    (!obj.visible).then_some("hidden"),
                    is_problem.then_some("oob"),
                    is_not_marking.then_some("not-marking")
                )}
                style={indent}
                title={row_title}
                onclick={on_click}
                onmouseenter={on_enter}
                onmouseleave={on_leave}
            >
                <span class="layer-glyph">{ kind_glyph(&obj.kind) }</span>
                <span class="swatch-dot" style={format!("background:{swatch}")} />
                <span class="layer-name">{ &obj.name }</span>
                <span class={classes!("op-pill", badge_cls)}>{ badge }</span>
                <button
                    class="icon-btn layer-ctl"
                    title={if obj.visible { "Hide layer" } else { "Show layer" }}
                    onclick={on_vis}
                >{ if obj.visible { "◉" } else { "○" } }</button>
                <button
                    class="icon-btn layer-ctl"
                    title={if obj.locked { "Unlock layer" } else { "Lock layer" }}
                    onclick={on_lock}
                >{ if obj.locked { "🔒" } else { "·" } }</button>
            </li>
        });

        if matches!(obj.kind, ObjectKind::Group) {
            render_tree(
                editor,
                Some(id),
                depth + 1,
                preview,
                hover_tip,
                on_hover,
                rows,
            );
        }
    }
}

#[function_component(LayersPanel)]
pub fn layers_panel(p: &Props) -> Html {
    let editor = &p.editor;
    let hover_tip: HoverTipState = use_state(|| None);
    let mut tree_rows = Vec::new();
    render_tree(
        editor,
        None,
        0,
        p.preview.as_deref(),
        &hover_tip,
        &p.on_hover,
        &mut tree_rows,
    );

    let on_svg_input = {
        let cb = p.on_import_svg.clone();
        Callback::from(move |e: Event| {
            let input: web_sys::HtmlInputElement = e.target_unchecked_into();
            if let Some(file) = input.files().and_then(|f| f.get(0)) {
                cb.emit(file);
            }
            input.set_value("");
        })
    };
    let on_img_input = {
        let cb = p.on_import_image.clone();
        Callback::from(move |e: Event| {
            let input: web_sys::HtmlInputElement = e.target_unchecked_into();
            if let Some(file) = input.files().and_then(|f| f.get(0)) {
                cb.emit(file);
            }
            input.set_value("");
        })
    };

    let has_sel = !editor.selected.is_empty();
    let can_group = editor.effective_selected_roots().len() >= 2;
    let can_ungroup = editor.can_ungroup();

    let mut rules: Vec<&ColorRule> = editor.doc.color_rules.iter().collect();
    rules.sort_by_key(|r| (r.priority, r.id));

    let rule_rows = rules.into_iter().map(|rule| {
        let rid = rule.id;
        let color = rule.color;
        let active = editor.active_rule == Some(rid);
        let count = editor
            .doc
            .objects
            .iter()
            .filter(|o| {
                !matches!(o.kind, ObjectKind::Group)
                    && o.swatch_color
                        .is_some_and(|c| c.rgb_dist_sq(color) <= 48 * 48 * 3)
            })
            .count();
        let on_edit = {
            let editor = editor.clone();
            Callback::from(move |_| editor.dispatch(EditorAction::SelectRule(Some(rid))))
        };
        let on_sel = {
            let editor = editor.clone();
            Callback::from(move |e: MouseEvent| {
                e.stop_propagation();
                editor.dispatch(EditorAction::SelectByColor(color));
            })
        };
        let on_up = {
            let editor = editor.clone();
            Callback::from(move |e: MouseEvent| {
                e.stop_propagation();
                editor.dispatch(EditorAction::MoveRulePriority { id: rid, delta: -5 });
            })
        };
        let on_down = {
            let editor = editor.clone();
            Callback::from(move |e: MouseEvent| {
                e.stop_propagation();
                editor.dispatch(EditorAction::MoveRulePriority { id: rid, delta: 5 });
            })
        };
        let summary = if !rule.op.enabled || matches!(rule.op.kind, OpKind::Reference) {
            "Reference only".to_string()
        } else {
            format!(
                "{:.0} mm/s · {:.0} kHz · {}×",
                rule.op.pen.speed_mm_s, rule.op.pen.khz, rule.op.pen.passes
            )
        };
        let on_rule_enter = {
            let on_hover = p.on_hover.clone();
            Callback::from(move |_| on_hover.emit(Some(HoverTarget::ColorRule(rid))))
        };
        let on_rule_leave = {
            let on_hover = p.on_hover.clone();
            Callback::from(move |_| on_hover.emit(None))
        };
        html! {
            <li
                key={rid}
                class={classes!("rule-row", active.then_some("selected"))}
                onclick={on_edit}
                onmouseenter={on_rule_enter}
                onmouseleave={on_rule_leave}
            >
                <span class="rule-swatch" style={format!("background:{}", rule.color.hex())}>
                    <b>{ &rule.badge }</b>
                </span>
                <div class="rule-meta">
                    <div class="rule-title">
                        <span>{ &rule.name }</span>
                        <span class={classes!("op-pill", op_class(&rule.op.kind))}>
                            { rule.op.kind.short_badge() }
                        </span>
                    </div>
                    <small>{ summary }</small>
                </div>
                <div class="rule-actions">
                    <button class="tiny-btn" title="Select objects matching this color" onclick={on_sel}>
                        { count }
                    </button>
                    <button class="icon-btn" title="Run earlier" onclick={on_up}>{ "↑" }</button>
                    <button class="icon-btn" title="Run later" onclick={on_down}>{ "↓" }</button>
                </div>
            </li>
        }
    });

    let on_add_rule = {
        let editor = editor.clone();
        Callback::from(move |_| {
            let idx = editor.doc.color_rules.len() + 1;
            editor.dispatch(EditorAction::AddColorRule(ColorRule {
                id: 0,
                name: format!("Custom Rule {idx}"),
                color: Rgba::rgb(255, 190, 60),
                badge: format!("C{idx}"),
                priority: 25 + idx as i32,
                op: LaserOp::default_contour(),
            }));
        })
    };

    html! {
        <aside class="dock-left">
            <section class="dock-card import-card">
                <div class="dock-head">
                    <h3>{ "Import Artwork" }</h3>
                </div>
                <div class="import-row">
                    <label class="button main compact">
                        { "+ SVG" }
                        <input type="file" accept=".svg,image/svg+xml" onchange={on_svg_input} />
                    </label>
                    <label class="button compact">
                        { "+ Image" }
                        <input type="file" accept="image/png,image/jpeg,.png,.jpg,.jpeg" onchange={on_img_input} />
                    </label>
                </div>
                <p class="hint">{ "Or drag & drop SVG / PNG / JPEG directly onto the live video." }</p>
            </section>

            <section class="dock-card layers-card">
                <div class="dock-head">
                    <h3>{ format!("Layers ({})", editor.doc.objects.len()) }</h3>
                    <div class="mini-tools">
                        {{
                            let single_sel = (editor.selected.len() == 1).then(|| editor.selected[0]);
                            let on_up = {
                                let editor = editor.clone();
                                Callback::from(move |_| {
                                    if let Some(id) = single_sel {
                                        editor.dispatch(EditorAction::MoveOrder { id, delta: -1 });
                                    }
                                })
                            };
                            let on_down = {
                                let editor = editor.clone();
                                Callback::from(move |_| {
                                    if let Some(id) = single_sel {
                                        editor.dispatch(EditorAction::MoveOrder { id, delta: 1 });
                                    }
                                })
                            };
                            html! {
                                <>
                                    <button class="icon-btn" disabled={single_sel.is_none()} title="Move selected layer up"
                                        onclick={on_up}>{ "↑" }</button>
                                    <button class="icon-btn" disabled={single_sel.is_none()} title="Move selected layer down"
                                        onclick={on_down}>{ "↓" }</button>
                                </>
                            }
                        }}
                        <button class="icon-btn" disabled={!can_group} title="Group (Ctrl+G)"
                            onclick={on_act(editor, || EditorAction::GroupSelected)}>{ "⊞" }</button>
                        <button class="icon-btn" disabled={!can_ungroup} title="Ungroup (Ctrl+Shift+G)"
                            onclick={on_act(editor, || EditorAction::UngroupSelected)}>{ "⊟" }</button>
                        <button class="icon-btn" disabled={!has_sel} title="Duplicate (Ctrl+D)"
                            onclick={on_act(editor, || EditorAction::DuplicateSelected)}>{ "⧉" }</button>
                        <button class="icon-btn" disabled={!has_sel} title="Delete (Del)"
                            onclick={on_act(editor, || EditorAction::DeleteSelected)}>{ "✕" }</button>
                    </div>
                </div>
                if tree_rows.is_empty() {
                    <p class="empty-msg">{ "No objects yet. Import an SVG/image or draw shapes from the toolbar." }</p>
                } else {
                    <ul
                        class="layer-list"
                        onscroll={{
                            let hover_tip = hover_tip.clone();
                            Callback::from(move |_| hover_tip.set(None))
                        }}
                        onmouseleave={{
                            let hover_tip = hover_tip.clone();
                            let on_hover = p.on_hover.clone();
                            Callback::from(move |_| {
                                hover_tip.set(None);
                                on_hover.emit(None);
                            })
                        }}
                    >{ for tree_rows }</ul>
                }
            </section>

            <section class="dock-card rules-card">
                <div class="dock-head">
                    <h3>{ "Color Rules & Order" }</h3>
                    <button class="tiny-btn" onclick={on_add_rule}>{ "+ Rule" }</button>
                </div>
                <ul
                    class="rule-list"
                    onmouseleave={{
                        let on_hover = p.on_hover.clone();
                        Callback::from(move |_| on_hover.emit(None))
                    }}
                >{ for rule_rows }</ul>
            </section>

            if let Some((x, y, msg, is_danger)) = (*hover_tip).as_ref() {
                <div
                    class={classes!("layer-hover-tip", is_danger.then_some("danger"))}
                    style={format!("left:{x:.0}px;top:{y:.0}px")}
                    role="tooltip"
                >
                    if *is_danger {
                        <span class="tip-icon">{ "✕" }</span>
                    } else {
                        <span class="tip-icon">{ "○" }</span>
                    }
                    <span>{ msg }</span>
                </div>
            }
        </aside>
    }
}
