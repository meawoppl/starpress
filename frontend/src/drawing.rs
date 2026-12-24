//! The artwork, drawn the same way over the video and on the map.

use shared::{Art, Job, Shade, ShotStatus};
use std::rc::Rc;
use yew::prelude::*;

#[derive(Properties, PartialEq)]
pub struct Props {
    pub job: Rc<Job>,
    pub art: Rc<Art>,
    /// The pieces the pedal would mark now, in ascending order.
    #[prop_or_default]
    pub hot: Vec<u32>,
}

fn shade(shade: Shade) -> &'static str {
    match shade {
        Shade::White => "white",
        Shade::Silver => "silver",
        Shade::Grey => "grey",
        Shade::Dark => "dark",
    }
}

/// Paths in face millimetres, to go inside an `<svg>` with that view box.
#[function_component(Drawing)]
pub fn drawing(p: &Props) -> Html {
    let states = use_memo(p.job.clone(), |job| {
        let mut states = vec!["left"; p.art.items.len()];
        let past = job.shots.iter().filter_map(|s| match s.status {
            ShotStatus::Waiting => None,
            ShotStatus::Done => Some((&s.items, "done")),
            ShotStatus::Skipped => Some((&s.items, "skipped")),
            ShotStatus::Interrupted => Some((&s.items, "cut")),
        });
        for (items, state) in past.chain([(&job.covered, "covered")]) {
            for &i in items {
                if let Some(s) = states.get_mut(i as usize) {
                    *s = state;
                }
            }
        }
        states
    });
    let items = p.art.items.iter().enumerate().map(|(i, item)| {
        let hot = p.hot.binary_search(&(i as u32)).is_ok();
        let state = if hot { "hot" } else { states[i] };
        html! {
            <path
                class={classes!(state, shade(item.shade))}
                d={item.path.clone()}
                fill-rule={if item.even_odd { "evenodd" } else { "nonzero" }}
            />
        }
    });
    html! {
        <g class="drawing">
            <path class="edge" d={p.art.reference.clone()} />
            { for items }
        </g>
    }
}
