use std::env;
use std::path::PathBuf;

/// Server configuration resolved from the environment.
///
/// Each value falls back to a sensible default and is logged at startup, so the
/// effective configuration is always visible in the logs.
#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    /// Optional dedicated read-only HTTP port rendering what will be applied on the next pedal push.
    pub preview_port: Option<u16>,
    /// Camera calibration, the job in progress and the designs.
    pub data: PathBuf,
    /// Laser run records, shared with the `omni-z` tools.
    pub state: PathBuf,
}

impl Config {
    /// A simulated machine keeps its own files, so nothing it does can touch a real job
    /// or the run records of the real laser.
    pub fn from_env(simulate: bool) -> Self {
        let text = |name: &str, default: &str| {
            let value = env::var(name).unwrap_or_else(|_| default.into());
            tracing::info!("Config: {name}={value}");
            value
        };
        let port = text("PORT", "3000").parse().unwrap_or_else(|_| {
            tracing::warn!("PORT is not a number, using 3000");
            3000
        });
        let preview_port = env::var("PREVIEW_PORT")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .and_then(|v| match v.parse::<u16>() {
                Ok(p) => {
                    tracing::info!("Config: PREVIEW_PORT={p}");
                    Some(p)
                }
                Err(_) => {
                    tracing::warn!("PREVIEW_PORT={v} is not a valid port, ignoring");
                    None
                }
            });
        let data = PathBuf::from(text("DATA_DIR", "data"));
        let (data, state) = if simulate {
            let data = data.join("simulated");
            let state = data.join("laser");
            (data, state)
        } else {
            (data, text("STATE_DIR", "/var/lib/omni-z").into())
        };
        Self {
            host: text("HOST", "0.0.0.0"),
            port,
            preview_port,
            data,
            state,
        }
    }

    /// The `host:port` address to bind the server to.
    pub fn bind_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// The `host:preview_port` address for the dedicated next-pedal preview server, if configured.
    pub fn preview_bind_addr(&self) -> Option<String> {
        self.preview_port.map(|p| format!("{}:{}", self.host, p))
    }
}
