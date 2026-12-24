//! The connection to the Pi and everything it has told us.

use futures_channel::mpsc::{unbounded, UnboundedReceiver};
use futures_util::{pin_mut, select, FutureExt, StreamExt};
use gloo_net::http::Request;
use gloo_timers::future::sleep;
use shared::{
    AppSocket, Art, Bench, ClientMsg, Document, Job, Level, Live, ServerMsg, ToolpathPreview,
    ART_PATH,
};
use std::rc::Rc;
use std::time::Duration;
use wasm_bindgen_futures::spawn_local;
use yew::prelude::*;

/// Updates come ten times a second, so this much silence means the link is gone.
const SILENCE: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_secs(1);
const TOAST: Duration = Duration::from_secs(8);
const MOST_TOASTS: usize = 4;

#[derive(Clone, PartialEq)]
pub struct Toast {
    pub id: u32,
    pub level: Level,
    pub text: String,
}

#[derive(Clone, PartialEq, Default)]
pub struct State {
    pub online: bool,
    /// Counts connections, so the video can be asked for again after each.
    pub connection: u32,
    pub live: Option<Rc<Live>>,
    pub job: Option<Rc<Job>>,
    pub art: Option<Rc<Art>>,
    pub doc: Option<Rc<Document>>,
    /// Incremented on every ServerMsg::Document arrival so refusal resends with the same version still notify the editor.
    pub doc_seq: u64,
    pub preview: Option<Rc<ToolpathPreview>>,
    pub designs: Vec<String>,
    pub bench: Option<Bench>,
    pub toasts: Vec<Toast>,
    toast_id: u32,
}

pub enum Change {
    Online,
    Offline,
    Heard(ServerMsg),
    Drawn(Art),
    LocalDoc(Document),
    Say(Level, String),
    Dismiss(u32),
}

impl Reducible for State {
    type Action = Change;

    fn reduce(self: Rc<Self>, change: Change) -> Rc<Self> {
        let mut s = (*self).clone();
        match change {
            Change::Online => {
                s.online = true;
                s.connection += 1;
            }
            Change::Offline => s.online = false,
            Change::Heard(message) => match message {
                ServerMsg::Live(live) => s.live = Some(Rc::new(*live)),
                ServerMsg::Job { job } => s.job = job.map(|j| Rc::new(*j)),
                ServerMsg::Designs { names } => s.designs = names,
                ServerMsg::Bench { bench } => s.bench = Some(bench),
                ServerMsg::Notice { level, text } => s.say(level, text),
                ServerMsg::Document { doc } => {
                    s.doc = Some(Rc::new(*doc));
                    s.doc_seq += 1;
                }
                ServerMsg::StudioPreview { preview } => s.preview = Some(Rc::new(*preview)),
            },
            Change::Drawn(art) => s.art = Some(Rc::new(art)),
            Change::LocalDoc(doc) => s.doc = Some(Rc::new(doc)),
            Change::Say(level, text) => s.say(level, text),
            Change::Dismiss(id) => s.toasts.retain(|t| t.id != id),
        }
        Rc::new(s)
    }
}

impl State {
    fn say(&mut self, level: Level, text: String) {
        self.toasts.retain(|t| t.text != text);
        self.toast_id += 1;
        self.toasts.push(Toast {
            id: self.toast_id,
            level,
            text,
        });
        let extra = self.toasts.len().saturating_sub(MOST_TOASTS);
        self.toasts.drain(..extra);
    }

    /// The artwork, once it belongs to the loaded design.
    pub fn drawing(&self) -> Option<(Rc<Job>, Rc<Art>)> {
        let (job, art) = (self.job.clone()?, self.art.clone()?);
        (job.design.name == art.design).then_some((job, art))
    }
}

type Store = UseReducerDispatcher<State>;

async fn talk(store: &Store, outbox: &mut UnboundedReceiver<ClientMsg>) {
    let Ok(connection) = ws_bridge::yew_client::connect::<AppSocket>() else {
        return;
    };
    let (mut tx, mut rx) = connection.split();
    let mut online = false;
    loop {
        let heard = rx.recv().fuse();
        let quiet = sleep(SILENCE).fuse();
        let mut to_send = outbox.next();
        pin_mut!(heard, quiet);
        select! {
            message = heard => match message {
                Some(Ok(message)) => {
                    if !online {
                        // Clicks made while cut off must not take effect now.
                        while outbox.try_recv().is_ok() {}
                        online = true;
                        store.dispatch(Change::Online);
                    }
                    store.dispatch(Change::Heard(message));
                }
                _ => return,
            },
            message = to_send => {
                let Some(message) = message else { return };
                if online && tx.send(message).await.is_err() {
                    return;
                }
            }
            () = quiet => return,
        }
    }
}

#[hook]
pub fn use_link() -> (UseReducerHandle<State>, Callback<ClientMsg>) {
    let state = use_reducer(State::default);
    let send = {
        let store = state.dispatcher();
        use_memo((), move |()| {
            let (tx, mut outbox) = unbounded();
            spawn_local(async move {
                loop {
                    talk(&store, &mut outbox).await;
                    store.dispatch(Change::Offline);
                    sleep(RETRY).await;
                }
            });
            Callback::from(move |message| {
                let _ = tx.unbounded_send(message);
            })
        })
    };

    let store = state.dispatcher();
    let design = state.job.as_ref().map(|j| j.design.name.clone());
    use_effect_with((design, state.connection), move |(design, _)| {
        if design.is_some() {
            spawn_local(async move {
                let answer = match Request::get(ART_PATH).send().await {
                    Ok(answer) => answer.json::<Art>().await,
                    Err(e) => Err(e),
                };
                match answer {
                    Ok(art) => store.dispatch(Change::Drawn(art)),
                    Err(_) => store.dispatch(Change::Say(
                        Level::Warning,
                        "The artwork could not be loaded. Reload the page to try again.".into(),
                    )),
                }
            });
        }
    });

    let store = state.dispatcher();
    let newest = state.toasts.last().cloned();
    use_effect_with(newest, move |toast| {
        if let Some(toast) = toast.clone().filter(|t| t.level != Level::Danger) {
            spawn_local(async move {
                sleep(TOAST).await;
                store.dispatch(Change::Dismiss(toast.id));
            });
        }
    });
    (state, (*send).clone())
}
