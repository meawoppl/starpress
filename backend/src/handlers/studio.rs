//! Artwork in and out of the Studio.

use crate::exif::take_orientation;
use crate::library::Problem;
use crate::studio::{contained, Assets};
use crate::{lock, AppState};
use art::studio::{export_svg as export, generate_test_grid, import_svg as import};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use imagesize::ImageType;
use serde::Deserialize;
use shared::{
    Document, ImportResponse, ObjId, ObjectKind, OpBinding, ProjectSummary, RunRecord, SceneObject,
    TestGridRequest, ToolpathPreview, Transform2D,
};
use std::sync::Arc;
use std::time::Instant;

/// New pictures are at most this wide and high.
const PICTURE_MM: f64 = 40.0;
/// Decoding a larger one could use up the memory of a Pi.
const MOST_PIXELS: usize = 40_000_000;
const LONGEST_NAME: usize = 80;
/// How often to start over because someone edited the document during the import.
const ATTEMPTS: usize = 5;

type Refusal = (StatusCode, String);
type Added = (Vec<ObjId>, Vec<String>);

#[derive(Deserialize)]
pub struct Named {
    #[serde(default)]
    name: String,
}

impl Named {
    fn or(self, fallback: &str) -> String {
        let name: String = self.name.trim().chars().take(LONGEST_NAME).collect();
        if name.is_empty() {
            fallback.into()
        } else {
            name
        }
    }
}

fn unusable(reason: String) -> Refusal {
    (StatusCode::UNPROCESSABLE_ENTITY, reason)
}

/// Adds something to a copy of the document and puts that in its place. Slow, and never holds
/// the engine while it works.
async fn add(
    state: Arc<AppState>,
    work: impl Fn(&mut Document, &Assets) -> Result<Added, String> + Send + 'static,
) -> Result<Json<ImportResponse>, Refusal> {
    let import = move || {
        for _ in 0..ATTEMPTS {
            let before = lock(&state.engine).doc();
            let mut doc = Document::clone(&before);
            let (added_ids, warnings) = contained(|| work(&mut doc, &state.assets))
                .and_then(|r| r)
                .map_err(unusable)?;
            let mut engine = lock(&state.engine);
            if !Arc::ptr_eq(&engine.doc(), &before) {
                continue;
            }
            let doc = engine
                .update(doc, Instant::now())
                .map_err(|reason| (StatusCode::CONFLICT, reason))?;
            drop(engine);
            return Ok(Json(ImportResponse {
                doc: Document::clone(&doc),
                added_ids,
                warnings,
            }));
        }
        let reason = "The document kept changing. Try again.";
        Err((StatusCode::CONFLICT, reason.into()))
    };
    slowly(import).await
}

/// Runs what may take a while where nothing else waits for it.
async fn slowly<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Refusal> + Send + 'static,
) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

pub async fn import_svg(
    State(state): State<Arc<AppState>>,
    Query(name): Query<Named>,
    svg: String,
) -> Result<Json<ImportResponse>, Refusal> {
    let name = name.or("Artwork");
    let work = move |doc: &mut Document, assets: &Assets| {
        let outcome = import(doc, &name, &svg)?;
        for (id, bytes) in &outcome.embedded_images {
            assets.add(id, bytes)?;
        }
        Ok((outcome.added_ids, outcome.warnings))
    };
    add(state, work).await
}

/// The type of a picture we can mark.
fn mime(bytes: &[u8]) -> Option<&'static str> {
    match imagesize::image_type(bytes) {
        Ok(ImageType::Png) => Some("image/png"),
        Ok(ImageType::Jpeg) => Some("image/jpeg"),
        _ => None,
    }
}

fn picture(name: &str, bytes: &[u8]) -> Result<(String, ObjectKind), String> {
    mime(bytes).ok_or("Only PNG and JPEG pictures can be marked.")?;
    let size = imagesize::blob_size(bytes).map_err(|e| format!("{name} is damaged: {e}"))?;
    let (w, h) = (size.width, size.height);
    if w == 0 || h == 0 || w.saturating_mul(h) > MOST_PIXELS {
        return Err(format!("{name} has {w} × {h} pixels, which is unusable."));
    }
    let scale = PICTURE_MM / w.max(h) as f64;
    let asset_id = Assets::id_of(bytes);
    let kind = ObjectKind::Raster {
        asset_id: asset_id.clone(),
        width_px: w as u32,
        height_px: h as u32,
        width_mm: w as f64 * scale,
        height_mm: h as f64 * scale,
    };
    Ok((asset_id, kind))
}

pub async fn import_image(
    State(state): State<Arc<AppState>>,
    Query(name): Query<Named>,
    bytes: Bytes,
) -> Result<Json<ImportResponse>, Refusal> {
    let name = name.or("Picture");
    let mut bytes = bytes.to_vec();
    let transform = take_orientation(&mut bytes);
    let work = move |doc: &mut Document, assets: &Assets| {
        let (asset_id, kind) = picture(&name, &bytes)?;
        assets.add(&asset_id, &bytes)?;
        let middle = Document::local_bounds(&kind).map_or_else(Default::default, |b| b.centre());
        let off = transform.to_affine().apply(middle);
        let transform = Transform2D {
            tx: -off.x,
            ty: -off.y,
            ..transform
        };
        let id = doc.alloc_id();
        let on_top = doc.objects.iter().map(|o| o.order).max();
        doc.objects.push(SceneObject {
            id,
            name: name.clone(),
            parent: None,
            visible: true,
            locked: false,
            order: on_top.map_or(0, |o| o.saturating_add(1)),
            transform,
            kind,
            op: OpBinding::ByColor,
            swatch_color: None,
        });
        Ok((vec![id], Vec::new()))
    };
    add(state, work).await
}

/// Squares marked with different settings, to find out what suits a material.
pub async fn test_grid(
    State(state): State<Arc<AppState>>,
    Json(request): Json<TestGridRequest>,
) -> Result<Json<ImportResponse>, Refusal> {
    let work =
        move |doc: &mut Document, _: &Assets| Ok((generate_test_grid(doc, &request)?, Vec::new()));
    add(state, work).await
}

pub async fn export_svg(State(state): State<Arc<AppState>>) -> Result<impl IntoResponse, Refusal> {
    let doc = lock(&state.engine).doc();
    // Quotes and line breaks would end the header early.
    let safe = |c: char| c.is_ascii_alphanumeric() || " -_.".contains(c);
    let name: String = doc
        .name
        .chars()
        .map(|c| if safe(c) { c } else { '_' })
        .take(LONGEST_NAME)
        .collect();
    let name = name.trim_matches([' ', '.']);
    let name = if name.is_empty() { "artwork" } else { name };
    let disposition = format!("attachment; filename=\"{name}.svg\"");
    let svg = slowly(move || contained(|| export(&doc)).map_err(unusable)).await?;
    let headers = [
        (CONTENT_TYPE, "image/svg+xml".to_owned()),
        (CONTENT_DISPOSITION, disposition),
        (X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
    ];
    Ok((headers, svg))
}

impl From<Problem> for Refusal {
    fn from(problem: Problem) -> Self {
        match problem {
            Problem::Missing => (StatusCode::NOT_FOUND, "There is no such project.".into()),
            Problem::Unusable(reason) => unusable(reason),
            Problem::Disk(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        }
    }
}

pub async fn projects(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Vec<ProjectSummary>>, Refusal> {
    slowly(move || Ok(Json(state.projects.list().map_err(Problem::Disk)?))).await
}

pub async fn save_project(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> Result<Json<ProjectSummary>, Refusal> {
    let doc = lock(&state.engine).doc();
    slowly(move || Ok(Json(state.projects.save(&name, &doc)?))).await
}

/// Puts a saved project in the place of the current document.
pub async fn load_project(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> Result<Json<Document>, Refusal> {
    let load = move || {
        let saved = state.projects.load(&name)?;
        let doc = lock(&state.engine)
            .update(saved, Instant::now())
            .map_err(|reason| (StatusCode::CONFLICT, reason))?;
        Ok(Json(Document::clone(&doc)))
    };
    slowly(load).await
}

pub async fn remove_project(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> Result<StatusCode, Refusal> {
    slowly(move || {
        state.projects.remove(&name)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

/// What has been marked, the newest first.
pub async fn history(State(state): State<Arc<AppState>>) -> Result<Json<Vec<RunRecord>>, Refusal> {
    slowly(move || Ok(Json(state.history.newest().map_err(Problem::Disk)?))).await
}

/// The same id always means the same bytes, so browsers may keep them.
pub async fn asset(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let assets = state.assets.clone();
    let read = tokio::task::spawn_blocking(move || assets.read(&id)).await;
    let bytes = read.ok().flatten().ok_or(StatusCode::NOT_FOUND)?;
    let kind = mime(&bytes).ok_or(StatusCode::NOT_FOUND)?;
    let headers = [
        (CONTENT_TYPE, kind),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (CACHE_CONTROL, "private, max-age=31536000, immutable"),
    ];
    Ok((headers, bytes))
}

/// The newest toolpath, or an empty one before there is any.
pub async fn preview(State(state): State<Arc<AppState>>) -> Json<ToolpathPreview> {
    let compiled = lock(&state.engine).latest_compiled();
    Json(compiled.map_or_else(Default::default, |c| c.preview.clone()))
}
