mod drawing;
mod editor;
mod fields;
mod inspector;
mod layers;
mod link;
mod modals;
mod panel;
mod simulator;
mod sound;
mod stage;
mod studio_stage;
mod viewport;
mod webgl_video;
mod words;

use crate::editor::{on_act, EditorAction, EditorState, HoverTarget, Tool};
use crate::inspector::InspectorPanel;
use crate::layers::LayersPanel;
use crate::link::{use_link, Change};
use crate::modals::{roll_star_splash, ActiveModal, StarSplashConfig, StudioModals};
use crate::panel::{Shots, Steps};
use crate::simulator::Simulator;
use crate::stage::{Placing, Stage};
use crate::studio_stage::StudioStage;
use gloo_events::EventListener;
use gloo_net::http::Request;
use shared::{
    ClientMsg, ImportResponse, Level, Live, Phase, WorkspaceMode, STUDIO_EXPORT_SVG_PATH,
    STUDIO_IMPORT_IMAGE_PATH, STUDIO_IMPORT_SVG_PATH,
};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{Element, File, KeyboardEvent};
use yew::prelude::*;

#[derive(Properties, PartialEq)]
struct LampProps {
    name: &'static str,
    value: String,
    #[prop_or_default]
    tone: &'static str,
    #[prop_or_default]
    title: AttrValue,
}

#[function_component(Lamp)]
fn lamp(p: &LampProps) -> Html {
    html! {
        <div class={classes!("lamp", p.tone)} title={p.title.clone()}><dt>{ p.name }</dt><dd>{ &p.value }</dd></div>
    }
}

fn lamps(live: &Live) -> Html {
    let m = &live.machine;
    let laser = match (&m.problem, m.connected) {
        (_, true) if m.simulated => ("Sim", ""),
        (_, true) => ("Connected", "good"),
        _ => ("Offline", "bad"),
    };
    let door = match (m.door_open, live.door_ignored) {
        _ if !m.connected => ("—", ""),
        (true, true) => ("Open (OVR)", "busy"),
        (true, false) => ("Open", "bad"),
        (false, _) => ("Closed", "good"),
    };
    let pedal = match (m.pedal_down, live.armed) {
        _ if !m.connected => ("—", ""),
        (true, _) => ("Down", "busy"),
        (false, true) => ("Armed", "busy"),
        (false, false) => ("Safe", ""),
    };
    let head_z = crate::words::head_z_display(m);
    let cal = match live.calibration {
        shared::Calibration::Done => (format!("{:.2} px", live.camera_map.rms_px), "good"),
        shared::Calibration::Running => ("Running".into(), "busy"),
        shared::Calibration::Missing => ("Needed".into(), "bad"),
    };
    html! {
        <dl class="lamps">
            <Lamp name="Laser" value={laser.0} tone={laser.1} />
            <Lamp name="Door" value={door.0} tone={door.1} />
            <Lamp name="Pedal" value={pedal.0} tone={pedal.1} />
            <Lamp name="Head Z" value={head_z.lamp} tone={head_z.lamp_tone} title={head_z.tooltip} />
            <Lamp name="Cal" value={cal.0} tone={cal.1} />
            <Lamp name="Cam" value={format!("{:.0} fps", live.frames_per_second)}
                tone={if live.frames_per_second < 1.0 { "bad" } else { "" }} />
        </dl>
    }
}

fn is_typing_target(e: &KeyboardEvent) -> bool {
    let Some(target) = e.target().and_then(|t| t.dyn_into::<Element>().ok()) else {
        return false;
    };
    let tag = target.tag_name().to_ascii_uppercase();
    matches!(tag.as_str(), "INPUT" | "TEXTAREA" | "SELECT")
}

#[function_component(App)]
fn app() -> Html {
    let (state, send) = use_link();
    let editor = use_reducer(EditorState::default);
    let placing = use_state(|| None::<Placing>);
    let local_mode = use_state(|| WorkspaceMode::Studio);
    let modal = use_state(|| ActiveModal::None);
    let star_cfg = use_state(StarSplashConfig::default);
    let star_busy = use_state(|| false);
    let star_active = use_state(|| false);
    let was_marking = use_mut_ref(|| false);
    let hovered = use_state(|| None::<HoverTarget>);
    let last_sent_seq = use_mut_ref(|| 0u64);

    // Sync workspace mode from server live state when connected.
    {
        let local_mode = local_mode.clone();
        let server_mode = state.live.as_ref().map(|l| l.mode);
        use_effect_with(server_mode, move |m| {
            if let Some(m) = *m {
                local_mode.set(m);
            }
        });
    }

    // Sync incoming server Document into local editor state.
    {
        let editor = editor.clone();
        let server_doc = state.doc.clone();
        let doc_seq = state.doc_seq;
        let conn = state.connection;
        use_effect_with((doc_seq, conn), move |&(_, conn)| {
            if let Some(doc) = server_doc.as_ref() {
                editor.dispatch(EditorAction::SyncFromServer {
                    doc: (**doc).clone(),
                    connection: conn,
                });
            }
        });
    }

    // Push committed local edits to backend via WebSocket (never on drag frames).
    {
        let send = send.clone();
        let last_sent = last_sent_seq.clone();
        let seq = editor.commit_seq;
        let doc = editor.doc.clone();
        use_effect_with(seq, move |&seq| {
            if seq > *last_sent.borrow() {
                *last_sent.borrow_mut() = seq;
                send.emit(ClientMsg::UpdateDocument { doc: Box::new(doc) });
            }
        });
    }

    // Global keyboard shortcuts (Escape ALWAYS stops the laser regardless of focus).
    {
        let send = send.clone();
        let editor = editor.clone();
        let state = state.clone();
        let mode = *local_mode;
        use_effect_with(
            (
                mode,
                editor.selected.clone(),
                editor.frame_mode,
                editor.doc.version,
                state.live.as_ref().map(|l| l.framing),
            ),
            move |(mode, _, _, _, framing)| {
                let mode = *mode;
                let framing = framing.unwrap_or(false);
                let keys = EventListener::new(&window(), "keydown", move |e| {
                    let Some(ke) = e.dyn_ref::<KeyboardEvent>() else {
                        return;
                    };
                    let key = ke.key();
                    if key == "Escape" {
                        send.emit(ClientMsg::Stop);
                        return;
                    }
                    if mode != WorkspaceMode::Studio || is_typing_target(ke) {
                        return;
                    }
                    let ctrl = ke.ctrl_key() || ke.meta_key();
                    let shift = ke.shift_key();
                    match (ctrl, shift, key.as_str()) {
                        (true, false, "z" | "Z") => {
                            ke.prevent_default();
                            editor.dispatch(EditorAction::Undo);
                        }
                        (true, true, "z" | "Z") | (true, false, "y" | "Y") => {
                            ke.prevent_default();
                            editor.dispatch(EditorAction::Redo);
                        }
                        (true, false, "d" | "D") => {
                            ke.prevent_default();
                            editor.dispatch(EditorAction::DuplicateSelected);
                        }
                        (true, false, "g" | "G") => {
                            ke.prevent_default();
                            editor.dispatch(EditorAction::GroupSelected);
                        }
                        (true, true, "g" | "G") => {
                            ke.prevent_default();
                            editor.dispatch(EditorAction::UngroupSelected);
                        }
                        (true, false, "a" | "A") => {
                            ke.prevent_default();
                            editor.dispatch(EditorAction::SelectAll);
                        }
                        (false, _, "Delete" | "Backspace") => {
                            ke.prevent_default();
                            editor.dispatch(EditorAction::DeleteSelected);
                        }
                        (false, _, "v" | "V") => {
                            editor.dispatch(EditorAction::SetTool(Tool::Select))
                        }
                        (false, _, "h" | "H") => editor.dispatch(EditorAction::SetTool(Tool::Pan)),
                        (false, _, "r" | "R") => editor.dispatch(EditorAction::SetTool(Tool::Rect)),
                        (false, _, "o" | "O") => {
                            editor.dispatch(EditorAction::SetTool(Tool::Ellipse))
                        }
                        (false, _, "l" | "L") => editor.dispatch(EditorAction::SetTool(Tool::Line)),
                        (false, _, "p" | "P") => {
                            editor.dispatch(EditorAction::SetTool(Tool::Polygon))
                        }
                        (false, _, "t" | "T") => editor.dispatch(EditorAction::SetTool(Tool::Text)),
                        (false, _, "q" | "Q") => {
                            editor.dispatch(EditorAction::SetTool(Tool::QrCode))
                        }
                        (false, _, "f" | "F") => {
                            ke.prevent_default();
                            if framing {
                                send.emit(ClientMsg::frame_stop());
                            } else {
                                let polys = editor.frame_polygons(state.preview.as_deref());
                                if !polys.is_empty() {
                                    send.emit(ClientMsg::frame_polygons(polys));
                                }
                            }
                        }
                        (false, _, "ArrowLeft") => {
                            ke.prevent_default();
                            editor.dispatch(EditorAction::NudgeSelected(
                                if shift { -1.0 } else { -0.1 },
                                0.0,
                            ));
                        }
                        (false, _, "ArrowRight") => {
                            ke.prevent_default();
                            editor.dispatch(EditorAction::NudgeSelected(
                                if shift { 1.0 } else { 0.1 },
                                0.0,
                            ));
                        }
                        (false, _, "ArrowUp") => {
                            ke.prevent_default();
                            editor.dispatch(EditorAction::NudgeSelected(
                                0.0,
                                if shift { -1.0 } else { -0.1 },
                            ));
                        }
                        (false, _, "ArrowDown") => {
                            ke.prevent_default();
                            editor.dispatch(EditorAction::NudgeSelected(
                                0.0,
                                if shift { 1.0 } else { 0.1 },
                            ));
                        }
                        _ => {}
                    }
                });
                move || drop(keys)
            },
        );
    }

    // Existing Shots mode effects (corner placing reset & audio cues).
    {
        let placing = placing.clone();
        let tags = state
            .job
            .as_ref()
            .map(|j| (j.design.name.clone(), j.tags.clone()));
        use_effect_with(tags, move |_| placing.set(None));
    }
    {
        let (store, placing) = (state.dispatcher(), placing.clone());
        let moved = (*placing)
            .as_ref()
            .zip(state.live.as_ref())
            .is_some_and(|(p, live)| p.moved(&live.tags));
        use_effect_with(moved, move |moved| {
            if *moved {
                placing.set(None);
                let text = "The part moved, so its corners have to be placed again.";
                store.dispatch(Change::Say(Level::Warning, text.into()));
            }
        });
    }
    let phase = state
        .live
        .as_ref()
        .map(|l| std::mem::discriminant(&l.phase));
    {
        let live = state.live.clone();
        use_effect_with(phase, move |_| match live.as_ref().map(|l| &l.phase) {
            Some(Phase::Ready) => sound::play(&[660.0, 880.0]),
            Some(Phase::Marking { .. }) => sound::play(&[440.0]),
            Some(Phase::Finished) => sound::play(&[523.0, 659.0, 784.0, 1047.0]),
            Some(Phase::Fault { .. }) => sound::play(&[330.0, 220.0, 330.0, 220.0]),
            _ => {}
        });
    }
    // Star Splash pedal loop: after a clean Studio mark (Marking -> Disarmed), auto re-roll
    // a fresh random star splash (and optionally re-arm if enabled; never on Stop/Fault).
    {
        let live = state.live.clone();
        let mode = *local_mode;
        let star_cfg = star_cfg.clone();
        let star_busy = star_busy.clone();
        let star_active = star_active.clone();
        let was_marking = was_marking.clone();
        let store = state.dispatcher();
        use_effect_with(phase, move |_| match live.as_ref().map(|l| &l.phase) {
            Some(Phase::Marking { .. }) => {
                *was_marking.borrow_mut() = true;
            }
            Some(Phase::Disarmed) if *was_marking.borrow() => {
                *was_marking.borrow_mut() = false;
                if mode == WorkspaceMode::Studio && *star_active && star_cfg.auto_reroll {
                    let cfg = (*star_cfg).clone();
                    let arm = cfg.auto_rearm;
                    roll_star_splash(
                        cfg,
                        arm,
                        store.clone(),
                        star_busy.clone(),
                        star_active.clone(),
                        None,
                    );
                }
            }
            Some(Phase::Fault { .. } | Phase::Idle) | None => {
                *was_marking.borrow_mut() = false;
            }
            _ => {}
        });
    }

    // Upload callbacks for SVG & raster images into Studio.
    let make_importer = |endpoint: &'static str, kind_label: &'static str| {
        let store = state.dispatcher();
        let editor = editor.clone();
        let conn = state.connection;
        Callback::from(move |file: File| {
            let store = store.clone();
            let editor = editor.clone();
            let name = file.name();
            spawn_local(async move {
                let Ok(buf) = JsFuture::from(file.array_buffer()).await else {
                    store.dispatch(Change::Say(Level::Danger, format!("Could not read {name}")));
                    return;
                };
                let bytes = js_sys::Uint8Array::new(&buf).to_vec();
                let url = format!("{endpoint}?name={}", js_sys::encode_uri_component(&name));
                let res = Request::post(&url).body(bytes).unwrap().send().await;
                match res {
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
                                editor.dispatch(EditorAction::Select(added));
                            }
                            store.dispatch(Change::Say(
                                Level::Good,
                                format!("Imported {kind_label}: {name}"),
                            ));
                        }
                        Err(e) => store.dispatch(Change::Say(
                            Level::Danger,
                            format!("Invalid server response: {e}"),
                        )),
                    },
                    Ok(resp) => {
                        let msg = resp.text().await.unwrap_or_else(|_| "Import failed".into());
                        store.dispatch(Change::Say(Level::Danger, msg));
                    }
                    Err(e) => {
                        store.dispatch(Change::Say(Level::Danger, format!("Upload error: {e}")))
                    }
                }
            });
        })
    };

    let on_import_svg = make_importer(STUDIO_IMPORT_SVG_PATH, "SVG");
    let on_import_image = make_importer(STUDIO_IMPORT_IMAGE_PATH, "Image");

    let switch_mode = |target: WorkspaceMode| {
        let send = send.clone();
        let local_mode = local_mode.clone();
        Callback::from(move |_| {
            local_mode.set(target);
            send.emit(ClientMsg::SetMode { mode: target });
        })
    };

    let tool_btn = |t: Tool, label: &'static str, key: &'static str, title: &'static str| {
        let editor = editor.clone();
        let active = editor.tool == t;
        html! {
            <button
                class={classes!("tool-btn", active.then_some("active"))}
                {title}
                onclick={move |_| editor.dispatch(EditorAction::SetTool(t))}
            >
                <span>{ label }</span><kbd>{ key }</kbd>
            </button>
        }
    };

    let place = {
        let placing = placing.clone();
        Callback::from(move |corners| {
            if let Some(p) = (*placing).clone() {
                placing.set(Some(Placing { corners, ..p }));
            }
        })
    };
    let toasts = state.toasts.iter().map(|t| {
        let store = state.dispatcher();
        let id = t.id;
        let class = match t.level {
            Level::Info => "info",
            Level::Good => "good",
            Level::Warning => "warning",
            Level::Danger => "danger",
        };
        html! {
            <li key={id} {class}>
                <span>{ &t.text }</span>
                <button aria-label="Dismiss" onclick={move |_| store.dispatch(Change::Dismiss(id))}>{ "×" }</button>
            </li>
        }
    });

    let problem = state
        .live
        .as_ref()
        .and_then(|l| l.machine.problem.clone().filter(|_| !l.machine.connected));

    html! {
        <>
            <header class="top studio-top">
                <div class="brand-group">
                    <div class="brand-title">
                        <h1>{ "Starpress" }</h1>
                        <span
                            class="build-ver"
                            title={format!("Starpress v{} ({})", shared::BUILD_VERSION, shared::BUILD_GIT_FULL)}
                        >{ shared::BUILD_LABEL }</span>
                    </div>
                    <div class="mode-switch" role="tablist" aria-label="Workspace mode">
                        <button
                            class={classes!((*local_mode == WorkspaceMode::Studio).then_some("active"))}
                            onclick={switch_mode(WorkspaceMode::Studio)}
                        >{ "Studio" }</button>
                        <button
                            class={classes!((*local_mode == WorkspaceMode::Shots).then_some("active"))}
                            onclick={switch_mode(WorkspaceMode::Shots)}
                        >{ "Guided Shots" }</button>
                    </div>
                </div>

                if *local_mode == WorkspaceMode::Studio {
                    <div class="figma-toolbar" role="toolbar" aria-label="Drawing tools">
                        { tool_btn(Tool::Select, "↖", "V", "Select & Transform (V)") }
                        { tool_btn(Tool::Pan, "✋", "H", "Pan Viewport (H)") }
                        <span class="tb-sep" />
                        { tool_btn(Tool::Rect, "▭", "R", "Rectangle (R)") }
                        { tool_btn(Tool::Ellipse, "◯", "O", "Ellipse / Circle (O)") }
                        { tool_btn(Tool::Line, "╱", "L", "Line (L)") }
                        { tool_btn(Tool::Polygon, "⬡", "P", "Polygon (P)") }
                        { tool_btn(Tool::Text, "T", "T", "Vector Text (T)") }
                        { tool_btn(Tool::QrCode, "▦", "Q", "QR Code (Q)") }
                        <span class="tb-sep" />
                        <button class="tool-btn" disabled={!editor.can_undo()} title="Undo (Ctrl+Z)"
                            onclick={on_act(&editor, || EditorAction::Undo)}>{ "↶" }</button>
                        <button class="tool-btn" disabled={!editor.can_redo()} title="Redo (Ctrl+Shift+Z)"
                            onclick={on_act(&editor, || EditorAction::Redo)}>{ "↷" }</button>
                        <span class="tb-sep" />
                        <button
                            class={classes!(
                                "tool-btn",
                                "pro-btn",
                                (*star_active && star_cfg.auto_reroll).then_some("star-auto")
                            )}
                            title={if *star_active && star_cfg.auto_reroll {
                                "Star Splash settings (Auto re-roll ON after each pedal mark)"
                            } else {
                                "Random Star Splash generator & pedal loop settings"
                            }}
                            onclick={{
                                let modal = modal.clone();
                                Callback::from(move |_| modal.set(ActiveModal::StarSplash))
                            }}
                        >{ "★ Stars" }</button>
                        <button
                            class="tool-btn pro-btn"
                            disabled={*star_busy || matches!(state.live.as_ref().map(|l| &l.phase), Some(Phase::Marking { .. }))}
                            title="1-click: roll a fresh random Star Splash onto the bed"
                            onclick={{
                                let star_cfg = star_cfg.clone();
                                let store = state.dispatcher();
                                let star_busy = star_busy.clone();
                                let star_active = star_active.clone();
                                Callback::from(move |_| {
                                    roll_star_splash(
                                        (*star_cfg).clone(),
                                        false,
                                        store.clone(),
                                        star_busy.clone(),
                                        star_active.clone(),
                                        None,
                                    );
                                })
                            }}
                        >{ if *star_busy { "…" } else { "↻ Roll" } }</button>
                        <span class="tb-sep" />
                        <button class="tool-btn pro-btn" title="Generate UV Material Test Matrix"
                            onclick={{
                                let modal = modal.clone();
                                Callback::from(move |_| modal.set(ActiveModal::TestGrid))
                            }}>{ "Grid" }</button>
                        <button class="tool-btn pro-btn" title="Saved Studio Projects"
                            onclick={{
                                let modal = modal.clone();
                                Callback::from(move |_| modal.set(ActiveModal::Projects))
                            }}>{ "Projects" }</button>
                        <a class="tool-btn pro-btn" href={STUDIO_EXPORT_SVG_PATH} download="starpress-studio.svg"
                            title="Export Studio Document as physical-mm SVG">{ "Export" }</a>
                        <button class="tool-btn pro-btn" title="Shop Run History Log"
                            onclick={{
                                let modal = modal.clone();
                                Callback::from(move |_| modal.set(ActiveModal::History))
                            }}>{ "Log" }</button>
                    </div>
                }

                { state.live.as_ref().map(|l| lamps(l)) }

                <button class="stop" onclick={send.reform(|_| ClientMsg::Stop)}>
                    { "Stop" }<kbd>{ "Esc" }</kbd>
                </button>
            </header>

            if *local_mode == WorkspaceMode::Studio {
                <main class="studio-layout">
                    <LayersPanel
                        editor={editor.clone()}
                        preview={state.preview.clone()}
                        on_hover={{
                            let hovered = hovered.clone();
                            Callback::from(move |target| hovered.set(target))
                        }}
                        on_import_svg={on_import_svg.clone()}
                        on_import_image={on_import_image.clone()}
                    />
                    <StudioStage
                        state={state.clone()}
                        editor={editor.clone()}
                        send={send.clone()}
                        hovered={*hovered}
                        {on_import_svg}
                        {on_import_image}
                    />
                    <InspectorPanel
                        state={state.clone()}
                        editor={editor.clone()}
                        send={send.clone()}
                    />
                </main>
            } else {
                <main>
                    <div class="view">
                        <Stage state={state.clone()} send={send.clone()}
                            corners={(*placing).as_ref().map(|p| p.corners)} {place} />
                    </div>
                    <aside>
                        if let Some(problem) = problem {
                            <section class="card fault"><h3>{ "The laser is not connected" }</h3><p>{ problem }</p></section>
                        }
                        <Steps state={state.clone()} send={send.clone()} placing={placing.clone()} />
                        <Shots state={state.clone()} send={send.clone()} {placing} />
                        <Simulator state={state.clone()} {send} />
                    </aside>
                </main>
            }
            <StudioModals
                active={*modal}
                on_close={{
                    let modal = modal.clone();
                    Callback::from(move |_| modal.set(ActiveModal::None))
                }}
                editor={editor.clone()}
                state={state.clone()}
                star_cfg={star_cfg.clone()}
                star_busy={star_busy.clone()}
                star_active={star_active.clone()}
            />
            <ul class="toasts" aria-live="polite">{ for toasts }</ul>
        </>
    }
}

fn window() -> web_sys::EventTarget {
    web_sys::window().expect("a browser window").into()
}

fn main() {
    yew::Renderer::<App>::new().render();
}
