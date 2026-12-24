//! Hands, pedal and door for the pretend workbench.

use crate::link::State;
use shared::{Bench, ClientMsg};
use yew::prelude::*;

#[derive(Properties, PartialEq)]
pub struct Props {
    pub state: UseReducerHandle<State>,
    pub send: Callback<ClientMsg>,
}

#[function_component(Simulator)]
pub fn simulator(p: &Props) -> Html {
    let Some(bench) = p.state.bench else {
        return html! {};
    };
    let set = |change: fn(&mut Bench)| {
        let send = p.send.clone();
        let mut bench = bench;
        change(&mut bench);
        Callback::from(move |()| send.emit(ClientMsg::Bench { bench }))
    };
    let press = set(|b| b.pedal_down = true);
    let release = set(|b| b.pedal_down = false);
    let let_go = {
        let release = release.clone();
        Callback::from(move |_: PointerEvent| {
            if bench.pedal_down {
                release.emit(());
            }
        })
    };
    let guidance = p.state.live.as_ref().and_then(|l| l.guidance.clone());
    let follow = guidance.filter(|g| !g.fits).map(|g| {
        let send = p.send.clone();
        let mut bench = bench;
        if g.turn == 0.0 {
            bench.centre.x -= g.down;
            bench.centre.y -= g.right;
        } else {
            bench.angle += g.turn;
        }
        Callback::from(move |_: MouseEvent| send.emit(ClientMsg::Bench { bench }))
    });
    html! {
        <section class="card simulator">
            <h3>{ "Pretend workbench" }</h3>
            <p>{ "No laser is attached. Drag the part in the picture." }</p>
            <div class="row">
                <button class="pedal" onpointerdown={press.reform(|_| ())}
                    onpointerup={release.reform(|_| ())} onpointerleave={let_go}>
                    { "Hold the pedal" }
                </button>
                <button disabled={follow.is_none()} onclick={follow.unwrap_or_default()}>
                    { "Follow the arrow" }
                </button>
            </div>
            <div class="row">
                <button onclick={set(|b| b.angle -= 0.0873).reform(|_| ())}>{ "Turn left 5°" }</button>
                <button onclick={set(|b| b.angle += 0.0873).reform(|_| ())}>{ "Turn right 5°" }</button>
            </div>
            <div class="row">
                <button aria-pressed={bench.hand.to_string()} onclick={set(|b| b.hand = !b.hand).reform(|_| ())}>
                    { if bench.hand { "Take hand away" } else { "Reach in" } }
                </button>
                <button aria-pressed={bench.door_open.to_string()} onclick={set(|b| b.door_open = !b.door_open).reform(|_| ())}>
                    { if bench.door_open { "Close the door" } else { "Open the door" } }
                </button>
            </div>
        </section>
    }
}
