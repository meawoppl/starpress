mod bench;
mod camera;
mod config;
mod designs;
mod engine;
#[cfg(test)]
mod engine_tests;
mod exif;
mod eyes;
mod files;
mod geometry;
mod handlers;
mod job;
mod library;
mod machine;
mod studio;
#[cfg(test)]
mod tests;

use crate::bench::Workbench;
use crate::camera::Frame;
use crate::config::Config;
use crate::designs::Designs;
use crate::engine::Engine;
use crate::library::{History, Projects};
use crate::machine::Laser;
use crate::studio::Assets;
use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{middleware, Router};
use clap::Parser;
use laser::sim::SimBoard;
use laser::usb::Usb;
use memory_serve::{load_assets, CacheControl, MemoryServe};
use shared::Level;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};
use ws_bridge::WsEndpoint;

const LARGEST_UPLOAD: usize = 16 << 20;
/// Artwork can be nested deeply, and the usual 2 MB are little for that.
const COMPILER_STACK: usize = 16 << 20;

#[derive(Parser, Debug, Clone)]
#[command(name = "starpress")]
#[command(about = "Multi-shot laser marking lined up from AprilTags")]
struct Args {
    /// Run against a pretend machine, camera and part.
    #[arg(long)]
    simulate: bool,
    /// Optional dedicated read-only HTTP port rendering what will be applied on the next pedal push.
    #[arg(long)]
    preview_port: Option<u16>,
}

pub struct AppState {
    pub engine: Arc<Mutex<Engine>>,
    pub frames: watch::Receiver<Option<Arc<Frame>>>,
    pub notices: broadcast::Sender<(Level, String)>,
    pub designs: Designs,
    pub designs_changed: watch::Sender<u64>,
    pub bench: Option<Workbench>,
    pub assets: Assets,
    pub projects: Projects,
    pub history: History,
    pub preview_port: Option<u16>,
    pub script_alignment: Mutex<Option<shared::WorkpieceAlignmentInfo>>,
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Build the full application router from shared state.
///
/// Kept as a pure function of `AppState` so tests can drive the entire app
/// in-process via `tower::ServiceExt::oneshot`, with no bound port and no network.
pub fn build_app(state: Arc<AppState>) -> Router {
    // Pre-compressed, content-negotiated frontend assets with ETag/304 and an SPA
    // fallback to index.html. Assets are embedded at build time in release builds and
    // read from disk in debug builds.
    let frontend = MemoryServe::new(load_assets!("../frontend/dist"))
        .index_file(Some("/index.html"))
        .fallback(Some("/index.html"))
        .fallback_status(StatusCode::OK)
        .html_cache_control(CacheControl::NoCache)
        .cache_control(CacheControl::Long)
        .into_router();

    Router::new()
        .route(shared::HEALTH_PATH, get(handlers::health::health))
        .route(shared::ART_PATH, get(handlers::designs::art))
        .route(shared::VIDEO_PATH, get(handlers::video::video))
        .route(
            &format!("{}/:name", shared::DESIGNS_PATH),
            post(handlers::designs::upload),
        )
        .route(
            shared::STUDIO_IMPORT_SVG_PATH,
            post(handlers::studio::import_svg),
        )
        .route(
            shared::STUDIO_IMPORT_IMAGE_PATH,
            post(handlers::studio::import_image),
        )
        .route(
            &format!("{}/:id", shared::STUDIO_ASSETS_PATH),
            get(handlers::studio::asset),
        )
        .route(shared::STUDIO_PREVIEW_PATH, get(handlers::studio::preview))
        .route(
            shared::STUDIO_EXPORT_SVG_PATH,
            get(handlers::studio::export_svg),
        )
        .route(
            shared::STUDIO_TEST_GRID_PATH,
            post(handlers::studio::test_grid),
        )
        .route(
            shared::STUDIO_PROJECTS_PATH,
            get(handlers::studio::projects),
        )
        .route(
            &format!("{}/:name", shared::STUDIO_PROJECTS_PATH),
            post(handlers::studio::save_project).delete(handlers::studio::remove_project),
        )
        .route(
            &format!("{}/:name/load", shared::STUDIO_PROJECTS_PATH),
            post(handlers::studio::load_project),
        )
        .route(shared::STUDIO_HISTORY_PATH, get(handlers::studio::history))
        .route(shared::SCRIPT_CONTEXT_PATH, get(handlers::script::context))
        .route(shared::SCRIPT_FRAME_PATH, get(handlers::script::frame))
        .route(shared::SCRIPT_MARK_PATH, post(handlers::script::mark))
        .route(shared::SCRIPT_STAGE_PATH, post(handlers::script::mark))
        .route(
            shared::SCRIPT_PREVIEW_PATH,
            get(handlers::script::preview_html),
        )
        .route(
            shared::SCRIPT_API_PREVIEW_PATH,
            get(handlers::script::preview_html),
        )
        .route(
            shared::SCRIPT_PREVIEW_SVG_PATH,
            get(handlers::script::preview_svg),
        )
        .route(shared::SCRIPT_ARM_PATH, post(handlers::script::arm))
        .route(shared::SCRIPT_DISARM_PATH, post(handlers::script::disarm))
        .route(shared::AppSocket::PATH, handlers::websocket::handler())
        .layer(middleware::from_fn(handlers::websocket::same_origin))
        .layer(DefaultBodyLimit::max(LARGEST_UPLOAD))
        .with_state(state)
        .merge(frontend)
}

/// Build the dedicated read-only preview router served on `--preview-port` / `PREVIEW_PORT`.
///
/// Renders live rectified camera video overlaid with the exact compiled toolpaths and
/// alignment that will be applied on the next foot pedal push.
pub fn build_preview_app(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(handlers::script::preview_port_html))
        .route("/preview.svg", get(handlers::script::preview_svg))
        .route("/frame.jpg", get(handlers::script::frame))
        .route("/state.json", get(handlers::script::preview_port_state))
        .route(shared::HEALTH_PATH, get(handlers::health::health))
        .with_state(state)
}

/// Starts the laser, camera and vision threads and returns the state they share.
fn start(config: &Config, simulate: bool) -> anyhow::Result<Arc<AppState>> {
    let designs = Designs(config.data.join("designs"));
    std::fs::create_dir_all(&designs.0)?;
    let mut engine = Engine::new(config.data.clone(), simulate, Instant::now());
    let bench = simulate.then(Workbench::new);
    if let Some(saved) = engine.restore() {
        match designs.load(&saved.design) {
            Ok(design) => {
                if let Some(bench) = &bench {
                    bench.place(&design);
                }
                engine.resume(design, saved);
            }
            Err(e) => engine.orphaned(&format!("The design of the last job is gone: {e}.")),
        }
    }
    if let Some(bench) = &bench {
        bench.show(engine.workspace());
    }
    let engine = Arc::new(Mutex::new(engine));

    let assets = Assets(config.data.join("assets"));
    std::fs::create_dir_all(&assets.0)?;
    let projects = config.data.join("projects");
    std::fs::create_dir_all(&projects)?;
    let (compiling, pictures) = (engine.clone(), assets.clone());
    std::thread::Builder::new()
        .name("studio".into())
        .stack_size(COMPILER_STACK)
        .spawn(move || studio::keep_compiled(&compiling, &pictures))?;
    let (saving, data) = (engine.clone(), config.data.clone());
    std::thread::Builder::new()
        .name("workspace".into())
        .spawn(move || studio::keep_saved(&saving, &data))?;

    let (frames, seen) = watch::channel(None);
    let board = bench.as_ref().map(|b| b.board.clone());
    let laser = Laser {
        engine: engine.clone(),
        open: Box::new(move || {
            Ok(match &board {
                Some(board) => Box::new(SimBoard::new(board.clone())),
                None => Box::new(Usb::open()?),
            })
        }),
        check_profile: !simulate,
        state: config.state.clone(),
        frames: seen.clone(),
    };
    std::thread::Builder::new()
        .name("laser".into())
        .spawn(move || laser.run())?;

    let camera = std::thread::Builder::new().name("camera".into());
    match bench.clone() {
        Some(bench) => camera.spawn(move || bench.run(frames))?,
        None => camera.spawn(move || camera::run(frames))?,
    };
    let (eyes, watching) = (engine.clone(), seen.clone());
    let runtime = tokio::runtime::Handle::current();
    std::thread::Builder::new()
        .name("vision".into())
        .spawn(move || eyes::run(eyes, watching, runtime))?;

    Ok(Arc::new(AppState {
        engine,
        frames: seen,
        notices: broadcast::channel(64).0,
        designs,
        designs_changed: watch::Sender::new(0),
        bench,
        assets,
        projects: Projects::new(projects),
        history: History::within(&config.data),
        preview_port: config.preview_port,
        script_alignment: Mutex::new(None),
    }))
}

/// Hands the engine's messages to every connected browser.
async fn relay_notices(state: Arc<AppState>) {
    let mut ticks = tokio::time::interval(Duration::from_millis(50));
    loop {
        ticks.tick().await;
        let notices = lock(&state.engine).take_notices();
        for notice in notices {
            tracing::info!("{:?}: {}", notice.0, notice.1);
            let _ = state.notices.send(notice);
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();

    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,tower_http=info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    // A thread that panics would leave the rest running without it, and the laser thread
    // must never go missing unnoticed. The service manager starts everything again.
    std::panic::set_hook(Box::new(|info| {
        let backtrace = std::backtrace::Backtrace::capture();
        tracing::error!("PANIC: {info}\n{backtrace}");
        if !studio::is_contained() {
            std::process::exit(101);
        }
    }));

    dotenvy::dotenv().ok();
    let mut config = Config::from_env(args.simulate);
    if let Some(port) = args.preview_port {
        config.preview_port = Some(port);
    }
    if args.simulate {
        tracing::warn!("SIMULATED machine, camera and part");
    }
    let state = start(&config, args.simulate)?;
    tokio::spawn(relay_notices(state.clone()));

    let listener = tokio::net::TcpListener::bind(config.bind_addr()).await?;
    tracing::info!("Listening on {}", listener.local_addr()?);

    let preview_listener = match config.preview_bind_addr() {
        Some(addr) => {
            let l = tokio::net::TcpListener::bind(addr).await?;
            tracing::info!("Next-pedal preview listening on {}", l.local_addr()?);
            Some(l)
        }
        None => None,
    };

    // Video streams never end by themselves, so there is no waiting for them.
    if let Some(preview_listener) = preview_listener {
        tokio::select! {
            served = axum::serve(listener, build_app(state.clone())) => served?,
            preview = axum::serve(preview_listener, build_preview_app(state.clone())) => preview?,
            () = shutdown_signal() => {}
        }
    } else {
        tokio::select! {
            served = axum::serve(listener, build_app(state.clone())) => served?,
            () = shutdown_signal() => {}
        }
    }
    // The running list has to end, and the controller to reset, before this process goes.
    lock(&state.engine).handle(shared::ClientMsg::Stop, Instant::now());
    let give_up = Instant::now() + Duration::from_secs(3);
    while lock(&state.engine).busy() && Instant::now() < give_up {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };
    tokio::select! {
        _ = ctrl_c => tracing::info!("Received Ctrl+C, shutting down..."),
        _ = terminate => tracing::info!("Received SIGTERM, shutting down..."),
    }
}
