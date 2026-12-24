use crate::{lock, AppState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use shared::Art;
use std::sync::Arc;

/// Outlines of the loaded design.
pub async fn art(State(state): State<Arc<AppState>>) -> Result<Json<Art>, StatusCode> {
    let art = lock(&state.engine).job.as_ref().map(|j| j.art());
    art.map(Json).ok_or(StatusCode::NOT_FOUND)
}

pub async fn upload(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    svg: String,
) -> Result<StatusCode, (StatusCode, String)> {
    let designs = state.designs.clone();
    tokio::task::spawn_blocking(move || designs.add(&name, &svg))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))?;
    state.designs_changed.send_modify(|n| *n += 1);
    Ok(StatusCode::CREATED)
}
