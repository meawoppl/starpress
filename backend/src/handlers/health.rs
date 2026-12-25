use axum::Json;
use shared::{HealthResponse, BUILD_GIT_HASH, BUILD_VERSION};

pub async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_string(),
        version: BUILD_VERSION.to_string(),
        git_hash: BUILD_GIT_HASH.to_string(),
    })
}
