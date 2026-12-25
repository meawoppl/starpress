//! The steps beside the picture: what is done, what comes next and the buttons for it.

use crate::drawing::Drawing;
use crate::link::{Change, State};
use crate::sound;
use crate::stage::{Corners, Placing};
use crate::words::{duration, learned, plural};
use gloo_net::http::Request;
use shared::{
    Bounds, Calibration, ClientMsg, Level, Live, Phase, Point, Shot, ShotStatus, DESIGNS_PATH,
    VIEWS_WANTED,
};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{HtmlInputElement, HtmlSelectElement};
use yew::prelude::*;

#[derive(Properties, PartialEq)]
pub struct Props {
    pub state: UseReducerHandle<State>,
    pub send: Callback<ClientMsg>,
    pub placing: UseStateHandle<Option<Placing>>,
}

fn busy(live: &Live) -> bool {
    matches!(live.phase, Phase::Checking | Phase::Marking { .. })
}

/// A first guess at the face: a little more than the box around its tags.
fn guess(live: &Live) -> Corners {
    let (w, h) = (f64::from(live.picture.0), f64::from(live.picture.1));
    let tags = Bounds::of(live.tags.iter().flat_map(|t| t.corners));
    let guess = tags.unwrap_or(Bounds {
        min: Point::new(w * 0.2, h * 0.2),
        max: Point::new(w * 0.8, h * 0.8),
    });
    guess
        .grow(30.0)
        .corners()
        .map(|p| Point::new(p.x.clamp(20.0, w - 20.0), p.y.clamp(20.0, h - 20.0)))
}

#[derive(Properties, PartialEq)]
struct DoorProps {
    ignored: UseStateHandle<bool>,
}

#[function_component(DoorChoice)]
fn door_choice(p: &DoorProps) -> Html {
    let toggle = {
        let ignored = p.ignored.clone();
        Callback::from(move |_: Event| ignored.set(!*ignored))
    };
    html! {
        <div class="door-choice">
            <label>
                <input type="checkbox" checked={*p.ignored} onchange={toggle} />
                { "Work with the door open" }
            </label>
            if *p.ignored {
                <p class="warning">{ "Nothing will stop the beam if someone reaches in. Everyone in the room needs 355 nm eyewear." }</p>
            }
        </div>
    }
}

#[derive(Properties, PartialEq)]
struct StepProps {
    title: String,
    done: bool,
    now: bool,
    #[prop_or_default]
    note: String,
    children: Html,
}

#[function_component(Step)]
fn step(p: &StepProps) -> Html {
    let state = match (p.now, p.done) {
        (true, _) => "now",
        (_, true) => "done",
        _ => "later",
    };
    html! {
        <li class={state} aria-current={p.now.then_some("step")}>
            <header><h3>{ &p.title }</h3><span>{ &p.note }</span></header>
            { p.children.clone() }
        </li>
    }
}

#[function_component(Steps)]
pub fn steps(p: &Props) -> Html {
    let ignore_door = use_state(|| false);
    let leaving = use_state(|| false);
    {
        let leaving = leaving.clone();
        let job = p.state.job.as_ref().map(|j| j.design.name.clone());
        use_effect_with(job, move |_| leaving.set(false));
    }
    let state = &p.state;
    let Some(live) = state.live.clone() else {
        return html! {};
    };
    let job = state.job.clone();
    let say = |message: ClientMsg| p.send.reform(move |_: MouseEvent| message.clone());
    let busy = busy(&live) || !state.online;
    let calibrated = live.calibration == Calibration::Done;
    let calibrating = live.calibration == Calibration::Running;
    let known = learned(job.as_deref());
    let placing = p.placing.is_some();
    let begun = job.as_ref().is_some_and(|j| {
        let marked = |s: &Shot| matches!(s.status, ShotStatus::Done | ShotStatus::Interrupted);
        j.shots.iter().any(marked)
    });

    let choose = {
        let send = p.send.clone();
        Callback::from(move |e: Event| {
            let select: HtmlSelectElement = e.target_unchecked_into();
            send.emit(match select.value() {
                none if none.is_empty() => ClientMsg::Close,
                design => ClientMsg::Load { design },
            });
        })
    };
    let upload = {
        let store = state.dispatcher();
        Callback::from(move |e: Event| {
            let input: HtmlInputElement = e.target_unchecked_into();
            let Some(file) = input.files().and_then(|f| f.get(0)) else {
                return;
            };
            input.set_value("");
            let store = store.clone();
            spawn_local(async move {
                let name = file.name();
                let name = name.strip_suffix(".svg").unwrap_or(&name).to_string();
                let text = JsFuture::from(file.text()).await.ok();
                let text = text.and_then(|t| t.as_string()).unwrap_or_default();
                let path = format!("{DESIGNS_PATH}/{}", js_sys::encode_uri_component(&name));
                let sent = match Request::post(&path).body(text) {
                    Ok(request) => request.send().await,
                    Err(e) => Err(e),
                };
                store.dispatch(match sent {
                    Ok(a) if a.ok() => Change::Say(Level::Good, format!("Added {name}.")),
                    Ok(a) => {
                        let why = a.text().await.unwrap_or_default();
                        Change::Say(Level::Danger, format!("{name} was not added: {why}"))
                    }
                    Err(e) => Change::Say(Level::Danger, format!("{name} was not added: {e}")),
                });
            });
        })
    };
    let current = job.as_ref().map(|j| j.design.name.clone());
    let design = html! {
        <Step title="Design" done={job.is_some()} now={calibrated && job.is_none()}
            note={job.as_ref().map(|j| format!("{:.0} × {:.0} mm", j.design.width, j.design.height)).unwrap_or_default()}>
            <div class="row">
                <select onchange={choose} disabled={busy || begun} aria-label="Design">
                    <option value="" selected={current.is_none()}>{ "None" }</option>
                    { for state.designs.iter().map(|n| html! {
                        <option value={n.clone()} selected={Some(n) == current.as_ref()}>{ n }</option>
                    }) }
                </select>
                <label class="button">{ "Add SVG" }
                    <input type="file" accept=".svg" onchange={upload} />
                </label>
            </div>
        </Step>
    };

    let calibrate_pointer = {
        let send = p.send.clone();
        Callback::from(move |_: MouseEvent| {
            send.emit(ClientMsg::CalibratePointer);
        })
    };
    let calibrate_dots = {
        let (send, ignore_door) = (p.send.clone(), *ignore_door);
        Callback::from(move |_: MouseEvent| {
            sound::unlock();
            send.emit(ClientMsg::Calibrate { ignore_door });
        })
    };
    let half_done = begun && live.phase != Phase::Finished;
    let camera = html! {
        <Step title="Camera" done={calibrated} now={!calibrated}
            note={if calibrated { "Matched to the laser" } else { "" }}>
            if calibrating {
                <button onclick={say(ClientMsg::Disarm)} disabled={busy}>{ "Cancel" }</button>
            } else if !calibrated {
                <p>{ "Sweeps the safe red pilot dot across 25 points to map the camera (UV laser stays off, no scrap needed). Re-run whenever head height changes." }</p>
                <button class="main" onclick={calibrate_pointer} disabled={busy || !live.machine.connected}>{ "Calibrate with Red Pointer" }</button>
                <details>
                    <summary>{ "Or mark 80 UV dots on scrap" }</summary>
                    <DoorChoice ignored={ignore_door.clone()} />
                    <button class="quiet" onclick={calibrate_dots} disabled={busy || !live.machine.connected}>{ "Arm the pedal for the dots" }</button>
                </details>
            } else if !half_done && !live.armed {
                <button class="quiet" onclick={calibrate_pointer} disabled={busy || placing || !live.machine.connected}>{ "Re-calibrate (Red Dot)" }</button>
            }
        </Step>
    };

    let start = {
        let (placing, live) = (p.placing.clone(), live.clone());
        Callback::from(move |_: MouseEvent| {
            placing.set(Some(Placing {
                corners: guess(&live),
                tags: live.tags.clone(),
            }));
        })
    };
    let cancel = {
        let placing = p.placing.clone();
        Callback::from(move |_: MouseEvent| placing.set(None))
    };
    let rotate = {
        let placing = p.placing.clone();
        Callback::from(move |_: MouseEvent| {
            if let Some(mut now) = (*placing).clone() {
                now.corners.rotate_right(1);
                placing.set(Some(now));
            }
        })
    };
    let learn = {
        let (placing, send) = (p.placing.clone(), p.send.clone());
        Callback::from(move |_: MouseEvent| {
            if let Some(Placing { corners, tags }) = (*placing).clone() {
                send.emit(ClientMsg::LearnTags {
                    face_corners: corners,
                    tags,
                });
            }
        })
    };
    let enough = live.views >= VIEWS_WANTED;
    let tags_now = calibrated && job.is_some() && !known;
    let count = job.as_ref().map_or(0, |j| j.tags.tags.len());
    let tags = html! {
        <Step title="Tags" done={known} now={tags_now || placing}
            note={if known { format!("{count} learned") } else { String::new() }}>
            if placing {
                <p>{ "Drag each corner until the artwork sits right. Arrow keys move the last one a pixel at a time." }</p>
                <button class="main" onclick={learn} disabled={busy || live.tags.len() < 2}>{ "The corners are right" }</button>
                <div class="row">
                    <button onclick={rotate}>{ "Turn artwork 90°" }</button>
                    <button onclick={cancel}>{ "Cancel" }</button>
                </div>
            } else if tags_now {
                <p>{ "Stick at least two tags near opposite edges of the face. Then slide it around so the lens can be measured." }</p>
                <div class="views" role="img" aria-label={format!("{} of {VIEWS_WANTED} places seen", live.views)}>
                    { for (0..VIEWS_WANTED).map(|i| html! { <i class={(i < live.views).then_some("seen")} /> }) }
                </div>
                <button class={enough.then_some("main")} onclick={start} disabled={busy || live.tags.len() < 2}>
                    { if enough { "Place the corners" } else { "Place the corners now, less exact" } }
                </button>
            } else if known && !begun && !live.armed {
                <button class="quiet" onclick={start} disabled={busy}>{ "Place the corners again" }</button>
            }
        </Step>
    };

    let arm = {
        let (send, ignore_door) = (p.send.clone(), *ignore_door);
        Callback::from(move |_: MouseEvent| {
            sound::unlock();
            send.emit(ClientMsg::Arm { ignore_door });
        })
    };
    let leave = {
        let leaving = leaving.clone();
        Callback::from(move |_: MouseEvent| leaving.set(!*leaving))
    };
    let finished = live.phase == Phase::Finished;
    let shots = job.as_ref().map_or((0, 0, 0.0), |j| {
        let waiting = j.shots.iter().filter(|s| s.status == ShotStatus::Waiting);
        let (left, seconds) = waiting.fold((0, 0.0), |(n, t), s| (n + 1, t + s.seconds));
        (left, j.shots.len(), seconds)
    });
    let ready = calibrated && known && !finished;
    let marking = html! {
        <Step title="Marking" done={finished} now={ready && !placing}
            note={if known && !finished { format!("{} left, {}", plural(shots.0, "shot"), duration(shots.2)) } else { String::new() }}>
            if ready && live.armed {
                if live.door_ignored {
                    <p class="warning">{ "The door switch is ignored. Eyewear on, everyone." }</p>
                }
                <button onclick={say(ClientMsg::Disarm)}>{ "Turn the pedal off" }</button>
                <button class="quiet" onclick={arm} disabled={busy}>{ "Take a new clear picture" }</button>
            } else if ready && !placing {
                <p>{ "Lay the part in view with nothing on it. That picture is what I compare with to notice hands." }</p>
                <DoorChoice ignored={ignore_door.clone()} />
                <button class="main" onclick={arm} disabled={busy || live.tracking.is_none() || !live.machine.connected}>{ "Arm the pedal" }</button>
            } else if finished {
                <button onclick={say(ClientMsg::Close)}>{ "Put this job away" }</button>
            }
            if begun && !finished && !live.armed {
                if *leaving {
                    <p class="warning">{ "Which pieces are marked will be forgotten. This part cannot be continued afterwards." }</p>
                    <div class="row">
                        <button class="danger" onclick={say(ClientMsg::Close)} disabled={busy}>{ "Forget this part" }</button>
                        <button onclick={leave}>{ "Keep it" }</button>
                    </div>
                } else {
                    <button class="quiet" onclick={leave} disabled={busy}>{ "Give up on this part" }</button>
                }
            }
        </Step>
    };

    if let Phase::Fault { id: fault, .. } = live.phase {
        return html! {
            <section class="card fault">
                <h3>{ "Look before you clear this" }</h3>
                <p>{ "Check that the beam is off, nothing is smoking and the part has not moved. Then clear the fault here. Unfinished pieces are set aside and never repeated by themselves." }</p>
                <button class="main" onclick={say(ClientMsg::Inspected { fault })} disabled={!state.online}>{ "I have inspected the machine" }</button>
            </section>
        };
    }
    html! { <ol class="card steps">{ camera }{ design }{ tags }{ marking }</ol> }
}

#[derive(Properties, PartialEq)]
struct RowProps {
    shot: Shot,
    number: usize,
    current: bool,
    locked: bool,
    send: Callback<ClientMsg>,
}

#[function_component(Row)]
fn row(p: &RowProps) -> Html {
    let sure = use_state(|| false);
    let shot = p.shot.id;
    let say = |message: ClientMsg| p.send.reform(move |_: MouseEvent| message.clone());
    let what = match (p.shot.graphics, p.shot.items.len()) {
        (0, n) => plural(n, "loose piece"),
        (1, 1) => "Graphic".into(),
        (g, n) if g as usize == n => plural(n, "small graphic"),
        (_, n) => format!("Graphic and {}", plural(n, "piece")),
    };
    let (class, status) = match p.shot.status {
        ShotStatus::Waiting if p.current => ("current", "Next"),
        ShotStatus::Waiting => ("waiting", ""),
        ShotStatus::Done => ("done", "Done"),
        ShotStatus::Skipped => ("skipped", "Skipped"),
        ShotStatus::Interrupted => ("cut", "Cut short"),
    };
    let ask = {
        let sure = sure.clone();
        Callback::from(move |_: MouseEvent| sure.set(!*sure))
    };
    let actions = match p.shot.status {
        _ if p.locked => html! {},
        ShotStatus::Waiting => html! {
            <>
                if !p.current {
                    <button onclick={say(ClientMsg::Select { shot })}>{ "Do next" }</button>
                }
                <button onclick={say(ClientMsg::Skip { shot })}>{ "Skip" }</button>
            </>
        },
        ShotStatus::Skipped => html! {
            <button onclick={say(ClientMsg::Redo { shot })}>{ "Bring back" }</button>
        },
        _ if *sure => html! {
            <>
                <button class="danger" onclick={say(ClientMsg::Redo { shot })}>{ "Mark on top" }</button>
                <button onclick={ask}>{ "Keep" }</button>
            </>
        },
        _ => html! { <button onclick={ask}>{ "Repeat" }</button> },
    };
    html! {
        <li {class}>
            <b>{ p.number }</b>
            <div><span>{ what }</span><small>{ duration(p.shot.seconds) }</small></div>
            if !status.is_empty() { <em>{ status }</em> }
            <div class="actions">{ actions }</div>
        </li>
    }
}

/// The face with every shot on it, and the list of them.
#[function_component(Shots)]
pub fn shots(p: &Props) -> Html {
    let state = &p.state;
    let (Some(live), Some((job, art))) = (state.live.clone(), state.drawing()) else {
        return html! {};
    };
    let (w, h) = (job.design.width, job.design.height);
    let locked = busy(&live) || !state.online || matches!(live.phase, Phase::Fault { .. });
    let numbered = job.shots.iter().enumerate();
    let waiting = numbered.filter(|(_, s)| s.status == ShotStatus::Waiting);
    let frames = waiting.map(|(i, s)| {
        let current = Some(s.id) == live.shot;
        let b = s.bounds.grow(1.0);
        let shot = s.id;
        let select = p
            .send
            .reform(move |_: MouseEvent| ClientMsg::Select { shot });
        html! {
            <g class={classes!("frame", current.then_some("current"))}
                onclick={(!locked).then_some(select)}>
                <rect x={b.min.x.to_string()} y={b.min.y.to_string()}
                    width={b.width().to_string()} height={b.height().to_string()} rx="1.5" />
                <text x={(b.min.x + 2.0).to_string()} y={(if b.min.y > 7.0 { b.min.y - 1.2 } else { b.max.y + 6.0 }).to_string()}>{ i + 1 }</text>
            </g>
        }
    });
    let rows = job.shots.iter().enumerate().map(|(i, shot)| {
        html! {
            <Row key={shot.id} shot={shot.clone()} number={i + 1} {locked}
                current={Some(shot.id) == live.shot} send={p.send.clone()} />
        }
    });
    html! {
        <section class="card shots">
            <header>
                <h3>{ &job.design.name }</h3>
                if !job.covered.is_empty() {
                    <span>{ format!("{} under tags", plural(job.covered.len(), "piece")) }</span>
                }
            </header>
            <svg class="map" viewBox={format!("-2 -2 {} {}", w + 4.0, h + 4.0)}>
                <Drawing job={job.clone()} {art} />
                { for frames }
            </svg>
            <ol>{ for rows }</ol>
        </section>
    }
}
