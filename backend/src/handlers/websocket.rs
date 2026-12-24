use crate::bench::Workbench;
use crate::{lock, AppState};
use axum::extract::Request;
use axum::http::header::{HOST, ORIGIN};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::MethodRouter;
use shared::{AppSocket, ClientMsg, Level, ServerMsg};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::RecvError;

const LIVE_EVERY: Duration = Duration::from_millis(100);

/// Only pages served from here may connect, so another website open in the same browser
/// cannot arm the laser.
pub async fn same_origin(request: Request, next: Next) -> Result<Response, StatusCode> {
    let headers = request.headers();
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let ours = header(ORIGIN.as_str()).is_none_or(|origin| {
        let at = origin.split_once("://").map(|(_, at)| at);
        // A proxy may name the host the browser used. Foreign pages cannot set that header.
        let hosts = [header(HOST.as_str()), header("x-forwarded-host")];
        at.is_some() && hosts.contains(&at)
    });
    if ours {
        Ok(next.run(request).await)
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

pub fn handler() -> MethodRouter<Arc<AppState>> {
    ws_bridge::server::handler_with_state::<AppSocket, _, _, Arc<AppState>>(
        |conn, state| async move {
            let (mut tx, mut rx) = conn.split();
            let receiving = state.clone();
            let receiver = tokio::spawn(async move {
                while let Some(message) = rx.recv().await {
                    match message {
                        Ok(message) => handle(&receiving, message).await,
                        Err(e) => tracing::warn!("unreadable message from a browser: {e}"),
                    }
                }
            });
            let mut notices = state.notices.subscribe();
            let mut designs = state.designs_changed.subscribe();
            designs.mark_changed();
            let mut ticks = tokio::time::interval(LIVE_EVERY);
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut job_sent = None;
            let mut bench_sent = None;
            let mut doc_sent = None;
            let mut compiled_sent = None;
            while !receiver.is_finished() {
                let mut out = Vec::new();
                tokio::select! {
                    _ = ticks.tick() => {
                        let (doc, compiled);
                        {
                            let engine = lock(&state.engine);
                            if job_sent != Some(engine.job_version()) {
                                job_sent = Some(engine.job_version());
                                let job = engine.job.as_ref().map(|j| Box::new(j.describe()));
                                out.push(ServerMsg::Job { job });
                            }
                            out.push(ServerMsg::Live(Box::new(engine.live(Instant::now()))));
                            (doc, compiled) = (engine.doc(), engine.latest_compiled());
                        }
                        // These can be large, so they are copied without holding the engine.
                        if !doc_sent.as_ref().is_some_and(|sent| Arc::ptr_eq(sent, &doc)) {
                            out.push(ServerMsg::Document { doc: Box::new((*doc).clone()) });
                            doc_sent = Some(doc);
                        }
                        if let Some(new) = compiled {
                            if !compiled_sent.as_ref().is_some_and(|sent| Arc::ptr_eq(sent, &new)) {
                                let preview = Box::new(new.preview.clone());
                                out.push(ServerMsg::StudioPreview { preview });
                                compiled_sent = Some(new);
                            }
                        }
                        let bench = state.bench.as_ref().map(|b| b.state());
                        if let Some(bench) = bench.filter(|_| bench != bench_sent) {
                            bench_sent = Some(bench);
                            out.push(ServerMsg::Bench { bench });
                        }
                    }
                    notice = notices.recv() => match notice {
                        Ok((level, text)) => out.push(ServerMsg::Notice { level, text }),
                        Err(RecvError::Lagged(_)) => {}
                        Err(RecvError::Closed) => break,
                    },
                    changed = designs.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        out.push(ServerMsg::Designs { names: state.designs.names() });
                    }
                }
                for message in out {
                    if tx.send(message).await.is_err() {
                        receiver.abort();
                        return;
                    }
                }
            }
        },
    )
}

/// Changes something on the pretend workbench, if there is one. That may wait for a picture
/// being drawn.
async fn on_bench(state: &Arc<AppState>, change: impl FnOnce(&Workbench) + Send + 'static) {
    if let Some(bench) = state.bench.clone() {
        if let Err(e) = tokio::task::spawn_blocking(move || change(&bench)).await {
            tracing::error!("changing the workbench failed: {e}");
        }
    }
}

pub async fn handle(state: &Arc<AppState>, message: ClientMsg) {
    match message {
        ClientMsg::Load { design } => {
            let designs = state.designs.clone();
            let loaded = tokio::task::spawn_blocking(move || designs.load(&design)).await;
            match loaded {
                Ok(Ok(design)) => {
                    if let Some(bench) = &state.bench {
                        bench.place(&design);
                    }
                    lock(&state.engine).load(design);
                }
                Ok(Err(e)) => lock(&state.engine).notify(Level::Danger, e.to_string()),
                Err(e) => tracing::error!("loading a design failed: {e}"),
            }
        }
        ClientMsg::Bench { bench } => {
            if let Some(workbench) = &state.bench {
                workbench.set(bench);
            }
        }
        ClientMsg::SetMode { .. } => {
            let workspace = {
                let mut engine = lock(&state.engine);
                engine.handle(message, Instant::now());
                engine.workspace()
            };
            on_bench(state, move |bench| bench.show(workspace)).await;
        }
        ClientMsg::ClearBenchMarks => {
            if lock(&state.engine).busy() {
                lock(&state.engine).notify(Level::Warning, "Wait for the laser to finish.".into());
            } else {
                on_bench(state, Workbench::clear).await;
            }
        }
        other => lock(&state.engine).handle(other, Instant::now()),
    }
}
